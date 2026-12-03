//! Owner: task B1. Fixture session driver, and (BE-MARKET4) the wall-clock driver of Market runs.
//!
//! One step processes the run's current bar to quiescence: venue reports are booked, the
//! supervisor reacts to the close, commands are dispatched and the bar's facts are settled. All
//! of it is idempotent, so a restarted worker simply processes the bar again.
//!
//! A Market run's bar is the minute of the regular session at the worker's wall clock
//! (`storage::clock::market_tick`); the supervisor evaluates the stop, scale-out, trailing exit
//! and time stop on the last closed real bar, and the session close ends a run that never
//! traded. Fixture pacing is unchanged.
use crate::{dispatch, gateway, settle, supervisor, WorkerCtx};
use domain::enums::PaceMode;
use domain::ids::{RunId, TenantId};
use std::time::Duration;
use storage::clock::RunState;

/// How often a held or paused run is looked at again.
pub(crate) const POLL: Duration = Duration::from_millis(200);

/// Where a step left the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    /// The clock has ended.
    Done,
    /// Held at a barrier, paused or at the last bar.
    Waiting,
    /// The next bar may be processed after this delay.
    Ready(Duration),
}

fn delay(run: &RunState) -> Duration {
    let clock = &run.clock;
    match clock.pace_mode {
        PaceMode::Instant => Duration::ZERO,
        PaceMode::Seed if clock.bar < 10 => Duration::ZERO,
        _ => Duration::from_millis(u64::from(clock.pace_ms / u32::from(clock.speed.max(1)))),
    }
}

/// Moves the clock one bar past `tick_from` (the bar the previous step processed) if nothing
/// holds it and the clock is still there, then processes the current bar. Returns where the run
/// was left and the bar this step processed (`None` when it processed none), to be passed as the
/// next step's `tick_from`.
///
/// Determinism (FIX3, seed-42 replays): the clock can be moved by someone else between two steps
/// (T1 moves a fixture run to its approval resume bar in the approval transaction). Ticking from
/// the bar read at the start of the step would then skip that bar unprocessed, and an approved
/// entry would go out one bar late depending on whether the next step or the pass-level drain
/// came first. Ticking only from the bar this worker processed makes every bar processed before
/// the clock leaves it. `None` (first step, after an error, after a restart) never advances.
pub(crate) async fn step(
    ctx: &WorkerCtx,
    tenant: TenantId,
    run_id: RunId,
    tick_from: Option<u32>,
) -> anyhow::Result<(Step, Option<u32>)> {
    let run = storage::clock::run_state(&ctx.pool, tenant, run_id).await?;
    if run.clock.terminal {
        return Ok((Step::Done, None));
    }
    if run.fixture.is_none() {
        return market_step(ctx, tenant, run).await.map(|s| (s, None));
    }
    let account = run.account_id;
    // Another worker's account is left alone until its lease lapses.
    if !crate::ensure_account(ctx, tenant, account, run.environment).await? {
        return Ok((Step::Waiting, None));
    }
    let result = held_step(ctx, tenant, run, tick_from).await;
    if result.as_ref().is_err_and(crate::is_fenced) {
        crate::release(ctx, account).await;
    }
    result
}

