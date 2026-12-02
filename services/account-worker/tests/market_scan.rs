//! Calibration package I: the deterministic Market scan. Data is written straight into the market
//! tables as the worker role (no network); every call is a database call as `desk_worker`.
use account_worker::market_scan::{scan, scan_key, ScanMode, ScanPort, ScanReport, StoragePort};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use domain::enums::Environment;
use domain::ids::{DecisionId, MandateId, RunId, TenantId};
use market::session::TradingSession;
use market::source::{MarketBar, MarketQuote};
use market::Universe;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use storage::market_data as md;
use storage::market_runs::{MarketRunStart, StartMarketRunInput};
use storage::scoring::{Calibration, ScoringSource};
use storage::testkit::{role_pool, seeded, SeededTenant};
use storage::{tx, StorageError};

fn now() -> DateTime<Utc> {
    "2026-12-01T15:00:00Z".parse().unwrap()
}

fn strategies() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../strategies")
}

struct Desk {
    owner: PgPool,
    worker: PgPool,
    t: SeededTenant,
}

impl Desk {
    fn connection(&self) -> domain::ids::ConnectionId {
        self.t.ids.connections[1]
    }

    async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(&self.owner)
            .await
            .unwrap()
    }

    async fn runs(&self) -> i64 {
        self.count("SELECT count(*) FROM desk.workflow_run").await
    }
}

async fn desk(owner: PgPool, symbols: &[&str], authority: &str) -> Desk {
    let t = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let worker = role_pool(&owner, "desk_worker").await;
    let c = t.ids.connections[1];
    let mut w = tx::scoped(&api, t.ids.tenant).await.unwrap();
    md::set_universe(
        &mut w,
        c,
        &Universe::new(symbols.iter().copied()).unwrap(),
        None,
    )
    .await
    .unwrap();
    w.commit().await.unwrap();
    let open: DateTime<Utc> = "2026-12-01T14:30:00Z".parse().unwrap();
    let mut w = tx::scoped(&worker, t.ids.tenant).await.unwrap();
    md::record_sessions(
        &mut w,
        c,
        &[TradingSession {
            date: "2026-12-01".parse().unwrap(),
            open_at: open,
            close_at: "2026-12-01T21:00:00Z".parse().unwrap(),
        }],
        now(),
    )
    .await
    .unwrap();
    for symbol in symbols {
        let ts = now() - Duration::seconds(1);
        md::record_quotes(
            &mut w,
            c,
            &[MarketQuote {
                symbol: (*symbol).into(),
                bid: dec!(189.30),
                ask: dec!(189.37),
                bid_size: dec!(2),
                ask_size: dec!(3),
                venue_ts: ts,
                received_at: ts,
                feed: "iex".into(),
            }],
        )
        .await
        .unwrap();
        let bars: Vec<MarketBar> = (0..30)
            .map(|i| {
                let start = open + Duration::minutes(i);
                let px = dec!(189.00) + rust_decimal::Decimal::from(i) * dec!(0.01);
                // Minute 29 breaks out above the previous highs (range-breakout@3 signals).
                let (close, high) = if i == 29 {
                    (dec!(189.50), dec!(189.55))
                } else {
                    (px, px + dec!(0.05))
                };
                MarketBar {
                    symbol: (*symbol).into(),
                    start,
                    open: px,
                    high,
                    low: px - dec!(0.05),
                    close,
                    volume: dec!(1000),
                    trade_count: Some(10),
                    vwap: Some(px),
                    received_at: start + Duration::minutes(1),
                    feed: "iex".into(),
                }
            })
            .collect();
        md::record_bars(&mut w, c, &bars, now()).await.unwrap();
    }
    w.commit().await.unwrap();
    sqlx::query(
        "UPDATE desk.broker_connection SET support_status = 'withdrawn' WHERE broker = 'simulator'",
    )
    .execute(&owner)
    .await
    .unwrap();
    let list = symbols
        .iter()
        .map(|s| format!("\"{s}\""))
        .collect::<Vec<_>>()
        .join(",");
    sqlx::query(&format!(
        "UPDATE desk.mandate_version SET authority = '{authority}',
           strategy_version_ids = ARRAY['event-continuation@4','range-breakout@3','trend-following@5'],
           policy = jsonb_set(policy, '{{allowed_symbols}}', '[{}]')",
        list.replace('\'', "")
    ))
    .execute(&owner)
    .await
    .unwrap();
    Desk { owner, worker, t }
}

/// TEST-ONLY calibration (the real loader is package C1's).
struct TestCalibration;

impl ScoringSource for TestCalibration {
    fn label(&self) -> &str {
        "TEST-ONLY calibration"
    }

    fn calibration(&self, _: &str, version: &str) -> Option<Calibration> {
        (version == "range-breakout@3").then_some(Calibration {
            ev_net: Some(dec!(12.00)),
            lower_bound: Some(dec!(3.00)),
            es95: Some(dec!(20.00)),
            model_support: true,
            capacity_ok: true,
            stress_ok: true,
            lambda: dec!(0.10),
            reserved_capital: dec!(1000),
        })
    }
}

