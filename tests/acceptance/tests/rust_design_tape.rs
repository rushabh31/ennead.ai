//! AC1 (plan 2026-12-04 wave 3): the Rust design's records end to end on the existing
//! `earnings-session` fixture and the simulator, with the real account worker. Paper only.
//! After one run: the risk decision with its binding limit and its `risk.reserved` trace line. A
//! held entry ends as one missed-opportunity row. Operator commands `TakeProfitPercent` and
//! `CloseAll`, a repeat with the same key, and a worker restart between acceptance and fill, each
//! reaching `Completed` through the worker's own booking/supervise path (never by calling
//! `position_commands::advance`). The 16G invariants are asserted with the fixture's own prices;
//! the spec's dollar figures are proven in `crates/ledger/tests/rust_design_tape.rs` and SIM1.
mod common;

use common::*;
use reqwest::Method;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

#[test]
fn worker_process() {
    common::worker_process();
}

async fn proposal(desk: &Desk) -> (String, Value) {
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
    assert_eq!(decision["status"], "pending_approval", "{decision}");
    (run, decision)
}

/// Moves the session hold to `bar` and lets the clock run up to it.
async fn hold_next(desk: &Desk, bar: i32) {
    desk.hold_at_bar(bar).await;
    desk.execute("UPDATE desk.run_clock SET paused = false")
        .await;
}

async fn command(desk: &Desk, episode: &str, key: &str, body: Value) -> (u16, Value) {
    desk.send(
        Method::POST,
        &format!("/v1/positions/{episode}/operator-commands"),
        Some(body),
        &[("Idempotency-Key", key)],
    )
    .await
}

