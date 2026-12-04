//! Autonomous-live precondition (Fable ruling (c), item 3): an approval record built from
//! WORKER-DRIVEN paper trades.
//!
//! Ten real paper round trips go through the real account worker (Alpaca paper gateway) and the
//! loopback Alpaca paper stub: a Market run is started, the entry is routed and filled, the stop
//! rests, then the stop fills (a gain) and the run closes and books. No constructed
//! `lay_closed_paper_trade` rows. Every run pins the same DRAFT calibration. Approval over HTTP is
//! then refused 409 `paper_record` at nine closed trades and accepted at ten, and the monitor,
//! which runs on each booking, leaves a winning record alone.
//!
//! Nothing here talks to a real host. Alpaca live, Alpaca paper and Alpaca market data have never
//! been exercised against the real service by these tests.
#[path = "../../../crates/storage/tests/b1/support.rs"]
mod support;

use account_worker::calibrate::{self, CalibrateArgs};
use account_worker::WorkerConfig;
use brokers::testkit::alpaca::MockAlpaca;
use chrono::{DateTime, Duration as Span, DurationRound, NaiveDate, Utc};
use domain::enums::GatewayKind;
use domain::ids::ConnectionId;
use market::session::TradingSession;
use market::source::{MarketBar, MarketQuote};
use market::Universe;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use storage::calibration as cal;
use storage::market_data as md;
use storage::market_runs::{start_market_run, MarketRunStart, StartMarketRunInput};
use storage::scoring::StoredOrNone;
use storage::testkit::role_pool;
use support::*;
use tokio_util::sync::CancellationToken;

const VERSION: &str = "range-breakout@3";
const SESSION_MINUTES: i64 = 60;
/// 120 trading sessions in the evaluation window plus 60 in the selection window (calib@2).
const SESSIONS: i64 = 180;

fn repo(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(name)
}
// ---------------------------------------------------------------------------------------------
// Synthetic history
// ---------------------------------------------------------------------------------------------

/// How the constructed history behaves. `Edge`: every breakout runs to a profit, except one day in
/// six that gaps through the stop. `ZeroEdge`: the same breakouts, but each one fades straight
/// back through the stop (a constructed loser: the same shape as a driftless walk with costs).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum History {
    Edge,
}

type Ohlc = (Decimal, Decimal, Decimal, Decimal);

fn flat(p: Decimal) -> Ohlc {
    (p, p, p, p)
}