/// The step of a run whose account this worker holds.
async fn held_step(
    ctx: &WorkerCtx,
    tenant: TenantId,
    mut run: RunState,
    tick_from: Option<u32>,
) -> anyhow::Result<(Step, Option<u32>)> {
    let run_id = run.run_id;
    // A fenced writer stops before it moves the clock or books anything.
    let epoch = crate::held_epoch(ctx, run.account_id).await?;
    storage::lease::verify(&ctx.pool, tenant, run.account_id, epoch).await?;
    if let Some(from) = tick_from {
        // Refused unless the clock is still at the bar this worker processed last.
        if storage::clock::advance_if_fenced(&ctx.pool, tenant, run.account_id, epoch, run_id, from)
            .await?
        {
            run = storage::clock::run_state(&ctx.pool, tenant, run_id).await?;
        }
    }
    // The bar processed below (the clock may still move under it: then it is processed again).
    let processed = run.clock.bar;
    gateway::adapter_for(ctx, tenant, &run).await?;
    dispatch::drain(ctx, tenant, run.account_id).await?;
    supervisor::run(ctx, tenant, &run).await?;
    let run = storage::clock::run_state(&ctx.pool, tenant, run_id).await?;
    settle::unfilled(ctx, tenant, &run).await?;
    storage::clock::settle_bar_fenced(&ctx.pool, tenant, run.account_id, epoch, run_id).await?;
    settle::deadline(ctx, tenant, &run).await?;

    let run = storage::clock::run_state(&ctx.pool, tenant, run_id).await?;
    let step = if run.clock.terminal {
        Step::Done
    } else if run.clock.paused
        || run.clock.bar >= run.clock.last_bar
        || storage::clock::held(run.clock.bar, run.decision.as_ref())
    {
        Step::Waiting
    } else {
        Step::Ready(delay(&run))
    };
    Ok((step, Some(processed)))
}

/// How often a Market run is looked at: well inside one session minute.
pub(crate) const MARKET_POLL: Duration = Duration::from_secs(1);

/// One step of a Market run on the wall clock.
async fn market_step(ctx: &WorkerCtx, tenant: TenantId, run: RunState) -> anyhow::Result<Step> {
    let account = run.account_id;
    // A Market run trades a real symbol through a shared venue adapter, never the simulator.
    if ctx.cfg.gateway == domain::enums::GatewayKind::Simulator {
        return Ok(Step::Waiting);
    }
    if !crate::ensure_account(ctx, tenant, account, run.environment).await? {
        return Ok(Step::Waiting);
    }
    let result = async {
        let epoch = crate::held_epoch(ctx, account).await?;
        storage::lease::verify(&ctx.pool, tenant, account, epoch).await?;
        let tick = storage::clock::market_tick_fenced(
            &ctx.pool,
            tenant,
            account,
            epoch,
            run.run_id,
            ctx.clock.now(),
        )
        .await?;
        if tick.terminal {
            return Ok(Step::Done);
        }
        dispatch::drain(ctx, tenant, account).await?;
        // Overnight-paper design 9: once fills the worker missed are booked (a stop filled
        // overnight leaves the run flat, and a flat run never rolls), a held overnight run rolls
        // into every session that opened since its clock's, one row each, so a time stop overdue
        // after downtime is due at once. Intraday runs roll nothing.
        let rolled = storage::run_session::roll_due_fenced(
            &ctx.pool,
            tenant,
            account,
            epoch,
            run.run_id,
            ctx.clock.now(),
        )
        .await?;
        let tick = if rolled > 0 {
            corporate_actions_after_roll(ctx, tenant, run.run_id).await;
            storage::clock::market_tick_fenced(
                &ctx.pool,
                tenant,
                account,
                epoch,
                run.run_id,
                ctx.clock.now(),
            )
            .await?
        } else {
            tick
        };
        let run = storage::clock::run_state(&ctx.pool, tenant, run.run_id).await?;
        supervisor::run_close(ctx, tenant, &run, tick.closed_bar).await?;
        let run = storage::clock::run_state(&ctx.pool, tenant, run.run_id).await?;
        settle::unfilled(ctx, tenant, &run).await?;
        let tick = storage::clock::market_tick_fenced(
            &ctx.pool,
            tenant,
            account,
            epoch,
            run.run_id,
            ctx.clock.now(),
        )
        .await?;
        Ok(if tick.terminal {
            Step::Done
        } else {
            Step::Ready(MARKET_POLL)
        })
    }
    .await;
    if result.as_ref().is_err_and(crate::is_fenced) {
        crate::release(ctx, account).await;
    }
    result
}

