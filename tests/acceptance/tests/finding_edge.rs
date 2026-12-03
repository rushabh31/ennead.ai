//! Finding edge, slice Z: end to end (docs/superpowers/specs/2026-12-03-finding-edge-design.md 9).
//!
//! 1. The discovery scan samples historical quote spreads from a fake data server (loopback
//!    wiremock); a symbol whose one snapshot quote is wild still passes on its samples, and the
//!    scan's own calibration job stores `calib@2` rows whose cost model is measured from the stored
//!    `desk.spread_sample` rows (3.1-3.3).
//! 2. A seeded, supported `news-reaction@1` pair: the real scan starts a Market run on a fresh,
//!    clustered story with a price and volume reaction, the real worker routes it to the offline
//!    Alpaca PAPER stub, the protective stop fills, every fill is booked once and the one final
//!    receipt nets to the ledger.
//! 3. The paper-only exploration lane (owner decision X-1): refused on a live mandate (HTTP 403 and
//!    the DB CHECK); on paper, with no calibration at all, the scan's run trades in the
//!    exploration lane, entry then stop, booked once, and is never evidence.
//!
//! Nothing here talks to a real host. Alpaca historical quotes, news history and the screener's
//! history paths were never exercised against the real service; nor were Alpaca paper or live by
//! these tests. Live Target 2 has never run against real Alpaca. No result here is a profit claim:
//! the calibration of case 2 is a constructed row, and one trade proves nothing about edge.
#[path = "../../../crates/storage/tests/b1/support.rs"]
mod support;

use account_worker::calibrate::us_eastern_offset;
use account_worker::discovery::run_scan;
use account_worker::ingest::IngestConfig;
use account_worker::market_scan::{self, ScanMode, StoragePort};
use account_worker::WorkerConfig;
use async_trait::async_trait;
use brokers::alpaca_data::{AlpacaDataClient, AlpacaDataConfig, AlpacaDataVenue};
use brokers::alpaca_screener::{AssetRow, CandidateSource, ScreenerRow, SnapshotRow};
use brokers::testkit::alpaca::MockAlpaca;
use brokers::BrokerError;
use chrono::{DateTime, Duration as Span, DurationRound, NaiveDate, TimeZone, Utc};
use domain::enums::GatewayKind;
use domain::ids::ConnectionId;
use domain::time::SystemClock;
use market::news::{NewsItem, Verification};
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
use storage::admission::exploration;
use storage::market_data as md;
use storage::testkit::{role_pool, seeded};
use support::*;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const NEWS: &str = "news-reaction@1";

fn repo(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(name)
}

