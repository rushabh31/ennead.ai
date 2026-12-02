//! The team in the trade (docs/superpowers/specs/2026-12-01-team-in-trade.md) against a whole
//! desk: `requestRunExit` (service token) queues the supervisor's own exit for a held position;
//! the account worker dispatches and books it once and the account ends flat with a balanced
//! ledger. Recorded for `tests/contract/openapi_conformance.py`. Paper only.
mod common;

use common::*;
use serde_json::{json, Value};

/// The seeded mandate's active revision on Automatic execution (`auto_paper`).
const AUTOMATIC: &str = "UPDATE desk.mandate_version v SET authority = 'auto_paper'
       FROM desk.mandate m
      WHERE v.tenant_id = m.tenant_id AND v.mandate_id = m.mandate_id
        AND v.revision = m.active_revision";

#[test]
fn worker_process() {
    common::worker_process();
}

async fn exit(desk: &Desk, run: &str, body: Value) -> (u16, Value) {
    let path = format!("/internal/v1/runs/{run}/exit");
    let response = desk
        .http
        .post(format!("{}{path}", desk.base))
        .bearer_auth("acceptance-service-token")
        .header("x-desk-tenant", desk.ids.tenant.to_string())
        .json(&body)
        .send()
        .await
        .expect("exit");
    let status = response.status().as_u16();
    let body: Value = response.json().await.expect("exit body");
    record("POST", &path, status, &body);
    (status, body)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_exit_flattens_the_position_and_books_once() {
    let mut desk = Desk::start().await;
    desk.start_worker(&[]);
    let run = desk
        .start_run(
            &desk.mandate(),
            json!({"fixture": "earnings-session", "variant": "baseline", "pace_mode": "instant"}),
        )
        .await["run_id"]
        .as_str()
        .unwrap()
        .to_string();
    let decision = desk.decision_of(&run).await;
    desk.hold_at_bar(13).await;
    assert_eq!(desk.approve(&decision).await.0, 200);
    desk.wait_count(
        "SELECT count(*) FROM desk.position_episode WHERE state = 'open' AND held_qty = 40",
        1,
        30,
    )
    .await;

    // W9: the seeded mandate is on "Review every proposal": a person approves its orders, so the
    // monitor's exit is refused with a trace line and nothing is queued.
    let (status, refused) = exit(&desk, &run, json!({"quantity": 40, "reason": "on review"})).await;
    assert_eq!(status, 409, "{refused}");
    assert!(
        refused["message"]
            .as_str()
            .unwrap_or_default()
            .starts_with("REVIEW_REQUIRED"),
        "{refused}"
    );
    assert_eq!(
        desk.count("SELECT count(*) FROM desk.order_intent WHERE kind = 'exit'")
            .await,
        0
    );
    assert_eq!(
        desk.count(
            "SELECT count(*) FROM desk.trace_event WHERE producer_key = 'agent_exit_refused'"
        )
        .await,
        1
    );
    // The owner switches the mandate to Automatic execution (the approval above already
    // happened under review): from here the test is about the exit's mechanics.
    desk.execute(AUTOMATIC).await;

    let (status, bad) = exit(&desk, &run, json!({"quantity": 41, "reason": "too many"})).await;
    assert_eq!(status, 422, "{bad}");
    let (status, queued) = exit(
        &desk,
        &run,
        json!({"quantity": 40, "reason": "failed breakout"}),
    )
    .await;
    assert_eq!(status, 200, "{queued}");
    assert_eq!(queued, json!({"queued": true, "quantity": 40}));
    // A repeat returns the stored result and queues nothing.
    let (status, again) = exit(&desk, &run, json!({"quantity": 10, "reason": "again"})).await;
    assert_eq!((status, &again), (200, &queued));
    assert_eq!(
        desk.count("SELECT count(*) FROM desk.order_intent WHERE kind = 'exit'")
            .await,
        1
    );

    desk.release_hold().await;
    desk.wait_status(&run, "Closed", 30).await;
    desk.wait_count(
        "SELECT count(*) FROM desk.position_episode WHERE state = 'closed' AND held_qty = 0",
        1,
        20,
    )
    .await;
    assert_eq!(
        desk.count("SELECT count(*) FROM desk.trace_event WHERE producer_key = 'agent_exit'")
            .await,
        1
    );
    assert!(
        desk.open_breaks().await.is_empty(),
        "{:?}",
        desk.open_breaks().await
    );
    // The position is closed: a repeat still returns the stored result, with its stored quantity
    // (never 0), and queues nothing.
    let (status, after) = exit(&desk, &run, json!({"quantity": 1, "reason": "after close"})).await;
    assert_eq!((status, &after), (200, &queued));
    assert_eq!(
        desk.count("SELECT count(*) FROM desk.order_intent WHERE kind = 'exit'")
            .await,
        1
    );
    // An unknown run is 404.
    let (status, _) = exit(
        &desk,
        &uuid::Uuid::new_v4().to_string(),
        json!({"quantity": 1, "reason": "x"}),
    )
    .await;
    assert_eq!(status, 404);
}
