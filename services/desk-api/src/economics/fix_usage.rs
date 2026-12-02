//! Owner: USG (fix wave). Pending-usage reconciliation over HTTP; handlers run as `desk_api`.
use crate::testkit::TestApp;
use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

const RUN: &str = "00000000-0000-4000-8000-000000001042";
const PENDING: &str = "/internal/v1/usage/attempts?finality=pending";

async fn insert_run(app: &TestApp, status: &str) {
    let ids = &app.seeded.ids;
    sqlx::query(
        "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
           mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
           idempotency_key, request_hash, created_at)
         VALUES ($1,$2,'R-1042',$3,'paper',$4,1,'full_team','earnings-session','manual',$5,'[]',
           'k','h','2026-11-20T15:10:00Z')",
    )
    .bind(ids.tenant.as_uuid())
    .bind(RUN.parse::<Uuid>().unwrap())
    .bind(ids.paper_account.as_uuid())
    .bind(ids.mandate.as_uuid())
    .bind(status)
    .execute(&app.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO desk.run_clock (tenant_id, run_id, clock_kind, session_start, bar, pace_mode)
         VALUES ($1,$2,'simulated','2026-11-20T15:00:00Z',10,'instant')",
    )
    .bind(ids.tenant.as_uuid())
    .bind(RUN.parse::<Uuid>().unwrap())
    .execute(&app.pool)
    .await
    .unwrap();
}

