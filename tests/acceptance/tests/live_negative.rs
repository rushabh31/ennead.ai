//! Live-readiness P7a: the negative cases of the live journey. Operator flag OFF for the desk
//! process (this binary's workers and `desk_api` take the flag as a value; no test sets
//! `DESK_LIVE_TRADING`), against loopback stubs only. Alpaca live has never been exercised
//! against the real service; nothing here contacts it.
//!
//! Where the L4 plan predates the W0 freeze or decision D3, the test asserts what the frozen code
//! does and the difference is reported as a `DESIGN ISSUE` (see each test's comment).
#[path = "../src/live_harness.rs"]
mod harness;

use account_worker::WorkerConfig;
use brokers::host_policy::HostPolicy;
use harness::*;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::time::Duration;

// ---------------------------------------------------------------------------------------------
// Hosts
// ---------------------------------------------------------------------------------------------

const REFUSED_BY_EVERY_POLICY: &[&str] = &[
    // the paper host, with and without a subdomain
    "https://paper-api.alpaca.markets",
    "https://x.paper-api.alpaca.markets",
    // an evil suffix and an evil prefix of the live host
    "https://api.alpaca.markets.evil.example",
    "https://evil.example/api.alpaca.markets",
    "https://notapi.alpaca.markets",
    // credentials in the URL
    "https://user:pw@api.alpaca.markets",
    "http://user@127.0.0.1:41999",
    // private and link-local addresses, other loopback spellings, localhost and its lookalikes
    "http://10.0.0.5:8080",
    "http://192.168.1.10",
    "http://169.254.169.254",
    "http://127.0.0.2:8080",
    "http://localhost:8080",
    "http://localhost.evil.example:8080",
    "http://127.0.0.1.evil.example:8080",
    "http://0.0.0.0:8080",
];

#[test]
fn live_override_refuses_non_loopback_hosts() {
    // The testkit policy (what every build of this crate has): loopback IP literals only.
    let stub = HostPolicy::loopback();
    for raw in REFUSED_BY_EVERY_POLICY {
        assert!(
            stub.check_live_url(raw, "https", "http").is_err(),
            "the testkit policy took {raw}"
        );
    }
    // ... and never the real live host, so a stub build can not send a real order.
    assert!(stub
        .check_live_url("https://api.alpaca.markets", "https", "http")
        .is_err());
    // Positive control: the loopback literals are taken.
    for raw in ["http://127.0.0.1:41999", "http://[::1]:41999"] {
        assert!(stub.check_live_url(raw, "https", "http").is_ok(), "{raw}");
    }
}

#[test]
fn live_release_policy_refuses_the_loopback_host_and_takes_only_the_live_host() {
    // `HostPolicy::fixed()` is the policy of a release build (`for_build()` without the testkit
    // feature): loopback is refused, the fixed live host over TLS without a port is the only url.
    let release = HostPolicy::fixed();
    assert!(!release.allows_loopback());
    for raw in REFUSED_BY_EVERY_POLICY {
        assert!(
            release.check_live_url(raw, "https", "http").is_err(),
            "the release policy took {raw}"
        );
    }
    for raw in [
        "http://127.0.0.1:41999",
        "http://[::1]:41999",
        "https://127.0.0.1",
        "https://api.alpaca.markets:8443",
        "http://api.alpaca.markets",
    ] {
        assert!(
            release.check_live_url(raw, "https", "http").is_err(),
            "the release policy took {raw}"
        );
    }
    // Positive control: the real host over TLS is what it takes (no request is made here).
    assert!(release
        .check_live_url("https://api.alpaca.markets", "https", "http")
        .is_ok());
    // This build is a testkit build, so the policy of the build is the loopback one.
    assert!(HostPolicy::for_build().allows_loopback());
}

