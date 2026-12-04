//! Real desk, end to end (design `2026-12-02-real-desk-design.md` section 10, acceptance 1-7).
//!
//! Everything runs in this process on `127.0.0.1:0`: the API as `desk_api`, the worker paths as
//! `desk_worker`, the Alpaca data venue (screener, assets, snapshots, calendar, bars) as a wiremock
//! server or an in-process `CandidateSource`, and the Alpaca trading venues as `MockAlpaca` stubs.
//! Item 1 also runs the real `deskctl migrate` binary against the test database.
//!
//! The Alpaca screener, snapshot and asset endpoints, Alpaca live and live Target 2 have never been
//! exercised against the real service; nothing here contacts it.
//!
//! `DESK_DISCOVERY`, `DESK_MARKET_SCAN` and `DESK_LIVE_TRADING` are process-global: every test
//! holds [`Env`] for its whole length, and the variables are removed on drop.
#[path = "../src/live_harness.rs"]
mod harness;
#[path = "../src/paper_record.rs"]
mod paper_record;

use account_worker::calibrate::{self, us_eastern_offset, CalibrateArgs};
use account_worker::discovery::{run_scan, tick, DiscoverySources, ScanReport};
use account_worker::ingest::{self, IngestConfig};
use account_worker::market_scan::{self, ScanMode, StoragePort};
use account_worker::WorkerConfig;
use async_trait::async_trait;
use brokers::alpaca_data::{AlpacaDataClient, AlpacaDataConfig, AlpacaDataVenue};
use brokers::alpaca_screener::{AssetRow, CandidateSource, ScreenerRow, SnapshotRow};
use brokers::testkit::alpaca::MockAlpaca;
use brokers::BrokerError;
use chrono::{DateTime, Datelike, Duration as Span, DurationRound, NaiveDate, TimeZone, Utc};
use domain::enums::{Environment, GatewayKind};
use domain::ids::ConnectionId;
use harness::*;
use market::session::TradingSession;
use market::source::{
    CalendarDay, MarketBar, MarketDataSource, MarketQuote, MarketTrade, RunSource, SourceError,
    SourceFuture, VenueClock,
};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use storage::calibration as cal;
use storage::market_data::{self as md, FeedKind};
use storage::testkit::role_pool;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const VERSION: &str = "range-breakout@3";
const REFUSAL: &str =
    "This workspace trades real market data only. Recorded sessions are not available.";

// ---------------------------------------------------------------------------------------------
// Process-global settings
// ---------------------------------------------------------------------------------------------

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
const VARS: [&str; 4] = [
    "DESK_DISCOVERY",
    "DESK_MARKET_SCAN",
    "DESK_LIVE_TRADING",
    "DESK_READ_ONLY",
];

struct Env {
    _guard: tokio::sync::MutexGuard<'static, ()>,
}

impl Env {
    async fn take() -> Self {
        let guard = LOCK.lock().await;
        for k in VARS {
            std::env::remove_var(k);
        }
        std::env::set_var("DESK_STRATEGIES_DIR", repo("strategies"));
        std::env::set_var("DESK_ALPACA_CHECK", "worker");
        Self { _guard: guard }
    }

    fn set(&self, key: &str, value: Option<&str>) {
        match value {
            Some(v) => std::env::set_var(key, v),
            None => std::env::remove_var(key),
        }
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        for k in VARS {
            std::env::remove_var(k);
        }
        std::env::remove_var("DESK_STRATEGIES_DIR");
    }
}

// ---------------------------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------------------------

/// The venue's (US Eastern) calendar date at `t`.
fn et_date(t: DateTime<Utc>) -> NaiveDate {
    t.with_timezone(&us_eastern_offset(t.date_naive()))
        .date_naive()
}

/// `h:m` Eastern on `day`.
fn et(day: NaiveDate, h: u32, m: u32) -> DateTime<Utc> {
    us_eastern_offset(day)
        .from_local_datetime(&day.and_hms_opt(h, m, 0).unwrap())
        .unwrap()
        .with_timezone(&Utc)
}

fn dec_of(v: &Value) -> Option<Decimal> {
    v.as_str().and_then(|s| s.parse().ok())
}

fn api_router(api: PgPool) -> axum::Router {
    desk_api::router(desk_api::AppState::new(
        api,
        desk_api::testkit::test_config("real-desk-service-token"),
    ))
}

static KEY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

async fn http(
    router: &axum::Router,
    token: &str,
    method: &str,
    path: &str,
    body: Value,
) -> (u16, Value) {
    let n = KEY.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    call(
        router,
        method,
        token,
        path,
        body,
        &format!("real-desk-{n:08}"),
    )
    .await
}

async fn count(pool: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar(sql)
        .fetch_one(pool)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
}

/// `storage::discovery::mandate_symbols` as the scan reads it.
async fn mandate_symbols(
    pool: &PgPool,
    tenant: domain::ids::TenantId,
    mandate: domain::ids::MandateId,
) -> Vec<String> {
    let mut t = storage::tx::scoped_read(pool, tenant).await.unwrap();
    let out = storage::discovery::mandate_symbols(&mut t, mandate, Utc::now())
        .await
        .unwrap();
    t.commit().await.unwrap();
    out
}

async fn universe(pool: &PgPool, c: ConnectionId) -> Vec<(String, String, bool)> {
    sqlx::query_as(
        "SELECT symbol, origin, enabled FROM desk.market_universe
          WHERE connection_id = $1 ORDER BY symbol",
    )
    .bind(c.as_uuid())
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn alpaca_paper(owner: &PgPool) -> ConnectionId {
    ConnectionId::from_uuid(
        sqlx::query_scalar(
            "SELECT connection_id FROM desk.broker_connection
              WHERE broker = 'alpaca' AND environment = 'paper'",
        )
        .fetch_one(owner)
        .await
        .unwrap(),
    )
}

/// The final receipt's net result, wherever the DTO keeps it.
fn receipt_net(body: &Value) -> Option<Decimal> {
    ["net_contribution", "net_pnl", "net_result"]
        .iter()
        .find_map(|k| {
            body.get(*k)
                .or_else(|| body["totals"].get(*k))
                .and_then(dec_of)
        })
}

/// The run's net from the ledger, over the accounts the receipt builder reads (gross realized,
/// broker fees, model cost, other allocation): `-(sum of their postings)`, 2 dp half-even.
async fn ledger_net(owner: &PgPool, run: &str) -> Decimal {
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
    .fetch_one(owner)
    .await
    .unwrap();
    (-sum).round_dp_with_strategy(2, rust_decimal::RoundingStrategy::MidpointNearestEven)
}

/// Every fill booked exactly once; postings balance per journal and currency.
async fn assert_booked_once(owner: &PgPool, executions: i64) {
    assert_eq!(
        (
            count(owner, "SELECT count(*) FROM desk.execution").await,
            count(
                owner,
                "SELECT count(DISTINCT broker_execution_id) FROM desk.execution"
            )
            .await
        ),
        (executions, executions)
    );
    assert_eq!(
        count(
            owner,
            "SELECT count(*) FROM (SELECT journal_id FROM desk.posting
               GROUP BY journal_id, currency HAVING sum(amount) <> 0) x"
        )
        .await,
        0,
        "a journal does not balance per currency"
    );
    assert_eq!(
        count(owner, "SELECT count(*) FROM desk.journal_transaction").await,
        count(
            owner,
            "SELECT count(DISTINCT source_key) FROM desk.journal_transaction"
        )
        .await,
        "a source key is booked twice"
    );
}

// ---------------------------------------------------------------------------------------------
// In-process candidate source (items 4-6) and a market-data source that holds nothing
// ---------------------------------------------------------------------------------------------

