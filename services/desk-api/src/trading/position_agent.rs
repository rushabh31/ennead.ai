//! `getPositionFrame` / `submitExitIntent` through the router with the service token, as
//! `desk_api`. The intents themselves (several trims, stale generation, raised stop, human
//! control, review authority) are proven in `crates/storage/tests/position_agent.rs`.
use crate::testkit::TestApp;
use axum::http::StatusCode;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

/// A fixture run started through the API and an episode of it holding 10 shares, in `env`.
async fn episode(app: &TestApp, env: &str) -> (Uuid, Uuid) {
    let path = format!("/v1/mandates/{}/runs", app.seeded.ids.mandate);
    let (status, run) = app
        .post(
            &path,
            json!({"fixture": "earnings-session"}),
            &[("idempotency-key", &format!("agent-run-{env}"))],
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{run}");
    let ids = &app.seeded.ids;
    let account = if env == "live" {
        ids.live_account
    } else {
        ids.paper_account
    };
    let run: Uuid = run["run_id"].as_str().unwrap().parse().unwrap();
    let episode = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO desk.position_episode (tenant_id, episode_id, account_id, environment, mandate_id,
            run_id, instrument_id, strategy_version_id, exit_policy, held_qty,
            desired_protective_qty, confirmed_protective_qty, state, opened_at)
         VALUES ($1,$2,$3,$4::desk.environment,$5,$6,'SYN:KITE','event-continuation@3','{}',10,0,0,
                 'open',now())",
    )
    .bind(ids.tenant.as_uuid())
    .bind(episode)
    .bind(account.as_uuid())
    .bind(env)
    .bind(ids.mandate.as_uuid())
    .bind(run)
    .execute(&app.pool)
    .await
    .expect("episode");
    (run, episode)
}

fn intent(policy: &str) -> serde_json::Value {
    json!({"policy": policy, "position_generation": 0, "key": "k-1", "reason": "fading"})
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_position_agent_is_paper_market_only(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (run, ep) = episode(&app, "paper").await;
    // A fixture run is not a Market run: refused, nothing stored.
    let (status, err) = app
        .internal_get(&format!("/internal/v1/runs/{run}/position-frame"))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{err}");
    let path = format!("/internal/v1/positions/{ep}/exit-intents");
    let (status, err) = app.internal_post(&path, intent("exit-all/v1")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{err}");
    assert!(err["message"].as_str().unwrap().starts_with("MARKET_ONLY"));
    // A policy id outside the registry, and a price, are refused on their shape.
    let (status, err) = app.internal_post(&path, intent("momentum_fade/v3")).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    assert_eq!(err["code"], "VALIDATION");
    // A trim fraction outside the registry's set, and a fraction on another policy.
    let mut odd = intent("trim/v1");
    odd["fraction_bp"] = json!(3000);
    let (status, err) = app.internal_post(&path, odd).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    let mut extra = intent("exit-all/v1");
    extra["fraction_bp"] = json!(5000);
    let (status, err) = app.internal_post(&path, extra).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    let mut priced = intent("trim/v1");
    priced["limit_price"] = json!("189.30");
    let (status, err) = app.internal_post(&path, priced).await;
    assert!(status.is_client_error(), "{err}");
    assert_eq!(err["code"], "VALIDATION");
    // Without the service token: refused.
    let (status, _) = app.post(&path, intent("exit-all/v1"), &[]).await;
    assert!(status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_position_agent_refuses_a_live_episode(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (_, ep) = episode(&app, "live").await;
    let path = format!("/internal/v1/positions/{ep}/exit-intents");
    let (status, err) = app.internal_post(&path, intent("exit-all/v1")).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{err}");
    assert_eq!(err["code"], "LIVE_DISABLED");
}