fn dec_of(v: &Value) -> Option<Decimal> {
    match v {
        Value::String(s) => s.parse().ok(),
        Value::Number(n) => n.to_string().parse().ok(),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// 1. Scan -> sampled spreads -> calib@2 with a measured cost model
// ---------------------------------------------------------------------------------------------

/// Symbols the fake screener and data server know. AAPL and MSFT are on the base list.
const SYMBOLS: [&str; 5] = ["AAAA", "BBBB", "CCCC", "AAPL", "MSFT"];

/// Screener, assets and snapshots. AAPL's snapshot quote is one bad IEX print (about 116 bp
/// wide); every other snapshot is 2 bp wide.
struct Fake;

#[async_trait]
impl CandidateSource for Fake {
    async fn most_actives(&self, _top: u32) -> Result<Vec<ScreenerRow>, BrokerError> {
        Ok(SYMBOLS[..3]
            .iter()
            .map(|s| ScreenerRow {
                symbol: (*s).into(),
                volume: dec!(1000000),
                trade_count: 1000,
            })
            .collect())
    }

    async fn assets(&self) -> Result<Vec<AssetRow>, BrokerError> {
        Ok(SYMBOLS
            .iter()
            .map(|s| AssetRow {
                symbol: (*s).into(),
                name: format!("{s} Inc"),
                tradable: true,
                active: true,
                exchange: "NASDAQ".into(),
            })
            .collect())
    }

    async fn snapshots(&self, symbols: &[String]) -> Result<Vec<SnapshotRow>, BrokerError> {
        Ok(symbols
            .iter()
            .filter(|s| SYMBOLS.contains(&s.as_str()))
            .enumerate()
            .map(|(i, s)| SnapshotRow {
                symbol: s.clone(),
                last_price: Some(dec!(100)),
                prev_close: Some(dec!(100)),
                prev_volume: Some(dec!(10000000) - Decimal::from(i)),
                bid: Some(dec!(99.99)),
                ask: Some(if s == "AAPL" {
                    dec!(101.16)
                } else {
                    dec!(100.01)
                }),
            })
            .collect())
    }
}

/// Historical quotes: one valid 99.99 x 100.01 quote (a 1 bp half spread) at the window start.
struct Quotes;

impl Respond for Quotes {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let symbol = req
            .url
            .path()
            .split('/')
            .nth(3)
            .unwrap_or_default()
            .to_owned();
        let start = req
            .url
            .query_pairs()
            .find(|(k, _)| k == "start")
            .map(|(_, v)| v.into_owned())
            .unwrap_or_default();
        ResponseTemplate::new(200).set_body_json(json!({
            "quotes": [{"t": start, "bp": 99.99, "bs": 1, "ap": 100.01, "as": 1, "c": ["R"]}],
            "symbol": symbol, "next_page_token": null
        }))
    }
}

fn d(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

fn eastern(day: NaiveDate, h: u32, m: u32) -> DateTime<Utc> {
    us_eastern_offset(day)
        .from_local_datetime(&day.and_hms_opt(h, m, 0).unwrap())
        .unwrap()
        .with_timezone(&Utc)
}

/// The fake data server: every weekday from 2026-02-02 to 2026-11-24 is a 09:30-16:00 session
/// (more than the 180 sessions of calib@2) with two flat bars per symbol, and historical quotes.
async fn data_server() -> MockServer {
    use chrono::{Datelike, Weekday};
    let server = MockServer::start().await;
    let (mut day, last) = (d("2026-02-02"), d("2026-11-24"));
    let (mut days, mut bars) = (Vec::new(), Vec::new());
    let bar = |t: DateTime<Utc>| json!({"t": t.to_rfc3339(), "o": 100.0, "h": 100.0, "l": 100.0, "c": 100.0, "v": 1000, "n": 10, "vw": 100.0});
    while day <= last {
        if !matches!(day.weekday(), Weekday::Sat | Weekday::Sun) {
            days.push(json!({"date": day.to_string(), "open": "09:30", "close": "16:00"}));
            bars.push(bar(eastern(day, 9, 30)));
            bars.push(bar(eastern(day, 15, 59)));
        }
        day = day.succ_opt().unwrap();
    }
    let by_symbol: serde_json::Map<String, Value> = SYMBOLS
        .iter()
        .map(|s| ((*s).to_owned(), json!(bars)))
        .collect();
    Mock::given(method("GET"))
        .and(path("/v2/calendar"))
        .respond_with(ResponseTemplate::new(200).set_body_json(days))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/stocks/bars"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "bars": by_symbol, "next_page_token": null
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path_regex(r"^/v2/stocks/[A-Z.]+/quotes$"))
        .respond_with(Quotes)
        .mount(&server)
        .await;
    server
}

fn data_client(server: &MockServer) -> Arc<AlpacaDataClient> {
    let cfg = AlpacaDataConfig {
        data_url: server.uri(),
        trading_url: server.uri(),
        allow_loopback_for_tests: true,
        ..AlpacaDataConfig::new(AlpacaDataVenue::Paper, "k".into(), "s".into())
    };
    Arc::new(AlpacaDataClient::new(cfg, Arc::new(SystemClock)).unwrap())
}

async fn count(owner: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(owner).await.unwrap()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_scan_samples_spreads_and_calibrates_calib2_from_the_stored_samples(owner: PgPool) {
    if std::env::var_os("DESK_STRATEGIES_DIR").is_none() {
        std::env::set_var("DESK_STRATEGIES_DIR", repo("strategies"));
    }
    let seed = seeded(&owner).await;
    let connection: ConnectionId = seed.ids.connections[1];
    // The seed mandate follows discovery, so the scan calibrates the versions it may trade.
    sqlx::query(
        "INSERT INTO desk.mandate_discovery (tenant_id, mandate_id, follow_discovery)
         VALUES ($1,$2,true)",
    )
    .bind(seed.ids.tenant.as_uuid())
    .bind(seed.ids.mandate.as_uuid())
    .execute(&owner)
    .await
    .unwrap();
    // No session of the scan day is stored: the calibration job keeps sessions closed by the
    // real clock, so a stored 2026-11-25 would join its window here (it never would at 09:00).
    let worker = role_pool(&owner, "desk_worker").await;
    let server = data_server().await;
    let cfg = IngestConfig::new(seed.ids.tenant, connection);
    let report = run_scan(
        &worker,
        &cfg,
        Arc::new(Fake),
        Some(data_client(&server)),
        eastern(d("2026-11-25"), 9, 0),
        false,
    )
    .await
    .unwrap();

    // The spread fact came from samples, and AAPL's wild snapshot no longer rejects it.
    let status: Value = sqlx::query_scalar("SELECT source_status FROM desk.discovery_scan")
        .fetch_one(&owner)
        .await
        .unwrap();
    assert_eq!(status["spread"], "samples", "{status}");
    let aapl = report
        .candidates
        .iter()
        .find(|c| c.symbol == "AAPL")
        .expect("AAPL considered");
    assert_ne!(aapl.reason_code.as_deref(), Some("SPREAD_WIDE"), "{aapl:?}");
    let universe: Vec<String> = sqlx::query_scalar(
        "SELECT symbol FROM desk.market_universe WHERE connection_id = $1 ORDER BY symbol",
    )
    .bind(connection.as_uuid())
    .fetch_all(&owner)
    .await
    .unwrap();
    assert!(universe.contains(&"AAPL".to_string()), "{universe:?}");

    // #2 freeze: the scan no longer calibrates 1-minute families, so the manual job (what
    // `deskctl calibrate` runs) calibrates the scan's universe with the scan's day and inputs.
    let date = d("2026-11-25");
    let versions: Vec<String> = strategy::manifest::load_manifests_for(
        &repo("strategies"),
        domain::live::RunSource::Market,
    )
    .unwrap()
    .into_iter()
    .filter(account_worker::discovery::research_frozen)
    .map(|m| m.strategy_version_id)
    .collect();
    account_worker::calibrate::run(
        &worker,
        Some(data_client(&server)),
        &repo("strategies"),
        account_worker::calibrate::CalibrateArgs {
            tenant: seed.ids.tenant,
            connection,
            symbols: universe.clone(),
            versions,
            from: date - chrono::Days::new(270),
            to: date,
            seed: 42,
            valid_days: 7,
            backfill: true,
            dry_run: false,
        },
    )
    .await
    .unwrap();

    // One sample per (symbol, session, instant): the calibration job reused the scan's samples
    // (10:30, 12:00 and 15:00 are instants of both) instead of asking again.
    assert_eq!(
        count(
            &owner,
            "SELECT count(*) FROM (SELECT symbol, session_date, instant_min, source
               FROM desk.spread_sample GROUP BY 1, 2, 3, 4 HAVING count(*) > 1) x"
        )
        .await,
        0
    );

    // Every calibration the job stored is calib@2 with a cost model measured from the
    // stored history samples of its own window: the sample count is the stored rows', the
    // half spread is the measured 1 bp (above the 0.5 bp half tick at 100.00), not the 3 bp
    // default.
    let rows: Vec<(String, String, String, Value, NaiveDate, NaiveDate)> = sqlx::query_as(
        "SELECT symbol, strategy_version_id, method_version, cost_model, data_from, data_to
           FROM desk.calibration ORDER BY symbol, strategy_version_id",
    )
    .fetch_all(&owner)
    .await
    .unwrap();
    assert!(
        rows.iter().any(|r| r.0 == "AAPL"),
        "AAPL calibrated: {:?}",
        rows.iter().map(|r| (&r.0, &r.1)).collect::<Vec<_>>()
    );
    for (symbol, version, method_version, cost, from, to) in &rows {
        let at = format!("{symbol} {version}: {cost}");
        assert_eq!(method_version, "calib@2", "{at}");
        assert_eq!(cost["half_spread_source"], "history_iex", "{at}");
        assert_eq!(dec_of(&cost["half_spread_bp"]), Some(dec!(1)), "{at}");
        let stored: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM desk.spread_sample
              WHERE connection_id = $1 AND symbol = $2 AND source = 'history'
                AND session_date BETWEEN $3 AND $4",
        )
        .bind(connection.as_uuid())
        .bind(symbol)
        .bind(from)
        .bind(to)
        .fetch_one(&owner)
        .await
        .unwrap();
        assert!(stored >= 60, "{at}: {stored} stored samples");
        assert_eq!(cost["half_spread_samples"].as_i64(), Some(stored), "{at}");
        assert!(cost["half_spread_sessions"].as_i64().unwrap() >= 12, "{at}");
    }
}