/// The three stub variables of a testkit build: a bad one fails the read, with no fallback.
#[tokio::test]
async fn live_override_variables_refuse_non_loopback_hosts_and_partial_sets() {
    let _guard = ENV.lock().await;
    let names = [
        brokers::testkit::ENV_LIVE_BASE_URL,
        brokers::testkit::ENV_LIVE_STREAM_URL,
        brokers::testkit::ENV_DATA_LIVE_URL,
    ];
    let clear = || names.iter().for_each(|n| std::env::remove_var(n));
    clear();
    // Positive control: nothing set is nothing, both loopback is a stub.
    assert!(brokers::testkit::live_endpoints_from_env()
        .unwrap()
        .is_none());
    std::env::set_var(names[0], "http://127.0.0.1:41999");
    std::env::set_var(names[1], "ws://127.0.0.1:41999/stream");
    let ok = brokers::testkit::live_endpoints_from_env()
        .unwrap()
        .expect("a stub");
    assert_eq!(ok.base_url(), Some("http://127.0.0.1:41999/"));
    for bad in REFUSED_BY_EVERY_POLICY.iter().chain(&[
        "https://api.alpaca.markets",
        "ws://api.alpaca.markets/stream",
    ]) {
        for name in names {
            clear();
            std::env::set_var(names[0], "http://127.0.0.1:41999");
            std::env::set_var(names[1], "ws://127.0.0.1:41999/stream");
            std::env::set_var(name, bad);
            assert!(
                brokers::testkit::live_endpoints_from_env().is_err(),
                "{name}={bad} was taken"
            );
        }
    }
    // A partial set would leave an arm on the real host: refused.
    clear();
    std::env::set_var(names[0], "http://127.0.0.1:41999");
    assert!(brokers::testkit::live_endpoints_from_env().is_err());
    clear();
    std::env::set_var(names[1], "ws://127.0.0.1:41999/stream");
    assert!(brokers::testkit::live_endpoints_from_env().is_err());
    clear();
}

/// The adapter itself refuses a non-loopback or real host handed to it by a bad configuration.
#[test]
fn live_adapter_refuses_a_config_that_names_another_host() {
    let mock_cfg = |base: &str, stream: &str| {
        let mut c = brokers::alpaca::AlpacaLiveConfig::new(
            brokers::alpaca::AlpacaCredentials::new(
                brokers::alpaca::AlpacaVenue::Live,
                "PKTESTKEY".into(),
                "test-secret".into(),
            ),
            Default::default(),
        );
        c.base_url = base.into();
        c.stream_url = stream.into();
        c
    };
    for (base, stream) in [
        (
            "https://api.alpaca.markets",
            "wss://api.alpaca.markets/stream",
        ),
        (
            "https://paper-api.alpaca.markets",
            "wss://paper-api.alpaca.markets/stream",
        ),
        ("http://localhost:8080", "ws://localhost:8080/stream"),
        ("http://10.0.0.5:8080", "ws://10.0.0.5:8080/stream"),
        ("http://127.0.0.1:8080", "wss://api.alpaca.markets/stream"),
    ] {
        assert!(
            brokers::alpaca::AlpacaPaperAdapter::new_live(mock_cfg(base, stream)).is_err(),
            "{base} {stream}"
        );
    }
    // Positive control: loopback on both arms builds.
    assert!(brokers::alpaca::AlpacaPaperAdapter::new_live(mock_cfg(
        "http://127.0.0.1:8080",
        "ws://127.0.0.1:8080/stream"
    ))
    .is_ok());
}

// ---------------------------------------------------------------------------------------------
// The worker's configuration
// ---------------------------------------------------------------------------------------------

struct EnvGuard(Vec<(String, Option<String>)>);

impl EnvGuard {
    fn set(vars: &[(&str, Option<String>)]) -> Self {
        let saved = vars
            .iter()
            .map(|(n, _)| (n.to_string(), std::env::var(n).ok()))
            .collect();
        for (name, value) in vars {
            match value {
                Some(v) => std::env::set_var(name, v),
                None => std::env::remove_var(name),
            }
        }
        Self(saved)
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (name, value) in self.0.drain(..) {
            match value {
                Some(v) => std::env::set_var(name, v),
                None => std::env::remove_var(name),
            }
        }
    }
}

/// Key files for the worker's configuration: (paper id, paper secret, live id, live secret).
fn key_files(dir: &std::path::Path) -> [String; 4] {
    let write = |name: &str, body: &str| {
        let p = dir.join(name);
        std::fs::write(&p, body).unwrap();
        p.display().to_string()
    };
    [
        write("paper_id", "PKPAPERKEY"),
        write("paper_secret", "paper-secret"),
        write("live_id", "AKLIVEKEY"),
        write("live_secret", "live-secret"),
    ]
}