/// Venue facts for the listed `(symbol, last price)`; no most-actives. Every listed symbol is a
/// tradable, active NASDAQ asset with 10,000,000 shares of previous-day volume.
struct Facts(Vec<(&'static str, Decimal)>);

#[async_trait]
impl CandidateSource for Facts {
    async fn most_actives(&self, _top: u32) -> Result<Vec<ScreenerRow>, BrokerError> {
        Ok(Vec::new())
    }

    async fn assets(&self) -> Result<Vec<AssetRow>, BrokerError> {
        Ok(self
            .0
            .iter()
            .map(|(s, _)| AssetRow {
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
            .filter_map(|s| {
                let (_, p) = self.0.iter().find(|(x, _)| x == s)?;
                Some(SnapshotRow {
                    symbol: s.clone(),
                    last_price: Some(*p),
                    prev_close: Some(*p),
                    prev_volume: Some(dec!(10000000)),
                    bid: Some(*p - dec!(0.03)),
                    ask: Some(*p + dec!(0.03)),
                })
            })
            .collect())
    }
}

fn ready<'a, T: Send + 'a>(v: Result<T, SourceError>) -> SourceFuture<'a, T> {
    Box::pin(std::future::ready(v))
}

/// The ingest loop's market-data source: no quotes, bars or trades; the venue clock at `now` and
/// a regular session on `now`'s date.
struct Quiet {
    now: DateTime<Utc>,
}

impl MarketDataSource for Quiet {
    fn run_source(&self) -> RunSource {
        RunSource::Market
    }
    fn latest_quotes<'a>(&'a self, _: &'a [String]) -> SourceFuture<'a, Vec<MarketQuote>> {
        ready(Ok(Vec::new()))
    }
    fn latest_trades<'a>(&'a self, _: &'a [String]) -> SourceFuture<'a, Vec<MarketTrade>> {
        ready(Err(SourceError::Unsupported("no trade tape".into())))
    }
    fn bars<'a>(
        &'a self,
        _: &'a [String],
        _: DateTime<Utc>,
        _: DateTime<Utc>,
    ) -> SourceFuture<'a, Vec<MarketBar>> {
        ready(Ok(Vec::new()))
    }
    fn clock(&self) -> SourceFuture<'_, VenueClock> {
        let day = et_date(self.now);
        let off = us_eastern_offset(day);
        ready(Ok(VenueClock {
            timestamp: self.now.with_timezone(&off),
            is_open: false,
            next_open: et(day, 9, 30).with_timezone(&off),
            next_close: et(day, 16, 0).with_timezone(&off),
        }))
    }
    fn calendar(&self, _: NaiveDate, _: NaiveDate) -> SourceFuture<'_, Vec<CalendarDay>> {
        ready(Ok(vec![CalendarDay {
            date: et_date(self.now),
            open: "09:30".into(),
            close: "16:00".into(),
        }]))
    }
}

// ---------------------------------------------------------------------------------------------
// The fake Alpaca data venue (items 2, 3, 5): screener, assets, snapshots, calendar and bars
// ---------------------------------------------------------------------------------------------

/// The scan's session date: a Wednesday. The ingest clock is fixed at 09:00 Eastern on it.
const DAY: &str = "2026-11-25";
const SEED: u64 = 42;
/// Three liquid names outside the base list, served by the screener.
const NEW: [&str; 3] = ["AAAA", "BBBB", "CCCC"];
/// Every symbol the venue has facts for: the three new names, two base names, and one penny
/// stock the screener lists (filtered out on price).
const LISTED: [&str; 6] = ["AAAA", "AAPL", "BBBB", "CCCC", "MSFT", "PNNY"];

fn day() -> NaiveDate {
    DAY.parse().unwrap()
}

/// A JSON number on the venue's wire, written from its decimal text (no float in this file).
fn num(text: &str) -> Value {
    Value::Number(text.parse().unwrap())
}

/// A tiny deterministic generator (no new dependency): the same seed gives the same bars.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
}

/// Every weekday from 2026-06-01 to the day before [`DAY`]: two bars a session, the close a
/// seeded walk of at most 1.00 around 100.00 (no constructed edge).
fn history(seed: u64) -> (Vec<Value>, Vec<Value>) {
    let mut rng = Lcg(seed);
    let (mut d, last) = (
        NaiveDate::from_ymd_opt(2026, 6, 1).unwrap(),
        day().pred_opt().unwrap(),
    );
    let (mut days, mut bars) = (Vec::new(), Vec::new());
    while d <= last {
        if !matches!(d.weekday(), chrono::Weekday::Sat | chrono::Weekday::Sun) {
            days.push(json!({"date": d.to_string(), "open": "09:30", "close": "16:00"}));
            for (h, m) in [(9, 30), (15, 59)] {
                let c = num(
                    &(Decimal::from(10_000 + (rng.next() % 201) as i64 - 100) / dec!(100))
                        .to_string(),
                );
                bars.push(
                    json!({"t": et(d, h, m).to_rfc3339(), "o": c, "h": c, "l": c, "c": c,
                                 "v": 1000, "n": 10, "vw": c}),
                );
            }
        }
        d = d.succ_opt().unwrap();
    }
    (days, bars)
}

/// The recorded-shape venue on `127.0.0.1:0`.
async fn data_venue(seed: u64) -> MockServer {
    let server = MockServer::start().await;
    let actives: Vec<Value> = NEW
        .iter()
        .chain(["AAPL", "PNNY"].iter())
        .enumerate()
        .map(|(i, s)| json!({"symbol": s, "trade_count": 1000 - i, "volume": 5_000_000 - i}))
        .collect();
    Mock::given(method("GET"))
        .and(path("/v1beta1/screener/stocks/most-actives"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"most_actives": actives, "last_updated": "2026-11-24T20:59:59Z"}),
        ))
        .mount(&server)
        .await;
    let assets: Vec<Value> = LISTED
        .iter()
        .map(|s| {
            json!({"symbol": s, "name": format!("{s} Inc."), "status": "active",
                        "tradable": true, "exchange": "NASDAQ", "class": "us_equity"})
        })
        .collect();
    Mock::given(method("GET"))
        .and(path("/v2/assets"))
        .respond_with(ResponseTemplate::new(200).set_body_json(assets))
        .mount(&server)
        .await;
    let snaps: serde_json::Map<String, Value> = LISTED
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let (p, bp, ap) = if *s == "PNNY" {
                ("2.00", "1.99", "2.01")
            } else {
                ("100.00", "99.99", "100.01")
            };
            let (p, bp, ap) = (num(p), num(bp), num(ap));
            (
                (*s).to_owned(),
                json!({
                    "latestTrade": {"p": p},
                    "latestQuote": {"bp": bp, "ap": ap},
                    "dailyBar": {"c": p, "v": 100000},
                    "prevDailyBar": {"c": p, "v": 10_000_000 - i},
                }),
            )
        })
        .collect();
    Mock::given(method("GET"))
        .and(path("/v2/stocks/snapshots"))
        .respond_with(ResponseTemplate::new(200).set_body_json(Value::Object(snaps)))
        .mount(&server)
        .await;
    let (days, bars) = history(seed);
    Mock::given(method("GET"))
        .and(path("/v2/calendar"))
        .respond_with(ResponseTemplate::new(200).set_body_json(days))
        .mount(&server)
        .await;
    let by_symbol: serde_json::Map<String, Value> = LISTED
        .iter()
        .map(|s| ((*s).to_owned(), json!(bars)))
        .collect();
    Mock::given(method("GET"))
        .and(path("/v2/stocks/bars"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"bars": by_symbol, "next_page_token": null})),
        )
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
    Arc::new(AlpacaDataClient::new(cfg, Arc::new(domain::time::SystemClock)).unwrap())
}

async fn screener_calls(server: &MockServer) -> usize {
    server
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .filter(|r| r.url.path() == "/v1beta1/screener/stocks/most-actives")
        .count()
}

// ---------------------------------------------------------------------------------------------
// A real workspace (items 1, 2, 3, 5)
// ---------------------------------------------------------------------------------------------

struct Real {
    owner: PgPool,
    api: PgPool,
    worker: PgPool,
    ids: storage::seed::SeedIds,
    paper: ConnectionId,
    token: String,
    router: axum::Router,
}

