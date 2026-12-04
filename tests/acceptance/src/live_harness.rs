//! Live-readiness P7a: the harness of the live journey tests (`live_e2e`, `live_drills`,
//! `live_negative`). Included by each test binary with `#[path = "../src/live_harness.rs"]`; it is
//! not part of the library (a library cannot see dev-dependencies).
//!
//! Everything here is a loopback stub: the Alpaca LIVE host and an Alpaca PAPER host are two
//! `MockAlpaca` servers on `127.0.0.1:0` (the brokers crate's sealed host policy accepts nothing
//! else in a testkit build), the API runs in this process as `desk_api`, and the account worker runs
//! in this process as `desk_worker`. The operator flag is passed as a value to each (`ApiConfig`
//! and `WorkerConfig.live_trading`), never through the environment, so one binary can hold flag-on
//! and flag-off tests. The only process-global state is the pair of key files and stub URLs that
//! GO LIVE over HTTP reads; [`Live::unlock_http`] holds a lock around it.
//!
//! The Market calibration is TEST-ONLY ([`TestCalibration`], injected through `AppState.scoring`);
//! the production scoring source is never used here. Alpaca live has never been exercised against
//! the real service, and no test in this crate contacts it.
#![allow(dead_code)]

#[path = "../../../crates/storage/tests/b1/support.rs"]
pub mod support;

use account_worker::WorkerConfig;
use brokers::testkit::alpaca::MockAlpaca;
use chrono::{DateTime, Duration as Span, DurationRound, Utc};
use domain::enums::GatewayKind;
use market::session::TradingSession;
use market::source::{MarketBar, MarketQuote};
use market::Universe;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use storage::market_data as md;
use storage::scoring::{Calibration, ScoringSource};
use storage::testkit::role_pool;
pub use support::*;
use tokio_util::sync::CancellationToken;

pub fn repo(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(name)
}

/// TEST-ONLY calibration for `range-breakout@3`; production never loads one. (event-continuation@6,
/// the version with Target 2, abstains on Market runs with `feature_unavailable:event_surprise`:
/// its entry signal cannot fire, so it has no calibration here.)
pub struct TestCalibration;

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

// ---------------------------------------------------------------------------------------------
// Waiting and counting
// ---------------------------------------------------------------------------------------------