/// How far ahead the read after a roll looks for ex-dates: past the longest hold (10 sessions)
/// plus one, in calendar days.
const CORPORATE_ACTION_DAYS: u64 = 16;

/// Overnight-paper design 8: after a roll, the held symbol's corporate actions are read so the
/// supervisor sees an ex-date before it arrives. Never blocks the step: a failed read is logged,
/// and the supervisor treats a missing read as a reason to exit before an ex-date, not to hold.
/// The Alpaca corporate-actions path was never exercised against the real service.
async fn corporate_actions_after_roll(ctx: &WorkerCtx, tenant: TenantId, run: RunId) {
    let data = ctx.cfg.alpaca.as_ref().map(|a| {
        brokers::alpaca_data::AlpacaDataClient::new(
            brokers::alpaca_data::AlpacaDataConfig::new(
                brokers::alpaca_data::AlpacaDataVenue::Paper,
                a.key_id.clone(),
                a.secret.clone(),
            ),
            ctx.clock.clone(),
        )
    });
    let result = match data {
        Some(Ok(data)) => read_after_roll(&ctx.pool, &data, tenant, run, ctx.clock.now()).await,
        Some(Err(e)) => Err(e.into()),
        None => Err(anyhow::anyhow!("no Alpaca paper configuration")),
    };
    if let Err(e) = result {
        tracing::warn!(%run, error = %e, "corporate-action read after the session roll failed");
    }
}

/// Reads the corporate actions of `run`'s symbol from its connection, from today (New York)
/// through today plus [`CORPORATE_ACTION_DAYS`].
pub(crate) async fn read_after_roll(
    pool: &sqlx::PgPool,
    data: &brokers::alpaca_data::AlpacaDataClient,
    tenant: TenantId,
    run: RunId,
    now: chrono::DateTime<chrono::Utc>,
) -> anyhow::Result<crate::corporate_actions::ReadReport> {
    let (connection, symbol) = storage::run_session::market_source(pool, tenant, run)
        .await?
        .ok_or_else(|| anyhow::anyhow!("run {run} is not a Market run"))?;
    let today = now
        .with_timezone(&domain::live::us_eastern_offset(now.date_naive()))
        .date_naive();
    let through = today + chrono::Days::new(CORPORATE_ACTION_DAYS);
    crate::corporate_actions::read_once(pool, data, tenant, connection, &[symbol], now, through)
        .await
}

