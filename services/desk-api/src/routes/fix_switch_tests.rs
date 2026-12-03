//! `activateConnection`: who may switch a paper account's routing, to what, and how it is
//! recorded. Handlers run as `desk_api`.
use super::{TEST_KEY_FILES, TEST_WORKER_CHECKS};
use crate::testkit::TestApp;
use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use sqlx::PgPool;
use storage::seed::{issue_session, OWNER_SCOPES};

const PAPER_API: &str = "https://paper-api.alpaca.markets";
const REASON: &str = "Trade the paper account at Alpaca.";

/// `/v1/connections/{id}` of the tile of `broker`.
async fn tile(app: &TestApp, broker: &str) -> String {
    let (status, list) = app.get("/v1/connections").await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let found = list["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|c| c["broker"] == broker)
        .unwrap_or_else(|| panic!("no {broker}: {list}"));
    format!(
        "/v1/connections/{}",
        found["connection_id"].as_str().unwrap()
    )
}

async fn activate(app: &TestApp, broker: &str, key: &str, reason: &str) -> (StatusCode, Value) {
    let path = format!("{}/activate", tile(app, broker).await);
    app.post(
        &path,
        json!({ "reason": reason }),
        &[("idempotency-key", key)],
    )
    .await
}

async fn draft(app: &TestApp, broker: &str, environment: &str, endpoint: &str) {
    let base = tile(app, broker).await;
    let body = json!({"environment": environment, "alias": "Paper account",
                      "ref": "vault:broker/alpaca", "endpoint": endpoint});
    let (status, saved) = app.request(Method::PUT, &base, Some(body), &[]).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
}

/// The account worker's fresh read vouches for the Alpaca account.
async fn worker_has_read(app: &TestApp) {
    TEST_WORKER_CHECKS.set(true);
    sqlx::query(
        "INSERT INTO desk.broker_cursor (tenant_id, connection_id, stream, cursor_value)
         SELECT tenant_id, connection_id, 'reconcile', 'now' FROM desk.broker_connection
          WHERE broker = 'alpaca'",
    )
    .execute(&app.pool)
    .await
    .expect("cursor");
}

async fn ready(app: &TestApp) {
    draft(app, "alpaca", "Paper", PAPER_API).await;
    worker_has_read(app).await;
}

async fn text(app: &TestApp, sql: &str) -> String {
    sqlx::query_scalar(sql)
        .fetch_one(&app.pool)
        .await
        .expect(sql)
}

async fn simulator_status(app: &TestApp) -> String {
    text(
        app,
        "SELECT support_status FROM desk.broker_connection WHERE broker = 'simulator'",
    )
    .await
}

async fn switches(app: &TestApp) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM desk.activity
          WHERE kind = 'Broker' AND message LIKE 'Order routing switched to %'",
    )
    .fetch_one(&app.pool)
    .await
    .expect("activity")
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn switching_needs_trade_authority_and_an_idempotency_key(pool: PgPool) {
    let app = TestApp::new(pool).await;
    ready(&app).await;
    let path = format!("{}/activate", tile(&app, "alpaca").await);
    for missing in ["trade:approve", "connection:write"] {
        let scopes: Vec<&str> = OWNER_SCOPES.into_iter().filter(|s| *s != missing).collect();
        let ids = &app.seeded.ids;
        let token = issue_session(&app.pool, ids.tenant, ids.user, &scopes, 1)
            .await
            .expect("session");
        let (status, body) = app
            .post(
                &path,
                json!({ "reason": REASON }),
                &[
                    ("authorization", &format!("Bearer {token}")),
                    ("idempotency-key", "switch-scope"),
                ],
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{missing}: {body}");
    }
    let (status, body) = app.post(&path, json!({ "reason": REASON }), &[]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    for reason in ["short", &"x".repeat(501)] {
        let (status, body) = activate(&app, "alpaca", "switch-reason", reason).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
    assert_eq!(simulator_status(&app).await, "paper_tested");
    assert_eq!(switches(&app).await, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_and_unsupported_targets_are_refused(pool: PgPool) {
    let app = TestApp::new(pool).await;
    ready(&app).await;
    // The seeded Robinhood connection belongs to the live account.
    let (status, body) = activate(&app, "robinhood_mcp", "switch-live-1", REASON).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "LIVE_DISABLED", "{body}");
    draft(&app, "alpaca", "Live", PAPER_API).await;
    let (status, body) = activate(&app, "alpaca", "switch-live-2", REASON).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "LIVE_DISABLED", "{body}");
    assert_eq!(simulator_status(&app).await, "paper_tested");
    assert_eq!(switches(&app).await, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn alpaca_must_be_configured_and_answer(pool: PgPool) {
    let app = TestApp::new(pool).await;
    // No saved setup.
    worker_has_read(&app).await;
    let (status, body) = activate(&app, "alpaca", "switch-setup", REASON).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    // No installed key where the API checks for itself.
    draft(&app, "alpaca", "Paper", PAPER_API).await;
    TEST_WORKER_CHECKS.set(false);
    TEST_KEY_FILES.set(None);
    let (status, body) = activate(&app, "alpaca", "switch-key", REASON).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "NO_CREDENTIAL", "{body}");
    // No recent worker read where the worker answers.
    TEST_WORKER_CHECKS.set(true);
    sqlx::query("UPDATE desk.broker_cursor SET updated_at = now() - interval '5 minutes'")
        .execute(&app.pool)
        .await
        .expect("stale");
    let (status, body) = activate(&app, "alpaca", "switch-stale", REASON).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(simulator_status(&app).await, "paper_tested");
    assert_eq!(switches(&app).await, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_switch_is_recorded_once_replayable_and_reversible(pool: PgPool) {
    let app = TestApp::new(pool).await;
    ready(&app).await;
    let accounts = "SELECT string_agg(concat_ws(':', environment, entry_enabled, paused,
            egress_enabled, available_usd), ',' ORDER BY environment) FROM desk.account";
    let before = text(&app, accounts).await;

    let (status, first) = activate(&app, "alpaca", "switch-once", REASON).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["gateway"], "alpaca_paper");
    assert_eq!(first["environment"], "paper");
    assert_eq!(first["changed"], true);
    assert_eq!(simulator_status(&app).await, "withdrawn");
    assert_eq!(switches(&app).await, 1);
    let actor = text(
        &app,
        "SELECT actor FROM desk.activity WHERE message LIKE 'Order routing switched to %'",
    )
    .await;
    assert_eq!(actor, app.seeded.ids.user.to_string());

    // A replay answers from the record, even once the venue can no longer be read.
    sqlx::query("DELETE FROM desk.broker_cursor")
        .execute(&app.pool)
        .await
        .expect("no read");
    let (status, replay) = activate(&app, "alpaca", "switch-once", REASON).await;
    assert_eq!((status, &replay), (StatusCode::OK, &first));
    let (status, body) = activate(&app, "alpaca", "switch-once", "A different reason.").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "IDEMPOTENCY_CONFLICT", "{body}");
    assert_eq!(switches(&app).await, 1);

    // Back needs no venue read.
    let (status, back) = activate(&app, "simulator", "switch-back", REASON).await;
    assert_eq!(status, StatusCode::OK, "{back}");
    assert_eq!(back["gateway"], "simulator");
    assert_eq!(simulator_status(&app).await, "paper_tested");
    assert_eq!(switches(&app).await, 2);
    // Already there: nothing changes and nothing is recorded.
    let (status, same) = activate(&app, "simulator", "switch-same", REASON).await;
    assert_eq!(status, StatusCode::OK, "{same}");
    assert_eq!(same["changed"], false);
    assert_eq!(switches(&app).await, 2);
    // Neither account's trading permissions or cash moved.
    assert_eq!(text(&app, accounts).await, before);
}

/// This workspace's simulator connection (the test pool is the owner and sees every tenant).
async fn own_simulator_status(app: &TestApp) -> String {
    sqlx::query_scalar(
        "SELECT support_status FROM desk.broker_connection
          WHERE broker = 'simulator' AND tenant_id = $1",
    )
    .bind(app.seeded.ids.tenant.as_uuid())
    .fetch_one(&app.pool)
    .await
    .expect("own simulator")
}

/// V-11: the install's one Alpaca paper account serves one desk account. While another tenant's
/// account routes to it, a switch is refused with a clear 409 instead of leaving this account's
/// orders silently unsent; nothing about the other tenant is shown.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_switch_to_alpaca_paper_held_by_another_account_is_refused(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let other = storage::testkit::second_tenant(&app.pool).await;
    ready(&app).await;
    // The other workspace routes its paper account to Alpaca (its simulator withdrawn).
    let route_other = |status: &'static str| {
        sqlx::query(
            "UPDATE desk.broker_connection SET support_status = $2
              WHERE tenant_id = $1 AND broker = 'simulator' AND environment = 'paper'",
        )
        .bind(other.ids.tenant.as_uuid())
        .bind(status)
    };
    route_other("withdrawn").execute(&app.pool).await.unwrap();
    let (status, body) = activate(&app, "alpaca", "switch-taken-1", REASON).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "CONFLICT", "{body}");
    assert_eq!(body["message"], super::ALPACA_PAPER_TAKEN, "{body}");
    let shown = body.to_string();
    assert!(!shown.contains(&other.ids.tenant.to_string()), "{shown}");
    assert_eq!(own_simulator_status(&app).await, "paper_tested");
    assert_eq!(switches(&app).await, 0);
    // Back on the simulator over there: this workspace may switch.
    route_other("paper_tested")
        .execute(&app.pool)
        .await
        .unwrap();
    let (status, body) = activate(&app, "alpaca", "switch-taken-2", REASON).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(own_simulator_status(&app).await, "withdrawn");
    // Now the other workspace is the one refused (as desk_api, through RLS).
    let mut t = storage::tx::scoped_read(&app.api_pool, other.ids.tenant)
        .await
        .unwrap();
    let alpaca: uuid::Uuid = sqlx::query_scalar(
        "SELECT connection_id FROM desk.broker_connection
          WHERE broker = 'alpaca' AND environment = 'paper'",
    )
    .fetch_one(&mut *t)
    .await
    .unwrap();
    let taken: bool = sqlx::query_scalar("SELECT desk.alpaca_paper_taken($1)")
        .bind(alpaca)
        .fetch_one(&mut *t)
        .await
        .unwrap();
    assert!(taken);
}

