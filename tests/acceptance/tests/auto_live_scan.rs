//! Autonomous-live precondition (Fable ruling (c), item 1): the market scan, in `paper+live` mode,
//! starts a LIVE run end to end.
//!
//! The scan is entered the way ingest enters it, through `market_scan::after_poll`, which reads
//! `DESK_MARKET_SCAN` and `DESK_LIVE_TRADING` from the environment and builds the real
//! `StoragePort` (the real `would_qualify`, the stored-calibration loader). The live mandate is on
//! automatic execution, the calibration is the job's own (run on constructed edge history) and
//! APPROVED by a person over HTTP, and every live gate holds. The entry reaches the Alpaca LIVE
//! loopback stub, a stop rests, the stop fills, the run closes, the fills book once and the final
//! receipt names the calibration.
//!
//! Negative cases: `DESK_MARKET_SCAN=paper` never scans the live mandate; with the operator flag
//! off nothing live starts; with a DRAFT calibration the live run abstains NO_MODEL_SUPPORT (or the
//! scan, which asks the dry `would_qualify` first, starts nothing) and no order exists.
//!
//! The two environment variables are process-global; every test here holds `SCAN_ENV` for its whole
//! length, sets them through [`ScanEnv`] and removes them on drop. They are set only inside this test
//! process, against the loopback stub. Alpaca live has never been exercised against the real
//! service; nothing here contacts it.
#[path = "../src/live_harness.rs"]
mod harness;
#[path = "../src/paper_record.rs"]
mod paper_record;

use account_worker::calibrate::{self, CalibrateArgs};
use account_worker::ingest::IngestConfig;
use account_worker::market_scan;
use chrono::{DateTime, Duration as Span, NaiveDate, Utc};
use domain::ids::ConnectionId;
use harness::*;
use market::session::TradingSession;
use market::source::MarketBar;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{json, Value};
use sqlx::PgPool;
use storage::calibration as cal;

const VERSION: &str = "range-breakout@3";
const SESSION_MINUTES: i64 = 60;
const SESSIONS: i64 = 180;

/// Fills at the live stub (the ten constructed paper trades carry executions of their own).
const LIVE_EXECUTIONS: &str = "SELECT count(*) FROM desk.execution WHERE environment = 'live'";

const ENTRY_ACKED: &str = "SELECT count(*) FROM desk.order_intent
   WHERE kind = 'entry' AND environment = 'live' AND gateway = 'alpaca_live'
     AND state = 'acknowledged'";

// ---------------------------------------------------------------------------------------------
// The two process-global settings
// ---------------------------------------------------------------------------------------------

static SCAN_ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// `DESK_MARKET_SCAN` and `DESK_LIVE_TRADING` for the length of one test; both removed on drop
/// (also when the test panics).
struct ScanEnv {
    _guard: tokio::sync::MutexGuard<'static, ()>,
}

impl ScanEnv {
    async fn take() -> Self {
        let guard = SCAN_ENV.lock().await;
        Self::clear();
        Self { _guard: guard }
    }

    fn clear() {
        std::env::remove_var("DESK_MARKET_SCAN");
        std::env::remove_var("DESK_LIVE_TRADING");
        // `after_poll` reads the strategy manifests from here (its default is relative).
        std::env::set_var("DESK_STRATEGIES_DIR", repo("strategies"));
    }

    fn set(&self, scan: Option<&str>, live: Option<&str>) {
        Self::clear();
        if let Some(v) = scan {
            std::env::set_var("DESK_MARKET_SCAN", v);
        }
        if let Some(v) = live {
            std::env::set_var("DESK_LIVE_TRADING", v);
        }
    }
}

impl Drop for ScanEnv {
    fn drop(&mut self) {
        Self::clear();
        std::env::remove_var("DESK_STRATEGIES_DIR");
    }
}

// ---------------------------------------------------------------------------------------------
// Constructed edge history (as calibration.rs lays it out) and the job
// ---------------------------------------------------------------------------------------------

type Ohlc = (Decimal, Decimal, Decimal, Decimal);

fn flat(p: Decimal) -> Ohlc {
    (p, p, p, p)
}