/// `load_strategies` + `bootstrap_real`, as `deskctl migrate --workspace real` does.
async fn real(owner: PgPool) -> Real {
    storage::reference::load_strategies(&owner, &repo("strategies"))
        .await
        .unwrap();
    let ids = storage::seed::bootstrap_real(&owner, &repo("fixtures"), &repo("strategies"))
        .await
        .unwrap();
    let token = storage::seed::issue_session(
        &owner,
        ids.tenant,
        ids.user,
        &storage::seed::OWNER_SCOPES,
        12,
    )
    .await
    .unwrap();
    let api = role_pool(&owner, "desk_api").await;
    let worker = role_pool(&owner, "desk_worker").await;
    let paper = alpaca_paper(&owner).await;
    Real {
        router: api_router(api.clone()),
        owner,
        api,
        worker,
        ids,
        paper,
        token,
    }
}

impl Real {
    async fn count(&self, sql: &str) -> i64 {
        count(&self.owner, sql).await
    }

    async fn http(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        http(&self.router, &self.token, method, path, body).await
    }

    /// The real ingest loop on the paper connection with the fake venue's discovery sources,
    /// polling every 300 ms on a clock fixed at 09:00 Eastern on [`DAY`].
    fn spawn_ingest(
        &self,
        server: &MockServer,
    ) -> (CancellationToken, tokio::task::JoinHandle<()>) {
        let now = et(day(), 9, 0);
        let mut cfg = IngestConfig::new(self.ids.tenant, self.paper);
        cfg.poll_every = Duration::from_millis(300);
        cfg.discovery = DiscoverySources::alpaca(data_client(server));
        let stop = CancellationToken::new();
        let (pool, s) = (self.worker.clone(), stop.clone());
        let handle = tokio::spawn(async move {
            ingest::run(
                pool,
                cfg,
                Arc::new(Quiet { now }),
                None,
                Arc::new(domain::time::FixedClock(now)),
                s,
            )
            .await
            .unwrap();
        });
        (stop, handle)
    }

    /// The venue session of [`DAY`], as the ingest's calendar poll stores it.
    async fn session(&self) {
        let mut t = storage::tx::scoped(&self.worker, self.ids.tenant)
            .await
            .unwrap();
        md::record_sessions(
            &mut t,
            self.paper,
            &[TradingSession {
                date: day(),
                open_at: et(day(), 9, 30),
                close_at: et(day(), 16, 0),
            }],
            et(day(), 8, 0),
        )
        .await
        .unwrap();
        t.commit().await.unwrap();
    }

