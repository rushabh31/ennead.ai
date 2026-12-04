//! Real desk 5.1-5.7: the worker's daily discovery scan (package D). A fake `CandidateSource`,
//! recorded bars on a loopback wiremock server, the `desk_worker` role.
use account_worker::calibrate::us_eastern_offset;
use account_worker::discovery::{run_scan, scan_lock_key, tick};
use account_worker::ingest::IngestConfig;
use async_trait::async_trait;
use brokers::alpaca_data::{AlpacaDataClient, AlpacaDataConfig, AlpacaDataVenue};
use brokers::alpaca_screener::{AssetRow, CandidateSource, ScreenerRow, SnapshotRow};
use brokers::BrokerError;
use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use domain::ids::ConnectionId;
use domain::time::SystemClock;
use market::discovery::DiscoveryPolicy;
use rust_decimal_macros::dec;
use serde_json::json;
use sqlx::PgPool;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use storage::testkit::{role_pool, seeded};
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, ResponseTemplate};
use wiremock::{Request, Respond};

/// `DESK_DISCOVERY` is process-wide: tests that call `tick` hold this while they set it.
static ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn set_env(discovery: &str) {
    std::env::set_var("DESK_DISCOVERY", discovery);
    std::env::set_var(
        "DESK_STRATEGIES_DIR",
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../strategies"),
    );
    std::env::remove_var("DESK_READ_ONLY");
}

fn d(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

/// 09:00 Eastern on `date`: before the open of that day's session.
fn before_open(date: &str) -> DateTime<Utc> {
    let day = d(date);
    us_eastern_offset(day)
        .from_local_datetime(&day.and_hms_opt(9, 0, 0).unwrap())
        .unwrap()
        .with_timezone(&Utc)
}

/// Three liquid symbols outside the base list, served by the screener with full facts.
const NEW: [&str; 3] = ["AAAA", "BBBB", "CCCC"];

struct Fake {
    screener_up: bool,
    assets_up: bool,
    snapshots_up: bool,
    panics: bool,
    /// AAPL's snapshot quote is one bad IEX print (about 116 bp wide).
    wild: bool,
    screener_calls: AtomicUsize,
}

impl Fake {
    fn new(screener_up: bool) -> Arc<Self> {
        Self::with(screener_up, true, true, false)
    }

    fn with(screener_up: bool, assets_up: bool, snapshots_up: bool, panics: bool) -> Arc<Self> {
        Arc::new(Self {
            screener_up,
            assets_up,
            snapshots_up,
            panics,
            wild: false,
            screener_calls: AtomicUsize::new(0),
        })
    }
}

#[async_trait]
impl CandidateSource for Fake {
    async fn most_actives(&self, _top: u32) -> Result<Vec<ScreenerRow>, BrokerError> {
        self.screener_calls.fetch_add(1, Ordering::SeqCst);
        if !self.screener_up {
            return Err(BrokerError::Unsupported("403 subscription".into()));
        }
        Ok(NEW
            .iter()
            .map(|s| ScreenerRow {
                symbol: (*s).into(),
                volume: dec!(1000000),
                trade_count: 1000,
            })
            .collect())
    }

    async fn assets(&self) -> Result<Vec<AssetRow>, BrokerError> {
        assert!(!self.panics, "a fake source that panics");
        if !self.assets_up {
            return Err(BrokerError::Unsupported("503".into()));
        }
        Ok(NEW
            .iter()
            .chain(["AAPL", "MSFT"].iter())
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
        if !self.snapshots_up {
            return Err(BrokerError::Unsupported("503".into()));
        }
        // Decreasing dollar volume in symbol order, all well above the default minimum.
        Ok(symbols
            .iter()
            .filter(|s| NEW.contains(&s.as_str()) || *s == "AAPL" || *s == "MSFT")
            .enumerate()
            .map(|(i, s)| SnapshotRow {
                symbol: s.clone(),
                last_price: Some(dec!(100)),
                prev_close: Some(dec!(100)),
                prev_volume: Some(dec!(10000000) - rust_decimal::Decimal::from(i)),
                bid: Some(dec!(99.99)),
                ask: Some(if self.wild && s == "AAPL" {
                    dec!(101.16)
                } else {
                    dec!(100.01)
                }),
            })
            .collect())
    }
}

/// Every weekday from 2026-02-02 to 2026-11-24 (at least the calib@2 window of 180) as a session, two flat bars each, for `symbols`
/// (as the calibrate tests do).
async fn mock_bars(server: &MockServer, symbols: &[&str]) {
    use chrono::{Datelike, Weekday};
    let (mut day, last) = (d("2026-02-02"), d("2026-11-24"));
    let (mut days, mut bars) = (Vec::new(), Vec::new());
    let bar = |t: DateTime<Utc>| json!({"t": t.to_rfc3339(), "o": 100.0, "h": 100.0, "l": 100.0, "c": 100.0, "v": 1000, "n": 10, "vw": 100.0});
    while day <= last {
        if !matches!(day.weekday(), Weekday::Sat | Weekday::Sun) {
            let off = us_eastern_offset(day);
            let at = |h, m| {
                off.from_local_datetime(&day.and_hms_opt(h, m, 0).unwrap())
                    .unwrap()
                    .with_timezone(&Utc)
            };
            days.push(json!({"date": day.to_string(), "open": "09:30", "close": "16:00"}));
            bars.push(bar(at(9, 30)));
            bars.push(bar(at(15, 59)));
        }
        day = day.succ_opt().unwrap();
    }
    let by_symbol: serde_json::Map<String, serde_json::Value> = symbols
        .iter()
        .map(|s| ((*s).to_owned(), json!(bars)))
        .collect();
    Mock::given(method("GET"))
        .and(path("/v2/calendar"))
        .respond_with(ResponseTemplate::new(200).set_body_json(days))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/stocks/bars"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "bars": by_symbol, "next_page_token": null
        })))
        .mount(server)
        .await;
}

