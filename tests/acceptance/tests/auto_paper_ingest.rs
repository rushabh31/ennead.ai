//! Autonomous paper trading through the real ingest loop (Fable ruling (c), T2).
//!
//! `calibration.rs` calls `market_scan::scan` directly. Here nothing calls the scan: the real
//! `ingest::run` polls a stub market-data source, stores new closed bars, and `market_scan::
//! after_poll` fires from those stored bars (the production wiring in `ingest.rs`). The mandate is
//! on automatic execution, the stored calibration is a DRAFT (the paper path needs no approval),
//! and the real account worker routes the run to the Alpaca PAPER loopback stub. The exit bars
//! arrive through the same ingest loop.
//!
//! Nothing here talks to a real host. Alpaca live, Alpaca paper and Alpaca market data have never
//! been exercised against the real service by these tests. `DESK_MARKET_SCAN` is process-global,
//! so the two tests serialise on one lock and restore the variables on drop.
#[path = "../../../crates/storage/tests/b1/support.rs"]
mod support;

use account_worker::calibrate::{self, CalibrateArgs};
use account_worker::ingest::{self, IngestConfig};
use account_worker::WorkerConfig;
use brokers::testkit::alpaca::MockAlpaca;
use chrono::{DateTime, Duration as Span, DurationRound, NaiveDate, Utc};
use domain::enums::GatewayKind;
use domain::ids::ConnectionId;
use market::session::TradingSession;
use market::source::{
    CalendarDay, MarketBar, MarketDataSource, MarketQuote, MarketTrade, RunSource, SourceError,
    SourceFuture, VenueClock,
};
use market::Universe;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use storage::calibration as cal;
use storage::market_data as md;
use storage::testkit::role_pool;
use support::*;
use tokio_util::sync::CancellationToken;

const VERSION: &str = "range-breakout@3";
const SESSION_MINUTES: i64 = 60;
const SESSIONS: i64 = 180;

fn repo(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(name)
}

// ---------------------------------------------------------------------------------------------
// Process-global environment, serialised
// ---------------------------------------------------------------------------------------------

static ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Holds the lock and sets the scan variables; restores them (removes them) on drop.
struct Env {
    _guard: tokio::sync::MutexGuard<'static, ()>,
}

