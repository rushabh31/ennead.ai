//! Every operation of `desk-api.v1.yaml` that the journeys and drills do not reach, called against
//! the real server, so that `tests/contract/openapi_conformance.py` validates its response. Also
//! the checks that need a running desk: sequential runs on one account reconcile, and the read
//! model shows what the UI needs.
mod common;

use common::*;
use reqwest::Method;
use serde_json::{json, Value};

#[test]
fn worker_process() {
    common::worker_process();
}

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

async fn start(desk: &Desk, variant: &str) -> String {
    desk.start_run(
        &desk.mandate(),
        json!({"fixture": "earnings-session", "variant": variant, "pace_mode": "instant"}),
    )
    .await["run_id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn workspace_provider_profile_and_connection_operations() {
    let desk = Desk::start().await;
    ok(&desk, Method::GET, "/v1/health", None).await;
    let report = ok(&desk, Method::GET, "/v1/admin/health-report", None).await;
    let latest = storage::MIGRATOR.iter().map(|m| m.version).max().unwrap();
    assert_eq!(report["schema_version"], latest, "{report}");

    let mut preferences = desk.get("/v1/workspace/preferences").await;
    preferences["density"] = json!("Compact");
    ok(
        &desk,
        Method::PUT,
        "/v1/workspace/preferences",
        Some(preferences),
    )
    .await;
    let export = desk
        .send(Method::GET, "/v1/activity/export", None, &[])
        .await;
    assert_eq!(export.0, 200, "{export:?}");
    desk.get(&format!(
        "/v1/accounts/{}/equity-history?range=1M",
        desk.account()
    ))
    .await;
    desk.get("/v1/strategy-versions/range-breakout@2").await;

    let provider = json!({"name": "Desk custom", "type": "Custom",
        "endpoint": "https://example.invalid/v1", "method": "fixture",
        "models": "custom-model-demo"});
    let created = ok(&desk, Method::POST, "/v1/providers", Some(provider.clone())).await;
    let id = created["id"].as_str().unwrap().to_string();
    ok(
        &desk,
        Method::PUT,
        &format!("/v1/providers/{id}"),
        Some(provider),
    )
    .await;
    ok(
        &desk,
        Method::POST,
        &format!("/v1/providers/{id}/probe"),
        None,
    )
    .await;

    let profiles = desk.get("/v1/model-profiles").await;
    let first = &profiles["items"][0];
    let mut draft = first["published"].clone();
    for server_owned in ["rev", "digest"] {
        draft.as_object_mut().unwrap().remove(server_owned);
    }
    draft["rounds"] = json!(3);
    let base = format!(
        "/v1/model-profiles/{}",
        first["profile_id"].as_str().unwrap()
    );
    ok(
        &desk,
        Method::PUT,
        &format!("{base}/draft"),
        Some(draft.clone()),
    )
    .await;
    let tested = ok(&desk, Method::POST, &format!("{base}/test"), Some(draft)).await;
    assert_eq!(tested["passed"], true, "{tested}");
    ok(
        &desk,
        Method::POST,
        &format!("{base}/publish"),
        Some(json!({"draft_digest": tested["draft_digest"]})),
    )
    .await;

    let connections = desk.get("/v1/connections").await;
    let connection = connections["items"][1]["connection_id"].as_str().unwrap();
    let base = format!("/v1/connections/{connection}");
    ok(
        &desk,
        Method::PUT,
        &base,
        Some(json!({"environment": "Paper", "alias": "Paper broker",
                    "ref": "vault:paper", "endpoint": "https://paper-api.alpaca.markets"})),
    )
    .await;
    // This install has no Alpaca paper key: nothing is claimed about the account.
    for (method, path) in [
        (Method::POST, format!("{base}/test")),
        (
            Method::GET,
            format!("{base}/capabilities?instrument_id=SYN:KITE&session=regular"),
        ),
    ] {
        let (status, refused) = desk.send(method, &path, None, &[]).await;
        assert_eq!(status, 409, "{path}: {refused}");
        assert_eq!(refused["code"], "NO_CREDENTIAL", "{path}: {refused}");
    }
    let simulator = connections["items"][0]["connection_id"].as_str().unwrap();
    let base = format!("/v1/connections/{simulator}");
    let result = ok(&desk, Method::POST, &format!("{base}/test"), None).await;
    assert_eq!(result["ok"], true, "{result}");
    desk.get(&format!(
        "{base}/capabilities?instrument_id=SYN:KITE&session=regular"
    ))
    .await;

    // A one-use setup token opens a session; that session can end itself.
    let setup = storage::seed::issue_setup_token(&desk.owner, desk.ids.tenant, desk.ids.user)
        .await
        .unwrap();
    let response = desk
        .http
        .post(format!("{}/v1/auth/setup", desk.base))
        .json(&json!({"token": setup}))
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success(), "{}", response.status());
    let cookie = response.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    record_response("POST", "/v1/auth/setup", response).await;
    let response = desk
        .http
        .post(format!("{}/v1/auth/logout", desk.base))
        .header("cookie", &cookie)
        .header("origin", &desk.base)
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success(), "{}", response.status());
    record_response("POST", "/v1/auth/logout", response).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn trading_operations_and_two_sessions_on_one_account() {
    let mut desk = Desk::start().await;
    // `advance` is a developer control that the workspace owner does not hold.
    let mut scopes = storage::seed::OWNER_SCOPES.to_vec();
    scopes.push("dev:clock");
    desk.token =
        storage::seed::issue_session(&desk.owner, desk.ids.tenant, desk.ids.user, &scopes, 1)
            .await
            .unwrap();
    let account = desk.account();
    let mandate = desk.mandate();

    // Decline.
    let declined = start(&desk, "baseline").await;
    let decision = desk.decision_of(&declined).await;
    ok(
        &desk,
        Method::POST,
        &format!(
            "/v1/decisions/{}/decline",
            decision["decision_id"].as_str().unwrap()
        ),
        Some(json!({"reason": "not today"})),
    )
    .await;

    // Pause, resume and a mandate pause, which bumps the account's pause epoch.
    let reason = || Some(json!({"reason": "drill"}));
    ok(
        &desk,
        Method::POST,
        &format!("/v1/accounts/{account}/pause"),
        reason(),
    )
    .await;
    ok(
        &desk,
        Method::POST,
        &format!("/v1/accounts/{account}/resume"),
        reason(),
    )
    .await;
    let epoch = "SELECT pause_epoch FROM desk.account WHERE environment = 'paper'";
    let before = desk.count(epoch).await;
    ok(
        &desk,
        Method::POST,
        &format!("/v1/mandates/{mandate}/pause"),
        Some(json!({"paused": true})),
    )
    .await;
    assert_eq!(desk.count(epoch).await, before + 1);
    ok(
        &desk,
        Method::POST,
        &format!("/v1/mandates/{mandate}/pause"),
        Some(json!({"paused": false})),
    )
    .await;
    ok(
        &desk,
        Method::POST,
        &format!("/v1/mandates/{mandate}/reset-loss-limits"),
        Some(json!({"breakers": ["daily_loss", "drawdown", "consecutive_losses"]})),
    )
    .await;

    // Requote: the terms are stale once the market has moved past the quote.
    let stale = start(&desk, "baseline").await;
    let decision = desk.decision_of(&stale).await;
    let id = decision["decision_id"].as_str().unwrap().to_string();
    desk.clock(&stale, json!({"action": "advance", "bars": 1}))
        .await;
    let (status, requoted) = desk
        .post(&format!("/v1/decisions/{id}/requote"), None)
        .await;
    assert!((200..300).contains(&status), "{status} {requoted}");
    desk.get(&format!("/v1/runs/{stale}/opportunities?filter=all"))
        .await;
    let current = desk.decision_of(&stale).await;
    ok(
        &desk,
        Method::POST,
        &format!(
            "/v1/decisions/{}/decline",
            current["decision_id"].as_str().unwrap()
        ),
        None,
    )
    .await;

    // Every pair that fails the spread gate says so, whatever the instrument's usual text is.
    let wide = desk
        .start_run(
            &mandate,
            json!({"fixture": "wide-spread-session", "variant": "baseline", "pace_mode": "instant"}),
        )
        .await;
    let screened = desk
        .get(&format!(
            "/v1/runs/{}/opportunities",
            wide["run_id"].as_str().unwrap()
        ))
        .await;
    let blocked: Vec<&Value> = screened["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["rejection_code"] == "SPREAD_LIMIT")
        .collect();
    assert!(!blocked.is_empty(), "{screened}");
    for candidate in blocked {
        assert!(
            candidate["why"]
                .as_str()
                .unwrap()
                .contains("exceeds the 15 bp mandate limit"),
            "{candidate}"
        );
    }

    // First session to its end; then a second one on the same account must still reconcile
    // although its simulator starts from the original opening cash.
    desk.start_worker(&[]);
    for (n, cash) in [(1, "25912.00"), (2, "25939.40")] {
        let run = start(&desk, "baseline").await;
        let decision = desk.decision_of(&run).await;
        let (status, body) = desk.approve(&decision).await;
        assert_eq!(status, 200, "session {n}: {body}");
        desk.wait_status(&run, "Closed", 30).await;
        tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
        assert!(
            desk.open_breaks().await.is_empty(),
            "session {n}: {:?}",
            desk.open_breaks().await
        );
        let summary = desk.get(&format!("/v1/accounts/{account}/summary")).await;
        assert_eq!(summary["cash"], cash, "session {n}: {summary}");
        let receipts = desk.get(&format!("/v1/accounts/{account}/receipts")).await;
        let trade = receipts["items"]
            .as_array()
            .unwrap()
            .iter()
            .find_map(|r| r["trade_id"].as_str())
            .unwrap_or_else(|| panic!("no trade receipt: {receipts}"))
            .to_string();
        desk.get(&format!("/v1/trades/{trade}/receipt")).await;
    }

    // Flatten an open position.
    let run = start(&desk, "baseline").await;
    let decision = desk.decision_of(&run).await;
    desk.hold_at_bar(13).await;
    assert_eq!(desk.approve(&decision).await.0, 200);
    desk.wait_count(
        "SELECT count(*) FROM desk.position_episode WHERE state = 'open' AND held_qty = 40",
        1,
        30,
    )
    .await;
    desk.clock(&run, json!({"action": "speed", "speed": 4}))
        .await;
    // Protective orders belong to the supervisor.
    let working = "FROM desk.order_intent WHERE kind = 'protective' AND state = 'acknowledged'";
    desk.wait_count(&format!("SELECT count(*) {working}"), 1, 20)
        .await;
    let stop = desk
        .text(&format!("SELECT intent_id::text {working}"))
        .await;
    let (status, refused) = desk.post(&format!("/v1/orders/{stop}/cancel"), None).await;
    assert!([403, 409, 422].contains(&status), "{status} {refused}");
    let plan = ok(
        &desk,
        Method::POST,
        &format!("/v1/accounts/{account}/flatten/preview"),
        Some(json!({})),
    )
    .await;
    ok(
        &desk,
        Method::POST,
        &format!("/v1/accounts/{account}/flatten"),
        Some(json!({"plan_digest": plan["plan_digest"], "reason": "drill"})),
    )
    .await;
    desk.release_hold().await;
    desk.wait_status(&run, "Closed", 30).await;
    assert!(
        desk.open_breaks().await.is_empty(),
        "{:?}",
        desk.open_breaks().await
    );
}

/// The Ennead wave's operations: guards, bulk cancel, model routing and live access. Live access
/// runs with the operator flag off (the acceptance desk never enables it and never reaches a real
/// Alpaca host), so GO LIVE is refused with 403 LIVE_DISABLED; every other step succeeds.
#[tokio::test(flavor = "multi_thread")]
async fn ennead_guards_routing_and_live_access_operations() {
    let desk = Desk::start().await;
    let account = desk.account();

    // Guards: a full body of the five switches.
    let guards = format!("/v1/accounts/{account}/guards");
    let mut body = desk.get(&guards).await;
    body["agent_timeout"] = json!(false);
    let saved = ok(&desk, Method::PUT, &guards, Some(body.clone())).await;
    assert_eq!(saved, body);
    let cancelled = ok(
        &desk,
        Method::POST,
        &format!("/v1/accounts/{account}/orders/cancel-working"),
        None,
    )
    .await;
    assert_eq!(cancelled["canceled"], json!([]), "{cancelled}");

    // Equity history: the anchor is always present; an index outside the series is a 422.
    let history = desk
        .get(&format!(
            "/v1/accounts/{account}/equity-history?range=1W&anchor=0"
        ))
        .await;
    assert_eq!(history["anchor"]["index"], 0, "{history}");
    let (status, _) = desk
        .send(
            Method::GET,
            &format!("/v1/accounts/{account}/equity-history?range=1W&anchor=999"),
            None,
            &[],
        )
        .await;
    assert_eq!(status, 422);

    // Model routing: read, stage a preset, discard it, stage again, publish, drop one draft.
    let catalog = ok(&desk, Method::GET, "/v1/model-catalog", None).await;
    assert!(
        !catalog["items"].as_array().unwrap().is_empty(),
        "{catalog}"
    );
    ok(
        &desk,
        Method::GET,
        "/v1/model-routing/summary?environment=paper",
        None,
    )
    .await;
    let presets = ok(&desk, Method::GET, "/v1/model-routing/presets", None).await;
    assert_eq!(presets["items"][0]["key"], "balanced", "{presets}");
    let stage = "/v1/model-routing/presets/deep/stage?environment=paper";
    ok(&desk, Method::POST, stage, None).await;
    ok(
        &desk,
        Method::POST,
        "/v1/model-routing/discard?environment=paper",
        None,
    )
    .await;
    ok(&desk, Method::POST, stage, None).await;
    let published = ok(
        &desk,
        Method::POST,
        "/v1/model-routing/publish?environment=paper",
        None,
    )
    .await;
    assert!(published["published"].is_array(), "{published}");
    let profiles = desk.get("/v1/model-profiles").await;
    let first = &profiles["items"][0];
    let mut draft = first["published"].clone();
    for server_owned in ["rev", "digest"] {
        draft.as_object_mut().unwrap().remove(server_owned);
    }
    draft["rounds"] = json!(4);
    let path = format!(
        "/v1/model-profiles/{}/draft",
        first["profile_id"].as_str().unwrap()
    );
    ok(&desk, Method::PUT, &path, Some(draft)).await;
    let dropped = ok(&desk, Method::DELETE, &path, None).await;
    assert_eq!(dropped["draft"], Value::Null, "{dropped}");

    // Live access: the five steps; GO LIVE is refused while the operator flag is off.
    let view = ok(&desk, Method::GET, "/v1/live-access", None).await;
    assert_eq!(view["operator_enabled"], false, "{view}");
    assert_eq!(view["live_ready"], false, "{view}");
    ok(
        &desk,
        Method::PUT,
        "/v1/live-access/broker",
        Some(json!({"broker": "Alpaca", "alias": "Main", "ref": "vault:alpaca-live"})),
    )
    .await;
    ok(
        &desk,
        Method::PUT,
        "/v1/live-access/limits",
        Some(json!({"capital": "2050.00", "planned_loss": "25.00",
                    "stress_limit": "55.00", "daily_loss": "100.00"})),
    )
    .await;
    ok(
        &desk,
        Method::PUT,
        "/v1/live-access/authority",
        Some(json!({"authority": "review", "expiry": "session"})),
    )
    .await;
    let key = uuid::Uuid::new_v4().to_string();
    let (status, refused) = desk
        .send(
            Method::POST,
            "/v1/live-access/unlock",
            Some(json!({"confirm": "GO LIVE"})),
            &[("Idempotency-Key", &key)],
        )
        .await;
    assert_eq!((status, &refused["code"]), (403, &json!("LIVE_DISABLED")));
    let (status, _) = desk
        .send(
            Method::POST,
            "/v1/live-access/unlock",
            Some(json!({"confirm": "go live"})),
            &[("Idempotency-Key", &key)],
        )
        .await;
    assert_eq!(status, 422);
    let revoked = ok(
        &desk,
        Method::POST,
        "/v1/live-access/revoke",
        Some(json!({"reason": "drill"})),
    )
    .await;
    assert_eq!(revoked["unlocked"], false, "{revoked}");
    // Market data (BE-MARKET): the Alpaca connection's universe and feed status, and the
    // research worker's news read. No ingest runs here, so the feed and the news are empty.
    let alpaca = desk.ids.connections[1];
    let universe = format!("/v1/connections/{alpaca}/market-universe");
    ok(&desk, Method::GET, &universe, None).await;
    let saved = ok(
        &desk,
        Method::PUT,
        &universe,
        Some(json!({"symbols": ["MSFT", "AAPL"]})),
    )
    .await;
    assert_eq!(saved["symbols"], json!(["AAPL", "MSFT"]), "{saved}");
    let feed = ok(
        &desk,
        Method::GET,
        &format!("/v1/connections/{alpaca}/market-feed"),
        None,
    )
    .await;
    assert_eq!(feed, json!([]));
    let path = format!("/internal/v1/market/news?account_id={account}&symbol=AAPL");
    let response = desk
        .http
        .get(format!("{}{path}", desk.base))
        .bearer_auth("acceptance-service-token")
        .header("x-desk-tenant", desk.ids.tenant.to_string())
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success(), "{}", response.status());
    record_response("GET", &path, response).await;

    let me = desk.get("/v1/me").await;
    assert!(
        me["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["readable"] == true),
        "{me}"
    );
}

/// Records a response made outside `Desk::send` (it needs its own credentials).
async fn record_response(method: &str, path: &str, response: reqwest::Response) {
    let status = response.status().as_u16();
    let body = response.json().await.unwrap_or(Value::Null);
    common::record(method, path, status, &body);
}