/// One session of `SESSION_MINUTES` bars: flat, a breakout at bar 10, an entry bar at 11; every
/// sixth day gaps through the stop, the others run to a profit.
fn session_bar(day: i64, n: i64) -> Ohlc {
    let losing = day % 6 == 5;
    let win = dec!(102.20) + Decimal::new(day % 5 * 10, 2);
    match (n, losing) {
        (0..=9, _) => flat(dec!(100.00)),
        (10, _) => (dec!(100.00), dec!(100.50), dec!(100.00), dec!(100.50)),
        (11, true) => (dec!(100.40), dec!(100.40), dec!(99.00), dec!(99.50)),
        (11, false) => (dec!(100.40), win, dec!(100.40), win),
        (_, true) => flat(dec!(99.50)),
        (_, false) => flat(win),
    }
}

fn history_session(date: NaiveDate) -> TradingSession {
    let open_at: DateTime<Utc> = format!("{date}T14:30:00Z").parse().unwrap();
    TradingSession {
        date,
        open_at,
        close_at: open_at + Span::minutes(SESSION_MINUTES),
    }
}

/// 90 sessions ending three days ago, on `connection`, written as the worker role does.
async fn write_history(w: &World, connection: ConnectionId) -> NaiveDate {
    let end = Utc::now().date_naive() - Span::days(3);
    let sessions: Vec<TradingSession> = (0..SESSIONS)
        .map(|i| history_session(end - Span::days(SESSIONS - 1 - i)))
        .collect();
    let mut t = storage::tx::scoped(&w.pool, w.tenant()).await.unwrap();
    storage::market_data::record_sessions(&mut t, connection, &sessions, Utc::now())
        .await
        .unwrap();
    for (day, s) in sessions.iter().enumerate() {
        let bars: Vec<MarketBar> = (0..SESSION_MINUTES)
            .map(|n| {
                let (open, high, low, close) = session_bar(day as i64, n);
                let start = s.open_at + Span::minutes(n);
                MarketBar {
                    symbol: "AAPL".into(),
                    start,
                    open,
                    high,
                    low,
                    close,
                    volume: dec!(1000000),
                    trade_count: Some(10),
                    vwap: Some(close),
                    received_at: start + Span::minutes(1),
                    feed: "iex".into(),
                }
            })
            .collect();
        cal::record_bars(&mut t, connection, &bars).await.unwrap();
    }
    t.commit().await.unwrap();
    end
}

/// The stored calibration of the pair: (id, digest, label).
async fn stored_calibration(w: &World) -> (uuid::Uuid, String, String) {
    sqlx::query_as(
        "SELECT calibration_id, digest, label FROM desk.calibration
          WHERE symbol = 'AAPL' AND strategy_version_id = 'range-breakout@3'
          ORDER BY created_at DESC LIMIT 1",
    )
    .fetch_one(&w.owner)
    .await
    .unwrap()
}

async fn status_of(w: &World, id: uuid::Uuid) -> cal::CalibrationStatus {
    let api = storage::testkit::role_pool(&w.owner, "desk_api").await;
    cal::get(&api, w.tenant(), id, Utc::now())
        .await
        .unwrap()
        .status
}