impl Env {
    async fn new(scan: Option<&str>) -> Env {
        let guard = ENV.lock().await;
        match scan {
            Some(v) => std::env::set_var("DESK_MARKET_SCAN", v),
            None => std::env::remove_var("DESK_MARKET_SCAN"),
        }
        // Never the live flag: this file is paper only.
        std::env::remove_var("DESK_LIVE_TRADING");
        std::env::set_var("DESK_STRATEGIES_DIR", repo("strategies"));
        std::env::set_var("DESK_ALPACA_CHECK", "worker");
        Env { _guard: guard }
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        for k in [
            "DESK_MARKET_SCAN",
            "DESK_LIVE_TRADING",
            "DESK_STRATEGIES_DIR",
            "DESK_ALPACA_CHECK",
        ] {
            std::env::remove_var(k);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Synthetic history (a constructed edge, as calibration.rs)
// ---------------------------------------------------------------------------------------------

type Ohlc = (Decimal, Decimal, Decimal, Decimal);

fn flat(p: Decimal) -> Ohlc {
    (p, p, p, p)
}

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

async fn write_history(w: &World, connection: ConnectionId, end_days_ago: i64) -> NaiveDate {
    let end = Utc::now().date_naive() - Span::days(end_days_ago);
    let dates: Vec<NaiveDate> = (0..SESSIONS)
        .map(|i| end - Span::days(SESSIONS - 1 - i))
        .collect();
    let mut t = storage::tx::scoped(&w.pool, w.tenant()).await.unwrap();
    let sessions: Vec<TradingSession> = dates.iter().map(|d| history_session(*d)).collect();
    md::record_sessions(&mut t, connection, &sessions, Utc::now())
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

fn args(w: &World, connection: ConnectionId, end: NaiveDate) -> CalibrateArgs {
    CalibrateArgs {
        tenant: w.tenant(),
        connection,
        symbols: vec!["AAPL".into()],
        versions: vec![VERSION.into()],
        from: end - Span::days(SESSIONS),
        to: end,
        seed: 42,
        valid_days: 28,
        backfill: false,
        dry_run: false,
    }
}

// ---------------------------------------------------------------------------------------------
// The stub market-data source the ingest loop polls
// ---------------------------------------------------------------------------------------------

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

/// A `RunSource::Market` source held in memory: a fresh quote at every poll once `quotes` is on
/// (before that the quote feed refuses) and the bars the test has pushed so far. Calendar and clock refuse (recorded as a feed failure, harmless: the
/// session is already stored), and so does the trade tape.
#[derive(Clone)]
struct StubData {
    bars: Arc<Mutex<Vec<MarketBar>>>,
    quotes: Arc<AtomicBool>,
}

impl StubData {
    fn push(&self, bar: MarketBar) {
        self.bars.lock().unwrap().push(bar);
    }
}

fn ready<'a, T: Send + 'a>(v: Result<T, SourceError>) -> SourceFuture<'a, T> {
    Box::pin(std::future::ready(v))
}

impl MarketDataSource for StubData {
    fn run_source(&self) -> RunSource {
        RunSource::Market
    }

    fn latest_quotes<'a>(&'a self, _: &'a [String]) -> SourceFuture<'a, Vec<MarketQuote>> {
        if !self.quotes.load(Ordering::SeqCst) {
            return ready(Err(SourceError::Unsupported("no quote yet".into())));
        }
        // Stamped just before the poll's own `now`, as a venue's timestamp always is: a quote
        // from the future of the scan's clock would not count as a fresh quote.
        let now = Utc::now() - Span::seconds(1);
        ready(Ok(vec![MarketQuote {
            symbol: "AAPL".into(),
            bid: dec!(189.30),
            ask: dec!(189.37),
            bid_size: dec!(2),
            ask_size: dec!(3),
            venue_ts: now,
            received_at: now,
            feed: "iex".into(),
        }]))
    }

    fn latest_trades<'a>(&'a self, _: &'a [String]) -> SourceFuture<'a, Vec<MarketTrade>> {
        ready(Err(SourceError::Unsupported("no trade tape".into())))
    }

    fn bars<'a>(
        &'a self,
        _: &'a [String],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> SourceFuture<'a, Vec<MarketBar>> {
        let held = self
            .bars
            .lock()
            .unwrap()
            .iter()
            .filter(|b| b.start >= start && b.start <= end)
            .cloned()
            .collect();
        ready(Ok(held))
    }

    fn clock(&self) -> SourceFuture<'_, VenueClock> {
        ready(Err(SourceError::Unsupported("no venue clock".into())))
    }

    fn calendar(&self, _: NaiveDate, _: NaiveDate) -> SourceFuture<'_, Vec<CalendarDay>> {
        ready(Err(SourceError::Unsupported("no calendar".into())))
    }
}

/// The real ingest loop on the stub source, polling every 300 ms with no bar grace.
fn spawn_ingest(
    w: &World,
    connection: ConnectionId,
    data: StubData,
) -> (CancellationToken, tokio::task::JoinHandle<()>) {
    let stop = CancellationToken::new();
    let mut cfg = IngestConfig::new(w.tenant(), connection);
    cfg.poll_every = Duration::from_millis(300);
    cfg.bar_grace = Span::zero();
    let handle = {
        let (pool, stop) = (w.pool.clone(), stop.clone());
        tokio::spawn(async move {
            ingest::run(
                pool,
                cfg,
                Arc::new(data),
                None,
                Arc::new(domain::time::SystemClock),
                stop,
            )
            .await
            .unwrap();
        })
    };
    (stop, handle)
}

// ---------------------------------------------------------------------------------------------
// The desk and the worker
// ---------------------------------------------------------------------------------------------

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
    let (status, body) = http(
        &router,
        "PUT",
        &token,
        &format!("/v1/connections/{alpaca}"),
        draft,
        "ingest-paper-setup-0001",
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
        "POST",
        &token,
        &format!("/v1/connections/{alpaca}/activate"),
        json!({"reason": "Trade the paper account at Alpaca."}),
        "ingest-paper-switch-0001",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["gateway"], "alpaca_paper", "{body}");
}

