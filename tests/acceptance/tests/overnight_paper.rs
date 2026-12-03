//! Overnight execution on paper, end to end (SW2 slice N-Z, design 2026-12-03 section 12).
//!
//! A seeded, supported `daily-reversal@1` pair (a stored `calib-d@1` row with model support) is
//! started by hand after the open and goes through the real account worker on the loopback Alpaca
//! paper stub: the entry (`day`) fills, the protective stop rests at the venue (`stop`, `gtc`),
//! the worker is stopped overnight, and on restart the run rolls into each session that opened
//! meanwhile (one `run_session` row each) until its pinned session time stop is due, then sells
//! at the open and books one receipt that nets to the ledger. A second run gaps through its stop
//! while the worker is down; the restart books the gap fill once and the run never rolls. The
//! same decision approved as live is refused at T1 (`OVERNIGHT_NOT_PAPER`), before any venue call.
//!
//! Time. The account worker runs on the wall clock (`SystemClock`, no injection point), and the
//! roll reads only calendar sessions dated up to the wall clock's date, so the worker itself can
//! never see a later session open inside a test. The calendar is therefore real-shaped (the entry
//! session opened five minutes ago, the next seven sessions open on the next seven days), and
//! while the worker is stopped "overnight" the test does what the worker's Market step does at
//! each later open with that open's time passed explicitly: it takes the writer lease, ticks,
//! rolls (`run_session::roll_due_fenced`), ticks and supervises (`supervise_market_fenced`), then
//! lets the lease lapse. Everything that touches the venue (entry, stop, exit dispatch, the sweep
//! that books a fill missed while down, booking and the receipt) is the real worker's.
//!
//! Nothing here talks to a real host on purpose. Alpaca paper overnight holds, `gtc` stops over a
//! gap and corporate actions were never exercised against the real service; Alpaca live never
//! was either. A good paper result here is not evidence for live, and live overnight is not built.
#[path = "../../../crates/storage/tests/b1/support.rs"]
mod support;

use account_worker::WorkerConfig;
use brokers::alpaca_corporate_actions::CorporateAction;
use brokers::testkit::alpaca::MockAlpaca;
use chrono::{DateTime, Duration as Span, DurationRound, NaiveDate, Utc};
use domain::enums::{Environment, GateCode, GatewayKind};
use domain::error::ApiError;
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
use storage::market_data as md;
use storage::market_runs::{start_market_run, MarketRunStart, StartMarketRunInput};
use storage::scoring::StoredOrNone;
use storage::testkit::role_pool;
use support::*;
use tokio_util::sync::CancellationToken;

const VERSION: &str = "daily-reversal@1";
const TOKEN_CONFIG: &str = "overnight-service-token";

fn repo(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(name)
}

// ---------------------------------------------------------------------------------------------
// The compressed calendar
// ---------------------------------------------------------------------------------------------

/// The entry session's open (five minutes before the start: inside the 2..=15 minute window) and
/// its New York date.
#[derive(Clone, Copy)]
struct Times {
    t0: DateTime<Utc>,
    today: NaiveDate,
}

impl Times {
    fn now() -> Times {
        let t0 = Utc::now().duration_trunc(Span::minutes(1)).unwrap() - Span::minutes(5);
        let today = t0
            .with_timezone(&domain::live::us_eastern_offset(t0.date_naive()))
            .date_naive();
        Times { t0, today }
    }

    fn prior(&self) -> NaiveDate {
        self.today - Span::days(1)
    }

    /// The open of session `n` after the entry session (as recorded by `market`).
    fn open_of(&self, n: i64) -> DateTime<Utc> {
        self.t0 + Span::days(n)
    }
}

async fn record_sessions(w: &World, c: ConnectionId, sessions: &[TradingSession]) {
    let mut t = storage::tx::scoped(&w.pool, w.tenant()).await.unwrap();
    md::record_sessions(&mut t, c, sessions, Utc::now())
        .await
        .unwrap();
    t.commit().await.unwrap();
}

