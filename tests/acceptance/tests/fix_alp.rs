//! Fix batch ALP, CA-06 (gate C, ch.14 game day): Alpaca paper end to end against the offline
//! mock. A baseline fixture run is approved through the API on an Alpaca-connected paper account;
//! the account worker trades `SYN:KITE` as the mapped venue symbol.
#[path = "../../../crates/brokers/tests/support/mod.rs"]
mod mock;

mod common;

use account_worker::WorkerConfig;
use common::*;
use domain::enums::GatewayKind;
use mock::alpaca::MockAlpaca;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

const NEVER: u64 = 3600;
const ENTRY: &str = "SELECT count(*) FROM desk.order_intent WHERE kind = 'entry'";
const EXECUTIONS: &str = "SELECT count(*) FROM desk.execution";
const PROTECTED: &str = "SELECT confirmed_protective_qty FROM desk.position_episode";

struct Alpaca {
    desk: Desk,
    venue: MockAlpaca,
    intent: String,
    client: String,
    /// Cash of the paper account (available plus reserved) before the approval.
    opening: Decimal,
    worker: Option<(CancellationToken, JoinHandle<anyhow::Result<()>>)>,
}

async fn cash(desk: &Desk) -> (Decimal, Decimal) {
    sqlx::query_as("SELECT available_usd, reserved_usd FROM desk.account WHERE account_id = $1")
        .bind(desk.ids.paper_account.as_uuid())
        .fetch_one(&desk.owner)
        .await
        .expect("account")
}