async fn http(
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

/// The universe and the (empty of bars) live session around the real time. Bars arrive only
/// through ingest. Returns the session open.
async fn universe_and_session(w: &World, connection: ConnectionId) -> DateTime<Utc> {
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
    t.commit().await.unwrap();
    open
}

fn worker_config(w: &World, alpaca: brokers::alpaca::AlpacaConfig, state: &Path) -> WorkerConfig {
    let database = w.owner.connect_options();
    WorkerConfig {
        database_url: format!(
            "postgres://desk_worker:dev@localhost:5432/{}",
            database.get_database().unwrap()
        ),
        worker_id: "auto-paper-ingest-worker".into(),
        gateway: GatewayKind::AlpacaPaper,
        sim_state_dir: state.to_path_buf(),
        fixtures_dir: repo("fixtures"),
        strategies_dir: repo("strategies"),
        alpaca: Some(alpaca),
        reconcile_interval: Duration::from_secs(3600),
        sim_faults: sim::SimFaults::default(),
        decision_deadline: Duration::from_secs(345),
        live_trading: false,
    }
}

fn fill(venue: &MockAlpaca, client: &str, qty: i64, price: &str) {
    let now = Utc::now().to_rfc3339();
    let mut message = venue.venue.lock().unwrap().fill(client, qty, price);
    message["data"]["timestamp"] = json!(now);
    if let Some(a) = venue.venue.lock().unwrap().activities.last_mut() {
        a["transaction_time"] = json!(now);
    }
    venue.send(&message);
}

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
    assert!(open.is_empty(), "{what}: still open at the venue: {open:?}");
}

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

/// A closed bar for the minute that just ended, delivered through the ingest source.
fn close_bar(data: &StubData, open: DateTime<Utc>, close: Decimal) -> i64 {
    let minute = (Utc::now() - open).num_minutes() - 1;
    data.push(live_bar(open, minute, close));
    minute
}

fn dec_of(v: &Value) -> Option<Decimal> {
    v.as_str().and_then(|s| s.parse::<Decimal>().ok())
}

async fn draft_calibration(w: &World, c: ConnectionId) -> (uuid::Uuid, String) {
    let end = write_history(w, c, 3).await;
    let report = calibrate::run(&w.pool, None, &repo("strategies"), args(w, c, end))
        .await
        .unwrap();
    assert!(report.pairs[0].model_support, "{report:?}");
    let (id, label): (uuid::Uuid, String) = sqlx::query_as(
        "SELECT calibration_id, label FROM desk.calibration
          WHERE symbol = 'AAPL' AND strategy_version_id = 'range-breakout@3'
          ORDER BY created_at DESC LIMIT 1",
    )
    .fetch_one(&w.owner)
    .await
    .unwrap();
    let api = role_pool(&w.owner, "desk_api").await;
    let status = cal::get(&api, w.tenant(), id, Utc::now())
        .await
        .unwrap()
        .status;
    assert_eq!(status, cal::CalibrationStatus::Draft);
    (id, label)
}