/// 300 daily bars of AAPL ending on `last`: a steady uptrend, then two down days, so
/// daily-reversal@1 (close above its 200-session average, RSI(2) below 10) enters. Every night is
/// flat (open = prior close), so the gap stress uses the 10% floor.
fn daily(last: NaiveDate) -> Vec<MarketBar> {
    let n = 300usize;
    (0..n)
        .map(|i| {
            let date = last - Span::days((n - 1 - i) as i64);
            let up = |k: usize| dec!(100.00) + Decimal::from(k) * dec!(0.10);
            let close = if i + 2 >= n {
                up(n - 3) - Decimal::from(i + 3 - n) * dec!(0.50)
            } else {
                up(i)
            };
            let start = date.and_hms_opt(0, 0, 0).unwrap().and_utc();
            MarketBar {
                symbol: "AAPL".into(),
                start,
                open: close,
                high: close + dec!(0.50),
                low: close - dec!(0.50),
                close,
                volume: dec!(1000000),
                trade_count: Some(1000),
                vwap: Some(close),
                received_at: start + Span::days(1),
                feed: "iex".into(),
            }
        })
        .collect()
}

async fn quote(w: &World, c: ConnectionId) {
    let now = Utc::now();
    let mut t = storage::tx::scoped(&w.pool, w.tenant()).await.unwrap();
    md::record_quotes(
        &mut t,
        c,
        &[MarketQuote {
            symbol: "AAPL".into(),
            bid: dec!(127.98),
            ask: dec!(128.00),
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
    c: ConnectionId,
) -> (CancellationToken, tokio::task::JoinHandle<()>) {
    let stop = CancellationToken::new();
    let (pool, owner, seed, token) = (
        w.pool.clone(),
        w.owner.clone(),
        w.seed.clone(),
        stop.clone(),
    );
    let handle = tokio::spawn(async move {
        let w = World { owner, pool, seed };
        while !token.is_cancelled() {
            quote(&w, c).await;
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    });
    (stop, handle)
}

/// The universe, the prior and the entry session, the entry session's closed minute bars, 300
/// daily bars through the prior session, a clean corporate-action read today and a fresh quote.
async fn market(w: &World, c: ConnectionId, at: Times) {
    let api = role_pool(&w.owner, "desk_api").await;
    let mut t = storage::tx::scoped(&api, w.tenant()).await.unwrap();
    md::set_universe(&mut t, c, &Universe::new(["AAPL"]).unwrap(), None)
        .await
        .unwrap();
    t.commit().await.unwrap();
    let session = |date: NaiveDate, open_at: DateTime<Utc>| TradingSession {
        date,
        open_at,
        close_at: open_at + Span::minutes(390),
    };
    // The calendar a week ahead, as ingest stores it: the corporate-action gate reads the hold
    // plus one session, and the roll reads the sessions that opened since the clock's.
    let mut calendar = vec![
        session(at.prior(), at.t0 - Span::days(1)),
        session(at.today, at.t0),
    ];
    calendar.extend((1..=7).map(|n| session(at.today + Span::days(n), at.t0 + Span::days(n))));
    record_sessions(w, c, &calendar).await;
    let mut t = storage::tx::scoped(&w.pool, w.tenant()).await.unwrap();
    let bars: Vec<MarketBar> = (0..5)
        .map(|i| {
            let start = at.t0 + Span::minutes(i);
            MarketBar {
                symbol: "AAPL".into(),
                start,
                open: dec!(128.00),
                high: dec!(128.10),
                low: dec!(127.90),
                close: dec!(128.00),
                volume: dec!(1000),
                trade_count: Some(10),
                vwap: Some(dec!(128.00)),
                received_at: start + Span::minutes(1),
                feed: "iex".into(),
            }
        })
        .collect();
    md::record_bars(&mut t, c, &bars, Utc::now()).await.unwrap();
    storage::daily_bars::record(&mut t, c, &daily(at.prior()))
        .await
        .unwrap();
    let none: &[CorporateAction] = &[];
    storage::corporate_actions::record_read(&mut t, c, &["AAPL".to_string()], Utc::now(), none)
        .await
        .unwrap();
    t.commit().await.unwrap();
    quote(w, c).await;
}

/// A supported daily calibration (`calib-d@1`) of the pair, stored as the worker role. The body is
/// the shape of `int_paper_widening.rs` (this crate has no `calibration` dependency, so the type is
/// inferred from `storage::calibration::insert`).
async fn seed_calibration(w: &World, c: ConnectionId, at: Times) {
    let digest: String = sqlx::query_scalar(
        "SELECT content_digest FROM desk.strategy_version WHERE strategy_version_id = $1",
    )
    .bind(VERSION)
    .fetch_one(&w.owner)
    .await
    .unwrap();
    let to = at.prior();
    let day = |n: i64| (to - Span::days(n)).to_string();
    let body = json!({
        "symbol": "AAPL",
        "strategy_version_id": VERSION,
        "manifest_digest": digest,
        "method_version": "calib-d@1",
        "params": {
            "reserved_capital": "2000.00", "lambda": "0.10", "alpha": "0.10",
            "selection_sessions": 60, "evaluation_sessions": 120, "min_selection_trades": 10,
            "min_trades": 40, "min_trade_sessions": 20, "min_span_sessions": 40,
            "recent_sessions": 20, "min_recent_trades": 5, "max_gap_to_end_sessions": 3,
            "min_coverage_pct": "80", "bootstrap_resamples": 4000, "stress_floor": "2",
            "valid_days": 7, "news_usable_delay_secs": 120
        },
        "cost_model": {
            "half_spread_bp": "3", "slippage_bp": "1", "stop_slippage_bp": "2",
            "fee_per_execution": "0", "half_spread_source": "default",
            "half_spread_samples": 0, "half_spread_sessions": 0, "half_spread_percentile": "0"
        },
        "seed": 42,
        "feed": "iex",
        "universe_size": 3,
        "data_from": day(299),
        "data_to": day(0),
        "selection_from": day(179),
        "selection_to": day(120),
        "evaluation_from": day(119),
        "evaluation_to": day(0),
        "data_digest": "sha256:aa",
        "family_size": 10,
        "signals": 120,
        "unfilled": 4,
        "selection_trades": 20,
        "sample_size": 84,
        "trade_sessions": 31,
        "ev_net": "12.00",
        "lower_bound": "3.00",
        "es95": "20.00",
        "stdev": "9.00",
        // The floor (CHECK >= 2): the stored stress test then needs stress limit >= 2 x planned loss.
        "stress_ratio": "2",
        "model_support": true,
        "support_reasons": [],
        "capacity_ok": true,
        "lambda": "0.10",
        "reserved_capital": "1000.00",
        "valid_until": (Utc::now() + Span::days(20)).to_rfc3339(),
    });
    let mut t = storage::tx::scoped(&w.pool, w.tenant()).await.unwrap();
    storage::calibration::insert(&mut t, c, &serde_json::from_value(body).unwrap())
        .await
        .unwrap();
    t.commit().await.unwrap();
}

// ---------------------------------------------------------------------------------------------
// The paper desk on the Alpaca stub
// ---------------------------------------------------------------------------------------------

async fn call(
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

fn api_router(api: PgPool) -> axum::Router {
    desk_api::router(desk_api::AppState::new(
        api,
        desk_api::testkit::test_config(TOKEN_CONFIG),
    ))
}

/// Saves and activates the seeded Alpaca paper connection, as `auto_paper_record.rs` does.
async fn route_paper_to_alpaca(w: &World) {
    std::env::set_var("DESK_ALPACA_CHECK", "worker");
    let router = api_router(role_pool(&w.owner, "desk_api").await);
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
    let (status, body) = call(
        &router,
        "PUT",
        &token,
        &format!("/v1/connections/{alpaca}"),
        draft,
        "night-paper-setup-0001",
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
    let (status, body) = call(
        &router,
        "POST",
        &token,
        &format!("/v1/connections/{alpaca}/activate"),
        json!({"reason": "Trade the paper account at Alpaca."}),
        "night-paper-switch-0001",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["gateway"], "alpaca_paper", "{body}");
}

/// A paper desk on Alpaca paper whose mandate pins only daily-reversal@1 with
/// `overnight_exposure` on (pinning it is the consent, ON-5), under `authority`.
async fn overnight_desk(owner: PgPool, authority: &str) -> (World, ConnectionId, Times) {
    let w = world(owner).await;
    route_paper_to_alpaca(&w).await;
    sqlx::query("UPDATE desk.account SET created_at = '2026-11-01T00:00:00Z'")
        .execute(&w.owner)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE desk.mandate_version SET strategy_version_ids = ARRAY['daily-reversal@1'],
           authority = $1,
           policy = jsonb_set(jsonb_set(jsonb_set(policy, '{trading_window}',
             '{\"start_et\":\"00:00\",\"end_et\":\"23:59\"}'), '{allowed_symbols}', '[\"AAPL\"]'),
             '{overnight_exposure}', 'true')",
    )
    .bind(authority)
    .execute(&w.owner)
    .await
    .unwrap();
    let c = w.seed.ids.connections[1];
    let at = Times::now();
    market(&w, c, at).await;
    seed_calibration(&w, c, at).await;
    (w, c, at)
}

/// A direct (manual) Market run start with the production scoring source.
async fn start(w: &World, key: &str) -> MarketRunStart {
    let api = role_pool(&w.owner, "desk_api").await;
    start_market_run(
        &api,
        w.tenant(),
        StartMarketRunInput {
            mandate_id: w.seed.ids.mandate,
            symbol: "AAPL".into(),
            trigger: "manual".into(),
            idempotency_key: key.into(),
        },
        &repo("strategies"),
        Arc::new(StoredOrNone),
        Utc::now(),
        false,
    )
    .await
    .unwrap()
}

fn worker_config(w: &World, alpaca: brokers::alpaca::AlpacaConfig, state: &Path) -> WorkerConfig {
    let database = w.owner.connect_options();
    WorkerConfig {
        database_url: format!(
            "postgres://desk_worker:dev@localhost:5432/{}",
            database.get_database().unwrap()
        ),
        worker_id: "overnight-paper-worker".into(),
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

/// One venue stub that outlives the worker, so a restart finds the same orders and fills.
struct Venue {
    venue: MockAlpaca,
    state: tempfile::TempDir,
}

/// A running worker on the stub.
struct Worker {
    shutdown: CancellationToken,
    handle: tokio::task::JoinHandle<anyhow::Result<()>>,
}

impl Venue {
    async fn start() -> Venue {
        let venue = MockAlpaca::start().await;
        // The stub moves its cash with each fill and reports the held shares as AAPL (its
        // recorded position is another symbol), so the reconciler's cash and position checks hold.
        {
            let mut v = venue.venue.lock().unwrap();
            v.track_cash = true;
            v.held_symbols = Some(vec!["AAPL".to_string()]);
        }
        Venue {
            venue,
            state: tempfile::tempdir().unwrap(),
        }
    }

    async fn worker(&self, w: &World) -> Worker {
        let mut alpaca = self.venue.config();
        alpaca
            .symbol_map
            .insert("AAPL".to_string(), "AAPL".to_string());
        let shutdown = CancellationToken::new();
        let handle = tokio::spawn(account_worker::run(
            worker_config(w, alpaca, self.state.path()),
            shutdown.clone(),
        ));
        Worker { shutdown, handle }
    }

    fn posts(&self) -> Vec<Value> {
        self.venue.venue.lock().unwrap().posts.clone()
    }

    fn post_of(&self, client: &str) -> Value {
        self.posts()
            .into_iter()
            .find(|p| p["client_order_id"] == client)
            .unwrap_or_else(|| panic!("no venue post for {client}: {:?}", self.posts()))
    }
}

impl Worker {
    /// Stops the worker and lets its lease lapse, as a worker down overnight would.
    async fn stop(self, w: &World) {
        self.shutdown.cancel();
        self.handle.await.unwrap().unwrap();
        sqlx::query(
            "UPDATE desk.account_writer_lease SET lease_expires_at = now() - interval '1 second'",
        )
        .execute(&w.owner)
        .await
        .unwrap();
    }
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

/// A venue fill stamped with the real time; pushed on the stream only when `push` (a worker that
/// is down hears nothing and must find it on restart).
fn fill(venue: &MockAlpaca, client: &str, qty: i64, price: &str, push: bool) {
    let now = Utc::now().to_rfc3339();
    let mut message = venue.venue.lock().unwrap().fill(client, qty, price);
    message["data"]["timestamp"] = json!(now);
    if let Some(a) = venue.venue.lock().unwrap().activities.last_mut() {
        a["transaction_time"] = json!(now);
    }
    if push {
        assert!(
            venue.push.receiver_count() > 0,
            "stream subscribed before a pushed fill"
        );
        venue.send(&message);
    }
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

async fn sessions_recorded(w: &World, run: &str) -> i64 {
    w.count(&format!(
        "SELECT count(*) FROM desk.run_session WHERE run_id = '{run}'"
    ))
    .await
}

/// Starts the overnight run and takes it to a protected position: the entry (`day`) filled in
/// full at the ask, the stop resting at the venue as `stop` / `gtc`. Returns (run, quantity).
async fn open_overnight(w: &World, v: &Venue, key: &str) -> (String, i64) {
    let out = start(w, key).await;
    assert_eq!(out.status, "Accepted", "{out:?}");
    let run = out.run_id.to_string();
    assert_eq!(
        w.text(&format!(
            "SELECT hold_overnight::text FROM desk.workflow_run WHERE run_id = '{run}'"
        ))
        .await,
        "true"
    );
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
    let entry = client_of(w, "entry", &run).await;
    assert_eq!(
        v.post_of(&entry)["time_in_force"],
        "day",
        "the entry never rests overnight"
    );
    let qty = quantity_of(w, "entry", &run).await;
    assert!(qty >= 1);
    stream_ready(&v.venue).await;
    fill(&v.venue, &entry, qty, "128.00", true);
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
    let stop = v.post_of(&client_of(w, "protective", &run).await);
    assert_eq!(
        (stop["type"].as_str(), stop["time_in_force"].as_str()),
        (Some("stop"), Some("gtc")),
        "the stop rests at the venue across the gap: {stop}"
    );
    (run, qty)
}

/// The final receipt over HTTP, once the run is closed.
async fn final_receipt(w: &World, run: &str) -> Value {
    let router = api_router(role_pool(&w.owner, "desk_api").await);
    let mut receipt = Value::Null;
    for n in 0..100 {
        receipt = call(
            &router,
            "GET",
            &w.seed.token,
            &format!("/v1/runs/{run}/receipt"),
            Value::Null,
            &format!("night-receipt-{n:04}"),
        )
        .await
        .1;
        if receipt["status"] == "final" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(receipt["status"], "final", "{receipt}");
    receipt
}

fn dec_of(v: &Value) -> Option<Decimal> {
    v.as_str().and_then(|s| s.parse().ok())
}

/// The final receipt's net result, wherever the DTO keeps it (as `real_desk.rs` reads it).
fn receipt_net(body: &Value) -> Decimal {
    ["net_contribution", "net_pnl", "net_result"]
        .iter()
        .find_map(|k| {
            body.get(*k)
                .or_else(|| body["totals"].get(*k))
                .and_then(dec_of)
        })
        .unwrap_or_else(|| panic!("receipt net: {body}"))
}

/// The run's net from the ledger, over the accounts the receipt builder reads.
async fn ledger_net(w: &World, run: &str) -> Decimal {
    let sum: Decimal = sqlx::query_scalar(
        "SELECT COALESCE(SUM(p.amount), 0) FROM desk.posting p
           JOIN desk.journal_transaction j USING (tenant_id, journal_id)
          WHERE j.run_id = $1::uuid AND p.ledger_account = ANY($2)",
    )
    .bind(run)
    .bind(vec![
        ledger::REALIZED_PNL,
        ledger::BROKER_FEES,
        ledger::LLM_EXPENSE,
        ledger::OTHER_EXPENSE,
    ])
    .fetch_one(&w.owner)
    .await
    .unwrap();
    (-sum).round_dp_with_strategy(2, rust_decimal::RoundingStrategy::MidpointNearestEven)
}

/// Every fill booked exactly once; postings balance per journal and currency.
async fn assert_booked_once(w: &World, executions: i64) {
    assert_eq!(
        (
            w.count("SELECT count(*) FROM desk.execution").await,
            w.count("SELECT count(DISTINCT broker_execution_id) FROM desk.execution")
                .await
        ),
        (executions, executions)
    );
    assert_eq!(
        w.count(
            "SELECT count(*) FROM (SELECT journal_id FROM desk.posting
               GROUP BY journal_id, currency HAVING sum(amount) <> 0) x"
        )
        .await,
        0,
        "a journal does not balance per currency"
    );
    assert_eq!(
        w.count("SELECT count(*) FROM desk.journal_transaction")
            .await,
        w.count("SELECT count(DISTINCT source_key) FROM desk.journal_transaction")
            .await,
        "a source key is booked twice"
    );
}

async fn nothing_open(venue: &MockAlpaca, what: &str) {
    for _ in 0..400 {
        if venue.open_orders().is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!(
        "{what}: orders still open at the venue: {:?}",
        venue.open_orders()
    );
}

/// What the worker's Market step does at wall time `now` (`driver::market_step`: tick, roll,
/// tick, supervise), run while the worker is stopped, with `now` a later session's time. Takes
/// the lapsed writer lease (fencing nobody alive) and lets it lapse again. Returns (sessions
/// rolled, commands queued).
async fn step_at(w: &World, run: &str, now: DateTime<Utc>) -> (u32, usize) {
    let (tenant, account) = (w.tenant(), w.account());
    let run = domain::ids::RunId::from_uuid(run.parse().unwrap());
    let epoch = storage::lease::acquire(
        &w.pool,
        tenant,
        account,
        Environment::Paper,
        "overnight-clock",
    )
    .await
    .unwrap();
    storage::clock::market_tick_fenced(&w.pool, tenant, account, epoch, run, now)
        .await
        .unwrap();
    let rolled = storage::run_session::roll_due_fenced(&w.pool, tenant, account, epoch, run, now)
        .await
        .unwrap();
    let tick = storage::clock::market_tick_fenced(&w.pool, tenant, account, epoch, run, now)
        .await
        .unwrap();
    let commands = storage::positions::supervise_market_fenced(
        &w.pool,
        tenant,
        run,
        tick.closed_bar,
        epoch,
        now,
    )
    .await
    .unwrap();
    sqlx::query(
        "UPDATE desk.account_writer_lease SET lease_expires_at = now() - interval '1 second'",
    )
    .execute(&w.owner)
    .await
    .unwrap();
    (rolled, commands)
}

// ---------------------------------------------------------------------------------------------
// The flows
// ---------------------------------------------------------------------------------------------

/// Enters after the open, holds across nights with the worker stopped, exits on the pinned
/// session time stop at the open, and books one receipt that nets to the ledger.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_overnight_paper_position_exits_on_its_session_time_stop(owner: PgPool) {
    let (w, c, at) = overnight_desk(owner, "auto_paper").await;
    let (fresh, refresher) = keep_quote_fresh(&w, c);
    let v = Venue::start().await;
    let worker = v.worker(&w).await;
    let (run, qty) = open_overnight(&w, &v, "night-hold-0001").await;
    // The pinned hold, read from the decision (the manifest says 5; it is driven exactly).
    let hold = w
        .count(&format!(
            "SELECT (proposal->'exit_policy'->>'time_stop_session')::bigint FROM desk.decision
              WHERE run_id = '{run}'"
        ))
        .await;
    assert_eq!(hold, 5, "daily-reversal@1 holds five sessions");

    // Nights one and two: the worker is down; at each open its step runs on that open's time.
    worker.stop(&w).await;
    for n in 1..=2 {
        let (rolled, commands) = step_at(&w, &run, at.open_of(n) + Span::minutes(3)).await;
        assert_eq!(
            (rolled, commands),
            (1, 0),
            "session {n}: one roll, no order"
        );
    }
    assert_eq!(sessions_recorded(&w, &run).await, 3, "rows 0, 1 and 2");
    // The real worker comes back (still on the entry day's wall clock): it neither sells nor
    // rolls, and the position rests on one working gtc stop for the whole quantity, with no break
    // (an overnight position covered by its stop is expected).
    let worker = v.worker(&w).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(sessions_recorded(&w, &run).await, 3);
    assert_eq!(
        w.count(&format!(
            "SELECT held_qty::bigint FROM desk.position_episode WHERE run_id = '{run}'"
        ))
        .await,
        qty
    );
    let open = v.venue.open_orders();
    assert_eq!(open.len(), 1, "{open:?}");
    assert_eq!(
        (open[0]["type"].as_str(), open[0]["time_in_force"].as_str()),
        (Some("stop"), Some("gtc"))
    );
    assert_eq!(
        w.count(&format!(
            "SELECT count(*) FROM desk.order_intent
              WHERE run_id = '{run}' AND kind NOT IN ('entry', 'protective')"
        ))
        .await,
        0,
        "no exit before the time stop"
    );
    assert_eq!(
        w.count("SELECT count(*) FROM desk.reconciliation_break")
            .await,
        0
    );
    assert_eq!(
        w.count(&format!(
            "SELECT count(*) FROM desk.workflow_run WHERE run_id = '{run}' AND status = 'Closed'"
        ))
        .await,
        0
    );

    // Nights three to five, the worker down again: at the fifth session's open, after missing
    // the third and fourth, one step rolls all three and the overdue time stop is due at once.
    worker.stop(&w).await;
    let (rolled, commands) = step_at(&w, &run, at.open_of(hold) + Span::minutes(3)).await;
    assert_eq!(
        rolled,
        u32::try_from(hold - 2).unwrap(),
        "one row per missed session"
    );
    assert!(commands >= 1, "the time stop queues its sell");
    assert_eq!(sessions_recorded(&w, &run).await, hold + 1);
    let worker = v.worker(&w).await;
    // The time stop sells at the market inside the session.
    let mut sell = None;
    for _ in 0..600 {
        sell = v
            .posts()
            .into_iter()
            .find(|p| p["side"] == "sell" && p["type"] == "market");
        if sell.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let sell = sell.unwrap_or_else(|| panic!("no time-stop sell: {:?}", v.posts()));
    let client = sell["client_order_id"].as_str().unwrap().to_string();
    let sold: i64 = sell["qty"].as_str().and_then(|q| q.parse().ok()).unwrap();
    assert_eq!(sold, qty, "{sell}");
    stream_ready(&v.venue).await;
    fill(&v.venue, &client, qty, "129.00", true);
    eventually(
        &w,
        "run closed",
        &format!(
            "SELECT count(*) FROM desk.workflow_run WHERE run_id = '{run}' AND status = 'Closed'"
        ),
        1,
    )
    .await;
    nothing_open(&v.venue, "after the time stop").await;

    // One run, one trade, one receipt, netting to the ledger.
    let receipt = final_receipt(&w, &run).await;
    assert_eq!(
        receipt_net(&receipt),
        ledger_net(&w, &run).await,
        "{receipt}"
    );
    let o = &receipt["overnight"];
    assert_eq!(o["entry_date"], at.today.to_string(), "{receipt}");
    assert_eq!(o["sessions_held"], hold, "{receipt}");
    assert_eq!(o["exit_rule"], "time_stop", "{receipt}");
    // The exit date is the exit fill's New York date. The stub fills the sell on today's wall
    // clock (the worker cannot see a later session's clock), so here it is the entry date.
    assert_eq!(o["exit_date"], at.today.to_string(), "{receipt}");
    assert_booked_once(&w, 2).await;
    assert_eq!(
        w.count(
            "SELECT count(*) FROM desk.execution e
              JOIN desk.order_intent i ON i.intent_id = e.intent_id
             WHERE i.gateway <> 'alpaca_paper' OR e.environment <> 'paper'"
        )
        .await,
        0
    );

    worker.stop(&w).await;
    fresh.cancel();
    refresher.await.unwrap();
}

/// While the worker is down the market gaps through the resting stop; the venue fills it at the
/// gap price. The restart books that fill once, the run closes flat and never rolls.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_gap_through_the_resting_stop_books_the_gap_fill_once(owner: PgPool) {
    let (w, c, at) = overnight_desk(owner, "auto_paper").await;
    let (fresh, refresher) = keep_quote_fresh(&w, c);
    let v = Venue::start().await;
    let worker = v.worker(&w).await;
    let (run, qty) = open_overnight(&w, &v, "night-gap-0001").await;
    let protective = client_of(&w, "protective", &run).await;
    let trigger: Decimal = v.post_of(&protective)["stop_price"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .unwrap();

    worker.stop(&w).await;
    // The next open is well below the trigger: a plain stop fills at the market (design 6).
    let gap_price = (trigger - dec!(5.00)).round_dp(2);
    fill(&v.venue, &protective, qty, &gap_price.to_string(), false);
    let worker = v.worker(&w).await;
    eventually(
        &w,
        "run closed on the gap fill",
        &format!(
            "SELECT count(*) FROM desk.workflow_run WHERE run_id = '{run}' AND status = 'Closed'"
        ),
        1,
    )
    .await;
    assert_booked_once(&w, 2).await;
    let price: Decimal = sqlx::query_scalar(
        "SELECT e.price_usd FROM desk.execution e
           JOIN desk.order_intent i ON i.intent_id = e.intent_id
          WHERE i.run_id = $1::uuid AND i.kind = 'protective'",
    )
    .bind(&run)
    .fetch_one(&w.owner)
    .await
    .unwrap();
    assert_eq!(price, gap_price, "booked at the gap price, not the trigger");
    // A flat run never rolls, even once the next session has opened.
    worker.stop(&w).await;
    assert_eq!(
        step_at(&w, &run, at.open_of(1) + Span::minutes(3)).await.0,
        0
    );
    assert_eq!(
        sessions_recorded(&w, &run).await,
        0,
        "a flat run never rolls"
    );
    let worker = v.worker(&w).await;
    let receipt = final_receipt(&w, &run).await;
    let net = receipt_net(&receipt);
    assert_eq!(net, ledger_net(&w, &run).await, "{receipt}");
    assert!(net < Decimal::ZERO, "the gap is a loss: {receipt}");
    assert_eq!(receipt["overnight"]["exit_rule"], "stop", "{receipt}");
    nothing_open(&v.venue, "after the gap").await;

    worker.stop(&w).await;
    fresh.cancel();
    refresher.await.unwrap();
}

/// The same flow approved as live is refused at T1 with OVERNIGHT_NOT_PAPER, the operator flag on,
/// before any reservation or venue call.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_same_flow_on_live_is_refused_at_t1(owner: PgPool) {
    let (w, _c, _at) = overnight_desk(owner, "review").await;
    let out = start(&w, "night-live-0001").await;
    let decision = out.decision_id.unwrap_or_else(|| panic!("{out:?}"));
    let api = role_pool(&w.owner, "desk_api").await;
    let mut t = storage::tx::scoped_read(&api, w.tenant()).await.unwrap();
    let dto = storage::decisions::get_decision(&mut t, decision)
        .await
        .unwrap();
    drop(t);
    let refused = storage::admission::accept_gated(
        &api,
        &storage::decisions::PrincipalCtx {
            tenant: w.tenant(),
            user: Some(w.seed.ids.user),
        },
        storage::admission::ApproveInput {
            decision_id: dto.decision_id,
            proposal_digest: dto.proposal_digest.clone(),
            account_id: dto.proposal.account_id,
            environment: Environment::Live,
            expires_at: dto.expires_at,
            idem_key: "night-live-approve-0001".into(),
        },
        false,
        storage::admission::LiveGate {
            operator_enabled: true,
            now: Utc::now(),
        },
    )
    .await
    .unwrap_err();
    let e = ApiError::from(refused);
    assert_eq!(e.gate, Some(GateCode::OvernightNotPaper), "{e:?}");
    for table in ["order_intent", "risk_reservation", "execution"] {
        assert_eq!(
            w.count(&format!("SELECT count(*) FROM desk.{table}")).await,
            0,
            "{table}"
        );
    }
}
