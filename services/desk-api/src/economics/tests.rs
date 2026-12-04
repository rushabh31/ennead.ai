use crate::testkit::TestApp;
use axum::http::{header, Method, StatusCode};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

const RUN: &str = "00000000-0000-4000-8000-000000001042";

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

fn account(app: &TestApp, tail: &str) -> String {
    format!("/v1/accounts/{}/{tail}", app.seeded.ids.paper_account)
}

fn attempt_body(reservation: &Value, attempt_no: i32) -> Value {
    json!({
        "reservation_id": reservation, "run_id": RUN, "role": "coordinator",
        "logical_invocation": "coordinator:1", "attempt_no": attempt_no,
        "provider_type": "openai", "route": "primary", "requested_model": "m",
        "profile_id": "paper.coordinator", "profile_revision": 1, "prompt_digest": "sha256:p",
        "context_digest": "sha256:c", "included_source_ids": [], "excluded_source_ids": [],
        "requested_at": "2026-11-20T15:02:00Z", "is_fixture": true
    })
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn economics_fresh_install_reads_match_the_example(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let example: Value = serde_json::from_str(include_str!(
        "../../../../contracts/examples/fresh-install.json"
    ))
    .unwrap();
    let (status, summary) = app.get(&account(&app, "summary")).await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    // The example carries `daily_loss.reset_label` (midnight New York time).
    for key in [
        "equity",
        "cash",
        "reserved",
        "available",
        "session_label",
        "daily_loss",
    ] {
        assert_eq!(summary[key], example["getAccountSummary"][key], "{key}");
    }
    assert!(summary["clock_now"].is_string(), "{summary}");
    let (status, performance) = app.get(&account(&app, "performance")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(performance, example["getPerformance"]);
    let (status, receipts) = app.get(&account(&app, "receipts")).await;
    assert_eq!((status, receipts), (StatusCode::OK, json!({"items": []})));
    let (status, history) = app.get(&account(&app, "equity-history?range=1W")).await;
    assert_eq!(status, StatusCode::OK);
    // A fresh ledger is flat at opening cash on every day.
    let vector: Value = serde_json::from_str(include_str!(
        "../../../../contracts/test-vectors/numeric.json"
    ))
    .unwrap();
    let week = &vector["equity_history"]["fresh"][0];
    assert_eq!(week["range"], "1W");
    assert_eq!(history["points"], json!(vec![&week["point"]; 7]));
    for key in ["end", "axis_labels"] {
        assert_eq!(history[key], week[key], "{key}");
    }
    assert_eq!(history["illustrative"], false);
    assert_eq!(history["dates"].as_array().unwrap().len(), 7);
    assert_eq!(history["dates"][6], "2026-11-20");
    assert_eq!(history["changes"], json!(vec!["0.00"; 7]));
    assert_eq!(history["anchor"]["index"], 0);
    assert_eq!(history["anchor"]["changes"], json!(vec!["0.00"; 7]));
    assert_eq!(history["anchor"]["change_pcts"], json!(vec!["0.00"; 7]));
    let (status, pinned) = app
        .get(&account(&app, "equity-history?range=1W&anchor=2"))
        .await;
    assert_eq!(status, StatusCode::OK, "{pinned}");
    assert_eq!(
        pinned["anchor"],
        json!({"index": 2, "date": "2026-11-16", "change": "0.00", "change_pct": "0.00",
               "changes": vec!["0.00"; 7], "change_pcts": vec!["0.00"; 7]})
    );
    for bad in [
        "equity-history",
        "equity-history?range=2W",
        "equity-history?range=1W&anchor=7",
        "equity-history?range=1W&anchor=x",
    ] {
        let (status, body) = app.get(&account(&app, bad)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn economics_usage_review_and_receipt_flow(pool: PgPool) {
    let app = TestApp::new(pool).await;
    insert_run(&app, "Researching").await;
    let receipt = format!("/v1/runs/{RUN}/receipt");
    assert_eq!(app.get(&receipt).await.0, StatusCode::NOT_FOUND);

    let reserve = |cost: &str| {
        json!({"run_id": RUN, "role": "coordinator",
               "logical_invocation": format!("coordinator:{cost}"), "max_cost": cost})
    };
    let (status, body) = app
        .internal_post("/internal/v1/usage/reservations", reserve("5.00"))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "BUDGET_EXHAUSTED");
    let mut request = reserve("0.04");
    request["logical_invocation"] = json!("coordinator:1");
    let (status, reservation) = app
        .internal_post("/internal/v1/usage/reservations", request)
        .await;
    assert_eq!(status, StatusCode::OK, "{reservation}");
    assert_eq!(reservation["state"], "held");
    let (status, attempt) = app
        .internal_post(
            "/internal/v1/usage/attempts",
            attempt_body(&reservation["reservation_id"], 1),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{attempt}");
    let settle = format!(
        "/internal/v1/usage/attempts/{}/settle",
        attempt["attempt_id"].as_str().unwrap()
    );
    let (status, settled) = app
        .internal_post(
            &settle,
            json!({"finality": "final", "raw_usage": {"input_tokens": 420},
                   "reported_cost": "0.04", "tool_charges": "0",
                   "normalized": {"uncached_input": 420, "cached_input": 0, "cache_write": 0,
                                  "output": 95, "reasoning": 0, "reasoning_billing": "none"}}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{settled}");
    assert_eq!(
        settled,
        json!({"attempt_id": attempt["attempt_id"], "finality": "final", "cost": "0.04"})
    );

    let review = format!("/internal/v1/runs/{RUN}/review");
    let (status, _) = app
        .internal_post(&review, json!({"research_ticket": null}))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "the run is not closed");
    sqlx::query("UPDATE desk.workflow_run SET status = 'Closed'")
        .execute(&app.pool)
        .await
        .unwrap();
    let episode = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO desk.position_episode (tenant_id, episode_id, account_id, environment,
           mandate_id, run_id, instrument_id, strategy_version_id, exit_policy, held_qty,
           desired_protective_qty, confirmed_protective_qty, state, opened_at, closed_at)
         SELECT tenant_id, $1, account_id, environment, mandate_id, run_id, 'SYN:KITE',
           'event-continuation@3', '{}', 0, 0, 0, 'closed', now(), now() FROM desk.workflow_run",
    )
    .bind(episode)
    .execute(&app.pool)
    .await
    .unwrap();
    let (status, body) = app
        .internal_post(&review, json!({"research_ticket": "Check the threshold."}))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"revision": 1, "status": "final"}));

    let (status, latest) = app.get(&receipt).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(latest["llm_total"], "0.04");
    assert_eq!(app.get(&format!("{receipt}?revision=1")).await.1, latest);
    assert_eq!(
        app.get(&format!("{receipt}?revision=2")).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.get(&format!("{receipt}?revision=0")).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // R-G 11: the declared `environment` is honoured; this paper run is not found in the live book.
    assert_eq!(
        app.get(&format!("{receipt}?environment=live")).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.get(&format!("{receipt}/export?environment=live"))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.get(&format!("{receipt}?environment=paper")).await.0,
        StatusCode::OK
    );
    let (status, by_trade) = app.get(&format!("/v1/trades/{episode}/receipt")).await;
    assert_eq!((status, by_trade), (StatusCode::OK, latest));
    // the trade receipt of the other book is not found either (no cross-mode reads)
    assert_eq!(
        app.get(&format!("/v1/trades/{episode}/receipt?environment=live"))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.get(&format!("/v1/trades/{episode}/receipt?environment=paper"))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        app.get(&format!("/v1/trades/{}/receipt", Uuid::new_v4()))
            .await
            .0,
        StatusCode::NOT_FOUND
    );

    let auth = format!("Bearer {}", app.seeded.token);
    let res = app
        .send(
            Method::GET,
            &format!("{receipt}/export"),
            None,
            &[("authorization", &auth)],
        )
        .await;
    assert_eq!(
        res.headers()[header::CONTENT_DISPOSITION],
        "attachment; filename=\"R-1042-receipt.json\""
    );
    let (status, export) = TestApp::read(res).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(export["run_id"], "R-1042");
    assert_eq!(export["run_uuid"], RUN);

    let (_, list) = app.get(&account(&app, "receipts")).await;
    assert_eq!(list["items"][0]["receipt_status"], "final");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn economics_auth_scopes_and_tenant_isolation(pool: PgPool) {
    let app = TestApp::new(pool).await;
    insert_run(&app, "Declined").await;
    sqlx::query(
        "INSERT INTO desk.receipt_revision (tenant_id, run_id, revision, status, body,
           journal_watermark, usage_watermark)
         VALUES ($1,$2,1,'final','{\"status\":\"final\"}','j','u')",
    )
    .bind(app.seeded.ids.tenant.as_uuid())
    .bind(RUN.parse::<Uuid>().unwrap())
    .execute(&app.pool)
    .await
    .unwrap();
    let paths = [
        account(&app, "summary"),
        account(&app, "equity-history?range=1M"),
        account(&app, "performance"),
        account(&app, "outcomes"),
        account(&app, "receipts"),
        format!("/v1/runs/{RUN}/receipt"),
        format!("/v1/runs/{RUN}/receipt/export"),
    ];
    let other = storage::testkit::second_tenant(&app.pool).await;
    let foreign = format!("Bearer {}", other.token);
    let unscoped = storage::seed::issue_session(
        &app.pool,
        app.seeded.ids.tenant,
        app.seeded.ids.user,
        &["research:read"],
        1,
    )
    .await
    .unwrap();
    let unscoped = format!("Bearer {unscoped}");
    for path in &paths {
        let (status, body) = app.get(path).await;
        assert_eq!(status, StatusCode::OK, "{path} {body}");
        for (auth, expected) in [
            (foreign.as_str(), StatusCode::NOT_FOUND),
            (unscoped.as_str(), StatusCode::FORBIDDEN),
            ("Bearer nobody", StatusCode::UNAUTHORIZED),
        ] {
            let (status, body) = app
                .request(Method::GET, path, None, &[("authorization", auth)])
                .await;
            assert_eq!(status, expected, "{path} {body}");
        }
    }
    assert_eq!(
        app.get("/v1/accounts/nope/summary").await.0,
        StatusCode::NOT_FOUND
    );
    // Internal routes need the service token, not a user session.
    let (status, _) = app
        .post("/internal/v1/usage/reservations", json!({}), &[])
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = app
        .internal_post("/internal/v1/usage/reservations", json!({}))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}
