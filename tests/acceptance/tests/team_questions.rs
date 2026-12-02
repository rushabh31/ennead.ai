//! Team questions against a whole desk (docs/superpowers/specs/2026-12-01-team-questions.md):
//! `askTeamQuestion` (service token), `listRunQuestions` and `answerRunQuestion`, recorded for
//! `tests/contract/openapi_conformance.py`. Paper only; no worker is needed.
mod common;

use common::*;
use reqwest::Method;
use serde_json::{json, Value};

#[test]
fn worker_process() {
    common::worker_process();
}

#[tokio::test(flavor = "multi_thread")]
async fn team_question_is_asked_listed_and_answered_once() {
    let desk = Desk::start().await;
    let run = desk.seed_run().await;
    let path = format!("/internal/v1/runs/{run}/questions");
    let ask = json!({
        "question_id": "q-00000000000000aa", "kind": "question",
        "question": "Hold the position through the close?", "options": ["hold", "exit"],
        "default": "exit", "deadline_s": 600
    });
    let response = desk
        .http
        .post(format!("{}{path}", desk.base))
        .bearer_auth("acceptance-service-token")
        .header("x-desk-tenant", desk.ids.tenant.to_string())
        .json(&ask)
        .send()
        .await
        .expect("ask");
    let status = response.status().as_u16();
    let asked: Value = response.json().await.expect("ask body");
    record("POST", &path, status, &asked);
    assert_eq!(status, 200, "{asked}");
    assert_eq!(asked["status"], "open");

    let listed = desk.get(&format!("/v1/runs/{run}/questions")).await;
    assert_eq!(listed["items"][0]["question_id"], "q-00000000000000aa");
    assert_eq!(listed["items"][0]["status"], "open");

    let answer = format!("/v1/runs/{run}/questions/q-00000000000000aa/answer");
    let (status, bad) = desk
        .post(&answer, Some(json!({"answer": "sell it all"})))
        .await;
    assert_eq!(status, 422, "{bad}");
    let (status, done) = desk.post(&answer, Some(json!({"answer": "hold"}))).await;
    assert_eq!(status, 200, "{done}");
    assert_eq!(
        (done["answer"].as_str(), done["answered_by"].as_str()),
        (Some("hold"), Some("user"))
    );
    let (status, twice) = desk
        .send(Method::POST, &answer, Some(json!({"answer": "exit"})), &[])
        .await;
    assert_eq!(status, 409, "{twice}");
    // The answer released the question's one job (no second job: a run's jobs run in order).
    desk.wait_count(
        "SELECT count(*) FROM desk.research_job WHERE kind = 'run.answer' AND next_attempt_at <= now()",
        1,
        5,
    )
    .await;
    desk.wait_count(
        "SELECT count(*) FROM desk.research_job WHERE kind = 'run.answer'",
        1,
        5,
    )
    .await;
}
