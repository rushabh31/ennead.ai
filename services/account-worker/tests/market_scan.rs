//! Calibration package I: the deterministic Market scan. Data is written straight into the market
//! tables as the worker role (no network); every call is a database call as `desk_worker`.
use account_worker::market_scan::{
    scan, scan_key, scan_review_key, ScanMode, ScanPort, ScanReport, StoragePort,
};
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

// Real desk C4 (design 5.6 and 7.5, D3 yes): the scan reads `discovery::mandate_symbols`, and a
// `review` mandate that follows the shortlist is scanned once per symbol and day.

impl Desk {
    async fn sql(&self, sql: &str) {
        sqlx::raw_sql(sql).execute(&self.owner).await.unwrap();
    }

    /// The seeded mandate follows the shortlist, holds no `allowed_symbols`, and today's scan on
    /// the connection lists `eligible` as eligible until the close.
    async fn follow_with(&self, eligible: &[&str]) {
        let (tenant, c, m) = (
            self.t.ids.tenant,
            self.connection().as_uuid(),
            self.t.ids.mandate.as_uuid(),
        );
        let scan = uuid::Uuid::new_v4();
        let policy = serde_json::to_string(&market::discovery::DiscoveryPolicy::default()).unwrap();
        self.sql(&format!(
            "UPDATE desk.mandate_version SET policy = jsonb_set(policy, '{{allowed_symbols}}', '[]');
             INSERT INTO desk.mandate_discovery (tenant_id, mandate_id, follow_discovery)
             VALUES ('{tenant}', '{m}', true);
             INSERT INTO desk.discovery_policy (tenant_id, connection_id, policy)
             VALUES ('{tenant}', '{c}', '{policy}');
             INSERT INTO desk.discovery_scan (tenant_id, scan_id, connection_id, session_date,
               policy_revision, policy, source_status, considered, passed_filter, calibrated,
               with_edge, digest, finished_at)
             VALUES ('{tenant}', '{scan}', '{c}', '2026-12-01', 1, '{policy}', '{{}}', 1, 1, 1, 1,
               'sha256:test', '2026-12-01T14:00:00Z');"
        ))
        .await;
        for (rank, symbol) in eligible.iter().enumerate() {
            self.sql(&format!(
                "INSERT INTO desk.discovery_candidate (tenant_id, scan_id, symbol, origins, rank,
                   state, strategy_version_id, valid_until)
                 VALUES ('{tenant}', '{scan}', '{symbol}', ARRAY['base'], {}, 'eligible',
                   'range-breakout@3', '2026-12-01T21:00:00Z')",
                rank + 1
            ))
            .await;
        }
    }
}

