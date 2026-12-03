//! Position supervision (deterministic, role-7 lane): exit rules and protection, each followed by
//! dispatch until nothing more follows.
use crate::{dispatch, WorkerCtx};
use domain::ids::TenantId;
use storage::clock::RunState;

/// Stop placement, its single retry and the exit unblocked by a cancel all fit in a few rounds.
const ROUNDS: usize = 4;

/// A fenced writer drops the account and passes `Fenced` on, so that the rest of the step does not
/// run for an account another process owns.
pub(crate) async fn run(ctx: &WorkerCtx, tenant: TenantId, run: &RunState) -> anyhow::Result<()> {
    let Some(epoch) = ctx.epochs.lock().await.get(&run.account_id).copied() else {
        return Ok(());
    };
    let result = rounds(ctx, tenant, run, epoch).await;
    if result.as_ref().is_err_and(crate::is_fenced) {
        ctx.epochs.lock().await.remove(&run.account_id);
    }
    result
}

/// [`run`] for a Market run: the exit rules read the close of `closed_bar`, the last real bar
/// whose close is known on the wall clock (none before the first minute has closed), at the
/// worker's wall clock: an entry past its intent expiry is cancelled (R3-8), the time stop is due
/// on the wall clock and a held position is flattened before the close (R3-2 / R2-11). An
/// overnight paper position (design 5 / 9) is not flattened: between sessions it rests on its
/// `gtc` stop and its session time stop is sent in the session once due
/// (`storage::positions::market_exit`).
pub(crate) async fn run_close(
    ctx: &WorkerCtx,
    tenant: TenantId,
    run: &RunState,
    closed_bar: Option<u32>,
) -> anyhow::Result<()> {
    let Some(epoch) = ctx.epochs.lock().await.get(&run.account_id).copied() else {
        return Ok(());
    };
    let now = ctx.clock.now();
    withdraw_if_expired(ctx, tenant, run.environment, run.account_id, now).await;
    let result = rounds_from(ctx, tenant, run, epoch, closed_bar, Some(now)).await;
    if result.as_ref().is_err_and(crate::is_fenced) {
        ctx.epochs.lock().await.remove(&run.account_id);
    }
    result
}

/// On a live account whose live authority has expired (wall clock `now`) but which nothing has
/// re-locked yet, queues the cancel of its working entries so they do not wait for an API read
/// (R1-4b). The rounds that follow send the cancels. A failure is logged and never holds back
/// the supervision of the position (stops, exits and flatten still run).
async fn withdraw_if_expired(
    ctx: &WorkerCtx,
    tenant: TenantId,
    environment: domain::enums::Environment,
    account: domain::ids::AccountId,
    now: chrono::DateTime<chrono::Utc>,
) {
    if environment != domain::enums::Environment::Live {
        return;
    }
    // User decision D3: an exits-only worker (no DESK_LIVE_TRADING) cancels every working live
    // entry, whatever the live authority says.
    if !ctx.cfg.live_trading && ctx.cfg.gateway == domain::enums::GatewayKind::AlpacaLive {
        match storage::live_access::withdraw_entries_exits_only(&ctx.pool, tenant, account).await {
            Ok(0) => {}
            Ok(n) => tracing::info!(account = %account, n, "exits-only: live entries withdrawn"),
            Err(e) => {
                tracing::warn!(account = %account, error = %e, "exits-only withdrawal failed")
            }
        }
        return;
    }
    match storage::live_access::withdraw_expired_entries(&ctx.pool, tenant, account, now).await {
        Ok(0) => {}
        Ok(n) => {
            tracing::info!(account = %account, n, "live authority expired: entries withdrawn")
        }
        Err(e) => {
            tracing::warn!(account = %account, error = %e, "live expiry withdrawal failed")
        }
    }
}

async fn rounds(
    ctx: &WorkerCtx,
    tenant: TenantId,
    run: &RunState,
    epoch: i64,
) -> anyhow::Result<()> {
    rounds_from(ctx, tenant, run, epoch, Some(run.clock.bar), None).await
}

