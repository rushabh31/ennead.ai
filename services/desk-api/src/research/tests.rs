//! API tests of task A. Handlers run on a `desk_api` pool, so row-level security is real.
use crate::testkit::TestApp;
use axum::http::{Method, StatusCode};
use domain::fixture::SessionFixture;
use serde_json::{json, Value};
use sqlx::PgPool;
use storage::seed::issue_session;
use storage::testkit::second_tenant;
use uuid::Uuid;

fn repo(path: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}

fn fresh_install() -> Value {
    let text = std::fs::read_to_string(repo("contracts/examples/fresh-install.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn fixture() -> SessionFixture {
    market::load_session(&repo("fixtures/earnings-session")).unwrap()
}

async fn start(app: &TestApp, key: &str, body: Value) -> (StatusCode, Value) {
    let path = format!("/v1/mandates/{}/runs", app.seeded.ids.mandate);
    app.post(&path, body, &[("idempotency-key", key)]).await
}

async fn started(app: &TestApp) -> Value {
    let (status, run) = start(app, "start-key-1", json!({"fixture": "earnings-session"})).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{run}");
    run
}

fn id(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap().to_string()
}

async fn count(app: &TestApp, sql: &str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(&app.pool).await.unwrap()
}

async fn activity(app: &TestApp) -> Vec<(String, String)> {
    sqlx::query_as("SELECT kind, message FROM desk.activity ORDER BY occurred_at, message")
        .fetch_all(&app.pool)
        .await
        .unwrap()
}

/// Every key of `expected` has the same value in `actual` (recursively).
fn assert_contains(actual: &Value, expected: &Value, at: &str) {
    match expected {
        Value::Object(map) => {
            for (k, v) in map.iter().filter(|(k, _)| !k.starts_with('$')) {
                assert_contains(&actual[k], v, &format!("{at}.{k}"));
            }
        }
        Value::Array(items) => {
            assert_eq!(
                actual.as_array().map(Vec::len),
                Some(items.len()),
                "{at}: {actual}"
            );
            for (i, v) in items.iter().enumerate() {
                assert_contains(&actual[i], v, &format!("{at}[{i}]"));
            }
        }
        other => assert_eq!(actual, other, "{at}"),
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn start_full_team_run_freezes_screens_and_enqueues(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run = started(&app).await;
    assert_eq!(run["display_id"], "R-1042");
    assert_eq!(run["status"], "Researching");
    assert!(run.get("terminal_reason_code").is_none(), "{run}");
    assert_eq!(run["variant"], "full_team");
    assert_eq!(run["environment"], "paper");
    assert_eq!(run["mandate_name"], "Event-driven equities");
    assert_eq!(run["mandate_authority"], "review");
    assert_eq!(run["reason"], Value::Null);
    assert_eq!(run["decision_id"], Value::Null);
    let pins = run["profile_pins"].as_array().unwrap();
    assert_eq!(pins.len(), 9);
    assert_eq!(pins[0]["role"], "coordinator");
    assert_eq!(pins[8]["profile_id"], "paper.outcome_reviewer");
    assert_eq!(pins[0]["revision"], 1);

    let jobs: Vec<(String, String)> =
        sqlx::query_as("SELECT kind, dedupe_key FROM desk.research_job")
            .fetch_all(&app.pool)
            .await
            .unwrap();
    assert_eq!(jobs, [("run.start".to_string(), "start".to_string())]);
    let clock: (i32, Option<String>, String, i32, bool) =
        sqlx::query_as("SELECT bar, awaiting, pace_mode, pace_ms, terminal FROM desk.run_clock")
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(
        clock,
        (0, Some("decision".into()), "stream".into(), 1800, false)
    );
    let events: Vec<(String, bool, String)> =
        sqlx::query_as("SELECT event_type, tape, producer FROM desk.trace_event ORDER BY seq")
            .fetch_all(&app.pool)
            .await
            .unwrap();
    assert_eq!(
        events,
        [("run.created".to_string(), false, "api".to_string())]
    );
    assert_eq!(
        activity(&app).await,
        [("Research".to_string(), "R-1042 · Researching".to_string())]
    );

    let expected = fresh_install()["getLatestOpportunities"].clone();
    let latest = format!(
        "/v1/accounts/{}/opportunities/latest",
        app.seeded.ids.paper_account
    );
    let (status, body) = app.get(&latest).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["run_id"], run["run_id"]);
    let mut expected_body = expected.clone();
    expected_body.as_object_mut().unwrap().remove("run_id");
    assert_contains(&body, &expected_body, "opportunities");
    assert_eq!(body["items"][0]["inputs"]["spread_bp"], "8.00");
    assert_eq!(body["items"][0]["inputs"]["effective_sample"], 138);

    let by_run = format!("/v1/runs/{}/opportunities", id(&run, "run_id"));
    let (_, all) = app.get(&by_run).await;
    assert_eq!(all["items"], body["items"]);
    let (_, eligible) = app.get(&format!("{by_run}?filter=eligible")).await;
    assert_eq!(eligible["items"].as_array().unwrap().len(), 2);
    let (_, skipped) = app.get(&format!("{by_run}?filter=skipped")).await;
    assert_eq!(skipped["items"][0]["sym"], "VLTA");
    let (status, _) = app.get(&format!("{by_run}?filter=nope")).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn start_run_is_idempotent(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let first = started(&app).await;
    // An explicit default is the same payload.
    let (status, again) = start(
        &app,
        "start-key-1",
        json!({"fixture": "earnings-session", "variant": "full_team"}),
    )
    .await;
    assert_eq!((status, &again), (StatusCode::ACCEPTED, &first));
    assert_eq!(
        count(&app, "SELECT count(*) FROM desk.workflow_run").await,
        1
    );
    assert_eq!(
        count(&app, "SELECT count(*) FROM desk.research_job").await,
        1
    );
    let (status, body) = start(
        &app,
        "start-key-1",
        json!({"fixture": "wide-spread-session"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "IDEMPOTENCY_CONFLICT");
    // A second run takes the next display id and a random run id.
    let (_, second) = start(&app, "start-key-2", json!({"fixture": "earnings-session"})).await;
    assert_eq!(second["display_id"], "R-1043");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn concurrent_requests_with_one_key_start_one_run(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let body = || json!({"fixture": "earnings-session"});
    let (a, b, c) = tokio::join!(
        start(&app, "start-key-1", body()),
        start(&app, "start-key-1", body()),
        start(&app, "start-key-1", body()),
    );
    assert_eq!(a.0, StatusCode::ACCEPTED, "{}", a.1);
    assert_eq!(a, b);
    assert_eq!(a, c);
    assert_eq!(
        count(&app, "SELECT count(*) FROM desk.workflow_run").await,
        1
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn start_run_validates_request_and_scope(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let path = format!("/v1/mandates/{}/runs", app.seeded.ids.mandate);
    let (status, _) = app
        .post(&path, json!({"fixture": "earnings-session"}), &[])
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = start(&app, "start-key-1", json!({"fixture": "other"})).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = app
        .post(
            &format!("/v1/mandates/{}/runs", Uuid::new_v4()),
            json!({"fixture": "earnings-session"}),
            &[("idempotency-key", "start-key-1")],
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let ids = &app.seeded.ids;
    let token = issue_session(&app.pool, ids.tenant, ids.user, &["trace:read"], 1)
        .await
        .unwrap();
    let auth = format!("Bearer {token}");
    let headers = [
        ("authorization", auth.as_str()),
        ("idempotency-key", "start-key-1"),
    ];
    let (status, _) = app
        .post(&path, json!({"fixture": "earnings-session"}), &headers)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    for read in [
        format!("/v1/accounts/{}/opportunities/latest", ids.paper_account),
        "/v1/strategy-versions".to_string(),
        "/v1/evaluations".to_string(),
    ] {
        let (status, _) = app.request(Method::GET, &read, None, &headers[..1]).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{read}");
    }
    assert_eq!(
        count(&app, "SELECT count(*) FROM desk.workflow_run").await,
        0
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_account_mandate_is_rejected_before_any_insert(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let ids = &app.seeded.ids;
    let live = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO desk.mandate (tenant_id, mandate_id, account_id, environment, current_revision, active_revision)
         VALUES ($1,$2,$3,'live',1,1)",
    )
    .bind(ids.tenant.as_uuid())
    .bind(live)
    .bind(ids.live_account.as_uuid())
    .execute(&app.pool)
    .await
    .unwrap();
    let (status, body) = app
        .post(
            &format!("/v1/mandates/{live}/runs"),
            json!({"fixture": "earnings-session"}),
            &[("idempotency-key", "start-key-1")],
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "LIVE_DISABLED");
    assert_eq!(
        body["message"],
        "Live trading is turned off by the operator. Nothing can be sent to a live broker."
    );
    assert_eq!(
        count(&app, "SELECT count(*) FROM desk.workflow_run").await,
        0
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn seed_pace_run_is_deterministic_and_silent(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (status, run) = start(
        &app,
        "seed-key-1042",
        json!({"fixture": "earnings-session", "pace_mode": "seed"}),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{run}");
    assert_eq!(run["run_id"], "00000000-0000-4000-8000-000000001042");
    assert_eq!(run["created_at"], "2026-11-20T15:10:00Z");
    assert!(activity(&app).await.is_empty());
}

async fn tape(app: &TestApp) -> Vec<(i32, i16, String, String, String, String)> {
    sqlx::query_as(
        "SELECT display_bar, display_role, display_kind, display_title, display_detail, producer
           FROM desk.trace_event WHERE tape ORDER BY seq",
    )
    .fetch_all(&app.pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn wide_spread_run_abstains_without_research(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (status, run) = start(
        &app,
        "wide-key-1",
        json!({"fixture": "wide-spread-session"}),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{run}");
    assert_eq!(run["status"], "Abstained");
    assert_eq!(run["reason"], "Spread exceeds the 15 bp ceiling.");
    // The reason CODE is on the Run as read (getRun, listRuns, the stream's `run` event), so a
    // reader can tell a limit from any other abstention. The fixture startRun response is the
    // stored idempotent body and is unchanged.
    let id = run["run_id"].as_str().unwrap();
    let (_, read) = app.get(&format!("/v1/runs/{id}")).await;
    assert_eq!(read["terminal_reason_code"], "SPREAD_LIMIT", "{read}");
    assert_eq!(
        count(&app, "SELECT count(*) FROM desk.research_job").await,
        0
    );
    assert_eq!(
        count(&app, "SELECT count(*) FROM desk.usage_attempt").await,
        0
    );
    let text =
        std::fs::read_to_string(repo("contracts/test-vectors/wide-spread-session.json")).unwrap();
    let vector: Value = serde_json::from_str(&text).unwrap();
    let got: Vec<Value> = tape(&app)
        .await
        .into_iter()
        .map(|(bar, role, kind, title, detail, _)| json!([bar, role, kind, title, detail, 0, "0"]))
        .collect();
    assert_eq!(Value::from(got), vector["expected"]["tape"]);
    let producers: Vec<String> = tape(&app).await.into_iter().map(|t| t.5).collect();
    assert_eq!(producers[..2], ["market.resolve", "market.resolve"]);
    let clock: (i32, bool, Option<String>) =
        sqlx::query_as("SELECT bar, terminal, awaiting FROM desk.run_clock")
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(clock, (6, true, None));
    let code: String = sqlx::query_scalar("SELECT terminal_reason_code FROM desk.workflow_run")
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(code, "SPREAD_LIMIT");
    assert!(activity(&app)
        .await
        .contains(&("Research".to_string(), "R-1042 · Abstained".to_string())));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn paused_mandate_abstains_with_the_gate_message(pool: PgPool) {
    let app = TestApp::new(pool).await;
    sqlx::query("UPDATE desk.mandate SET paused = true")
        .execute(&app.pool)
        .await
        .unwrap();
    let run = started(&app).await;
    assert_eq!(run["status"], "Abstained");
    assert_eq!(run["reason"], "Mandate is paused.");
    assert_eq!(
        count(&app, "SELECT count(*) FROM desk.research_job").await,
        0
    );
    assert_eq!(tape(&app).await.len(), 3);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn reduced_allocation_sizes_down_instead_of_abstaining(pool: PgPool) {
    let app = TestApp::new(pool).await;
    sqlx::query("UPDATE desk.mandate_allocation SET available_usd = 1500")
        .execute(&app.pool)
        .await
        .unwrap();
    let run = started(&app).await;
    assert_eq!(run["status"], "Researching");
    let path = format!("/internal/v1/runs/{}/size-preview", id(&run, "run_id"));
    let body = json!({"instrument_id": "SYN:KITE", "strategy_version": "event-continuation@3"});
    let (status, sizing) = app.internal_post(&path, body).await;
    assert_eq!(status, StatusCode::OK, "{sizing}");
    assert_eq!(sizing["quantity"], 29);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn baseline_run_submits_a_proposal(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (status, run) = start(
        &app,
        "base-key-1",
        json!({"fixture": "earnings-session", "variant": "baseline"}),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{run}");
    assert_eq!(
        count(&app, "SELECT count(*) FROM desk.research_job").await,
        0
    );
    assert_eq!(count(&app, "SELECT count(*) FROM desk.decision").await, 1);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn strategy_versions_match_the_fresh_install(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (status, before) = app.get("/v1/strategy-versions").await;
    assert_eq!(status, StatusCode::OK, "{before}");
    assert_eq!(before["items"][0]["observed_score_bp"], Value::Null);
    started(&app).await;
    let (_, body) = app.get("/v1/strategy-versions").await;
    let mut expected = fresh_install()["listStrategyVersions"].clone();
    for item in expected["items"].as_array_mut().unwrap() {
        item.as_object_mut().unwrap().remove("content_digest");
    }
    // Ennead_8 (rulings §13): the list shows the newest version per label, so "Event
    // continuation" is @5 (unscored by the seeded @3 run); the example records that response.
    assert_contains(&body, &expected, "strategies");
    let (status, one) = app.get("/v1/strategy-versions/range-breakout@2").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(one, body["items"][1]);
    assert!(one["content_digest"]
        .as_str()
        .unwrap()
        .starts_with("sha256:"));
    let (status, _) = app.get("/v1/strategy-versions/none@1").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn research_tools_read_the_pinned_inputs(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run = started(&app).await;
    let run_id = id(&run, "run_id");
    let (status, ctx) = app
        .internal_get(&format!("/internal/v1/runs/{run_id}/context"))
        .await;
    assert_eq!(status, StatusCode::OK, "{ctx}");
    assert_eq!(ctx["display_id"], "R-1042");
    assert_eq!(ctx["graph_revision"], "desk-graph@1");
    assert_eq!(ctx["required_roles"].as_array().unwrap().len(), 9);
    assert_eq!(ctx["mandate"]["capital"], "2050.00");
    assert_eq!(ctx["mandate"]["max_spread_bp"], "15");
    assert_eq!(ctx["mandate"]["per_run_model_cap"], "1.00");
    assert_eq!(ctx["budgets"]["run_limit"], "1.00");
    assert_eq!(ctx["budgets"]["day_limit"], "3.00");
    assert_eq!(ctx["budgets"]["run_settled"], "0.00");
    assert_eq!(ctx["clock"]["bar"], 0);
    assert_eq!(ctx["clock"]["clock_kind"], "simulated");
    assert_eq!(ctx["decision"], Value::Null);
    assert_eq!(ctx["position"], Value::Null);
    assert_eq!(ctx["profiles"].as_array().unwrap().len(), 9);
    assert_eq!(ctx["profiles"][0]["limits"]["timeout_ms"], 15000);
    assert_eq!(ctx["profiles"][0]["limits"]["max_attempts"], 2);
    assert_eq!(ctx["profiles"][0]["budget"]["max_call"], "0.08");
    assert_eq!(ctx["profiles"][0]["secret_ref"], "fixture");
    let snapshot = ctx["snapshot"].clone();
    assert_eq!(
        snapshot["snapshot_id"],
        "snapshot:earnings-session-v1:20261120T151000Z"
    );
    assert_eq!(
        snapshot["strategy_versions"][0]["id"],
        "event-continuation@3"
    );

    let sid = id(&snapshot, "snapshot_id");
    let base = format!("/internal/v1/snapshots/{sid}");
    let (status, evidence) = app.internal_get(&format!("{base}/evidence")).await;
    assert_eq!(status, StatusCode::OK, "{evidence}");
    let items = evidence["items"].as_array().unwrap();
    let refs: Vec<_> = items.iter().map(|i| i["ref"].as_str().unwrap()).collect();
    assert_eq!(refs, ["E-14@1", "E-14S1@1", "E-14S2@1", "E-90@1"]);
    assert!(items.iter().all(|i| i["trusted"] == false));
    assert_eq!(items[3]["category"], "commentary");
    let (_, some) = app
        .internal_get(&format!("{base}/evidence?ids=E-14@1,E-14@2"))
        .await;
    assert_eq!(some["items"].as_array().unwrap().len(), 1);

    let (status, features) = app
        .internal_get(&format!("{base}/features?instrument_id=SYN:KITE"))
        .await;
    assert_eq!(status, StatusCode::OK, "{features}");
    assert_eq!(features["feature_version"], "features@1");
    assert_eq!(features["window_end"], "2026-11-20T15:10:00Z");
    assert_eq!(features["values"][0]["value"], "8.00");
    let (status, _) = app
        .internal_get(&format!("{base}/features?instrument_id=SYN:NONE"))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, ranking) = app
        .internal_post(&format!("/internal/v1/runs/{run_id}/score"), json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{ranking}");
    assert_eq!(ranking["scorer_version"], "scorer@1");
    assert_eq!(ranking["selected"]["instrument_id"], "SYN:KITE");
    assert_eq!(ranking["selected"]["score_bp"], "18.00");
    assert_eq!(ranking["runner_up"]["score_bp"], "6.00");
    assert_eq!(ranking["pairs"][3]["score_bp"], Value::Null);
    assert_eq!(ranking["strongest_rejection"]["code"], "SCORE_NOT_POSITIVE");
    let (_, again) = app
        .internal_post(&format!("/internal/v1/runs/{run_id}/score"), json!({}))
        .await;
    assert_eq!(again["ranking_id"], ranking["ranking_id"]);

    let preview = format!("/internal/v1/runs/{run_id}/size-preview");
    let pair = json!({"instrument_id": "SYN:KITE", "strategy_version": "event-continuation@3"});
    let (status, sizing) = app.internal_post(&preview, pair.clone()).await;
    assert_eq!(status, StatusCode::OK, "{sizing}");
    assert_contains(
        &sizing,
        &json!({"quantity": 40, "limit_price": "50.05", "stop_trigger": "49.50",
            "fee_reserve": "1.00", "cash_reservation": "2003.00", "planned_loss_at_stop": "24.80",
            "stress_exit_price": "48.90", "stress_loss": "46.60", "expected_model_cost": "0.84",
            "binding": "cash", "gate_message": null,
            "components": {"cash_max": 40, "loss_max": 40, "liquidity_max": 120, "exposure_max": 100}}),
        "sizing",
    );
    assert!(sizing["sizing_id"].as_str().unwrap().starts_with("sha256:"));
    let other = json!({"instrument_id": "SYN:ORLN", "strategy_version": "range-breakout@2"});
    let (status, _) = app.internal_post(&preview, other).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    sqlx::query("UPDATE desk.mandate SET paused = true")
        .execute(&app.pool)
        .await
        .unwrap();
    let (status, body) = app.internal_post(&preview, pair).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["gate"], "MANDATE_PAUSED");

    let (status, scenario) = app
        .internal_post(
            "/internal/v1/scenarios/evaluate",
            json!({"run_id": run_id, "instrument_id": "SYN:KITE",
                "strategy_version": "event-continuation@3", "quantity": 40, "exit_price": "48.90"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{scenario}");
    assert_eq!(scenario["stress_loss"], "46.60");
    assert_eq!(scenario["stress_limit"], "55.00");
    assert_eq!(scenario["within_limit"], true);
}

fn role_event(run_id: &str, role: &str, epoch: i64) -> Value {
    let p = fixture().provider_output(role).unwrap();
    json!({
        "role_output": {
            "schema_version": 1, "role": role, "run_id": run_id,
            "logical_invocation": format!("{role}:collect:1"), "summary": p.summary,
            "display": {"bar": p.display.bar, "kind": p.display.kind, "title": p.display.title,
                "detail": p.display.detail},
            "output": p.output,
        },
        "node_id": "collect", "attempt": 1, "lease_epoch": epoch, "input_hash": "sha256:in",
        "occurred_at": "2026-11-20T15:04:00Z",
    })
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn internal_events_validate_append_and_replay(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run = started(&app).await;
    let run_id = id(&run, "run_id");
    let path = format!("/internal/v1/runs/{run_id}/events");

    let mut unknown = role_event(&run_id, "news_analyst", 0);
    unknown["role_output"]["output"]["evidence_ids"] = json!(["E-14@2"]);
    let (status, body) = app.internal_post(&path, unknown).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["message"].as_str().unwrap().contains("E-14@2"));
    let mut extra = role_event(&run_id, "news_analyst", 0);
    extra["role_output"]["output"]["quantity"] = json!(10000);
    assert_eq!(
        app.internal_post(&path, extra).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let mut mismatch = role_event(&run_id, "news_analyst", 0);
    mismatch["role_output"]["role"] = json!("challenger");
    assert_eq!(
        app.internal_post(&path, mismatch).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // G2 / R-F F6: a kind a role may not store is a 422 naming the allowed kinds, never a 500.
    for kind in [
        "Plan", "Dissent", "Asked", "Answered", "Buy", "Sell", "Order", "Gate", "Bogus",
    ] {
        let mut bad = role_event(&run_id, "news_analyst", 0);
        bad["role_output"]["display"]["kind"] = json!(kind);
        let (status, body) = app.internal_post(&path, bad).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{kind}: {body}");
        assert_eq!(body["code"], "VALIDATION", "{kind}");
    }
    let mut bad = role_event(&run_id, "news_analyst", 0);
    bad["role_output"]["display"]["kind"] = json!("Buy");
    let (_, body) = app.internal_post(&path, bad).await;
    assert!(body["message"]
        .as_str()
        .unwrap()
        .contains("Observe, Decision, Review"));
    assert_eq!(
        count(&app, "SELECT count(*) FROM desk.trace_event").await,
        1
    );

    let (status, first) = app
        .internal_post(&path, role_event(&run_id, "news_analyst", 0))
        .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(
        (&first["seq"], &first["replayed"]),
        (&json!(2), &json!(false))
    );
    let (status, replay) = app
        .internal_post(&path, role_event(&run_id, "news_analyst", 0))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(replay["seq"], first["seq"]);
    assert_eq!(replay["event_id"], first["event_id"]);
    assert_eq!(replay["replayed"], true);
    for role in domain::enums::RoleKey::ALL {
        let (status, body) = app
            .internal_post(&path, role_event(&run_id, role.key(), 0))
            .await;
        assert_eq!(status, StatusCode::OK, "{role}: {body}");
    }
    let rows = tape(&app).await;
    assert_eq!(rows.len(), 9);
    assert!(rows.contains(&(
        4,
        1,
        "Observe".into(),
        "Release verified".into(),
        "The two news headlines point to the same issuer release. Counted once.".into(),
        "research.news_analyst".into()
    )));
    assert_eq!(
        count(&app, "SELECT count(*) FROM desk.node_result").await,
        9
    );
    // Research events write no activity.
    assert_eq!(activity(&app).await.len(), 1);

    sqlx::query("UPDATE desk.research_job SET status = 'leased', lease_epoch = 3")
        .execute(&app.pool)
        .await
        .unwrap();
    let (status, body) = app
        .internal_post(&path, role_event(&run_id, "coordinator", 2))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "FENCED");
    assert_eq!(
        app.internal_post(&path, role_event(&run_id, "coordinator", 3))
            .await
            .0,
        StatusCode::OK
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn other_tenants_see_nothing(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run = started(&app).await;
    let run_id = id(&run, "run_id");
    let other = second_tenant(&app.pool).await;
    let auth = format!("Bearer {}", other.token);
    let headers = [("authorization", auth.as_str())];
    for path in [
        format!("/v1/runs/{run_id}/opportunities"),
        format!(
            "/v1/accounts/{}/opportunities/latest",
            app.seeded.ids.paper_account
        ),
    ] {
        let (status, _) = app.request(Method::GET, &path, None, &headers).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    let (status, _) = app
        .post(
            &format!("/v1/mandates/{}/runs", app.seeded.ids.mandate),
            json!({"fixture": "earnings-session"}),
            &[headers[0], ("idempotency-key", "start-key-9")],
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, own) = app
        .request(
            Method::GET,
            &format!(
                "/v1/accounts/{}/opportunities/latest",
                other.ids.paper_account
            ),
            None,
            &headers,
        )
        .await;
    assert_eq!(own["items"], json!([]));
    assert_eq!(own["run_id"], Value::Null);

    // The service caller acting for the other tenant cannot reach the run or its snapshot.
    let service = format!("Bearer {}", app.service_token);
    let tenant = other.ids.tenant.to_string();
    let headers = [
        ("authorization", service.as_str()),
        ("x-desk-tenant", tenant.as_str()),
    ];
    for path in [
        format!("/internal/v1/runs/{run_id}/context"),
        "/internal/v1/snapshots/snapshot:earnings-session-v1:20261120T151000Z/evidence".into(),
    ] {
        let res = app.send(Method::GET, &path, None, &headers).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
    }
}

async fn start_evaluation(app: &TestApp, key: &str, body: Value) -> (StatusCode, Value) {
    app.post(
        "/v1/strategy-versions/event-continuation@3/evaluations",
        body,
        &[("idempotency-key", key)],
    )
    .await
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn evaluation_requests_are_validated(pool: PgPool) {
    let app = TestApp::new(pool).await;
    for body in [
        json!({"dataset": "Earnings session", "capital": "2049.99"}),
        json!({"dataset": "Other", "capital": "2050.00"}),
        json!({"dataset": "Earnings session", "capital": 2050}),
    ] {
        let (status, _) = start_evaluation(&app, "eval-key-1", body).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    let (status, _) = app
        .post(
            "/v1/strategy-versions/none@1/evaluations",
            json!({"dataset": "Earnings session", "capital": "2050.00"}),
            &[("idempotency-key", "eval-key-1")],
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, body) = app.get("/v1/evaluations").await;
    assert_eq!((status, &body["items"]), (StatusCode::OK, &json!([])));
    let (status, _) = app
        .get(&format!("/v1/evaluations/{}", Uuid::new_v4()))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(count(&app, "SELECT count(*) FROM desk.account").await, 2);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn evaluation_runs_three_variants_in_an_isolated_account(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let body = json!({"dataset": "Earnings session", "capital": "2050.00"});
    let (status, created) = start_evaluation(&app, "eval-key-1", body.clone()).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{created}");
    assert_eq!(created["status"], "running");
    let labels: Vec<_> = created["variants"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, ["Baseline", "News analyst", "Full team"]);
    assert_eq!(created["variants"][0]["net_result"], Value::Null);
    let (_, again) = start_evaluation(&app, "eval-key-1", body).await;
    assert_eq!(again["evaluation_id"], created["evaluation_id"]);
    assert_eq!(
        count(&app, "SELECT count(*) FROM desk.workflow_run").await,
        3
    );
    assert_eq!(
        count(&app, "SELECT count(*) FROM desk.research_job").await,
        2
    );
    assert_eq!(
        count(
            &app,
            "SELECT count(*) FROM desk.workflow_run r
               JOIN desk.account a USING (tenant_id, account_id, environment)
               JOIN desk.mandate_version m ON (m.tenant_id, m.mandate_id, m.revision)
                    = (r.tenant_id, r.mandate_id, r.mandate_revision)
              WHERE a.account_kind = 'evaluation' AND a.entry_enabled AND m.authority = 'auto_paper'
                AND r.evaluation_id IS NOT NULL AND r.status = 'Researching'",
        )
        .await,
        3
    );
    // Evaluation runs never become the desk's latest opportunities.
    let (_, latest) = app
        .get(&format!(
            "/v1/accounts/{}/opportunities/latest",
            app.seeded.ids.paper_account
        ))
        .await;
    assert_eq!(latest["items"], json!([]));
    let (_, list) = app.get("/v1/evaluations").await;
    assert_eq!(list["items"][0], again);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn wide_spread_evaluation_completes_with_no_trades(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let body = json!({"dataset": "Wide-spread session", "capital": "2050.00"});
    let (status, created) = start_evaluation(&app, "eval-key-2", body).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{created}");
    let path = format!("/v1/evaluations/{}", id(&created, "evaluation_id"));
    let (_, done) = app.get(&path).await;
    assert_eq!(done["status"], "complete");
    let text = std::fs::read_to_string(repo("contracts/test-vectors/numeric.json")).unwrap();
    let vectors: Value = serde_json::from_str(&text).unwrap();
    assert_contains(
        &done["variants"],
        &vectors["evaluation"]["cases"][1]["expect"],
        "variants",
    );
    app.get(&path).await;
    assert_eq!(
        count(
            &app,
            "SELECT count(*) FROM desk.activity
              WHERE message = 'Completed fixture comparison · Wide-spread session'",
        )
        .await,
        1
    );
}

// ---------------------------------------------------------------------------------------------
// BE-MARKET4: Market runs through the public API (fixed wall clock, data written straight into
// the market tables as the worker role; no venue is contacted).
// ---------------------------------------------------------------------------------------------

mod research_market_api {
    use super::*;
    use chrono::{DateTime, Duration, Utc};
    use market::session::TradingSession;
    use market::source::{MarketBar, MarketQuote};
    use market::Universe;
    use rust_decimal_macros::dec;
    use std::sync::Arc;
    use storage::market_data as md;
    use storage::scoring::{Calibration, ScoringSource};
    use storage::testkit::role_pool;

    fn now() -> DateTime<Utc> {
        "2026-12-01T15:00:00Z".parse().unwrap()
    }

    /// TEST-ONLY calibration, injected in code through `AppState::scoring`.
    struct TestCalibration;

    impl ScoringSource for TestCalibration {
        fn label(&self) -> &str {
            "TEST-ONLY calibration"
        }

        fn calibration(&self, _: &str, version: &str) -> Option<Calibration> {
            (version == "range-breakout@3").then_some(Calibration {
                ev_net: Some(dec!(12.00)),
                lower_bound: Some(dec!(3.00)),
                es95: Some(dec!(20.00)),
                model_support: true,
                capacity_ok: true,
                stress_ok: true,
                lambda: dec!(0.10),
                reserved_capital: dec!(1000),
            })
        }
    }

    async fn market_app(pool: PgPool, scoring: Option<Arc<dyn ScoringSource>>) -> TestApp {
        let app = TestApp::with_state(pool, |s| {
            s.clock = Arc::new(domain::time::FixedClock(now()));
            if let Some(scoring) = scoring {
                s.scoring = scoring;
            }
        })
        .await;
        let t = &app.seeded;
        let c = t.ids.connections[1];
        let mut w = storage::tx::scoped(&app.api_pool, t.ids.tenant)
            .await
            .unwrap();
        md::set_universe(&mut w, c, &Universe::new(["AAPL"]).unwrap(), None)
            .await
            .unwrap();
        w.commit().await.unwrap();
        let worker = role_pool(&app.pool, "desk_worker").await;
        let open: DateTime<Utc> = "2026-12-01T14:30:00Z".parse().unwrap();
        let mut w = storage::tx::scoped(&worker, t.ids.tenant).await.unwrap();
        md::record_sessions(
            &mut w,
            c,
            &[TradingSession {
                date: "2026-12-01".parse().unwrap(),
                open_at: open,
                close_at: "2026-12-01T21:00:00Z".parse().unwrap(),
            }],
            now(),
        )
        .await
        .unwrap();
        let ts = now() - Duration::seconds(1);
        md::record_quotes(
            &mut w,
            c,
            &[MarketQuote {
                symbol: "AAPL".into(),
                bid: dec!(189.30),
                ask: dec!(189.37),
                bid_size: dec!(2),
                ask_size: dec!(3),
                venue_ts: ts,
                received_at: ts,
                feed: "iex".into(),
            }],
        )
        .await
        .unwrap();
        let bars: Vec<MarketBar> = (0..30)
            .map(|i| {
                let start = open + Duration::minutes(i);
                let px = dec!(189.00) + rust_decimal::Decimal::from(i) * dec!(0.01);
                // FIX-MKT2 (R3-5): minute 29 breaks out, so range-breakout@3's own signal enters.
                let (close, high) = if i == 29 {
                    (dec!(189.50), dec!(189.55))
                } else {
                    (px, px + dec!(0.05))
                };
                MarketBar {
                    symbol: "AAPL".into(),
                    start,
                    open: px,
                    high,
                    low: px - dec!(0.05),
                    close,
                    volume: dec!(1000),
                    trade_count: Some(10),
                    vwap: Some(px),
                    received_at: start + Duration::minutes(1),
                    feed: "iex".into(),
                }
            })
            .collect();
        md::record_bars(&mut w, c, &bars, now()).await.unwrap();
        w.commit().await.unwrap();
        for sql in [
            "UPDATE desk.broker_connection SET support_status = 'withdrawn' WHERE broker = 'simulator'",
            "UPDATE desk.mandate_version SET strategy_version_ids =
               ARRAY['event-continuation@4','range-breakout@3','trend-following@5'],
               policy = jsonb_set(policy, '{allowed_symbols}', '[\"AAPL\"]')",
        ] {
            sqlx::query(sql).execute(&app.pool).await.unwrap();
        }
        app
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_fixture_run_still_needs_a_fixture_and_a_market_run_needs_none(pool: PgPool) {
        let app = market_app(pool, None).await;
        let (status, body) = start(&app, "start-key-m1", json!({})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        let (status, run) = start(
            &app,
            "start-key-m2",
            json!({"run_source": "market", "symbol": "AAPL"}),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{run}");
        // The production scoring source: no calibration, so the run abstains visibly.
        assert_eq!(run["status"], "Abstained", "{run}");
        assert_eq!(
            run["reason"]
                .as_str()
                .map(|r| r.contains("No calibrated model")),
            Some(true)
        );
        assert_eq!(run["run_source"], "market");
        assert_eq!(run["market_symbol"], "AAPL");
        assert_eq!(run["fixture"], Value::Null);
        let run_id = id(&run, "run_id");
        let (status, got) = app.get(&format!("/v1/runs/{run_id}")).await;
        assert_eq!(status, StatusCode::OK, "{got}");
        assert_eq!(
            (got["run_source"].clone(), got["market_symbol"].clone()),
            (json!("market"), json!("AAPL"))
        );
        // A fixture run's response carries no run_source (unchanged shape).
        let (_, fixture_run) =
            start(&app, "start-key-m3", json!({"fixture": "earnings-session"})).await;
        assert!(fixture_run.get("run_source").is_none(), "{fixture_run}");
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_test_calibrated_market_run_is_proposed_and_approved_through_the_api(pool: PgPool) {
        let app = market_app(pool, Some(Arc::new(TestCalibration))).await;
        let (status, run) = start(
            &app,
            "start-key-m4",
            json!({"run_source": "market", "symbol": "AAPL"}),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{run}");
        assert_eq!(run["status"], "Review ready", "{run}");
        let decision_id = id(&run, "decision_id");
        let (status, decision) = app.get(&format!("/v1/decisions/{decision_id}")).await;
        assert_eq!(status, StatusCode::OK, "{decision}");
        assert_eq!(decision["proposal"]["limit_price"], "189.37");
        assert_eq!(
            decision["proposal"]["exit_policy"]["protective_stop"]["trigger"],
            "187.36"
        );
        let (status, disposition) = app
            .post(
                &format!("/v1/decisions/{decision_id}/approve"),
                json!({
                    "proposal_digest": decision["proposal_digest"],
                    "account_id": decision["proposal"]["account_id"],
                    "environment": decision["proposal"]["environment"],
                    "expires_at": decision["expires_at"],
                }),
                &[("idempotency-key", "approve-key-m4")],
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{disposition}");
        assert_eq!(disposition["run_status"], "Accepted");
        assert_eq!(
            count(&app, "SELECT count(*) FROM desk.order_intent WHERE kind = 'entry' AND instrument_id = 'AAPL' AND gateway = 'alpaca_paper'").await,
            1
        );
    }
}