/// Re-activating the venue the account already routes to changes nothing, so it does not need a
/// fresh worker read: a worker with no run holds no lease and reads nothing (./ennead paper rerun).
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn reactivating_the_current_route_needs_no_fresh_read(pool: PgPool) {
    let app = TestApp::new(pool).await;
    ready(&app).await;
    let (status, body) = activate(&app, "alpaca", "switch-first", REASON).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["changed"], true, "{body}");
    sqlx::query("DELETE FROM desk.broker_cursor WHERE stream = 'reconcile'")
        .execute(&app.pool)
        .await
        .expect("stale read");
    let (status, body) = activate(&app, "alpaca", "switch-again", REASON).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["changed"], false, "{body}");
    assert_eq!(switches(&app).await, 1);
}

/// The skipped read is re-checked under the account lock: when routing moved away in between, the
/// switch is refused, never made without a fresh read.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_skipped_read_never_switches_routing(pool: PgPool) {
    let app = TestApp::new(pool).await;
    draft(&app, "alpaca", "Paper", PAPER_API).await;
    let id = tile(&app, "alpaca")
        .await
        .rsplit('/')
        .next()
        .unwrap()
        .to_owned();
    let ids = &app.seeded.ids;
    let input = storage::connections::SwitchInput {
        connection: domain::ids::ConnectionId::from_uuid(id.parse().unwrap()),
        reason: REASON.into(),
        user: ids.user,
        idempotency_key: "switch-skipped".into(),
        request_hash: "h-switch-skipped".into(),
        fresh_read: false,
    };
    // Still routed to the simulator: this is a change, and no read vouched for it.
    let error = storage::connections::switch_routing(&app.pool, ids.tenant, input)
        .await
        .expect_err("refused");
    assert!(
        error
            .to_string()
            .contains("changed while this switch was checked"),
        "{error}"
    );
    assert_eq!(simulator_status(&app).await, "paper_tested");
    assert_eq!(switches(&app).await, 0);
}