async fn rounds_from(
    ctx: &WorkerCtx,
    tenant: TenantId,
    run: &RunState,
    epoch: i64,
    close_of: Option<u32>,
    now: Option<chrono::DateTime<chrono::Utc>>,
) -> anyhow::Result<()> {
    let mut close_of = close_of;
    for _ in 0..ROUNDS {
        let queued = match now {
            Some(now) => {
                storage::positions::supervise_market_fenced(
                    &ctx.pool, tenant, run.run_id, close_of, epoch, now,
                )
                .await?
            }
            None => {
                // The wall time lets storage measure how long shares have sat uncovered at a
                // real venue (a fixture run's own clock is simulated time); the simulator ignores it.
                storage::positions::supervise_fenced_at(
                    &ctx.pool,
                    tenant,
                    run.run_id,
                    close_of,
                    epoch,
                    ctx.clock.now(),
                )
                .await?
            }
        };
        let sent = dispatch::drain(ctx, tenant, run.account_id).await?;
        close_of = None;
        if queued == 0 && sent == 0 {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::duplicate_mod)] // dispatch, settle and supervisor tests share these helpers
#[path = "../../../crates/storage/tests/b1/support.rs"]
mod support;

#[cfg(test)]
mod tests {
    use super::*;

    use super::support::*;
    use crate::WorkerConfig;
    use brokers::simulator::SimulatorAdapter;
    use domain::enums::GatewayKind;
    use domain::fixture::SessionFixture;
    use sqlx::PgPool;
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;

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

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn supervisor_stops_a_fenced_account_and_queues_nothing(owner: PgPool) {
        let w = world(owner).await;
        let acquire =
            || storage::lease::acquire(&w.pool, w.tenant(), w.account(), World::ENV, "w1");
        let stale = acquire().await.unwrap();
        let run_ = w.run(2001, 11, "approved").await;
        let entry = w.entry(&run_).await;
        let fill = brokers::BrokerFill {
            execution_id: "E1".into(),
            client_order_id: Some(entry.client),
            side: execution::Side::Buy,
            qty: 10,
            price: dec("50.00"),
            fee: dec("0.10"),
            venue_time: at(12),
            raw_digest: "sha256:raw".into(),
            symbol: None,
        };
        storage::booking::book_execution(&w.pool, w.tenant(), w.account(), World::ENV, &fill, None)
            .await
            .unwrap();
        // Another writer takes the account over.
        acquire().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(&w, dir.path());
        ctx.epochs.lock().await.insert(w.account(), stale);
        let state = storage::clock::run_state(&w.pool, w.tenant(), run_.id)
            .await
            .unwrap();

        let result = run(&ctx, w.tenant(), &state).await;
        assert_eq!(
            w.count("SELECT count(*) FROM desk.order_intent WHERE kind <> 'entry'")
                .await,
            0,
            "a stale writer queues nothing"
        );
        assert!(
            result.as_ref().is_err_and(crate::is_fenced),
            "the step stops: {result:?}"
        );
        assert!(!ctx.epochs.lock().await.contains_key(&w.account()));
        // Without a lease the account is skipped.
        run(&ctx, w.tenant(), &state).await.expect("skipped");
    }

    /// R1-4b: on a live account, an expired live authority withdraws working entries from the
    /// supervisor's own pass (no API read needed); protection stays; paper is never touched.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_expired_live_authority_withdraws_working_entries(owner: PgPool) {
        use domain::live::{ExpiryChoice, LiveAuthority, LiveLimits};
        use storage::live_access::{self, BrokerInput, BrokerReading, LiveBroker};
        let w = world(owner).await;
        let api = storage::testkit::role_pool(&w.owner, "desk_api").await;
        let (tenant, user, paper, mandate, live) = (
            w.tenant(),
            w.seed.ids.user,
            w.seed.ids.paper_account,
            w.seed.ids.mandate,
            w.seed.ids.live_account,
        );
        // Years ahead of the database clock (the unlock trigger reads the database's now()).
        let now: chrono::DateTime<chrono::Utc> = "2036-12-01T15:00:00Z".parse().unwrap();
        live_access::save_broker(
            &api,
            tenant,
            user,
            BrokerInput {
                broker: LiveBroker::Alpaca,
                alias: "Main".into(),
                credential_ref: "vault:alpaca-live".into(),
            },
            true,
            now,
        )
        .await
        .unwrap();
        sqlx::raw_sql(&format!(
            "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
               mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
               idempotency_key, request_hash, created_at)
             VALUES ('{tenant}', '00000000-0000-4000-8000-0000000000a1', 'R-3001', '{paper}',
               'paper', '{mandate}', 1, 'full_team', 'earnings-session', 'test', 'Closed', '[]',
               'proof-run', 'h', now());
             INSERT INTO desk.receipt_revision (tenant_id, run_id, revision, trade_id, status, body,
               journal_watermark, usage_watermark)
             VALUES ('{tenant}', '00000000-0000-4000-8000-0000000000a1', 1, gen_random_uuid(),
               'final', '{{\"net_contribution\":\"26.40\",\"open_quantity\":0,
                          \"reconciled_at\":\"2026-11-20T16:00:00Z\"}}', 'j', 'u');"
        ))
        .execute(&w.owner)
        .await
        .unwrap();
        let limits = LiveLimits {
            capital: rust_decimal_macros::dec!(2050),
            planned_loss: rust_decimal_macros::dec!(25),
            stress_limit: rust_decimal_macros::dec!(55),
            daily_loss: rust_decimal_macros::dec!(100),
        };
        live_access::save_limits(&api, tenant, user, limits, true, now)
            .await
            .unwrap();
        live_access::save_authority(
            &api,
            tenant,
            user,
            LiveAuthority::Review,
            ExpiryChoice::Days7,
            true,
            now,
        )
        .await
        .unwrap();
        let reading = BrokerReading {
            broker_account_ref: "PA-LIVE-0001".into(),
            cash: rust_decimal_macros::dec!(5000.00),
            positions: Vec::new(),
        };
        live_access::unlock(&api, tenant, user, "GO LIVE", reading, true, now)
            .await
            .unwrap();
        let intent = |kind: &'static str| {
            let owner = w.owner.clone();
            async move {
                let id = uuid::Uuid::new_v4();
                let (side, order_type, limit) = match kind {
                    "entry" => ("buy", "limit", "'189.40'"),
                    _ => ("sell", "market", "NULL"),
                };
                sqlx::raw_sql(&format!(
                    "INSERT INTO desk.order_intent (tenant_id, account_id, environment, intent_id,
                       client_order_id, kind, side, order_type, decision_digest, strategy_digest,
                       instrument_id, quantity, limit_usd, fee_cap_usd, expires_at, state,
                       leaves_qty, gateway)
                     VALUES ('{tenant}', '{live}', 'live', '{id}', 'desk-{}', '{kind}', '{side}',
                       '{order_type}', 'sha256:d', 'sha256:s', 'AAPL', 5, {limit}, 1,
                       now() + interval '1 day', 'acknowledged', 5, 'alpaca_live')",
                    id.simple()
                ))
                .execute(&owner)
                .await
                .unwrap();
                id
            }
        };
        let entry = intent("entry").await;
        let stop = intent("protective").await;
        let state_of = |id: uuid::Uuid| {
            let owner = w.owner.clone();
            async move {
                sqlx::query_scalar::<_, String>(
                    "SELECT state FROM desk.order_intent WHERE intent_id = $1",
                )
                .bind(id)
                .fetch_one(&owner)
                .await
                .unwrap()
            }
        };
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(&w, dir.path());
        let later = now + chrono::Duration::days(8);
        // A paper run never touches the live book; before the expiry nothing changes.
        withdraw_if_expired(&ctx, tenant, World::ENV, live, later).await;
        withdraw_if_expired(&ctx, tenant, domain::enums::Environment::Live, live, now).await;
        assert_eq!(state_of(entry).await, "acknowledged");
        withdraw_if_expired(&ctx, tenant, domain::enums::Environment::Live, live, later).await;
        assert_eq!(state_of(entry).await, "cancel_pending");
        assert_eq!(state_of(stop).await, "acknowledged", "protection stays");
    }
}
