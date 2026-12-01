use super::*;
use sqlx::PgPool;

fn runs_path(app: &TestApp) -> String {
    format!("/v1/accounts/{}/runs", app.seeded.ids.paper_account)
}

async fn insert_decision(app: &TestApp, run: RunId) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO desk.decision (tenant_id, decision_id, run_id, account_id, environment, mandate_id,
           mandate_revision, proposal, proposal_digest, authority, status, expires_at, created_at)
         VALUES ($1,$2,$3,$4,'paper',$5,1,$6,'sha256:x','approval_required','pending_approval',
           '2026-11-20T15:11:00Z','2026-11-20T15:10:00Z')",
    )
    .bind(app.seeded.ids.tenant.as_uuid())
    .bind(id)
    .bind(run.as_uuid())
    .bind(app.seeded.ids.paper_account.as_uuid())
    .bind(app.seeded.ids.mandate.as_uuid())
    .bind(
        repo_json("contracts/test-vectors/numeric.json")["canonical_digest"]["proposal_case"]
            ["input"]
            .clone(),
    )
    .execute(&app.pool)
    .await
    .unwrap();
    id
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn list_and_get_match_the_example(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run = seed_r1042(&app).await;
    let decision = insert_decision(&app, run).await;
    let (status, mut body) = app.get(&runs_path(&app)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["items"][0]["decision_id"], decision.to_string());
    assert_eq!(
        body["items"][0]["profile_pins"].as_array().unwrap().len(),
        9
    );
    let one = body["items"][0].clone();
    body["items"][0]["profile_pins"] = json!("pins");
    let mut want = example("listRuns");
    want["items"][0]["profile_pins"] = json!("pins");
    assert_example(&body, &want, "listRuns");
    let (status, got) = app.get(&format!("/v1/runs/{run}")).await;
    assert_eq!((status, got), (StatusCode::OK, one));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn list_pages_newest_first(pool: PgPool) {
    let app = TestApp::new(pool).await;
    insert_run(&app, &app.seeded, &RunSpec::r1042(&app.seeded)).await;
    let mut newer = RunSpec::r1042(&app.seeded);
    newer.run = Uuid::new_v4();
    newer.display_id = "R-10000";
    insert_run(&app, &app.seeded, &newer).await;
    let (_, first) = app.get(&format!("{}?limit=1", runs_path(&app))).await;
    assert_eq!(first["items"][0]["display_id"], "R-10000");
    let cursor = first["next_cursor"].as_str().unwrap();
    let (_, second) = app
        .get(&format!("{}?limit=1&cursor={cursor}", runs_path(&app)))
        .await;
    assert_eq!(second["items"][0]["display_id"], "R-1042");
    assert_eq!(second["next_cursor"], Value::Null);
}

/// Fixture tape titles BE-ROOM renamed to their Agent Room counterparts.
fn renamed_title(old: &str) -> Option<&'static str> {
    Some(match old {
        "Gap stress tested" => "Gap risk challenged",
        "Entry proposed" => "Plan v1 proposed",
        "Position under review" => "Position under watch",
        "Scale-out triggered" => "Target 1 reached",
        "First exit filled" => "Target 1 filled",
        "Trailing exit triggered" => "Stop triggered",
        _ => return None,
    })
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn snapshot_matches_the_fresh_install(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run = seed_r1042(&app).await;
    let (status, body) = app.get(&format!("/v1/runs/{run}/snapshot")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let want = example("getRunSnapshot");
    for key in [
        "clock",
        "session_label",
        "instrument",
        "spend",
        "waiting_for",
        "live_authority",
        "position",
    ] {
        assert_example(&body[key], &want[key], key);
    }
    assert_example(&body["role_states"], &want["role_states"], "role_states");
    let bars = repo_json("contracts/test-vectors/earnings-session.json")["bars"]["rows"].clone();
    assert_eq!(body["bars"].as_array().unwrap().len(), 24);
    for (got, row) in body["bars"]
        .as_array()
        .unwrap()
        .iter()
        .zip(bars.as_array().unwrap())
    {
        assert_eq!(
            got,
            &json!({"bar": row[0], "open": row[1], "high": row[2], "low": row[3], "close": row[4]})
        );
    }
    let tape: Vec<Value> = body["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["tape"] == true)
        .map(|e| json!({"type": e["type"], "producer": e["producer"], "tape": true, "display": e["display"]}))
        .collect();
    // BE-ROOM renamed six fixture titles to the Room's words (CONTRACT ISSUE until
    // contracts/examples/fresh-install.json mirrors them); a no-op once it does.
    let mut want_tape = want["events_tape"].clone();
    for row in want_tape.as_array_mut().unwrap() {
        let title = &mut row["display"]["title"];
        if let Some(new) = renamed_title(title.as_str().unwrap_or_default()) {
            *title = json!(new);
        }
    }
    assert_example(&json!(tape), &want_tape, "events_tape");
    assert_eq!(body["last_seq"], 8);
    assert_eq!(body["events"].as_array().unwrap().len(), 8);
    assert_eq!(body["decision"], Value::Null);
    assert_eq!(body["run"]["run_id"], RUN_1042);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn snapshot_gates_events_and_derives_role_phases(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run = seed_r1042(&app).await;
    append(
        &app,
        run,
        "later",
        EventType::FillBooked,
        "account.gateway",
        Some(tape(12, -1)),
    )
    .await;
    append(&app, run, "note", EventType::UsageRecorded, "api", None).await;
    let path = format!("/v1/runs/{run}/snapshot");
    let (_, body) = app.get(&path).await;
    let seqs: Vec<i64> = body["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["seq"].as_i64().unwrap())
        .collect();
    assert_eq!(seqs, [1, 2, 3, 4, 5, 6, 7, 8, 10]);
    // Resuming after `last_seq` cannot skip the hidden event.
    assert_eq!(body["last_seq"], 8);

    owner_sql(
        &app,
        "UPDATE desk.workflow_run SET status = 'Open' WHERE tenant_id = $1",
    )
    .await;
    owner_sql(
        &app,
        "UPDATE desk.run_clock SET bar = 13, awaiting = NULL WHERE tenant_id = $1",
    )
    .await;
    sqlx::query(
        "INSERT INTO desk.position_episode (tenant_id, episode_id, account_id, environment, mandate_id,
           run_id, instrument_id, strategy_version_id, exit_policy, held_qty, desired_protective_qty,
           confirmed_protective_qty, state, opened_at)
         VALUES ($1,gen_random_uuid(),$2,'paper',$3,$4,'SYN:KITE','event-continuation@3','{}',40,40,16,'open',now())",
    )
    .bind(app.seeded.ids.tenant.as_uuid())
    .bind(app.seeded.ids.paper_account.as_uuid())
    .bind(app.seeded.ids.mandate.as_uuid())
    .bind(run.as_uuid())
    .execute(&app.pool)
    .await
    .unwrap();
    let (_, body) = app.get(&path).await;
    assert_eq!(body["last_seq"], 10);
    assert_eq!(body["waiting_for"], "Exit conditions");
    assert_eq!(body["run"]["shares_held"], 40);
    assert_eq!(
        body["position"],
        json!({"held_qty": 40, "confirmed_protective_qty": 16, "desired_protective_qty": 40, "uncovered_qty": 24})
    );
    assert_eq!(body["role_states"][7]["phase"], "Monitoring");
    assert_eq!(body["role_states"][7]["input_tokens"], Value::Null);
    assert_eq!(body["role_states"][7]["cost"], Value::Null);
    assert_eq!(body["role_states"][8]["phase"], "Waiting");

    owner_sql(
        &app,
        "UPDATE desk.workflow_run SET status = 'Closed' WHERE tenant_id = $1",
    )
    .await;
    let (_, body) = app.get(&path).await;
    assert_eq!(body["waiting_for"], Value::Null);
    for i in [7, 8] {
        assert_eq!(body["role_states"][i]["phase"], "Complete");
    }

    owner_sql(
        &app,
        "UPDATE desk.workflow_run SET status = 'Abstained' WHERE tenant_id = $1",
    )
    .await;
    owner_sql(&app, "UPDATE desk.usage_attempt SET finality = 'pending' WHERE tenant_id = $1 AND role = 'coordinator'").await;
    let (_, body) = app.get(&path).await;
    for state in body["role_states"].as_array().unwrap() {
        assert_eq!(state["phase"], "Skipped");
        assert_eq!(state["one_line"], "Run ended at an eligibility gate.");
    }
    // Unsettled usage is pending, never zero.
    assert_eq!(body["role_states"][0]["cost"], Value::Null);
    assert_eq!(
        body["spend"],
        json!({"settled": "0.56", "pending_attempts": 1, "currency": "USD"})
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn snapshot_includes_the_decision(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run = seed_r1042(&app).await;
    let decision = insert_decision(&app, run).await;
    let (status, body) = app.get(&format!("/v1/runs/{run}/snapshot")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["decision"]["decision_id"], decision.to_string());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn runs_are_tenant_isolated(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run = seed_r1042(&app).await;
    let other = other_tenant(&app).await;
    for path in [
        runs_path(&app),
        format!("/v1/runs/{run}"),
        format!("/v1/runs/{run}/snapshot"),
        format!("/v1/runs/{run}/events"),
        format!("/v1/runs/{run}/events?format=json"),
    ] {
        let (status, body) = as_token(&app, &other.token, Method::GET, &path, None, &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
    }
    let (account, _) = insert_evaluation_account(&app).await;
    assert_eq!(
        app.get(&format!("/v1/accounts/{account}/runs")).await.0,
        StatusCode::NOT_FOUND
    );
}

/// A run of the locked live account, with a live mandate copied from the seeded paper one.
async fn insert_live_run(app: &TestApp) -> RunId {
    let mandate = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO desk.mandate (tenant_id, mandate_id, account_id, environment, current_revision)
         VALUES ($1,$2,$3,'live',1)",
    )
    .bind(app.seeded.ids.tenant.as_uuid())
    .bind(mandate)
    .bind(app.seeded.ids.live_account.as_uuid())
    .execute(&app.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO desk.mandate_version (tenant_id, mandate_id, revision, status, name, capital_usd,
           planned_loss_usd, stress_limit_usd, daily_loss_usd, daily_model_budget_usd, authority,
           strategy_version_ids, policy, policy_digest)
         SELECT tenant_id, $2, 1, 'draft', 'Live', capital_usd, planned_loss_usd, stress_limit_usd,
           daily_loss_usd, daily_model_budget_usd, authority, strategy_version_ids, policy, policy_digest
           FROM desk.mandate_version WHERE tenant_id = $1 AND mandate_id = $3",
    )
    .bind(app.seeded.ids.tenant.as_uuid())
    .bind(mandate)
    .bind(app.seeded.ids.mandate.as_uuid())
    .execute(&app.pool)
    .await
    .unwrap();
    let spec = RunSpec {
        run: Uuid::new_v4(),
        display_id: "R-2000",
        account: app.seeded.ids.live_account,
        environment: Environment::Live,
        mandate,
    };
    insert_run(app, &app.seeded, &spec).await
}

/// B1: one API reads both books. A run read names its book; the other book's run is not found.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn platform_two_books_one_api(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let paper = seed_r1042(&app).await;
    let live = insert_live_run(&app).await;
    for path in [
        format!("/v1/runs/{live}?environment=live"),
        format!("/v1/runs/{live}/snapshot?environment=live"),
        format!("/v1/runs/{live}/events?environment=live&format=json"),
        format!("/v1/runs/{paper}/snapshot?environment=paper"),
        format!("/v1/runs/{paper}/snapshot"),
    ] {
        let (status, body) = app.get(&path).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
    }
    let (_, snap) = app
        .get(&format!("/v1/runs/{live}/snapshot?environment=live"))
        .await;
    assert_eq!(snap["run"]["environment"], "live");
    assert_eq!(snap["live_authority"], false);
    assert_eq!(
        snap["lanes"].as_array().unwrap()[9]["name"],
        "Broker gateway"
    );
    for path in [
        format!("/v1/runs/{live}/snapshot?environment=paper"),
        format!("/v1/runs/{live}/snapshot"),
        format!("/v1/runs/{live}/events?environment=paper&format=json"),
        format!("/v1/runs/{paper}/snapshot?environment=live"),
        format!("/v1/runs/{paper}?environment=live"),
    ] {
        assert_eq!(app.get(&path).await.0, StatusCode::NOT_FOUND, "{path}");
    }
    let (status, _) = app
        .get(&format!("/v1/runs/{live}/snapshot?environment=demo"))
        .await;
    assert!(status.is_client_error(), "{status}");

    // The locked live account's reads all answer.
    let account = app.seeded.ids.live_account;
    for tail in [
        "summary",
        "orders",
        "receipts",
        "runs",
        "mandates",
        "performance",
        "equity-history?range=1W",
    ] {
        let path = format!("/v1/accounts/{account}/{tail}");
        let (status, body) = app.get(&path).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
    }
    let (_, runs) = app.get(&format!("/v1/accounts/{account}/runs")).await;
    assert_eq!(runs["items"][0]["display_id"], "R-2000");
    let (_, summary) = app.get(&format!("/v1/accounts/{account}/summary")).await;
    assert_eq!(summary["environment"], "live");
}

/// B5: the snapshot carries the Room projection, computed on the server.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn platform_snapshot_carries_the_room_projection(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run = seed_r1042(&app).await;
    let (status, body) = app.get(&format!("/v1/runs/{run}/snapshot")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for key in [
        "crew",
        "lanes",
        "phases",
        "votes",
        "dissents",
        "plan",
        "quote",
        "market_pnl",
        "pnl_by_bar",
        "spend_by_bar",
        "transcript",
    ] {
        assert!(body.get(key).is_some(), "{key}");
    }
    assert_eq!(body["crew"].as_array().unwrap().len(), 9);
    assert_eq!(body["lanes"].as_array().unwrap().len(), 11);
    assert_eq!(
        body["quote"],
        json!({"last": "49.88", "change": "0.23", "change_pct": "0.46"})
    );
    assert_eq!(body["spend_by_bar"][10], body["spend"]["settled"]);
    assert_eq!(body["market_pnl"], Value::Null);
    // No decision row in this seed: no plan yet.
    assert_eq!(body["plan"], Value::Null);
    assert_eq!(body["transcript"].as_array().unwrap().len(), 7);
    assert_eq!(body["transcript"][6]["kind"], "Plan");
}
