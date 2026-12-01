//! Owner: RRS (fix wave). Research server side: node results, role-event audit data, run context
//! additions and sim-time stamping. Handlers run on a `desk_api` pool.
#![cfg(feature = "testkit")]

use crate::testkit::TestApp;
use axum::http::{Method, StatusCode};
use domain::fixture::SessionFixture;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use storage::testkit::second_tenant;
use uuid::Uuid;

/// Graph order in which the worker appends role events (design §9).
const APPEND_ORDER: [&str; 9] = [
    "coordinator",
    "news_analyst",
    "technical_analyst",
    "quant_researcher",
    "strategy_selector",
    "challenger",
    "portfolio_planner",
    "position_monitor",
    "outcome_reviewer",
];

fn repo(path: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}

fn fixture() -> SessionFixture {
    market::load_session(&repo("fixtures/earnings-session")).unwrap()
}

async fn started(app: &TestApp) -> String {
    let path = format!("/v1/mandates/{}/runs", app.seeded.ids.mandate);
    let (status, run) = app
        .post(
            &path,
            json!({"fixture": "earnings-session"}),
            &[("idempotency-key", "fix-rrs-key")],
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{run}");
    run["run_id"].as_str().unwrap().to_string()
}

fn node(role: &str) -> &'static str {
    match role {
        "coordinator" => "plan",
        "challenger" => "challenge",
        "strategy_selector" | "portfolio_planner" => "select",
        "position_monitor" => "watch",
        "outcome_reviewer" => "review",
        _ => "collect",
    }
}

fn invocation(role: &str) -> String {
    format!("{role}:{}:1", node(role))
}

/// A role event whose worker-supplied time is a wall clock far from the session.
fn role_event(run_id: &str, role: &str) -> Value {
    let p = fixture().provider_output(role).unwrap();
    json!({
        "role_output": {
            "schema_version": 1, "role": role, "run_id": run_id,
            "logical_invocation": invocation(role), "summary": p.summary,
            "display": {"bar": p.display.bar, "kind": p.display.kind, "title": p.display.title,
                "detail": p.display.detail},
            "output": p.output,
        },
        "node_id": node(role), "attempt": 1, "lease_epoch": 0, "input_hash": "sha256:in",
        "occurred_at": "2031-01-01T09:30:00Z",
    })
}

async fn append(app: &TestApp, run_id: &str, body: Value) -> (StatusCode, Value) {
    app.internal_post(&format!("/internal/v1/runs/{run_id}/events"), body)
        .await
}

async fn appended(app: &TestApp, run_id: &str, body: Value) -> String {
    let (status, out) = append(app, run_id, body).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    out["event_id"].as_str().unwrap().to_string()
}

/// The public trace of the run, keyed by producer.
async fn events(app: &TestApp, run_id: &str) -> HashMap<String, Value> {
    // The public stream hides events beyond the run clock.
    sqlx::query("UPDATE desk.run_clock SET bar = 23")
        .execute(&app.pool)
        .await
        .unwrap();
    let (status, body) = app
        .get(&format!("/v1/runs/{run_id}/events?format=json"))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["producer"].as_str().unwrap().to_string(), e.clone()))
        .collect()
}