fn client(server: &MockServer) -> Arc<AlpacaDataClient> {
    let cfg = AlpacaDataConfig {
        data_url: server.uri(),
        trading_url: server.uri(),
        allow_loopback_for_tests: true,
        ..AlpacaDataConfig::new(AlpacaDataVenue::Paper, "k".into(), "s".into())
    };
    Arc::new(AlpacaDataClient::new(cfg, Arc::new(SystemClock)).unwrap())
}

struct Setup {
    owner: PgPool,
    worker: PgPool,
    cfg: IngestConfig,
    server: MockServer,
}

impl Setup {
    fn data(&self) -> Option<Arc<AlpacaDataClient>> {
        Some(client(&self.server))
    }

    async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(&self.owner)
            .await
            .unwrap()
    }

    async fn scans(&self) -> i64 {
        self.count("SELECT count(*) FROM desk.discovery_scan").await
    }

    /// A regular session (09:30-16:00 Eastern) on `date` for the connection.
    async fn session(&self, date: &str) {
        let day = d(date);
        let off = us_eastern_offset(day);
        let at = |h, m| {
            off.from_local_datetime(&day.and_hms_opt(h, m, 0).unwrap())
                .unwrap()
                .with_timezone(&Utc)
        };
        sqlx::query(
            "INSERT INTO desk.market_session (tenant_id, connection_id, session_date, open_at, close_at, fetched_at)
             VALUES ($1,$2,$3,$4,$5,now()) ON CONFLICT DO NOTHING",
        )
        .bind(self.cfg.tenant.as_uuid())
        .bind(self.cfg.connection.as_uuid())
        .bind(day)
        .bind(at(9, 30))
        .bind(at(16, 0))
        .execute(&self.owner)
        .await
        .unwrap();
    }

    async fn policy(&self, policy: &DiscoveryPolicy) {
        sqlx::query(
            "INSERT INTO desk.discovery_policy (tenant_id, connection_id, policy, revision)
             VALUES ($1,$2,$3,1)
             ON CONFLICT (tenant_id, connection_id)
             DO UPDATE SET policy = EXCLUDED.policy, revision = desk.discovery_policy.revision + 1",
        )
        .bind(self.cfg.tenant.as_uuid())
        .bind(self.cfg.connection.as_uuid())
        .bind(serde_json::to_value(policy).unwrap())
        .execute(&self.owner)
        .await
        .unwrap();
    }

    /// Waits for a spawned scan to finish (phase done or failed).
    async fn settle(&self) -> String {
        for _ in 0..600 {
            let phase: Option<String> = sqlx::query_scalar(
                "SELECT phase FROM desk.discovery_state WHERE connection_id = $1",
            )
            .bind(self.cfg.connection.as_uuid())
            .fetch_optional(&self.owner)
            .await
            .unwrap();
            if let Some(p) = phase.filter(|p| p == "done" || p == "failed") {
                return p;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        panic!("the scan did not finish");
    }

    async fn universe(&self) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT symbol FROM desk.market_universe WHERE connection_id = $1 ORDER BY symbol",
        )
        .bind(self.cfg.connection.as_uuid())
        .fetch_all(&self.owner)
        .await
        .unwrap()
    }
}

/// The seed workspace; the paper Alpaca connection (empty universe); the seed mandate follows
/// discovery unless `follow` is false.
async fn setup(owner: PgPool, connection_index: usize, follow: bool) -> Setup {
    let seed = seeded(&owner).await;
    let connection: ConnectionId = seed.ids.connections[connection_index];
    if follow {
        sqlx::query(
            "INSERT INTO desk.mandate_discovery (tenant_id, mandate_id, follow_discovery)
             VALUES ($1,$2,true)",
        )
        .bind(seed.ids.tenant.as_uuid())
        .bind(seed.ids.mandate.as_uuid())
        .execute(&owner)
        .await
        .unwrap();
    }
    let worker = role_pool(&owner, "desk_worker").await;
    let server = MockServer::start().await;
    mock_bars(&server, &NEW).await;
    let s = Setup {
        owner,
        worker,
        cfg: IngestConfig::new(seed.ids.tenant, connection),
        server,
    };
    s.session("2026-11-25").await;
    s.session("2026-11-26").await;
    s
}

