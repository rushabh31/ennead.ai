use super::*;
use sqlx::PgPool;

fn input(name: &str) -> Value {
    json!({"name": name, "capital": "1000", "planned_loss": "20", "stress_limit": "50",
           "daily_loss": "80", "daily_model_budget": "2", "strategy": "Range breakout",
           "authority": "auto_paper"})
}

fn account_path(app: &TestApp) -> String {
    format!("/v1/accounts/{}/mandates", app.seeded.ids.paper_account)
}

async fn activate(app: &TestApp, m: &Value, revision: &str, key: &str) -> (StatusCode, Value) {
    let path = format!(
        "/v1/mandates/{}/activate",
        m["mandate_id"].as_str().unwrap()
    );
    app.post(
        &path,
        json!({"policy_digest": m["policy_digest"]}),
        &[("if-match", revision), ("idempotency-key", key)],
    )
    .await
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn list_matches_the_example(pool: PgPool) {
    let app = TestApp::new(pool).await;
    insert_evaluation_account(&app).await;
    let (status, body) = app.get(&account_path(&app)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_example(&body, &example("listMandates"), "listMandates");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn create_patch_activate_with_etags(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let auth = format!("Bearer {}", app.seeded.token);
    let headers = [
        ("authorization", auth.as_str()),
        ("idempotency-key", "create-key-1"),
    ];
    let res = app
        .send(
            Method::POST,
            &account_path(&app),
            Some(input("Swing")),
            &headers,
        )
        .await;
    assert_eq!(res.status(), StatusCode::CREATED);
    assert_eq!(res.headers()["etag"], "\"1\"");
    let (_, draft) = TestApp::read(res).await;
    assert_eq!(draft["status"], "draft");
    assert_eq!(draft["active_revision"], Value::Null);
    assert_eq!(draft["capital"], "1000.00");
    assert_eq!(draft["strategy_version_ids"], json!(["range-breakout@2"]));
    assert!(draft.get("allocation").is_none());
    // Same key: same mandate. Same key with other terms: conflict.
    let (status, again) = app
        .post(&account_path(&app), input("Swing"), &headers[1..])
        .await;
    assert_eq!(
        (status, &again["mandate_id"]),
        (StatusCode::CREATED, &draft["mandate_id"])
    );
    let (status, err) = app
        .post(&account_path(&app), input("Other"), &headers[1..])
        .await;
    assert_eq!(
        (status, &err["code"]),
        (StatusCode::CONFLICT, &json!("IDEMPOTENCY_CONFLICT"))
    );

    let (status, err) = activate(&app, &draft, "\"2\"", "act-key-0").await;
    assert_eq!(status, StatusCode::PRECONDITION_FAILED, "{err}");
    assert_eq!(err["current"]["revision"], 1);
    let mut wrong = draft.clone();
    wrong["policy_digest"] = json!(format!("sha256:{}", "0".repeat(64)));
    let (status, _) = activate(&app, &wrong, "\"1\"", "act-key-1").await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, active) = activate(&app, &draft, "\"1\"", "act-key-2").await;
    assert_eq!(status, StatusCode::OK, "{active}");
    assert_eq!(active["status"], "active");
    assert_eq!(active["active_revision"], 1);
    assert_eq!(
        active["allocation"],
        json!({"available": "1000.00", "reserved": "0.00"})
    );
    assert_eq!(activate(&app, &draft, "\"1\"", "act-key-2").await.1, active);
    // FIX3-NEWS: creating the mandate logs a row too (newest last here).
    assert_eq!(
        activity_messages(&app).await,
        [
            "Swing · Mandate created by Personal workspace",
            "Swing · Mandate saved"
        ]
    );

    let path = format!("/v1/mandates/{}", draft["mandate_id"].as_str().unwrap());
    let mut edit = input("Swing");
    edit["capital"] = json!("1500");
    edit["reason"] = json!("More capital");
    let (status, _) = app
        .request(
            Method::PATCH,
            &path,
            Some(edit.clone()),
            &[("if-match", "\"9\"")],
        )
        .await;
    assert_eq!(status, StatusCode::PRECONDITION_FAILED);
    let (status, _) = app
        .request(Method::PATCH, &path, Some(edit.clone()), &[])
        .await;
    assert_eq!(status, StatusCode::PRECONDITION_FAILED);
    let (status, second) = app
        .request(Method::PATCH, &path, Some(edit), &[("if-match", "\"1\"")])
        .await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(
        (
            &second["revision"],
            &second["active_revision"],
            &second["status"]
        ),
        (&json!(2), &json!(1), &json!("draft"))
    );
    assert_ne!(second["policy_digest"], active["policy_digest"]);
    // Reserved cash stays reserved; capital below it is refused.
    sqlx::query("UPDATE desk.mandate_allocation SET available_usd = 0, reserved_usd = 1600 WHERE mandate_id = $1::uuid")
        .bind(draft["mandate_id"].as_str().unwrap())
        .execute(&app.pool)
        .await
        .unwrap();
    assert_eq!(
        activate(&app, &second, "\"2\"", "act-key-3").await.0,
        StatusCode::CONFLICT
    );
    sqlx::query(
        "UPDATE desk.mandate_allocation SET reserved_usd = 400 WHERE mandate_id = $1::uuid",
    )
    .bind(draft["mandate_id"].as_str().unwrap())
    .execute(&app.pool)
    .await
    .unwrap();
    let (status, active2) = activate(&app, &second, "\"2\"", "act-key-4").await;
    assert_eq!(status, StatusCode::OK, "{active2}");
    // R-C 2: a re-activation moves `available` by the change in capital (1500 - 1000), it does not
    // reset it to `capital - reserved`. The test emptied `available` by hand (600 of capital is
    // "committed" to open lots, 400 is reserved), so 0 + 500 = 500.00 is right; 1100.00 would
    // hand the committed 600 back as spendable cash.
    assert_eq!(
        active2["allocation"],
        json!({"available": "500.00", "reserved": "400.00"})
    );
    let statuses: Vec<String> = sqlx::query_scalar(
        "SELECT status FROM desk.mandate_version WHERE mandate_id = $1::uuid ORDER BY revision",
    )
    .bind(draft["mandate_id"].as_str().unwrap())
    .fetch_all(&app.pool)
    .await
    .unwrap();
    assert_eq!(statuses, ["superseded", "active"]);
    let res = app
        .send(Method::GET, &path, None, &[("authorization", &auth)])
        .await;
    assert_eq!(res.headers()["etag"], "\"2\"");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn limits_are_validated(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let message = "Check name and limits. Planned loss must fit stress and daily ceilings, and stress must fit capital.";
    for (field, value) in [
        ("planned_loss", "60"),
        ("planned_loss", "90"),
        ("stress_limit", "2000"),
        ("capital", "0"),
        ("daily_model_budget", "-1"),
        ("daily_loss", "abc"),
        ("name", "  "),
    ] {
        let mut body = input("Bad");
        body[field] = json!(value);
        let (status, err) = app.post(&account_path(&app), body, &[]).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{field}={value}");
        assert_eq!(err["message"], message, "{field}={value}");
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn pause_records_an_event_and_activity(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let path = format!("/v1/mandates/{}/pause", app.seeded.ids.mandate);
    for (paused, reason) in [(true, "Volatile open"), (true, "again"), (false, "ok")] {
        let (status, body) = app
            .post(&path, json!({"paused": paused, "reason": reason}), &[])
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["paused"], paused);
    }
    // The second pause changed nothing.
    assert_eq!(
        activity_messages(&app).await,
        [
            "Event-driven equities · Paused new entries",
            "Event-driven equities · Resumed entries"
        ]
    );
    let events: Vec<(String, String, String)> =
        sqlx::query_as("SELECT action, scope, reason FROM desk.pause_event ORDER BY pause_epoch")
            .fetch_all(&app.pool)
            .await
            .unwrap();
    assert_eq!(
        events,
        [
            ("pause".into(), "mandate".into(), "Volatile open".into()),
            ("resume".into(), "mandate".into(), "ok".into())
        ]
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_account_mandates_stay_drafts(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let path = format!("/v1/accounts/{}/mandates", app.seeded.ids.live_account);
    let (status, draft) = app.post(&path, input("Live idea"), &[]).await;
    assert_eq!(status, StatusCode::CREATED, "{draft}");
    let (status, err) = activate(&app, &draft, "\"1\"", "live-key-1").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(err["code"], "LIVE_DISABLED");
    let (_, list) = app.get(&path).await;
    assert_eq!(list["items"][0]["status"], "draft");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn mandates_are_tenant_isolated_and_evaluation_is_hidden(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (account, hidden) = insert_evaluation_account(&app).await;
    for path in [
        format!("/v1/accounts/{account}/mandates"),
        format!("/v1/mandates/{hidden}"),
    ] {
        assert_eq!(app.get(&path).await.0, StatusCode::NOT_FOUND, "{path}");
    }
    let other = other_tenant(&app).await;
    let mandate = format!("/v1/mandates/{}", app.seeded.ids.mandate);
    let digest = json!({"policy_digest": format!("sha256:{}", "0".repeat(64))});
    for (method, path, body) in [
        (Method::GET, account_path(&app), None),
        (Method::POST, account_path(&app), Some(input("x"))),
        (Method::GET, mandate.clone(), None),
        (Method::PATCH, mandate.clone(), Some(input("x"))),
        (Method::POST, format!("{mandate}/activate"), Some(digest)),
        (
            Method::POST,
            format!("{mandate}/pause"),
            Some(json!({"paused": true})),
        ),
    ] {
        let (status, body) = as_token(
            &app,
            &other.token,
            method.clone(),
            &path,
            body,
            &[("if-match", "\"1\"")],
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}: {body}");
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn scopes_are_enforced(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let reader = storage::seed::issue_session(
        &app.pool,
        app.seeded.ids.tenant,
        app.seeded.ids.user,
        &["research:read"],
        1,
    )
    .await
    .unwrap();
    let mandate = format!("/v1/mandates/{}", app.seeded.ids.mandate);
    for (method, path, body) in [
        (Method::POST, account_path(&app), input("x")),
        (Method::PATCH, mandate.clone(), input("x")),
        (
            Method::POST,
            format!("{mandate}/activate"),
            json!({"policy_digest": "d"}),
        ),
        (
            Method::POST,
            format!("{mandate}/pause"),
            json!({"paused": true}),
        ),
        (
            Method::PUT,
            "/v1/workspace/preferences".into(),
            json!({
            "workspace_name": "x", "timezone": "UTC", "density": "Compact",
            "show_exposure_alerts": true, "watchlist": []}),
        ),
    ] {
        let (status, _) = as_token(
            &app,
            &reader,
            method.clone(),
            &path,
            Some(body),
            &[("if-match", "1")],
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
    }
}

/// Finding edge 7 (X-1), lock point 3: the API refuses exploration on a live mandate with 403
/// (gate EXPLORATION_NOT_PAPER) whatever the confirmation; a paper mandate needs the exact typed
/// confirmation to turn it on, none to turn it off.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn exploration_is_paper_only_and_typed(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let live_path = format!("/v1/accounts/{}/mandates", app.seeded.ids.live_account);
    let (status, live) = app.post(&live_path, input("Live idea"), &[]).await;
    assert_eq!(status, StatusCode::CREATED, "{live}");
    let path = |m: &str| format!("/v1/mandates/{m}/exploration");
    let on = json!({"enabled": true, "confirmation": "EXPLORE PAPER"});
    let (status, err) = app
        .post(&path(live["mandate_id"].as_str().unwrap()), on.clone(), &[])
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{err}");
    assert_eq!(err["code"], "FORBIDDEN");
    let paper = app.seeded.ids.mandate.to_string();
    let (status, err) = app.post(&path(&paper), json!({"enabled": true}), &[]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    let (status, body) = app.post(&path(&paper), on, &[]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["exploration"],
        json!({"enabled": true, "entries_used": 0, "entries_limit": 20, "notional_cap": "200.00"})
    );
    let (status, body) = app
        .post(&path(&paper), json!({"enabled": false}), &[])
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["exploration"]["enabled"], false);
}