#[test]
fn the_review_key_has_no_bar() {
    let m = MandateId::new_v4();
    assert_eq!(
        scan_review_key(m, "AAPL", "2026-12-01"),
        format!("scan-review:{}:AAPL:2026-12-01", m.as_uuid())
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_following_automatic_mandate_is_asked_about_its_shortlist(pool: PgPool) {
    let d = desk(pool, &["AAPL", "MSFT"], "auto_paper").await;
    d.follow_with(&["MSFT"]).await;
    let port = Fake {
        qualify: true,
        ..Fake::default()
    };
    let report = run_scan(&d, ScanMode::Paper, &port).await;
    assert_eq!(*port.asked.lock().unwrap(), vec!["MSFT".to_string()]);
    assert_eq!(report.started.len(), 1, "{report:?}");
    assert!(report.started[0].starts_with("scan:"), "{report:?}");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_research_only_mandate_is_never_scanned_even_when_it_follows(pool: PgPool) {
    let d = desk(pool, &["AAPL"], "research_only").await;
    d.follow_with(&["AAPL"]).await;
    let port = Fake {
        qualify: true,
        ..Fake::default()
    };
    let report = run_scan(&d, ScanMode::Paper, &port).await;
    assert_eq!(report.skipped_mandates, 1);
    assert!(port.asked.lock().unwrap().is_empty());
}

/// D3: a following review mandate gets one approval-required proposal per symbol and day, keyed
/// without the bar; a later bar of the same day (after the first proposal is declined) starts
/// nothing. The real start runs as `desk_worker` with a test calibration.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_following_review_mandate_gets_one_pending_proposal_per_symbol_and_day(pool: PgPool) {
    let d = desk(pool, &["AAPL"], "review").await;
    d.follow_with(&["AAPL"]).await;
    let mut port = StoragePort::new(d.worker.clone(), strategies(), false);
    port.scoring = Arc::new(TestCalibration);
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
    assert_eq!(
        first.started,
        vec![scan_review_key(d.t.ids.mandate, "AAPL", "2026-12-01")]
    );
    let statuses: Vec<String> = sqlx::query_scalar("SELECT status FROM desk.decision")
        .fetch_all(&d.owner)
        .await
        .unwrap();
    assert_eq!(statuses, vec!["pending_approval".to_string()]);
    // The person declines; later bars of the same day propose nothing more.
    d.sql("UPDATE desk.workflow_run SET status = 'Declined'")
        .await;
    for minute in [1, 5, 30] {
        let at = now() + Duration::minutes(minute);
        let report = scan(
            &d.worker,
            d.t.ids.tenant,
            d.connection(),
            ScanMode::Paper,
            false,
            &port,
            at,
        )
        .await
        .unwrap();
        assert!(report.started.is_empty(), "{report:?}");
        // The mandate itself was not skipped: the day key, not a mandate-level rule, held it.
        assert_eq!(report.skipped_mandates, 0, "{report:?}");
    }
    assert_eq!(d.runs().await, 1);
}

/// rd_fix2: an abstained review run does not burn the day: a later bar proposes again under the
/// day key plus its bar; once that run is declined the day is taken.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_abstained_review_run_leaves_the_day_open_for_a_later_bar(pool: PgPool) {
    let d = desk(pool, &["AAPL"], "review").await;
    d.follow_with(&["AAPL"]).await;
    let mut port = StoragePort::new(d.worker.clone(), strategies(), false);
    port.scoring = Arc::new(TestCalibration);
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
    let day = scan_review_key(d.t.ids.mandate, "AAPL", "2026-12-01");
    let first = run_scan(&d, ScanMode::Paper, &port).await;
    assert_eq!(first.started, vec![day.clone()], "{first:?}");
    d.sql("UPDATE desk.workflow_run SET status = 'Abstained'")
        .await;
    // The fixture's data is fresh at `now` only; the retry key carries the bar either way.
    let at = now();
    let retry = scan(
        &d.worker,
        d.t.ids.tenant,
        d.connection(),
        ScanMode::Paper,
        false,
        &port,
        at,
    )
    .await
    .unwrap();
    assert!(retry.errors.is_empty(), "{retry:?}");
    assert_eq!(retry.started.len(), 1, "{retry:?}");
    assert!(
        retry.started[0].starts_with(&format!("{day}:")),
        "{retry:?}"
    );
    assert_eq!(d.runs().await, 2);
    // Declined: the day is taken, whichever key the run was under.
    d.sql(&format!(
        "UPDATE desk.workflow_run SET status = 'Declined' WHERE idempotency_key <> '{day}'"
    ))
    .await;
    let later = now() + Duration::minutes(30);
    let report = scan(
        &d.worker,
        d.t.ids.tenant,
        d.connection(),
        ScanMode::Paper,
        false,
        &port,
        later,
    )
    .await
    .unwrap();
    assert!(report.started.is_empty(), "{report:?}");
    assert_eq!(d.runs().await, 2);
}

/// A live review mandate that follows the shortlist is skipped under `paper`, and under
/// `paper+live` with the operator flag off; with both on it is no longer skipped by the mode.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_following_live_mandate_is_scanned_only_with_both_settings(pool: PgPool) {
    let d = desk(pool, &["AAPL"], "review").await;
    let (tenant, paper, live) = (d.t.ids.tenant, d.t.ids.mandate, d.t.ids.live_account);
    let mandate = uuid::Uuid::new_v4();
    d.sql(&format!(
        "INSERT INTO desk.mandate (tenant_id, mandate_id, account_id, environment,
           current_revision, active_revision)
         VALUES ('{tenant}', '{mandate}', '{live}', 'live', 1, 1);
         INSERT INTO desk.mandate_version (tenant_id, mandate_id, revision, status, name,
           capital_usd, planned_loss_usd, stress_limit_usd, daily_loss_usd,
           daily_model_budget_usd, authority, strategy_version_ids, policy, policy_digest)
         SELECT tenant_id, '{mandate}', 1, 'active', 'Live market', capital_usd,
           planned_loss_usd, stress_limit_usd, daily_loss_usd, daily_model_budget_usd,
           'review', strategy_version_ids, policy, policy_digest
           FROM desk.mandate_version WHERE mandate_id = '{paper}' AND revision = 1;
         INSERT INTO desk.mandate_discovery (tenant_id, mandate_id, follow_discovery)
         VALUES ('{tenant}', '{mandate}', true);"
    ))
    .await;
    let api = role_pool(&d.owner, "desk_api").await;
    storage::live_access::save_broker(
        &api,
        tenant,
        d.t.ids.user,
        storage::live_access::BrokerInput {
            broker: storage::live_access::LiveBroker::Alpaca,
            alias: "Main".into(),
            credential_ref: "vault:live-key".into(),
        },
        true,
        now(),
    )
    .await
    .unwrap();
    let c: uuid::Uuid = sqlx::query_scalar(&format!(
        "SELECT connection_id FROM desk.broker_connection
          WHERE account_id = '{live}' AND broker = 'alpaca'"
    ))
    .fetch_one(&d.owner)
    .await
    .unwrap();
    let c = domain::ids::ConnectionId::from_uuid(c);
    for (mode, flag, skipped) in [
        (ScanMode::Paper, false, 1),
        (ScanMode::Paper, true, 1),
        (ScanMode::PaperLive, false, 1),
        (ScanMode::PaperLive, true, 0),
    ] {
        let port = Fake {
            qualify: true,
            ..Fake::default()
        };
        let report = scan(&d.worker, tenant, c, mode, flag, &port, now())
            .await
            .unwrap();
        assert_eq!(
            report.skipped_mandates, skipped,
            "{mode:?} {flag}: {report:?}"
        );
        if skipped == 1 {
            assert!(port.asked.lock().unwrap().is_empty(), "{mode:?} {flag}");
        }
        assert!(report.started.is_empty(), "{mode:?} {flag}: {report:?}");
    }
}