    /// Waits for the scan the loop spawned to finish; returns its phase.
    async fn settle(&self, secs: u64) -> Option<String> {
        for _ in 0..secs * 10 {
            let phase: Option<String> = sqlx::query_scalar(
                "SELECT phase FROM desk.discovery_state WHERE connection_id = $1",
            )
            .bind(self.paper.as_uuid())
            .fetch_optional(&self.owner)
            .await
            .unwrap();
            if let Some(p) = phase.filter(|p| p == "done" || p == "failed") {
                return Some(p);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        None
    }

    async fn scan_row(&self) -> (i32, i32, i32, i32, String, Value) {
        sqlx::query_as(
            "SELECT considered, passed_filter, calibrated, with_edge, digest, source_status
               FROM desk.discovery_scan WHERE connection_id = $1",
        )
        .bind(self.paper.as_uuid())
        .fetch_one(&self.owner)
        .await
        .unwrap()
    }

    async fn candidates(&self) -> Vec<(String, String, Option<String>)> {
        sqlx::query_as(
            "SELECT symbol, state, reason_code FROM desk.discovery_candidate ORDER BY rank",
        )
        .fetch_all(&self.owner)
        .await
        .unwrap()
    }

    /// Row counts of everything a scan writes.
    async fn writes(&self) -> Vec<i64> {
        let mut out = Vec::new();
        for sql in [
            "SELECT count(*) FROM desk.discovery_scan",
            "SELECT count(*) FROM desk.discovery_candidate",
            "SELECT count(*) FROM desk.calibration",
            "SELECT count(*) FROM desk.calibration_bar",
            "SELECT count(*) FROM desk.market_universe",
            "SELECT count(*) FROM desk.workflow_run",
        ] {
            out.push(self.count(sql).await);
        }
        out
    }
}

/// The scan of item 2 on a fresh real workspace in `owner`: the session stored, the loop
/// started, the scan settled. Returns the stopped loop's venue and the scan row.
async fn scanned(
    r: &Real,
    seed: u64,
) -> (MockServer, (CancellationToken, tokio::task::JoinHandle<()>)) {
    let server = data_venue(seed).await;
    r.session().await;
    let ingest = r.spawn_ingest(&server);
    assert_eq!(
        r.settle(120).await.as_deref(),
        Some("done"),
        "the first loop tick ran one scan"
    );
    (server, ingest)
}

// ---------------------------------------------------------------------------------------------
// 1. Real bootstrap is empty; fixture runs are refused; the status says what is missing. On a
//    demo database `--workspace real` exits 0 and changes nothing.
// ---------------------------------------------------------------------------------------------

/// `DESKCTL_BIN`, else the binary `cargo build -p deskctl` reports (as `plan_replay.rs`).
fn deskctl_bin() -> PathBuf {
    if let Some(bin) = std::env::var_os("DESKCTL_BIN") {
        return PathBuf::from(bin);
    }
    let out = std::process::Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
        .args([
            "build",
            "-p",
            "deskctl",
            "--locked",
            "--message-format=json",
        ])
        .current_dir(repo("."))
        .output()
        .expect("cargo build -p deskctl");
    assert!(
        out.status.success(),
        "cargo build -p deskctl failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|m| m["target"]["name"] == "deskctl")
        .find_map(|m| m["executable"].as_str().map(PathBuf::from))
        .expect("deskctl executable")
}

/// The owner URL of the test database (DATABASE_URL with this database's name).
fn owner_url(owner: &PgPool) -> String {
    let base = std::env::var("DATABASE_URL")
        .unwrap_or_else(|_| "postgres://localhost:5432/postgres".into());
    let mut url = url::Url::parse(&base).unwrap();
    url.set_path(owner.connect_options().get_database().unwrap());
    url.to_string()
}

/// `deskctl migrate <args>` against `owner`'s database: (exit ok, stdout, stderr).
fn migrate(owner: &PgPool, args: &[&str]) -> (bool, String, String) {
    let out = std::process::Command::new(deskctl_bin())
        .arg("migrate")
        .args(args)
        .args(["--database-url", &owner_url(owner)])
        .env("DESK_FIXTURES_DIR", repo("fixtures"))
        .env("DESK_STRATEGIES_DIR", repo("strategies"))
        .output()
        .expect("deskctl migrate");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// Row counts of every table of the `desk` schema, by name, plus the tenant's workspace kind.
async fn snapshot(owner: &PgPool) -> Vec<(String, i64)> {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT table_name::text FROM information_schema.tables
          WHERE table_schema = 'desk' AND table_type = 'BASE TABLE' ORDER BY 1",
    )
    .fetch_all(owner)
    .await
    .unwrap();
    let mut out = Vec::new();
    for t in tables {
        out.push((
            t.clone(),
            count(owner, &format!("SELECT count(*) FROM desk.{t}")).await,
        ));
    }
    let kinds: Vec<String> =
        sqlx::query_scalar("SELECT workspace_kind FROM desk.tenant ORDER BY tenant_id")
            .fetch_all(owner)
            .await
            .unwrap();
    out.push((format!("workspace_kind {kinds:?}"), 0));
    out
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn item1_real_bootstrap_is_empty_refuses_fixture_runs_and_needs_setup(owner: PgPool) {
    let _env = Env::take().await;
    let token_dir = tempfile::tempdir().unwrap();
    let token_file = token_dir.path().join("setup_token");
    std::fs::write(&token_file, "real-desk-setup-token-0001").unwrap();
    let (ok, out, err) = migrate(
        &owner,
        &[
            "--workspace",
            "real",
            "--setup-token-file",
            token_file.to_str().unwrap(),
        ],
    );
    assert!(ok, "migrate --workspace real failed:\n{out}\n{err}");
    assert!(out.contains("real workspace created"), "{out}");

    // No run, no evidence, no marks; the tenant is real; one paper mandate, following the
    // shortlist with no symbols of its own.
    for (table, want) in [
        ("workflow_run", 0),
        ("evidence_item", 0),
        ("mark", 0),
        ("tenant", 1),
        ("market_universe", 0),
    ] {
        assert_eq!(
            count(&owner, &format!("SELECT count(*) FROM desk.{table}")).await,
            want,
            "{table}"
        );
    }
    assert_eq!(
        count(
            &owner,
            "SELECT count(*) FROM desk.tenant WHERE workspace_kind = 'real'"
        )
        .await,
        1
    );
    assert_eq!(
        count(
            &owner,
            "SELECT count(*) FROM desk.mandate_discovery WHERE follow_discovery"
        )
        .await,
        1
    );

    // The API as the owner.
    let (tenant, user, mandate, paper): (uuid::Uuid, uuid::Uuid, uuid::Uuid, uuid::Uuid) =
        sqlx::query_as(
            "SELECT m.tenant_id, u.user_id, m.mandate_id, m.account_id
               FROM desk.mandate m JOIN desk.app_user u USING (tenant_id)",
        )
        .fetch_one(&owner)
        .await
        .unwrap();
    let token = storage::seed::issue_session(
        &owner,
        domain::ids::TenantId::from_uuid(tenant),
        domain::ids::UserId::from_uuid(user),
        &storage::seed::OWNER_SCOPES,
        1,
    )
    .await
    .unwrap();
    let router = api_router(role_pool(&owner, "desk_api").await);

    // A fixture run (the default `run_source`) is refused by the server: 409, nothing written.
    let (status, body) = http(
        &router,
        &token,
        "POST",
        &format!("/v1/mandates/{mandate}/runs"),
        json!({"fixture": "earnings-session", "variant": "full_team", "pace_mode": "instant"}),
    )
    .await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["code"], "CONFLICT", "{body}");
    assert_eq!(body["message"], REFUSAL, "{body}");
    assert_eq!(
        count(&owner, "SELECT count(*) FROM desk.workflow_run").await,
        0
    );

    // The status: no symbols yet (Opus ruling: a fresh install waits for the crew's first scan;
    // it is not "ingest off").
    let (status, s) = http(
        &router,
        &token,
        "GET",
        &format!("/v1/accounts/{paper}/desk-status"),
        Value::Null,
    )
    .await;
    assert_eq!(status, 200, "{s}");
    assert_eq!(s["workspace_kind"], "real", "{s}");
    assert_eq!(s["stage"], "SCAN_PENDING", "{s}");
    assert_eq!(s["stage_reason"], "NO_SYMBOLS_YET", "{s}");
    assert_eq!(s["lifecycle"], Value::Null, "{s}");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn item1_workspace_real_on_a_demo_database_exits_0_and_changes_nothing(owner: PgPool) {
    let _env = Env::take().await;
    let (ok, out, err) = migrate(&owner, &["--load-reference", "--seed"]);
    assert!(ok, "demo seed failed:\n{out}\n{err}");
    assert!(
        out.contains("workspace seeded, run R-1042 started"),
        "{out}"
    );
    let before = snapshot(&owner).await;
    assert!(
        before.iter().any(|(t, n)| t == "workflow_run" && *n == 1),
        "{before:?}"
    );

    let (ok, out, err) = migrate(&owner, &["--workspace", "real"]);
    assert!(ok, "a kind mismatch must exit 0:\n{out}\n{err}");
    assert!(err.contains("WARNING"), "a loud warning: {err}");
    assert!(err.contains("No data was changed"), "{err}");
    assert_eq!(snapshot(&owner).await, before, "the demo database changed");
}

// ---------------------------------------------------------------------------------------------
// 2. Fake data server, empty universe: the first loop tick runs one scan; the four counts; a
//    second poll the same day writes nothing; the same seed gives the same digest.
// ---------------------------------------------------------------------------------------------

/// considered: the 100 base symbols plus the four screener names outside it (AAAA, BBBB, CCCC,
/// PNNY; AAPL is in both, counted once). passed_filter: the five with full facts (PNNY fails on price, the other
/// base symbols have no facts). calibrated: none, since 1-minute research is frozen (firm review #2)
/// and the scan no longer calibrates. with_edge: none.
const COUNTS: (i32, i32, i32, i32) = (104, 5, 0, 0);

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn item2_first_loop_tick_scans_once_with_the_four_counts(owner: PgPool) {
    let env = Env::take().await;
    env.set("DESK_DISCOVERY", Some("on"));
    let r = real(owner).await;
    assert!(
        universe(&r.owner, r.paper).await.is_empty(),
        "empty universe"
    );
    let (server, (stop, handle)) = scanned(&r, SEED).await;
    let (considered, passed, calibrated, with_edge, digest, status) = r.scan_row().await;
    assert_eq!(
        (considered, passed, calibrated, with_edge),
        COUNTS,
        "{status}"
    );
    assert!(digest.starts_with("sha256:"), "{digest}");
    assert_eq!(status["base"], "ok", "{status}");
    assert_eq!(status["screener"], "ok", "{status}");
    // The list explains every symbol considered.
    let cands = r.candidates().await;
    assert_eq!(cands.len() as i32, considered, "{cands:?}");
    assert!(
        cands
            .iter()
            .all(|(_, state, reason)| state == "eligible" || reason.is_some()),
        "{cands:?}"
    );
    // Paper: the watchlist joined the universe as discovery rows; the owner wrote none.
    let uni = universe(&r.owner, r.paper).await;
    assert_eq!(
        uni.iter().map(|(s, _, _)| s.as_str()).collect::<Vec<_>>(),
        ["AAAA", "AAPL", "BBBB", "CCCC", "MSFT"]
    );
    assert!(
        uni.iter().all(|(_, o, e)| o == "discovery" && *e),
        "{uni:?}"
    );
    assert_eq!(screener_calls(&server).await, 1);

    // More polls the same day: nothing more is written, the venue is not asked again.
    let after = r.writes().await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(r.writes().await, after, "a second poll the same day wrote");
    assert_eq!(screener_calls(&server).await, 1, "a second scan was run");
    assert_eq!(r.count("SELECT count(*) FROM desk.workflow_run").await, 0);
    stop.cancel();
    handle.await.unwrap();
}

/// The ranked list without its calibration ids (which the database generates).
async fn ranked_without_ids(owner: &PgPool) -> Vec<Value> {
    sqlx::query_scalar(
        "SELECT jsonb_build_object('symbol', symbol, 'rank', rank, 'state', state,
                  'reason', reason_code, 'version', strategy_version_id,
                  'score', score_bp::text, 'lower', lower_bound::text, 'es95', es95::text)
           FROM desk.discovery_candidate ORDER BY rank",
    )
    .fetch_all(owner)
    .await
    .unwrap()
}

/// Two fresh databases, the same seed and inputs: the same ranked list, and the same
/// `discovery_scan.digest`.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn item2_same_seed_gives_the_same_digest_on_two_databases(owner: PgPool) {
    let env = Env::take().await;
    env.set("DESK_DISCOVERY", Some("on"));
    let r = real(owner).await;
    let (_s, (stop, handle)) = scanned(&r, SEED).await;
    stop.cancel();
    handle.await.unwrap();
    let (.., digest, _) = r.scan_row().await;

    let other = Fresh::create().await;
    let r2 = real(other.pool.clone()).await;
    let (_s2, (stop2, handle2)) = scanned(&r2, SEED).await;
    stop2.cancel();
    handle2.await.unwrap();
    let (c2, p2, k2, e2, digest2, _) = r2.scan_row().await;
    let ranked2 = ranked_without_ids(&r2.owner).await;
    drop(r2);
    other.drop().await;
    assert_eq!((c2, p2, k2, e2), COUNTS);
    assert_eq!(
        ranked2,
        ranked_without_ids(&r.owner).await,
        "the ranked lists differ"
    );
    assert_eq!(
        digest2, digest,
        "same seed, same inputs and ranked list: same discovery_scan.digest"
    );
}

/// A fresh real install: nothing stores the venue calendar by hand. The ingest's own calendar
/// poll must give the loop a session for the first scan to be due.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn item2_fresh_install_scans_without_a_hand_stored_session(owner: PgPool) {
    let env = Env::take().await;
    env.set("DESK_DISCOVERY", Some("on"));
    let r = real(owner).await;
    let server = data_venue(SEED).await;
    let (stop, handle) = r.spawn_ingest(&server);
    let phase = r.settle(60).await;
    stop.cancel();
    handle.await.unwrap();
    // Today's session came from the ingest's own calendar poll (the calibration backfill stores
    // the history's sessions too, so only today's is counted).
    let sessions = r
        .count(&format!(
            "SELECT count(*) FROM desk.market_session WHERE session_date = '{}'",
            day()
        ))
        .await;
    assert_eq!(
        (phase.as_deref(), sessions),
        (Some("done"), 1),
        "BLOCKER: with an empty universe `poll_once` returns before its calendar poll, so no \
         session is stored and `discovery::tick` is never due on a fresh real install"
    );
}

/// A throwaway `desk_it_<uuid>` database, migrated.
struct Fresh {
    name: String,
    pool: PgPool,
}

impl Fresh {
    async fn create() -> Self {
        let name = format!("desk_it_{}", uuid::Uuid::new_v4().simple());
        let admin = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect("postgres://localhost:5432/postgres")
            .await
            .expect("admin connection");
        sqlx::query(&format!("CREATE DATABASE {name}"))
            .execute(&admin)
            .await
            .unwrap();
        admin.close().await;
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(4)
            .connect(&format!("postgres://localhost:5432/{name}"))
            .await
            .unwrap();
        storage::MIGRATOR.run(&pool).await.unwrap();
        Self { name, pool }
    }

