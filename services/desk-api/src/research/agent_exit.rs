//! `requestRunExit` through the router (service token). Handlers run on a `desk_api` pool.
//! The exit order itself is proven in `crates/storage/tests/agent_exit.rs`.
#![cfg(feature = "testkit")]

use crate::testkit::TestApp;
use axum::http::StatusCode;
use serde_json::json;
use sqlx::PgPool;

async fn started(app: &TestApp) -> String {
    let path = format!("/v1/mandates/{}/runs", app.seeded.ids.mandate);
    let (status, run) = app
        .post(
            &path,
            json!({"fixture": "earnings-session"}),
            &[("idempotency-key", "agent-exit-run")],
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{run}");
    run["run_id"].as_str().unwrap().to_string()
}

/// Sets the seeded mandate's authority at its active revision (the seed is `review`).
async fn authority(app: &TestApp, authority: &str) {
    sqlx::query(
        "UPDATE desk.mandate_version v SET authority = $2
           FROM desk.mandate m
          WHERE m.mandate_id = $1 AND v.tenant_id = m.tenant_id AND v.mandate_id = m.mandate_id
            AND v.revision = m.active_revision",
    )
    .bind(app.seeded.ids.mandate.as_uuid())
    .bind(authority)
    .execute(&app.pool)
    .await
    .expect("authority");
}

/// W9: a mandate on "Review every proposal" has every order approved by a person, so the
/// monitor's exit is refused 409 with a trace line and nothing is queued.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_run_on_a_review_mandate_is_refused_409_and_queues_nothing(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run = started(&app).await;
    let path = format!("/internal/v1/runs/{run}/exit");
    let (status, err) = app
        .internal_post(&path, json!({"quantity": 5, "reason": "the setup failed"}))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{err}");
    assert_eq!(err["code"], "CONFLICT", "{err}");
    let message = err["message"].as_str().unwrap_or_default();
    assert!(message.starts_with("REVIEW_REQUIRED"), "{err}");
    let (exits, lines): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM desk.order_intent WHERE kind = 'exit'),
                (SELECT count(*) FROM desk.trace_event WHERE producer_key = 'agent_exit_refused')",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!((exits, lines), (0, 1));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn exit_refusals_and_auth(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run = started(&app).await;
    // Automatic execution: the refusals below are the exit's own, not the authority's.
    authority(&app, "auto_paper").await;
    let path = format!("/internal/v1/runs/{run}/exit");
    let ok = json!({"quantity": 5, "reason": "the setup failed"});
    // The run holds no shares yet: 409 CONFLICT.
    let (status, err) = app.internal_post(&path, ok.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT, "{err}");
    assert_eq!(err["code"], "CONFLICT");
    let message = err["message"].as_str().unwrap_or_default();
    assert!(message.starts_with("NO_POSITION"), "{err}");
    for bad in [
        json!({"quantity": 0, "reason": "x"}),
        json!({"quantity": 5, "reason": ""}),
        json!({"quantity": 5, "reason": "x".repeat(201)}),
    ] {
        let (status, err) = app.internal_post(&path, bad).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    }
    let (status, err) = app
        .internal_post(&path, json!({"quantity": 5, "reason": "x", "extra": 1}))
        .await;
    assert!(status.is_client_error(), "{err}");
    let unknown = format!("/internal/v1/runs/{}/exit", uuid::Uuid::new_v4());
    let (status, err) = app.internal_post(&unknown, ok.clone()).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{err}");
    // A user session is not the service token.
    let (status, _) = app.post(&path, ok, &[]).await;
    assert!(
        status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN,
        "{status}"
    );
    // A run id that is not an id names nothing: the Error shape, not a bare rejection.
    let bad = "/internal/v1/runs/not-a-run/exit";
    let (status, err) = app
        .internal_post(bad, json!({"quantity": 5, "reason": "x"}))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{err}");
    assert_eq!(err["code"], "NOT_FOUND", "{err}");
}

/// A run of the (locked) live account is refused 403 LIVE_DISABLED and queues nothing.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_live_run_is_refused_with_403(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let ids = &app.seeded.ids;
    let run = uuid::Uuid::new_v4();
    sqlx::query(
        "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
            mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
            idempotency_key, request_hash, created_at)
         VALUES ($1,$2,'R-9002',$3,'live',$4,1,'full_team','earnings-session','test','Researching',
            '[]','live-exit-403','h', now())",
    )
    .bind(ids.tenant.as_uuid())
    .bind(run)
    .bind(ids.live_account.as_uuid())
    .bind(ids.mandate.as_uuid())
    .execute(&app.pool)
    .await
    .expect("live run");
    sqlx::query(
        "INSERT INTO desk.run_clock (tenant_id, run_id, clock_kind, session_start, bar, pace_mode)
         VALUES ($1,$2,'simulated', now(), 13, 'instant')",
    )
    .bind(ids.tenant.as_uuid())
    .bind(run)
    .execute(&app.pool)
    .await
    .expect("clock");
    let path = format!("/internal/v1/runs/{run}/exit");
    let (status, err) = app
        .internal_post(&path, json!({"quantity": 5, "reason": "x"}))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{err}");
    assert_eq!(err["code"], "LIVE_DISABLED", "{err}");
    let intents: i64 =
        sqlx::query_scalar("SELECT count(*) FROM desk.order_intent WHERE kind = 'exit'")
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(intents, 0);
}
