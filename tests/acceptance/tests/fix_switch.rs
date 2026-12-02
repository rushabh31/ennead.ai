//! Gate C: Alpaca paper is switched on, and off again while nothing has filled there, from the
//! product alone. The API runs as
//! under the paper-broker overlay (`DESK_ALPACA_CHECK=worker`); the account worker trades against
//! the offline Alpaca mock. No statement here writes routing with SQL.

mod common;

use account_worker::WorkerConfig;
use brokers::testkit::alpaca::MockAlpaca;
use common::*;
use domain::enums::GatewayKind;
use reqwest::Method;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

const REASON: &str = "Trade the paper account at Alpaca.";
const PAPER_API: &str = "https://paper-api.alpaca.markets";

#[test]
fn worker_process() {
    common::worker_process();
}

/// A desk whose API leaves venue checks to the account worker.
async fn desk() -> Desk {
    std::env::set_var("DESK_ALPACA_CHECK", "worker");
    Desk::start().await
}

/// The id of the tile of `broker`, as `GET /v1/connections` lists it.
async fn connection(desk: &Desk, broker: &str) -> String {
    let list = desk.get("/v1/connections").await;
    list["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|c| c["broker"] == broker)
        .unwrap_or_else(|| panic!("no {broker}: {list}"))["connection_id"]
        .as_str()
        .expect("id")
        .to_string()
}

async fn switch(desk: &Desk, broker: &str) -> (u16, Value) {
    let id = connection(desk, broker).await;
    desk.post(
        &format!("/v1/connections/{id}/activate"),
        Some(json!({ "reason": REASON })),
    )
    .await
}

/// The operator's setup step.
async fn save_draft(desk: &Desk) {
    let id = connection(desk, "alpaca").await;
    let (status, body) = desk
        .send(
            Method::PUT,
            &format!("/v1/connections/{id}"),
            Some(json!({"environment": "Paper", "alias": "Paper account",
                        "ref": "vault:broker/alpaca", "endpoint": PAPER_API})),
            &[],
        )
        .await;
    assert_eq!(status, 200, "{body}");
}

type Worker = (CancellationToken, JoinHandle<anyhow::Result<()>>);

fn alpaca_worker(desk: &Desk, venue: &MockAlpaca) -> Worker {
    let mut alpaca = venue.config();
    alpaca.symbol_map = [("SYN:KITE".to_string(), "AAPL".to_string())].into();
    let shutdown = CancellationToken::new();
    let handle = tokio::spawn(account_worker::run(
        WorkerConfig {
            database_url: format!(
                "postgres://desk_worker:dev@localhost:5432/{}",
                desk.database
            ),
            worker_id: "switch-alpaca".into(),
            gateway: GatewayKind::AlpacaPaper,
            sim_state_dir: desk.dir.path().join("sim"),
            fixtures_dir: repo("fixtures"),
            strategies_dir: repo("strategies"),
            alpaca: Some(alpaca),
            reconcile_interval: Duration::from_secs(1),
            sim_faults: sim::SimFaults::default(),
            decision_deadline: Duration::from_secs(345),
            live_trading: false,
        },
        shutdown.clone(),
    ));
    (shutdown, handle)
}

/// Starts the Alpaca worker while the account routes elsewhere: it reads the paper account, so
/// that the switch can be allowed, and then refuses to run.
async fn probe_and_refuse(desk: &Desk, venue: &MockAlpaca) {
    let (_shutdown, handle) = alpaca_worker(desk, venue);
    let result = tokio::time::timeout(Duration::from_secs(10), handle)
        .await
        .expect("refuses instead of running")
        .expect("join");
    let error = format!("{:#}", result.expect_err("refused"));
    assert!(error.contains("routes to simulator"), "{error}");
}

async fn stop((shutdown, handle): Worker) {
    shutdown.cancel();
    handle.await.expect("join").expect("worker");
}

async fn routed_to(desk: &Desk) -> String {
    let mut tx = storage::tx::scoped_read(&desk.owner, desk.ids.tenant)
        .await
        .expect("tx");
    storage::connections::gateway_for_account(
        &mut tx,
        desk.ids.paper_account,
        domain::enums::Environment::Paper,
    )
    .await
    .expect("routing")
    .as_str()
    .to_string()
}

fn lease_of(gateway: &str) -> String {
    format!(
        "SELECT count(*) FROM desk.account_writer_lease
          WHERE gateway = '{gateway}' AND lease_expires_at > clock_timestamp()"
    )
}

async fn flatten(desk: &Desk) {
    let account = desk.account();
    let (status, plan) = desk
        .post(&format!("/v1/accounts/{account}/flatten/preview"), None)
        .await;
    assert_eq!(status, 200, "{plan}");
    let (status, body) = desk
        .post(
            &format!("/v1/accounts/{account}/flatten"),
            Some(json!({"plan_digest": plan["plan_digest"], "reason": "Closing before a switch."})),
        )
        .await;
    assert_eq!(status, 202, "{body}");
}

/// Setup, switch, trade at the venue, refused switch while open, close, and refused switch back
/// once the venue has filled orders.
#[tokio::test(flavor = "multi_thread")]
async fn alpaca_paper_is_switched_on_and_traded_and_then_stays() {
    let desk = desk().await;
    let venue = MockAlpaca::start().await;
    // The venue's cash follows its fills, as a real one's does, so the cash comparison sees them.
    venue.venue.lock().unwrap().track_cash = true;
    save_draft(&desk).await;

    let (status, body) = switch(&desk, "alpaca").await;
    assert_eq!(status, 409, "no worker has read the account: {body}");
    assert_eq!(routed_to(&desk).await, "simulator");

    probe_and_refuse(&desk, &venue).await;
    assert!(venue.venue.lock().unwrap().posts.is_empty());
    let (status, body) = switch(&desk, "alpaca").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["gateway"], "alpaca_paper");
    assert_eq!(body["changed"], true);
    assert_eq!(routed_to(&desk).await, "alpaca_paper");

    let worker = alpaca_worker(&desk, &venue);
    let run = desk
        .start_run(
            &desk.mandate(),
            json!({"fixture": "earnings-session", "variant": "baseline", "pace_mode": "instant"}),
        )
        .await;
    let run = run["run_id"].as_str().expect("run").to_string();
    let decision = desk.decision_of(&run).await;
    let (status, body) = desk.approve(&decision).await;
    assert_eq!(status, 200, "{body}");
    desk.execute("UPDATE desk.run_clock SET paused = true")
        .await;
    desk.wait_count(
        "SELECT count(*) FROM desk.order_intent
          WHERE kind = 'entry' AND gateway = 'alpaca_paper' AND state = 'acknowledged'",
        1,
        20,
    )
    .await;

    let (status, body) = switch(&desk, "simulator").await;
    assert_eq!(status, 409, "a working order: {body}");

    let entry = desk
        .text("SELECT client_order_id FROM desk.order_intent WHERE kind = 'entry'")
        .await;
    venue.venue.lock().unwrap().fill(&entry, 40, "50.00");
    desk.wait_count(
        "SELECT COALESCE(SUM(confirmed_protective_qty), 0)::bigint FROM desk.position_episode",
        40,
        20,
    )
    .await;
    let (status, body) = switch(&desk, "simulator").await;
    assert_eq!(status, 409, "an open position: {body}");
    assert_eq!(routed_to(&desk).await, "alpaca_paper");

    flatten(&desk).await;
    let sent = "SELECT count(*) FROM desk.order_intent
                 WHERE kind = 'flatten' AND state = 'acknowledged'";
    desk.wait_count(sent, 1, 20).await;
    let exit = desk
        .text("SELECT client_order_id FROM desk.order_intent WHERE kind = 'flatten'")
        .await;
    venue.venue.lock().unwrap().fill(&exit, 40, "50.10");
    desk.wait_count(
        "SELECT count(*) FROM desk.position_episode WHERE state = 'closed' AND held_qty = 0",
        1,
        20,
    )
    .await;
    desk.wait_count(
        "SELECT (SELECT count(*) FROM desk.outbox WHERE published_at IS NULL)
              + (SELECT count(*) FROM desk.risk_reservation WHERE state = 'held')",
        0,
        20,
    )
    .await;
    assert!(
        desk.open_breaks().await.is_empty(),
        "{:?}",
        desk.open_breaks().await
    );
    // Nothing is left working at the venue (cancels settle a little late at the mock).
    for _ in 0..400 {
        if venue.open_orders().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(venue.open_orders().is_empty(), "{:?}", venue.open_orders());

    // Nothing is open, but Alpaca has filled orders: the account stays there.
    let (status, body) = switch(&desk, "simulator").await;
    assert_eq!(status, 409, "{body}");
    assert!(
        body["message"]
            .as_str()
            .is_some_and(|m| m.contains("shared paper venue")),
        "{body}"
    );
    assert_eq!(routed_to(&desk).await, "alpaca_paper");
    assert_eq!(
        desk.count(
            "SELECT count(*) FROM desk.activity
              WHERE kind = 'Broker' AND message LIKE 'Order routing switched to %'"
        )
        .await,
        1
    );
    stop(worker).await;
}

/// A fresh install (`deskctl migrate --seed`, run R-1042 and all): on, off, and on again, the
/// Alpaca worker starting only while the account routes to it.
#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_seed_switches_to_alpaca_and_back() {
    let desk = desk().await;
    desk.seed_run().await;
    let venue = MockAlpaca::start().await;
    assert_eq!(routed_to(&desk).await, "simulator");
    save_draft(&desk).await;
    probe_and_refuse(&desk, &venue).await;

    let (status, body) = switch(&desk, "alpaca").await;
    assert_eq!(status, 200, "{body}");
    let worker = alpaca_worker(&desk, &venue);
    desk.wait_count(&lease_of("alpaca_paper"), 1, 20).await;

    let (status, body) = switch(&desk, "simulator").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(routed_to(&desk).await, "simulator");
    // The running Alpaca worker gives the account up and stops renewing.
    desk.wait_count(&lease_of("alpaca_paper"), 0, 60).await;
    stop(worker).await;
    assert!(venue.venue.lock().unwrap().posts.is_empty());
    assert!(
        desk.open_breaks().await.is_empty(),
        "{:?}",
        desk.open_breaks().await
    );

    let (status, body) = switch(&desk, "alpaca").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(routed_to(&desk).await, "alpaca_paper");
}
