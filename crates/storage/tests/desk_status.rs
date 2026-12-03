//! Real desk C2: the desk status read (design 6.1). The stage priority is a pure function tested
//! branch by branch; the read runs as `desk_api` inside a READ ONLY snapshot (so it can write
//! nothing), with rows seeded by their owning roles (discovery rows as `desk_worker`).
use chrono::{DateTime, Duration, NaiveDate, Utc};
use domain::enums::{Environment, FixtureId, PaceMode, RunVariant};
use domain::ids::{AccountId, ConnectionId, TenantId};
use domain::time::SystemClock;
use market::session::TradingSession;
use sqlx::PgPool;
use std::path::PathBuf;
use storage::desk_status::{self as ds, DeskStatus, Stage, StageInputs};
use storage::market_data::{self as md, FeedKind};
use storage::research::{self, StartRunInput};
use storage::testkit::{role_pool, second_tenant, seeded, SeededTenant};
use storage::{tx, StorageError};
use uuid::Uuid;

// ---------------------------------------------------------------------------------------------
// stage(): every branch and every priority tie
// ---------------------------------------------------------------------------------------------

/// A real desk at its quietest: data flowing, session open, today's scan watching something.
fn base() -> StageInputs {
    StageInputs {
        session_open: true,
        scan_today: true,
        discovery_enabled: true,
        watching: true,
        with_edge: 2,
        ..StageInputs::default()
    }
}

fn with(f: impl FnOnce(&mut StageInputs)) -> (Stage, Option<&'static str>) {
    let mut i = base();
    f(&mut i);
    ds::stage(&i)
}

#[test]
fn stage_watching_when_the_scan_can_start_a_run() {
    assert_eq!(with(|_| {}), (Stage::Watching, None));
}

#[test]
fn stage_watching_carries_manual_start_or_the_live_reason() {
    assert_eq!(
        with(|i| i.start_reason = Some("MANUAL_START")),
        (Stage::Watching, Some("MANUAL_START"))
    );
    assert_eq!(
        with(|i| i.start_reason = Some("EXITS_ONLY")),
        (Stage::Watching, Some("EXITS_ONLY"))
    );
}

#[test]
fn stage_paused_outranks_everything() {
    let s = with(|i| {
        i.paused = true;
        i.limit_reason = Some("DAILY_LOSS_LATCHED");
        i.run_stage = Some(Stage::InPosition);
        i.setup = Some("INGEST_OFF");
        i.scanning = true;
    });
    assert_eq!(s, (Stage::Paused, Some("ACCOUNT_PAUSED")));
}

#[test]
fn stage_limit_reached_outranks_a_run() {
    let s = with(|i| {
        i.limit_reason = Some("DAILY_LOSS_LATCHED");
        i.run_stage = Some(Stage::InPosition);
    });
    assert_eq!(s, (Stage::LimitReached, Some("DAILY_LOSS_LATCHED")));
}

#[test]
fn stage_a_run_outranks_setup_scanning_and_market_closed() {
    for run in [
        Stage::Researching,
        Stage::ProposalReady,
        Stage::OrderSent,
        Stage::InPosition,
    ] {
        let s = with(|i| {
            i.run_stage = Some(run);
            i.setup = Some("INGEST_OFF");
            i.scanning = true;
            i.session_open = false;
        });
        assert_eq!(s, (run, None));
    }
}

#[test]
fn stage_setup_needed_outranks_scanning() {
    let s = with(|i| {
        i.setup = Some("NO_DATA_CONNECTION");
        i.scanning = true;
    });
    assert_eq!(s, (Stage::SetupNeeded, Some("NO_DATA_CONNECTION")));
}

#[test]
fn stage_scanning_outranks_calibrating_and_market_closed() {
    let s = with(|i| {
        i.scanning = true;
        i.calibrating = true;
        i.session_open = false;
    });
    assert_eq!(s, (Stage::Scanning, None));
}

#[test]
fn stage_calibrating_outranks_market_closed_and_feed_down() {
    let s = with(|i| {
        i.calibrating = true;
        i.session_open = false;
    });
    assert_eq!(s, (Stage::Calibrating, None));
    let s = with(|i| {
        i.calibrating = true;
        i.feed_down = true;
    });
    assert_eq!(s, (Stage::Calibrating, None));
}

#[test]
fn stage_feed_down_only_while_the_session_is_open() {
    assert_eq!(with(|i| i.feed_down = true), (Stage::FeedDown, None));
    let s = with(|i| {
        i.feed_down = true;
        i.session_open = false;
    });
    assert_eq!(s, (Stage::MarketClosed, None));
}

#[test]
fn stage_market_closed_outranks_scan_pending() {
    let s = with(|i| {
        i.session_open = false;
        i.scan_today = false;
    });
    assert_eq!(s, (Stage::MarketClosed, None));
}

