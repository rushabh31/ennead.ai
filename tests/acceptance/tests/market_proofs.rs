//! BE-MARKET4 end-to-end proof (a), PAPER: a Market run on real-time-shaped data, driven by the
//! real account worker against the offline Alpaca mock (loopback only, through the adapter's
//! test-only host override). Market data is written straight into the market tables the way the
//! ingest loop writes them (ingest itself is proven against a mock data/news API in
//! `services/account-worker/tests/ingest.rs`); a background task keeps the quote fresh like the
//! poller would. The calibration is TEST-ONLY, injected through `ScoringSource` here.
//!
//! The worker runs on the system clock, so the session is laid out around the real time: the
//! regular session opened 30 minutes ago and its bars are session minutes. The test takes up to
//! about two minutes, because the trailing exit needs a later bar close than the scale-out.
//! Nothing here talks to a real Alpaca host.
#[path = "../../../crates/brokers/tests/support/mod.rs"]
mod mock;
#[path = "../../../crates/storage/tests/b1/support.rs"]
mod support;

use account_worker::WorkerConfig;
use chrono::{DateTime, Duration as Span, DurationRound, Utc};
use domain::enums::{Environment, GatewayKind};
use market::session::TradingSession;
use market::source::{MarketBar, MarketQuote};
use market::Universe;
use mock::alpaca::MockAlpaca;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use storage::admission::{accept_gated, ApproveInput, LiveGate};
use storage::decisions::PrincipalCtx;
use storage::market_data as md;
use storage::market_runs::{start_market_run, StartMarketRunInput};
use storage::scoring::{Calibration, NoCalibration, ScoringSource};
use storage::testkit::role_pool;
use support::*;
use tokio_util::sync::CancellationToken;

fn repo(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(name)
}

/// TEST-ONLY calibration for range-breakout@3; production never loads one.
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