/// One attempt reserved at $0.12 and settled as pending. Returns its id.
async fn pending_attempt(app: &TestApp) -> String {
    let (status, reservation) = app
        .internal_post(
            "/internal/v1/usage/reservations",
            json!({"run_id": RUN, "role": "news_analyst",
                   "logical_invocation": "news_analyst:1", "max_cost": "0.12"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{reservation}");
    let (status, attempt) = app
        .internal_post(
            "/internal/v1/usage/attempts",
            json!({
                "reservation_id": reservation["reservation_id"], "run_id": RUN,
                "role": "news_analyst", "logical_invocation": "news_analyst:1",
                "attempt_no": 1, "provider_type": "openai", "route": "primary",
                "requested_model": "m", "profile_id": "paper.news_analyst",
                "profile_revision": 1, "prompt_digest": "sha256:p",
                "context_digest": "sha256:c", "included_source_ids": [],
                "excluded_source_ids": [], "requested_at": "2026-11-20T15:02:00Z",
                "is_fixture": true
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{attempt}");
    let id = attempt["attempt_id"].as_str().unwrap().to_owned();
    let (status, body) = app
        .internal_post(
            &format!("/internal/v1/usage/attempts/{id}/settle"),
            json!({"finality": "pending", "raw_usage": null, "provider_request_id": "req-1",
                   "normalized": {"uncached_input": 420, "cached_input": 0, "cache_write": 0,
                                  "output": 95, "reasoning": 0, "reasoning_billing": "none"}}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    id
}

fn reconcile_path(id: &str) -> String {
    format!("/internal/v1/usage/attempts/{id}/reconcile")
}

fn final_cost(cost: &str) -> Value {
    json!({"finality": "final", "cost_usd": cost, "provider_request_id": null})
}

async fn money(app: &TestApp) -> (String, String, String) {
    sqlx::query_as(
        "SELECT b.settled_usd::text, b.reserved_usd::text, r.state
           FROM desk.usage_budget b, desk.usage_reservation r WHERE b.scope = 'run'",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn economics_reconcile_settles_a_pending_attempt_and_revises_the_receipt(pool: PgPool) {
    let app = TestApp::new(pool).await;
    insert_run(&app, "Abstained").await;
    let id = pending_attempt(&app).await;
    let receipt = format!("/v1/runs/{RUN}/receipt");
    let (_, first) = app.get(&receipt).await;
    assert_eq!(
        (&first["revision"], &first["status"]),
        (&json!(1), &json!("provisional")),
        "{first}"
    );

    let (status, list) = app.internal_get(PENDING).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(
        list,
        json!({"items": [{"attempt_id": id, "run_id": RUN, "provider_type": "openai",
                          "provider_request_id": "req-1", "reserved_usd": "0.12",
                          "requested_at": "2026-11-20T15:02:00Z"}]})
    );

    let (status, body) = app
        .internal_post(&reconcile_path(&id), final_cost("0.11"))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"attempt_id": id, "finality": "final", "cost": "0.11"})
    );
    assert_eq!(
        money(&app).await,
        ("0.11000000".into(), "0.00000000".into(), "settled".into())
    );
    let (_, second) = app.get(&receipt).await;
    assert_eq!(
        (&second["revision"], &second["status"], &second["llm_total"]),
        (&json!(2), &json!("final"), &json!("0.11")),
        "{second}"
    );
    // Token counts recorded while pending survive.
    assert_eq!(second["usage"][0]["input_tokens"], 420, "{second}");
    assert_eq!(app.internal_get(PENDING).await.1, json!({"items": []}));

    // Not pending any more.
    let (status, body) = app
        .internal_post(&reconcile_path(&id), final_cost("0.11"))
        .await;
    assert_eq!(
        (status, &body["code"]),
        (StatusCode::CONFLICT, &json!("CONFLICT"))
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn economics_reconcile_of_a_failed_call_releases_the_reservation(pool: PgPool) {
    let app = TestApp::new(pool).await;
    insert_run(&app, "Researching").await;
    let id = pending_attempt(&app).await;
    let failed = |cost: &str| json!({"finality": "failed", "cost_usd": cost, "provider_request_id": "req-1"});
    let (status, body) = app
        .internal_post(&reconcile_path(&id), failed("0.01"))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (status, body) = app.internal_post(&reconcile_path(&id), failed("0")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"attempt_id": id, "finality": "failed_unbilled", "cost": null})
    );
    assert_eq!(
        money(&app).await,
        ("0.00000000".into(), "0.00000000".into(), "released".into())
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn economics_reconcile_rejects_bad_requests(pool: PgPool) {
    let app = TestApp::new(pool).await;
    insert_run(&app, "Researching").await;
    let id = pending_attempt(&app).await;
    let unknown = reconcile_path("11111111-1111-4111-8111-111111111111");
    let (status, body) = app.internal_post(&unknown, final_cost("0.11")).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    for bad in [
        final_cost("-0.01"),
        json!({"finality": "final", "cost_usd": "0.11"}),
        json!({"finality": "pending", "cost_usd": "0.11", "provider_request_id": null}),
    ] {
        let (status, body) = app.internal_post(&reconcile_path(&id), bad).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
    for bad in [
        "/internal/v1/usage/attempts",
        "/internal/v1/usage/attempts?finality=final",
    ] {
        let (status, body) = app.internal_get(bad).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}: {body}");
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn economics_reconcile_is_for_the_service_token_and_its_tenant(pool: PgPool) {
    let app = TestApp::new(pool).await;
    insert_run(&app, "Researching").await;
    let id = pending_attempt(&app).await;
    // A signed-in owner is not the service.
    assert_eq!(app.get(PENDING).await.0, StatusCode::UNAUTHORIZED);
    let (status, _) = app
        .post(&reconcile_path(&id), final_cost("0.11"), &[])
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // Another tenant sees nothing.
    let other = storage::testkit::second_tenant(&app.pool).await;
    let auth = format!("Bearer {}", app.service_token);
    let tenant = other.ids.tenant.to_string();
    let headers = [
        ("authorization", auth.as_str()),
        ("x-desk-tenant", tenant.as_str()),
    ];
    let (status, list) = app.request(Method::GET, PENDING, None, &headers).await;
    assert_eq!((status, list), (StatusCode::OK, json!({"items": []})));
    let (status, _) = app
        .request(
            Method::POST,
            &reconcile_path(&id),
            Some(final_cost("0.11")),
            &headers,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