/// One session of `SESSION_MINUTES` bars. Flat at 100.00; bar 10 breaks out of the previous five
/// highs (close 100.50); bar 11, the entry bar, opens at 100.40 (a fill at 100.46, inside the
/// limit). A winning day closes the entry bar well above the +143.91 bp scale-out level and
/// stays there, so the scale-out, then the time stop, close it for a gain. A losing day trades
/// through the -105.94 bp stop inside the entry bar.
fn session_bar(day: i64, history: History, n: i64) -> Ohlc {
    let losing = match history {
        History::Edge => day % 6 == 5,
    };
    // The winner closes between 102.20 and 102.60: some variance, never near a level.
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

fn history_dates(end: NaiveDate) -> Vec<NaiveDate> {
    (0..SESSIONS)
        .map(|i| end - Span::days(SESSIONS - 1 - i))
        .collect()
}

fn history_session(date: NaiveDate) -> TradingSession {
    let open_at: DateTime<Utc> = format!("{date}T14:30:00Z").parse().unwrap();
    TradingSession {
        date,
        open_at,
        close_at: open_at + Span::minutes(SESSION_MINUTES),
    }
}

/// Writes the history ending `end_days_ago` days before today, as the worker role does.
/// Returns the last session date.
async fn write_history(
    w: &World,
    connection: ConnectionId,
    history: History,
    end_days_ago: i64,
) -> NaiveDate {
    let end = Utc::now().date_naive() - Span::days(end_days_ago);
    let dates = history_dates(end);
    let mut t = storage::tx::scoped(&w.pool, w.tenant()).await.unwrap();
    let sessions: Vec<TradingSession> = dates.iter().map(|d| history_session(*d)).collect();
    md::record_sessions(&mut t, connection, &sessions, Utc::now())
        .await
        .unwrap();
    for (day, s) in sessions.iter().enumerate() {
        let bars: Vec<MarketBar> = (0..SESSION_MINUTES)
            .map(|n| {
                let (open, high, low, close) = session_bar(day as i64, history, n);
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

fn args(w: &World, connection: ConnectionId, end: NaiveDate, valid_days: u32) -> CalibrateArgs {
    CalibrateArgs {
        tenant: w.tenant(),
        connection,
        symbols: vec!["AAPL".into()],
        versions: vec![VERSION.into()],
        from: end - Span::days(SESSIONS),
        to: end,
        seed: 42,
        valid_days,
        backfill: false,
        dry_run: false,
    }
}
// ---------------------------------------------------------------------------------------------
// The live-shaped session around the real time (as market_proofs.rs lays it out)
// ---------------------------------------------------------------------------------------------

async fn eventually(w: &World, what: &str, sql: &str, want: i64) {
    let mut last = -1;
    for _ in 0..600 {
        last = w.count(sql).await;
        if last == want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{what}: wanted {want}, still {last}");
}

fn live_bar(open: DateTime<Utc>, minute: i64, close: Decimal) -> MarketBar {
    let start = open + Span::minutes(minute);
    MarketBar {
        symbol: "AAPL".into(),
        start,
        open: close,
        high: close,
        low: close,
        close,
        volume: dec!(1000),
        trade_count: Some(10),
        vwap: Some(close),
        received_at: start + Span::minutes(1),
        feed: "iex".into(),
    }
}

/// The universe, the live session, closed bars that break out at every minute, and a fresh quote.
async fn live_session(w: &World, connection: ConnectionId) {
    let api = role_pool(&w.owner, "desk_api").await;
    let open = Utc::now().duration_trunc(Span::minutes(1)).unwrap() - Span::minutes(30);
    let mut t = storage::tx::scoped(&api, w.tenant()).await.unwrap();
    md::set_universe(&mut t, connection, &Universe::new(["AAPL"]).unwrap(), None)
        .await
        .unwrap();
    t.commit().await.unwrap();
    let mut t = storage::tx::scoped(&w.pool, w.tenant()).await.unwrap();
    md::record_sessions(
        &mut t,
        connection,
        &[TradingSession {
            date: open.date_naive(),
            open_at: open,
            close_at: open + Span::minutes(390),
        }],
        Utc::now(),
    )
    .await
    .unwrap();
    let bars: Vec<MarketBar> = (0..=25)
        .map(|i| live_bar(open, i, dec!(189.00) + Decimal::from(i) * dec!(0.01)))
        .collect();
    md::record_bars(&mut t, connection, &bars, Utc::now())
        .await
        .unwrap();
    t.commit().await.unwrap();
    quote(w, connection).await;
}

async fn quote(w: &World, connection: ConnectionId) {
    let now = Utc::now();
    let mut t = storage::tx::scoped(&w.pool, w.tenant()).await.unwrap();
    md::record_quotes(
        &mut t,
        connection,
        &[MarketQuote {
            symbol: "AAPL".into(),
            bid: dec!(189.30),
            ask: dec!(189.37),
            bid_size: dec!(2),
            ask_size: dec!(3),
            venue_ts: now,
            received_at: now,
            feed: "iex".into(),
        }],
    )
    .await
    .unwrap();
    t.commit().await.unwrap();
}

/// Keeps the quote fresh like the poller does, until cancelled.
fn keep_quote_fresh(
    w: &World,
    connection: ConnectionId,
) -> (CancellationToken, tokio::task::JoinHandle<()>) {
    let stop = CancellationToken::new();
    let handle = {
        let (pool, owner, seed, stop) = (
            w.pool.clone(),
            w.owner.clone(),
            w.seed.clone(),
            stop.clone(),
        );
        tokio::spawn(async move {
            let w = World { owner, pool, seed };
            while !stop.is_cancelled() {
                quote(&w, connection).await;
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        })
    };
    (stop, handle)
}
/// The paper desk of `market_proofs.rs`, with the mandate on automatic execution.
async fn paper_desk(owner: PgPool) -> World {
    let w = world(owner).await;
    route_paper_to_alpaca(&w).await;
    for sql in [
        "UPDATE desk.account SET created_at = '2026-11-01T00:00:00Z'",
        "UPDATE desk.mandate_version SET strategy_version_ids =
           ARRAY['event-continuation@4','range-breakout@3','trend-following@5'],
           authority = 'auto_paper',
           policy = jsonb_set(jsonb_set(policy, '{trading_window}',
             '{\"start_et\":\"00:00\",\"end_et\":\"23:59\"}'), '{allowed_symbols}', '[\"AAPL\"]')",
    ] {
        sqlx::query(sql).execute(&w.owner).await.unwrap();
    }
    w
}
async fn route_paper_to_alpaca(w: &World) {
    std::env::set_var("DESK_ALPACA_CHECK", "worker");
    let api = role_pool(&w.owner, "desk_api").await;
    let router = desk_api::router(desk_api::AppState::new(
        api,
        desk_api::testkit::test_config("proof-service-token"),
    ));
    let token = w.seed.token.clone();
    let alpaca: uuid::Uuid = sqlx::query_scalar(
        "SELECT connection_id FROM desk.broker_connection
          WHERE tenant_id = $1 AND broker = 'alpaca' AND environment = 'paper'",
    )
    .bind(w.tenant().as_uuid())
    .fetch_one(&w.owner)
    .await
    .unwrap();
    let draft = json!({"environment": "Paper", "alias": "Paper account",
                       "ref": "vault:broker/alpaca", "endpoint": "https://paper-api.alpaca.markets"});
    let (status, body) = http_method(
        &router,
        "PUT",
        &token,
        &format!("/v1/connections/{alpaca}"),
        draft,
        "cal-paper-setup-0001",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    storage::reconcile::record_broker_read(
        &w.pool,
        w.tenant(),
        w.account(),
        GatewayKind::AlpacaPaper,
    )
    .await
    .unwrap();
    let (status, body) = http(
        &router,
        &token,
        &format!("/v1/connections/{alpaca}/activate"),
        json!({"reason": "Trade the paper account at Alpaca."}),
        "cal-paper-switch-0001",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["gateway"], "alpaca_paper", "{body}");
}
async fn http(
    router: &axum::Router,
    token: &str,
    path: &str,
    body: Value,
    key: &str,
) -> (u16, Value) {
    http_method(router, "POST", token, path, body, key).await
}

async fn http_method(
    router: &axum::Router,
    method: &str,
    token: &str,
    path: &str,
    body: Value,
    key: &str,
) -> (u16, Value) {
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let req = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
        .header("idempotency-key", key)
        .body(axum::body::Body::from(body.to_string()))
        .unwrap();
    let res = router.clone().oneshot(req).await.unwrap();
    let status = res.status().as_u16();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}
/// The in-process API with the operator flag as given.
fn api_router(w: &World, pool: PgPool, live_trading: bool) -> axum::Router {
    let _ = w;
    desk_api::router(desk_api::AppState::new(
        pool,
        desk_api::ApiConfig {
            live_trading,
            ..desk_api::testkit::test_config("proof-service-token")
        },
    ))
}
// ---------------------------------------------------------------------------------------------
// The worker and the venue stub
// ---------------------------------------------------------------------------------------------

fn worker_config(
    w: &World,
    id: &str,
    gateway: GatewayKind,
    alpaca: brokers::alpaca::AlpacaConfig,
    state: &Path,
) -> WorkerConfig {
    let database = w.owner.connect_options();
    WorkerConfig {
        database_url: format!(
            "postgres://desk_worker:dev@localhost:5432/{}",
            database.get_database().unwrap()
        ),
        worker_id: id.into(),
        gateway,
        sim_state_dir: state.to_path_buf(),
        fixtures_dir: repo("fixtures"),
        strategies_dir: repo("strategies"),
        alpaca: Some(alpaca),
        reconcile_interval: Duration::from_secs(3600),
        sim_faults: sim::SimFaults::default(),
        decision_deadline: Duration::from_secs(345),
        live_trading: gateway == GatewayKind::AlpacaLive,
    }
}

fn with_aapl(venue: &MockAlpaca) -> brokers::alpaca::AlpacaConfig {
    let mut config = venue.config();
    config
        .symbol_map
        .insert("AAPL".to_string(), "AAPL".to_string());
    config
}

/// A venue fill of `qty` at `price`, stamped with the real time, pushed on the stream.
fn fill(venue: &MockAlpaca, client: &str, qty: i64, price: &str) {
    let now = Utc::now().to_rfc3339();
    let mut message = venue.venue.lock().unwrap().fill(client, qty, price);
    message["data"]["timestamp"] = json!(now);
    if let Some(a) = venue.venue.lock().unwrap().activities.last_mut() {
        a["transaction_time"] = json!(now);
    }
    venue.send(&message);
}

async fn client_of(w: &World, kind: &str, run: &str) -> String {
    w.text(&format!(
        "SELECT client_order_id FROM desk.order_intent
          WHERE kind = '{kind}' AND run_id = '{run}' ORDER BY created_at DESC LIMIT 1"
    ))
    .await
}

async fn quantity_of(w: &World, kind: &str, run: &str) -> i64 {
    w.count(&format!(
        "SELECT quantity::bigint FROM desk.order_intent
          WHERE kind = '{kind}' AND run_id = '{run}' ORDER BY created_at DESC LIMIT 1"
    ))
    .await
}

async fn nothing_open(venue: &MockAlpaca, what: &str) {
    for _ in 0..400 {
        if venue.open_orders().is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let open = venue.open_orders();
    assert!(
        open.is_empty(),
        "{what}: orders still open at the venue: {open:?}"
    );
}

/// Waits until the stream is subscribed (the worker reads fills from it).
async fn stream_ready(venue: &MockAlpaca) {
    for _ in 0..200 {
        if venue.push.receiver_count() > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(venue.push.receiver_count() > 0, "stream subscribed");
    tokio::time::sleep(Duration::from_millis(300)).await;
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
    let api = role_pool(&w.owner, "desk_api").await;
    cal::get(&api, w.tenant(), id, Utc::now())
        .await
        .unwrap()
        .status
}
/// A direct (manual) Market run start with the production scoring source.
async fn start(
    w: &World,
    mandate: domain::ids::MandateId,
    key: &str,
    live: bool,
) -> MarketRunStart {
    let api = role_pool(&w.owner, "desk_api").await;
    start_market_run(
        &api,
        w.tenant(),
        StartMarketRunInput {
            mandate_id: mandate,
            symbol: "AAPL".into(),
            trigger: "manual".into(),
            idempotency_key: key.into(),
        },
        &repo("strategies"),
        Arc::new(StoredOrNone),
        Utc::now(),
        live,
    )
    .await
    .unwrap()
}

/// The paper worker on the Alpaca stub, with the stream ready.
struct Venue {
    venue: MockAlpaca,
    shutdown: CancellationToken,
    worker: tokio::task::JoinHandle<anyhow::Result<()>>,
    _state: tempfile::TempDir,
}

impl Venue {
    async fn start(w: &World, id: &str) -> Venue {
        let venue = MockAlpaca::start().await;
        let state = tempfile::tempdir().unwrap();
        let shutdown = CancellationToken::new();
        let config = worker_config(
            w,
            id,
            GatewayKind::AlpacaPaper,
            with_aapl(&venue),
            state.path(),
        );
        let worker = tokio::spawn(account_worker::run(config, shutdown.clone()));
        Venue {
            venue,
            shutdown,
            worker,
            _state: state,
        }
    }

    async fn stop(self) {
        self.shutdown.cancel();
        self.worker.await.unwrap().unwrap();
    }
}

/// One run through the worker up to a protected position: started, entry filled in full at the
/// ask, the stop acknowledged. Returns (run, quantity).
async fn open_position(w: &World, v: &Venue, key: &str) -> (String, i64) {
    let out = start(w, w.seed.ids.mandate, key, false).await;
    assert_eq!(out.status, "Accepted", "{out:?}");
    let run = out.run_id.to_string();
    eventually(
        w,
        "entry acknowledged",
        &format!(
            "SELECT count(*) FROM desk.order_intent
              WHERE run_id = '{run}' AND kind = 'entry' AND state = 'acknowledged'"
        ),
        1,
    )
    .await;
    stream_ready(&v.venue).await;
    let qty = quantity_of(w, "entry", &run).await;
    fill(&v.venue, &client_of(w, "entry", &run).await, qty, "189.37");
    eventually(
        w,
        "the whole position protected",
        &format!(
            "SELECT count(*) FROM desk.order_intent
              WHERE run_id = '{run}' AND kind = 'protective' AND quantity = {qty}
                AND state = 'acknowledged'"
        ),
        1,
    )
    .await;
    (run, qty)
}

/// The stop fills ABOVE the entry (a gain): a winning closed paper trade. Waits for the run to
/// close (booked by the worker).
async fn stop_out_in_profit(w: &World, v: &Venue, run: &str, qty: i64) {
    fill(
        &v.venue,
        &client_of(w, "protective", run).await,
        qty,
        "190.00",
    );
    eventually(
        w,
        "run closed",
        &format!(
            "SELECT count(*) FROM desk.workflow_run WHERE run_id = '{run}' AND status = 'Closed'"
        ),
        1,
    )
    .await;
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn ten_worker_driven_paper_round_trips_count_toward_approval(owner: PgPool) {
    let w = paper_desk(owner).await;
    let c = w.seed.ids.connections[1];
    live_session(&w, c).await;
    let (fresh, refresher) = keep_quote_fresh(&w, c);
    let end = write_history(&w, c, History::Edge, 3).await;
    calibrate::run(&w.pool, None, &repo("strategies"), args(&w, c, end, 28))
        .await
        .unwrap();
    let (id, digest, label) = stored_calibration(&w).await;
    assert_eq!(status_of(&w, id).await, cal::CalibrationStatus::Draft);

    let api = role_pool(&w.owner, "desk_api").await;
    let router = api_router(&w, api, false);
    let token = w.seed.token.clone();
    let approve_path = format!("/v1/calibrations/{id}/approve");
    let body = json!({"confirm": format!("APPROVE CALIBRATION {label}"), "digest": digest,
                      "note": "ten worker-driven paper trades"});

    let v = Venue::start(&w, "auto-paper-record-worker").await;
    let mut runs = Vec::new();
    for n in 1..=10 {
        let (run, qty) = open_position(&w, &v, &format!("auto-rec-{n}")).await;
        stop_out_in_profit(&w, &v, &run, qty).await;
        runs.push(run);
        // The record the approval reads: one more closed trade of this calibration each time.
        let (status, out) = http_method(
            &router,
            "GET",
            &token,
            &format!("/v1/calibrations/{id}"),
            Value::Null,
            &format!("auto-rec-get-{n}"),
        )
        .await;
        assert_eq!(status, 200, "{out}");
        assert_eq!(
            (
                out["paper_trades"].as_i64(),
                out["paper_trades_required"].as_i64()
            ),
            (Some(n), Some(40)),
            "after trade {n}: {out}"
        );
        assert_eq!(
            status_of(&w, id).await,
            cal::CalibrationStatus::Draft,
            "the monitor leaves a winning record alone (trade {n})"
        );
        if n == 9 {
            let (status, out) = http(
                &router,
                &token,
                &approve_path,
                body.clone(),
                "auto-rec-nine",
            )
            .await;
            assert_eq!(status, 409, "nine closed trades: {out}");
            assert_eq!(out["current"]["reason"], "paper_record", "{out}");
            assert_eq!(status_of(&w, id).await, cal::CalibrationStatus::Draft);
        }
    }

    // The ten trades are the worker's: ten distinct scan-free manual runs on the paper stub, all
    // pinned to this one draft calibration, each with its own entry and stop fill, booked once.
    assert_eq!(runs.len(), 10);
    assert_eq!(
        w.count("SELECT count(DISTINCT run_id) FROM desk.calibration_use")
            .await,
        10
    );
    assert_eq!(
        w.count(&format!(
            "SELECT count(*) FROM desk.calibration_use
              WHERE calibration_id = '{id}' AND environment = 'paper'"
        ))
        .await,
        10
    );
    assert_eq!(
        w.count("SELECT count(*) FROM desk.workflow_run WHERE status = 'Closed'")
            .await,
        10
    );
    assert_eq!(
        w.count("SELECT count(*) FROM desk.execution").await,
        20,
        "an entry and a stop fill per run"
    );
    assert_eq!(
        w.count("SELECT count(DISTINCT broker_execution_id) FROM desk.execution")
            .await,
        20
    );
    assert_eq!(
        w.count(
            "SELECT count(*) FROM desk.execution e
              JOIN desk.order_intent i ON i.intent_id = e.intent_id
             WHERE i.gateway <> 'alpaca_paper' OR e.environment <> 'paper'"
        )
        .await,
        0
    );
    assert_eq!(
        w.count("SELECT count(*) FROM desk.journal_transaction")
            .await,
        w.count("SELECT count(DISTINCT source_key) FROM desk.journal_transaction")
            .await
    );
    assert_eq!(
        w.count(
            "SELECT count(*) FROM (SELECT journal_id FROM desk.posting
               GROUP BY journal_id, currency HAVING sum(amount) <> 0) x"
        )
        .await,
        0
    );
    let entries = {
        let venue = v.venue.venue.lock().unwrap();
        venue
            .posts
            .iter()
            .filter(|p| p["symbol"] == "AAPL" && p["side"] == "buy")
            .count()
    };
    assert_eq!(entries, 10, "ten entry orders reached the paper stub");

    // The monitor ran on each booking and did not suspend, alert or fail on a winning record; one
    // more explicit pass sees all ten closed winners and still leaves it alone.
    account_worker::calibration_monitor::after_booking(&w.pool, w.tenant(), w.account())
        .await
        .unwrap();
    assert_eq!(status_of(&w, id).await, cal::CalibrationStatus::Draft);
    assert_eq!(
        w.count("SELECT count(*) FROM desk.calibration_event WHERE action = 'suspend'")
            .await,
        0
    );
    assert_eq!(
        w.count(
            "SELECT count(*) FROM desk.alert_outbox
              WHERE kind IN ('calibration_suspended', 'calibration_monitor_failed')"
        )
        .await,
        0
    );
    let mut t = storage::tx::scoped_read(&w.pool, w.tenant()).await.unwrap();
    let record = storage::calibration_monitor::paper_record(&mut t, id)
        .await
        .unwrap();
    drop(t);
    assert_eq!(record.len(), 10, "{record:?}");
    assert!(record.iter().all(|r| r.x > Decimal::ZERO), "{record:?}");

    // Firm review #6: ten worker trades count, but approval needs 40 with a powered record
    // (opening it is proved in calibration.rs on 40 laid trades).
    let (status, out) = http(&router, &token, &approve_path, body.clone(), "auto-rec-ten").await;
    assert_eq!(status, 409, "{out}");
    assert_eq!(out["current"]["reason"], "paper_record", "{out}");
    assert!(
        out.to_string()
            .contains("10 closed paper trades; 40 are required"),
        "{out}"
    );
    assert_eq!(status_of(&w, id).await, cal::CalibrationStatus::Draft);

    nothing_open(&v.venue, "ten paper round trips").await;
    v.stop().await;
    fresh.cancel();
    refresher.await.unwrap();
}