// ---------------------------------------------------------------------------------------------
// The live-shaped desk around the real time (the worker runs on the system clock)
// ---------------------------------------------------------------------------------------------

/// A news reaction: flat at `before` for ten minutes, then a story, then `after` on three times
/// the volume. `ask` is the live quote's ask (bid 2 cents below).
#[derive(Clone, Copy)]
struct Prices {
    before: Decimal,
    after: Decimal,
    ask: Decimal,
}

/// Prices near 189 (a supported pair) and near 39 (an exploration entry of at most 200.00).
const HIGH: Prices = Prices {
    before: dec!(189.00),
    after: dec!(190.00),
    ask: dec!(190.02),
};
const LOW: Prices = Prices {
    before: dec!(39.00),
    after: dec!(39.25),
    ask: dec!(39.27),
};

fn live_bar(open: DateTime<Utc>, minute: i64, close: Decimal, volume: Decimal) -> MarketBar {
    let start = open + Span::minutes(minute);
    MarketBar {
        symbol: "AAPL".into(),
        start,
        open: close,
        high: close + dec!(0.05),
        low: close - dec!(0.05),
        close,
        volume,
        trade_count: Some(10),
        vwap: Some(close),
        received_at: start + Span::minutes(1),
        feed: "iex".into(),
    }
}

