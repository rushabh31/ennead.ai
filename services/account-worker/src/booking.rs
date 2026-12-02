//! Venue reports into the books.
use crate::WorkerCtx;
use brokers::{BrokerAdapter, BrokerError, BrokerEvent, BrokerFeeCorrection, BrokerFill};
use chrono::{DateTime, Utc};
use domain::enums::{Environment, GatewayKind};
use domain::ids::{AccountId, RunId, TenantId};
use storage::booking::VenueBinding;
use storage::clock::RunState;
use storage::StorageError;

async fn book(
    ctx: &WorkerCtx,
    tenant: TenantId,
    run: &RunState,
    fill: &BrokerFill,
) -> anyhow::Result<()> {
    // A simulated fill's bar follows from its venue time; other venues use the run clock.
    let bar = (ctx.cfg.gateway != GatewayKind::Simulator).then_some(run.clock.bar);
    storage::booking::book_execution_fenced(
        &ctx.pool,
        tenant,
        run.account_id,
        run.environment,
        fill,
        bar,
        crate::held_epoch(ctx, run.account_id).await?,
    )
    .await?;
    Ok(())
}

/// Books a venue fee correction on the run that owns its execution: `run` for a per-run venue,
/// else looked up. A correction no run can be charged with never stops a sync.
pub(crate) async fn book_correction(
    ctx: &WorkerCtx,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    run: Option<RunId>,
    correction: &BrokerFeeCorrection,
) -> anyhow::Result<()> {
    let epoch = crate::held_epoch(ctx, account).await?;
    // R2-13: a fee the venue canceled is never charged; one booked before is reversed. The
    // reversal is keyed by the activity and idempotent, so the canceled activity listed again
    // by every sweep reverses it once.
    if correction.canceled {
        if let Some(activity) = correction.correction_id.as_deref() {
            if storage::booking::reverse_venue_fee_fenced(
                &ctx.pool, tenant, account, activity, epoch,
            )
            .await?
            {
                tracing::info!(%activity, "canceled venue fee reversed");
            }
        }
        return Ok(());
    }
    // An undated regulatory fee (no execution) naming a symbol and day belongs to the one run
    // that sold that symbol that day; with no single such run it stays at account level.
    if let (Some(symbol), Some(date), None) = (&correction.symbol, correction.venue_date(), run) {
        if correction.execution_id.is_empty() {
            if let Some((seller, execution)) =
                storage::dispatch::sole_seller_on(&ctx.pool, tenant, account, symbol, date).await?
            {
                let on_sell = BrokerFeeCorrection {
                    execution_id: execution,
                    ..correction.clone()
                };
                return book_on_run(ctx, tenant, seller, &on_sell, epoch).await;
            }
        }
    }
    let execution = &correction.execution_id;
    let run = match run {
        Some(run) => Some(run),
        None if execution.is_empty() => None,
        None => storage::booking::execution_run(&ctx.pool, tenant, account, execution).await?,
    };
    let Some(run) = run else {
        storage::booking::note_unattributed_fee_fenced(
            &ctx.pool, tenant, account, env, correction, epoch,
        )
        .await?;
        return Ok(());
    };
    book_on_run(ctx, tenant, run, correction, epoch).await
}

