//! Venue adapters: one persisted simulator per fixture run, or the configured paper gateway.
use crate::{booking, WorkerCtx};
use async_trait::async_trait;
use brokers::simulator::SimulatorAdapter;
use brokers::*;
use domain::enums::GatewayKind;
use domain::fixture::SessionFixture;
use domain::ids::TenantId;
use futures::stream::BoxStream;
use std::sync::Arc;
use std::time::Duration;
use storage::clock::RunState;

/// The refusal code of an exploration-lane command sent anywhere but paper.
pub(crate) const EXPLORATION_NOT_PAPER: &str = "local:exploration_not_paper";

/// Finding edge 7 (X-1), the worker's lock point: whether a command may not leave because it is
/// in the exploration lane and the account or the gateway is not paper. Pure.
pub(crate) fn exploration_blocks(
    environment: domain::enums::Environment,
    gateway: GatewayKind,
    exploration: bool,
) -> bool {
    let paper = environment == domain::enums::Environment::Paper
        && matches!(gateway, GatewayKind::AlpacaPaper | GatewayKind::Simulator);
    exploration && !paper
}

/// [`exploration_blocks`] for a claimed command, read fresh before the send. The lane is read
/// only when the command would leave a paper gateway; a read error sends nothing.
pub(crate) async fn exploration_refusal(
    ctx: &WorkerCtx,
    tenant: TenantId,
    claimed: &storage::dispatch::ClaimedIntent,
) -> anyhow::Result<Option<&'static str>> {
    if !exploration_blocks(claimed.environment, claimed.gateway, true) {
        return Ok(None);
    }
    let exploration = storage::admission::exploration::intent_is_exploration(
        &ctx.pool,
        tenant,
        claimed.intent_id,
    )
    .await?;
    Ok(
        exploration_blocks(claimed.environment, claimed.gateway, exploration)
            .then_some(EXPLORATION_NOT_PAPER),
    )
}

pub(crate) fn fixture(ctx: &WorkerCtx, name: &str) -> anyhow::Result<SessionFixture> {
    let path = ctx.cfg.fixtures_dir.join(name).join("session.json");
    let text = std::fs::read_to_string(&path)
        .map_err(|e| anyhow::anyhow!("read {}: {e}", path.display()))?;
    Ok(SessionFixture::from_json_str(&text)?)
}

/// The fixture session of a fixture run. A Market run has none: it never runs on the simulator.
pub(crate) fn run_fixture(ctx: &WorkerCtx, run: &RunState) -> anyhow::Result<SessionFixture> {
    match &run.fixture {
        Some(name) => fixture(ctx, name),
        None => anyhow::bail!(
            "run {} is a Market run: it has no fixture session and never runs on the simulator",
            run.run_id
        ),
    }
}

/// The instrument a run trades: a Market run's symbol, else the fixture's primary instrument.
pub(crate) fn run_instrument(ctx: &WorkerCtx, run: &RunState) -> anyhow::Result<String> {
    match &run.market_symbol {
        Some(symbol) if run.fixture.is_none() => Ok(symbol.clone()),
        _ => Ok(run_fixture(ctx, run)?.primary_instrument),
    }
}

/// The simulator of a run, opened from its state file on first use.
pub(crate) async fn simulator(
    ctx: &WorkerCtx,
    run: &RunState,
) -> anyhow::Result<Arc<SimulatorAdapter>> {
    let mut sims = ctx.sims.lock().await;
    if let Some(sim) = sims.get(&run.run_id) {
        return Ok(sim.clone());
    }
    let sim = Arc::new(SimulatorAdapter::open(
        ctx.cfg.sim_state_dir.join(format!("{}.json", run.run_id)),
        run_fixture(ctx, run)?,
        run.seed.unsigned_abs(),
        ctx.cfg.sim_faults.clone(),
    )?);
    sims.insert(run.run_id, sim.clone());
    Ok(sim)
}