/// The paper desk on Alpaca paper, automatic execution, AAPL only, a session opened 20 minutes
/// ago with 19 closed bars and a story published at minute 8 (usable at minute 10: published +
/// 120 s, a bar close). At the scan its age is about 10 minutes, its reaction about +53 bp and
/// its relative volume 3, so news-reaction@1 asks to enter (limits 15 min, 30 bp, 2).
async fn desk(owner: PgPool, p: Prices) -> (World, ConnectionId) {
    let w = world(owner).await;
    route_paper_to_alpaca(&w).await;
    for sql in [
        "UPDATE desk.account SET created_at = '2026-11-01T00:00:00Z'",
        "UPDATE desk.mandate_version SET strategy_version_ids =
           ARRAY['event-continuation@4','range-breakout@3','trend-following@5','news-reaction@1'],
           authority = 'auto_paper',
           policy = jsonb_set(jsonb_set(policy, '{trading_window}',
             '{\"start_et\":\"00:00\",\"end_et\":\"23:59\"}'), '{allowed_symbols}', '[\"AAPL\"]')",
    ] {
        sqlx::query(sql).execute(&w.owner).await.unwrap();
    }
    let c = w.seed.ids.connections[1];
    let api = role_pool(&w.owner, "desk_api").await;
    let open = Utc::now().duration_trunc(Span::minutes(1)).unwrap() - Span::minutes(20);
    let mut t = storage::tx::scoped(&api, w.tenant()).await.unwrap();
    md::set_universe(&mut t, c, &Universe::new(["AAPL"]).unwrap(), None)
        .await
        .unwrap();
    t.commit().await.unwrap();
    let mut t = storage::tx::scoped(&w.pool, w.tenant()).await.unwrap();
    md::record_sessions(
        &mut t,
        c,
        &[TradingSession {
            date: open.date_naive(),
            open_at: open,
            close_at: open + Span::minutes(390),
        }],
        Utc::now(),
    )
    .await
    .unwrap();
    let bars: Vec<MarketBar> = (0..=18)
        .map(|i| {
            if i < 10 {
                live_bar(open, i, p.before, dec!(1000))
            } else {
                live_bar(open, i, p.after, dec!(3000))
            }
        })
        .collect();
    md::record_bars(&mut t, c, &bars, Utc::now()).await.unwrap();
    let published = open + Span::minutes(8);
    md::record_news(
        &mut t,
        c,
        &[NewsItem {
            venue_id: "fe-1".into(),
            published_at: published,
            updated_at: published,
            received_at: published + Span::minutes(1),
            headline: "Apple beats estimates".into(),
            source: "benzinga".into(),
            url: None,
            symbols: vec!["AAPL".into()],
            verification: Verification::VendorReported,
        }],
    )
    .await
    .unwrap();
    t.commit().await.unwrap();
    quote(&w, c, p).await;
    (w, c)
}

