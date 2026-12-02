//! Round 3, W3-MODELS through the router, as `desk_api`: an unverified connection serves no
//! credential (R-F F4), a connection in use cannot be retargeted (F4), and a pending usage
//! attempt can be settled at its reserved upper bound (F10).
use crate::testkit::TestApp;
use crate::trading::plan_options::pending_on;
use axum::http::{Method, StatusCode};
use domain::enums::FixtureId;
use serde_json::{json, Value};
use sqlx::PgPool;

fn provider_input(endpoint: &str) -> Value {
    json!({"name": "Real Groq", "type": "Groq", "endpoint": endpoint, "method": "session",
           "key": "gsk-demo-secret", "models": "llama-3.3-70b-versatile"})
}

fn credential(id: &str) -> String {
    format!("/internal/v1/providers/{id}/credential")
}

async fn probe(app: &TestApp, id: &str) -> String {
    let path = format!("/v1/providers/{id}/probe");
    let (status, body) = app.request(Method::POST, &path, None, &[]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["last_check"]["check_id"].as_str().unwrap().to_string()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn research_models_an_unverified_connection_serves_no_credential(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (status, created) = app
        .post(
            "/v1/providers",
            provider_input("https://api.groq.com/openai/v1"),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap().to_string();
    assert_eq!(created["verified"], false);

    // Saved, never checked: a role pinned to it gets no credential (it falls to its fallback
    // route or abstains PROVIDER_OUTAGE).
    let (status, body) = app.internal_get(&credential(&id)).await;
    assert_eq!(
        (status, &body["code"]),
        (StatusCode::CONFLICT, &json!("NO_CREDENTIAL")),
        "{body}"
    );
    assert_eq!(
        body["message"],
        "The provider connection is not verified. Test the connection first."
    );
    assert!(body.get("key").is_none());

    // The check itself is served while it is queued.
    let check = probe(&app, &id).await;
    let (status, body) = app.internal_get(&credential(&id)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["key"], "gsk-demo-secret");

    // A failed check leaves the connection unverified and closed again.
    let result = |passed: bool, detail: Value| json!({"passed": passed, "detail": detail, "cost_usd": "0", "usage_attempt_ids": []});
    let path = format!("/internal/v1/model-checks/{check}/result");
    let (status, body) = app
        .internal_post(&path, result(false, json!({"error": "auth"})))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _) = app.internal_get(&credential(&id)).await;
    assert_eq!(status, StatusCode::CONFLICT);

    // A passed check verifies it, and the provider's own model list becomes selectable.
    let check = probe(&app, &id).await;
    let path = format!("/internal/v1/model-checks/{check}/result");
    let models =
        json!({"models": ["openai/gpt-oss-120b", "llama-3.3-70b-versatile"], "model_count": 2});
    let (status, body) = app.internal_post(&path, result(true, models)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = app.internal_get(&credential(&id)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, list) = app.get("/v1/providers").await;
    let row = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == id.as_str())
        .unwrap();
    assert_eq!(row["verified"], true);
    assert_eq!(
        row["models"],
        json!(["llama-3.3-70b-versatile", "openai/gpt-oss-120b"])
    );
    // Reasoning is a property of the model: only the one known to accept it has the control.
    for (model, kind) in [
        ("openai/gpt-oss-120b", "effort"),
        ("llama-3.3-70b-versatile", "none"),
    ] {
        let model = model.replace('/', "%2F");
        let (status, caps) = app
            .get(&format!("/v1/providers/{id}/models/{model}/capabilities"))
            .await;
        assert_eq!(status, StatusCode::OK, "{caps}");
        assert_eq!(caps["reasoning"]["kind"], kind, "{caps}");
    }

    // Any later change closes it until it is checked again; a check queued before the change
    // does not count.
    let mut moved = provider_input("https://api.groq.com/openai/v1");
    moved["models"] = json!("llama-3.3-70b-versatile, openai/gpt-oss-120b, another");
    let (status, body) = app
        .request(
            Method::PUT,
            &format!("/v1/providers/{id}"),
            Some(moved),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["verified"], false);
    let (status, _) = app.internal_get(&credential(&id)).await;
    assert_eq!(status, StatusCode::CONFLICT);

    // A check that is still queued when the connection changes is for the old connection.
    probe(&app, &id).await;
    let (status, _) = app.internal_get(&credential(&id)).await;
    assert_eq!(status, StatusCode::OK);
    let mut again = provider_input("https://api.groq.com/openai/v1");
    again["models"] = json!("llama-3.3-70b-versatile, openai/gpt-oss-120b, another, more");
    let (status, body) = app
        .request(
            Method::PUT,
            &format!("/v1/providers/{id}"),
            Some(again),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _) = app.internal_get(&credential(&id)).await;
    assert_eq!(status, StatusCode::CONFLICT, "the queued check is stale");
    probe(&app, &id).await;
    let (status, _) = app.internal_get(&credential(&id)).await;
    assert_eq!(status, StatusCode::OK);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn research_models_a_connection_in_use_cannot_become_a_real_one(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (_, list) = app.get("/v1/providers").await;
    let groq = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "Groq fixture")
        .unwrap()
        .clone();
    let id = groq["id"].as_str().unwrap();
    assert!(groq["assigned_roles"].as_i64().unwrap() > 0);
    // Turning the seeded fixture row into a real Groq connection would send the profiles
    // published on it (model `groq-reasoning-demo`) to the real API untested.
    let real = json!({"name": "Groq fixture", "type": "Groq",
        "endpoint": "https://api.groq.com/openai/v1", "method": "session",
        "key": "gsk-demo-secret", "models": "groq-reasoning-demo"});
    let (status, body) = app
        .request(Method::PUT, &format!("/v1/providers/{id}"), Some(real), &[])
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let message = body["message"].as_str().unwrap();
    assert!(
        message.starts_with("Published agent profiles use this connection: "),
        "{message}"
    );
    assert!(message.contains("paper.outcome_reviewer"), "{message}");
    assert!(!body.to_string().contains("gsk-demo-secret"));
    // Nothing changed, and the key was not kept.
    let (_, list) = app.get("/v1/providers").await;
    let after = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == id)
        .unwrap();
    assert_eq!(after, &groq);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn research_models_a_pending_attempt_is_settled_at_its_upper_bound(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (run, _) = pending_on(&app, FixtureId::EarningsSession, "r3-models").await;
    let invocation = "news_analyst:collect:9";
    let (status, reserved) = app
        .internal_post(
            "/internal/v1/usage/reservations",
            json!({"run_id": run, "role": "news_analyst", "logical_invocation": invocation,
                   "max_cost": "0.01"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{reserved}");
    let (status, started) = app
        .internal_post(
            "/internal/v1/usage/attempts",
            json!({"reservation_id": reserved["reservation_id"], "run_id": run,
                   "role": "news_analyst", "logical_invocation": invocation, "attempt_no": 1,
                   "provider_type": "groq", "route": "primary",
                   "requested_model": "openai/gpt-oss-120b", "profile_id": "paper.news_analyst",
                   "profile_revision": 1, "prompt_digest": "sha256:p", "context_digest": "sha256:c",
                   "included_source_ids": [], "excluded_source_ids": [],
                   "requested_at": "2026-12-01T15:00:00Z", "is_fixture": false}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    let settle = format!(
        "/internal/v1/usage/attempts/{}/settle",
        started["attempt_id"].as_str().unwrap()
    );
    // The call timed out: billing unknown.
    let (status, body) = app
        .internal_post(
            &settle,
            json!({"finality": "pending", "raw_usage": null, "observed_latency_ms": 30000}),
        )
        .await;
    assert_eq!(
        (status, &body["finality"]),
        (StatusCode::OK, &json!("pending")),
        "{body}"
    );
    let (status, pending) = app
        .internal_get("/internal/v1/usage/attempts?finality=pending")
        .await;
    assert_eq!(status, StatusCode::OK, "{pending}");
    let item = &pending["items"][0];
    assert_eq!(item["attempt_id"], started["attempt_id"]);
    assert_eq!(item["reserved_usd"], "0.01");
    assert_eq!(item["requested_at"], "2026-12-01T15:00:00Z");
    assert!(item.get("cost_basis").is_none());

    // Only `upper_bound` with finality final is a basis the desk knows.
    for bad in [
        json!({"finality": "final", "raw_usage": null, "cost_basis": "guess"}),
        json!({"finality": "pending", "raw_usage": null, "cost_basis": "upper_bound"}),
    ] {
        let (status, body) = app.internal_post(&settle, bad).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
    // The amount is the reservation's, whatever the request says.
    let cap = json!({"finality": "final", "raw_usage": null, "cost_basis": "upper_bound",
                     "estimated_cost": "0.00"});
    let (status, body) = app.internal_post(&settle, cap.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (&body["finality"], &body["cost"]),
        (&json!("final"), &json!("0.01"))
    );
    let (_, again) = app.internal_post(&settle, cap).await;
    assert_eq!(again, body, "a replay changes nothing");
    let (_, pending) = app
        .internal_get("/internal/v1/usage/attempts?finality=pending")
        .await;
    assert_eq!(pending["items"], json!([]));
}