#[test]
fn stage_scan_pending_without_todays_scan() {
    let s = with(|i| {
        i.scan_today = false;
        i.watching = false;
    });
    assert_eq!(s, (Stage::ScanPending, None));
}

#[test]
fn stage_discovery_off_without_a_scan_watches_the_owners_symbols() {
    let s = with(|i| {
        i.scan_today = false;
        i.discovery_enabled = false;
        i.watching = false;
        i.start_reason = Some("MANUAL_START");
    });
    assert_eq!(s, (Stage::Watching, Some("MANUAL_START")));
    let s = with(|i| {
        i.scan_today = false;
        i.discovery_enabled = false;
        i.watching = false;
        i.closed_today = true;
    });
    assert_eq!(s, (Stage::Closed, None));
}

#[test]
fn stage_no_edge_when_nothing_is_watched() {
    let s = with(|i| {
        i.watching = false;
        i.with_edge = 0;
    });
    assert_eq!(s, (Stage::NoEdge, None));
    // Pairs showed an edge but no mandate follows them.
    assert_eq!(
        with(|i| i.watching = false),
        (Stage::NoEdge, Some("NO_FOLLOWING_MANDATE"))
    );
}

#[test]
fn stage_closed_today_outranks_watching_and_no_edge() {
    // C2 lead ruling: a run that closed today stays CLOSED for the rest of the session day; while
    // candidates are still watched the detail says so.
    assert_eq!(
        with(|i| i.closed_today = true),
        (Stage::Closed, Some("STILL_WATCHING"))
    );
    assert_eq!(
        with(|i| {
            i.closed_today = true;
            i.start_reason = Some("MANUAL_START");
        }),
        (Stage::Closed, Some("STILL_WATCHING"))
    );
    // Ruling: ahead of MARKET_CLOSED for the same session date (the evening keeps the receipt)...
    assert_eq!(
        with(|i| {
            i.closed_today = true;
            i.session_open = false;
            i.watching = false;
        }),
        (Stage::Closed, None)
    );
    // ...but not ahead of a run in flight or the feed going down in session.
    assert_eq!(
        with(|i| {
            i.closed_today = true;
            i.run_stage = Some(Stage::Researching);
        }),
        (Stage::Researching, None)
    );
    assert_eq!(
        with(|i| {
            i.closed_today = true;
            i.feed_down = true;
        }),
        (Stage::FeedDown, None)
    );
    let s = with(|i| {
        i.watching = false;
        i.closed_today = true;
    });
    assert_eq!(s, (Stage::Closed, None));
}

#[test]
fn stage_no_symbols_yet_is_a_pending_scan_not_setup() {
    let s = with(|i| {
        i.setup = Some("NO_SYMBOLS_YET");
        i.scan_today = false;
        i.watching = false;
    });
    assert_eq!(s, (Stage::ScanPending, Some("NO_SYMBOLS_YET")));
    // A running scan still shows itself.
    let s = with(|i| {
        i.setup = Some("NO_SYMBOLS_YET");
        i.scanning = true;
    });
    assert_eq!(s, (Stage::Scanning, None));
}

#[test]
fn stage_live_no_edge_says_why_followed_candidates_are_not_watched() {
    for code in ["LIVE_LOCKED", "NEEDS_APPROVAL"] {
        let s = with(|i| {
            i.watching = false;
            i.watch_blocked = Some(code);
        });
        assert_eq!(s, (Stage::NoEdge, Some(code)));
    }
}

#[test]
fn stage_demo_never_needs_setup_and_waits_for_a_scan() {
    let s = with(|i| {
        i.demo = true;
        i.setup = Some("INGEST_OFF");
        i.session_open = false;
        i.scan_today = false;
    });
    assert_eq!(s, (Stage::ScanPending, Some("DEMO_WORKSPACE")));
    // A demo run still shows its own stage.
    let s = with(|i| {
        i.demo = true;
        i.setup = Some("INGEST_OFF");
        i.run_stage = Some(Stage::Researching);
    });
    assert_eq!(s, (Stage::Researching, None));
}

// ---------------------------------------------------------------------------------------------
// the read, against the database
// ---------------------------------------------------------------------------------------------

/// Tuesday 2026-12-01, 10:00 New York: inside the session below.
fn now() -> DateTime<Utc> {
    "2026-12-01T15:00:00Z".parse().unwrap()
}

fn today() -> NaiveDate {
    "2026-12-01".parse().unwrap()
}

fn repo(dir: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(dir)
}

struct W {
    owner: PgPool,
    api: PgPool,
    worker: PgPool,
    t: SeededTenant,
}