async fn quote(w: &World, connection: ConnectionId, p: Prices) {
    let now = Utc::now();
    let mut t = storage::tx::scoped(&w.pool, w.tenant()).await.unwrap();
    md::record_quotes(
        &mut t,
        connection,
        &[MarketQuote {
            symbol: "AAPL".into(),
            bid: p.ask - dec!(0.02),
            ask: p.ask,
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
    p: Prices,
) -> (CancellationToken, tokio::task::JoinHandle<()>) {
    let stop = CancellationToken::new();
    let (pool, owner, seed, s) = (
        w.pool.clone(),
        w.owner.clone(),
        w.seed.clone(),
        stop.clone(),
    );
    let handle = tokio::spawn(async move {
        let w = World { owner, pool, seed };
        while !s.is_cancelled() {
            quote(&w, connection, p).await;
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    });
    (stop, handle)
}

async fn route_paper_to_alpaca(w: &World) {
    std::env::set_var("DESK_ALPACA_CHECK", "worker");
    let router = api_router(&w.owner).await;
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
        "fe-paper-setup-0001",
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
        "fe-paper-switch-0001",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["gateway"], "alpaca_paper", "{body}");
}

/// The in-process API as `desk_api`, operator flag off.
async fn api_router(owner: &PgPool) -> axum::Router {
    desk_api::router(desk_api::AppState::new(
        role_pool(owner, "desk_api").await,
        desk_api::testkit::test_config("proof-service-token"),
    ))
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

fn worker_config(w: &World, id: &str, venue: &MockAlpaca, state: &Path) -> WorkerConfig {
    let database = w.owner.connect_options();
    let mut alpaca = venue.config();
    alpaca
        .symbol_map
        .insert("AAPL".to_string(), "AAPL".to_string());
    WorkerConfig {
        database_url: format!(
            "postgres://desk_worker:dev@localhost:5432/{}",
            database.get_database().unwrap()
        ),
        worker_id: id.into(),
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

async fn nothing_open(venue: &MockAlpaca, what: &str) {
    for _ in 0..400 {
        if venue.open_orders().is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let open = venue.open_orders();
    assert!(open.is_empty(), "{what}: orders still open: {open:?}");
}

/// The scan (real `would_qualify`, real stored loader) on the paper connection; one run started.
async fn scan_one(w: &World, c: ConnectionId) -> String {
    let port = StoragePort::new(w.pool.clone(), repo("strategies"), false);
    let scanned = market_scan::scan(
        &w.pool,
        w.tenant(),
        c,
        ScanMode::Paper,
        false,
        &port,
        Utc::now(),
    )
    .await
    .unwrap();
    assert_eq!(
        (scanned.started.len(), scanned.errors.len()),
        (1, 0),
        "{scanned:?}"
    );
    assert_eq!(w.count("SELECT count(*) FROM desk.workflow_run").await, 1);
    w.text(&format!(
        "SELECT run_id::text FROM desk.workflow_run WHERE idempotency_key = '{}'",
        scanned.started[0]
    ))
    .await
}

/// The real worker on the Alpaca paper stub: the entry fills at the ask, then the resting
/// protective stop fills at its own stop price. Returns (entry qty, stop price).
async fn entry_then_stop(w: &World, run: &str, venue: &MockAlpaca, ask: Decimal) -> (i64, String) {
    eventually(
        w,
        "entry acknowledged",
        "SELECT count(*) FROM desk.order_intent WHERE kind = 'entry' AND state = 'acknowledged'",
        1,
    )
    .await;
    let qty = w
        .count(&format!(
            "SELECT quantity::bigint FROM desk.order_intent
              WHERE kind = 'entry' AND run_id = '{run}'"
        ))
        .await;
    assert!(qty > 0);
    stream_ready(venue).await;
    fill(
        venue,
        &client_of(w, "entry", run).await,
        qty,
        &ask.to_string(),
    );
    eventually(w, "entry fill", "SELECT count(*) FROM desk.execution", 1).await;
    eventually(
        w,
        "the whole position protected",
        &format!(
            "SELECT count(*) FROM desk.order_intent
              WHERE kind = 'protective' AND quantity = {qty} AND state = 'acknowledged'"
        ),
        1,
    )
    .await;
    let stop_client = client_of(w, "protective", run).await;
    let stop = venue
        .open_orders()
        .into_iter()
        .find(|o| o["client_order_id"] == json!(stop_client))
        .and_then(|o| o["stop_price"].as_str().map(str::to_owned))
        .expect("the stop rests at the venue");
    assert!(
        stop.parse::<Decimal>().unwrap() < ask,
        "a long stop below the entry: {stop}"
    );
    fill(venue, &stop_client, qty, &stop);
    eventually(w, "stop fill", "SELECT count(*) FROM desk.execution", 2).await;
    eventually(
        w,
        "run closed",
        &format!(
            "SELECT count(*) FROM desk.workflow_run WHERE run_id = '{run}' AND status = 'Closed'"
        ),
        1,
    )
    .await;
    (qty, stop)
}

/// Every fill booked once; postings balance per journal and currency; one source key per
/// journal; one final receipt for the run; its net is the ledger's. Returns the served receipt.
async fn booked_once(w: &World, run: &str, executions: i64) -> Value {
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
        0
    );
    assert_eq!(
        w.count("SELECT count(*) FROM desk.journal_transaction")
            .await,
        w.count("SELECT count(DISTINCT source_key) FROM desk.journal_transaction")
            .await
    );
    eventually(
        w,
        "one final receipt",
        &format!(
            "SELECT count(*) FROM desk.receipt_revision WHERE run_id = '{run}' AND status = 'final'"
        ),
        1,
    )
    .await;
    let router = api_router(&w.owner).await;
    let (status, receipt) = http(
        &router,
        "GET",
        &w.seed.token,
        &format!("/v1/runs/{run}/receipt"),
        Value::Null,
        "fe-receipt-0001",
    )
    .await;
    assert_eq!(status, 200, "{receipt}");
    assert_eq!(receipt["status"], "final", "{receipt}");
    assert_eq!(receipt["run_id"], json!(run), "{receipt}");
    let ledger: Decimal = sqlx::query_scalar(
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
    let ledger =
        (-ledger).round_dp_with_strategy(2, rust_decimal::RoundingStrategy::MidpointNearestEven);
    assert_eq!(
        dec_of(&receipt["net_contribution"]),
        Some(ledger),
        "{receipt}"
    );
    receipt
}

// ---------------------------------------------------------------------------------------------
// 2. A seeded supported news-reaction@1 pair enters and exits on paper
// ---------------------------------------------------------------------------------------------

/// A constructed calib@2 row with model support for (AAPL, news-reaction@1), written as the
/// worker writes calibrations. Its cost model has the shape the job stores (case 1). Not output
/// of the job, and not evidence of an edge.
async fn seed_supported_calibration(w: &World, c: ConnectionId) -> uuid::Uuid {
    let to = Utc::now().date_naive() - Span::days(3);
    let params = json!({
        "reserved_capital": "2000.00", "lambda": "0.10", "alpha": "0.10",
        "selection_sessions": 60, "evaluation_sessions": 120, "min_selection_trades": 10,
        "min_trades": 40, "min_trade_sessions": 20, "min_span_sessions": 40,
        "recent_sessions": 20, "min_recent_trades": 5, "max_gap_to_end_sessions": 3,
        "min_coverage_pct": "80", "bootstrap_resamples": 4000, "stress_floor": "2",
        "valid_days": 7, "news_usable_delay_secs": 120
    });
    let cost = json!({
        "half_spread_bp": "1.00", "slippage_bp": "2", "stop_slippage_bp": "5",
        "fee_per_execution": "0.10", "half_spread_source": "history_iex",
        "half_spread_samples": 240, "half_spread_sessions": 40, "half_spread_percentile": "75"
    });
    let mut t = storage::tx::scoped(&w.pool, w.tenant()).await.unwrap();
    let id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO desk.calibration (tenant_id, digest, label, connection_id, symbol,
           strategy_version_id, manifest_digest, method_version, params, cost_model, seed, feed,
           universe_size, data_from, data_to, selection_from, selection_to, evaluation_from,
           evaluation_to, data_digest, family_size, signals, unfilled, selection_trades,
           sample_size, trade_sessions, ev_net, lower_bound, es95, stdev, stress_ratio,
           model_support, support_reasons, capacity_ok, lambda, reserved_capital, valid_until)
         SELECT desk.current_tenant(), 'sha256:fe0000000000000000000000000000000000000000000000000000000000z1',
                'cal-fe000000', $1, 'AAPL', s.strategy_version_id, s.content_digest, 'calib@2',
                $2, $3, 42, 'iex', 1, $4::date - 260, $4, $4::date - 260, $4::date - 175,
                $4::date - 174, $4, 'sha256:fe-data', 13, 120, 0, 20, 84, 40,
                8.00, 5.00, 18.00, 9.00, 2, true, '{}', true, 0.10, 2000.00,
                now() + interval '7 days'
           FROM desk.strategy_version s WHERE s.strategy_version_id = $5
         RETURNING calibration_id",
    )
    .bind(c.as_uuid())
    .bind(params)
    .bind(cost)
    .bind(to)
    .bind(NEWS)
    .fetch_one(&mut *t)
    .await
    .unwrap();
    t.commit().await.unwrap();
    id
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_supported_news_reaction_pair_enters_and_stops_out_on_paper(owner: PgPool) {
    let (w, c) = desk(owner, HIGH).await;
    let (fresh, refresher) = keep_quote_fresh(&w, c, HIGH);
    let calibration = seed_supported_calibration(&w, c).await;

    let run = scan_one(&w, c).await;
    assert_eq!(
        w.text("SELECT trigger || ' ' || status || ' ' || lane FROM desk.workflow_run")
            .await,
        "scan Accepted standard"
    );
    let pinned: Value = sqlx::query_scalar(
        "SELECT payload->'snapshot' FROM desk.trace_event
          WHERE run_id = $1::uuid AND event_type = 'run.created' ORDER BY seq LIMIT 1",
    )
    .bind(&run)
    .fetch_one(&w.owner)
    .await
    .unwrap();
    let entry = pinned["calibrations"]
        .as_array()
        .and_then(|a| a.iter().find(|e| e["strategy_version"] == NEWS))
        .unwrap_or_else(|| panic!("news-reaction@1 pinned: {pinned}"));
    assert_eq!(entry["calibration_id"], json!(calibration), "{pinned}");
    assert_eq!(
        w.text(&format!(
            "SELECT calibration_id::text || ' ' || environment::text FROM desk.calibration_use
              WHERE run_id = '{run}'"
        ))
        .await,
        format!("{calibration} paper")
    );
    // The entry came from the signal on the story; the limit is the live ask.
    let limit: Decimal = sqlx::query_scalar(
        "SELECT (proposal->>'limit_price')::numeric FROM desk.decision WHERE run_id = $1::uuid",
    )
    .bind(&run)
    .fetch_one(&w.owner)
    .await
    .unwrap();
    assert_eq!(limit, HIGH.ask);

    let venue = MockAlpaca::start().await;
    let state = tempfile::tempdir().unwrap();
    let shutdown = CancellationToken::new();
    let worker = tokio::spawn(account_worker::run(
        worker_config(&w, "fe-news-worker", &venue, state.path()),
        shutdown.clone(),
    ));
    entry_then_stop(&w, &run, &venue, HIGH.ask).await;
    let receipt = booked_once(&w, &run, 2).await;
    assert_eq!(
        receipt["selected_strategy"]["strategy_version"], NEWS,
        "{receipt}"
    );
    assert!(receipt.get("lane").is_none(), "a standard run: {receipt}");
    nothing_open(&venue, "news-reaction paper trade").await;
    let posts: Vec<Value> = venue.venue.lock().unwrap().posts.clone();
    assert!(posts.iter().all(|p| p["symbol"] == "AAPL"), "{posts:?}");

    fresh.cancel();
    refresher.await.unwrap();
    shutdown.cancel();
    worker.await.unwrap().unwrap();
}

// ---------------------------------------------------------------------------------------------
// 3. The exploration lane: refused on live; on paper entry -> stop -> booked once, never evidence
// ---------------------------------------------------------------------------------------------

/// A live copy of the seeded mandate, on the seeded live account (as the storage tests make it).
async fn live_mandate(w: &World) -> uuid::Uuid {
    let id = uuid::Uuid::new_v4();
    sqlx::query(
        "INSERT INTO desk.mandate (tenant_id, mandate_id, account_id, environment,
           current_revision, active_revision, paused)
         SELECT tenant_id, $2, $3, 'live', current_revision, active_revision, paused
           FROM desk.mandate WHERE mandate_id = $1",
    )
    .bind(w.seed.ids.mandate.as_uuid())
    .bind(id)
    .bind(w.seed.ids.live_account.as_uuid())
    .execute(&w.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO desk.mandate_version
         SELECT (jsonb_populate_record(NULL::desk.mandate_version,
                   to_jsonb(v) || jsonb_build_object('mandate_id', $2::uuid))).*
           FROM desk.mandate_version v WHERE v.mandate_id = $1",
    )
    .bind(w.seed.ids.mandate.as_uuid())
    .bind(id)
    .execute(&w.owner)
    .await
    .unwrap();
    id
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn exploration_trades_on_paper_only_and_is_never_evidence(owner: PgPool) {
    let (w, c) = desk(owner, LOW).await;
    let router = api_router(&w.owner).await;
    let on = json!({"enabled": true, "confirmation": exploration::CONFIRMATION});

    // Refused on live: the API's 403 (whatever the confirmation) and the database CHECK.
    let live = live_mandate(&w).await;
    let (status, body) = http(
        &router,
        "POST",
        &w.seed.token,
        &format!("/v1/mandates/{live}/exploration"),
        on.clone(),
        "fe-explore-live-01",
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert!(body.to_string().contains("EXPLORATION_NOT_PAPER"), "{body}");
    let api = role_pool(&w.owner, "desk_api").await;
    let mut t = storage::tx::scoped(&api, w.tenant()).await.unwrap();
    let err = sqlx::query(
        "UPDATE desk.mandate SET exploration = true
          WHERE tenant_id = desk.current_tenant() AND mandate_id = $1",
    )
    .bind(live)
    .execute(&mut *t)
    .await
    .unwrap_err();
    assert!(
        err.to_string().contains("mandate_exploration_paper"),
        "{err}"
    );
    drop(t);

    // No calibration exists: off, the scan starts nothing that trades.
    let port = StoragePort::new(w.pool.clone(), repo("strategies"), false);
    let off = market_scan::scan(
        &w.pool,
        w.tenant(),
        c,
        ScanMode::Paper,
        false,
        &port,
        Utc::now(),
    )
    .await
    .unwrap();
    assert!(off.started.is_empty(), "{off:?}");
    assert_eq!(w.count("SELECT count(*) FROM desk.decision").await, 0);

    // On (paper, typed confirmation): the scan's run is in the exploration lane.
    let (status, body) = http(
        &router,
        "POST",
        &w.seed.token,
        &format!("/v1/mandates/{}/exploration", w.seed.ids.mandate),
        on,
        "fe-explore-paper-01",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let (fresh, refresher) = keep_quote_fresh(&w, c, LOW);
    let run = scan_one(&w, c).await;
    assert_eq!(
        w.text(&format!(
            "SELECT lane FROM desk.workflow_run WHERE run_id = '{run}'"
        ))
        .await,
        "exploration"
    );
    let notional: Decimal = sqlx::query_scalar(
        "SELECT (proposal->>'quantity')::numeric * (proposal->>'limit_price')::numeric
           FROM desk.decision WHERE run_id = $1::uuid",
    )
    .bind(&run)
    .fetch_one(&w.owner)
    .await
    .unwrap();
    assert!(notional <= dec!(200.00), "{notional}");

    let venue = MockAlpaca::start().await;
    let state = tempfile::tempdir().unwrap();
    let shutdown = CancellationToken::new();
    let worker = tokio::spawn(account_worker::run(
        worker_config(&w, "fe-explore-worker", &venue, state.path()),
        shutdown.clone(),
    ));
    entry_then_stop(&w, &run, &venue, LOW.ask).await;
    let receipt = booked_once(&w, &run, 2).await;
    assert_eq!(receipt["lane"], "exploration", "{receipt}");
    nothing_open(&venue, "exploration paper trade").await;

    // Every row of the trade carries the lane.
    assert_eq!(
        w.text("SELECT string_agg(DISTINCT lane, ',') FROM desk.order_intent")
            .await,
        "exploration"
    );
    assert_eq!(
        w.text(&format!(
            "SELECT string_agg(DISTINCT lane, ',') FROM desk.receipt_revision WHERE run_id = '{run}'"
        ))
        .await,
        "exploration"
    );

    // Never evidence. The run meets every other condition live-access step 2 counts (closed,
    // final trade receipt on Alpaca paper, reconciled, flat), so a zero below is the lane's doing.
    let body: Value = sqlx::query_scalar(
        "SELECT body FROM desk.receipt_revision WHERE run_id = $1::uuid
          ORDER BY revision DESC LIMIT 1",
    )
    .bind(&run)
    .fetch_one(&w.owner)
    .await
    .unwrap();
    assert_eq!(body["receipt_kind"], "trade", "{body}");
    assert_eq!(body["execution_source"], "alpaca_paper", "{body}");
    assert!(body["reconciled_at"].is_string(), "{body}");
    assert_eq!(
        dec_of(&body["open_quantity"]),
        Some(Decimal::ZERO),
        "{body}"
    );
    let mut t = storage::tx::scoped_read(&w.pool, w.tenant()).await.unwrap();
    let proof = storage::live_access::paper_proof(&mut t).await.unwrap();
    drop(t);
    assert_eq!(proof.closed_trades, 0, "{proof:?}");
    assert_eq!(
        w.count("SELECT count(*) FROM desk.calibration_use").await,
        0
    );

    fresh.cancel();
    refresher.await.unwrap();
    shutdown.cancel();
    worker.await.unwrap().unwrap();
}