fn worker_env(files: &[String; 4], gateway_flag: Option<&str>, stub: bool) -> EnvGuard {
    let some = |s: &str| Some(s.to_string());
    EnvGuard::set(&[
        (
            "DESK_DATABASE_URL",
            some("postgres://desk_worker:dev@127.0.0.1:1/none"),
        ),
        ("DESK_ALPACA_KEY_ID_FILE", some(&files[0])),
        ("DESK_ALPACA_SECRET_FILE", some(&files[1])),
        ("DESK_ALPACA_LIVE_KEY_ID_FILE", some(&files[2])),
        ("DESK_ALPACA_LIVE_SECRET_FILE", some(&files[3])),
        ("DESK_LIVE_TRADING", gateway_flag.map(str::to_owned)),
        (
            brokers::testkit::ENV_LIVE_BASE_URL,
            stub.then(|| "http://127.0.0.1:41999".to_string()),
        ),
        (
            brokers::testkit::ENV_LIVE_STREAM_URL,
            stub.then(|| "ws://127.0.0.1:41999/stream".to_string()),
        ),
        ("DESK_GATEWAY", None),
        ("DESK_READ_ONLY", None),
    ])
}

/// DESIGN ISSUE (L4 versus decision D3 and the W0 freeze): L4 says the stub variables are "read
/// only when DESK_LIVE_TRADING=enabled". The frozen worker reads them in a testkit build whatever
/// the flag says, because an exits-only worker (flag off) must still reach its venue, and a
/// release build never reads them at all. This test asserts what the frozen code does: the flag
/// is carried to the worker unchanged, so entries stay refused whatever the stub says (proved
/// end to end in `live_drills`).
#[tokio::test]
async fn live_override_without_the_flag_leaves_the_worker_exits_only() {
    let _guard = ENV.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let files = key_files(dir.path());
    {
        let _env = worker_env(&files, None, true);
        let config = WorkerConfig::from_env_for(Some("alpaca-live")).expect("an exits-only worker");
        assert!(!config.live_trading, "the flag is off");
        let alpaca = config.alpaca.expect("a live config");
        assert_eq!(alpaca.base_url, "http://127.0.0.1:41999/");
        assert!(alpaca.allow_non_paper_host_for_tests);
    }
    {
        // Exactly "enabled" turns it on: anything else does not.
        let _env = worker_env(&files, Some("true"), true);
        assert!(
            !WorkerConfig::from_env_for(Some("alpaca-live"))
                .unwrap()
                .live_trading
        );
        let _env = worker_env(&files, Some("enabled"), true);
        assert!(
            WorkerConfig::from_env_for(Some("alpaca-live"))
                .unwrap()
                .live_trading
        );
    }
    {
        // Without the stub variables the worker takes the fixed live hosts (never the stub).
        let _env = worker_env(&files, None, false);
        let alpaca = WorkerConfig::from_env_for(Some("alpaca-live"))
            .unwrap()
            .alpaca
            .unwrap();
        assert_eq!(alpaca.base_url, "https://api.alpaca.markets");
        assert!(!alpaca.allow_non_paper_host_for_tests);
    }
    {
        // A bad stub variable fails the start, flag on or off, with no fallback to a real host.
        let _env = worker_env(&files, None, true);
        std::env::set_var(
            brokers::testkit::ENV_LIVE_BASE_URL,
            "https://api.alpaca.markets",
        );
        assert!(WorkerConfig::from_env_for(Some("alpaca-live")).is_err());
        std::env::set_var(
            brokers::testkit::ENV_LIVE_BASE_URL,
            "http://localhost:41999",
        );
        assert!(WorkerConfig::from_env_for(Some("alpaca-live")).is_err());
    }
}

#[tokio::test]
async fn live_override_refused_for_paper_gateway() {
    let _guard = ENV.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let files = key_files(dir.path());
    // Stub variables set (and the flag on): the paper worker ignores them and keeps its fixed
    // paper host; it never takes a stub nor the live host.
    let _env = worker_env(&files, Some("enabled"), true);
    let alpaca = WorkerConfig::from_env_for(Some("alpaca-paper"))
        .unwrap()
        .alpaca
        .unwrap();
    assert_eq!(alpaca.base_url, "https://paper-api.alpaca.markets");
    assert_eq!(alpaca.stream_url, "wss://paper-api.alpaca.markets/stream");
    assert!(!alpaca.allow_non_paper_host_for_tests);
    assert_eq!(alpaca.key_id, "PKPAPERKEY");
    // The live key id must differ from the paper one: the same file for both is refused.
    std::env::set_var("DESK_ALPACA_LIVE_KEY_ID_FILE", &files[0]);
    assert!(WorkerConfig::from_env_for(Some("alpaca-live")).is_err());
}