/// An approved entry on an account whose only paper connection is Alpaca. No worker yet.
async fn approved() -> Alpaca {
    let desk = Desk::start().await;
    desk.execute(
        r#"UPDATE desk.broker_connection SET support_status = 'withdrawn'
            WHERE broker = 'simulator';
           UPDATE desk.broker_connection SET config = '{"symbol_map":{"SYN:KITE":"AAPL"}}'
            WHERE broker = 'alpaca'"#,
    )
    .await;
    // The operator's setup step, through the real route (V-6: the worker names its paper account
    // only on a set-up connection).
    let list = desk.get("/v1/connections").await;
    let alpaca = list["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|c| c["broker"] == "alpaca" && c["environment"] == "paper")
        .unwrap_or_else(|| panic!("no Alpaca paper tile: {list}"))["connection_id"]
        .as_str()
        .expect("id")
        .to_string();
    let (status, body) = desk
        .send(
            reqwest::Method::PUT,
            &format!("/v1/connections/{alpaca}"),
            Some(json!({"environment": "Paper", "alias": "Paper account",
                        "ref": "vault:broker/alpaca",
                        "endpoint": "https://paper-api.alpaca.markets"})),
            &[],
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let (available, reserved) = cash(&desk).await;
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
    assert_eq!(
        desk.text("SELECT gateway FROM desk.order_intent WHERE kind = 'entry'")
            .await,
        "alpaca_paper"
    );
    // The scenarios act at one moment of the session.
    desk.execute("UPDATE desk.run_clock SET paused = true")
        .await;
    let intent = desk
        .text("SELECT intent_id::text FROM desk.order_intent WHERE kind = 'entry'")
        .await;
    let client = desk
        .text("SELECT client_order_id FROM desk.order_intent WHERE kind = 'entry'")
        .await;
    Alpaca {
        venue: MockAlpaca::start().await,
        desk,
        intent,
        client,
        opening: available + reserved,
        worker: None,
    }
}

impl Alpaca {
    fn start_worker(&mut self, reconcile_secs: u64) {
        let mut alpaca = self.venue.config();
        // The symbol map must come from the connection.
        alpaca.symbol_map = Default::default();
        let shutdown = CancellationToken::new();
        let handle = tokio::spawn(account_worker::run(
            WorkerConfig {
                database_url: format!(
                    "postgres://desk_worker:dev@localhost:5432/{}",
                    self.desk.database
                ),
                worker_id: "alp-worker".into(),
                gateway: GatewayKind::AlpacaPaper,
                sim_state_dir: self.desk.dir.path().join("sim"),
                fixtures_dir: repo("fixtures"),
                strategies_dir: repo("strategies"),
                alpaca: Some(alpaca),
                reconcile_interval: Duration::from_secs(reconcile_secs),
                sim_faults: sim::SimFaults::default(),
                decision_deadline: Duration::from_secs(345),
            },
            shutdown.clone(),
        ));
        self.worker = Some((shutdown, handle));
    }

    /// The entry is at the venue and the stream is listening.
    async fn working(&mut self, reconcile_secs: u64) {
        self.start_worker(reconcile_secs);
        self.desk
            .wait_count(&format!("{ENTRY} AND state = 'acknowledged'"), 1, 20)
            .await;
        self.listening().await;
    }

    async fn listening(&self) {
        for _ in 0..400 {
            if self.venue.push.receiver_count() > 0 {
                // The subscription is acknowledged right after the connection.
                tokio::time::sleep(Duration::from_millis(300)).await;
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the worker did not subscribe to trade updates");
    }

    /// Fills at the venue; the returned stream message is not sent yet.
    fn fill(&self, qty: i64, price: &str) -> Value {
        self.venue
            .venue
            .lock()
            .unwrap()
            .fill(&self.client, qty, price)
    }

    /// 16 shares filled, reported on the stream, booked and covered by a native stop.
    async fn partial(&self) {
        let message = self.fill(16, "50.00");
        self.venue.send(&message);
        self.desk.wait_count(EXECUTIONS, 1, 20).await;
        self.desk.wait_count(PROTECTED, 16, 20).await;
    }

    /// `(symbol, qty)` of the venue's working sell stops.
    fn stops(&self) -> Vec<(String, String)> {
        let venue = self.venue.venue.lock().unwrap();
        venue
            .orders
            .iter()
            .filter(|o| o["side"] == "sell" && o["status"] == "new")
            .map(|o| {
                assert_eq!(o["type"], "stop", "{o}");
                (
                    o["symbol"].as_str().unwrap().to_string(),
                    o["qty"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    fn entry_posts(&self) -> usize {
        let venue = self.venue.venue.lock().unwrap();
        venue
            .posts
            .iter()
            .filter(|p| p["client_order_id"] == self.client.as_str())
            .count()
    }

    /// Cash, quantity and breaks agree with `spent` dollars for `shares` shares.
    async fn assert_books(&self, shares: i64, spent: Decimal, released: bool) {
        let (available, reserved) = cash(&self.desk).await;
        assert_eq!(available + reserved, self.opening - spent);
        if released {
            assert_eq!(reserved, dec!(0));
        }
        assert_eq!(
            self.desk
                .count("SELECT SUM(quantity)::bigint FROM desk.execution")
                .await,
            shares
        );
        assert_eq!(
            self.desk
                .count("SELECT held_qty FROM desk.position_episode")
                .await,
            shares
        );
        let pool = storage::connect(
            &format!(
                "postgres://desk_worker:dev@localhost:5432/{}",
                self.desk.database
            ),
            1,
        )
        .await
        .expect("pool");
        let report = account_worker::reconcile::sweep(
            &pool,
            self.desk.ids.tenant,
            self.desk.ids.paper_account,
        )
        .await
        .expect("sweep");
        assert_eq!(report.cash_ledger, report.cash_account, "{report:?}");
        assert!(report.balanced, "{report:?}");
        assert!(
            self.desk.open_breaks().await.is_empty(),
            "{:?}",
            self.desk.open_breaks().await
        );
    }

    /// Waits until the venue works no order (the mock settles cancels a little late and reports
    /// `pending_cancel` first), then asserts it.
    async fn nothing_open(&self) {
        for _ in 0..400 {
            if self.venue.open_orders().is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let open = self.venue.open_orders();
        assert!(open.is_empty(), "orders still open at the venue: {open:?}");
    }

    /// Ends a scenario flat: a user flatten, its fill at the venue, the position closed, and
    /// nothing left open at the venue.
    async fn close_out(&self) {
        let account = self.desk.account();
        let (status, plan) = self
            .desk
            .post(&format!("/v1/accounts/{account}/flatten/preview"), None)
            .await;
        assert_eq!(status, 200, "{plan}");
        let (status, body) = self
            .desk
            .post(
                &format!("/v1/accounts/{account}/flatten"),
                Some(json!({"plan_digest": plan["plan_digest"], "reason": "End of the proof."})),
            )
            .await;
        assert_eq!(status, 202, "{body}");
        self.desk
            .wait_count(
                "SELECT count(*) FROM desk.order_intent
                  WHERE kind = 'flatten' AND state = 'acknowledged'",
                1,
                20,
            )
            .await;
        let flatten = self
            .desk
            .text("SELECT client_order_id FROM desk.order_intent WHERE kind = 'flatten'")
            .await;
        let qty = self
            .desk
            .count("SELECT quantity::bigint FROM desk.order_intent WHERE kind = 'flatten'")
            .await;
        let message = self
            .venue
            .venue
            .lock()
            .unwrap()
            .fill(&flatten, qty, "50.10");
        self.venue.send(&message);
        self.desk
            .wait_count(
                "SELECT count(*) FROM desk.position_episode WHERE state <> 'closed'",
                0,
                20,
            )
            .await;
        self.nothing_open().await;
    }

    async fn stop_worker(&mut self) {
        let (shutdown, handle) = self.worker.take().expect("a running worker");
        shutdown.cancel();
        handle.await.expect("join").expect("worker");
    }
}

/// Partial fill: the venue sees the mapped symbol, the stop follows the filled quantity and the
/// books reconcile.
#[tokio::test(flavor = "multi_thread")]
async fn a_partial_fill_resizes_protection_and_reconciles() {
    let mut a = approved().await;
    a.working(NEVER).await;
    {
        let venue = a.venue.venue.lock().unwrap();
        assert_eq!(venue.posts.len(), 1);
        assert_eq!(venue.posts[0]["symbol"], "AAPL");
        assert_eq!(venue.posts[0]["qty"], "40");
        assert_eq!(venue.posts[0]["client_order_id"], a.client.as_str());
    }

    a.partial().await;
    assert_eq!(a.stops(), [("AAPL".to_string(), "16".to_string())]);

    let more = a.fill(10, "50.02");
    a.venue.send(&more);
    a.desk.wait_count(EXECUTIONS, 2, 20).await;
    a.desk.wait_count(PROTECTED, 26, 20).await;
    assert_eq!(a.stops(), [("AAPL".to_string(), "26".to_string())]);
    // The venue's symbol is booked as the desk's instrument, not as outside activity.
    assert_eq!(
        a.desk
            .text("SELECT instrument_id FROM desk.position_episode")
            .await,
        "SYN:KITE"
    );
    a.assert_books(26, dec!(1300.20), false).await;
    a.close_out().await;
    a.stop_worker().await;
}

/// Cancel after a partial fill: an execution the stream never reported is booked before the
/// reservation is released.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_after_a_partial_books_before_it_releases() {
    let mut a = approved().await;
    a.working(NEVER).await;
    a.partial().await;
    // Filled at the venue; no report arrives.
    a.fill(10, "50.02");

    let (status, body) = a
        .desk
        .post(&format!("/v1/orders/{}/cancel", a.intent), None)
        .await;
    assert!(status == 200 || status == 202, "{status} {body}");
    a.desk
        .wait_count(
            "SELECT count(*) FROM desk.risk_reservation
              WHERE state = 'released' AND remaining_usd = 0",
            1,
            20,
        )
        .await;
    // Booked before the capital became free.
    assert_eq!(a.desk.count(EXECUTIONS).await, 2);
    assert_eq!(
        a.desk
            .count(
                "SELECT count(*) FROM desk.execution e, desk.risk_reservation r
                  WHERE e.received_at < r.released_at"
            )
            .await,
        2
    );
    assert_eq!(
        a.desk
            .count(&format!(
                "{ENTRY} AND state = 'canceled' AND filled_qty = 26"
            ))
            .await,
        1
    );
    a.desk.wait_count(PROTECTED, 26, 20).await;
    assert_eq!(a.stops(), [("AAPL".to_string(), "26".to_string())]);
    a.assert_books(26, dec!(1300.20), true).await;
    a.close_out().await;
    a.stop_worker().await;
}

/// A duplicate client order id proves nothing: the entry is unknown and its capital held until a
/// lookup finds the venue's order. It is never sent again.
#[tokio::test(flavor = "multi_thread")]
async fn a_duplicate_client_order_id_is_held_until_a_lookup_resolves_it() {
    let mut a = approved().await;
    {
        let mut venue = a.venue.venue.lock().unwrap();
        venue.orders.push(json!({
            "id": "00000000-0000-4000-8000-00000000d0d0", "client_order_id": a.client,
            "symbol": "AAPL", "qty": "40", "filled_qty": "0", "status": "new", "side": "buy",
            "type": "limit", "replaced_by": null, "replaces": null,
        }));
        venue.hide_lookups = true;
    }
    a.start_worker(1);
    let unknown = format!("{ENTRY} AND state = 'submission_unknown'");
    a.desk.wait_count(&unknown, 1, 20).await;
    // Several sweeps look the order up and do not find it.
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(a.desk.count(&unknown).await, 1);
    assert_eq!(
        a.desk
            .count(
                "SELECT count(*) FROM desk.dispatch_attempt
                  WHERE event_type = 'entry.ready' AND outcome = 'unknown'"
            )
            .await,
        1
    );
    assert_eq!(
        a.desk
            .count(
                "SELECT count(*) FROM desk.risk_reservation
                  WHERE state = 'held' AND remaining_usd = 2003"
            )
            .await,
        1
    );

    a.venue.venue.lock().unwrap().hide_lookups = false;
    a.desk
        .wait_count(
            &format!(
                "{ENTRY} AND state = 'acknowledged'
                   AND broker_order_id = '00000000-0000-4000-8000-00000000d0d0'"
            ),
            1,
            20,
        )
        .await;
    assert_eq!(a.entry_posts(), 1, "the entry left the desk once");
    assert_eq!(
        a.desk
            .count("SELECT count(*) FROM desk.dispatch_attempt WHERE event_type = 'entry.ready'")
            .await,
        1
    );
    // Nothing filled: the person cancels the entry and nothing stays open at the venue.
    let (status, body) = a
        .desk
        .post(&format!("/v1/orders/{}/cancel", a.intent), None)
        .await;
    assert!(status == 200 || status == 202, "{status} {body}");
    a.desk
        .wait_count(&format!("{ENTRY} AND state = 'canceled'"), 1, 20)
        .await;
    a.nothing_open().await;
    a.stop_worker().await;
}

/// The stream drops in the middle of a partial fill: the reconnect sweep books the missing fill,
/// and its late report changes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_disconnect_during_a_partial_fill_books_the_missing_fill_once() {
    let mut a = approved().await;
    a.working(NEVER).await;
    a.partial().await;

    a.venue.drop_streams();
    let missed = a.fill(10, "50.02");
    // The periodic sweep is an hour away: only the reconnect can deliver it.
    a.desk.wait_count(EXECUTIONS, 2, 20).await;
    a.desk.wait_count(PROTECTED, 26, 20).await;
    a.listening().await;
    a.venue.send(&missed);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(a.desk.count(EXECUTIONS).await, 2);
    assert_eq!(
        a.desk.count(&format!("{ENTRY} AND filled_qty = 26")).await,
        1
    );
    assert_eq!(a.stops(), [("AAPL".to_string(), "26".to_string())]);
    a.assert_books(26, dec!(1300.20), false).await;
    a.close_out().await;
    a.stop_worker().await;
}
