//! Ennead_8 `getAttention` through the router (A §4.6), as `desk_api`.
use crate::testkit::TestApp;
use crate::trading::plan_options::pending_on;
use axum::http::{Method, StatusCode};
use domain::enums::FixtureId;
use sqlx::PgPool;

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn platform_attention_lists_the_pending_decision_first(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let account = app.seeded.ids.paper_account;
    let path = format!("/v1/accounts/{account}/attention");
    let (status, empty) = app.get(&path).await;
    assert_eq!(status, StatusCode::OK, "{empty}");
    assert_eq!(empty["account_id"], account.to_string());
    assert_eq!(empty["environment"], "paper");
    assert!(
        empty["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["kind"] != "decision"),
        "{empty}"
    );

    let (run, (decision, _)) = pending_on(&app, FixtureId::EarningsSession, "attention").await;
    let (status, body) = app.get(&path).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let first = &body["items"][0];
    assert_eq!(first["kind"], "decision", "{body}");
    assert_eq!(first["decision_id"], decision.as_str());
    assert_eq!(first["run_id"], run.to_string());
    assert_eq!(first["environment"], "paper");
    assert!(body["watermark"].as_i64().unwrap() >= empty["watermark"].as_i64().unwrap());

    // Pausing the account adds `entries_paused` after the decision.
    sqlx::query("UPDATE desk.account SET paused = true WHERE account_id = $1")
        .bind(account.as_uuid())
        .execute(&app.pool)
        .await
        .unwrap();
    let (_, paused) = app.get(&path).await;
    let kinds: Vec<&str> = paused["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["kind"].as_str().unwrap())
        .collect();
    let at = |k: &str| kinds.iter().position(|x| *x == k);
    assert!(at("entries_paused").is_some(), "{paused}");
    assert!(at("decision") < at("entries_paused"), "{kinds:?}");

    // Another tenant's account, or an unknown one, is not found.
    let other = storage::testkit::second_tenant(&app.pool).await;
    let (status, _) = app
        .get(&format!(
            "/v1/accounts/{}/attention",
            other.ids.paper_account
        ))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// Human-only (A §5.6): the service token is 401; a session without performance:read is 403.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn platform_attention_is_for_a_signed_in_person(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let path = format!("/v1/accounts/{}/attention", app.seeded.ids.paper_account);
    let service = format!("Bearer {}", app.service_token);
    let tenant = app.seeded.ids.tenant.to_string();
    let (status, _) = app
        .request(
            Method::GET,
            &path,
            None,
            &[
                ("authorization", service.as_str()),
                ("x-desk-tenant", tenant.as_str()),
            ],
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let ids = &app.seeded.ids;
    let token =
        storage::seed::issue_session(&app.pool, ids.tenant, ids.user, &["research:read"], 1)
            .await
            .unwrap();
    let auth = format!("Bearer {token}");
    let (status, out) = app
        .request(
            Method::GET,
            &path,
            None,
            &[("authorization", auth.as_str())],
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{out}");
}
