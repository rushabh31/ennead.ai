//! `submitOperatorCommand` / `listOperatorCommands` through the router as `desk_api`. The sells
//! themselves (scenarios 06, 07, 16, 17) are proven in `crates/storage/tests/position_commands.rs`.
use crate::testkit::TestApp;
use axum::http::StatusCode;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// A fixture run started through the API and an episode of it holding nothing, in `env`.
async fn episode(app: &TestApp, env: &str) -> Uuid {
    let path = format!("/v1/mandates/{}/runs", app.seeded.ids.mandate);
    let (status, run) = app
        .post(
            &path,
            json!({"fixture": "earnings-session"}),
            &[("idempotency-key", &format!("operator-run-{env}"))],
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{run}");
    let ids = &app.seeded.ids;
    let account = if env == "live" {
        ids.live_account
    } else {
        ids.paper_account
    };
    let episode = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO desk.position_episode (tenant_id, episode_id, account_id, environment, mandate_id,
            run_id, instrument_id, strategy_version_id, exit_policy, held_qty,
            desired_protective_qty, confirmed_protective_qty, state, opened_at)
         VALUES ($1,$2,$3,$4::desk.environment,$5,$6,'SYN:KITE','event-continuation@3','{}',0,0,0,
                 'open',now())",
    )
    .bind(ids.tenant.as_uuid())
    .bind(episode)
    .bind(account.as_uuid())
    .bind(env)
    .bind(ids.mandate.as_uuid())
    .bind(run["run_id"].as_str().unwrap().parse::<Uuid>().unwrap())
    .execute(&app.pool)
    .await
    .expect("episode");
    episode
}

async fn command(app: &TestApp, episode: Uuid, body: Value, key: &str) -> (StatusCode, Value) {
    let path = format!("/v1/positions/{episode}/operator-commands");
    let headers: Vec<(&str, &str)> = if key.is_empty() {
        vec![]
    } else {
        vec![("idempotency-key", key)]
    };
    app.post(&path, body, &headers).await
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_operator_commands_receipts_and_replays(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let ep = episode(&app, "paper").await;
    // Scenario 10: nothing held, no working entry.
    let close = json!({"action": "CloseAll", "expected_held_qty": 0});
    let (status, first) = command(&app, ep, close.clone(), "op-close-key-1").await;
    assert_eq!(status, StatusCode::ACCEPTED, "{first}");
    assert_eq!(first["status"], "AlreadyFlat");
    assert_eq!(first["remainder_owner"], "agent");
    // Scenario 18: same key and body is the stored receipt; another body is 409.
    let (status, again) = command(&app, ep, close, "op-close-key-1").await;
    assert_eq!((status, &again), (StatusCode::OK, &first));
    let (status, err) = command(
        &app,
        ep,
        json!({"action": "TakeControl", "expected_held_qty": 0}),
        "op-close-key-1",
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{err}");
    assert_eq!(err["code"], "IDEMPOTENCY_CONFLICT");
    // TakeControl bumps the epoch.
    let (status, control) = command(
        &app,
        ep,
        json!({"action": "TakeControl", "expected_held_qty": 0}),
        "op-control-key",
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{control}");
    assert_eq!(
        (&control["controller_epoch"], &control["remainder_owner"]),
        (&json!(1), &json!("human"))
    );
    // A stale held quantity: 409 with a fresh preview, nothing stored.
    let (status, err) = command(
        &app,
        ep,
        json!({"action": "CloseAll", "expected_held_qty": 5}),
        "op-stale-key",
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{err}");
    assert_eq!(err["code"], "CONFLICT");
    assert_eq!(err["current"]["held_qty"], 0);
    assert_eq!(err["current"]["controller"], "human");
    // A take profit of nothing is a stored refusal: 422, and 422 again on replay.
    let tp = json!({"action": "TakeProfitPercent", "percent_bp": 2500, "expected_held_qty": 0});
    for _ in 0..2 {
        let (status, err) = command(&app, ep, tp.clone(), "op-zero-key").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
        assert!(
            err["message"].as_str().unwrap().starts_with("NOT_HELD"),
            "{err}"
        );
    }
    let (status, list) = app
        .get(&format!("/v1/positions/{ep}/operator-commands"))
        .await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let actions: Vec<&str> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["action"].as_str().unwrap())
        .collect();
    assert_eq!(actions, ["TakeProfitPercent", "TakeControl", "CloseAll"]);
    assert!(list["items"][0].get("command_id").is_some());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_operator_command_refusals(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let ep = episode(&app, "paper").await;
    for bad in [
        json!({"action": "TakeProfitQty", "expected_held_qty": 0}),
        json!({"action": "CloseAll", "quantity": 5, "expected_held_qty": 0}),
        json!({"action": "TakeProfitPercent", "percent_bp": 0, "expected_held_qty": 0}),
        json!({"action": "CloseAll", "expected_held_qty": 0, "extra": 1}),
        json!({"action": "Buy", "expected_held_qty": 0}),
    ] {
        let (status, err) = command(&app, ep, bad.clone(), "op-bad-key-1").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}: {err}");
    }
    let (status, _) = command(
        &app,
        ep,
        json!({"action": "CloseAll", "expected_held_qty": 0}),
        "",
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, err) = command(
        &app,
        Uuid::new_v4(),
        json!({"action": "CloseAll", "expected_held_qty": 0}),
        "op-missing-key",
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{err}");
    let (status, _) = app
        .get(&format!(
            "/v1/positions/{}/operator-commands",
            Uuid::new_v4()
        ))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// A live episode is 403 LIVE_DISABLED and nothing is stored.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn trading_operator_command_on_a_live_episode_is_403(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let ep = episode(&app, "live").await;
    let (status, err) = command(
        &app,
        ep,
        json!({"action": "CloseAll", "expected_held_qty": 0}),
        "op-live-key-1",
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{err}");
    assert_eq!(err["code"], "LIVE_DISABLED");
    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.position_command")
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(stored, 0);
}
