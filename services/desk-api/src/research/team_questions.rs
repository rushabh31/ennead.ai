//! Team questions through the router: `askTeamQuestion` (service token), `listRunQuestions` and
//! `answerRunQuestion` (a signed-in person). Handlers run on a `desk_api` pool.
#![cfg(feature = "testkit")]

use crate::testkit::TestApp;
use axum::http::StatusCode;
use serde_json::{json, Value};
use sqlx::PgPool;
use storage::seed;
use storage::testkit::second_tenant;

async fn started(app: &TestApp) -> String {
    let path = format!("/v1/mandates/{}/runs", app.seeded.ids.mandate);
    let (status, run) = app
        .post(
            &path,
            json!({"fixture": "earnings-session"}),
            &[("idempotency-key", "team-question-run")],
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{run}");
    run["run_id"].as_str().unwrap().to_string()
}

fn body(id: &str, deadline_s: i64) -> Value {
    json!({
        "question_id": id, "kind": "question", "question": "Widen the stop?",
        "options": ["yes", "no"], "default": "no", "deadline_s": deadline_s
    })
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn ask_list_answer_roundtrip_and_exactly_once(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run = started(&app).await;
    let ask = format!("/internal/v1/runs/{run}/questions");
    let (status, asked) = app
        .internal_post(&ask, body("q-0000000000000001", 600))
        .await;
    assert_eq!(status, StatusCode::OK, "{asked}");
    assert_eq!(asked["status"], "open");
    assert!(asked["deadline_at"].is_string());
    assert!(asked.get("answer").is_none() && asked.get("timed_out").is_none());
    // Idempotent on question_id.
    let (status, again) = app.internal_post(&ask, body("q-0000000000000001", 5)).await;
    assert_eq!((status, &again), (StatusCode::OK, &asked));

    let list = format!("/v1/runs/{run}/questions");
    let (status, listed) = app.get(&list).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let item = &listed["items"][0];
    assert_eq!(listed["items"].as_array().unwrap().len(), 1);
    assert_eq!(item["question_id"], "q-0000000000000001");
    assert_eq!(item["default"], "no");
    assert_eq!(item["options"], json!(["yes", "no"]));
    assert_eq!(item["status"], "open");
    assert!(item["answer"].is_null() && item["answered_by"].is_null());

    let path = format!("/v1/runs/{run}/questions/q-0000000000000001/answer");
    let (status, bad) = app.post(&path, json!({"answer": "maybe"}), &[]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
    let (status, ok) = app.post(&path, json!({"answer": "yes"}), &[]).await;
    assert_eq!(status, StatusCode::OK, "{ok}");
    assert_eq!(
        (
            ok["status"].as_str(),
            ok["answer"].as_str(),
            ok["answered_by"].as_str()
        ),
        (Some("answered"), Some("yes"), Some("user"))
    );
    let (status, twice) = app.post(&path, json!({"answer": "no"}), &[]).await;
    assert_eq!(status, StatusCode::CONFLICT, "{twice}");
    assert!(twice["message"]
        .as_str()
        .unwrap()
        .starts_with("ALREADY_ANSWERED"));
    let jobs: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM desk.research_job
          WHERE kind = 'run.answer' AND next_attempt_at <= now()",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(jobs, 1); // the question's one job, released by the answer

    let (_, answered) = app
        .internal_post(&ask, body("q-0000000000000001", 600))
        .await;
    assert_eq!(
        (answered["status"].as_str(), answered["answer"].as_str()),
        (Some("answered"), Some("yes"))
    );
    assert!(answered.get("timed_out").is_none());
    let (status, missing) = app
        .post(
            &format!("/v1/runs/{run}/questions/q-nope/answer"),
            json!({"answer": "yes"}),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn ask_refusals_scopes_and_deadline(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run = started(&app).await;
    let ask = format!("/internal/v1/runs/{run}/questions");
    let mut bad = body("q-1", 600);
    bad["default"] = json!("maybe");
    let (status, err) = app.internal_post(&ask, bad).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    let (status, err) = app.internal_post(&ask, body("q-1", 3601)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    let unknown = format!("/internal/v1/runs/{}/questions", uuid::Uuid::new_v4());
    let (status, err) = app.internal_post(&unknown, body("q-1", 600)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{err}");
    // The service token never answers; a user session never asks.
    let path = format!("/v1/runs/{run}/questions/q-1/answer");
    let service = format!("Bearer {}", app.service_token);
    let (status, _) = app
        .post(
            &path,
            json!({"answer": "yes"}),
            &[("authorization", &service)],
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = app.post(&ask, body("q-9", 600), &[]).await;
    assert!(
        status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN,
        "{status}"
    );
    // A reader without trade:approve can list but not answer.
    let ids = &app.seeded.ids;
    let token = seed::issue_session(&app.pool, ids.tenant, ids.user, &["research:read"], 1)
        .await
        .unwrap();
    let bearer = format!("Bearer {token}");
    app.internal_post(&ask, body("q-2", 600)).await;
    let (status, _) = app
        .request(
            axum::http::Method::GET,
            &format!("/v1/runs/{run}/questions"),
            None,
            &[("authorization", &bearer)],
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = app
        .post(
            &format!("/v1/runs/{run}/questions/q-2/answer"),
            json!({"answer": "yes"}),
            &[("authorization", &bearer)],
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // Past the deadline: listed as the default's timeout, answering is 409.
    app.internal_post(&ask, body("q-3", 1)).await;
    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
    let (_, listed) = app.get(&format!("/v1/runs/{run}/questions")).await;
    let q3 = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["question_id"] == "q-3")
        .unwrap();
    assert_eq!(
        (
            q3["status"].as_str(),
            q3["answer"].as_str(),
            q3["answered_by"].as_str()
        ),
        (Some("answered"), Some("no"), Some("timeout"))
    );
    let (status, late) = app
        .post(
            &format!("/v1/runs/{run}/questions/q-3/answer"),
            json!({"answer": "yes"}),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{late}");
    let (_, timed) = app.internal_post(&ask, body("q-3", 600)).await;
    assert_eq!(timed["timed_out"], true);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn questions_do_not_cross_tenants(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run = started(&app).await;
    let ask = format!("/internal/v1/runs/{run}/questions");
    app.internal_post(&ask, body("q-1", 600)).await;
    let other = second_tenant(&app.pool).await;
    let bearer = format!("Bearer {}", other.token);
    let (status, _) = app
        .request(
            axum::http::Method::GET,
            &format!("/v1/runs/{run}/questions"),
            None,
            &[("authorization", &bearer)],
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = app
        .post(
            &format!("/v1/runs/{run}/questions/q-1/answer"),
            json!({"answer": "yes"}),
            &[("authorization", &bearer)],
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