/// Drives one run until its clock ends or the worker shuts down.
pub async fn run_fixture_session(
    ctx: &WorkerCtx,
    tenant: TenantId,
    run: RunId,
) -> anyhow::Result<()> {
    let mut tick_from = None;
    while !ctx.shutdown.is_cancelled() {
        let (step, processed) = step(ctx, tenant, run, tick_from).await?;
        tick_from = processed;
        let wait = match step {
            Step::Done => break,
            Step::Waiting => POLL,
            Step::Ready(delay) => delay,
        };
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = ctx.shutdown.cancelled() => {}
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
    use super::support::*;
    use super::*;
    use crate::WorkerConfig;
    use brokers::simulator::SimulatorAdapter;
    use domain::enums::GatewayKind;
    use domain::fixture::SessionFixture;
    use sqlx::PgPool;
    use std::path::Path;
    use std::sync::Arc;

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

    async fn bar(w: &World, run: &Run) -> i64 {
        w.count(&format!(
            "SELECT bar::bigint FROM desk.run_clock WHERE run_id = '{}'",
            run.id
        ))
        .await
    }

    /// FIX3 (seed-42 determinism): a bar the clock was moved to by someone else (T1 moves an
    /// approved fixture run to its resume bar) is processed before the clock leaves it. Ticking
    /// from the bar read at the start of the step skipped it, and the approved entry then went
    /// out one bar late whenever the next step came before the pass-level drain.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_bar_moved_to_from_outside_is_processed_before_the_clock_leaves_it(owner: PgPool) {
        let w = world(owner).await;
        let run = w.run(2001, 11, "approved").await;
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(&w, dir.path());
        let (_, processed) = step(&ctx, w.tenant(), run.id, None).await.unwrap();
        assert_eq!(processed, Some(11));
        assert_eq!(bar(&w, &run).await, 11, "the first step never advances");
        // The clock is moved forward between two steps by someone else.
        sqlx::query("UPDATE desk.run_clock SET bar = 12 WHERE run_id = $1")
            .bind(run.id.as_uuid())
            .execute(&w.owner)
            .await
            .unwrap();
        let (_, processed) = step(&ctx, w.tenant(), run.id, Some(11)).await.unwrap();
        assert_eq!(processed, Some(12), "bar 12 is processed");
        assert_eq!(
            bar(&w, &run).await,
            12,
            "not ticked past an unprocessed bar"
        );
        let (_, processed) = step(&ctx, w.tenant(), run.id, Some(12)).await.unwrap();
        assert_eq!(processed, Some(13));
        assert_eq!(bar(&w, &run).await, 13, "then the clock moves on");
    }

    /// Overnight-paper design 8 and 9: after a roll the held symbol's corporate actions are read
    /// from its connection through today plus 16 days; a refused read is an error the caller
    /// only logs, and it stores nothing.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn after_a_roll_the_held_symbols_corporate_actions_are_read(owner: PgPool) {
        use brokers::alpaca_data::{AlpacaDataClient, AlpacaDataConfig, AlpacaDataVenue};
        use wiremock::matchers::{method, path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let w = world(owner).await;
        let run = w.run(2001, 11, "approved").await;
        // A Market run of AAPL on the paper connection (test setup only; the run source is
        // frozen by a trigger the owner lifts here).
        let mut o = w.owner.begin().await.unwrap();
        for sql in [
            "SET LOCAL session_replication_role = replica",
            "UPDATE desk.workflow_run SET run_source = 'market', fixture = NULL,
                    market_symbol = 'AAPL',
                    market_connection_id = (SELECT connection_id FROM desk.broker_connection
                                             WHERE broker = 'alpaca' AND environment = 'paper'
                                             ORDER BY connection_id LIMIT 1)",
            "SET LOCAL session_replication_role = origin",
        ] {
            sqlx::query(sql).execute(&mut *o).await.unwrap();
        }
        o.commit().await.unwrap();
        let now: chrono::DateTime<chrono::Utc> = "2026-12-03T15:00:00Z".parse().unwrap();
        let client = |server: &MockServer| {
            AlpacaDataClient::new(
                AlpacaDataConfig {
                    data_url: server.uri(),
                    trading_url: server.uri(),
                    allow_loopback_for_tests: true,
                    ..AlpacaDataConfig::new(AlpacaDataVenue::Paper, "PK".into(), "s".into())
                },
                Arc::new(domain::time::FixedClock(now)),
            )
            .unwrap()
        };

        let ok = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/corporate-actions"))
            .and(query_param("symbols", "AAPL"))
            .and(query_param("start", "2026-12-03"))
            .and(query_param("end", "2026-12-19"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "corporate_actions": {"cash_dividends": [
                    {"symbol": "AAPL", "rate": 0.26, "ex_date": "2026-12-10"}
                ]},
                "next_page_token": null
            })))
            .expect(1)
            .mount(&ok)
            .await;
        let report = read_after_roll(&w.pool, &client(&ok), w.tenant(), run.id, now)
            .await
            .unwrap();
        assert_eq!((report.symbols_read, report.actions_stored), (1, 1));

        let refused = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&refused)
            .await;
        let next = now + chrono::Duration::days(1);
        assert!(
            read_after_roll(&w.pool, &client(&refused), w.tenant(), run.id, next)
                .await
                .is_err()
        );
        assert_eq!(
            w.count("SELECT count(*) FROM desk.corporate_action_read")
                .await,
            1,
            "the refused read stored nothing"
        );
    }
}