/// Ten closed paper trades of the calibration (constructed rows: this file proves the SCAN; the
/// worker-driven record is `auto_paper_record.rs`).
async fn lay_closed_paper_trade(w: &World, calibration: uuid::Uuid, n: i64) {
    let (tenant, account) = (w.tenant().as_uuid(), w.account().as_uuid());
    let run = uuid::Uuid::new_v4();
    sqlx::query(
        "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
           mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
           idempotency_key, request_hash, created_at)
         VALUES ($1, $2, $3, $4, 'paper', $5, 1, 'full_team', 'earnings-session', 'test',
           'Closed', '[]', $6, 'h', now())",
    )
    .bind(tenant)
    .bind(run)
    .bind(format!("R-{}", 9000 + n))
    .bind(account)
    .bind(w.seed.ids.mandate.as_uuid())
    .bind(format!("k-{run}"))
    .execute(&w.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO desk.calibration_use (tenant_id, run_id, calibration_id, calibration_digest,
           symbol, strategy_version_id, environment, used_at)
         VALUES ($1, $2, $3, 'sha256:x', 'AAPL', $4, 'paper', now())",
    )
    .bind(tenant)
    .bind(run)
    .bind(calibration)
    .bind(VERSION)
    .execute(&w.owner)
    .await
    .unwrap();
    for (no, (kind, side, qty, price)) in [
        ("entry", "buy", 10, dec!(189.37)),
        ("exit", "sell", 6, dec!(192.10)),
        ("exit", "sell", 4, dec!(191.40)),
    ]
    .into_iter()
    .enumerate()
    {
        let intent = uuid::Uuid::new_v4();
        sqlx::query(
            "INSERT INTO desk.order_intent (tenant_id, account_id, environment, intent_id,
               client_order_id, kind, side, order_type, run_id, decision_digest, strategy_digest,
               instrument_id, quantity, limit_usd, fee_cap_usd, expires_at, state, filled_qty,
               leaves_qty, gateway)
             VALUES ($1, $2, 'paper', $3, $4, $5, $6, 'limit', $7, 'sha256:d', 'sha256:s',
               'AAPL', $8, $9, 1, now() + interval '1 day', 'filled', $8, 0, 'alpaca_paper')",
        )
        .bind(tenant)
        .bind(account)
        .bind(intent)
        .bind(format!("desk-{}", intent.simple()))
        .bind(kind)
        .bind(side)
        .bind(run)
        .bind(qty)
        .bind(price)
        .execute(&w.owner)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO desk.execution (tenant_id, account_id, environment, broker_execution_id,
               intent_id, side, instrument_id, quantity, price_usd, venue_time, source,
               payload_digest)
             VALUES ($1, $2, 'paper', $3, $4, $5, 'AAPL', $6, $7, now(), 'alpaca_paper',
               'sha256:p')",
        )
        .bind(tenant)
        .bind(account)
        .bind(format!("E-{}-{no}", intent.simple()))
        .bind(intent)
        .bind(side)
        .bind(qty)
        .bind(price)
        .execute(&w.owner)
        .await
        .unwrap();
    }
    let gross = paper_record::gross(&w.owner, calibration, n, dec!(1893.70), 3).await;
    paper_record::receipt(&w.owner, tenant, run).await;
    let journal = uuid::Uuid::new_v4();
    sqlx::query(
        "INSERT INTO desk.journal_transaction (tenant_id, journal_id, account_id, environment,
           source_key, kind, run_id, occurred_at)
         VALUES ($1, $2, $3, 'paper', $4, 'exit_fill', $5, now())",
    )
    .bind(tenant)
    .bind(journal)
    .bind(account)
    .bind(format!("test:{journal}"))
    .bind(run)
    .execute(&w.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO desk.posting (tenant_id, journal_id, line, ledger_account, amount)
         VALUES ($1, $2, 1, $3, $5), ($1, $2, 2, $4, -$5)",
    )
    .bind(tenant)
    .bind(journal)
    .bind(ledger::REALIZED_PNL)
    .bind(ledger::CASH_TRADE_DATE)
    .bind(-gross)
    .execute(&w.owner)
    .await
    .unwrap();
}

// ---------------------------------------------------------------------------------------------
// The desk
// ---------------------------------------------------------------------------------------------

struct Desk {
    d: Live,
    calibration: uuid::Uuid,
    digest: String,
    label: String,
}