async fn count(app: &TestApp, sql: &str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(&app.pool).await.unwrap()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn node_result_is_found_by_logical_invocation_and_tenant_scoped(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run_id = started(&app).await;
    let path = format!(
        "/internal/v1/runs/{run_id}/node-results/{}",
        invocation("news_analyst")
    );
    let (status, body) = app.internal_get(&path).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], "NOT_FOUND", "{body}");

    let sent = role_event(&run_id, "news_analyst");
    let event_id = appended(&app, &run_id, sent.clone()).await;
    let (status, body) = app.internal_get(&path).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({
            "node_id": "collect",
            "logical_invocation": invocation("news_analyst"),
            "attempt": 1,
            "status": "accepted",
            "result_ref": {"event_id": event_id, "role_output": sent["role_output"]},
            "actual_cost_usd": null,
        })
    );

    // A later accepted attempt of the same invocation wins; a rejected one never does.
    sqlx::query(
        "INSERT INTO desk.node_result (tenant_id, run_id, node_id, logical_invocation, attempt,
           input_hash, result_ref, lease_epoch, status, actual_cost_usd)
         SELECT tenant_id, run_id, n.node_id, logical_invocation, n.attempt, input_hash,
                result_ref, lease_epoch, n.status, 0.12
           FROM desk.node_result,
                (VALUES ('plan', 2, 'accepted'), ('watch', 3, 'rejected'))
                  AS n(node_id, attempt, status)",
    )
    .execute(&app.pool)
    .await
    .unwrap();
    let (_, body) = app.internal_get(&path).await;
    assert_eq!(
        (&body["attempt"], &body["status"], &body["actual_cost_usd"]),
        (&json!(2), &json!("accepted"), &json!("0.12"))
    );

    // Another tenant's service caller cannot read it, and a user session cannot call it.
    let other = second_tenant(&app.pool).await;
    let service = format!("Bearer {}", app.service_token);
    let tenant = other.ids.tenant.to_string();
    let headers = [
        ("authorization", service.as_str()),
        ("x-desk-tenant", tenant.as_str()),
    ];
    let res = app.send(Method::GET, &path, None, &headers).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let (status, _) = app.get(&path).await;
    assert!(
        status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN,
        "{status}"
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn role_events_carry_audit_data_and_causality(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run_id = started(&app).await;
    let created = events(&app, &run_id).await["api"]["event_id"].clone();
    let mut ids: HashMap<&str, Value> = HashMap::new();
    for role in APPEND_ORDER {
        let mut body = role_event(&run_id, role);
        if role == "news_analyst" {
            body["tool_calls"] = json!([
                {"tool": "news.read", "result_id": "E-14@1", "latency_ms": 12},
                {"tool": "source.resolve"},
            ]);
            body["reasoning_tokens"] = json!(64);
            body["evidence"] = json!([
                {"ref": "E-14@1", "publisher": "Synthetic Issuer Wire",
                 "observed_at": "2026-11-20T15:09:41Z"},
                {"ref": "E-14S1@1"},
            ]);
        }
        ids.insert(role, json!(appended(&app, &run_id, body).await));
    }
    let events = events(&app, &run_id).await;
    let event = |role: &str| events[&format!("research.{role}")].clone();

    let news = event("news_analyst");
    assert_eq!(
        news["payload"]["tool_calls"],
        json!([
            {"tool": "news.read", "result_id": "E-14@1", "latency_ms": 12},
            {"tool": "source.resolve"},
        ])
    );
    assert_eq!(news["payload"]["reasoning_tokens"], 64);
    assert_eq!(
        news["payload"]["evidence"],
        json!([
            {"ref": "E-14@1", "publisher": "Synthetic Issuer Wire",
             "observed_at": "2026-11-20T15:09:41Z"},
            {"ref": "E-14S1@1"},
        ])
    );
    // Absent audit data stays absent: the UI says "Not reported".
    let quiet = event("technical_analyst")["payload"].clone();
    for key in ["tool_calls", "reasoning_tokens", "evidence"] {
        assert!(quiet.get(key).is_none(), "{key}: {quiet}");
    }

    let parents =
        |roles: &[&str]| Value::from(roles.iter().map(|r| ids[r].clone()).collect::<Vec<_>>());
    let collect = ["news_analyst", "technical_analyst", "quant_researcher"];
    for (role, upstream, cause) in [
        ("news_analyst", &["coordinator"][..], "coordinator"),
        ("technical_analyst", &["coordinator"][..], "coordinator"),
        ("quant_researcher", &["coordinator"][..], "coordinator"),
        ("strategy_selector", &collect[..], "quant_researcher"),
        ("challenger", &collect[..], "quant_researcher"),
        (
            "portfolio_planner",
            &["strategy_selector", "challenger"][..],
            "challenger",
        ),
    ] {
        assert_eq!(event(role)["parent_event_ids"], parents(upstream), "{role}");
        assert_eq!(event(role)["causation_id"], ids[cause], "{role}");
    }
    // The first role and the later jobs are triggered by gateway events, not by another role.
    for role in ["coordinator", "position_monitor", "outcome_reviewer"] {
        assert_eq!(event(role)["parent_event_ids"], json!([created]), "{role}");
        assert_eq!(event(role)["causation_id"], created, "{role}");
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn supplied_causality_and_audit_data_are_validated(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run_id = started(&app).await;
    let first = appended(&app, &run_id, role_event(&run_id, "coordinator")).await;
    let created = events(&app, &run_id).await["api"]["event_id"].clone();

    for (key, value) in [
        ("causation_id", json!(Uuid::new_v4())),
        ("parent_event_ids", json!([Uuid::new_v4()])),
        ("parent_event_ids", json!(["not-an-event"])),
        ("evidence", json!([{"ref": "E-14@2"}])),
        ("evidence", json!([{"ref": "E-14@1", "payload": "x"}])),
        (
            "evidence",
            json!([{"ref": "E-14@1", "observed_at": "today"}]),
        ),
        ("tool_calls", json!([{"tool": "news.read", "args": {}}])),
        ("reasoning_tokens", json!(-1)),
    ] {
        let mut body = role_event(&run_id, "news_analyst");
        body[key] = value.clone();
        let (status, out) = append(&app, &run_id, body).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{key} {value}: {out}"
        );
    }
    assert_eq!(
        count(&app, "SELECT count(*) FROM desk.node_result").await,
        1
    );

    let mut body = role_event(&run_id, "news_analyst");
    body["parent_event_ids"] = json!([created, first]);
    body["causation_id"] = created.clone();
    body["reasoning_tokens"] = Value::Null;
    appended(&app, &run_id, body).await;
    let news = events(&app, &run_id).await["research.news_analyst"].clone();
    assert_eq!(news["parent_event_ids"], json!([created, first]));
    assert_eq!(news["causation_id"], created);
    assert!(news["payload"].get("reasoning_tokens").is_none());
}

/// Design C-01: pre-decision research events fall between the first known release (15:09:41) and
/// the decision (15:10:00), never before the evidence they cite or the events they consumed.
/// Monitoring and review keep the sim time of their bar.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn fixture_role_events_are_stamped_in_sim_time(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run_id = started(&app).await;
    for role in APPEND_ORDER {
        appended(&app, &run_id, role_event(&run_id, role)).await;
    }
    let events = events(&app, &run_id).await;
    let at: Vec<(&str, String)> = APPEND_ORDER
        .iter()
        .map(|role| {
            let e = &events[&format!("research.{role}")];
            (*role, e["occurred_at"].as_str().unwrap().to_string())
        })
        .collect();
    let expected = [
        ("coordinator", "2026-11-20T15:09:41Z"),
        // cites E-14S2@1, known 15:09:52
        ("news_analyst", "2026-11-20T15:09:52Z"),
        ("technical_analyst", "2026-11-20T15:09:43Z"),
        ("quant_researcher", "2026-11-20T15:09:44Z"),
        ("strategy_selector", "2026-11-20T15:09:52Z"),
        ("challenger", "2026-11-20T15:09:52Z"),
        ("portfolio_planner", "2026-11-20T15:09:52Z"),
        ("position_monitor", "2026-11-20T15:15:00Z"),
        ("outcome_reviewer", "2026-11-20T15:23:00Z"),
    ]
    .map(|(r, t)| (r, t.to_string()));
    assert_eq!(at, expected);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn run_context_returns_exit_policy_ttl_and_fallback_routes(pool: PgPool) {
    let app = TestApp::new(pool).await;
    sqlx::query(
        "UPDATE desk.model_profile_version SET fallback_provider_id = provider_id
          WHERE role = 'news_analyst'",
    )
    .execute(&app.pool)
    .await
    .unwrap();
    let run_id = started(&app).await;
    let path = format!("/internal/v1/runs/{run_id}/context");
    let (status, context) = app.internal_get(&path).await;
    assert_eq!(status, StatusCode::OK, "{context}");

    let manifest: Value = serde_json::from_str(
        &std::fs::read_to_string(repo("strategies/event-continuation/manifest.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(context["exit_policy"], manifest["exit_policy"]);
    assert_eq!(context["decision_ttl_s"], 60);

    let news = &context["profiles"][1];
    assert_eq!(news["role"], "news_analyst");
    let route = &news["fallback_routes"][0];
    assert_eq!(route["provider_id"], news["provider_id"]);
    assert_eq!(route["endpoint"], news["endpoint"]);
    assert_eq!(route["provider_type"], news["provider"]);

    // Without a selected pair there is no exit policy to report.
    sqlx::query("UPDATE desk.candidate_score SET state = 'Skipped'")
        .execute(&app.pool)
        .await
        .unwrap();
    let (status, context) = app.internal_get(&path).await;
    assert_eq!(status, StatusCode::OK, "{context}");
    assert!(context.get("exit_policy").is_none(), "{context}");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn new_abstain_codes_end_the_run_abstained(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let run_id = started(&app).await;
    for code in ["POLICY_REJECTED", "TERMS_INVALID"] {
        let (status, body) = app
            .internal_post(
                &format!("/internal/v1/runs/{run_id}/abstain"),
                json!({"reason_code": code, "message": "m"}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{code}: {body}");
        assert_eq!(body["run_status"], "Abstained");
    }
}
