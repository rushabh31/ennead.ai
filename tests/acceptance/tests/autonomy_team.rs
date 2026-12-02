//! The autonomous team end to end, on the paper simulator: with `DESK_AUTONOMOUS_TEAM=enabled`
//! on the research worker, the seeded full-team run is researched and proposed by the team
//! (fixture desk: no model call), a person approves it on the desk, and Rust executes, supervises
//! and books it. The economics must equal the fixed graph's, because every term is Rust's.
//!
//! Paper only. Nothing here talks to a real venue or a real model provider.
mod common;

use common::*;
use std::time::Duration;

#[test]
fn worker_process() {
    common::worker_process();
}

#[tokio::test(flavor = "multi_thread")]
async fn team_researches_proposes_and_the_desk_trades_it() {
    let mut desk = Desk::start().await;
    let run = desk.seed_run().await;
    desk.start_worker(&[]);
    desk.start_research(&[("DESK_AUTONOMOUS_TEAM", "enabled")]);
    desk.wait_status(&run, "Review ready", 30).await;

    // the proposal came from the team: the fixed graph's thread never started
    let log = std::fs::read_to_string(desk.dir.path().join("research.log")).unwrap_or_default();
    assert!(
        log.contains("autonomous team ended proposed"),
        "research log: {log}"
    );

    let decision = desk.decision_of(&run).await;
    let (status, disposition) = desk.approve(&decision).await;
    assert_eq!(status, 200, "{disposition}");

    // Rust alone carries the trade to flat: stop, scale-out, trailing exit, booking.
    let account = desk.account();
    let mut summary = serde_json::Value::Null;
    for _ in 0..600 {
        summary = desk.get(&format!("/v1/accounts/{account}/summary")).await;
        if summary["cash"] == "25912.00" && summary["open_shares"] == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(summary["cash"], "25912.00", "{summary}");
    assert_eq!(summary["open_shares"], 0, "{summary}");
    // the team run's outcome review is recorded, so the receipt becomes final
    let mut receipt = serde_json::Value::Null;
    for _ in 0..300 {
        let (status, body) = desk
            .send(
                reqwest::Method::GET,
                &format!("/v1/runs/{run}/receipt"),
                None,
                &[],
            )
            .await;
        if status == 200 && body["status"] == "final" {
            receipt = body;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(!receipt.is_null(), "no final receipt");
    assert!(
        desk.open_breaks().await.is_empty(),
        "{:?}",
        desk.open_breaks().await
    );
}

/// The challenger objects (fixture drill), so code makes the team ask a person. The question is
/// readable on the public API, the answer resumes the team, and only then is a plan proposed.
#[tokio::test(flavor = "multi_thread")]
async fn a_hard_objection_waits_for_a_person_and_the_answer_resumes_the_team() {
    let mut desk = Desk::start().await;
    let run = desk.seed_run().await;
    desk.start_worker(&[]);
    desk.start_research(&[
        ("DESK_AUTONOMOUS_TEAM", "enabled"),
        ("DESK_TEAM_FIXTURE_OBJECTION", "hard"),
    ]);

    let mut question = serde_json::Value::Null;
    for _ in 0..300 {
        let list = desk.get(&format!("/v1/runs/{run}/questions")).await;
        if let Some(q) = list["items"].as_array().and_then(|a| a.first()) {
            question = q.clone();
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(question["kind"], "override_objection", "{question}");
    assert_eq!(question["status"], "open", "{question}");
    assert_eq!(question["default"], "Stand down", "{question}");

    // nothing is proposed while the question is open
    tokio::time::sleep(Duration::from_secs(2)).await;
    let before = desk.run_of(&run).await;
    assert_ne!(before["status"], "Review ready", "{before}");

    let id = question["question_id"].as_str().unwrap();
    let (status, body) = desk
        .post(
            &format!("/v1/runs/{run}/questions/{id}/answer"),
            Some(serde_json::json!({ "answer": "Propose anyway" })),
        )
        .await;
    assert_eq!(status, 200, "{body}");

    desk.wait_status(&run, "Review ready", 30).await;
    let decision = desk.decision_of(&run).await;
    let (status, disposition) = desk.approve(&decision).await;
    assert_eq!(status, 200, "{disposition}");
    let account = desk.account();
    let mut summary = serde_json::Value::Null;
    for _ in 0..600 {
        summary = desk.get(&format!("/v1/accounts/{account}/summary")).await;
        if summary["cash"] == "25912.00" && summary["open_shares"] == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(summary["cash"], "25912.00", "{summary}");
}

/// The team in the trade: after the entry fills, the position monitor agent wakes, reads the
/// position and (fixture drill) asks the desk to exit. Rust queues, dispatches and books the
/// exit; the agent never places an order.
#[tokio::test(flavor = "multi_thread")]
async fn the_monitor_agent_asks_to_exit_and_rust_flattens_the_position() {
    let mut desk = Desk::start().await;
    let run = desk.seed_run().await;
    desk.start_worker(&[]);
    desk.start_research(&[
        ("DESK_AUTONOMOUS_TEAM", "enabled"),
        ("DESK_TEAM_FIXTURE_EXIT", "all"),
    ]);
    desk.wait_status(&run, "Review ready", 30).await;
    let decision = desk.decision_of(&run).await;
    // The monitor wakes once the entry has filled, and an agent exit is taken only on Automatic
    // execution (W9): the session is held before the fill until the owner has switched the
    // mandate. The entry itself was proposed and is approved under review, as seeded.
    desk.hold_at_bar(11).await;
    let (status, disposition) = desk.approve(&decision).await;
    assert_eq!(status, 200, "{disposition}");
    desk.execute(
        "UPDATE desk.mandate_version v SET authority = 'auto_paper'
           FROM desk.mandate m
          WHERE v.tenant_id = m.tenant_id AND v.mandate_id = m.mandate_id
            AND v.revision = m.active_revision",
    )
    .await;
    desk.release_hold().await;

    // the exit on record was requested by the team's monitor, exactly once
    desk.wait_count(
        "SELECT count(*) FROM desk.trace_event WHERE producer_key = 'agent_exit'",
        1,
        60,
    )
    .await;
    desk.wait_count(
        "SELECT count(*) FROM desk.position_episode WHERE state = 'closed' AND held_qty = 0",
        1,
        60,
    )
    .await;
    let account = desk.account();
    let summary = desk.get(&format!("/v1/accounts/{account}/summary")).await;
    assert_eq!(summary["open_shares"], 0, "{summary}");
    assert!(
        desk.open_breaks().await.is_empty(),
        "{:?}",
        desk.open_breaks().await
    );
}