pub async fn eventually(w: &World, what: &str, sql: &str, want: i64) {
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

/// Polls `check` until it holds (20 s).
pub async fn until(what: &str, mut check: impl FnMut() -> bool) {
    for _ in 0..400 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out: {what}");
}

/// [`until`] with a longer wait (a successor worker waits up to 30 s for its predecessor's lease).
pub async fn until_within(what: &str, secs: u64, mut check: impl FnMut() -> bool) {
    for _ in 0..secs * 20 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out: {what}");
}

/// Waits until the venue works no order, then asserts it.
pub async fn nothing_open(venue: &MockAlpaca, what: &str) {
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

/// The requests the stub received that change something: a POST, PATCH or DELETE of an order.
pub fn writes(venue: &MockAlpaca) -> Vec<String> {
    venue
        .venue
        .lock()
        .unwrap()
        .requests
        .iter()
        .filter(|r| {
            r.starts_with("POST /v2/orders")
                || r.starts_with("PATCH /v2/orders")
                || r.starts_with("DELETE /v2/orders")
        })
        .cloned()
        .collect()
}

pub fn posts(venue: &MockAlpaca) -> Vec<Value> {
    venue.venue.lock().unwrap().posts.clone()
}

pub fn entry_posts(venue: &MockAlpaca) -> Vec<Value> {
    posts(venue)
        .into_iter()
        .filter(|p| p["side"] == "buy")
        .collect()
}

pub fn requests(venue: &MockAlpaca) -> Vec<String> {
    venue.venue.lock().unwrap().requests.clone()
}

// ---------------------------------------------------------------------------------------------
// Market data
// ---------------------------------------------------------------------------------------------

pub fn bar(open: DateTime<Utc>, minute: i64, close: Decimal) -> MarketBar {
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

/// The regular session laid out around the real time (opened 30 minutes ago), the universe, 26
/// closed bars and a fresh quote, on the live Alpaca connection.
#[derive(Clone)]
pub struct Market {
    pub open: DateTime<Utc>,
    pub connection: domain::ids::ConnectionId,
}

pub async fn quote(w: &World, c: domain::ids::ConnectionId) {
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

/// What `GET /v2/positions` answers for the shares the stub's own fills hold: the AAPL position
/// (the mock's recorded position is the fixture instrument's, which the live desk does not trade).
pub fn sync_positions(venue: &MockAlpaca) {
    let mut v = venue.venue.lock().unwrap();
    let held = v.held();
    v.positions_body = Some(if held == 0 {
        json!([])
    } else {
        json!([{"asset_id": "904837e3-3b76-47ec-b432-046db621571b", "symbol": "AAPL",
                "exchange": "NASDAQ", "asset_class": "us_equity", "avg_entry_price": "189.37",
                "qty": held.to_string(), "side": "long", "qty_available": held.to_string(),
                "market_value": "0", "cost_basis": "0", "unrealized_pl": "0",
                "unrealized_plpc": "0", "current_price": "189.37", "lastday_price": "189.00",
                "change_today": "0"}])
    });
}

/// A venue fill of `qty` at `price`, stamped with the real time, pushed on the stream.
pub fn fill(venue: &MockAlpaca, client: &str, qty: i64, price: &str) {
    let message = fill_unsent(venue, client, qty, price);
    venue.send(&message);
}

/// The fill at the venue only: the activity and the position exist, no stream message is sent
/// (the stream is down, or the message is lost). Returns the message that would have been sent.
pub fn fill_unsent(venue: &MockAlpaca, client: &str, qty: i64, price: &str) -> Value {
    let now = Utc::now().to_rfc3339();
    let mut message = venue.venue.lock().unwrap().fill(client, qty, price);
    message["data"]["timestamp"] = json!(now);
    if let Some(a) = venue.venue.lock().unwrap().activities.last_mut() {
        a["transaction_time"] = json!(now);
    }
    sync_positions(venue);
    message
}

pub async fn client_of(w: &World, kind: &str, qty: i64) -> String {
    w.text(&format!(
        "SELECT client_order_id FROM desk.order_intent
          WHERE kind = '{kind}' AND quantity = {qty} ORDER BY created_at DESC LIMIT 1"
    ))
    .await
}

// ---------------------------------------------------------------------------------------------
// The API, in process
// ---------------------------------------------------------------------------------------------

static KEYS: AtomicU64 = AtomicU64::new(0);

fn fresh_key(tag: &str) -> String {
    format!("p7a-{tag}-{:08}", KEYS.fetch_add(1, Ordering::Relaxed))
}

/// One request to the in-process API as the seeded owner's session.
pub async fn call(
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

// ---------------------------------------------------------------------------------------------
// The desk
// ---------------------------------------------------------------------------------------------

/// A running account worker (in this process, as `desk_worker`).
pub struct Worker {
    pub shutdown: CancellationToken,
    pub handle: tokio::task::JoinHandle<anyhow::Result<()>>,
}

impl Worker {
    /// Stops the worker and returns its result (a clean stop is `Ok`).
    pub async fn stop(self) -> anyhow::Result<()> {
        self.shutdown.cancel();
        self.handle.await.unwrap()
    }

    /// Kills the worker without a clean stop (no lease release, no shutdown work): a process
    /// that died. Its lease lapses on its own (up to 30 s).
    pub async fn kill(self) {
        self.handle.abort();
        let _ = self.handle.await;
    }

    /// Whether the worker has ended on its own (a refusal to start, or a fault).
    pub fn ended(&self) -> bool {
        self.handle.is_finished()
    }
}

pub struct Live {
    pub w: World,
    /// The `desk_api` pool.
    pub api: PgPool,
    /// The Alpaca LIVE stub.
    pub venue: MockAlpaca,
    /// An Alpaca PAPER stub: nothing may ever be written to it.
    pub paper: MockAlpaca,
    pub mandate: uuid::Uuid,
    pub market: Option<Market>,
    pub router: axum::Router,
    pub token: String,
    /// `DESK_LIVE_TRADING` on the API of this desk.
    pub api_flag: bool,
    pub key_files: (PathBuf, PathBuf),
    state: tempfile::TempDir,
    keys: tempfile::TempDir,
    fresh: CancellationToken,
    refresher: Option<tokio::task::JoinHandle<()>>,
}

/// Serialises the process-global part of GO LIVE over HTTP (key-file and stub-URL variables).
pub static ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

impl Live {
    /// A seeded desk with a live mandate (Market strategy versions pinned, review authority, an
    /// all-day trading window), a finished paper proof (live-access step 2), market data on the
    /// live connection kept fresh, and the API in process. Nothing of the five steps is done.
    pub async fn new(owner: PgPool, api_flag: bool) -> Self {
        if std::env::var_os("LIVE_LOG").is_some() {
            let _ = tracing_subscriber::fmt()
                .with_env_filter(std::env::var("LIVE_LOG").unwrap())
                .with_test_writer()
                .try_init();
        }
        let w = world(owner).await;
        let api = role_pool(&w.owner, "desk_api").await;
        let (tenant, live, paper_mandate) =
            (w.tenant(), w.seed.ids.live_account, w.seed.ids.mandate);
        for sql in [
            "UPDATE desk.account SET created_at = '2026-11-01T00:00:00Z'".to_string(),
            "UPDATE desk.mandate_version SET strategy_version_ids =
               ARRAY['event-continuation@4','range-breakout@3','trend-following@5'],
               policy = jsonb_set(jsonb_set(policy, '{trading_window}',
                 '{\"start_et\":\"00:00\",\"end_et\":\"23:59\"}'), '{allowed_symbols}', '[\"AAPL\"]')"
                .to_string(),
        ] {
            sqlx::query(&sql).execute(&w.owner).await.unwrap();
        }
        let mandate = uuid::Uuid::new_v4();
        for sql in [
            format!(
                "INSERT INTO desk.mandate (tenant_id, mandate_id, account_id, environment,
                   current_revision, active_revision)
                 VALUES ('{tenant}', '{mandate}', '{live}', 'live', 1, 1)"
            ),
            // Capital 2,500 (and live limits 2,500): the 40% sector cap (1,000) fits 5 AAPL shares.
            format!(
                "INSERT INTO desk.mandate_version (tenant_id, mandate_id, revision, status, name,
                   capital_usd, planned_loss_usd, stress_limit_usd, daily_loss_usd,
                   daily_model_budget_usd, authority, strategy_version_ids, policy, policy_digest)
                 SELECT tenant_id, '{mandate}', 1, 'active', 'Live market', 2500,
                   planned_loss_usd, stress_limit_usd, daily_loss_usd, daily_model_budget_usd,
                   'review', strategy_version_ids, policy, policy_digest
                   FROM desk.mandate_version WHERE mandate_id = '{paper_mandate}' AND revision = 1"
            ),
            format!(
                "INSERT INTO desk.mandate_allocation (tenant_id, mandate_id, available_usd)
                 VALUES ('{tenant}', '{mandate}', 2050)"
            ),
            // The paper proof (live-access step 2): a closed paper run with a final receipt.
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

        let venue = MockAlpaca::start().await;
        let paper = MockAlpaca::start().await;
        let mut state = desk_api::AppState::new(
            api.clone(),
            desk_api::ApiConfig {
                live_trading: api_flag,
                ..desk_api::testkit::test_config("proof-service-token")
            },
        );
        // TEST-ONLY: the production scoring source returns no calibration.
        state.scoring = Arc::new(TestCalibration);
        let token = w.seed.token.clone();
        let keys = tempfile::tempdir().unwrap();
        let key_files = (keys.path().join("key_id"), keys.path().join("secret"));
        std::fs::write(&key_files.0, brokers::testkit::alpaca::KEY).unwrap();
        std::fs::write(&key_files.1, brokers::testkit::alpaca::SECRET).unwrap();
        Self {
            api,
            router: desk_api::router(state),
            token,
            venue,
            paper,
            mandate,
            market: None,
            api_flag,
            key_files,
            state: tempfile::tempdir().unwrap(),
            keys,
            fresh: CancellationToken::new(),
            refresher: None,
            w,
        }
    }

    /// The API of this desk with the operator flag as given (the same database, key and scoring).
    pub fn router_for(&self, flag: bool) -> axum::Router {
        let mut state = desk_api::AppState::new(
            self.api.clone(),
            desk_api::ApiConfig {
                live_trading: flag,
                ..desk_api::testkit::test_config("proof-service-token")
            },
        );
        // TEST-ONLY: the production scoring source returns no calibration.
        state.scoring = Arc::new(TestCalibration);
        desk_api::router(state)
    }

    pub async fn http_on(
        &self,
        router: &axum::Router,
        method: &str,
        path: &str,
        body: Value,
    ) -> (u16, Value) {
        call(router, method, &self.token, path, body, &fresh_key("http")).await
    }

    /// Market data on the live Alpaca connection (it exists once GO LIVE has routed the account),
    /// kept fresh by a background task like the poller. Call after the unlock.
    pub async fn start_market(&mut self) {
        let (w, api, live, tenant) = (
            &self.w,
            &self.api,
            self.w.seed.ids.live_account,
            self.w.tenant(),
        );
        let c: uuid::Uuid = sqlx::query_scalar(&format!(
            "SELECT connection_id FROM desk.broker_connection
              WHERE account_id = '{live}' AND broker = 'alpaca' AND environment = 'live'"
        ))
        .fetch_one(&w.owner)
        .await
        .unwrap();
        let connection = domain::ids::ConnectionId::from_uuid(c);
        let open = Utc::now().duration_trunc(Span::minutes(1)).unwrap() - Span::minutes(30);
        let mut t = storage::tx::scoped(api, tenant).await.unwrap();
        md::set_universe(&mut t, connection, &Universe::new(["AAPL"]).unwrap(), None)
            .await
            .unwrap();
        t.commit().await.unwrap();
        let mut t = storage::tx::scoped(&w.pool, tenant).await.unwrap();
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
            .map(|i| bar(open, i, dec!(189.00) + Decimal::from(i) * dec!(0.01)))
            .collect();
        md::record_bars(&mut t, connection, &bars, Utc::now())
            .await
            .unwrap();
        t.commit().await.unwrap();
        quote(w, connection).await;
        let fresh = CancellationToken::new();
        let refresher = {
            let (pool, owner, seed, stop) = (
                w.pool.clone(),
                w.owner.clone(),
                w.seed.clone(),
                fresh.clone(),
            );
            tokio::spawn(async move {
                let w = World { owner, pool, seed };
                while !stop.is_cancelled() {
                    quote(&w, connection).await;
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            })
        };

        self.market = Some(Market { open, connection });
        self.fresh = fresh;
        self.refresher = Some(refresher);
    }

    pub fn market(&self) -> &Market {
        self.market.as_ref().expect("start_market was called")
    }

    /// Stops the quote refresher.
    pub async fn finish(mut self) {
        self.fresh.cancel();
        if let Some(r) = self.refresher.take() {
            r.await.unwrap();
        }
    }

    pub fn tenant(&self) -> domain::ids::TenantId {
        self.w.tenant()
    }

    pub fn user(&self) -> domain::ids::UserId {
        self.w.seed.ids.user
    }

    pub fn live_account(&self) -> domain::ids::AccountId {
        self.w.seed.ids.live_account
    }

    pub async fn http(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        call(
            &self.router,
            method,
            &self.token,
            path,
            body,
            &fresh_key("http"),
        )
        .await
    }

    /// What a user does to trade paper at Alpaca, through the API: save the Alpaca paper setup and
    /// switch routing, so that an Alpaca PAPER worker can run (against the PAPER stub, which must
    /// then see no order write).
    pub async fn route_paper_to_alpaca(&self) {
        {
            let _guard = ENV.lock().await;
            std::env::set_var("DESK_ALPACA_CHECK", "worker");
        }
        let alpaca: uuid::Uuid = sqlx::query_scalar(
            "SELECT connection_id FROM desk.broker_connection
              WHERE tenant_id = $1 AND broker = 'alpaca' AND environment = 'paper'",
        )
        .bind(self.tenant().as_uuid())
        .fetch_one(&self.w.owner)
        .await
        .unwrap();
        let router = self.router_for(false);
        let draft = json!({"environment": "Paper", "alias": "Paper account",
                           "ref": "vault:broker/alpaca",
                           "endpoint": "https://paper-api.alpaca.markets"});
        let (status, body) = self
            .http_on(&router, "PUT", &format!("/v1/connections/{alpaca}"), draft)
            .await;
        assert_eq!(status, 200, "{body}");
        storage::reconcile::record_broker_read(
            &self.w.pool,
            self.tenant(),
            self.w.account(),
            GatewayKind::AlpacaPaper,
        )
        .await
        .unwrap();
        let (status, body) = self
            .http_on(
                &router,
                "POST",
                &format!("/v1/connections/{alpaca}/activate"),
                json!({"reason": "Trade the paper account at Alpaca."}),
            )
            .await;
        assert_eq!(status, 200, "{body}");
    }

    // --- the five steps -------------------------------------------------------------------

    /// Steps 1, 3 and 4 over HTTP (step 2, the paper proof, is seeded; step 5 is
    /// [`Live::unlock_http`]). Review authority, session expiry.
    pub async fn steps_http(&self) {
        let (status, body) = self
            .http(
                "PUT",
                "/v1/live-access/broker",
                json!({"broker": "Alpaca", "alias": "Main", "ref": "vault:live-key"}),
            )
            .await;
        assert_eq!(status, 200, "{body}");
        let (status, body) = self
            .http(
                "PUT",
                "/v1/live-access/limits",
                json!({"capital": "2500", "planned_loss": "25", "stress_limit": "55",
                       "daily_loss": "100"}),
            )
            .await;
        assert_eq!(status, 200, "{body}");
        let (status, body) = self
            .http(
                "PUT",
                "/v1/live-access/authority",
                json!({"authority": "review", "expiry": "session"}),
            )
            .await;
        assert_eq!(status, 200, "{body}");
    }

    /// Step 5 over HTTP: POST /v1/live-access/unlock, which reads the account, its configuration
    /// and its positions from this desk's LIVE stub (through the testkit stub variables).
    pub async fn unlock_http(&self) -> (u16, Value) {
        self.unlock_http_on(&self.router).await
    }

    pub async fn unlock_http_on(&self, router: &axum::Router) -> (u16, Value) {
        let _guard = ENV.lock().await;
        let keep: Vec<(String, Option<String>)> = [
            "DESK_ALPACA_LIVE_KEY_ID_FILE",
            "DESK_ALPACA_LIVE_SECRET_FILE",
            brokers::testkit::ENV_LIVE_BASE_URL,
            brokers::testkit::ENV_LIVE_STREAM_URL,
        ]
        .iter()
        .map(|n| (n.to_string(), std::env::var(n).ok()))
        .collect();
        std::env::set_var("DESK_ALPACA_LIVE_KEY_ID_FILE", &self.key_files.0);
        std::env::set_var("DESK_ALPACA_LIVE_SECRET_FILE", &self.key_files.1);
        std::env::set_var(brokers::testkit::ENV_LIVE_BASE_URL, self.venue.rest.uri());
        std::env::set_var(
            brokers::testkit::ENV_LIVE_STREAM_URL,
            &self.venue.stream_url,
        );
        let out = self
            .http_on(
                router,
                "POST",
                "/v1/live-access/unlock",
                json!({"confirm": "GO LIVE"}),
            )
            .await;
        for (name, value) in keep {
            match value {
                Some(v) => std::env::set_var(name, v),
                None => std::env::remove_var(name),
            }
        }
        out
    }

    /// The five steps over HTTP, GO LIVE included; asserts the unlock.
    pub async fn go_live(&self) {
        self.steps_http().await;
        let (status, view) = self.unlock_http().await;
        assert_eq!(status, 200, "{view}");
        assert_eq!(view["live_ready"], true, "{view}");
    }

    /// The five steps through storage (no HTTP, no process-global state): for tests that need only
    /// an unlocked account. The opening cash and positions are the stub's own reading.
    pub async fn go_live_storage(&self) {
        use domain::live::{ExpiryChoice, LiveAuthority, LiveLimits};
        use storage::live_access::{self, BrokerInput, BrokerReading, LiveBroker};
        let (tenant, user, now) = (self.tenant(), self.user(), Utc::now());
        live_access::save_broker(
            &self.api,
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
            &self.api,
            tenant,
            user,
            LiveLimits {
                capital: dec!(2500),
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
            &self.api,
            tenant,
            user,
            LiveAuthority::Review,
            ExpiryChoice::Session,
            true,
            now,
        )
        .await
        .unwrap();
        let cfg = self.venue.live_config_with_map(self.live_map());
        let account = brokers::alpaca::read_live_account(&cfg).await.unwrap();
        let positions = brokers::alpaca::read_live_positions(&cfg).await.unwrap();
        live_access::unlock(
            &self.api,
            tenant,
            user,
            "GO LIVE",
            BrokerReading {
                broker_account_ref: account.account_id.clone(),
                cash: account.cash,
                positions: positions
                    .into_iter()
                    .map(|p| storage::live_baseline::BaselinePosition {
                        symbol: p.symbol,
                        qty: p.qty,
                    })
                    .collect(),
            },
            true,
            now,
        )
        .await
        .unwrap();
    }

    pub fn live_map(&self) -> std::collections::BTreeMap<String, String> {
        [("AAPL".to_string(), "AAPL".to_string())].into()
    }

    /// A person approves the draft Market strategy version for live (POST
    /// /v1/strategy-versions/{id}/approve), with the digest read from the list as the UI does.
    pub async fn approve_strategy_http(&self, version: &str) {
        let (status, list) = self
            .http("GET", "/v1/strategy-approvals", Value::Null)
            .await;
        assert_eq!(status, 200, "{list}");
        let digest = list["items"]
            .as_array()
            .and_then(|items| items.iter().find(|v| v["strategy_version_id"] == version))
            .and_then(|v| v["content_digest"].as_str())
            .unwrap_or_else(|| panic!("no {version} digest: {list}"))
            .to_owned();
        let (status, view) = self
            .http(
                "POST",
                &format!("/v1/strategy-versions/{version}/approve"),
                json!({"confirm": format!("APPROVE {version}"), "content_digest": digest,
                       "note": "live journey"}),
            )
            .await;
        assert_eq!(status, 200, "{view}");
        assert_eq!(view["live_eligible"], true, "{view}");
    }

    // --- a Market run -----------------------------------------------------------------------

    /// POST /v1/mandates/{id}/runs with `run_source: market` for AAPL. Returns (status, run).
    pub async fn start_run_http(&self) -> (u16, Value) {
        self.http(
            "POST",
            &format!("/v1/mandates/{}/runs", self.mandate),
            json!({"run_source": "market", "symbol": "AAPL", "trigger": "manual"}),
        )
        .await
    }

    /// Starts a run and asserts a review-ready proposal; returns (run id, decision id).
    pub async fn review_ready_run(&self) -> (String, String) {
        let (status, run) = self.start_run_http().await;
        assert_eq!(status, 202, "{run}");
        assert_eq!(run["status"], "Review ready", "{run}");
        (
            run["run_id"].as_str().unwrap().to_owned(),
            run["decision_id"].as_str().expect("a decision").to_owned(),
        )
    }

    /// POST /v1/decisions/{id}/approve; `acknowledged` is the review dialog's real-money box.
    pub async fn approve_http(&self, decision: &str, acknowledged: bool) -> (u16, Value) {
        let (status, d) = self
            .http("GET", &format!("/v1/decisions/{decision}"), Value::Null)
            .await;
        assert_eq!(status, 200, "{d}");
        let mut body = json!({
            "proposal_digest": d["proposal_digest"],
            "account_id": d["proposal"]["account_id"],
            "environment": d["proposal"]["environment"],
            "expires_at": d["expires_at"],
        });
        if acknowledged {
            body["live_acknowledged"] = json!(true);
        }
        self.http("POST", &format!("/v1/decisions/{decision}/approve"), body)
            .await
    }

    /// A review-ready live run, approved with the acknowledgement. Returns (run id, decision id).
    pub async fn approved_entry(&self) -> (String, String) {
        let (run, decision) = self.review_ready_run().await;
        let (status, body) = self.approve_http(&decision, true).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["disposition"], "approved", "{body}");
        (run, decision)
    }

    // --- the worker -------------------------------------------------------------------------

    pub fn alpaca_config(&self) -> brokers::alpaca::AlpacaConfig {
        let mut config = self.venue.config();
        config.symbol_map = self.live_map();
        config
    }

    pub fn paper_config(&self) -> brokers::alpaca::AlpacaConfig {
        let mut config = self.paper.config();
        config
            .symbol_map
            .insert("AAPL".to_string(), "AAPL".to_string());
        config
    }

    pub fn worker_config(
        &self,
        id: &str,
        gateway: GatewayKind,
        alpaca: brokers::alpaca::AlpacaConfig,
        operator_flag: bool,
    ) -> WorkerConfig {
        let database = self.w.owner.connect_options();
        WorkerConfig {
            database_url: format!(
                "postgres://desk_worker:dev@localhost:5432/{}",
                database.get_database().unwrap()
            ),
            worker_id: id.into(),
            gateway,
            sim_state_dir: self.state.path().to_path_buf(),
            fixtures_dir: repo("fixtures"),
            strategies_dir: repo("strategies"),
            alpaca: Some(alpaca),
            reconcile_interval: Duration::from_secs(3600),
            sim_faults: sim::SimFaults::default(),
            decision_deadline: Duration::from_secs(345),
            live_trading: operator_flag,
        }
    }

    /// The Alpaca live worker against this desk's LIVE stub, with the operator flag as given.
    pub fn spawn_live_worker(&self, id: &str, operator_flag: bool) -> Worker {
        self.spawn_live_worker_with(id, operator_flag, self.alpaca_config())
    }

    /// A live worker whose configuration is adjusted first (for example a short reconcile interval).
    pub fn spawn_live_worker_cfg(
        &self,
        id: &str,
        operator_flag: bool,
        adjust: impl FnOnce(&mut WorkerConfig),
    ) -> Worker {
        let mut config = self.worker_config(
            id,
            GatewayKind::AlpacaLive,
            self.alpaca_config(),
            operator_flag,
        );
        adjust(&mut config);
        self.spawn(config)
    }

    pub fn spawn_live_worker_with(
        &self,
        id: &str,
        operator_flag: bool,
        alpaca: brokers::alpaca::AlpacaConfig,
    ) -> Worker {
        self.spawn(self.worker_config(id, GatewayKind::AlpacaLive, alpaca, operator_flag))
    }

    /// The Alpaca paper worker against this desk's PAPER stub. It must write nothing there.
    pub fn spawn_paper_worker(&self, id: &str) -> Worker {
        self.spawn(self.worker_config(id, GatewayKind::AlpacaPaper, self.paper_config(), false))
    }

    fn spawn(&self, config: WorkerConfig) -> Worker {
        let shutdown = CancellationToken::new();
        let handle = tokio::spawn(account_worker::run(config, shutdown.clone()));
        Worker { shutdown, handle }
    }

    /// Waits until the worker has the lease, has read the venue and (on a stream) subscribed.
    pub async fn stream_up(&self) {
        for _ in 0..200 {
            if self.venue.push.receiver_count() > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(self.venue.push.receiver_count() > 0, "stream subscribed");
        tokio::time::sleep(Duration::from_millis(300)).await;
    }

    /// Records a venue read as the worker's own sweep does (`venue_health`), so that a live entry
    /// is not held back as "never read" before the first sweep.
    pub async fn seed_venue_health(&self) {
        let pool = role_pool(&self.w.owner, "desk_worker").await;
        storage::venue_health::record_ok(&pool, self.tenant(), self.live_account(), Utc::now())
            .await
            .unwrap();
    }

    // --- the venue, from the outside ------------------------------------------------------------

    /// Ends the working stop of the venue from outside the desk (a cancel the desk did not make).
    pub fn cancel_stop_at_venue(&self) -> usize {
        let mut v = self.venue.venue.lock().unwrap();
        let mut n = 0;
        for o in v.orders.iter_mut() {
            if o["type"] == "stop"
                && brokers::testkit::alpaca::OPEN.contains(&o["status"].as_str().unwrap_or(""))
            {
                o["status"] = json!("canceled");
                n += 1;
            }
        }
        n
    }

    /// The working stops of the venue: (qty, stop price).
    pub fn working_stops(&self) -> Vec<(String, String)> {
        self.venue
            .venue
            .lock()
            .unwrap()
            .open_orders()
            .into_iter()
            .filter(|o| o["type"] == "stop")
            .map(|o| {
                let norm = |v: &Value| {
                    v.as_str()
                        .and_then(|s| s.parse::<Decimal>().ok())
                        .map(|d| d.normalize().to_string())
                        .unwrap_or_default()
                };
                (norm(&o["qty"]), norm(&o["stop_price"]))
            })
            .collect()
    }

    /// A user flatten of the live account through storage (as the API route does): returns the
    /// client order id and quantity of the flatten order once it is queued.
    pub async fn flatten(&self, key: &str) -> (String, i64) {
        let who = storage::decisions::PrincipalCtx {
            tenant: self.tenant(),
            user: Some(self.user()),
        };
        let plan =
            storage::orders::preview_flatten(&self.api, self.tenant(), self.live_account(), None)
                .await
                .unwrap();
        storage::orders::execute_flatten_gated(
            &self.api,
            &who,
            self.live_account(),
            &plan.plan_digest,
            "live drill: user flatten",
            key,
            (true, Utc::now()),
        )
        .await
        .unwrap();
        for _ in 0..200 {
            let row: Option<(String, i64)> = sqlx::query_as(
                "SELECT client_order_id, quantity::bigint FROM desk.order_intent
                  WHERE kind = 'flatten' AND environment = 'live' ORDER BY created_at DESC LIMIT 1",
            )
            .fetch_optional(&self.w.owner)
            .await
            .unwrap();
            if let Some(r) = row {
                return r;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no flatten order was queued");
    }

    // --- market bars -------------------------------------------------------------------------

    /// The bar of the minute that just closed, with `close`; returns its minute.
    pub async fn close_bar(&self, close: Decimal) -> i64 {
        let minute = (Utc::now() - self.market().open).num_minutes() - 1;
        let mut t = storage::tx::scoped(&self.w.pool, self.tenant())
            .await
            .unwrap();
        md::record_bars(
            &mut t,
            self.market().connection,
            &[bar(self.market().open, minute, close)],
            Utc::now(),
        )
        .await
        .unwrap();
        t.commit().await.unwrap();
        minute
    }

    /// Waits until a later minute has closed than `minute`.
    pub async fn next_minute(&self, minute: i64) {
        while (Utc::now() - self.market().open).num_minutes() - 1 <= minute {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// [`eventually`] that adds the state of the desk to the failure message.
    pub async fn eventually(&self, what: &str, sql: &str, want: i64) {
        self.eventually_within(what, sql, want, 20).await
    }

    /// [`Live::eventually`] with a longer wait: a successor worker has to wait for its
    /// predecessor's lease to lapse (up to 30 s) before it serves the account.
    pub async fn eventually_within(&self, what: &str, sql: &str, want: i64, secs: u64) {
        let mut last = -1;
        for _ in 0..secs * 20 {
            last = self.w.count(sql).await;
            if last == want {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{what}: wanted {want}, still {last}\n{}", self.dump().await);
    }

    /// Waits for the live stub to hold a sell that is not a stop (an exit order), dumping the desk
    /// on a timeout.
    pub async fn exit_reaches_venue(&self, what: &str, secs: u64) {
        for _ in 0..secs * 20 {
            if posts(&self.venue)
                .iter()
                .any(|p| p["side"] == "sell" && p["type"] != "stop")
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("timed out: {what}\n{}", self.dump().await);
    }

    /// What the desk and the stub hold, for a failure message.
    pub async fn dump(&self) -> String {
        let intents: Vec<(String, String, String, i64)> = sqlx::query_as(
            "SELECT kind, state, environment::text, quantity::bigint FROM desk.order_intent
              ORDER BY created_at",
        )
        .fetch_all(&self.w.owner)
        .await
        .unwrap_or_default();
        let eps: Vec<(String, i64, i64)> = sqlx::query_as(
            "SELECT state, held_qty::bigint, confirmed_protective_qty::bigint
               FROM desk.position_episode",
        )
        .fetch_all(&self.w.owner)
        .await
        .unwrap_or_default();
        let breaks = self.live_breaks().await;
        let rules: Vec<(String, String)> = sqlx::query_as(
            "SELECT event_type, coalesce(payload->>'rule', payload->>'kind', '') FROM desk.trace_event
              WHERE event_type LIKE 'exit.%' OR event_type LIKE 'protect%' ORDER BY created_at",
        )
        .fetch_all(&self.w.owner)
        .await
        .unwrap_or_default();
        let v = self.venue.venue.lock().unwrap();
        let orders: Vec<String> = v
            .orders
            .iter()
            .map(|o| format!("{} {} {} {}", o["side"], o["type"], o["qty"], o["status"]))
            .collect();
        let reqs: Vec<&String> = v.requests.iter().rev().take(25).collect();
        format!(
            "intents {intents:?}\nexit events {rules:?}\nepisodes {eps:?}\nbreaks {:?}\nvenue orders {orders:?}\nlast requests {reqs:?}",
            breaks
        )
    }

    // --- assertions ---------------------------------------------------------------------------

    /// Every journal balances per currency and each execution is booked once.
    pub async fn assert_books(&self, executions: i64) {
        let w = &self.w;
        assert_eq!(
            w.count("SELECT count(*) FROM desk.execution").await,
            executions
        );
        assert_eq!(
            w.count("SELECT count(DISTINCT broker_execution_id) FROM desk.execution")
                .await,
            executions
        );
        let unbalanced = w
            .count(
                "SELECT count(*) FROM (SELECT journal_id FROM desk.posting
                   GROUP BY journal_id, currency HAVING sum(amount) <> 0) x",
            )
            .await;
        assert_eq!(unbalanced, 0, "a journal does not balance per currency");
        let journals = w
            .count("SELECT count(*) FROM desk.journal_transaction")
            .await;
        let keys = w
            .count("SELECT count(DISTINCT source_key) FROM desk.journal_transaction")
            .await;
        assert_eq!(journals, keys, "a source key is booked twice");
    }

    /// Nothing the desk sent to the live stub was rejected for quantity, and no order intent was
    /// rejected at all.
    pub async fn assert_no_rejections(&self) {
        let rejected = self
            .w
            .count("SELECT count(*) FROM desk.order_intent WHERE state = 'rejected'")
            .await;
        assert_eq!(rejected, 0, "an order was rejected by the venue");
    }

    /// The PAPER stub never saw an order write, and it is the only other stub there is.
    pub fn assert_paper_untouched(&self) {
        let w = writes(&self.paper);
        assert!(w.is_empty(), "the paper stub was written to: {w:?}");
        assert!(posts(&self.paper).is_empty());
    }

    /// Positive control for a refusal: the stub was reached by the worker (an account or clock
    /// read), so "no order POST" cannot be the result of a worker that never ran.
    pub fn assert_stub_was_reached(&self) {
        let r = requests(&self.venue);
        assert!(
            r.iter()
                .any(|q| q.starts_with("GET /v2/account") || q.starts_with("GET /v2/clock")),
            "the worker never reached the live stub: {r:?}"
        );
    }

    /// Opens breaks of the live account: (kind, reference).
    pub async fn live_breaks(&self) -> Vec<(String, String)> {
        sqlx::query_as(&format!(
            "SELECT kind, coalesce(details->>'ref', '') FROM desk.reconciliation_break
              WHERE account_id = '{}' AND status = 'open' ORDER BY created_at",
            self.live_account()
        ))
        .fetch_all(&self.w.owner)
        .await
        .unwrap()
    }
}