async fn eventually(w: &World, what: &str, sql: &str, want: i64) {
    let mut last = -1;
    for _ in 0..400 {
        last = w.count(sql).await;
        if last == want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{what}: wanted {want}, still {last}");
}

/// Waits until the venue works no order (cancels settle a little late at the mock and report
/// `pending_cancel` first), then asserts it: nothing is left open at the end of a proof.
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

fn bar(open: DateTime<Utc>, minute: i64, close: Decimal) -> MarketBar {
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

/// The session laid out around the real time, the universe, closed bars and a fresh quote.
struct Market {
    open: DateTime<Utc>,
    connection: domain::ids::ConnectionId,
}

async fn market(w: &World) -> Market {
    let api = role_pool(&w.owner, "desk_api").await;
    let open = Utc::now().duration_trunc(Span::minutes(1)).unwrap() - Span::minutes(30);
    let c = w.seed.ids.connections[1];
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
    let bars: Vec<MarketBar> = (0..=25)
        .map(|i| bar(open, i, dec!(189.00) + Decimal::from(i) * dec!(0.01)))
        .collect();
    md::record_bars(&mut t, c, &bars, Utc::now()).await.unwrap();
    t.commit().await.unwrap();
    Market {
        open,
        connection: c,
    }
}

async fn quote(w: &World, c: domain::ids::ConnectionId) {
    let now = Utc::now();
    let mut t = storage::tx::scoped(&w.pool, w.tenant()).await.unwrap();
    md::record_quotes(
        &mut t,
        c,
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

async fn close_bar(w: &World, m: &Market, close: Decimal) -> i64 {
    // The bar of the minute that just closed.
    let minute = (Utc::now() - m.open).num_minutes() - 1;
    let mut t = storage::tx::scoped(&w.pool, w.tenant()).await.unwrap();
    md::record_bars(
        &mut t,
        m.connection,
        &[bar(m.open, minute, close)],
        Utc::now(),
    )
    .await
    .unwrap();
    t.commit().await.unwrap();
    minute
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

async fn client_of(w: &World, kind: &str, qty: i64) -> String {
    w.text(&format!(
        "SELECT client_order_id FROM desk.order_intent
          WHERE kind = '{kind}' AND quantity = {qty} ORDER BY created_at DESC LIMIT 1"
    ))
    .await
}

/// The paper desk: market versions pinned, orders routed to Alpaca, an all-day trading window
/// (the session is laid out around whatever the real time is).
async fn paper_desk(owner: PgPool) -> World {
    let w = world(owner).await;
    route_paper_to_alpaca(&w).await;
    for sql in [
        "UPDATE desk.account SET created_at = '2026-11-01T00:00:00Z'",
        "UPDATE desk.mandate_version SET strategy_version_ids =
           ARRAY['event-continuation@4','range-breakout@3','trend-following@5'],
           policy = jsonb_set(jsonb_set(policy, '{trading_window}',
             '{\"start_et\":\"00:00\",\"end_et\":\"23:59\"}'), '{allowed_symbols}', '[\"AAPL\"]')",
    ] {
        sqlx::query(sql).execute(&w.owner).await.unwrap();
    }
    w
}

/// What a user does to trade paper at Alpaca, through the real API: save the Alpaca paper setup
/// (PUT /v1/connections/{id}), then switch routing (POST /v1/connections/{id}/activate). The API
/// leaves the venue check to the account worker (`DESK_ALPACA_CHECK=worker`), whose read of the
/// paper account is recorded first, as its probe of a set-up account does (V-6: only a
/// configured placeholder is ever adopted).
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
        "proof-paper-setup-0001",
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
        "proof-paper-switch-0001",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["gateway"], "alpaca_paper", "{body}");
}

async fn start(
    w: &World,
    key: &str,
    scoring: Arc<dyn ScoringSource>,
) -> storage::market_runs::MarketRunStart {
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
        scoring,
        Utc::now(),
        false,
    )
    .await
    .unwrap()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn market_abstains_with_the_production_scoring_source(owner: PgPool) {
    let w = paper_desk(owner).await;
    let m = market(&w).await;
    quote(&w, m.connection).await;
    let out = start(&w, "proof-abstain-0001", Arc::new(NoCalibration)).await;
    assert_eq!(out.status, "Abstained", "{out:?}");
    assert_eq!(out.reason_code.as_deref(), Some("NO_MODEL_SUPPORT"));
    assert_eq!(out.decision_id, None);
    assert_eq!(w.count("SELECT count(*) FROM desk.order_intent").await, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn market_paper_proof(owner: PgPool) {
    let w = paper_desk(owner).await;
    let m = market(&w).await;
    quote(&w, m.connection).await;
    // The poller keeps the quote fresh.
    let fresh = CancellationToken::new();
    let refresher = {
        let (pool, owner, seed, stop, c) = (
            w.pool.clone(),
            w.owner.clone(),
            w.seed.clone(),
            fresh.clone(),
            m.connection,
        );
        tokio::spawn(async move {
            let w = World { owner, pool, seed };
            while !stop.is_cancelled() {
                quote(&w, c).await;
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        })
    };

    // Run start with fresh data in the open session -> a server-built proposal.
    let out = start(&w, "proof-paper-0001", Arc::new(TestCalibration)).await;
    assert_eq!(out.status, "Review ready", "{out:?}");
    let decision = out.decision_id.expect("a decision");
    let api = role_pool(&w.owner, "desk_api").await;
    let mut t = storage::tx::scoped_read(&api, w.tenant()).await.unwrap();
    let d = storage::decisions::get_decision(&mut t, decision)
        .await
        .unwrap();
    drop(t);
    assert_eq!(
        (
            d.proposal.quantity,
            d.proposal.limit_price,
            d.proposal.stop_trigger
        ),
        (10, dec!(189.37), dec!(187.36))
    );

    // A person approves.
    let disposition = accept_gated(
        &api,
        &PrincipalCtx {
            tenant: w.tenant(),
            user: Some(w.seed.ids.user),
        },
        ApproveInput {
            decision_id: decision,
            proposal_digest: d.proposal_digest.clone(),
            account_id: d.proposal.account_id,
            environment: Environment::Paper,
            expires_at: d.expires_at,
            idem_key: "proof-approve-0001".into(),
        },
        false,
        LiveGate {
            operator_enabled: false,
            now: Utc::now(),
        },
    )
    .await
    .unwrap();
    assert_eq!(disposition.run_status.as_str(), "Accepted");

    // The real worker, Alpaca paper gateway, pointed at the loopback mock.
    let venue = MockAlpaca::start().await;
    let mut config = venue.config();
    config
        .symbol_map
        .insert("AAPL".to_string(), "AAPL".to_string());
    let state = tempfile::tempdir().unwrap();
    let database = w.owner.connect_options();
    let shutdown = CancellationToken::new();
    let worker = tokio::spawn(account_worker::run(
        WorkerConfig {
            database_url: format!(
                "postgres://desk_worker:dev@localhost:5432/{}",
                database.get_database().unwrap()
            ),
            worker_id: "market-proof-worker".into(),
            gateway: GatewayKind::AlpacaPaper,
            sim_state_dir: state.path().to_path_buf(),
            fixtures_dir: repo("fixtures"),
            strategies_dir: repo("strategies"),
            alpaca: Some(config),
            reconcile_interval: Duration::from_secs(3600),
            sim_faults: sim::SimFaults::default(),
            decision_deadline: Duration::from_secs(345),
            live_trading: false,
        },
        shutdown.clone(),
    ));

    // The entry reaches the mocked paper host.
    eventually(
        &w,
        "entry acknowledged",
        "SELECT count(*) FROM desk.order_intent WHERE kind = 'entry' AND state = 'acknowledged'",
        1,
    )
    .await;
    let entry_post = {
        let v = venue.venue.lock().unwrap();
        v.posts
            .iter()
            .find(|p| p["symbol"] == "AAPL" && p["side"] == "buy")
            .cloned()
            .expect("an entry POST")
    };
    let money = |v: &Value| v.as_str().and_then(|s| s.parse::<Decimal>().ok());
    assert_eq!(
        (entry_post["qty"].clone(), money(&entry_post["limit_price"])),
        (json!("10"), Some(dec!(189.37))),
        "{entry_post}"
    );
    for _ in 0..200 {
        if venue.push.receiver_count() > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(venue.push.receiver_count() > 0, "stream subscribed");
    tokio::time::sleep(Duration::from_millis(300)).await;

    // Partial fill. On a real venue every sell is frozen while the run's entry still works (the
    // venue refuses a stop as a `wash_trade` against the working buy), so no stop leaves yet.
    let entry = client_of(&w, "entry", 10).await;
    fill(&venue, &entry, 4, "189.30");
    eventually(&w, "first fill", "SELECT count(*) FROM desk.execution", 1).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let stop_posts = || -> Vec<Value> {
        venue
            .venue
            .lock()
            .unwrap()
            .posts
            .iter()
            .filter(|p| p["symbol"] == "AAPL" && p["type"] == "stop")
            .cloned()
            .collect()
    };
    assert!(
        stop_posts().is_empty(),
        "no stop while the entry is still working: {:?}",
        stop_posts()
    );
    assert_eq!(
        w.count(
            "SELECT count(*) FROM desk.order_intent
              WHERE kind = 'protective' AND state IN ('submitting','acknowledged','partially_filled')"
        )
        .await,
        0,
        "no protective order was sent while the entry works"
    );

    // Entry complete: the stop is sent for the full held quantity, at the resolved price.
    fill(&venue, &entry, 6, "189.37");
    eventually(&w, "second fill", "SELECT count(*) FROM desk.execution", 2).await;
    eventually(
        &w,
        "protective stop for 10 at 187.36",
        "SELECT count(*) FROM desk.order_intent
          WHERE kind = 'protective' AND stop_usd = 187.36 AND quantity = 10
            AND state = 'acknowledged'",
        1,
    )
    .await;
    let stop_post = stop_posts().first().cloned().expect("a stop POST");
    assert_eq!(
        money(&stop_post["stop_price"]),
        Some(dec!(187.36)),
        "{stop_post}"
    );
    // The entry completed before any stop left, so the venue holds exactly one working stop and
    // it covers all 10 shares. (The stop may first go out at the quantity it was planned with and
    // be replaced up to 10 at once: what counts is the stop the venue works.)
    let working: Vec<Value> = venue
        .venue
        .lock()
        .unwrap()
        .orders
        .iter()
        .filter(|o| o["type"] == "stop" && o["status"] == "new")
        .cloned()
        .collect();
    assert_eq!(working.len(), 1, "{working:?}");
    assert_eq!(
        (working[0]["qty"].clone(), money(&working[0]["stop_price"])),
        (json!("10"), Some(dec!(187.36))),
        "{working:?}"
    );
    eventually(
        &w,
        "10 shares protected",
        "SELECT count(*) FROM desk.position_episode
          WHERE held_qty = 10 AND confirmed_protective_qty = 10",
        1,
    )
    .await;

    // Scale-out on a real bar close (>= 192.07 for 6 of 10).
    let scale_minute = close_bar(&w, &m, dec!(192.10)).await;
    eventually(
        &w,
        "scale-out sent",
        "SELECT count(*) FROM desk.order_intent
          WHERE kind = 'exit' AND quantity = 6 AND state = 'acknowledged'",
        1,
    )
    .await;
    let scale = client_of(&w, "exit", 6).await;
    fill(&venue, &scale, 6, "192.10");
    eventually(
        &w,
        "scale-out fill",
        "SELECT count(*) FROM desk.execution",
        3,
    )
    .await;

    // Trailing exit on a later bar close (<= 191.50).
    while (Utc::now() - m.open).num_minutes() - 1 <= scale_minute {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    close_bar(&w, &m, dec!(191.40)).await;
    eventually(
        &w,
        "trailing exit sent",
        "SELECT count(*) FROM desk.order_intent
          WHERE kind = 'exit' AND quantity = 4 AND state = 'acknowledged'",
        1,
    )
    .await;
    let rest = client_of(&w, "exit", 4).await;
    fill(&venue, &rest, 4, "191.40");
    eventually(&w, "exit fill", "SELECT count(*) FROM desk.execution", 4).await;
    eventually(
        &w,
        "run closed",
        &format!(
            "SELECT count(*) FROM desk.workflow_run WHERE run_id = '{}' AND status = 'Closed'",
            out.run_id
        ),
        1,
    )
    .await;

    // Every fill booked exactly once; postings balance per journal and currency.
    let executions = w.count("SELECT count(*) FROM desk.execution").await;
    let distinct = w
        .count("SELECT count(DISTINCT broker_execution_id) FROM desk.execution")
        .await;
    assert_eq!((executions, distinct), (4, 4));
    let unbalanced = w
        .count(
            "SELECT count(*) FROM (SELECT journal_id FROM desk.posting
               GROUP BY journal_id, currency HAVING sum(amount) <> 0) x",
        )
        .await;
    assert_eq!(unbalanced, 0);
    let journals = w
        .count("SELECT count(*) FROM desk.journal_transaction")
        .await;
    let keys = w
        .count("SELECT count(DISTINCT source_key) FROM desk.journal_transaction")
        .await;
    assert_eq!(journals, keys);
    // Realized result from the venue's own fills: 6 * 192.10 + 4 * 191.40 - (4 * 189.30 + 6 *
    // 189.37), no fees on the mock.
    let fills: Vec<(String, i64, Decimal)> = sqlx::query_as(
        "SELECT side, quantity, price_usd FROM desk.execution ORDER BY venue_time, broker_execution_id",
    )
    .fetch_all(&w.owner)
    .await
    .unwrap();
    let net: Decimal = fills
        .iter()
        .map(|(side, q, p)| {
            let gross = Decimal::from(*q) * p;
            if side == "sell" {
                gross
            } else {
                -gross
            }
        })
        .sum();
    assert_eq!(net, dec!(24.78));
    // Everything went to the mocked paper host, nowhere else.
    let posts: Vec<Value> = venue.venue.lock().unwrap().posts.clone();
    assert!(posts.iter().all(|p| p["symbol"] == "AAPL"), "{posts:?}");
    nothing_open(&venue, "paper proof").await;

    fresh.cancel();
    refresher.await.unwrap();
    shutdown.cancel();
    worker.await.unwrap().unwrap();
}

// ---------------------------------------------------------------------------------------------
// Proof (b), LIVE, with DESK_LIVE_TRADING=enabled: the five steps (opening cash read from the
// mocked live account), a human-approved Market entry that reaches the mocked LIVE host and
// never the paper host, sized within the live limits; after a revoke a new entry is refused while
// protection, an exit and a user flatten still reach the live host.
// ---------------------------------------------------------------------------------------------

use domain::live::{ExpiryChoice, LiveAuthority, LiveLimits};
use storage::live_access::{self, BrokerInput, BrokerReading, LiveBroker};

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

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn market_live_proof(owner: PgPool) {
    std::env::set_var("DESK_LIVE_TRADING", "enabled");
    let w = paper_desk(owner).await;
    let api = role_pool(&w.owner, "desk_api").await;
    let (tenant, user) = (w.tenant(), w.seed.ids.user);
    let live_venue = MockAlpaca::start().await;
    let paper_venue = MockAlpaca::start().await;

    // A mandate of the live account (a copy of the paper mandate, review authority).
    let mandate = uuid::Uuid::new_v4();
    let (paper_mandate, live) = (w.seed.ids.mandate, w.seed.ids.live_account);
    for sql in [
        format!(
            "INSERT INTO desk.mandate (tenant_id, mandate_id, account_id, environment,
               current_revision, active_revision)
             VALUES ('{tenant}', '{mandate}', '{live}', 'live', 1, 1)"
        ),
        format!(
            "INSERT INTO desk.mandate_version (tenant_id, mandate_id, revision, status, name,
               capital_usd, planned_loss_usd, stress_limit_usd, daily_loss_usd,
               daily_model_budget_usd, authority, strategy_version_ids, policy, policy_digest)
             SELECT tenant_id, '{mandate}', 1, 'active', 'Live market', capital_usd,
               planned_loss_usd, stress_limit_usd, daily_loss_usd, daily_model_budget_usd,
               'review', strategy_version_ids, policy, policy_digest
               FROM desk.mandate_version WHERE mandate_id = '{paper_mandate}' AND revision = 1"
        ),
        format!(
            "INSERT INTO desk.mandate_allocation (tenant_id, mandate_id, available_usd)
             VALUES ('{tenant}', '{mandate}', 2050)"
        ),
        // The paper proof (live-access step 2).
        format!(
            "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
               mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
               idempotency_key, request_hash, created_at)
             VALUES ('{tenant}', '00000000-0000-4000-8000-0000000000a1', 'R-3001',
               '{}', 'paper', '{paper_mandate}', 1, 'full_team', 'earnings-session', 'test',
               'Closed', '[]', 'proof-run', 'h', now())",
            w.seed.ids.paper_account
        ),
        format!(
            "INSERT INTO desk.receipt_revision (tenant_id, run_id, revision, trade_id, status, body,
               journal_watermark, usage_watermark)
             VALUES ('{tenant}', '00000000-0000-4000-8000-0000000000a1', 1, gen_random_uuid(),
               'final', '{{\"net_contribution\":\"26.40\",\"open_quantity\":0,
                          \"reconciled_at\":\"2026-11-20T16:00:00Z\"}}', 'j', 'u')"
        ),
    ] {
        sqlx::raw_sql(&sql).execute(&w.owner).await.unwrap();
    }

    // The five steps; the opening cash is read from the mocked live account.
    let now = Utc::now();
    live_access::save_broker(
        &api,
        tenant,
        user,
        BrokerInput {
            broker: LiveBroker::Alpaca,
            alias: "Main".into(),
            credential_ref: "vault:live-key".into(),
        },
        true,
        now,
    )
    .await
    .unwrap();
    live_access::save_limits(
        &api,
        tenant,
        user,
        LiveLimits {
            capital: dec!(1000),
            planned_loss: dec!(25),
            stress_limit: dec!(55),
            daily_loss: dec!(100),
        },
        true,
        now,
    )
    .await
    .unwrap();
    live_access::save_authority(
        &api,
        tenant,
        user,
        LiveAuthority::Review,
        ExpiryChoice::Session,
        true,
        now,
    )
    .await
    .unwrap();
    let live_cfg = with_aapl(&live_venue);
    let live_read = brokers::alpaca::AlpacaLiveConfig {
        base_url: live_cfg.base_url.clone(),
        stream_url: live_cfg.stream_url.clone(),
        allow_loopback_for_tests: true,
        ..brokers::alpaca::AlpacaLiveConfig::new(
            brokers::alpaca::AlpacaCredentials::new(
                brokers::alpaca::AlpacaVenue::Live,
                live_cfg.key_id.clone(),
                live_cfg.secret.clone(),
            ),
            live_cfg.symbol_map.clone(),
        )
    };
    let account = brokers::alpaca::read_live_account(&live_read)
        .await
        .unwrap();
    assert!(
        account.cash > Decimal::ZERO,
        "opening cash read from the mocked live account"
    );
    live_access::unlock(
        &api,
        tenant,
        user,
        "GO LIVE",
        BrokerReading {
            broker_account_ref: account.account_id.clone(),
            cash: account.cash,
        },
        true,
        now,
    )
    .await
    .unwrap();

    // Market data on the live Alpaca connection, kept fresh.
    let c: uuid::Uuid = sqlx::query_scalar(&format!(
        "SELECT connection_id FROM desk.broker_connection
          WHERE account_id = '{live}' AND broker = 'alpaca' AND environment = 'live'"
    ))
    .fetch_one(&w.owner)
    .await
    .unwrap();
    let c = domain::ids::ConnectionId::from_uuid(c);
    let mut seed = w.seed.clone();
    seed.ids.connections[1] = c;
    let lw = World {
        owner: w.owner.clone(),
        pool: w.pool.clone(),
        seed,
    };
    let m = market(&lw).await;
    quote(&lw, c).await;
    let fresh = CancellationToken::new();
    let refresher = {
        let (pool, owner, seed, stop) = (
            lw.pool.clone(),
            lw.owner.clone(),
            lw.seed.clone(),
            fresh.clone(),
        );
        tokio::spawn(async move {
            let w = World { owner, pool, seed };
            while !stop.is_cancelled() {
                quote(&w, c).await;
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        })
    };
    let start_live = |key: &'static str| {
        let api = api.clone();
        async move {
            start_market_run(
                &api,
                tenant,
                StartMarketRunInput {
                    mandate_id: domain::ids::MandateId::from_uuid(mandate),
                    symbol: "AAPL".into(),
                    trigger: "manual".into(),
                    idempotency_key: key.into(),
                },
                &repo("strategies"),
                Arc::new(TestCalibration),
                Utc::now(),
                true,
            )
            .await
            .unwrap()
        }
    };

    // The real API (operator flag on): a person approves the draft, unreviewed market strategy
    // version for live entries through POST /v1/strategy-versions/{id}/approve (0018). Approval
    // alone unlocks nothing; every other live condition is already met above.
    let router = desk_api::router(desk_api::AppState::new(
        api.clone(),
        desk_api::ApiConfig {
            live_trading: true,
            ..desk_api::testkit::test_config("proof-service-token")
        },
    ));
    let token = w.seed.token.clone();
    // The digest the person reviewed, read from the list as the UI does (V-8).
    let (status, list) = http_method(
        &router,
        "GET",
        &token,
        "/v1/strategy-approvals",
        Value::Null,
        "proof-live-strategy-list",
    )
    .await;
    assert_eq!(status, 200, "{list}");
    let digest = list["items"]
        .as_array()
        .and_then(|items| {
            items
                .iter()
                .find(|v| v["strategy_version_id"] == "range-breakout@3")
        })
        .and_then(|v| v["content_digest"].as_str())
        .unwrap_or_else(|| panic!("no range-breakout@3 digest: {list}"))
        .to_owned();
    let (status, view) = http(
        &router,
        &token,
        "/v1/strategy-versions/range-breakout@3/approve",
        json!({"confirm": "APPROVE range-breakout@3", "content_digest": digest,
               "note": "live proof"}),
        "proof-live-strategy-0001",
    )
    .await;
    assert_eq!(status, 200, "{view}");
    assert_eq!(view["live_eligible"], true, "{view}");

    // A human-approved Market entry, sized within the live limits (capital 1,000 -> 5 shares).
    let out = start_live("proof-live-0001").await;
    assert_eq!(out.status, "Review ready", "{out:?}");
    let decision = out.decision_id.expect("a decision");
    let mut t = storage::tx::scoped_read(&api, tenant).await.unwrap();
    let d = storage::decisions::get_decision(&mut t, decision)
        .await
        .unwrap();
    drop(t);
    assert_eq!(
        (d.proposal.quantity, d.proposal.environment),
        (5, Environment::Live)
    );
    let who = PrincipalCtx {
        tenant,
        user: Some(user),
    };
    // The person approves through POST /v1/decisions/{id}/approve; a live approval needs the
    // review dialog's real-money acknowledgement (422 without it).
    let mut approve = json!({
        "proposal_digest": d.proposal_digest,
        "account_id": d.proposal.account_id,
        "environment": "live",
        "expires_at": d.expires_at,
    });
    let path = format!("/v1/decisions/{decision}/approve");
    let (status, refused) = http(
        &router,
        &token,
        &path,
        approve.clone(),
        "proof-live-approve-0000",
    )
    .await;
    assert_eq!(status, 422, "{refused}");
    approve["live_acknowledged"] = json!(true);
    let (status, disposition) =
        http(&router, &token, &path, approve, "proof-live-approve-0001").await;
    assert_eq!(status, 200, "{disposition}");
    assert_eq!(disposition["disposition"], "approved", "{disposition}");

    // Two workers: Alpaca live (its own loopback host) and Alpaca paper (another one).
    let state = tempfile::tempdir().unwrap();
    let shutdown = CancellationToken::new();
    let live_worker = tokio::spawn(account_worker::run(
        worker_config(
            &w,
            "live-worker",
            GatewayKind::AlpacaLive,
            live_cfg.clone(),
            state.path(),
        ),
        shutdown.clone(),
    ));
    let paper_worker = tokio::spawn(account_worker::run(
        worker_config(
            &w,
            "paper-worker",
            GatewayKind::AlpacaPaper,
            with_aapl(&paper_venue),
            state.path(),
        ),
        shutdown.clone(),
    ));
    eventually(
        &w,
        "live entry acknowledged",
        "SELECT count(*) FROM desk.order_intent
          WHERE kind = 'entry' AND environment = 'live' AND gateway = 'alpaca_live'
            AND state = 'acknowledged'",
        1,
    )
    .await;
    let live_posts = || live_venue.venue.lock().unwrap().posts.clone();
    let money = |v: &Value| v.as_str().and_then(|s| s.parse::<Decimal>().ok());
    let entry_post = live_posts()
        .into_iter()
        .find(|p| p["side"] == "buy")
        .expect("an entry POST at the live host");
    assert_eq!(
        (entry_post["qty"].clone(), money(&entry_post["limit_price"])),
        (json!("5"), Some(dec!(189.37))),
        "{entry_post}"
    );
    for _ in 0..200 {
        if live_venue.push.receiver_count() > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let entry = client_of(&w, "entry", 5).await;
    fill(&live_venue, &entry, 2, "189.37");
    eventually(
        &w,
        "live partial fill booked",
        "SELECT count(*) FROM desk.execution WHERE environment = 'live'",
        1,
    )
    .await;
    // The entry still works at the live host, which refuses a sell against it as a wash trade:
    // no stop leaves until the entry is complete.
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(
        live_posts().iter().all(|p| p["type"] != "stop"),
        "no stop while the live entry works: {:?}",
        live_posts()
    );

    // Revoke: a new entry is refused LIVE_DISABLED ...
    live_access::revoke(&api, tenant, user, "proof: revoke", true, Utc::now())
        .await
        .unwrap();
    let refused = start_live("proof-live-0002").await;
    assert_eq!(refused.status, "Abstained", "{refused:?}");
    assert_eq!(refused.reason_code.as_deref(), Some("LIVE_DISABLED"));

    // ... while protection, an exit and a user flatten still reach the live host.
    let stops_before = live_posts().iter().filter(|p| p["type"] == "stop").count();
    fill(&live_venue, &entry, 3, "189.37");
    eventually(
        &w,
        "5 live shares protected after revoke",
        "SELECT count(*) FROM desk.position_episode
          WHERE environment = 'live' AND held_qty = 5 AND confirmed_protective_qty = 5",
        1,
    )
    .await;
    eventually(
        &w,
        "protective stop for 5 at the live host",
        "SELECT count(*) FROM desk.order_intent
          WHERE kind = 'protective' AND environment = 'live' AND stop_usd = 187.36
            AND quantity = 5 AND state = 'acknowledged'",
        1,
    )
    .await;
    let requests = live_venue.venue.lock().unwrap().requests.clone();
    assert!(
        live_posts().iter().filter(|p| p["type"] == "stop").count() > stops_before
            || requests.iter().any(|r| r.starts_with("PATCH /v2/orders/")),
        "the stop was resized at the live host: {requests:?}"
    );
    close_bar(&lw, &m, dec!(192.10)).await;
    eventually(
        &w,
        "live scale-out exit sent after revoke",
        "SELECT count(*) FROM desk.order_intent
          WHERE kind = 'exit' AND environment = 'live' AND quantity = 3 AND state = 'acknowledged'",
        1,
    )
    .await;
    let plan = storage::orders::preview_flatten(&api, tenant, live_access_account(&w), None)
        .await
        .unwrap();
    storage::orders::execute_flatten_gated(
        &api,
        &who,
        live_access_account(&w),
        &plan.plan_digest,
        "proof: user flatten after revoke",
        "proof-live-flatten-0001",
        (true, Utc::now()),
    )
    .await
    .unwrap();
    eventually(
        &w,
        "live flatten order sent after revoke",
        "SELECT count(*) FROM desk.order_intent
          WHERE kind = 'flatten' AND environment = 'live'
            AND state IN ('acknowledged','partially_filled','filled')",
        1,
    )
    .await;

    // The flatten fills; the position closes and nothing stays open at the live host.
    let (flatten, qty): (String, i64) = sqlx::query_as(
        "SELECT client_order_id, quantity::bigint FROM desk.order_intent
          WHERE kind = 'flatten' AND environment = 'live' ORDER BY created_at DESC LIMIT 1",
    )
    .fetch_one(&w.owner)
    .await
    .unwrap();
    fill(&live_venue, &flatten, qty, "191.00");
    eventually(
        &w,
        "live position closed after the flatten",
        "SELECT count(*) FROM desk.position_episode WHERE environment = 'live' AND state <> 'closed'",
        0,
    )
    .await;
    nothing_open(&live_venue, "live proof").await;
    nothing_open(&paper_venue, "live proof, paper host").await;

    // Nothing ever reached the paper host.
    let paper_posts = paper_venue.venue.lock().unwrap().posts.clone();
    assert!(paper_posts.is_empty(), "{paper_posts:?}");
    assert!(live_posts().iter().all(|p| p["symbol"] == "AAPL"));

    fresh.cancel();
    refresher.await.unwrap();
    shutdown.cancel();
    live_worker.await.unwrap().unwrap();
    paper_worker.await.unwrap().unwrap();
    std::env::remove_var("DESK_LIVE_TRADING");
}

/// One request to the in-process API as the seeded owner's session.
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

fn live_access_account(w: &World) -> domain::ids::AccountId {
    w.seed.ids.live_account
}