/// Records every call; `qualify` and `abstain` decide the answers. Nothing is written.
#[derive(Default)]
struct Fake {
    qualify: bool,
    abstain: Vec<String>,
    asked: Mutex<Vec<String>>,
    started: Mutex<Vec<String>>,
}

#[async_trait]
impl ScanPort for Fake {
    async fn would_qualify(
        &self,
        _: TenantId,
        _: MandateId,
        symbol: &str,
        _: DateTime<Utc>,
    ) -> Result<bool, StorageError> {
        self.asked.lock().unwrap().push(symbol.into());
        Ok(self.qualify)
    }

    async fn start(
        &self,
        _: TenantId,
        input: StartMarketRunInput,
        _: DateTime<Utc>,
    ) -> Result<MarketRunStart, StorageError> {
        self.started.lock().unwrap().push(input.symbol.clone());
        assert_eq!(input.trigger, "scan");
        let decision_id = (!self.abstain.contains(&input.symbol)).then(DecisionId::new_v4);
        Ok(MarketRunStart {
            run_id: RunId::new_v4(),
            display_id: "run-fake".into(),
            status: "x".into(),
            reason_code: None,
            reason: None,
            scoring_source: "no calibration".into(),
            snapshot_id: "s".into(),
            environment: Environment::Paper,
            decision_id,
        })
    }
}

async fn run_scan(d: &Desk, mode: ScanMode, port: &dyn ScanPort) -> ScanReport {
    scan(
        &d.worker,
        d.t.ids.tenant,
        d.connection(),
        mode,
        false,
        port,
        now(),
    )
    .await
    .unwrap()
}

#[test]
fn the_scan_is_off_unless_the_setting_names_it() {
    assert_eq!(ScanMode::parse(None), ScanMode::Off);
    for v in ["", "off", "on", "true", "PAPER", "paper,live", "live"] {
        assert_eq!(ScanMode::parse(Some(v)), ScanMode::Off, "{v:?}");
    }
    assert_eq!(ScanMode::parse(Some("paper")), ScanMode::Paper);
    assert_eq!(ScanMode::parse(Some("paper+live")), ScanMode::PaperLive);
}

#[test]
fn a_live_mandate_is_scanned_only_with_both_settings() {
    use Environment::{Live, Paper};
    for flag in [false, true] {
        assert!(!ScanMode::Off.scans(Paper, flag));
        assert!(!ScanMode::Off.scans(Live, flag));
        assert!(ScanMode::Paper.scans(Paper, flag));
        assert!(ScanMode::PaperLive.scans(Paper, flag));
        // `paper` never scans a live mandate, whatever the operator flag says.
        assert!(!ScanMode::Paper.scans(Live, flag));
    }
    // `paper+live` without DESK_LIVE_TRADING scans no live mandate; with it, it does.
    assert!(!ScanMode::PaperLive.scans(Live, false));
    assert!(ScanMode::PaperLive.scans(Live, true));
}