const DAY: &str = "2026-11-25";

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_scan_runs_on_the_first_tick_with_an_empty_universe(owner: PgPool) {
    let _g = ENV.lock().await;
    set_env("on");
    let s = setup(owner, 1, false).await;
    assert!(s.universe().await.is_empty());
    tick(
        &s.worker,
        &s.cfg,
        Fake::new(true),
        s.data(),
        before_open(DAY),
    )
    .await
    .unwrap();
    assert_eq!(s.settle().await, "done");
    assert_eq!(s.scans().await, 1);
    // Paper: the watchlist joined the universe as discovery rows.
    assert_eq!(s.universe().await, ["AAAA", "AAPL", "BBBB", "CCCC", "MSFT"]);
    assert_eq!(
        s.count("SELECT count(*) FROM desk.market_universe WHERE origin <> 'discovery'")
            .await,
        0
    );
    // A second tick the same day starts nothing.
    tick(
        &s.worker,
        &s.cfg,
        Fake::new(true),
        s.data(),
        before_open(DAY),
    )
    .await
    .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(s.scans().await, 1);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_closed_day_is_not_due(owner: PgPool) {
    let _g = ENV.lock().await;
    set_env("on");
    let s = setup(owner, 1, false).await;
    // 2026-11-28 is a Saturday: no session stored. After today's close is not due either.
    tick(
        &s.worker,
        &s.cfg,
        Fake::new(true),
        s.data(),
        before_open("2026-11-28"),
    )
    .await
    .unwrap();
    let after_close = before_open(DAY) + chrono::Duration::hours(8);
    tick(&s.worker, &s.cfg, Fake::new(true), s.data(), after_close)
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(s.scans().await, 0);
    assert_eq!(
        s.count("SELECT count(*) FROM desk.discovery_state WHERE phase <> 'idle'")
            .await,
        0
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_failed_scan_is_retried_after_five_minutes(owner: PgPool) {
    let _g = ENV.lock().await;
    set_env("on");
    let s = setup(owner, 1, false).await;
    let now = before_open(DAY);
    sqlx::query(
        "INSERT INTO desk.discovery_state (tenant_id, connection_id, session_date, phase, phase_started_at, last_error)
         VALUES ($1,$2,$3,'failed',$4,'boom')",
    )
    .bind(s.cfg.tenant.as_uuid())
    .bind(s.cfg.connection.as_uuid())
    .bind(d(DAY))
    .bind(now - chrono::Duration::minutes(1))
    .execute(&s.owner)
    .await
    .unwrap();
    tick(&s.worker, &s.cfg, Fake::new(true), s.data(), now)
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(s.scans().await, 0);
    tick(
        &s.worker,
        &s.cfg,
        Fake::new(true),
        s.data(),
        now + chrono::Duration::minutes(5),
    )
    .await
    .unwrap();
    // The old `failed` row is still there until the spawned scan's first phase replaces it.
    for _ in 0..600 {
        if s.scans().await == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(s.scans().await, 1);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_held_lock_means_a_second_worker_does_nothing(owner: PgPool) {
    let _g = ENV.lock().await;
    set_env("on");
    let s = setup(owner, 1, false).await;
    let mut other = s.owner.acquire().await.unwrap();
    let got: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock(hashtextextended($1, 0))")
        .bind(scan_lock_key(s.cfg.connection))
        .fetch_one(&mut *other)
        .await
        .unwrap();
    assert!(got);
    let fake = Fake::new(true);
    tick(&s.worker, &s.cfg, fake.clone(), s.data(), before_open(DAY))
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(s.scans().await, 0);
    assert_eq!(fake.screener_calls.load(Ordering::SeqCst), 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn mode_off_touches_nothing(owner: PgPool) {
    let _g = ENV.lock().await;
    set_env("off");
    let s = setup(owner, 1, true).await;
    let fake = Fake::new(true);
    tick(&s.worker, &s.cfg, fake.clone(), s.data(), before_open(DAY))
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(fake.screener_calls.load(Ordering::SeqCst), 0);
    assert_eq!(s.scans().await, 0);
    assert_eq!(
        s.count("SELECT count(*) FROM desk.discovery_candidate")
            .await,
        0
    );
    assert_eq!(s.count("SELECT count(*) FROM desk.calibration").await, 0);
    assert!(s.universe().await.is_empty());
    // Only the worker's own modes are recorded.
    assert_eq!(
        s.count("SELECT count(*) FROM desk.discovery_state WHERE phase <> 'idle'")
            .await,
        0
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_second_run_the_same_day_writes_nothing(owner: PgPool) {
    let s = setup(owner, 1, true).await;
    let now = before_open(DAY);
    let first = run_scan(&s.worker, &s.cfg, Fake::new(true), s.data(), now, false)
        .await
        .unwrap();
    assert!(first.scan_id.is_some());
    let (cands, cals, uni) = (
        s.count("SELECT count(*) FROM desk.discovery_candidate")
            .await,
        s.count("SELECT count(*) FROM desk.calibration").await,
        s.universe().await,
    );
    let second = run_scan(&s.worker, &s.cfg, Fake::new(true), s.data(), now, false)
        .await
        .unwrap();
    assert_eq!(second.scan_id, None);
    assert_eq!(second.considered, first.considered);
    assert_eq!(s.scans().await, 1);
    assert_eq!(
        s.count("SELECT count(*) FROM desk.discovery_candidate")
            .await,
        cands
    );
    assert_eq!(s.count("SELECT count(*) FROM desk.calibration").await, cals);
    assert_eq!(s.universe().await, uni);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_down_screener_still_produces_a_scan(owner: PgPool) {
    let s = setup(owner, 1, false).await;
    let r = run_scan(
        &s.worker,
        &s.cfg,
        Fake::new(false),
        s.data(),
        before_open(DAY),
        false,
    )
    .await
    .unwrap();
    assert!(r.scan_id.is_some());
    let status: serde_json::Value =
        sqlx::query_scalar("SELECT source_status FROM desk.discovery_scan")
            .fetch_one(&s.owner)
            .await
            .unwrap();
    assert_eq!(status["screener"], "unavailable");
    assert_eq!(status["base"], "ok");
    // Base symbols with facts still pass.
    assert_eq!(s.universe().await, ["AAPL", "MSFT"]);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_excluded_symbol_never_reaches_the_universe(owner: PgPool) {
    let s = setup(owner, 1, false).await;
    s.policy(&DiscoveryPolicy {
        excludes: vec!["AAAA".into()],
        pins: vec!["AAAA".into()],
        ..DiscoveryPolicy::default()
    })
    .await;
    let r = run_scan(
        &s.worker,
        &s.cfg,
        Fake::new(true),
        s.data(),
        before_open(DAY),
        false,
    )
    .await
    .unwrap();
    assert!(!s.universe().await.contains(&"AAAA".to_owned()));
    let row = r.candidates.iter().find(|c| c.symbol == "AAAA").unwrap();
    assert_eq!(row.state, "skipped");
    assert_eq!(row.reason_code.as_deref(), Some("EXCLUDED_BY_OWNER"));
}

/// Firm review #2: the daily retest schedules no calibration of a 1-minute family (the paper
/// mandate follows only those without overnight exposure); stored ones are left as they are.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_scan_schedules_no_1_minute_calibration(owner: PgPool) {
    let s = setup(owner, 1, true).await;
    run_scan(
        &s.worker,
        &s.cfg,
        Fake::new(true),
        s.data(),
        before_open(DAY),
        false,
    )
    .await
    .unwrap();
    assert_eq!(s.count("SELECT count(*) FROM desk.calibration").await, 0);
    let status: serde_json::Value =
        sqlx::query_scalar("SELECT source_status FROM desk.discovery_scan")
            .fetch_one(&s.owner)
            .await
            .unwrap();
    assert_eq!(status["calibrate"], "ok: 1-minute research frozen");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn max_new_per_day_holds_across_two_days(owner: PgPool) {
    let s = setup(owner, 1, true).await;
    s.policy(&DiscoveryPolicy {
        max_new_per_day: 1,
        ..DiscoveryPolicy::default()
    })
    .await;
    run_scan(
        &s.worker,
        &s.cfg,
        Fake::new(true),
        s.data(),
        before_open(DAY),
        false,
    )
    .await
    .unwrap();
    // Day one: every candidate is new, and only one (the most liquid) is taken.
    assert_eq!(s.universe().await, ["AAAA"]);
    // The scan no longer calibrates 1-minute families (firm review #2): an operator's manual job
    // backfills AAAA's history.
    account_worker::calibrate::run(
        &s.worker,
        s.data(),
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../strategies"),
        account_worker::calibrate::CalibrateArgs {
            tenant: s.cfg.tenant,
            connection: s.cfg.connection,
            symbols: vec!["AAAA".into()],
            versions: vec!["range-breakout@3".into()],
            from: d(DAY) - chrono::Days::new(270),
            to: d(DAY),
            seed: 42,
            valid_days: 7,
            backfill: true,
            dry_run: false,
        },
    )
    .await
    .unwrap();
    // Day two: AAAA now has history, so one more joins.
    run_scan(
        &s.worker,
        &s.cfg,
        Fake::new(true),
        s.data(),
        before_open("2026-11-26"),
        false,
    )
    .await
    .unwrap();
    assert_eq!(s.universe().await, ["AAAA", "AAPL"]);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_live_connection_records_the_list_and_changes_no_universe(owner: PgPool) {
    // connections[2] is the seed's live connection.
    let s = setup(owner, 2, true).await;
    let (uni, access) = (
        s.count("SELECT count(*) FROM desk.market_universe").await,
        s.count("SELECT coalesce(sum(revision), 0)::bigint FROM desk.live_access")
            .await,
    );
    let r = run_scan(
        &s.worker,
        &s.cfg,
        Fake::new(true),
        s.data(),
        before_open(DAY),
        false,
    )
    .await
    .unwrap();
    assert!(r.scan_id.is_some());
    assert_eq!(s.scans().await, 1);
    assert!(
        s.count("SELECT count(*) FROM desk.discovery_candidate")
            .await
            > 0
    );
    assert_eq!(
        s.count("SELECT count(*) FROM desk.market_universe").await,
        uni
    );
    // No re-lock: the live access revision is unchanged.
    assert_eq!(
        s.count("SELECT coalesce(sum(revision), 0)::bigint FROM desk.live_access")
            .await,
        access
    );
    // Nothing outside the live universe was backfilled into the live connection.
    assert_eq!(
        s.count("SELECT count(*) FROM desk.calibration_bar").await,
        0
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_dry_run_stores_nothing(owner: PgPool) {
    let s = setup(owner, 1, true).await;
    let r = run_scan(
        &s.worker,
        &s.cfg,
        Fake::new(true),
        s.data(),
        before_open(DAY),
        true,
    )
    .await
    .unwrap();
    assert_eq!(r.scan_id, None);
    assert!(!r.candidates.is_empty());
    assert_eq!(s.scans().await, 0);
    assert!(s.universe().await.is_empty());
    assert_eq!(s.count("SELECT count(*) FROM desk.calibration").await, 0);
    assert_eq!(
        s.count("SELECT count(*) FROM desk.discovery_state").await,
        0
    );
}

/// Coordinator M2 (scan timing): the scan is due at 09:00 Eastern (`DESK_DISCOVERY_AT`), never
/// earlier on a session day; a worker that starts later scans at once.
#[test]
fn the_scan_is_due_at_the_configured_pre_open_time() {
    use account_worker::discovery::{scan_at, scan_due_at};
    let nine = chrono::NaiveTime::from_hms_opt(9, 0, 0).unwrap();
    assert_eq!(scan_at(None), nine);
    assert_eq!(scan_at(Some("")), nine);
    assert_eq!(
        scan_at(Some("nine")),
        nine,
        "a typo is the default, never midnight"
    );
    assert_eq!(
        scan_at(Some("08:15")),
        chrono::NaiveTime::from_hms_opt(8, 15, 0).unwrap()
    );
    assert_eq!(scan_due_at(d(DAY), nine), before_open(DAY));
    // Summer: UTC-4.
    assert_eq!(
        scan_due_at(d("2026-07-01"), nine),
        "2026-07-01T13:00:00Z".parse::<DateTime<Utc>>().unwrap()
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn no_scan_before_nine_eastern(owner: PgPool) {
    let _g = ENV.lock().await;
    set_env("on");
    std::env::remove_var("DESK_DISCOVERY_AT");
    let s = setup(owner, 1, false).await;
    let fake = Fake::new(true);
    // Just after midnight Eastern, then at 08:59: the session is today, but it is not due.
    for early in [
        before_open(DAY) - chrono::Duration::hours(9) + chrono::Duration::minutes(1),
        before_open(DAY) - chrono::Duration::minutes(1),
    ] {
        tick(&s.worker, &s.cfg, fake.clone(), s.data(), early)
            .await
            .unwrap();
    }
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(fake.screener_calls.load(Ordering::SeqCst), 0);
    assert_eq!(s.scans().await, 0);
    // Started late in the session: due at once.
    tick(
        &s.worker,
        &s.cfg,
        Fake::new(true),
        s.data(),
        before_open(DAY) + chrono::Duration::hours(3),
    )
    .await
    .unwrap();
    assert_eq!(s.settle().await, "done");
    assert_eq!(s.scans().await, 1);
}

/// Coordinator M1: a scan whose asset list or snapshots did not load fails (retried in five
/// minutes) and never empties the crew rows.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn missing_source_facts_fail_the_scan_and_keep_the_crew_rows(owner: PgPool) {
    let _g = ENV.lock().await;
    set_env("off");
    let s = setup(owner, 1, false).await;
    let first = run_scan(
        &s.worker,
        &s.cfg,
        Fake::new(true),
        s.data(),
        before_open(DAY),
        false,
    )
    .await
    .unwrap();
    assert!(first.scan_id.is_some());
    let crew = s.universe().await;
    assert!(!crew.is_empty());
    let next = before_open("2026-11-26");
    for (assets, snapshots) in [(false, true), (true, false), (false, false)] {
        let e = run_scan(
            &s.worker,
            &s.cfg,
            Fake::with(true, assets, snapshots, false),
            s.data(),
            next,
            false,
        )
        .await
        .unwrap_err();
        assert!(e.to_string().contains("did not load"), "{e}");
        assert_eq!(s.scans().await, 1, "no scan recorded");
        assert_eq!(s.universe().await, crew, "the crew rows stay");
        let (phase, error): (String, Option<String>) = sqlx::query_as(
            "SELECT phase, last_error FROM desk.discovery_state WHERE connection_id = $1",
        )
        .bind(s.cfg.connection.as_uuid())
        .fetch_one(&s.owner)
        .await
        .unwrap();
        assert_eq!(phase, "failed");
        assert!(error.unwrap().contains("did not load"));
    }
}

/// rd_fix m4: a panic inside the scan still releases the per-connection lock.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_panicking_scan_releases_its_lock(owner: PgPool) {
    let _g = ENV.lock().await;
    set_env("on");
    let s = setup(owner, 1, false).await;
    tick(
        &s.worker,
        &s.cfg,
        Fake::with(true, true, true, true),
        s.data(),
        before_open(DAY),
    )
    .await
    .unwrap();
    let mut other = s.owner.acquire().await.unwrap();
    let mut got = false;
    for _ in 0..100 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        got = storage::discovery::try_scan_lock(&mut other, &scan_lock_key(s.cfg.connection))
            .await
            .unwrap();
        if got {
            break;
        }
    }
    assert!(got, "the lock was released after the panic");
    assert_eq!(s.scans().await, 0);
}

/// Fable B1 (second layer): with `DESK_DISCOVERY=on`, the worker ingests for an Alpaca connection
/// whose universe is empty (a fresh real install), so its calendar poll can make the scan due;
/// off, only connections with a universe; a policy switched off is left out.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_worker_ingests_for_an_empty_universe_while_discovery_is_on(owner: PgPool) {
    let _g = ENV.lock().await;
    let s = setup(owner, 1, false).await;
    assert!(s.universe().await.is_empty());
    let account: uuid::Uuid = sqlx::query_scalar(
        "SELECT account_id FROM desk.broker_connection WHERE connection_id = $1",
    )
    .bind(s.cfg.connection.as_uuid())
    .fetch_one(&s.owner)
    .await
    .unwrap();
    let account = domain::ids::AccountId::from_uuid(account);
    let env = domain::enums::Environment::Paper;
    let read = || account_worker::market_connections(&s.worker, s.cfg.tenant, account, env);
    set_env("off");
    assert!(read().await.unwrap().is_empty());
    set_env("on");
    assert_eq!(
        read().await.unwrap(),
        [(s.cfg.connection, "iex".to_string())]
    );
    s.policy(&DiscoveryPolicy {
        enabled: false,
        ..DiscoveryPolicy::default()
    })
    .await;
    assert!(read().await.unwrap().is_empty());
}

/// Firm review #2: a mandate with overnight exposure follows the daily versions, so the scan
/// schedules their daily job; it is paper evidence that ranking never reads, so a failure is
/// reported, not fatal (Coordinator M1 kept a failed minute-bar job fatal: it fed the ranking).
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_failed_daily_calibration_is_reported_not_fatal(owner: PgPool) {
    let _g = ENV.lock().await;
    set_env("off");
    let s = setup(owner, 1, true).await;
    sqlx::query(
        "UPDATE desk.mandate_version
            SET policy = jsonb_set(policy, '{overnight_exposure}', 'true'::jsonb)",
    )
    .execute(&s.owner)
    .await
    .unwrap();
    // A data server that answers nothing: the backfill cannot read bars.
    let empty = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&empty)
        .await;
    run_scan(
        &s.worker,
        &s.cfg,
        Fake::new(true),
        Some(client(&empty)),
        before_open(DAY),
        false,
    )
    .await
    .unwrap();
    assert_eq!(s.scans().await, 1);
    let status: serde_json::Value =
        sqlx::query_scalar("SELECT source_status FROM desk.discovery_scan")
            .fetch_one(&s.owner)
            .await
            .unwrap();
    assert_eq!(
        status["calibrate"],
        "failed: daily calibration did not finish"
    );
    assert_eq!(s.count("SELECT count(*) FROM desk.calibration").await, 0);
}

// ---------------------------------------------------------------------------------------------
// Finding-edge 3.3: the spread fact from historical quote samples of the last five sessions.
// ---------------------------------------------------------------------------------------------

/// A Fake whose AAPL snapshot quote is wild.
fn wild() -> Arc<Fake> {
    let mut f = Fake::with(true, true, true, false);
    Arc::get_mut(&mut f).unwrap().wild = true;
    f
}

/// Historical quotes: one 2 bp-wide quote (1 bp half spread) at `start` for the `good` symbols,
/// an empty window for the rest.
struct Quotes(&'static [&'static str]);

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
        let quotes = if self.0.contains(&symbol.as_str()) {
            json!([{"t": start, "bp": 99.99, "bs": 1, "ap": 100.01, "as": 1, "c": ["R"]}])
        } else {
            json!([])
        };
        ResponseTemplate::new(200)
            .set_body_json(json!({"quotes": quotes, "symbol": symbol, "next_page_token": null}))
    }
}

async fn mock_quotes(server: &MockServer, good: &'static [&'static str]) {
    Mock::given(method("GET"))
        .and(path_regex(r"^/v2/stocks/[A-Z.]+/quotes$"))
        .respond_with(Quotes(good))
        .mount(server)
        .await;
}

async fn spread_status(s: &Setup) -> serde_json::Value {
    let status: serde_json::Value =
        sqlx::query_scalar("SELECT source_status FROM desk.discovery_scan")
            .fetch_one(&s.owner)
            .await
            .unwrap();
    status["spread"].clone()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn one_wild_snapshot_quote_no_longer_rejects_a_symbol_with_good_samples(owner: PgPool) {
    let s = setup(owner, 1, false).await;
    mock_quotes(&s.server, &["AAPL", "MSFT", "AAAA", "BBBB", "CCCC"]).await;
    let r = run_scan(&s.worker, &s.cfg, wild(), s.data(), before_open(DAY), false)
        .await
        .unwrap();
    assert_eq!(spread_status(&s).await, "samples");
    let aapl = r.candidates.iter().find(|c| c.symbol == "AAPL").unwrap();
    assert_ne!(aapl.reason_code.as_deref(), Some("SPREAD_WIDE"), "{aapl:?}");
    assert_eq!(s.universe().await, ["AAAA", "AAPL", "BBBB", "CCCC", "MSFT"]);
    // Three instants of the five sessions before 2026-11-25, per symbol, stored once.
    assert_eq!(
        s.count(
            "SELECT count(*) FROM desk.spread_sample WHERE symbol = 'AAPL' AND source = 'history'"
        )
        .await,
        15
    );
    assert_eq!(
        s.count(
            "SELECT count(*) FROM desk.spread_sample
              WHERE session_date NOT BETWEEN '2026-11-18' AND '2026-11-24'"
        )
        .await,
        0
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn too_few_samples_is_no_data(owner: PgPool) {
    let s = setup(owner, 1, false).await;
    mock_quotes(&s.server, &["AAPL", "MSFT"]).await;
    let r = run_scan(
        &s.worker,
        &s.cfg,
        Fake::new(true),
        s.data(),
        before_open(DAY),
        false,
    )
    .await
    .unwrap();
    assert_eq!(spread_status(&s).await, "samples");
    for sym in NEW {
        let row = r.candidates.iter().find(|c| c.symbol == sym).unwrap();
        assert_eq!(row.reason_code.as_deref(), Some("NO_DATA"), "{row:?}");
    }
    assert_eq!(s.universe().await, ["AAPL", "MSFT"]);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_refused_sampler_keeps_the_snapshot_rule(owner: PgPool) {
    let s = setup(owner, 1, false).await;
    Mock::given(method("GET"))
        .and(path_regex(r"^/v2/stocks/[A-Z.]+/quotes$"))
        .respond_with(ResponseTemplate::new(403).set_body_json(
            json!({"code": 42210000, "message": "subscription does not permit querying recent SIP data"}),
        ))
        .mount(&s.server)
        .await;
    let r = run_scan(&s.worker, &s.cfg, wild(), s.data(), before_open(DAY), false)
        .await
        .unwrap();
    assert_eq!(spread_status(&s).await, "snapshot");
    // Today's result: the wild snapshot quote rejects AAPL; the others pass on theirs.
    let aapl = r.candidates.iter().find(|c| c.symbol == "AAPL").unwrap();
    assert_eq!(aapl.reason_code.as_deref(), Some("SPREAD_WIDE"), "{aapl:?}");
    assert_eq!(s.universe().await, ["AAAA", "BBBB", "CCCC", "MSFT"]);
    assert_eq!(s.count("SELECT count(*) FROM desk.spread_sample").await, 0);
}

// 2026-12-04 intraday spread re-check: hourly slots 10:30..14:30 New York time, while open.
#[test]
fn the_recheck_slot_is_the_hourly_slot_started_within_the_last_hour_while_open() {
    use account_worker::discovery::recheck_slot;
    // 2026-12-04 is EST (UTC-5): 10:30 ET = 15:30Z, close 16:00 ET = 21:00Z.
    let close: DateTime<Utc> = "2026-12-04T21:00:00Z".parse().unwrap();
    let at = |s: &str| s.parse::<DateTime<Utc>>().unwrap();
    assert_eq!(
        recheck_slot(at("2026-12-04T15:29:00Z"), close),
        None,
        "before 10:30"
    );
    assert_eq!(recheck_slot(at("2026-12-04T15:30:00Z"), close), Some(630));
    assert_eq!(recheck_slot(at("2026-12-04T16:29:59Z"), close), Some(630));
    assert_eq!(recheck_slot(at("2026-12-04T16:30:00Z"), close), Some(690));
    assert_eq!(
        recheck_slot(at("2026-12-04T19:45:00Z"), close),
        Some(870),
        "14:45"
    );
    assert_eq!(
        recheck_slot(at("2026-12-04T20:30:00Z"), close),
        None,
        "15:30: no slot"
    );
    // An early close (13:00 ET = 18:00Z) ends the re-checks.
    let early: DateTime<Utc> = "2026-12-04T18:00:00Z".parse().unwrap();
    assert_eq!(recheck_slot(at("2026-12-04T18:10:00Z"), early), None);
}

/// Quote history for the re-check: AAA and D* trade 4 bp wide, BBB 60 bp, CCC's quotes fail.
struct Hour;

#[async_trait]
impl brokers::alpaca_quotes::QuoteHistory for Hour {
    async fn sample(
        &self,
        symbol: &str,
        at: DateTime<Utc>,
        _feed: &str,
    ) -> Result<Option<brokers::alpaca_quotes::QuoteSample>, BrokerError> {
        let half = match symbol {
            "CCC" => return Err(BrokerError::Unsupported("500".into())),
            "BBB" => dec!(30),
            _ => dec!(2),
        };
        Ok(Some(brokers::alpaca_quotes::QuoteSample {
            symbol: symbol.into(),
            at,
            half_spread_bp: Some(half),
            quotes: 5,
        }))
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_recheck_measures_ten_spread_wide_symbols_in_rank_order_and_skips_passed_ones(
    owner: PgPool,
) {
    use account_worker::discovery::run_recheck;
    use storage::discovery::{self as sd, CandidateRow, NewScan};
    let s = setup(owner, 1, false).await;
    let date = d("2026-12-04");
    let cand = |symbol: &str, rank: i32, reason: &str| CandidateRow {
        symbol: symbol.into(),
        name: None,
        origins: vec!["base".into()],
        rank,
        state: "skipped".into(),
        reason_code: Some(reason.into()),
        last_price: Some(dec!(50)),
        prev_dollar_volume: Some(dec!(90000000)),
        spread_bp: Some(dec!(46)),
        calibration_id: None,
        strategy_version_id: None,
        score_bp: None,
        ev_net: None,
        es95: None,
        lower_bound: None,
        valid_until: None,
    };
    // 12 SPREAD_WIDE (AAA, BBB, CCC, DDA..DDI) and one ILLIQUID; the last two wide ones miss the cap.
    let mut cands = vec![
        cand("AAA", 1, "SPREAD_WIDE"),
        cand("BBB", 2, "SPREAD_WIDE"),
        cand("CCC", 3, "SPREAD_WIDE"),
        cand("ILL", 4, "ILLIQUID"),
    ];
    for (i, sym) in [
        "DDA", "DDB", "DDC", "DDD", "DDE", "DDF", "DDG", "DDH", "DDI",
    ]
    .iter()
    .enumerate()
    {
        cands.push(cand(sym, 5 + i as i32, "SPREAD_WIDE"));
    }
    let mut t = storage::tx::scoped(&s.worker, s.cfg.tenant).await.unwrap();
    sd::record_scan(
        &mut t,
        s.cfg.connection,
        NewScan {
            session_date: date,
            policy_revision: 0,
            policy: DiscoveryPolicy::default(),
            source_status: Default::default(),
            considered: 13,
            passed_filter: 0,
            calibrated: 0,
            with_edge: 0,
            digest: "sha256:ignored".into(),
            finished_at: "2026-12-04T14:00:00Z".parse().unwrap(),
            candidates: cands,
        },
    )
    .await
    .unwrap();
    t.commit().await.unwrap();

    let now: DateTime<Utc> = "2026-12-04T15:35:00Z".parse().unwrap();
    let r = run_recheck(&s.worker, &s.cfg, &Hour, now, date, 630)
        .await
        .unwrap();
    assert_eq!(
        r,
        (10, 8),
        "AAA and DDA..DDG pass; BBB wide; CCC failed closed"
    );
    let rows: Vec<(String, Option<rust_decimal::Decimal>, i32, bool)> = sqlx::query_as(
        "SELECT symbol, spread_bp, samples, passed FROM desk.discovery_spread_recheck
         WHERE slot = 630 ORDER BY symbol",
    )
    .fetch_all(&s.owner)
    .await
    .unwrap();
    let get = |sym: &str| rows.iter().find(|r| r.0 == sym).cloned();
    assert_eq!(get("AAA"), Some(("AAA".into(), Some(dec!(4)), 12, true)));
    assert_eq!(get("BBB"), Some(("BBB".into(), Some(dec!(60)), 12, false)));
    assert_eq!(get("CCC"), Some(("CCC".into(), None, 0, false)));
    assert_eq!(get("ILL"), None, "only SPREAD_WIDE is re-checked");
    assert_eq!(get("DDH"), None, "the 10-symbol cap");

    // The next slot skips today's passes: BBB, CCC, DDH, DDI remain.
    let r = run_recheck(
        &s.worker,
        &s.cfg,
        &Hour,
        now + chrono::Duration::hours(1),
        date,
        690,
    )
    .await
    .unwrap();
    assert_eq!(r, (4, 2));
    // A slot already done is not measured again.
    let r = run_recheck(&s.worker, &s.cfg, &Hour, now, date, 630)
        .await
        .unwrap();
    assert_eq!(r, (0, 0));
}