    async fn drop(self) {
        self.pool.close().await;
        let admin = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect("postgres://localhost:5432/postgres")
            .await
            .unwrap();
        let _ = sqlx::query(&format!(
            "DROP DATABASE IF EXISTS {} WITH (FORCE)",
            self.name
        ))
        .execute(&admin)
        .await;
        admin.close().await;
    }
}

// ---------------------------------------------------------------------------------------------
// 3. No support: NO_EDGE; every watched symbol skipped with a reason; no run.
// ---------------------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn item3_no_support_is_no_edge_every_symbol_skipped_and_no_run(owner: PgPool) {
    let env = Env::take().await;
    env.set("DESK_DISCOVERY", Some("on"));
    let r = real(owner).await;
    let (_server, (stop, handle)) = scanned(&r, SEED).await;
    stop.cancel();
    handle.await.unwrap();
    let (_, passed, calibrated, with_edge, _, _) = r.scan_row().await;
    assert_eq!((passed, calibrated, with_edge), (5, 0, 0)); // #2 freeze: no calibration

    // During the session, the feed fresh: the stage is NO_EDGE.
    let at = et(day(), 10, 0);
    let mut t = storage::tx::scoped(&r.worker, r.ids.tenant).await.unwrap();
    for feed in [FeedKind::Quotes, FeedKind::Bars] {
        md::record_feed_attempt(&mut t, r.paper, feed, at, None)
            .await
            .unwrap();
    }
    t.commit().await.unwrap();
    let mut t = storage::tx::scoped_read(&r.api, r.ids.tenant)
        .await
        .unwrap();
    let s = storage::desk_status::read(&mut t, r.ids.paper_account, Environment::Paper, at, false)
        .await
        .unwrap();
    t.commit().await.unwrap();
    let v = serde_json::to_value(&s).unwrap();
    assert_eq!(v["stage"], "NO_EDGE", "{v}");
    assert_eq!(v["watching"], json!([]), "{v}");
    assert_eq!(v["discovery"]["with_edge"], json!(0), "{v}");

    // The candidates: every watched symbol (and every other one) skipped, each with a reason.
    let (status, opps) = r
        .http(
            "GET",
            &format!("/v1/accounts/{}/opportunities/latest", r.ids.paper_account),
            Value::Null,
        )
        .await;
    assert_eq!(status, 200, "{opps}");
    assert_eq!(opps["source"], "discovery", "{opps}");
    let items = opps["items"].as_array().unwrap();
    for s in ["AAAA", "AAPL", "BBBB", "CCCC", "MSFT"] {
        let item = items
            .iter()
            .find(|i| i["sym"] == s)
            .unwrap_or_else(|| panic!("{s} is not listed: {opps}"));
        assert_eq!(item["state"], "Skipped", "{item}");
        assert!(
            item["reason_code"].as_str().is_some_and(|c| !c.is_empty()),
            "{item}"
        );
        assert!(
            item["why"].as_str().is_some_and(|w| !w.is_empty()),
            "{item}"
        );
    }
    assert!(items.iter().all(|i| i["state"] == "Skipped"), "{opps}");

    // No run: the follow mandate has nothing to trade, and the per-bar scan starts nothing.
    assert!(mandate_symbols(&r.api, r.ids.tenant, r.ids.mandate)
        .await
        .is_empty());
    let port = StoragePort::new(r.worker.clone(), repo("strategies"), false);
    let report = market_scan::scan(
        &r.worker,
        r.ids.tenant,
        r.paper,
        ScanMode::Paper,
        false,
        &port,
        at,
    )
    .await
    .unwrap();
    assert!(report.started.is_empty(), "{report:?}");
    assert_eq!(r.count("SELECT count(*) FROM desk.workflow_run").await, 0);
}