// S1 (plan 2026-12-04): the selection funnel. A scan "no" is archived with its pair codes when
// its outcome changed; a started run writes its own row with `run_id` and every pair.

impl Desk {
    /// `(bar, qualified, reason_code, pairs, run_id is set)` of every funnel row, as `desk_worker`.
    async fn funnel(&self) -> Vec<(i32, bool, Option<String>, serde_json::Value, bool)> {
        let mut r = tx::scoped(&self.worker, self.t.ids.tenant).await.unwrap();
        sqlx::query_as(
            "SELECT bar, qualified, reason_code, pairs, run_id IS NOT NULL
               FROM desk.selection_funnel ORDER BY bar, recorded_at",
        )
        .fetch_all(&mut *r)
        .await
        .unwrap()
    }

    /// Closed bar `i` (a breakout above every earlier high) and a quote one second before `at`.
    async fn bar_and_quote(&self, symbol: &str, i: i64, at: DateTime<Utc>) {
        let px = dec!(189.50) + rust_decimal::Decimal::from(i - 29) * dec!(0.10);
        self.bar_at(symbol, i, at, px).await;
    }

    /// Closed bar `i` at `px` and a quote one second before `at`.
    async fn bar_at(&self, symbol: &str, i: i64, at: DateTime<Utc>, px: rust_decimal::Decimal) {
        let open: DateTime<Utc> = "2026-12-01T14:30:00Z".parse().unwrap();
        let start = open + Duration::minutes(i);
        let mut w = tx::scoped(&self.worker, self.t.ids.tenant).await.unwrap();
        md::record_bars(
            &mut w,
            self.connection(),
            &[MarketBar {
                symbol: symbol.into(),
                start,
                open: px - dec!(0.05),
                high: px + dec!(0.05),
                low: px - dec!(0.10),
                close: px,
                volume: dec!(1000),
                trade_count: Some(10),
                vwap: Some(px),
                received_at: start + Duration::minutes(1),
                feed: "iex".into(),
            }],
            at,
        )
        .await
        .unwrap();
        let ts = at - Duration::seconds(1);
        md::record_quotes(
            &mut w,
            self.connection(),
            &[MarketQuote {
                symbol: symbol.into(),
                bid: px - dec!(0.03),
                ask: px + dec!(0.04),
                bid_size: dec!(2),
                ask_size: dec!(3),
                venue_ts: ts,
                received_at: ts,
                feed: "iex".into(),
            }],
        )
        .await
        .unwrap();
        w.commit().await.unwrap();
    }
}