impl W {
    async fn new(owner: PgPool) -> W {
        let t = seeded(&owner).await;
        W {
            api: role_pool(&owner, "desk_api").await,
            worker: role_pool(&owner, "desk_worker").await,
            owner,
            t,
        }
    }

    fn tenant(&self) -> TenantId {
        self.t.ids.tenant
    }

    fn alpaca(&self) -> ConnectionId {
        self.t.ids.connections[1]
    }

    async fn read_as(
        &self,
        tenant: TenantId,
        account: AccountId,
        live_flag: bool,
    ) -> Result<DeskStatus, StorageError> {
        // READ ONLY: any write inside the read fails the transaction.
        let mut t = tx::scoped_snapshot(&self.api, tenant).await.unwrap();
        let out = ds::read(&mut t, account, Environment::Paper, now(), live_flag).await;
        t.commit().await.unwrap();
        out
    }

    async fn read(&self) -> DeskStatus {
        self.read_as(self.tenant(), self.t.ids.paper_account, false)
            .await
            .expect("desk status")
    }

    async fn owner_sql(&self, sql: &str) {
        sqlx::query(sql).execute(&self.owner).await.unwrap();
    }

    async fn worker_sql(&self, sql: &str) {
        let mut t = tx::scoped(&self.worker, self.tenant()).await.unwrap();
        sqlx::query(sql).execute(&mut *t).await.unwrap();
        t.commit().await.unwrap();
    }

    async fn real(&self) {
        self.owner_sql(&format!(
            "UPDATE desk.tenant SET workspace_kind = 'real' WHERE tenant_id = '{}'",
            self.tenant()
        ))
        .await;
    }

    /// Today's session and a feed that just answered, written as the worker.
    async fn data(&self) {
        let mut t = tx::scoped(&self.worker, self.tenant()).await.unwrap();
        let open = "2026-12-01T14:30:00Z".parse().unwrap();
        let session = TradingSession {
            date: today(),
            open_at: open,
            close_at: "2026-12-01T21:00:00Z".parse().unwrap(),
        };
        md::record_sessions(&mut t, self.alpaca(), &[session], open)
            .await
            .unwrap();
        for kind in [FeedKind::Quotes, FeedKind::Bars] {
            md::record_feed_attempt(
                &mut t,
                self.alpaca(),
                kind,
                now() - Duration::seconds(5),
                None,
            )
            .await
            .unwrap();
        }
        t.commit().await.unwrap();
    }

    async fn state(&self, phase: &str, scan_mode: &str, seen: DateTime<Utc>) {
        self.worker_sql(&format!(
            "INSERT INTO desk.discovery_state (tenant_id, connection_id, session_date, phase, total,
               done, phase_started_at, scan_mode, live_mode, seen_at)
             VALUES ('{}', '{}', '2026-12-01', '{phase}', 20, 7, '{seen}', '{scan_mode}', 'enabled',
                     '{seen}')
             ON CONFLICT (tenant_id, connection_id) DO UPDATE SET phase = EXCLUDED.phase,
               scan_mode = EXCLUDED.scan_mode, seen_at = EXCLUDED.seen_at",
            self.tenant(),
            self.alpaca().as_uuid(),
        ))
        .await;
    }

    /// Today's scan; `eligible` symbols carry `range-breakout@3`.
    async fn scan(&self, eligible: &[&str], with_edge: i32) {
        let scan = Uuid::new_v4();
        self.worker_sql(&format!(
            "INSERT INTO desk.discovery_scan (tenant_id, scan_id, connection_id, session_date,
               policy_revision, policy, source_status, considered, passed_filter, calibrated,
               with_edge, digest, finished_at)
             VALUES ('{}', '{scan}', '{}', '2026-12-01', 0, '{{}}', '{{\"base\":\"ok\"}}', 45, 20,
                     20, {with_edge}, 'sha256:test', '2026-12-01T13:00:00Z')",
            self.tenant(),
            self.alpaca().as_uuid(),
        ))
        .await;
        for (n, symbol) in eligible.iter().enumerate() {
            self.worker_sql(&format!(
                "INSERT INTO desk.discovery_candidate (tenant_id, scan_id, symbol, origins, rank,
                   state, strategy_version_id, score_bp, valid_until)
                 VALUES ('{}', '{scan}', '{symbol}', '{{base}}', {}, 'eligible', 'range-breakout@3',
                         6.4, '2026-12-08T21:00:00Z')",
                self.tenant(),
                n + 1,
            ))
            .await;
        }
        // The worker's sync lists the shortlist in the connection universe.
        let mut t = tx::scoped(&self.worker, self.tenant()).await.unwrap();
        let watch: Vec<String> = eligible.iter().map(|s| s.to_string()).collect();
        storage::discovery::sync_discovery_universe(&mut t, self.alpaca(), &watch, now())
            .await
            .unwrap();
        t.commit().await.unwrap();
    }

    async fn follow(&self) {
        let mut t = tx::scoped(&self.api, self.tenant()).await.unwrap();
        sqlx::query(
            "INSERT INTO desk.mandate_discovery (tenant_id, mandate_id, follow_discovery)
             VALUES (desk.current_tenant(), $1, true)
             ON CONFLICT (tenant_id, mandate_id) DO UPDATE SET follow_discovery = true",
        )
        .bind(self.t.ids.mandate.as_uuid())
        .execute(&mut *t)
        .await
        .unwrap();
        t.commit().await.unwrap();
    }

    async fn run(&self, key: &str) -> Uuid {
        research::start_run(
            &self.api,
            self.tenant(),
            &repo("fixtures"),
            &repo("strategies"),
            StartRunInput {
                mandate_id: self.t.ids.mandate,
                fixture: FixtureId::EarningsSession,
                variant: RunVariant::FullTeam,
                pace_mode: PaceMode::Seed,
                trigger: "manual".into(),
                seed: 42,
                idempotency_key: key.into(),
                request_hash: key.into(),
                evaluation: None,
            },
            &SystemClock,
        )
        .await
        .expect("run")
        .run_id
        .as_uuid()
    }

    /// A real desk with data, today's scan and a following mandate, scanned in paper mode.
    async fn watching(&self) {
        self.real().await;
        self.data().await;
        self.follow().await;
        self.state("done", "paper", now() - Duration::seconds(30))
            .await;
        self.scan(&["AAPL", "MSFT"], 2).await;
    }
}

