//! Runs that can no longer trade: an entry that ended without a fill abstains the run, as does a
//! research deadline.
use crate::WorkerCtx;
use domain::enums::OrderState;
use domain::ids::TenantId;
use storage::clock::RunState;

/// The reason a run with a dead, unfilled entry abstains with.
fn dead_entry(run: &RunState) -> Option<(&'static str, &'static str)> {
    if run.status.is_terminal() {
        return None;
    }
    match run.entry? {
        (OrderState::Expired, 0) => Some(("EXPIRED", "Entry expired before dispatch.")),
        (OrderState::Rejected, 0) => Some(("REJECTED", "Entry rejected before any fill.")),
        (OrderState::Canceled, 0) => Some(("CANCELED", "Entry canceled before any fill.")),
        _ => None,
    }
}

pub(crate) async fn unfilled(
    ctx: &WorkerCtx,
    tenant: TenantId,
    run: &RunState,
) -> anyhow::Result<()> {
    if let Some((code, message)) = dead_entry(run) {
        let epoch = crate::held_epoch(ctx, run.account_id).await?;
        storage::decisions::abstain_fenced(
            &ctx.pool,
            tenant,
            run.account_id,
            epoch,
            run.run_id,
            code,
            message,
            run.clock.bar,
            -1,
        )
        .await?;
    }
    Ok(())
}

/// A run held at the decision barrier longer than the deadline abstains, unless the account
/// switched its agent-timeout guard off.
pub(crate) async fn deadline(
    ctx: &WorkerCtx,
    tenant: TenantId,
    run: &RunState,
) -> anyhow::Result<()> {
    let waiting = run.decision.is_none()
        && !run.status.is_terminal()
        && storage::clock::held(run.clock.bar, None);
    let Some(created) = run.created_recorded_at.filter(|_| waiting) else {
        return Ok(());
    };
    // Wall clock on both sides: `recorded_at` is when the run was really created.
    let age = (ctx.clock.now() - created).to_std().unwrap_or_default();
    // The agent-timeout guard; a failed read keeps it on.
    if age > ctx.cfg.decision_deadline
        && storage::guards::current_or_on(&ctx.pool, tenant, run.account_id)
            .await
            .agent_timeout
    {
        let epoch = crate::held_epoch(ctx, run.account_id).await?;
        storage::decisions::abstain_fenced(
            &ctx.pool,
            tenant,
            run.account_id,
            epoch,
            run.run_id,
            "DEADLINE",
            "Research deadline reached.",
            6,
            2,
        )
        .await?;
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::duplicate_mod)] // dispatch, settle and supervisor tests share these helpers
#[path = "../../../crates/storage/tests/b1/support.rs"]
mod support;

#[cfg(test)]
mod guards_tests {
    use super::support::*;
    use super::*;
    use crate::WorkerConfig;
    use brokers::simulator::SimulatorAdapter;
    use domain::enums::GatewayKind;
    use domain::fixture::SessionFixture;
    use sqlx::PgPool;
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;
    use storage::guards::Guards;

    fn context(w: &World, state: &Path) -> WorkerCtx {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let session =
            std::fs::read_to_string(repo.join("fixtures/earnings-session/session.json")).unwrap();
        let adapter = SimulatorAdapter::open(
            state.join("unused.json"),
            SessionFixture::from_json_str(&session).unwrap(),
            1,
            sim::SimFaults::default(),
        )
        .unwrap();
        WorkerCtx {
            pool: w.pool.clone(),
            cfg: Arc::new(WorkerConfig {
                database_url: String::new(),
                worker_id: "w1".into(),
                gateway: GatewayKind::Simulator,
                sim_state_dir: state.to_path_buf(),
                fixtures_dir: repo.join("fixtures"),
                strategies_dir: repo.join("strategies"),
                alpaca: None,
                reconcile_interval: Duration::from_secs(30),
                sim_faults: sim::SimFaults::default(),
                decision_deadline: Duration::from_secs(345),
                live_trading: false,
            }),
            clock: Arc::new(domain::time::SystemClock),
            adapter: Arc::new(adapter),
            sims: Arc::default(),
            epochs: Arc::default(),
            shutdown: Default::default(),
        }
    }

    /// A run at the decision barrier, created an hour ago (wall clock), and its status after the
    /// deadline check.
    async fn after_deadline(w: &World) -> String {
        let run = w.run(2001, 9, "").await;
        let mut state = storage::clock::run_state(&w.pool, w.tenant(), run.id)
            .await
            .unwrap();
        state.created_recorded_at = Some(chrono::Utc::now() - chrono::Duration::hours(1));
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(w, dir.path());
        // The worker holds the account's lease: its abstain is fenced by that epoch (R-D 11).
        let epoch = storage::lease::acquire(&w.pool, w.tenant(), w.account(), World::ENV, "w1")
            .await
            .unwrap();
        ctx.epochs.lock().await.insert(w.account(), epoch);
        deadline(&ctx, w.tenant(), &state).await.unwrap();
        w.text("SELECT status FROM desk.workflow_run").await
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn guards_agent_timeout_on_abstains_the_run(owner: PgPool) {
        let w = world(owner).await;
        assert_eq!(after_deadline(&w).await, "Abstained");
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn guards_agent_timeout_off_keeps_the_run_waiting(owner: PgPool) {
        let w = world(owner).await;
        sqlx::query(
            "INSERT INTO desk.account_guard (tenant_id, account_id, environment, agent_timeout)
             VALUES ($1, $2, 'paper', false)",
        )
        .bind(w.tenant().as_uuid())
        .bind(w.account().as_uuid())
        .execute(&w.owner)
        .await
        .unwrap();
        assert_eq!(
            storage::guards::current_or_on(&w.pool, w.tenant(), w.account()).await,
            Guards {
                agent_timeout: false,
                ..Guards::default()
            }
        );
        assert_eq!(after_deadline(&w).await, "Researching");
    }
}