/// The adapter that serves `run`, brought up to the run's clock bar with every report booked.
pub(crate) async fn adapter_for(
    ctx: &WorkerCtx,
    tenant: TenantId,
    run: &RunState,
) -> anyhow::Result<Arc<dyn BrokerAdapter>> {
    if ctx.cfg.gateway != GatewayKind::Simulator {
        return Ok(ctx.adapter.clone());
    }
    // Opening and advancing both save the venue's state file: only the current writer may.
    let epoch = crate::held_epoch(ctx, run.account_id).await?;
    storage::lease::verify(&ctx.pool, tenant, run.account_id, epoch).await?;
    let sim = simulator(ctx, run).await?;
    let events = sim.advance_to(run.clock.bar).await;
    booking::apply_events(ctx, tenant, run, sim.as_ref(), events).await?;
    Ok(sim)
}

/// Stands in where no shared venue exists: per-run simulators, and the read-only MCP gateway.
pub(crate) struct Unavailable(pub GatewayKind);

impl Unavailable {
    fn error(&self) -> BrokerError {
        BrokerError::Unsupported(format!("no shared {} adapter", self.0.as_str()))
    }

    fn refuse(&self) -> CommandOutcome {
        CommandOutcome::Rejected {
            error: self.error(),
            response_digest: None,
        }
    }
}