/// Polls `listOperatorCommands` until the command reports `wanted`.
async fn wait_command(desk: &Desk, episode: &str, command: &str, wanted: &str, secs: u64) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        let list = desk
            .get(&format!("/v1/positions/{episode}/operator-commands"))
            .await;
        let found = list["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["command_id"] == command)
            .unwrap_or_else(|| panic!("{list}"))["status"]
            .clone();
        if found == wanted {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "command {command} did not reach {wanted} in {secs} s: {list}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The sell the command placed: its intent is filled and its executions sum to its quantity.
async fn assert_command_sold(desk: &Desk, command: &str, qty: i64) {
    let sold = desk
        .count(&format!(
            "SELECT count(*) FROM desk.position_command_event e
               JOIN desk.order_intent i ON i.intent_id = (e.detail->>'intent_id')::uuid
              WHERE e.command_id = '{command}' AND i.kind = 'exit' AND i.side = 'sell'
                AND i.state = 'filled' AND i.filled_qty = {qty}
                AND (SELECT sum(quantity) FROM desk.execution x
                      WHERE x.intent_id = i.intent_id) = {qty}"
        ))
        .await;
    assert_eq!(
        sold, 1,
        "command {command} sold {qty} shares through one filled exit"
    );
}

/// 16G: one position, realized means filled, no duplicate order, flat only when reconciled.
async fn assert_16g(desk: &Desk, run: &str, entered: i64) {
    assert_eq!(
        desk.count(&format!(
            "SELECT count(*) FROM desk.position_episode WHERE run_id = '{run}'"
        ))
        .await,
        1,
        "one position"
    );
    assert_eq!(
        desk.count(
            "SELECT count(*) FROM desk.order_intent i
              WHERE i.filled_qty <> COALESCE((SELECT sum(quantity) FROM desk.execution x
                                               WHERE x.intent_id = i.intent_id), 0)"
        )
        .await,
        0,
        "every filled quantity is backed by executions"
    );
    assert_eq!(
        desk.count(
            "SELECT COALESCE(sum(quantity), 0)::bigint FROM desk.execution WHERE side = 'buy'"
        )
        .await,
        entered
    );
    assert_eq!(
        desk.count(
            "SELECT COALESCE(sum(quantity), 0)::bigint FROM desk.execution WHERE side = 'sell'"
        )
        .await,
        entered,
        "sold exactly what was bought: no duplicate exit"
    );
    assert_eq!(
        desk.count("SELECT count(*) - count(DISTINCT broker_execution_id) FROM desk.execution")
            .await,
        0
    );
    assert_eq!(
        desk.count(&format!(
            "SELECT count(*) FROM desk.position_episode
              WHERE run_id = '{run}' AND state = 'closed' AND held_qty = 0"
        ))
        .await,
        1
    );
    assert!(
        desk.open_breaks().await.is_empty(),
        "{:?}",
        desk.open_breaks().await
    );
}

/// After one paper run the authorised risk decision names its binding cap, the cap equals the
/// sized quantity, and the `risk.reserved` trace line carries the same binding.
#[tokio::test(flavor = "multi_thread")]
async fn rust_design_tape_run_records_the_risk_decision_and_its_trace_line() {
    let mut desk = Desk::start().await;
    desk.start_worker(&[]);
    let (run, decision) = proposal(&desk).await;
    assert_eq!(desk.approve(&decision).await.0, 200);
    desk.wait_status(&run, "Closed", 60).await;

    let id = decision["decision_id"].as_str().unwrap();
    let (binding, quantity, cap): (Option<String>, i64, Option<i64>) = sqlx::query_as(
        "SELECT binding, quantity, (caps->>binding)::bigint FROM desk.risk_decision
          WHERE decision_id = $1::uuid AND authorized ORDER BY recorded_at DESC LIMIT 1",
    )
    .bind(id)
    .fetch_one(&desk.owner)
    .await
    .expect("an authorised risk decision for the approved decision");
    let binding = binding.expect("the binding limit is named");
    assert!(quantity > 0);
    assert_eq!(cap, Some(quantity), "the binding cap sized the quantity");
    let reserved: Value = sqlx::query_scalar(
        "SELECT payload FROM desk.trace_event
          WHERE run_id = $1::uuid AND event_type = 'risk.reserved'",
    )
    .bind(&run)
    .fetch_one(&desk.owner)
    .await
    .expect("one risk.reserved line");
    assert_eq!(reserved["binding"], binding.as_str(), "{reserved}");
    assert_eq!(reserved["quantity"], quantity, "{reserved}");
    assert_eq!(
        desk.count(&format!(
            "SELECT count(*) FROM desk.risk_decision
              WHERE run_id = '{run}' AND NOT authorized"
        ))
        .await,
        0
    );
}

/// The funnel row of a run. Blocked by design: only Market runs and the market scan archive a
/// funnel row (S1, proven in services/account-worker/tests/market_scan.rs); a fixture run has no scan.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "BLOCKER: a fixture run writes no desk.selection_funnel row; funnel::archive is called only by storage::market_runs::start_market_run and account-worker market_scan"]
async fn rust_design_tape_run_records_its_funnel_row() {
    let mut desk = Desk::start().await;
    desk.start_worker(&[]);
    let (run, decision) = proposal(&desk).await;
    assert_eq!(desk.approve(&decision).await.0, 200);
    desk.wait_status(&run, "Closed", 60).await;
    assert_eq!(
        desk.count(&format!(
            "SELECT count(*) FROM desk.selection_funnel WHERE run_id = '{run}' AND qualified"
        ))
        .await,
        1
    );
}

/// An approved entry held at send time (its mandate paused) whose intent expiry passes unsent
/// ends as exactly one missed-opportunity row and one `entry.skipped` line; nothing is sent.
#[tokio::test(flavor = "multi_thread")]
async fn rust_design_tape_a_held_entry_ends_as_one_missed_opportunity() {
    let mut desk = Desk::start().await;
    let (run, decision) = proposal(&desk).await;
    assert_eq!(desk.approve(&decision).await.0, 200);
    let (status, paused) = desk
        .post(
            &format!("/v1/mandates/{}/pause", desk.mandate()),
            Some(json!({"paused": true})),
        )
        .await;
    assert_eq!(status, 200, "{paused}");
    desk.start_worker(&[]);
    // The session runs to its last bar with the entry held: a blocked entry is not even claimed,
    // so it is never sent and makes no attempt.
    desk.wait_count(
        "SELECT count(*) FROM desk.run_clock WHERE bar >= last_bar",
        1,
        30,
    )
    .await;
    assert_eq!(
        desk.count(
            "SELECT count(*) FROM desk.order_intent WHERE kind = 'entry' AND state = 'ready'"
        )
        .await,
        1
    );
    assert_eq!(
        desk.count("SELECT count(*) FROM desk.dispatch_attempt")
            .await,
        0
    );
    // Induced: the wall-clock intent expiry passes while the entry is held.
    desk.execute(
        "UPDATE desk.order_intent SET expires_at = clock_timestamp() - interval '1 s'
          WHERE kind = 'entry'",
    )
    .await;
    desk.wait_count("SELECT count(*) FROM desk.missed_opportunity", 1, 30)
        .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(
        desk.count(&format!(
            "SELECT count(*) FROM desk.missed_opportunity
              WHERE run_id = '{run}' AND code = 'ENTRY_EXPIRED' AND refusals = 0"
        ))
        .await,
        1
    );
    assert_eq!(
        desk.count(&format!(
            "SELECT count(*) FROM desk.trace_event
              WHERE run_id = '{run}' AND event_type = 'entry.skipped'"
        ))
        .await,
        1
    );
    assert_eq!(desk.count("SELECT count(*) FROM desk.execution").await, 0);
    assert_eq!(
        desk.count("SELECT count(*) FROM desk.position_episode")
            .await,
        0
    );
    assert_eq!(
        desk.count(
            "SELECT count(*) FROM desk.dispatch_attempt
              WHERE outcome <> 'rejected' OR native_status <> 'expired_before_dispatch'"
        )
        .await,
        0,
        "nothing was sent"
    );
}

/// `TakeProfitPercent` then `CloseAll` on the fixture's held position, a repeat of the first with
/// the same key, and a worker restart between the CloseAll's acceptance and its fill. Each
/// command completes through the worker's booking and supervise path.
#[tokio::test(flavor = "multi_thread")]
async fn rust_design_tape_operator_commands_complete_through_booking() {
    let mut desk = Desk::start().await;
    desk.start_worker(&[]);
    let (run, decision) = proposal(&desk).await;
    desk.hold_at_bar(13).await;
    assert_eq!(desk.approve(&decision).await.0, 200);
    desk.wait_count(
        "SELECT count(*) FROM desk.position_episode WHERE state = 'open' AND held_qty = 40",
        1,
        30,
    )
    .await;
    let episode = desk
        .text(&format!(
            "SELECT episode_id::text FROM desk.position_episode WHERE run_id = '{run}'"
        ))
        .await;

    // TakeProfitPercent 50%: 20 of 40 shares.
    let take = json!({"action": "TakeProfitPercent", "percent_bp": 5000, "expected_held_qty": 40});
    let (status, accepted) = command(&desk, &episode, "ac1-take-profit", take.clone()).await;
    assert_eq!(status, 202, "{accepted}");
    assert_eq!(accepted["accepted_start_qty"], 40, "{accepted}");
    assert_eq!(accepted["desired_residual_qty"], 20, "{accepted}");
    let take_id = accepted["command_id"].as_str().unwrap().to_string();
    let exits = "SELECT count(*) FROM desk.order_intent WHERE kind = 'exit'";
    let placed = desk.count(exits).await;
    // A repeat with the same key and body is the stored receipt: no new command, no new order.
    let (status, again) = command(&desk, &episode, "ac1-take-profit", take).await;
    assert_eq!(status, 200, "{again}");
    assert_eq!(again["command_id"], take_id.as_str(), "{again}");
    assert_eq!(desk.count(exits).await, placed);
    assert_eq!(
        desk.count("SELECT count(*) FROM desk.position_command")
            .await,
        1
    );

    hold_next(&desk, 14).await;
    wait_command(&desk, &episode, &take_id, "Completed", 30).await;
    assert_command_sold(&desk, &take_id, 20).await;
    let held = desk
        .count(&format!(
            "SELECT held_qty FROM desk.position_episode WHERE run_id = '{run}'"
        ))
        .await;
    assert_eq!(held, 20);

    // CloseAll accepted while no worker runs; the restarted worker sends and books it.
    desk.kill_worker().await;
    let (status, close) = command(
        &desk,
        &episode,
        "ac1-close-all",
        json!({"action": "CloseAll", "expected_held_qty": held}),
    )
    .await;
    assert_eq!(status, 202, "{close}");
    assert_eq!(close["desired_residual_qty"], 0, "{close}");
    let close_id = close["command_id"].as_str().unwrap().to_string();
    assert_eq!(
        desk.count(&format!(
            "SELECT count(*) FROM desk.position_command_event e
               JOIN desk.order_intent i ON i.intent_id = (e.detail->>'intent_id')::uuid
              WHERE e.command_id = '{close_id}' AND i.filled_qty = 0"
        ))
        .await,
        1,
        "accepted, not yet filled"
    );
    desk.start_worker(&[]);
    hold_next(&desk, 15).await;
    wait_command(&desk, &episode, &close_id, "Completed", 40).await;
    assert_command_sold(&desk, &close_id, held).await;
    desk.release_hold().await;
    desk.wait_status(&run, "Closed", 30).await;
    assert_16g(&desk, &run, 40).await;
    assert_eq!(
        desk.count(&format!(
            "SELECT count(*) FROM desk.trace_event
              WHERE run_id = '{run}' AND event_type = 'operator.command'"
        ))
        .await,
        2,
        "one line per command, none for the repeat"
    );
}
