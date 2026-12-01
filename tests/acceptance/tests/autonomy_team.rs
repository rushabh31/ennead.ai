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