// ---------------------------------------------------------------------------------------------
// 5. An excluded symbol never reaches the watchlist, the universe or `mandate_symbols`.
// ---------------------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn item5_an_excluded_symbol_is_never_watched_or_traded(owner: PgPool) {
    let env = Env::take().await;
    env.set("DESK_DISCOVERY", Some("on"));
    let r = real(owner).await;
    // The owner excludes AAAA (the screener lists it, the venue has full facts for it), and the
    // mandate names it. (Pinning and excluding the same symbol is a 422 at the route.)
    let (status, body) = r
        .http(
            "PUT",
            &format!("/v1/connections/{}/discovery", r.paper),
            json!({"enabled": true, "min_price": "5.00", "min_dollar_volume": "2000000.00",
                   "max_spread_bp": "10", "max_watch": 20, "max_new_per_day": 5,
                   "use_screener": true, "pins": [], "excludes": ["AAAA"]}),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    sqlx::query(
        "UPDATE desk.mandate_version SET policy = jsonb_set(policy, '{allowed_symbols}', '[\"AAAA\"]')
          WHERE mandate_id = $1",
    )
    .bind(r.ids.mandate.as_uuid())
    .execute(&r.owner)
    .await
    .unwrap();

    let (_server, (stop, handle)) = scanned(&r, SEED).await;
    stop.cancel();
    handle.await.unwrap();
    let (_, passed, _, _, _, _) = r.scan_row().await;
    assert_eq!(passed, 4, "AAAA left the watchlist");
    let cands = r.candidates().await;
    let aaaa: Vec<_> = cands.iter().filter(|(s, _, _)| s == "AAAA").collect();
    // The scan explains it (one skipped row, the owner's exclusion) and never makes it eligible.
    assert_eq!(
        aaaa,
        [&(
            "AAAA".to_string(),
            "skipped".to_string(),
            Some("EXCLUDED_BY_OWNER".to_string())
        )],
        "{cands:?}"
    );
    assert!(
        !universe(&r.owner, r.paper)
            .await
            .iter()
            .any(|(s, _, _)| s == "AAAA"),
        "an excluded symbol joined the universe"
    );
    let symbols = mandate_symbols(&r.api, r.ids.tenant, r.ids.mandate).await;
    assert!(
        !symbols.contains(&"AAAA".to_string()),
        "mandate_symbols kept an excluded symbol the mandate names: {symbols:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// The paper desk with real market data around the real time (items 4 and 6a)
// ---------------------------------------------------------------------------------------------

type Ohlc = (Decimal, Decimal, Decimal, Decimal);
const SESSION_MINUTES: i64 = 60;
const SESSIONS: i64 = 180;

fn flat(p: Decimal) -> Ohlc {
    (p, p, p, p)
}

/// The constructed edge of `calibration.rs`: every breakout runs to a profit except one day in six.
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

/// 90 sessions of AAPL history ending three days ago on `c`, written as the worker does.
async fn write_history(w: &World, c: ConnectionId) -> NaiveDate {
    let end = Utc::now().date_naive() - Span::days(3);
    let sessions: Vec<TradingSession> = (0..SESSIONS)
        .map(|i| {
            let date = end - Span::days(SESSIONS - 1 - i);
            let open_at: DateTime<Utc> = format!("{date}T14:30:00Z").parse().unwrap();
            TradingSession {
                date,
                open_at,
                close_at: open_at + Span::minutes(SESSION_MINUTES),
            }
        })
        .collect();
    let mut t = storage::tx::scoped(&w.pool, w.tenant()).await.unwrap();
    md::record_sessions(&mut t, c, &sessions, Utc::now())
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
        cal::record_bars(&mut t, c, &bars).await.unwrap();
    }
    t.commit().await.unwrap();
    end
}

/// The job's calibration of AAPL x `range-breakout@3` on `c`, valid 28 days, with support.
async fn calibrate_aapl(w: &World, c: ConnectionId) -> (uuid::Uuid, String, String) {
    let end = write_history(w, c).await;
    let report = calibrate::run(
        &w.pool,
        None,
        &repo("strategies"),
        CalibrateArgs {
            tenant: w.tenant(),
            connection: c,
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
    assert!(report.pairs[0].model_support, "{report:?}");
    sqlx::query_as(
        "SELECT calibration_id, digest, label FROM desk.calibration
          WHERE symbol = 'AAPL' AND strategy_version_id = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(VERSION)
    .fetch_one(&w.owner)
    .await
    .unwrap()
}

/// Quotes and the feed status kept fresh like the poller, until cancelled.
fn keep_fresh(w: &World, c: ConnectionId) -> (CancellationToken, tokio::task::JoinHandle<()>) {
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
            // The poller quotes universe symbols only: AAPL once discovery listed it.
            let listed = count(
                &w.owner,
                &format!(
                    "SELECT count(*) FROM desk.market_universe
                      WHERE connection_id = '{}' AND symbol = 'AAPL'",
                    c.as_uuid()
                ),
            )
            .await;
            if listed > 0 {
                quote(&w, c).await;
            }
            let mut t = storage::tx::scoped(&w.pool, w.tenant()).await.unwrap();
            for feed in [FeedKind::Quotes, FeedKind::Bars] {
                md::record_feed_attempt(&mut t, c, feed, Utc::now(), None)
                    .await
                    .unwrap();
            }
            t.commit().await.unwrap();
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    });
    (stop, handle)
}

struct PaperDesk {
    w: World,
    c: ConnectionId,
    router: axum::Router,
    open: DateTime<Utc>,
    fresh: CancellationToken,
    refresher: tokio::task::JoinHandle<()>,
}

/// The funded seed paper desk set to `real` (see the report): Alpaca paper routing, the mandate on
/// `authority` pinned to `range-breakout@3` with NO symbols of its own and following the shortlist,
/// today's session (opened 30 minutes ago), fresh quotes and feed, and the
/// AAPL calibration with support. The universe is empty: only discovery can put AAPL there.
async fn paper_desk(owner: PgPool, authority: &str) -> PaperDesk {
    let w = world(owner).await;
    route_paper_to_alpaca(&w).await;
    let c = w.seed.ids.connections[1];
    assert_eq!(c, alpaca_paper(&w.owner).await);
    for sql in [
        "UPDATE desk.account SET created_at = '2026-11-01T00:00:00Z'".to_string(),
        format!(
            "UPDATE desk.mandate_version SET strategy_version_ids = ARRAY['{VERSION}'],
               authority = '{authority}',
               policy = jsonb_set(jsonb_set(policy, '{{trading_window}}',
                 '{{\"start_et\":\"00:00\",\"end_et\":\"23:59\"}}'), '{{allowed_symbols}}', '[]')"
        ),
        format!(
            "INSERT INTO desk.mandate_discovery (tenant_id, mandate_id, follow_discovery)
             VALUES ('{}', '{}', true)",
            w.tenant().as_uuid(),
            w.seed.ids.mandate.as_uuid()
        ),
        "UPDATE desk.tenant SET workspace_kind = 'real'".to_string(),
    ] {
        sqlx::query(&sql).execute(&w.owner).await.unwrap();
    }
    let now = Utc::now();
    let open = now.duration_trunc(Span::minutes(1)).unwrap() - Span::minutes(30);
    let mut t = storage::tx::scoped(&w.pool, w.tenant()).await.unwrap();
    md::record_sessions(
        &mut t,
        c,
        &[TradingSession {
            date: et_date(now),
            open_at: open,
            close_at: open + Span::minutes(390),
        }],
        now,
    )
    .await
    .unwrap();
    t.commit().await.unwrap();
    calibrate_aapl(&w, c).await;
    let (fresh, refresher) = keep_fresh(&w, c);
    let router = api_router(role_pool(&w.owner, "desk_api").await);
    PaperDesk {
        w,
        c,
        router,
        open,
        fresh,
        refresher,
    }
}

async fn route_paper_to_alpaca(w: &World) {
    let router = api_router(role_pool(&w.owner, "desk_api").await);
    let alpaca = alpaca_paper(&w.owner).await;
    let token = w.seed.token.clone();
    let (status, body) = http(
        &router,
        &token,
        "PUT",
        &format!("/v1/connections/{alpaca}"),
        json!({"environment": "Paper", "alias": "Paper account", "ref": "vault:broker/alpaca",
               "endpoint": "https://paper-api.alpaca.markets"}),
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
        "POST",
        &format!("/v1/connections/{alpaca}/activate"),
        json!({"reason": "Trade the paper account at Alpaca."}),
    )
    .await;
    assert_eq!(status, 200, "{body}");
}

impl PaperDesk {
    fn cfg(&self) -> IngestConfig {
        IngestConfig::new(self.w.tenant(), self.c)
    }

    /// The day's discovery scan on AAPL (and a penny stock the filter drops), no backfill.
    async fn discover(&self) -> ScanReport {
        let report = run_scan(
            &self.w.pool,
            &self.cfg(),
            Arc::new(Facts(vec![("AAPL", dec!(189.33)), ("PNNY", dec!(2.00))])),
            None,
            Utc::now(),
            false,
        )
        .await
        .unwrap();
        // The ingest stores bars of universe symbols only: AAPL's arrive once discovery listed it.
        let mut t = storage::tx::scoped(&self.w.pool, self.w.tenant())
            .await
            .unwrap();
        let bars: Vec<MarketBar> = (0..=25)
            .map(|i| bar(self.open, i, dec!(189.00) + Decimal::from(i) * dec!(0.01)))
            .collect();
        md::record_bars(&mut t, self.c, &bars, Utc::now())
            .await
            .unwrap();
        t.commit().await.unwrap();
        quote(&self.w, self.c).await;
        report
    }

    async fn status(&self) -> Value {
        let (status, s) = http(
            &self.router,
            &self.w.seed.token,
            "GET",
            &format!("/v1/accounts/{}/desk-status", self.w.account()),
            Value::Null,
        )
        .await;
        assert_eq!(status, 200, "{s}");
        s
    }

    /// Polls the desk status until its stage is `want` (10 s).
    async fn stage_becomes(&self, want: &str) -> Value {
        let mut last = Value::Null;
        for _ in 0..100 {
            last = self.status().await;
            if last["stage"] == want {
                return last;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("stage never became {want}: {last}");
    }

    async fn scan(&self) -> market_scan::ScanReport {
        let port = StoragePort::new(self.w.pool.clone(), repo("strategies"), false);
        market_scan::scan(
            &self.w.pool,
            self.w.tenant(),
            self.c,
            ScanMode::Paper,
            false,
            &port,
            Utc::now(),
        )
        .await
        .unwrap()
    }

    async fn finish(self) {
        self.fresh.cancel();
        self.refresher.await.unwrap();
    }
}

fn paper_worker_config(w: &World, venue: &MockAlpaca, state: &Path) -> WorkerConfig {
    let database = w.owner.connect_options();
    let mut alpaca = venue.config();
    alpaca.symbol_map.insert("AAPL".into(), "AAPL".into());
    WorkerConfig {
        database_url: format!(
            "postgres://desk_worker:dev@localhost:5432/{}",
            database.get_database().unwrap()
        ),
        worker_id: "real-desk-paper-worker".into(),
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

// ---------------------------------------------------------------------------------------------
// 4. One supported pair, an automatic paper mandate following the shortlist: WATCHING, the scan
//    starts the run, ORDER_SENT -> IN_POSITION -> CLOSED; the receipt nets to the ledger.
// ---------------------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn item4_supported_pair_is_watched_scanned_traded_and_booked(owner: PgPool) {
    let env = Env::take().await;
    let d = paper_desk(owner, "auto_paper").await;
    assert!(universe(&d.w.owner, d.c).await.is_empty());

    // The day's discovery: AAPL is eligible with a supported calibration.
    let report = d.discover().await;
    assert!(report.scan_id.is_some());
    assert_eq!(
        (report.passed_filter, report.calibrated, report.with_edge),
        (1, 1, 1),
        "{report:?}"
    );
    let aapl = report
        .candidates
        .iter()
        .find(|c| c.symbol == "AAPL")
        .unwrap();
    assert_eq!(aapl.state, "eligible", "{aapl:?}");
    let status: Value = sqlx::query_scalar("SELECT source_status FROM desk.discovery_scan")
        .fetch_one(&d.w.owner)
        .await
        .unwrap();
    // A paper mandate may run every Market version, so the scan calibrates AAPL for each one it
    // has not yet covered; the eligible pair stays range-breakout@3, on a fresh calib@2 row.
    assert!(
        status["calibrate"]
            .as_str()
            .is_some_and(|s| s.starts_with("ok:")),
        "{status}"
    );
    assert_eq!(
        aapl.strategy_version_id.as_deref(),
        Some(VERSION),
        "{aapl:?}"
    );
    assert!(aapl.calibration_id.is_some(), "{aapl:?}");
    assert_eq!(
        universe(&d.w.owner, d.c).await,
        [("AAPL".to_string(), "discovery".to_string(), true)]
    );
    assert_eq!(
        mandate_symbols(&d.w.pool, d.w.tenant(), d.w.seed.ids.mandate).await,
        ["AAPL"]
    );

    // This worker scans paper (recorded each tick): the desk is WATCHING AAPL, no reason.
    env.set("DESK_MARKET_SCAN", Some("paper"));
    tick(
        &d.w.pool,
        &d.cfg(),
        Arc::new(Facts(Vec::new())),
        None,
        Utc::now(),
    )
    .await
    .unwrap();
    let s = d.status().await;
    assert_eq!(s["stage"], "WATCHING", "{s}");
    assert_eq!(s["stage_reason"], Value::Null, "{s}");
    assert_eq!(s["watching"][0]["symbol"], "AAPL", "{s}");
    assert_eq!(s["watching"][0]["strategy_version_id"], VERSION, "{s}");
    assert_eq!(s["discovery"]["with_edge"], json!(1), "{s}");

    // The per-bar scan starts the run (no click): ORDER_SENT before any worker runs.
    let scanned = d.scan().await;
    assert_eq!(scanned.started.len(), 1, "{scanned:?}");
    let run = d.w.text("SELECT run_id::text FROM desk.workflow_run").await;
    assert_eq!(
        d.w.text("SELECT trigger || ' ' || status FROM desk.workflow_run")
            .await,
        "scan Accepted"
    );
    let s = d.status().await;
    assert_eq!(s["stage"], "ORDER_SENT", "{s}");
    assert_eq!(s["lifecycle"]["run_id"], json!(run), "{s}");
    assert_eq!(s["lifecycle"]["symbol"], "AAPL", "{s}");

    // The worker on the Alpaca PAPER loopback stub (see the report: no Market run has a proven
    // fill path on the Simulator gateway).
    let venue = MockAlpaca::start().await;
    let state = tempfile::tempdir().unwrap();
    let shutdown = CancellationToken::new();
    let worker = tokio::spawn(account_worker::run(
        paper_worker_config(&d.w, &venue, state.path()),
        shutdown.clone(),
    ));
    eventually(
        &d.w,
        "entry acknowledged",
        "SELECT count(*) FROM desk.order_intent WHERE kind = 'entry' AND state = 'acknowledged'",
        1,
    )
    .await;
    let qty =
        d.w.count("SELECT quantity::bigint FROM desk.order_intent WHERE kind = 'entry'")
            .await;
    assert!(qty > 0);
    for _ in 0..200 {
        if venue.push.receiver_count() > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let entry = client_of(&d.w, "entry", qty).await;
    fill(&venue, &entry, qty, "189.37");
    eventually(&d.w, "entry fill", "SELECT count(*) FROM desk.execution", 1).await;
    d.stage_becomes("IN_POSITION").await;
    eventually(
        &d.w,
        "the whole position protected",
        &format!(
            "SELECT count(*) FROM desk.order_intent
              WHERE kind = 'protective' AND quantity = {qty} AND state = 'acknowledged'"
        ),
        1,
    )
    .await;

    // The stop fills (a gap through it): flat, the run closes.
    let stop = client_of(&d.w, "protective", qty).await;
    fill(&venue, &stop, qty, "187.00");
    eventually(&d.w, "exit fill", "SELECT count(*) FROM desk.execution", 2).await;
    eventually(
        &d.w,
        "run closed",
        &format!(
            "SELECT count(*) FROM desk.workflow_run WHERE run_id = '{run}' AND status = 'Closed'"
        ),
        1,
    )
    .await;
    nothing_open(&venue, "item 4").await;
    assert_booked_once(&d.w.owner, 2).await;

    // The receipt is final and its net is the ledger's; the status reads the same number.
    let mut receipt = Value::Null;
    for _ in 0..100 {
        receipt = http(
            &d.router,
            &d.w.seed.token,
            "GET",
            &format!("/v1/runs/{run}/receipt"),
            Value::Null,
        )
        .await
        .1;
        if receipt["status"] == "final" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(receipt["status"], "final", "{receipt}");
    let net = receipt_net(&receipt).expect("receipt net");
    assert_eq!(net, ledger_net(&d.w.owner, &run).await, "{receipt}");
    assert!(net < Decimal::ZERO, "a stop-out loses: {net}");
    let s = d.stage_becomes("CLOSED").await;
    assert_eq!(dec_of(&s["lifecycle"]["realized_net"]), Some(net), "{s}");
    assert_eq!(s["lifecycle"]["step"], "receipt", "{s}");

    shutdown.cancel();
    worker.await.unwrap().unwrap();
    d.finish().await;
}

// ---------------------------------------------------------------------------------------------
// 6a. A review mandate that follows (D3): one pending proposal per symbol per day, nothing sent.
// ---------------------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn item6a_review_mandate_gets_one_proposal_a_day_and_nothing_is_sent(owner: PgPool) {
    let _env = Env::take().await;
    let d = paper_desk(owner, "review").await;
    let report = d.discover().await;
    assert_eq!(report.with_edge, 1, "{report:?}");

    let first = d.scan().await;
    let key = market_scan::scan_review_key(
        d.w.seed.ids.mandate,
        "AAPL",
        &et_date(Utc::now()).to_string(),
    );
    assert_eq!(first.started, [key], "{first:?}");
    assert_eq!(
        d.w.text("SELECT trigger || ' ' || status FROM desk.workflow_run")
            .await,
        "scan Review ready"
    );
    d.stage_becomes("PROPOSAL_READY").await;

    // Later bars the same day: still one proposal.
    let mut t = storage::tx::scoped(&d.w.pool, d.w.tenant()).await.unwrap();
    let bars: Vec<MarketBar> = (26..=27)
        .map(|i| bar(d.open, i, dec!(189.00) + Decimal::from(i) * dec!(0.01)))
        .collect();
    md::record_bars(&mut t, d.c, &bars, Utc::now())
        .await
        .unwrap();
    t.commit().await.unwrap();
    let second = d.scan().await;
    assert!(second.started.is_empty(), "{second:?}");
    assert_eq!(d.w.count("SELECT count(*) FROM desk.workflow_run").await, 1);

    // Nothing is sent without the person's approval.
    assert_eq!(d.w.count("SELECT count(*) FROM desk.order_intent").await, 0);
    assert_eq!(d.w.count("SELECT count(*) FROM desk.execution").await, 0);
    d.finish().await;
}

// ---------------------------------------------------------------------------------------------
// 6. Live: the scan changes no live universe row; with the flag off no entry, an exit still routes;
//    with every condition met the scan-started run is admitted; saving the live policy re-locks.
// ---------------------------------------------------------------------------------------------

const LIVE_ENTRY_ACKED: &str = "SELECT count(*) FROM desk.order_intent
   WHERE kind = 'entry' AND environment = 'live' AND gateway = 'alpaca_live'
     AND state = 'acknowledged'";
const LIVE_OPEN: &str =
    "SELECT count(*) FROM desk.position_episode WHERE environment = 'live' AND state <> 'closed'";

/// Ten closed paper trades of the calibration (constructed rows, as `auto_live_scan.rs`).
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

/// The five live-access steps over HTTP with AUTOMATIC authority, then GO LIVE.
async fn go_live_auto(d: &Live) {
    for (path, body) in [
        (
            "/v1/live-access/broker",
            json!({"broker": "Alpaca", "alias": "Main", "ref": "vault:live-key"}),
        ),
        (
            "/v1/live-access/limits",
            json!({"capital": "2500", "planned_loss": "25", "stress_limit": "55",
                   "daily_loss": "100"}),
        ),
        (
            "/v1/live-access/authority",
            json!({"authority": "auto", "expiry": "7d"}),
        ),
    ] {
        let (status, out) = d.http("PUT", path, body).await;
        assert_eq!(status, 200, "{path}: {out}");
    }
    let (status, view) = d.unlock_http().await;
    assert_eq!(status, 200, "{view}");
    assert_eq!(view["live_ready"], true, "{view}");
}

async fn unlocked(d: &Live) -> bool {
    sqlx::query_scalar("SELECT bool_or(unlocked_at IS NOT NULL) FROM desk.live_access")
        .fetch_one(&d.w.owner)
        .await
        .unwrap()
}

async fn live_runs(d: &Live) -> i64 {
    d.w.count("SELECT count(*) FROM desk.workflow_run WHERE environment = 'live'")
        .await
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn item6_live_scan_universe_exits_only_admitted_run_and_relock(owner: PgPool) {
    let env = Env::take().await;
    let mut d = Live::new(owner, true).await;
    // The live mandate: one Market version, no symbols of its own, following the shortlist (set
    // before GO LIVE: the follow route re-locks a live mandate).
    for sql in [
        format!(
            "UPDATE desk.mandate_version SET strategy_version_ids = ARRAY['{VERSION}'],
               policy = jsonb_set(policy, '{{allowed_symbols}}', '[]') WHERE mandate_id = '{}'",
            d.mandate
        ),
        format!(
            "INSERT INTO desk.mandate_discovery (tenant_id, mandate_id, follow_discovery)
             VALUES ('{}', '{}', true)",
            d.tenant().as_uuid(),
            d.mandate
        ),
    ] {
        sqlx::query(&sql).execute(&d.w.owner).await.unwrap();
    }
    let paper_c = d.w.seed.ids.connections[1];
    let (calibration, digest, label) = calibrate_aapl(&d.w, paper_c).await;
    go_live_auto(&d).await;
    d.start_market().await; // AAPL in the owner's live universe
    d.approve_strategy_http(VERSION).await;
    sqlx::query("UPDATE desk.mandate_version SET authority = 'auto_paper' WHERE mandate_id = $1")
        .bind(d.mandate)
        .execute(&d.w.owner)
        .await
        .unwrap();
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
    assert!(unlocked(&d).await);
    let live_c = d.market().connection;

    // (a) The discovery scan on the live connection: it records the list, AAPL eligible on the
    // approved calibration, MSFT not; no universe row changes and nothing re-locks.
    let rows_before = sqlx::query_as::<_, (uuid::Uuid, String, String, bool)>(
        "SELECT connection_id, symbol, origin, enabled FROM desk.market_universe ORDER BY 1, 2",
    )
    .fetch_all(&d.w.owner)
    .await
    .unwrap();
    let report = run_scan(
        &d.w.pool,
        &IngestConfig::new(d.tenant(), live_c),
        Arc::new(Facts(vec![
            ("AAPL", dec!(189.33)),
            ("MSFT", dec!(400.00)),
            ("PNNY", dec!(2.00)),
        ])),
        None,
        Utc::now(),
        false,
    )
    .await
    .unwrap();
    assert!(report.scan_id.is_some());
    let state = |s: &str| {
        report
            .candidates
            .iter()
            .find(|c| c.symbol == s)
            .map(|c| c.state.clone())
    };
    assert_eq!(state("AAPL").as_deref(), Some("eligible"), "{report:?}");
    assert_eq!(state("MSFT").as_deref(), Some("skipped"), "{report:?}");
    let rows_after = sqlx::query_as::<_, (uuid::Uuid, String, String, bool)>(
        "SELECT connection_id, symbol, origin, enabled FROM desk.market_universe ORDER BY 1, 2",
    )
    .fetch_all(&d.w.owner)
    .await
    .unwrap();
    assert_eq!(
        rows_after, rows_before,
        "a live discovery scan changed the universe"
    );
    assert!(unlocked(&d).await, "a scan never re-locks");
    assert_eq!(
        mandate_symbols(
            &d.api,
            d.tenant(),
            domain::ids::MandateId::from_uuid(d.mandate)
        )
        .await,
        ["AAPL"]
    );

    let after_poll = || async {
        market_scan::after_poll(
            &d.w.pool,
            &IngestConfig::new(d.tenant(), live_c),
            Utc::now(),
        )
        .await
        .unwrap();
    };

    // (b) The operator flag off: the scan starts nothing live.
    env.set("DESK_MARKET_SCAN", Some("paper+live"));
    env.set("DESK_LIVE_TRADING", None);
    after_poll().await;
    assert_eq!(live_runs(&d).await, 0, "flag off: no live run");

    // (c) Every live condition met: the scan-started run is admitted and its entry routes.
    let on = d.spawn_live_worker("real-desk-live-on", true);
    d.stream_up().await;
    d.seed_venue_health().await;
    env.set("DESK_LIVE_TRADING", Some("enabled"));
    after_poll().await;
    env.set("DESK_LIVE_TRADING", None);
    assert_eq!(
        d.w.text(
            "SELECT trigger || ' ' || environment::text || ' ' || status FROM desk.workflow_run
              WHERE environment = 'live'"
        )
        .await,
        "scan live Accepted"
    );
    d.eventually("live entry acknowledged", LIVE_ENTRY_ACKED, 1)
        .await;
    assert_eq!(entry_posts(&d.venue).len(), 1);
    let entry = client_of(&d.w, "entry", 5).await;
    fill(&d.venue, &entry, 5, "189.37");
    d.eventually(
        "5 shares protected",
        "SELECT count(*) FROM desk.position_episode
          WHERE environment = 'live' AND held_qty = 5 AND confirmed_protective_qty = 5",
        1,
    )
    .await;
    on.stop().await.unwrap();

    // (d) The flag off again (exits only): no entry is sent, the exit for the open position
    // still routes.
    let off = d.spawn_live_worker("real-desk-live-off", false);
    after_poll().await;
    assert_eq!(live_runs(&d).await, 1, "flag off: no second live run");
    let (client, qty) = d.flatten("real-desk-flatten").await;
    d.exit_reaches_venue("the exit routed with the flag off", 90)
        .await;
    fill(&d.venue, &client, qty, "190.00");
    d.eventually_within("flat", LIVE_OPEN, 0, 90).await;
    assert_eq!(entry_posts(&d.venue).len(), 1, "flag off sent an entry");
    d.assert_paper_untouched();
    off.stop().await.unwrap();

    // (e) Saving the live discovery policy is a term of live access: it re-locks.
    let (status, body) = d
        .http(
            "PUT",
            &format!("/v1/connections/{live_c}/discovery"),
            json!({"enabled": true, "min_price": "5.00", "min_dollar_volume": "2000000.00",
                   "max_spread_bp": "10", "max_watch": 10, "max_new_per_day": 5,
                   "use_screener": true, "pins": [], "excludes": []}),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert!(
        !unlocked(&d).await,
        "saving the live discovery policy must re-lock"
    );
    d.finish().await;
}