#[test]
fn the_key_is_per_mandate_symbol_session_and_bar() {
    let m = MandateId::new_v4();
    assert_eq!(
        scan_key(m, "AAPL", "2026-12-01", 29),
        format!("scan:{}:AAPL:2026-12-01:29", m.as_uuid())
    );
    assert_ne!(
        scan_key(m, "AAPL", "2026-12-01", 29),
        scan_key(m, "AAPL", "2026-12-01", 30)
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn off_does_nothing_and_asks_nothing(pool: PgPool) {
    let d = desk(pool, &["AAPL"], "auto_paper").await;
    let port = Fake {
        qualify: true,
        ..Fake::default()
    };
    let report = run_scan(&d, ScanMode::Off, &port).await;
    assert_eq!(report, ScanReport::default());
    assert!(port.asked.lock().unwrap().is_empty());
    assert_eq!(d.runs().await, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_mandate_that_is_not_automatic_is_never_evaluated(pool: PgPool) {
    let d = desk(pool, &["AAPL"], "review").await;
    let port = Fake {
        qualify: true,
        ..Fake::default()
    };
    let report = run_scan(&d, ScanMode::Paper, &port).await;
    assert_eq!(report.skipped_mandates, 1);
    assert!(port.asked.lock().unwrap().is_empty());
    assert_eq!(d.runs().await, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_paused_mandate_is_never_evaluated(pool: PgPool) {
    let d = desk(pool, &["AAPL"], "auto_paper").await;
    sqlx::query("UPDATE desk.mandate SET paused = true")
        .execute(&d.owner)
        .await
        .unwrap();
    let port = Fake {
        qualify: true,
        ..Fake::default()
    };
    let report = run_scan(&d, ScanMode::Paper, &port).await;
    assert_eq!(report.evaluated, 0);
    assert!(port.asked.lock().unwrap().is_empty());
}

/// LS2-6: a mandate whose run has not reached a terminal status is skipped, even before the run
/// has placed any order; a terminal run does not hold the mandate.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_mandate_with_a_run_in_flight_is_never_evaluated(pool: PgPool) {
    let d = desk(pool, &["AAPL"], "auto_paper").await;
    let insert = |status: &'static str| {
        let (owner, tenant, account, mandate) = (
            d.owner.clone(),
            d.t.ids.tenant,
            d.t.ids.paper_account,
            d.t.ids.mandate,
        );
        async move {
            sqlx::query("DELETE FROM desk.workflow_run WHERE idempotency_key = 'in-flight'")
                .execute(&owner)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id,
                   environment, mandate_id, mandate_revision, variant, fixture, trigger, status,
                   profile_pins, idempotency_key, request_hash, created_at)
                 VALUES ($1, gen_random_uuid(), 'R-3026', $2, 'paper', $3, 1, 'full_team',
                   'earnings-session', 'test', $4, '[]', 'in-flight', 'h', now())",
            )
            .bind(tenant.as_uuid())
            .bind(account.as_uuid())
            .bind(mandate.as_uuid())
            .bind(status)
            .execute(&owner)
            .await
            .unwrap();
        }
    };
    for status in ["Researching", "Review ready"] {
        insert(status).await;
        let port = Fake {
            qualify: true,
            ..Fake::default()
        };
        let report = run_scan(&d, ScanMode::Paper, &port).await;
        assert_eq!(report.skipped_mandates, 1, "{status}");
        assert_eq!(report.evaluated, 0, "{status}");
        assert!(port.asked.lock().unwrap().is_empty(), "{status}");
    }
    insert("Closed").await;
    let port = Fake {
        qualify: false,
        ..Fake::default()
    };
    let report = run_scan(&d, ScanMode::Paper, &port).await;
    assert_eq!(report.skipped_mandates, 0);
    assert_eq!(*port.asked.lock().unwrap(), ["AAPL"]);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_bar_without_a_signal_writes_nothing(pool: PgPool) {
    let d = desk(pool, &["AAPL", "MSFT"], "auto_paper").await;
    let port = Fake {
        qualify: false,
        ..Fake::default()
    };
    let report = run_scan(&d, ScanMode::Paper, &port).await;
    // Both symbols are looked at, in sorted order, and no start is attempted.
    assert_eq!(*port.asked.lock().unwrap(), ["AAPL", "MSFT"]);
    assert_eq!(report.evaluated, 2);
    assert!(report.started.is_empty());
    assert!(port.started.lock().unwrap().is_empty());
    assert_eq!(d.runs().await, 0);
    let rows = d
        .count(
            "SELECT (SELECT count(*) FROM desk.decision) + (SELECT count(*) FROM desk.trace_event)",
        )
        .await;
    assert_eq!(rows, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_next_symbol_is_tried_only_if_the_first_start_abstained(pool: PgPool) {
    let d = desk(pool, &["AAPL", "MSFT", "NVDA"], "auto_paper").await;
    let port = Fake {
        qualify: true,
        abstain: vec!["AAPL".into()],
        ..Fake::default()
    };
    let report = run_scan(&d, ScanMode::Paper, &port).await;
    // AAPL abstained, MSFT started, NVDA is never reached: one start per mandate per bar.
    assert_eq!(*port.started.lock().unwrap(), ["AAPL", "MSFT"]);
    assert_eq!(*port.asked.lock().unwrap(), ["AAPL", "MSFT"]);
    assert_eq!(report.started.len(), 1);
    assert!(report.started[0].starts_with("scan:"));
    assert!(report.started[0].ends_with(":MSFT:2026-12-01:29"));
}

/// The real start, as `desk_worker`, with an injected test calibration (the stored loader is C1):
/// one run per mandate and bar, and a second scan of the same bar starts nothing.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn one_run_per_mandate_symbol_and_bar_as_the_worker_role(pool: PgPool) {
    let d = desk(pool, &["AAPL"], "auto_paper").await;
    let mut port = StoragePort::new(d.worker.clone(), strategies(), false);
    port.scoring = Arc::new(TestCalibration);
    // The dry check is C2's (`would_qualify`); the real start is what this proves.
    struct Always<'a>(&'a StoragePort);
    #[async_trait]
    impl ScanPort for Always<'_> {
        async fn would_qualify(
            &self,
            _: TenantId,
            _: MandateId,
            _: &str,
            _: DateTime<Utc>,
        ) -> Result<bool, StorageError> {
            Ok(true)
        }

        async fn start(
            &self,
            tenant: TenantId,
            input: StartMarketRunInput,
            at: DateTime<Utc>,
        ) -> Result<MarketRunStart, StorageError> {
            self.0.start(tenant, input, at).await
        }
    }
    let port = Always(&port);
    let first = run_scan(&d, ScanMode::Paper, &port).await;
    assert!(first.errors.is_empty(), "{first:?}");
    assert_eq!(first.started.len(), 1, "{first:?}");
    assert_eq!(d.runs().await, 1);
    let trigger: String = sqlx::query_scalar("SELECT trigger FROM desk.workflow_run")
        .fetch_one(&d.owner)
        .await
        .unwrap();
    assert_eq!(trigger, "scan");
    // The same bar again: the mandate now has an outstanding run, so nothing is started.
    let second = run_scan(&d, ScanMode::Paper, &port).await;
    assert!(second.started.is_empty(), "{second:?}");
    assert_eq!(d.runs().await, 1);
}