fn stage(s: &DeskStatus) -> (Stage, Option<&str>) {
    (s.stage, s.stage_reason.as_deref())
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_real_desk_without_ingest_needs_setup(owner: PgPool) {
    let w = W::new(owner).await;
    w.real().await;
    let s = w.read().await;
    assert_eq!(s.workspace_kind.as_str(), "real");
    // An empty universe and no feed row: a fresh install waiting for the crew, not "ingest off".
    assert_eq!(stage(&s), (Stage::ScanPending, Some("NO_SYMBOLS_YET")));
    assert_eq!(s.feed.state, "off");
    assert!(s.lifecycle.is_none());
    // With owner symbols and still no feed row, ingest is off.
    let mut t = tx::scoped(&w.api, w.tenant()).await.unwrap();
    md::set_universe(
        &mut t,
        w.alpaca(),
        &market::Universe::new(["AAPL"]).unwrap(),
        None,
    )
    .await
    .unwrap();
    t.commit().await.unwrap();
    assert_eq!(
        stage(&w.read().await),
        (Stage::SetupNeeded, Some("INGEST_OFF"))
    );
}

/// Fable B1: on a fresh install only the calendar is polled (empty universe); in session that
/// is neither `stale` nor INGEST_OFF.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_calendar_only_feed_in_session_is_ok(owner: PgPool) {
    let w = W::new(owner).await;
    w.real().await;
    let mut t = tx::scoped(&w.worker, w.tenant()).await.unwrap();
    let session = TradingSession {
        date: today(),
        open_at: "2026-12-01T14:30:00Z".parse().unwrap(),
        close_at: "2026-12-01T21:00:00Z".parse().unwrap(),
    };
    md::record_sessions(&mut t, w.alpaca(), &[session], now())
        .await
        .unwrap();
    md::record_feed_attempt(&mut t, w.alpaca(), FeedKind::Calendar, now(), None)
        .await
        .unwrap();
    t.commit().await.unwrap();
    let s = w.read().await;
    assert_eq!(s.market.session, "open");
    assert_eq!(s.feed.state, "ok");
    assert_eq!(stage(&s), (Stage::ScanPending, None));
    // A price feed that was tried and never answered is still stale.
    let mut t = tx::scoped(&w.worker, w.tenant()).await.unwrap();
    md::record_feed_attempt(&mut t, w.alpaca(), FeedKind::Quotes, now(), Some("503"))
        .await
        .unwrap();
    t.commit().await.unwrap();
    assert_eq!(w.read().await.feed.state, "stale");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_real_desk_without_an_alpaca_connection_needs_one(owner: PgPool) {
    let w = W::new(owner).await;
    w.real().await;
    w.owner_sql(&format!(
        "UPDATE desk.broker_connection SET support_status = 'withdrawn' WHERE connection_id = '{}'",
        w.alpaca().as_uuid()
    ))
    .await;
    let s = w.read().await;
    assert_eq!(stage(&s), (Stage::SetupNeeded, Some("NO_DATA_CONNECTION")));
    assert_eq!(s.market.session, "closed");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn feed_failures_in_session_are_feed_down(owner: PgPool) {
    let w = W::new(owner).await;
    w.real().await;
    w.data().await;
    let mut t = tx::scoped(&w.worker, w.tenant()).await.unwrap();
    for _ in 0..3 {
        md::record_feed_attempt(&mut t, w.alpaca(), FeedKind::Quotes, now(), Some("503"))
            .await
            .unwrap();
    }
    t.commit().await.unwrap();
    let s = w.read().await;
    assert_eq!(stage(&s), (Stage::FeedDown, None));
    assert_eq!(s.feed.state, "down");
    assert_eq!(s.market.session, "open");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_old_success_in_session_is_stale_but_not_a_stage(owner: PgPool) {
    let w = W::new(owner).await;
    w.real().await;
    w.data().await;
    let mut t = tx::scoped(&w.worker, w.tenant()).await.unwrap();
    for kind in [FeedKind::Quotes, FeedKind::Bars] {
        md::record_feed_attempt(
            &mut t,
            w.alpaca(),
            kind,
            now() - Duration::minutes(10),
            None,
        )
        .await
        .unwrap();
    }
    t.commit().await.unwrap();
    // A later poll that read old data moves `last_success_at` back: ten minutes old.
    let s = w.read().await;
    assert_eq!(s.feed.state, "stale");
    assert_eq!(s.feed.age_ms, Some(600_000));
    assert_eq!(stage(&s), (Stage::ScanPending, None));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn outside_the_session_the_market_is_closed(owner: PgPool) {
    let w = W::new(owner).await;
    w.real().await;
    w.data().await;
    let mut t = tx::scoped_snapshot(&w.api, w.tenant()).await.unwrap();
    let early = "2026-12-01T12:00:00Z".parse().unwrap();
    let s = ds::read(
        &mut t,
        w.t.ids.paper_account,
        Environment::Paper,
        early,
        false,
    )
    .await
    .unwrap();
    t.commit().await.unwrap();
    assert_eq!(stage(&s), (Stage::MarketClosed, None));
    assert_eq!(
        s.market.opens_at,
        Some("2026-12-01T14:30:00Z".parse().unwrap())
    );
    assert_eq!(s.market.session_date, Some(today()));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn without_todays_scan_the_scan_is_pending(owner: PgPool) {
    let w = W::new(owner).await;
    w.real().await;
    w.data().await;
    let s = w.read().await;
    assert_eq!(stage(&s), (Stage::ScanPending, None));
    assert_eq!(s.feed.state, "ok");
    assert_eq!(s.feed.age_ms, Some(5_000));
    assert!(s.discovery.enabled);
    assert_eq!(s.discovery.phase, "idle");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_live_worker_scanning_is_scanning_and_a_dead_one_is_not(owner: PgPool) {
    let w = W::new(owner).await;
    w.real().await;
    w.data().await;
    w.state("filter", "paper", now() - Duration::seconds(30))
        .await;
    let s = w.read().await;
    assert_eq!(stage(&s), (Stage::Scanning, None));
    assert_eq!((s.discovery.total, s.discovery.done), (20, 7));
    assert_eq!(s.autonomy.scan_mode, "paper");

    // Fail closed: a row not refreshed for over two minutes means no worker.
    w.state("filter", "paper", now() - Duration::minutes(3))
        .await;
    let s = w.read().await;
    assert_eq!(stage(&s), (Stage::ScanPending, None));
    assert_eq!(s.discovery.phase, "idle");
    assert_eq!(s.autonomy.scan_mode, "off");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn calibrating_outranks_market_closed(owner: PgPool) {
    let w = W::new(owner).await;
    w.real().await;
    w.data().await;
    w.state("calibrate", "paper", now() - Duration::seconds(30))
        .await;
    assert_eq!(stage(&w.read().await), (Stage::Calibrating, None));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_scan_with_no_edge_is_no_edge(owner: PgPool) {
    let w = W::new(owner).await;
    w.real().await;
    w.data().await;
    w.follow().await;
    w.state("done", "paper", now() - Duration::seconds(30))
        .await;
    w.scan(&[], 0).await;
    let s = w.read().await;
    assert_eq!(stage(&s), (Stage::NoEdge, None));
    assert_eq!(s.discovery.considered, 45);
    assert_eq!(s.discovery.source_status["base"], "ok");
    assert!(s.watching.is_empty());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn followed_candidates_are_watched(owner: PgPool) {
    let w = W::new(owner).await;
    w.watching().await;
    let s = w.read().await;
    // The seeded mandate is `review`: the scan proposes for it (D3).
    assert_eq!(stage(&s), (Stage::Watching, None));
    let symbols: Vec<_> = s.watching.iter().map(|x| x.symbol.as_str()).collect();
    assert_eq!(symbols, ["AAPL", "MSFT"]);
    assert_eq!(s.watching[0].strategy_version_id, "range-breakout@3");
    assert!(!s.watching[0].strategy_name.contains('@'));
    assert_eq!(s.autonomy.authority.as_deref(), Some("review"));

    // Codes and Decimal strings on the wire.
    let json = serde_json::to_value(&s).unwrap();
    assert_eq!(json["stage"], "WATCHING");
    assert_eq!(json["stage_reason"], serde_json::Value::Null);
    assert_eq!(json["watching"][0]["score_bp"], "6.4000");
    assert_eq!(json["autonomy"]["live_sessions_recommended"], 3);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn with_the_scan_off_the_owner_starts_runs(owner: PgPool) {
    let w = W::new(owner).await;
    w.watching().await;
    w.state("done", "off", now() - Duration::seconds(30)).await;
    let s = w.read().await;
    assert_eq!(stage(&s), (Stage::Watching, Some("MANUAL_START")));
}

/// rd_fix2: a review mandate that does not follow the shortlist is not scanned (as
/// `market_scan::plan`), even when its own symbols hold an eligible candidate: MANUAL_START.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_review_mandate_that_does_not_follow_starts_nothing(owner: PgPool) {
    let w = W::new(owner).await;
    w.watching().await;
    let m = w.t.ids.mandate.as_uuid();
    w.owner_sql(&format!(
        "UPDATE desk.mandate_discovery SET follow_discovery = false WHERE mandate_id = '{m}'"
    ))
    .await;
    w.owner_sql(&format!(
        "UPDATE desk.mandate_version
            SET policy = jsonb_set(policy, '{{allowed_symbols}}', '[\"AAPL\"]')
          WHERE mandate_id = '{m}'"
    ))
    .await;
    let s = w.read().await;
    let symbols: Vec<_> = s.watching.iter().map(|x| x.symbol.as_str()).collect();
    assert_eq!(symbols, ["AAPL"]);
    assert_eq!(stage(&s), (Stage::Watching, Some("MANUAL_START")));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_mode_needs_the_apis_own_flag(owner: PgPool) {
    let w = W::new(owner).await;
    w.watching().await;
    let off = w.read().await;
    assert_eq!(off.autonomy.live_mode, "off");
    let on = w
        .read_as(w.tenant(), w.t.ids.paper_account, true)
        .await
        .unwrap();
    assert_eq!(on.autonomy.live_mode, "enabled");
    assert_eq!(on.autonomy.live_sessions_traded, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_paused_account_is_paused(owner: PgPool) {
    let w = W::new(owner).await;
    w.watching().await;
    w.owner_sql(&format!(
        "UPDATE desk.account SET paused = true WHERE account_id = '{}'",
        w.t.ids.paper_account
    ))
    .await;
    assert_eq!(
        stage(&w.read().await),
        (Stage::Paused, Some("ACCOUNT_PAUSED"))
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_latched_daily_loss_is_limit_reached(owner: PgPool) {
    let w = W::new(owner).await;
    w.watching().await;
    w.owner_sql(&format!(
        "INSERT INTO desk.mandate_risk_state (tenant_id, mandate_id, latched_at, latch_reason)
         VALUES ('{}', '{}', '2026-12-01T14:45:00Z', 'daily loss')",
        w.tenant(),
        w.t.ids.mandate.as_uuid()
    ))
    .await;
    assert_eq!(
        stage(&w.read().await),
        (Stage::LimitReached, Some("DAILY_LOSS_LATCHED"))
    );
}

/// Moves the run to `status`, created today (fixture runs are stamped in sim time).
async fn set_run(w: &W, run: Uuid, status: &str) {
    w.owner_sql(&format!(
        "UPDATE desk.workflow_run SET status = '{status}', created_at = '2026-12-01T14:40:00Z'
          WHERE run_id = '{run}'"
    ))
    .await;
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_run_in_flight_shows_its_own_stage(owner: PgPool) {
    let w = W::new(owner).await;
    // A fixture run exists only on a demo workspace: start it before the desk turns real.
    let run = w.run("c2-run-in-flight").await;
    w.watching().await;
    for (status, expected, step) in [
        ("Researching", Stage::Researching, "research"),
        ("Review ready", Stage::ProposalReady, "decide"),
        ("Accepted", Stage::OrderSent, "enter"),
        ("Open", Stage::InPosition, "manage"),
        ("Exiting", Stage::InPosition, "exit"),
    ] {
        set_run(&w, run, status).await;
        let s = w.read().await;
        assert_eq!(stage(&s), (expected, None), "{status}");
        let l = s.lifecycle.expect("lifecycle");
        assert_eq!(
            (l.run_id, l.status.as_str(), l.step.as_str()),
            (run, status, step)
        );
        assert_eq!(l.stop_state, "none");
        assert!(l.realized_net.is_none());
    }
    // Lost only on the reconciler's own break for this run.
    w.owner_sql(&format!(
        "INSERT INTO desk.reconciliation_break (tenant_id, break_id, account_id, environment, kind,
           severity, details)
         VALUES ('{}', gen_random_uuid(), '{}', 'paper', 'unprotected_position', 'critical',
                 '{{\"ref\": \"{run}\"}}')",
        w.tenant(),
        w.t.ids.paper_account
    ))
    .await;
    let l = w.read().await.lifecycle.expect("lifecycle");
    assert_eq!(l.stop_state, "lost");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_run_closed_today_is_closed_when_nothing_is_watched(owner: PgPool) {
    let w = W::new(owner).await;
    let run = w.run("c2-closed").await;
    w.real().await;
    w.data().await;
    w.follow().await;
    w.state("done", "paper", now() - Duration::seconds(30))
        .await;
    w.scan(&[], 0).await;
    set_run(&w, run, "Closed").await;
    let s = w.read().await;
    assert_eq!(stage(&s), (Stage::Closed, None));
    assert_eq!(s.lifecycle.expect("lifecycle").step, "receipt");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_run_closed_today_stays_closed_while_candidates_are_watched(owner: PgPool) {
    let w = W::new(owner).await;
    let run = w.run("c2-closed-watch").await;
    w.watching().await;
    set_run(&w, run, "Closed").await;
    let s = w.read().await;
    assert!(!s.watching.is_empty());
    assert_eq!(stage(&s), (Stage::Closed, Some("STILL_WATCHING")));
    // The evening of the same session date: still CLOSED, ahead of MARKET_CLOSED.
    let mut t = tx::scoped_snapshot(&w.api, w.tenant()).await.unwrap();
    let evening = "2026-12-01T23:00:00Z".parse().unwrap();
    let s = ds::read(
        &mut t,
        w.t.ids.paper_account,
        Environment::Paper,
        evening,
        false,
    )
    .await
    .unwrap();
    t.commit().await.unwrap();
    assert_eq!(s.market.session, "closed");
    assert_eq!(s.stage, Stage::Closed);
}

/// Opus M3: a followed eligible candidate the connection universe does not list is not watched.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn watching_is_limited_to_the_connection_universe(owner: PgPool) {
    let w = W::new(owner).await;
    w.watching().await;
    // The crew row for MSFT goes (as an owner-crowded sync would): no longer listed.
    w.owner_sql(&format!(
        "DELETE FROM desk.market_universe WHERE connection_id = '{}' AND symbol = 'MSFT'",
        w.alpaca().as_uuid()
    ))
    .await;
    let s = w.read().await;
    let symbols: Vec<_> = s.watching.iter().map(|x| x.symbol.as_str()).collect();
    assert_eq!(symbols, ["AAPL"]);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_demo_workspace_shows_its_seeded_run(owner: PgPool) {
    let w = W::new(owner).await;
    let run = w.run("seed-R-1042").await;
    let s = w.read().await;
    assert_eq!(s.workspace_kind.as_str(), "demo");
    assert_eq!(stage(&s), (Stage::Researching, None));
    let l = s.lifecycle.expect("lifecycle");
    assert_eq!(l.run_id, run);
    assert!(l.display_id.starts_with("R-"));
    assert_eq!(l.step, "research");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_demo_workspace_without_a_run_waits_for_a_scan(owner: PgPool) {
    let w = W::new(owner).await;
    let s = w.read().await;
    assert_eq!(stage(&s), (Stage::ScanPending, Some("DEMO_WORKSPACE")));
    assert!(s.lifecycle.is_none());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn another_tenant_sees_nothing(owner: PgPool) {
    let w = W::new(owner).await;
    w.watching().await;
    let other = second_tenant(&w.owner).await;
    // The first tenant's account is not found under the second tenant's scope.
    let err = w
        .read_as(other.ids.tenant, w.t.ids.paper_account, false)
        .await
        .unwrap_err();
    assert!(matches!(err, StorageError::NotFound("account")), "{err:?}");
    // Its own account shows none of the first tenant's scan.
    let s = w
        .read_as(other.ids.tenant, other.ids.paper_account, false)
        .await
        .unwrap();
    assert!(s.watching.is_empty());
    assert!(s.discovery.last_scan_at.is_none());
    // The live book of the paper account is not this account: 404.
    let mut t = tx::scoped_snapshot(&w.api, w.tenant()).await.unwrap();
    let err = ds::read(
        &mut t,
        w.t.ids.paper_account,
        Environment::Live,
        now(),
        false,
    )
    .await
    .unwrap_err();
    assert!(matches!(err, StorageError::NotFound("account")), "{err:?}");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_older_run_in_flight_outranks_a_newer_finished_one(owner: PgPool) {
    let w = W::new(owner).await;
    let older = w.run("c2-older-run").await;
    let newer = w.run("c2-newer-run").await;
    w.watching().await;
    set_run(&w, older, "Open").await;
    set_run(&w, newer, "Abstained").await;
    let s = w.read().await;
    assert_eq!(stage(&s), (Stage::InPosition, None));
    assert_eq!(s.lifecycle.expect("lifecycle").run_id, older);
}

/// One order intent of `run` on the seeded paper account, written as the owner.
async fn intent(w: &W, run: Uuid, n: u32, kind: &str, side: &str, price: &str, state: &str) {
    let (order_type, limit, stop) = match kind {
        "protective" => ("stop", "NULL".to_string(), price.to_string()),
        _ => ("limit", price.to_string(), "NULL".to_string()),
    };
    let filled = if state == "filled" { 40 } else { 0 };
    w.owner_sql(&format!(
        "INSERT INTO desk.order_intent (tenant_id, account_id, environment, intent_id,
           client_order_id, kind, side, order_type, run_id, decision_digest, strategy_digest,
           instrument_id, quantity, limit_usd, stop_usd, fee_cap_usd, expires_at, state,
           filled_qty, leaves_qty, gateway, created_at)
         VALUES ('{}', '{}', 'paper', gen_random_uuid(), 'c2-{run}-{n}', '{kind}', '{side}',
                 '{order_type}', '{run}', 'sha256:d', 'sha256:s', 'SYN:KITE', 40, {limit}, {stop},
                 1, '2026-12-01T21:00:00Z', '{state}', {filled}, {}, 'simulator',
                 '2026-12-01T14:4{n}:00Z')",
        w.tenant(),
        w.t.ids.paper_account,
        40 - filled,
    ))
    .await;
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_lifecycle_reads_prices_from_intents_and_net_from_the_final_receipt(owner: PgPool) {
    let w = W::new(owner).await;
    let run = w.run("c2-lifecycle").await;
    w.watching().await;
    set_run(&w, run, "Open").await;
    intent(&w, run, 1, "entry", "buy", "100.50", "filled").await;
    intent(&w, run, 2, "protective", "sell", "98.00", "canceled").await;
    intent(&w, run, 3, "protective", "sell", "99.25", "acknowledged").await;
    intent(&w, run, 4, "exit", "sell", "105.00", "acknowledged").await;
    let s = w.read().await;
    let l = s.lifecycle.clone().expect("lifecycle");
    assert_eq!(l.stop_state, "moved");
    let json = serde_json::to_value(&s).unwrap();
    let lj = &json["lifecycle"];
    assert_eq!(lj["quantity"], "40");
    assert_eq!(lj["entry_price"], "100.50");
    assert_eq!(lj["stop_price"], "99.25");
    assert_eq!(lj["target_prices"], serde_json::json!(["105.00"]));
    assert_eq!(lj["realized_net"], serde_json::Value::Null);

    // A provisional receipt carries no realized number; the final one does, as written.
    for (revision, status) in [(1, "provisional"), (2, "final")] {
        w.owner_sql(&format!(
            "INSERT INTO desk.receipt_revision (tenant_id, run_id, revision, status, body,
               journal_watermark, usage_watermark)
             VALUES ('{}', '{run}', {revision}, '{status}',
                     '{{\"status\": \"{status}\", \"net_contribution\": \"26.40\"}}', 'j', 'u')",
            w.tenant()
        ))
        .await;
        set_run(&w, run, "Closed").await;
        let json = serde_json::to_value(w.read().await).unwrap();
        let expected = if status == "final" {
            serde_json::json!("26.40")
        } else {
            serde_json::Value::Null
        };
        assert_eq!(json["lifecycle"]["realized_net"], expected, "{status}");
    }
}

/// Coordinator M1: a failed scan's reason reaches the status (for the banner), with the retry.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_failed_scan_carries_its_reason_and_retry(owner: PgPool) {
    let w = W::new(owner).await;
    w.real().await;
    w.data().await;
    w.state("failed", "paper", now() - Duration::seconds(30))
        .await;
    w.worker_sql(&format!(
        "UPDATE desk.discovery_state SET last_error = 'The asset list did not load from Alpaca.'
          WHERE connection_id = '{}'",
        w.alpaca().as_uuid()
    ))
    .await;
    let s = w.read().await;
    assert_eq!(s.discovery.phase, "failed");
    assert_eq!(
        s.discovery.last_error.as_deref(),
        Some("The asset list did not load from Alpaca.")
    );
    assert!(s.discovery.next_scan_at.is_some());
    // Not failed: no reason shown.
    w.state("done", "paper", now() - Duration::seconds(30))
        .await;
    assert_eq!(w.read().await.discovery.last_error, None);
}