// ---------------------------------------------------------------------------------------------
// 1. new stored bars -> after_poll -> a run starts, trades, closes, books once
// ---------------------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn ingest_driven_scan_starts_trades_and_books_a_paper_run(owner: PgPool) {
    let _env = Env::new(Some("paper")).await;
    let w = paper_desk(owner).await;
    let c = w.seed.ids.connections[1];
    let open = universe_and_session(&w, c).await;
    let (id, label) = draft_calibration(&w, c).await;
    assert_eq!(
        w.count("SELECT count(*) FROM desk.workflow_run").await,
        0,
        "nothing has polled yet"
    );

    // The venue stub and the worker are up first, so the run is picked up as soon as it exists.
    let venue = MockAlpaca::start().await;
    let state = tempfile::tempdir().unwrap();
    let shutdown = CancellationToken::new();
    let mut alpaca = venue.config();
    alpaca.symbol_map.insert("AAPL".into(), "AAPL".into());
    let worker = tokio::spawn(account_worker::run(
        worker_config(&w, alpaca, state.path()),
        shutdown.clone(),
    ));

    // Ingest polls a source holding 25 closed bars (minutes 0 to 24) and no quote yet, so the
    // scan those bars fire cannot start a run (no quote is ingested), whichever poll stores them.
    // Then the quote feed comes on, and the next closed bar (minute 25), delivered by a later
    // poll with its quote, is what starts the run through `after_poll`. The test never calls
    // the scan.
    let data = StubData {
        bars: Arc::new(Mutex::new(
            (0..=24)
                .map(|i| live_bar(open, i, dec!(189.00) + Decimal::from(i) * dec!(0.01)))
                .collect(),
        )),
        quotes: Arc::new(AtomicBool::new(false)),
    };
    let (ingest_stop, ingest_task) = spawn_ingest(&w, c, data.clone());
    eventually(
        &w,
        "the first bars stored by ingest",
        "SELECT count(*) FROM desk.market_observation WHERE kind = 'bar_1m'",
        25,
    )
    .await;
    // Quotes first: a poll that stored bar 25 without a quote would spend its scan.
    data.quotes.store(true, Ordering::SeqCst);
    data.push(live_bar(open, 25, dec!(189.25)));
    eventually(
        &w,
        "a scan run exists",
        "SELECT count(*) FROM desk.workflow_run WHERE trigger = 'scan'",
        1,
    )
    .await;
    assert_eq!(
        w.count("SELECT count(*) FROM desk.market_observation WHERE kind = 'bar_1m'")
            .await,
        26,
        "every bar the run saw was stored by ingest"
    );
    let run = w.text("SELECT run_id::text FROM desk.workflow_run").await;
    assert_eq!(
        w.text("SELECT environment::text FROM desk.workflow_run")
            .await,
        "paper"
    );

    // The run pins the draft calibration (the paper path needs no approval).
    let pinned: Value = sqlx::query_scalar(
        "SELECT payload->'snapshot' FROM desk.trace_event
          WHERE run_id = $1::uuid AND event_type = 'run.created' ORDER BY seq LIMIT 1",
    )
    .bind(&run)
    .fetch_one(&w.owner)
    .await
    .unwrap();
    let entry = &pinned["calibrations"][0];
    assert_eq!(entry["calibration_id"], json!(id), "{pinned}");
    assert_eq!(entry["label"], json!(label), "{pinned}");
    assert_eq!(entry["status"], "draft", "{pinned}");
    assert_eq!(
        w.text(&format!(
            "SELECT calibration_id::text || ' ' || environment::text FROM desk.calibration_use
              WHERE run_id = '{run}'"
        ))
        .await,
        format!("{id} paper")
    );

    // The entry reaches the PAPER stub, sized by the stored plan, at the ingested ask.
    eventually(
        &w,
        "entry acknowledged",
        "SELECT count(*) FROM desk.order_intent WHERE kind = 'entry' AND state = 'acknowledged'",
        1,
    )
    .await;
    let qty = quantity_of(&w, "entry", &run).await;
    assert!(qty > 0);
    let entry_post = {
        let v = venue.venue.lock().unwrap();
        v.posts
            .iter()
            .find(|p| p["symbol"] == "AAPL" && p["side"] == "buy")
            .cloned()
            .expect("an entry POST")
    };
    assert_eq!(entry_post["qty"], json!(qty.to_string()), "{entry_post}");
    assert_eq!(dec_of(&entry_post["limit_price"]), Some(dec!(189.37)));
    stream_ready(&venue).await;

    let entry_client = client_of(&w, "entry", &run).await;
    fill(&venue, &entry_client, qty, "189.37");
    eventually(&w, "entry fill", "SELECT count(*) FROM desk.execution", 1).await;
    eventually(
        &w,
        "the whole position protected",
        &format!(
            "SELECT count(*) FROM desk.order_intent
              WHERE kind = 'protective' AND quantity = {qty} AND state = 'acknowledged'"
        ),
        1,
    )
    .await;

    // Exit bars arrive through ingest too. Scale-out above the +143.91 bp level.
    close_bar(&data, open, dec!(192.10));
    let scale_qty: i64 = (Decimal::from(qty) * dec!(0.625))
        .floor()
        .try_into()
        .unwrap();
    eventually(
        &w,
        "scale-out sent",
        &format!(
            "SELECT count(*) FROM desk.order_intent
              WHERE kind = 'exit' AND quantity = {scale_qty} AND state = 'acknowledged'"
        ),
        1,
    )
    .await;
    // A Market run sends at most one exit per wall-clock minute (`exit.triggered` at the minute):
    // the trailing bar is pushed only once the minute the scale-out was sent in has passed.
    let sent_minute = (Utc::now() - open).num_minutes();
    let scale = client_of(&w, "exit", &run).await;
    fill(&venue, &scale, scale_qty, "192.10");
    eventually(
        &w,
        "scale-out fill",
        "SELECT count(*) FROM desk.execution",
        2,
    )
    .await;

    while (Utc::now() - open).num_minutes() <= sent_minute {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    close_bar(&data, open, dec!(191.40));
    eventually(
        &w,
        "trailing exit sent",
        &format!(
            "SELECT count(*) FROM desk.order_intent
              WHERE kind = 'exit' AND quantity = {} AND state = 'acknowledged'",
            qty - scale_qty
        ),
        1,
    )
    .await;
    let rest = client_of(&w, "exit", &run).await;
    fill(&venue, &rest, qty - scale_qty, "191.40");
    eventually(&w, "exit fill", "SELECT count(*) FROM desk.execution", 3).await;
    eventually(
        &w,
        "run closed",
        &format!(
            "SELECT count(*) FROM desk.workflow_run WHERE run_id = '{run}' AND status = 'Closed'"
        ),
        1,
    )
    .await;

    // Every fill booked once; postings balance; the scan did not start a second run on the
    // exit bars (an open run blocks it) and the closed run left nothing open.
    assert_eq!(
        (
            w.count("SELECT count(*) FROM desk.execution").await,
            w.count("SELECT count(DISTINCT broker_execution_id) FROM desk.execution")
                .await
        ),
        (3, 3)
    );
    assert_eq!(
        w.count(
            "SELECT count(*) FROM (SELECT journal_id FROM desk.posting
               GROUP BY journal_id, currency HAVING sum(amount) <> 0) x"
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
    assert_eq!(w.count("SELECT count(*) FROM desk.workflow_run").await, 1);
    nothing_open(&venue, "ingest-driven paper run").await;

    ingest_stop.cancel();
    ingest_task.await.unwrap();
    shutdown.cancel();
    worker.await.unwrap().unwrap();
}

// ---------------------------------------------------------------------------------------------
// 2. DESK_MARKET_SCAN unset (or unreadable): bars are stored, after_poll starts nothing
// ---------------------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn without_the_scan_setting_ingest_starts_nothing(owner: PgPool) {
    // The whole test under the lock: `paper_desk` routes to Alpaca and needs DESK_ALPACA_CHECK.
    let _env = Env::new(None).await;
    let w = paper_desk(owner).await;
    let c = w.seed.ids.connections[1];
    let open = universe_and_session(&w, c).await;
    draft_calibration(&w, c).await;

    // Unset, then an unreadable value: both mean off.
    for (k, setting) in [None, Some("banana")].into_iter().enumerate() {
        match setting {
            Some(v) => std::env::set_var("DESK_MARKET_SCAN", v),
            None => std::env::remove_var("DESK_MARKET_SCAN"),
        }
        let before = w
            .count("SELECT count(*) FROM desk.market_observation WHERE kind = 'bar_1m'")
            .await;
        let data = StubData {
            bars: Arc::new(Mutex::new(
                // Disjoint minutes per round, so each round has new bars to store.
                (13 * k as i64..13 * (k as i64 + 1))
                    .map(|i| live_bar(open, i, dec!(189.00) + Decimal::from(i) * dec!(0.01)))
                    .collect(),
            )),
            quotes: Arc::new(AtomicBool::new(true)),
        };
        let (stop, task) = spawn_ingest(&w, c, data);
        // New closed bars are stored (the condition that fires after_poll when the scan is on)
        // and several polls pass.
        let mut stored = before;
        for _ in 0..100 {
            stored = w
                .count("SELECT count(*) FROM desk.market_observation WHERE kind = 'bar_1m'")
                .await;
            if stored > before {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(stored > before, "{setting:?}: ingest stored new bars");
        tokio::time::sleep(Duration::from_millis(1500)).await;
        stop.cancel();
        task.await.unwrap();
        for table in ["workflow_run", "decision", "order_intent", "execution"] {
            assert_eq!(
                w.count(&format!("SELECT count(*) FROM desk.{table}")).await,
                0,
                "{setting:?}: {table} must stay empty"
            );
        }
    }
}