/// The five live-access steps over HTTP with AUTOMATIC authority, then GO LIVE.
async fn go_live_auto(d: &Live) {
    let (status, body) = d
        .http(
            "PUT",
            "/v1/live-access/broker",
            json!({"broker": "Alpaca", "alias": "Main", "ref": "vault:live-key"}),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let (status, body) = d
        .http(
            "PUT",
            "/v1/live-access/limits",
            json!({"capital": "2500", "planned_loss": "25", "stress_limit": "55",
                   "daily_loss": "100"}),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let (status, body) = d
        .http(
            "PUT",
            "/v1/live-access/authority",
            json!({"authority": "auto", "expiry": "7d"}),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let (status, view) = d.unlock_http().await;
    assert_eq!(status, 200, "{view}");
    assert_eq!(view["live_ready"], true, "{view}");
}

/// A live desk, every live gate satisfied, on automatic execution, with the job's calibration;
/// `approved` says whether the person approved the calibration (ten closed paper trades, then the
/// approval over HTTP) or it stays a draft.
async fn desk(owner: PgPool, approved: bool) -> Desk {
    let mut d = Live::new(owner, true).await;

    // The calibration, from the paper connection's stored history.
    let paper_c = d.w.seed.ids.connections[1];
    let end = write_history(&d.w, paper_c).await;
    calibrate::run(
        &d.w.pool,
        None,
        &repo("strategies"),
        CalibrateArgs {
            tenant: d.w.tenant(),
            connection: paper_c,
            symbols: vec!["AAPL".into()],
            versions: vec![VERSION.into()],
            from: end - Span::days(SESSIONS),
            to: end,
            seed: 42,
            valid_days: 28,
            backfill: false,
            dry_run: false,
        },
    )
    .await
    .unwrap();
    let (calibration, digest, label) = stored_calibration(&d.w).await;

    go_live_auto(&d).await;
    d.start_market().await;
    d.approve_strategy_http(VERSION).await;
    sqlx::query("UPDATE desk.mandate_version SET authority = 'auto_paper' WHERE mandate_id = $1")
        .bind(d.mandate)
        .execute(&d.w.owner)
        .await
        .unwrap();

    if approved {
        for n in 1..=paper_record::TRADES {
            lay_closed_paper_trade(&d.w, calibration, n).await;
        }
        let (status, out) = d
            .http(
                "POST",
                &format!("/v1/calibrations/{calibration}/approve"),
                json!({"confirm": format!("APPROVE CALIBRATION {label}"), "digest": digest}),
            )
            .await;
        assert_eq!(status, 200, "{out}");
        assert_eq!(out["status"], "approved", "{out}");
    }
    Desk {
        d,
        calibration,
        digest,
        label,
    }
}

impl Desk {
    /// What ingest does after a poll that stored a new bar: `market_scan::after_poll`.
    async fn after_poll(&self) {
        let cfg = IngestConfig::new(self.d.tenant(), self.d.market().connection);
        market_scan::after_poll(&self.d.w.pool, &cfg, Utc::now())
            .await
            .unwrap();
    }

    async fn runs(&self) -> i64 {
        self.d
            .w
            .count("SELECT count(*) FROM desk.workflow_run WHERE environment = 'live'")
            .await
    }

    async fn live_intents(&self) -> i64 {
        self.d
            .w
            .count("SELECT count(*) FROM desk.order_intent WHERE environment = 'live'")
            .await
    }

    /// Nothing live was started: no run, no order intent, no write to either stub.
    async fn assert_nothing_live(&self, why: &str) {
        assert_eq!(self.runs().await, 0, "{why}: no live run");
        assert_eq!(self.live_intents().await, 0, "{why}: no live order intent");
        assert!(writes(&self.d.venue).is_empty(), "{why}: live stub written");
        assert!(posts(&self.d.venue).is_empty(), "{why}: live stub posted");
        self.d.assert_paper_untouched();
    }
}

// ---------------------------------------------------------------------------------------------
// The positive case
// ---------------------------------------------------------------------------------------------

/// `DESK_MARKET_SCAN=paper+live` and `DESK_LIVE_TRADING=enabled`, an APPROVED calibration, every
/// live gate met: the scan starts a live run through the real storage port; the entry reaches the
/// live stub (never paper); the run pins the approved calibration; a stop rests; it fills, the
/// run closes, the fills book once and the final receipt names the calibration. STUB ONLY.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn scan_in_paper_live_mode_starts_a_live_run_end_to_end(owner: PgPool) {
    let env = ScanEnv::take().await;
    let x = desk(owner, true).await;
    let d = &x.d;
    assert_eq!(
        status_of(&d.w, x.calibration).await,
        cal::CalibrationStatus::Approved
    );

    let worker = d.spawn_live_worker("scan-live", true);
    d.stream_up().await;
    d.seed_venue_health().await;

    // The scan, entered as ingest enters it.
    env.set(Some("paper+live"), Some("enabled"));
    x.after_poll().await;
    env.set(None, None);

    // One run, started by the scan, live, accepted without a click (automatic execution).
    assert_eq!(
        d.w.text(
            "SELECT trigger || ' ' || environment::text || ' ' || status FROM desk.workflow_run
                   WHERE environment = 'live'"
        )
        .await,
        "scan live Accepted"
    );
    let run =
        d.w.text("SELECT run_id::text FROM desk.workflow_run WHERE environment = 'live'")
            .await;
    assert_eq!(
        d.w.count("SELECT count(*) FROM desk.workflow_run WHERE environment = 'paper' AND trigger = 'scan'")
            .await,
        0,
        "the scan started nothing on paper"
    );

    // The snapshot pins the APPROVED calibration; the use row says live.
    let pinned: Value = sqlx::query_scalar(
        "SELECT payload->'snapshot'->'calibrations'->0 FROM desk.trace_event
          WHERE run_id = $1::uuid AND event_type = 'run.created' ORDER BY seq LIMIT 1",
    )
    .bind(&run)
    .fetch_one(&d.w.owner)
    .await
    .unwrap();
    assert_eq!(pinned["calibration_id"], json!(x.calibration), "{pinned}");
    assert_eq!(pinned["digest"], json!(x.digest), "{pinned}");
    assert_eq!(pinned["status"], "approved", "{pinned}");
    assert_eq!(
        d.w.text(&format!(
            "SELECT environment::text FROM desk.calibration_use WHERE run_id = '{run}'"
        ))
        .await,
        "live"
    );

    // The entry reaches the LIVE stub, sized by the live limits; the paper stub sees nothing.
    d.eventually("live entry acknowledged", ENTRY_ACKED, 1)
        .await;
    let entries = entry_posts(&d.venue);
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0]["symbol"], json!("AAPL"), "{entries:?}");
    assert_eq!(entries[0]["qty"], json!("5"), "{entries:?}");
    d.assert_paper_untouched();

    // The entry fills; one stop rests for the whole position.
    let entry = client_of(&d.w, "entry", 5).await;
    fill(&d.venue, &entry, 5, "189.37");
    d.eventually("entry fill", LIVE_EXECUTIONS, 1).await;
    d.eventually(
        "5 shares protected",
        "SELECT count(*) FROM desk.position_episode
          WHERE environment = 'live' AND held_qty = 5 AND confirmed_protective_qty = 5",
        1,
    )
    .await;
    let stops = d.working_stops();
    assert_eq!(stops.len(), 1, "a stop rests: {stops:?}");
    assert_eq!(stops[0].0, "5", "{stops:?}");

    // The stop fills (a gap through it): the position is flat and the run closes.
    let stop = client_of(&d.w, "protective", 5).await;
    fill(&d.venue, &stop, 5, "187.00");
    d.eventually("exit fill", LIVE_EXECUTIONS, 2).await;
    d.eventually(
        "run closed",
        &format!(
            "SELECT count(*) FROM desk.workflow_run WHERE run_id = '{run}' AND status = 'Closed'"
        ),
        1,
    )
    .await;
    nothing_open(&d.venue, "scan live run").await;
    d.assert_no_rejections().await;
    // Booked once: two live fills, each its own broker execution and journal; every journal
    // (the ten constructed paper ones included) balances per currency; no source key twice.
    assert_eq!(
        d.w.count(
            "SELECT count(DISTINCT broker_execution_id) FROM desk.execution
              WHERE environment = 'live'"
        )
        .await,
        2
    );
    assert_eq!(
        d.w.count(
            "SELECT count(*) FROM (SELECT journal_id FROM desk.posting
               GROUP BY journal_id, currency HAVING sum(amount) <> 0) x"
        )
        .await,
        0,
        "a journal does not balance per currency"
    );
    assert_eq!(
        d.w.count("SELECT count(*) FROM desk.journal_transaction")
            .await,
        d.w.count("SELECT count(DISTINCT source_key) FROM desk.journal_transaction")
            .await,
        "a source key is booked twice"
    );
    assert_eq!(
        d.w.count(
            "SELECT count(*) FROM desk.journal_transaction WHERE environment = 'live' AND kind IN ('entry_fill','exit_fill')"
        )
        .await,
        2,
        "one journal transaction per fill"
    );

    // A repeated poll of the same bar starts nothing more (same key, and nothing live is idle).
    env.set(Some("paper+live"), Some("enabled"));
    x.after_poll().await;
    env.set(None, None);
    assert_eq!(x.runs().await, 1, "one live run only");

    // The receipt is final and names the calibration.
    let (status, receipt) = d
        .http(
            "GET",
            &format!("/v1/runs/{run}/receipt?environment=live"),
            Value::Null,
        )
        .await;
    assert_eq!(status, 200, "{receipt}");
    assert_eq!(receipt["status"], "final", "{receipt}");
    assert_eq!(receipt["run_id"], json!(run), "{receipt}");
    assert_eq!(receipt["calibration"]["label"], json!(x.label), "{receipt}");
    assert_eq!(
        receipt["calibration"]["digest"],
        json!(x.digest),
        "{receipt}"
    );

    d.assert_stub_was_reached();
    d.assert_paper_untouched();
    worker.stop().await.unwrap();
}