async fn scan_at(d: &Desk, port: &dyn ScanPort, at: DateTime<Utc>) -> ScanReport {
    let r = scan(
        &d.worker,
        d.t.ids.tenant,
        d.connection(),
        ScanMode::Paper,
        false,
        port,
        at,
    )
    .await
    .unwrap();
    assert!(r.errors.is_empty(), "{r:?}");
    r
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn market_scan_archives_a_no_only_when_its_codes_change(pool: PgPool) {
    let d = desk(pool, &["AAPL"], "auto_paper").await;
    // No stored calibration: every scored pair is NO_MODEL_SUPPORT, so the scan says no.
    let port = StoragePort::new(d.worker.clone(), strategies(), false);
    let first = scan_at(&d, &port, now()).await;
    assert!(first.started.is_empty());
    assert_eq!(first.archived, 1);
    let rows = d.funnel().await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    let (bar, qualified, reason, pairs, run) = &rows[0];
    assert_eq!((*bar, *qualified, *run), (29, false, false));
    assert!(reason.is_some());
    let pairs = pairs.as_array().unwrap();
    assert!(!pairs.is_empty());
    assert!(pairs
        .iter()
        .all(|p| p["strategy_version"].is_string() && p["code"].is_string()));
    // A repeated poll of the same bar: nothing.
    assert_eq!(scan_at(&d, &port, now()).await.archived, 0);
    // The same outcome on the next bar: nothing.
    let next = now() + Duration::minutes(1);
    d.bar_and_quote("AAPL", 30, next).await;
    assert_eq!(
        scan_at(&d, &port, next).await.archived,
        0,
        "{:?}",
        d.funnel().await
    );
    assert_eq!(d.funnel().await.len(), 1);
    // A changed code (a down bar ends the breakout, so its pairs no longer signal): a second
    // row. (A paper mandate is widened to every approved Market version, so editing its pinned
    // list would change no pair.)
    let later = next + Duration::minutes(1);
    d.bar_at("AAPL", 31, later, dec!(189.00)).await;
    assert_eq!(
        scan_at(&d, &port, later).await.archived,
        1,
        "{:?}",
        d.funnel().await
    );
    let rows = d.funnel().await;
    assert_eq!(rows.iter().map(|r| r.0).collect::<Vec<_>>(), [29, 31]);
    assert_ne!(rows[1].3, rows[0].3);
    // Measured volume (plan S1): one symbol scanned at every bar to the close of a 60-minute
    // window with an unchanged outcome adds no row.
    let mut at = later;
    for i in 32..92 {
        at += Duration::minutes(1);
        d.bar_and_quote("AAPL", i, at).await;
        scan_at(&d, &port, at).await;
    }
    let total = d.funnel().await.len();
    println!("S1 measured: {total} funnel rows for 63 scanned bars of one symbol");
    // Changes only, never one row per bar.
    assert!(total < 20, "{:?}", d.funnel().await);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn market_scan_started_run_row_carries_its_run_and_every_pair(pool: PgPool) {
    let d = desk(pool, &["AAPL"], "auto_paper").await;
    // The pairs a "no" sees, for comparison (the start below scores the same versions).
    let plain = StoragePort::new(d.worker.clone(), strategies(), false);
    let verdict = plain
        .verdict(d.t.ids.tenant, d.t.ids.mandate, "AAPL", now())
        .await
        .unwrap();
    assert!(!verdict.qualified);
    let mut port = StoragePort::new(d.worker.clone(), strategies(), false);
    port.scoring = Arc::new(TestCalibration);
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
    let report = scan_at(&d, &Always(&port), now()).await;
    assert_eq!(report.started.len(), 1, "{report:?}");
    let rows = d.funnel().await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    let (bar, qualified, reason, pairs, run) = &rows[0];
    assert!(*run && *qualified && reason.is_none());
    assert_eq!(*bar, 30, "the run's own bar");
    let versions = |v: &serde_json::Value| {
        v.as_array()
            .unwrap()
            .iter()
            .map(|p| p["strategy_version"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    let seen: Vec<String> = verdict
        .pairs
        .iter()
        .map(|p| p.strategy_version.clone())
        .collect();
    assert_eq!(versions(pairs), seen);
    let run_id: uuid::Uuid = sqlx::query_scalar("SELECT run_id FROM desk.selection_funnel")
        .fetch_one(&d.owner)
        .await
        .unwrap();
    let workflow: uuid::Uuid = sqlx::query_scalar("SELECT run_id FROM desk.workflow_run")
        .fetch_one(&d.owner)
        .await
        .unwrap();
    assert_eq!(run_id, workflow);
}
