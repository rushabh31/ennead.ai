//! Owner: VER (fix wave). The fix wave's new operations, called against the real server, so that
//! `tests/contract/openapi_conformance.py` validates a successful response of each. Behaviour is
//! tested by the batch that owns the operation.
mod common;

use common::*;
use reqwest::Method;
use serde_json::{json, Value};

#[test]
fn worker_process() {
    common::worker_process();
}

/// A user call that must succeed.
async fn ok(desk: &Desk, method: Method, path: &str, body: Option<Value>) -> Value {
    let key = uuid::Uuid::new_v4().to_string();
    let (status, reply) = desk
        .send(method.clone(), path, body, &[("Idempotency-Key", &key)])
        .await;
    assert!(
        (200..300).contains(&status),
        "{method} {path}: {status} {reply}"
    );
    reply
}

/// A research worker call that must succeed, recorded like the worker's own.
async fn internal(desk: &Desk, method: Method, path: &str, body: Option<Value>) -> Value {
    let path = format!("/internal/v1{path}");
    let mut request = desk
        .http
        .request(method.clone(), format!("{}{path}", desk.base))
        .bearer_auth("acceptance-service-token")
        .header("x-desk-tenant", desk.ids.tenant.to_string());
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request.send().await.expect("internal request");
    let status = response.status();
    let text = response.text().await.expect("body");
    assert!(status.is_success(), "{method} {path}: {status} {text}");
    let reply = serde_json::from_str(&text).expect("JSON body");
    record(method.as_str(), &path, status.as_u16(), &reply);
    reply
}

#[tokio::test(flavor = "multi_thread")]
async fn provider_check_credential_and_revocation_operations() {
    let desk = Desk::start().await;
    let created = ok(
        &desk,
        Method::POST,
        "/v1/providers",
        Some(json!({"name": "Research team", "type": "OpenRouter",
                    "endpoint": "https://openrouter.example.test/api/v1",
                    "method": "session", "key": "sk-demo-secret", "models": "m-one"})),
    )
    .await;
    let provider = created["id"].as_str().unwrap().to_string();

    let probed = ok(
        &desk,
        Method::POST,
        &format!("/v1/providers/{provider}/probe"),
        None,
    )
    .await;
    assert_eq!(probed["last_check"]["status"], "queued", "{probed}");
    let check = probed["last_check"]["check_id"].as_str().unwrap();
    let job = internal(&desk, Method::GET, &format!("/model-checks/{check}"), None).await;
    assert_eq!(job["provider"]["id"], provider.as_str(), "{job}");
    let credential = internal(
        &desk,
        Method::GET,
        &format!("/providers/{provider}/credential"),
        None,
    )
    .await;
    assert_eq!(credential["method"], "session");
    let done = internal(
        &desk,
        Method::POST,
        &format!("/model-checks/{check}/result"),
        Some(
            json!({"passed": true, "detail": {"models": 1}, "cost_usd": "0.0001",
                    "usage_attempt_ids": []}),
        ),
    )
    .await;
    assert_eq!(done["status"], "passed", "{done}");
    let stored = desk.get(&format!("/v1/model-checks/{check}")).await;
    assert_eq!(stored["status"], "passed", "{stored}");

    let reason = || Some(json!({"reason": "acceptance coverage"}));
    ok(
        &desk,
        Method::POST,
        &format!("/v1/providers/{provider}/disable"),
        reason(),
    )
    .await;
    ok(
        &desk,
        Method::POST,
        &format!("/v1/providers/{provider}/enable"),
        None,
    )
    .await;
    ok(
        &desk,
        Method::POST,
        "/v1/model-profiles/paper.challenger/revoke",
        reason(),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn usage_reconciliation_node_result_and_break_operations() {
    let mut desk = Desk::start().await;
    let run = desk
        .start_run(
            &desk.mandate(),
            json!({"fixture": "earnings-session", "variant": "full_team", "pace_mode": "instant"}),
        )
        .await["run_id"]
        .as_str()
        .unwrap()
        .to_string();

    // One attempt left pending, then reconciled, before any research worker runs.
    let invocation = "acceptance:reconcile";
    let reservation = internal(
        &desk,
        Method::POST,
        "/usage/reservations",
        Some(json!({"run_id": run, "role": "news_analyst",
                    "logical_invocation": invocation, "max_cost": "0.01"})),
    )
    .await;
    let attempt = internal(
        &desk,
        Method::POST,
        "/usage/attempts",
        Some(json!({
            "reservation_id": reservation["reservation_id"], "run_id": run,
            "role": "news_analyst", "logical_invocation": invocation,
            "attempt_no": 1, "provider_type": "openai", "route": "primary",
            "requested_model": "m", "profile_id": "paper.news_analyst",
            "profile_revision": 1, "prompt_digest": "sha256:p",
            "context_digest": "sha256:c", "included_source_ids": [],
            "excluded_source_ids": [], "requested_at": "2026-11-20T15:02:00Z",
            "is_fixture": true
        })),
    )
    .await;
    let attempt = attempt["attempt_id"].as_str().unwrap();
    internal(
        &desk,
        Method::POST,
        &format!("/usage/attempts/{attempt}/settle"),
        Some(
            json!({"finality": "pending", "raw_usage": null, "provider_request_id": "req-1",
                    "normalized": {"uncached_input": 420, "cached_input": 0, "cache_write": 0,
                                   "output": 95, "reasoning": 0, "reasoning_billing": "none"}}),
        ),
    )
    .await;
    let reconciled = internal(
        &desk,
        Method::POST,
        &format!("/usage/attempts/{attempt}/reconcile"),
        Some(json!({"finality": "final", "cost_usd": "0.01", "provider_request_id": null})),
    )
    .await;
    assert_eq!(reconciled["finality"], "final", "{reconciled}");

    // An accepted role result of a real fixture run.
    desk.start_workers();
    desk.wait_status(&run, "Review ready", 60).await;
    let invocation = desk
        .text(
            "SELECT logical_invocation FROM desk.node_result WHERE status = 'accepted'
              ORDER BY logical_invocation LIMIT 1",
        )
        .await;
    let result = internal(
        &desk,
        Method::GET,
        &format!("/runs/{run}/node-results/{invocation}"),
        None,
    )
    .await;
    assert_eq!(result["status"], "accepted", "{result}");

    // A warning break, listed and then dispositioned by the operator.
    let account = desk.account();
    let id = uuid::Uuid::new_v4();
    desk.execute(&format!(
        "INSERT INTO desk.reconciliation_break
           (tenant_id, break_id, account_id, environment, kind, severity, details)
         VALUES ('{}', '{id}', '{account}', 'paper', 'cash_mismatch', 'warning',
                 '{{\"ref\": \"acceptance\"}}')",
        desk.ids.tenant
    ))
    .await;
    let listed = desk
        .get(&format!("/v1/accounts/{account}/breaks?status=open"))
        .await;
    assert!(
        listed["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["break_id"] == id.to_string().as_str()),
        "{listed}"
    );
    let resolved = ok(
        &desk,
        Method::POST,
        &format!("/v1/accounts/{account}/breaks/{id}/disposition"),
        Some(json!({"disposition": "acknowledged", "reason": "acceptance coverage"})),
    )
    .await;
    assert_eq!(resolved["status"], "resolved", "{resolved}");
}