// ---------------------------------------------------------------------------------------------
// Negative cases
// ---------------------------------------------------------------------------------------------

/// `DESK_MARKET_SCAN=paper` never scans a live mandate, even with the operator flag on. Positive
/// control: the same desk with `paper+live` does start one.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn scan_paper_mode_never_scans_the_live_mandate(owner: PgPool) {
    let env = ScanEnv::take().await;
    let x = desk(owner, true).await;
    env.set(Some("paper"), Some("enabled"));
    x.after_poll().await;
    x.after_poll().await;
    x.assert_nothing_live("DESK_MARKET_SCAN=paper").await;

    // Control: the scan is otherwise able to start this very run.
    env.set(Some("paper+live"), Some("enabled"));
    x.after_poll().await;
    env.set(None, None);
    assert_eq!(x.runs().await, 1, "paper+live starts the live run");
    assert_eq!(
        x.d.w
            .text("SELECT trigger FROM desk.workflow_run WHERE environment = 'live'")
            .await,
        "scan"
    );
}

/// With the operator flag off nothing live starts, in `paper+live` mode. Positive control: with
/// the flag on the same desk starts the run.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn scan_with_the_operator_flag_off_starts_nothing_live(owner: PgPool) {
    let env = ScanEnv::take().await;
    let x = desk(owner, true).await;
    for flag in [None, Some("disabled"), Some("")] {
        env.set(Some("paper+live"), flag);
        x.after_poll().await;
        x.assert_nothing_live(&format!("flag {flag:?}")).await;
    }
    // Scan unset with the flag on: also nothing.
    env.set(None, Some("enabled"));
    x.after_poll().await;
    x.assert_nothing_live("DESK_MARKET_SCAN unset").await;

    env.set(Some("paper+live"), Some("enabled"));
    x.after_poll().await;
    env.set(None, None);
    assert_eq!(x.runs().await, 1, "the flag on starts the live run");
}