#[tokio::test]
async fn robinhood_live_never_routes_even_with_stub() {
    let _guard = ENV.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let files = key_files(dir.path());
    let _env = worker_env(&files, Some("enabled"), true);
    // The worker has no Robinhood live gateway: the MCP gateway is read-only only.
    assert!(WorkerConfig::from_env_for(Some("robinhood-mcp")).is_err());
    std::env::set_var("DESK_READ_ONLY", "1");
    let config = WorkerConfig::from_env_for(Some("robinhood-mcp"));
    assert!(
        config.as_ref().map_or(true, |c| c.alpaca.is_none()),
        "a Robinhood worker never holds an Alpaca live config: {config:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// The API and the desk, flag off
// ---------------------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_unlock_refused_without_flag(owner: PgPool) {
    let d = Live::new(owner, true).await;
    d.steps_http().await;
    let off = d.router_for(false);
    let (status, body) = d.unlock_http_on(&off).await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["code"], "LIVE_DISABLED", "{body}");
    assert!(
        requests(&d.venue).is_empty(),
        "the flag is checked before any venue read: {:?}",
        requests(&d.venue)
    );
    let (_, view) = d.http_on(&off, "GET", "/v1/live-access", Value::Null).await;
    assert_eq!(view["unlocked"], false, "{view}");
    // Positive control: the same desk with the flag on reads the stub and unlocks.
    let (status, body) = d.unlock_http().await;
    assert_eq!(status, 200, "{body}");
    assert!(!requests(&d.venue).is_empty());
    d.finish().await;
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_approve_refused_without_flag_no_stub_request(owner: PgPool) {
    let mut d = Live::new(owner, true).await;
    d.go_live_storage().await;
    d.start_market().await;
    d.approve_strategy_http("range-breakout@3").await;
    d.seed_venue_health().await;
    let (_run, decision) = d.review_ready_run().await;
    let before = requests(&d.venue).len();

    // The API with the flag off refuses the approval (403) and creates no order.
    let off = d.router_for(false);
    let (status, d_view) = d
        .http_on(
            &off,
            "GET",
            &format!("/v1/decisions/{decision}"),
            Value::Null,
        )
        .await;
    assert_eq!(status, 200, "{d_view}");
    let body = json!({
        "proposal_digest": d_view["proposal_digest"],
        "account_id": d_view["proposal"]["account_id"],
        "environment": "live",
        "expires_at": d_view["expires_at"],
        "live_acknowledged": true,
    });
    let (status, refused) = d
        .http_on(
            &off,
            "POST",
            &format!("/v1/decisions/{decision}/approve"),
            body.clone(),
        )
        .await;
    assert_eq!(status, 403, "{refused}");
    assert_eq!(refused["code"], "LIVE_DISABLED", "{refused}");
    assert_eq!(
        d.w.count("SELECT count(*) FROM desk.order_intent").await,
        0,
        "no order was created"
    );

    // A live worker with the flag off runs beside it (no exposure: it idles) and sends nothing.
    let worker = d.spawn_live_worker("live-flag-off", false);
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!worker.ended(), "the exits-only worker is up");
    assert!(entry_posts(&d.venue).is_empty());
    assert!(writes(&d.venue).is_empty());
    assert_eq!(requests(&d.venue).len(), before, "no stub request at all");
    worker.stop().await.unwrap();

    // Positive control: the same approval on the flag-on API is accepted.
    let (status, ok) = d
        .http("POST", &format!("/v1/decisions/{decision}/approve"), body)
        .await;
    assert_eq!(status, 200, "{ok}");
    assert_eq!(ok["disposition"], "approved", "{ok}");
    d.finish().await;
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn robinhood_live_is_refused_at_go_live_and_never_reads_the_stub(owner: PgPool) {
    let d = Live::new(owner, true).await;
    let (status, out) = d
        .http(
            "PUT",
            "/v1/live-access/broker",
            json!({"broker": "Robinhood MCP", "alias": "RH", "ref": "vault:rh-live"}),
        )
        .await;
    assert_eq!(status, 200, "{out}");
    for (path, body) in [
        (
            "/v1/live-access/limits",
            json!({"capital": "1000", "planned_loss": "25", "stress_limit": "55",
                   "daily_loss": "100"}),
        ),
        (
            "/v1/live-access/authority",
            json!({"authority": "review", "expiry": "session"}),
        ),
    ] {
        let (status, out) = d.http("PUT", path, body).await;
        assert_eq!(status, 200, "{out}");
    }
    let (status, out) = d.unlock_http().await;
    assert_ne!(status, 200, "{out}");
    assert!(
        requests(&d.venue).is_empty(),
        "a Robinhood choice never reads a live stub"
    );
    let (_, view) = d.http("GET", "/v1/live-access", Value::Null).await;
    assert_eq!(view["unlocked"], false, "{view}");
    d.finish().await;
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn fixture_version_at5_live_mandate_refused(owner: PgPool) {
    let mut d = Live::new(owner, true).await;
    d.go_live_storage().await;
    d.start_market().await;
    let check = |version: &'static str| {
        let api = d.api.clone();
        let tenant = d.tenant();
        async move {
            let mut t = storage::tx::scoped_read(&api, tenant).await.unwrap();
            storage::live_access::check_strategy(&mut t, version).await
        }
    };
    // Control: a draft Market version is refused until a person approves it, then it passes.
    assert!(check("range-breakout@3").await.is_err());
    d.approve_strategy_http("range-breakout@3").await;
    check("range-breakout@3")
        .await
        .expect("approved Market version");

    // A fixture-only version is never live, even after a person approves it. DESIGN ISSUE: the
    // approval endpoint answers 200 with `live_eligible: true` for it (the view does not look at
    // `run_sources`), while the gate (`check_strategy`) refuses its entries: the screen would call
    // eligible what the gate will refuse.
    let (_, list) = d.http("GET", "/v1/strategy-approvals", Value::Null).await;
    let at5 = list["items"]
        .as_array()
        .and_then(|i| {
            i.iter()
                .find(|v| v["strategy_version_id"] == "event-continuation@5")
        })
        .cloned()
        .expect("the @5 row");
    assert_eq!(at5["run_sources"], json!(["fixture"]), "{at5}");
    let (_status, _view) = d
        .http(
            "POST",
            "/v1/strategy-versions/event-continuation@5/approve",
            json!({"confirm": "APPROVE event-continuation@5",
                   "content_digest": at5["content_digest"], "note": "fixture version"}),
        )
        .await;
    let refused = check("event-continuation@5")
        .await
        .expect_err("@5 is never live");
    assert!(
        format!("{refused:?}").contains("approved, reviewed strategy version"),
        "{refused:?}"
    );

    // A live mandate pinned to @5 alone starts no Market run that could route an entry.
    sqlx::query(&format!(
        "UPDATE desk.mandate_version SET strategy_version_ids = ARRAY['event-continuation@5']
          WHERE mandate_id = '{}'",
        d.mandate
    ))
    .execute(&d.w.owner)
    .await
    .unwrap();
    let (status, run) = d.start_run_http().await;
    assert_eq!(status, 202, "{run}");
    assert_ne!(run["status"], "Review ready", "{run}");
    assert!(run["decision_id"].is_null(), "{run}");
    assert_eq!(d.w.count("SELECT count(*) FROM desk.order_intent").await, 0);
    d.finish().await;
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_fixture_run_refused_403(owner: PgPool) {
    let mut d = Live::new(owner, true).await;
    d.go_live_storage().await;
    d.start_market().await;
    d.approve_strategy_http("range-breakout@3").await;
    // The entry gate T1 applies to a live approval: a Market run passes (positive control), a
    // fixture run (the simulator's synthetic instrument) is refused 403 LIVE_DISABLED, whatever
    // else is true of live access. (A fixture decision placed on the live account by hand answers
    // 500 at the approval, before the gate: the gate itself is exercised here.)
    let check = |source: domain::live::RunSource| {
        let api = d.api.clone();
        let (tenant, account) = (d.tenant(), d.live_account());
        async move {
            let mut t = storage::tx::scoped(&api, tenant).await.unwrap();
            let out = storage::live_access::check_entry(
                &mut t,
                account,
                true,
                chrono::Utc::now(),
                source,
                false,
            )
            .await;
            t.rollback().await.unwrap();
            out
        }
    };
    check(domain::live::RunSource::Market)
        .await
        .expect("a Market run passes the gate");
    let refused = check(domain::live::RunSource::Fixture)
        .await
        .expect_err("a fixture run never trades live");
    match refused {
        storage::StorageError::Api(e) => {
            assert_eq!(e.http_status(), 403);
            assert_eq!(e.code, domain::error::ErrorCode::LiveDisabled);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(d.w.count("SELECT count(*) FROM desk.order_intent").await, 0);
    d.finish().await;
}