#[async_trait]
impl BrokerAdapter for Unavailable {
    fn kind(&self) -> GatewayKind {
        self.0
    }
    async fn capabilities(&self, q: &CapabilityQuery) -> Result<Capabilities, BrokerError> {
        Ok(capabilities_for(self.0, q.environment))
    }
    async fn read_account(&self) -> Result<AccountSnapshot, BrokerError> {
        Err(self.error())
    }
    async fn list_positions(&self) -> Result<Vec<BrokerPosition>, BrokerError> {
        Err(self.error())
    }
    async fn list_open_orders(&self) -> Result<Vec<BrokerOrder>, BrokerError> {
        Err(self.error())
    }
    async fn get_order(&self, _l: &OrderLookup) -> Result<Option<BrokerOrder>, BrokerError> {
        Err(self.error())
    }
    async fn list_fills(&self, _cursor: Option<String>) -> Result<FillPage, BrokerError> {
        Err(self.error())
    }
    async fn preview(&self, _r: &OrderRequest) -> Result<OrderPreview, BrokerError> {
        Err(self.error())
    }
    async fn submit(&self, _r: &OrderRequest, _d: Duration) -> CommandOutcome {
        self.refuse()
    }
    async fn cancel(&self, _r: &CancelRequest, _d: Duration) -> CommandOutcome {
        self.refuse()
    }
    async fn replace(&self, _r: &ReplaceRequest, _d: Duration) -> CommandOutcome {
        self.refuse()
    }
    async fn subscribe_events(
        &self,
        _from: Option<String>,
    ) -> Result<BoxStream<'static, BrokerEvent>, BrokerError> {
        Err(self.error())
    }
    async fn reconcile(&self) -> Result<ReconcileSnapshot, BrokerError> {
        Err(self.error())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn exploration_leaves_only_through_a_paper_gateway() {
        use domain::enums::Environment::{Live, Paper};
        assert!(!super::exploration_blocks(
            Paper,
            GatewayKind::AlpacaPaper,
            true
        ));
        assert!(!super::exploration_blocks(
            Paper,
            GatewayKind::Simulator,
            true
        ));
        assert!(super::exploration_blocks(
            Live,
            GatewayKind::AlpacaLive,
            true
        ));
        assert!(super::exploration_blocks(
            Paper,
            GatewayKind::AlpacaLive,
            true
        ));
        assert!(super::exploration_blocks(
            Live,
            GatewayKind::AlpacaPaper,
            true
        ));
        assert!(super::exploration_blocks(
            Paper,
            GatewayKind::RobinhoodMcp,
            true
        ));
        assert!(!super::exploration_blocks(
            Live,
            GatewayKind::AlpacaLive,
            false
        ));
    }

    use super::*;
    use crate::WorkerConfig;
    use domain::enums::Environment;
    use domain::ids::RunId;
    use sqlx::PgPool;
    use storage::testkit::{role_pool, seeded, SeededTenant};
    use storage::StorageError;

    /// A fixture run at bar 11 of the seeded paper account.
    async fn run_at_bar_11(owner: &PgPool, seed: &SeededTenant) -> RunId {
        let run = RunId::new_v4();
        let mut tx = storage::tx::scoped(owner, seed.ids.tenant)
            .await
            .expect("tx");
        sqlx::query(
            "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
                mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
                idempotency_key, request_hash, created_at)
             VALUES ($1,$2,'R-2001',$3,'paper',$4,1,'full_team','earnings-session','test',
                'Accepted','[]','k','h',now())",
        )
        .bind(seed.ids.tenant.as_uuid())
        .bind(run.as_uuid())
        .bind(seed.ids.paper_account.as_uuid())
        .bind(seed.ids.mandate.as_uuid())
        .execute(&mut *tx)
        .await
        .expect("run");
        sqlx::query(
            "INSERT INTO desk.run_clock (tenant_id, run_id, clock_kind, session_start, bar, pace_mode)
             VALUES ($1,$2,'simulated','2026-11-20T15:00:00Z',11,'instant')",
        )
        .bind(seed.ids.tenant.as_uuid())
        .bind(run.as_uuid())
        .execute(&mut *tx)
        .await
        .expect("clock");
        tx.commit().await.expect("commit");
        run
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_fenced_writer_neither_advances_nor_saves_the_simulator(owner: PgPool) {
        let seed = seeded(&owner).await;
        let (tenant, account) = (seed.ids.tenant, seed.ids.paper_account);
        let pool = role_pool(&owner, "desk_worker").await;
        let dir = tempfile::tempdir().expect("dir");
        let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let ctx = WorkerCtx {
            pool: pool.clone(),
            cfg: Arc::new(WorkerConfig {
                database_url: String::new(),
                worker_id: "old".into(),
                gateway: GatewayKind::Simulator,
                sim_state_dir: dir.path().to_path_buf(),
                fixtures_dir: repo.join("fixtures"),
                strategies_dir: repo.join("strategies"),
                alpaca: None,
                reconcile_interval: Duration::from_secs(30),
                sim_faults: sim::SimFaults::default(),
                decision_deadline: Duration::from_secs(345),
                live_trading: false,
            }),
            clock: Arc::new(domain::time::SystemClock),
            adapter: Arc::new(Unavailable(GatewayKind::Simulator)),
            sims: Arc::default(),
            epochs: Arc::default(),
            shutdown: Default::default(),
        };
        let run = run_at_bar_11(&owner, &seed).await;
        let stale = storage::lease::acquire(&pool, tenant, account, Environment::Paper, "old")
            .await
            .expect("lease");
        ctx.epochs.lock().await.insert(account, stale);
        let state = storage::clock::run_state(&pool, tenant, run)
            .await
            .expect("run");
        let path = dir.path().join(format!("{run}.json"));
        sqlx::query("UPDATE desk.account SET writer_epoch = writer_epoch + 1")
            .execute(&owner)
            .await
            .expect("fence");

        let fenced = |result: anyhow::Result<Arc<dyn BrokerAdapter>>| {
            let error = result.err().expect("fenced");
            assert!(
                matches!(error.downcast_ref(), Some(StorageError::Fenced)),
                "{error:?}"
            );
        };
        // A simulator that was never opened is not created.
        fenced(adapter_for(&ctx, tenant, &state).await);
        assert!(!path.exists());
        // One already open is neither advanced nor saved.
        let mut early = state.clone();
        early.clock.bar = 1;
        simulator(&ctx, &early).await.expect("open");
        let saved = || {
            let modified = std::fs::metadata(&path).and_then(|m| m.modified());
            (
                std::fs::read(&path).expect("state"),
                modified.expect("mtime"),
            )
        };
        let before = saved();
        tokio::time::sleep(Duration::from_millis(20)).await;
        fenced(adapter_for(&ctx, tenant, &state).await);
        assert_eq!(saved(), before);
    }
}