/// A DRAFT calibration gives no model support on a live account: the live run does not trade.
/// The scan asks the dry `would_qualify` first (design section 8: an idle minute writes nothing),
/// so it starts no run; the same start forced through the real port abstains NO_MODEL_SUPPORT.
/// Either way no order intent exists and nothing reached either stub.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn scan_with_a_draft_calibration_trades_nothing_live(owner: PgPool) {
    let env = ScanEnv::take().await;
    let x = desk(owner, false).await;
    assert_eq!(
        status_of(&x.d.w, x.calibration).await,
        cal::CalibrationStatus::Draft
    );
    let worker = x.d.spawn_live_worker("scan-live-draft", true);
    x.d.stream_up().await;
    x.d.seed_venue_health().await;

    env.set(Some("paper+live"), Some("enabled"));
    x.after_poll().await;
    env.set(None, None);

    // The dry `would_qualify` says no (no model support on a live account), so the scan writes
    // nothing: an idle minute leaves no run.
    assert_eq!(x.runs().await, 0, "the scan started no run");

    // Control: forcing the same start through the real port abstains NO_MODEL_SUPPORT.
    let port = market_scan::StoragePort::new(x.d.w.pool.clone(), repo("strategies"), true);
    let out = market_scan::ScanPort::start(
        &port,
        x.d.tenant(),
        storage::market_runs::StartMarketRunInput {
            mandate_id: domain::ids::MandateId::from_uuid(x.d.mandate),
            symbol: "AAPL".into(),
            trigger: "scan".into(),
            idempotency_key: "scan-draft-forced".into(),
        },
        Utc::now(),
    )
    .await
    .unwrap();
    assert_eq!(out.status, "Abstained", "{out:?}");
    assert_eq!(
        out.reason_code.as_deref(),
        Some("NO_MODEL_SUPPORT"),
        "{out:?}"
    );
    assert_eq!(out.decision_id, None, "{out:?}");
    assert_eq!(x.live_intents().await, 0, "no live order intent");
    assert_eq!(
        x.d.w
            .count("SELECT count(*) FROM desk.calibration_use WHERE environment = 'live'")
            .await,
        0,
        "an abstention uses no calibration"
    );
    // Give the worker time to act on anything it was handed, then check the stubs.
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    assert!(
        posts(&x.d.venue).is_empty(),
        "nothing posted at the live stub"
    );
    x.d.assert_stub_was_reached();
    x.d.assert_paper_untouched();
    worker.stop().await.unwrap();
}