/// Charges a fee correction to `run`'s execution.
async fn book_on_run(
    ctx: &WorkerCtx,
    tenant: TenantId,
    run: RunId,
    correction: &BrokerFeeCorrection,
    epoch: i64,
) -> anyhow::Result<()> {
    let execution = &correction.execution_id;
    match storage::booking::book_fee_correction_fenced(&ctx.pool, tenant, run, correction, epoch)
        .await
    {
        Ok(_) => Ok(()),
        // Its execution is not booked (yet): the next sync lists the correction again.
        Err(StorageError::NotFound("execution")) => {
            tracing::warn!(%execution, fee = %correction.fee, "fee correction for no booked execution");
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

/// Books the reports of a venue in order. Order status reports are not applied here: command
/// responses and lookups are authoritative for order state.
pub(crate) async fn apply_events(
    ctx: &WorkerCtx,
    tenant: TenantId,
    run: &RunState,
    adapter: &dyn BrokerAdapter,
    events: Vec<BrokerEvent>,
) -> anyhow::Result<()> {
    for event in events {
        match event {
            BrokerEvent::Fill(fill) => book(ctx, tenant, run, &fill).await?,
            BrokerEvent::FeeCorrection {
                execution_id,
                fee,
                correction_id,
            } => {
                let correction = BrokerFeeCorrection {
                    execution_id,
                    fee,
                    correction_id,
                    ..BrokerFeeCorrection::default()
                };
                let (account, env) = (run.account_id, run.environment);
                book_correction(ctx, tenant, account, env, Some(run.run_id), &correction).await?;
            }
            BrokerEvent::Disconnected => {
                tracing::warn!(run = %run.run_id, "venue event stream disconnected");
            }
            // Reports were lost while disconnected.
            BrokerEvent::Reconnected => sync_fills(ctx, tenant, run, adapter).await?,
            BrokerEvent::Ack { .. }
            | BrokerEvent::Canceled { .. }
            | BrokerEvent::CancelRejected { .. }
            | BrokerEvent::Rejected { .. }
            | BrokerEvent::Replaced { .. } => {}
        }
    }
    Ok(())
}

/// Books every execution and fee correction a shared broker account lists, external executions
/// included, if `account` is the one it serves. Order fills are dated by their own run's clock.
///
/// While the binding is ambiguous a critical break stays open and only the account's own orders
/// are booked. One fill that cannot be booked opens a critical break and does not hold up the
/// others; a listing the adapter cannot read (schema drift) opens one too, without failing the
/// sync, so that recovery and the protection of open positions go on.
pub(crate) async fn sync_shared(
    ctx: &WorkerCtx,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    adapter: &dyn BrokerAdapter,
) -> anyhow::Result<()> {
    let gateway = ctx.cfg.gateway;
    let binding = storage::booking::venue_binding(&ctx.pool, tenant, account, gateway).await?;
    match binding {
        VenueBinding::NotBound => return Ok(()),
        VenueBinding::Ambiguous { candidates } => {
            let problem = format!(
                "The {} broker account is bound to {candidates} desk accounts: only this \
                 account's own orders are booked until one binding remains.",
                gateway.as_str()
            );
            storage::booking::open_binding_break(&ctx.pool, tenant, account, gateway, &problem)
                .await?;
        }
        VenueBinding::Bound => {
            storage::booking::resolve_binding_break(&ctx.pool, tenant, account, gateway).await?;
        }
    }
    // R2-9: from the stored cursor, not the whole history every time.
    let start = storage::booking::fill_cursor(&ctx.pool, tenant, account, gateway).await?;
    let mut cursor = start.clone();
    let mut corrections = Vec::new();
    // The cursor may move up to the newest listed fill, never past one that was not booked, and
    // not at all after a listing that could not be read or while external fills are held back.
    let mut newest: Option<DateTime<Utc>> = None;
    let mut unbooked: Option<DateTime<Utc>> = None;
    let mut complete = binding == VenueBinding::Bound;
    let mut skipped: Vec<String> = Vec::new();
    loop {
        let page = match adapter.list_fills(cursor.clone()).await {
            Ok(page) => page,
            Err(BrokerError::SchemaDrift(detail)) => {
                tracing::error!(%account, %detail, "venue fill listing unreadable");
                storage::booking::note_schema_drift(&ctx.pool, tenant, account, "fills", &detail)
                    .await?;
                complete = false;
                break;
            }
            Err(error) => return Err(error.into()),
        };
        for fill in &page.fills {
            newest = newest.max(Some(fill.venue_time));
        }
        let new = storage::booking::unseen(&ctx.pool, tenant, account, &page.fills).await?;
        for fill in &new {
            if let Err(error) = book_shared(ctx, tenant, account, env, fill).await {
                if crate::is_fenced(&error) {
                    return Err(error);
                }
                tracing::error!(%error, execution = %fill.execution_id, "fill not booked");
                unbooked = Some(unbooked.map_or(fill.venue_time, |u| u.min(fill.venue_time)));
                let reason = format!("{error:#}");
                storage::booking::note_unbooked_fill(&ctx.pool, tenant, account, fill, &reason)
                    .await?;
            }
        }
        for activity in &page.unreadable {
            if unreadable_is_ours(ctx, tenant, account, activity).await? {
                tracing::error!(%account, activity = %activity.activity_id,
                    detail = %activity.detail, "desk fill activity unreadable: not booked");
                storage::booking::note_unreadable_fill(&ctx.pool, tenant, account, activity)
                    .await?;
                skipped.push(activity.activity_id.clone());
            } else {
                tracing::warn!(%account, activity = %activity.activity_id,
                    detail = %activity.detail, "foreign fill activity unreadable: skipped");
            }
        }
        corrections.extend(page.fee_corrections);
        match page.next_cursor {
            Some(next) if cursor.as_ref() != Some(&next) => cursor = Some(next),
            _ => break,
        }
    }
    // FIX3-EXEC: an unreadable desk fill holds the cursor at it for as long as its break is open,
    // so that every sweep lists it again; the readable fills around it are booked meanwhile. One
    // without a time holds the cursor where it is. A complete listing that no longer reports it
    // unreadable resolves it (it was booked, or deduplicated, like any other fill).
    let mut hold_all = false;
    for (activity, at) in storage::booking::unreadable_fills(&ctx.pool, tenant, account).await? {
        if complete && !skipped.contains(&activity) {
            storage::booking::resolve_unreadable_fill(&ctx.pool, tenant, account, &activity)
                .await?;
            continue;
        }
        match at {
            Some(at) => unbooked = Some(unbooked.map_or(at, |u| u.min(at))),
            None => hold_all = true,
        }
    }
    if complete && !hold_all {
        if let Some(after) = next_cursor(start.as_deref(), newest, unbooked) {
            let epoch = crate::held_epoch(ctx, account).await?;
            storage::booking::save_fill_cursor(&ctx.pool, tenant, account, gateway, after, epoch)
                .await?;
        }
    }
    // After every page: a correction may be listed ahead of its execution.
    for correction in &corrections {
        book_correction(ctx, tenant, account, env, None, correction).await?;
    }
    // Every booking pass, the per-run sync and the reconcile sweep alike, re-checks the calibrations
    // this account's runs used: a run closed by the sweep is judged on this pass, not the next one.
    if let Err(e) = crate::calibration_monitor::after_booking(&ctx.pool, tenant, account).await {
        tracing::warn!(error = %e, "calibration monitor");
    }
    Ok(())
}

/// Whether an unreadable fill activity may be a fill of `account`'s own orders: its order is one
/// of the account's intents, or the venue did not show whose order it is (never taken for a
/// foreign one). Another account's or a foreign order's activity is skipped (review A: a foreign
/// fractional order's whole-share fill has a fractional cumulative quantity).
async fn unreadable_is_ours(
    ctx: &WorkerCtx,
    tenant: TenantId,
    account: AccountId,
    activity: &brokers::UnreadableFill,
) -> anyhow::Result<bool> {
    let Some(client) = &activity.client_order_id else {
        return Ok(true);
    };
    Ok(storage::booking::order_owner(&ctx.pool, tenant, client)
        .await?
        .is_some_and(|owner| owner.account_id == account))
}

/// How far behind the newest listed fill the stored cursor stays: a venue may list an execution
/// a little after a later one. Re-listed fills are deduplicated by the inbox.
const CURSOR_MARGIN: chrono::TimeDelta = chrono::TimeDelta::minutes(15);

/// The next stored fill cursor: the newest listed fill, held back to the oldest fill that could
/// not be booked, less [`CURSOR_MARGIN`]; `None` to keep the current one (nothing listed, or it
/// would move backwards).
fn next_cursor(
    current: Option<&str>,
    newest: Option<DateTime<Utc>>,
    unbooked: Option<DateTime<Utc>>,
) -> Option<DateTime<Utc>> {
    let upto = match (newest, unbooked) {
        (Some(n), Some(u)) => n.min(u),
        (Some(n), None) => n,
        (None, _) => return None,
    };
    let after = upto - CURSOR_MARGIN;
    let current = current
        .and_then(|c| DateTime::parse_from_rfc3339(c).ok())
        .map(|c| c.with_timezone(&Utc));
    current.is_none_or(|c| after > c).then_some(after)
}

pub(crate) async fn book_shared(
    ctx: &WorkerCtx,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    fill: &BrokerFill,
) -> anyhow::Result<()> {
    let gateway = ctx.cfg.gateway;
    if !storage::booking::belongs_to_account_on(&ctx.pool, tenant, account, fill, gateway).await? {
        return Ok(());
    }
    let owner = match &fill.client_order_id {
        Some(client) => storage::booking::order_owner(&ctx.pool, tenant, client).await?,
        None => None,
    };
    let bar = match owner.and_then(|o| o.run_id) {
        Some(run) => Some(
            storage::clock::run_state(&ctx.pool, tenant, run)
                .await?
                .clock
                .bar,
        ),
        None => None,
    };
    let epoch = crate::held_epoch(ctx, account).await?;
    storage::booking::book_execution_fenced(&ctx.pool, tenant, account, env, fill, bar, epoch)
        .await?;
    Ok(())
}

/// Books every execution and fee correction the venue lists that was never received.
pub(crate) async fn sync_fills(
    ctx: &WorkerCtx,
    tenant: TenantId,
    run: &RunState,
    adapter: &dyn BrokerAdapter,
) -> anyhow::Result<()> {
    if ctx.cfg.gateway != GatewayKind::Simulator {
        // One broker account serves every run: route each fill to its owner.
        sync_shared(ctx, tenant, run.account_id, run.environment, adapter).await?;
        return Ok(());
    }
    let mut cursor = None;
    let mut corrections = Vec::new();
    loop {
        let page = adapter.list_fills(cursor.clone()).await?;
        let new = storage::booking::unseen(&ctx.pool, tenant, run.account_id, &page.fills).await?;
        for fill in &new {
            book(ctx, tenant, run, fill).await?;
        }
        corrections.extend(page.fee_corrections);
        match page.next_cursor {
            Some(next) if cursor.as_ref() != Some(&next) => cursor = Some(next),
            _ => break,
        }
    }
    for correction in &corrections {
        let (account, env) = (run.account_id, run.environment);
        book_correction(ctx, tenant, account, env, Some(run.run_id), correction).await?;
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::duplicate_mod)] // dispatch, settle and supervisor tests share these helpers
#[path = "../../../crates/storage/tests/b1/support.rs"]
mod support;

/// R2-13 wiring: canceled venue fees are reversed once; an undated regulatory fee goes to the one
/// run that sold its symbol that day.
#[cfg(test)]
mod fee_tests {
    use super::support::*;
    use super::*;
    use crate::WorkerConfig;
    use brokers::simulator::SimulatorAdapter;
    use domain::fixture::SessionFixture;
    use sqlx::PgPool;
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;

    async fn context(w: &World, state: &Path) -> WorkerCtx {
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
        let ctx = WorkerCtx {
            pool: w.pool.clone(),
            cfg: Arc::new(WorkerConfig {
                database_url: String::new(),
                worker_id: "w1".into(),
                gateway: GatewayKind::AlpacaPaper,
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
        };
        let epoch = storage::lease::acquire(&w.pool, w.tenant(), w.account(), World::ENV, "w1")
            .await
            .expect("lease");
        ctx.epochs.lock().await.insert(w.account(), epoch);
        ctx
    }

    /// A trading day after the account opened (venue fees dated before it are opening cash).
    fn day(offset: i64) -> chrono::NaiveDate {
        (chrono::Utc::now() + chrono::Duration::days(3 + offset)).date_naive()
    }

    fn fee_id(offset: i64, n: u32) -> String {
        format!("{}120000000::fee-{n}", day(offset).format("%Y%m%d"))
    }

    fn taf(id: &str, symbol: Option<&str>, canceled: bool) -> BrokerFeeCorrection {
        BrokerFeeCorrection {
            execution_id: String::new(),
            fee: dec("0.02"),
            correction_id: Some(id.into()),
            symbol: symbol.map(str::to_owned),
            canceled,
            transaction_time: None,
        }
    }

    async fn journals(w: &World, like: &str) -> i64 {
        w.count(&format!(
            "SELECT count(*) FROM desk.journal_transaction WHERE source_key LIKE '{like}'"
        ))
        .await
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_canceled_fee_is_reversed_exactly_once(owner: PgPool) {
        let w = world(owner).await;
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(&w, dir.path()).await;
        let (t, a, env) = (w.tenant(), w.account(), World::ENV);
        let id = &fee_id(0, 1);
        book_correction(&ctx, t, a, env, None, &taf(id, None, false))
            .await
            .unwrap();
        assert_eq!(journals(&w, "venue_fee:%").await, 1);
        let cash = w.cash().await;
        // The venue cancels it; every later sweep lists it again.
        for _ in 0..3 {
            book_correction(&ctx, t, a, env, None, &taf(id, None, true))
                .await
                .unwrap();
        }
        assert_eq!(journals(&w, "reversal:venue_fee:%").await, 1);
        assert_eq!(journals(&w, "venue_fee:%").await, 1, "never charged again");
        assert_ne!(w.cash().await, cash, "the charge came back");
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_canceled_fee_never_booked_is_not_charged(owner: PgPool) {
        let w = world(owner).await;
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(&w, dir.path()).await;
        let fee = taf(&fee_id(0, 2), None, true);
        book_correction(&ctx, w.tenant(), w.account(), World::ENV, None, &fee)
            .await
            .unwrap();
        assert_eq!(journals(&w, "%fee%").await, 0);
    }

    /// A sell of KITE by a run on `day(0)` (New York): an execution row of its entry intent.
    async fn sold_kite(w: &World, number: u32, execution: &str) -> Run {
        let run = w.run(number, 11, "approved").await;
        let entry = w.entry(&run).await;
        sqlx::query(
            "INSERT INTO desk.execution (tenant_id, account_id, environment, broker_execution_id,
                intent_id, side, instrument_id, quantity, price_usd, venue_time, source,
                payload_digest)
             VALUES ($1, $2, 'paper', $3, $4, 'sell', 'SYN:KITE', 10, 50.00, $5, 'alpaca_paper',
                'sha256:x')",
        )
        .bind(w.tenant().as_uuid())
        .bind(w.account().as_uuid())
        .bind(execution)
        .bind(entry.id.as_uuid())
        .bind(day(0).and_hms_opt(15, 20, 0).unwrap().and_utc())
        .execute(&w.owner)
        .await
        .expect("execution");
        run
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_undated_fee_goes_to_the_one_run_that_sold_the_symbol_that_day(owner: PgPool) {
        let w = world(owner).await;
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(&w, dir.path()).await;
        let run = sold_kite(&w, 2001, "X-SELL-1").await;
        assert_eq!(
            storage::dispatch::sole_seller_on(&w.pool, w.tenant(), w.account(), "KITE", day(0))
                .await
                .unwrap(),
            Some((run.id, "X-SELL-1".to_string()))
        );
        let fee = taf(&fee_id(0, 3), Some("KITE"), false);
        book_correction(&ctx, w.tenant(), w.account(), World::ENV, None, &fee)
            .await
            .unwrap();
        assert_eq!(journals(&w, "venue_fee:%").await, 0, "not at account level");
        assert_eq!(
            w.count(&format!(
                "SELECT count(*) FROM desk.journal_transaction
                  WHERE starts_with(source_key, 'fee:') AND run_id = '{}'",
                run.id.as_uuid()
            ))
            .await,
            1
        );
        // Another day: no seller, account level.
        let other = taf(&fee_id(1, 4), Some("KITE"), false);
        book_correction(&ctx, w.tenant(), w.account(), World::ENV, None, &other)
            .await
            .unwrap();
        assert_eq!(journals(&w, "venue_fee:%").await, 1);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_undated_fee_with_two_sellers_stays_at_account_level(owner: PgPool) {
        let w = world(owner).await;
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(&w, dir.path()).await;
        sold_kite(&w, 2001, "X-SELL-1").await;
        // A second run that sold KITE the same day (its order copied from the first).
        let second = w.run(2002, 11, "").await;
        sqlx::query(
            "INSERT INTO desk.order_intent (tenant_id, account_id, environment, intent_id,
                client_order_id, kind, side, order_type, time_in_force, mandate_id, run_id,
                decision_digest, strategy_digest, instrument_id, quantity, limit_usd, stop_usd,
                fee_cap_usd, expires_at, state, filled_qty, leaves_qty, gateway)
             SELECT tenant_id, account_id, environment, gen_random_uuid(), 'second-seller',
                    'exit', 'sell', 'market', time_in_force, mandate_id, $1, decision_digest,
                    strategy_digest, instrument_id, 10, NULL, NULL, fee_cap_usd, expires_at,
                    'filled', 10, 0, gateway
               FROM desk.order_intent WHERE kind = 'entry'",
        )
        .bind(second.id.as_uuid())
        .execute(&w.owner)
        .await
        .expect("second order");
        sqlx::query(
            "INSERT INTO desk.execution (tenant_id, account_id, environment, broker_execution_id,
                intent_id, side, instrument_id, quantity, price_usd, venue_time, source,
                payload_digest)
             SELECT tenant_id, account_id, environment, 'X-SELL-2', intent_id, 'sell',
                    'SYN:KITE', 10, 50.00, $1, 'alpaca_paper', 'sha256:y'
               FROM desk.order_intent WHERE client_order_id = 'second-seller'",
        )
        .bind(day(0).and_hms_opt(15, 30, 0).unwrap().and_utc())
        .execute(&w.owner)
        .await
        .expect("second sell");
        let fee = taf(&fee_id(0, 5), Some("KITE"), false);
        book_correction(&ctx, w.tenant(), w.account(), World::ENV, None, &fee)
            .await
            .unwrap();
        assert_eq!(journals(&w, "venue_fee:%").await, 1, "account level");
        assert_eq!(journals(&w, "fee:%").await, 0, "no run charged");
    }
}
