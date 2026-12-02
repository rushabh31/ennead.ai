//! Owner: STU (fix wave). Agent Studio controls over HTTP.
use super::*;
use sqlx::PgPool;

fn provider_input(method: &str) -> Value {
    json!({"name": "Research team", "type": "OpenRouter",
           "endpoint": "https://openrouter.example.test/api/v1",
           "method": method, "key": "sk-demo-secret", "models": "m-one"})
}

async fn create(app: &TestApp, method: &str) -> String {
    let (status, body) = app.post("/v1/providers", provider_input(method), &[]).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body["id"].as_str().unwrap().to_string()
}

fn credential(id: &str) -> String {
    format!("/internal/v1/providers/{id}/credential")
}

async fn probe(app: &TestApp, id: &str) -> (StatusCode, Value) {
    app.request(
        Method::POST,
        &format!("/v1/providers/{id}/probe"),
        None,
        &[],
    )
    .await
}

async fn pass(app: &TestApp, check: &str) -> (StatusCode, Value) {
    app.internal_post(
        &format!("/internal/v1/model-checks/{check}/result"),
        json!({"passed": true, "detail": {"models": 1}, "cost_usd": "0.0001",
               "usage_attempt_ids": []}),
    )
    .await
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_credential_route_serves_only_the_service(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let id = create(&app, "session").await;
    // Round 3 (R-F F4): an unverified connection serves its credential only to its own check.
    probe(&app, &id).await;

    let auth = format!("Bearer {}", app.service_token);
    let tenant = app.seeded.ids.tenant.to_string();
    let response = app
        .send(
            Method::GET,
            &credential(&id),
            None,
            &[("authorization", &auth), ("x-desk-tenant", &tenant)],
        )
        .await;
    assert_eq!(
        response
            .headers()
            .get("cache-control")
            .map(|v| v.as_bytes()),
        Some(b"no-store".as_slice())
    );
    let (status, body) = TestApp::read(response).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"provider_type": "openrouter",
               "endpoint": "https://openrouter.example.test/api/v1",
               "method": "session", "key": "sk-demo-secret"})
    );

    // A user session is not a service token.
    let (status, body) = app.get(&credential(&id)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert!(!body.to_string().contains("sk-demo-secret"));
    assert!(!activity_messages(&app)
        .await
        .join("\n")
        .contains("sk-demo-secret"));

    // Another tenant cannot read it.
    let other = other_tenant(&app).await.ids.tenant.to_string();
    let response = app
        .send(
            Method::GET,
            &credential(&id),
            None,
            &[("authorization", &auth), ("x-desk-tenant", &other)],
        )
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    // Vault and fixture credentials carry no key.
    for (method, body_ref) in [
        ("vault", Some("vault:workspace/research")),
        ("fixture", None),
    ] {
        let mut input = provider_input(method);
        input["ref"] = json!(body_ref);
        let (_, created) = app.post("/v1/providers", input, &[]).await;
        let created = created["id"].as_str().unwrap();
        if method != "fixture" {
            // a fixture connection makes no call and needs no check
            probe(&app, created).await;
        }
        let (status, body) = app.internal_get(&credential(created)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["method"], method);
        assert!(body.get("key").is_none(), "{body}");
    }

    // A restarted API holds no keys.
    let mut restarted = app;
    restarted.router = crate::router(crate::AppState::new(
        restarted.api_pool.clone(),
        crate::testkit::test_config(&restarted.service_token),
    ));
    let (status, body) = restarted.internal_get(&credential(&id)).await;
    assert_eq!(
        (status, &body["code"]),
        (StatusCode::CONFLICT, &json!("NO_CREDENTIAL"))
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_session_probe_is_queued_until_the_worker_passes_it(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let id = create(&app, "session").await;
    let (status, body) = probe(&app, &id).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["verified"], false);
    assert_eq!(body["last_check"]["status"], "queued");
    assert_eq!(body["last_check"]["kind"], "provider_probe");
    assert_eq!(body["last_check"].as_object().unwrap().len(), 7);
    let check = body["last_check"]["check_id"].as_str().unwrap();

    let path = format!("/v1/model-checks/{check}");
    let (status, got) = app.get(&path).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(got, body["last_check"]);

    // A user session cannot report results.
    let (status, _) = app
        .post(
            &format!("/internal/v1/model-checks/{check}/result"),
            json!({"passed": true, "detail": {}, "cost_usd": "0", "usage_attempt_ids": []}),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, done) = pass(&app, check).await;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(done, json!({"check_id": check, "status": "passed"}));
    let (_, got) = app.get(&path).await;
    assert_eq!(got["status"], "passed");
    assert_eq!(got["detail"]["models"], 1);
    let (_, list) = app.get("/v1/providers").await;
    assert_eq!(list["items"][6]["verified"], true);
    assert_eq!(list["items"][6]["last_check"]["status"], "passed");

    let (status, _) = app
        .get(&format!("/v1/model-checks/{}", Uuid::new_v4()))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_non_fixture_draft_test_is_queued(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let id = create(&app, "session").await;
    let (_, probed) = probe(&app, &id).await;
    pass(&app, probed["last_check"]["check_id"].as_str().unwrap()).await;

    let (_, list) = app.get("/v1/model-profiles").await;
    let mut input = list["items"][5]["published"].clone();
    let fields = input.as_object_mut().unwrap();
    fields.remove("rev");
    fields.remove("digest");
    input["provider"] = json!(id);
    input["fallback"] = json!("");
    input["model"] = json!("m-one");
    input["reason"] = json!("default");
    input["test_spend_limit"] = json!("1.00");
    let (status, result) = app
        .post("/v1/model-profiles/paper.challenger/test", input, &[])
        .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["passed"], false);
    assert_eq!(result["check"]["status"], "queued");
    assert_eq!(result["check"]["kind"], "profile_test");
    let (status, _) = pass(&app, result["check"]["check_id"].as_str().unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    let (_, list) = app.get("/v1/model-profiles").await;
    assert_eq!(list["items"][5]["draft_tested"], true);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_worker_reads_what_a_queued_check_needs(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let id = create(&app, "session").await;
    let job = |check: &str| format!("/internal/v1/model-checks/{check}");

    let (_, probed) = probe(&app, &id).await;
    let probe_check = probed["last_check"]["check_id"].as_str().unwrap();
    let (status, body) = app.internal_get(&job(probe_check)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let provider = json!({"id": id, "type": "openrouter",
                          "endpoint": "https://openrouter.example.test/api/v1"});
    assert_eq!(
        body,
        json!({"check_id": probe_check, "kind": "provider_probe", "status": "queued",
               "provider": provider, "model": null, "profile": null, "spend_limit": "0.01"})
    );
    pass(&app, probe_check).await;
    let (_, body) = app.internal_get(&job(probe_check)).await;
    assert_eq!(body["status"], "passed");

    let (_, list) = app.get("/v1/model-profiles").await;
    let mut input = list["items"][5]["published"].clone();
    let fields = input.as_object_mut().unwrap();
    fields.remove("rev");
    fields.remove("digest");
    input["provider"] = json!(id);
    input["fallback"] = json!("");
    input["model"] = json!("m-one");
    input["reason"] = json!("default");
    input["test_spend_limit"] = json!("1.00");
    let test = "/v1/model-profiles/paper.challenger/test";
    let (_, result) = app.post(test, input.clone(), &[]).await;
    let check = result["check"]["check_id"].as_str().unwrap();
    let (status, body) = app.internal_get(&job(check)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body.as_object().unwrap().len(), 7, "{body}");
    assert_eq!(
        (&body["kind"], &body["status"], &body["model"]),
        (&json!("profile_test"), &json!("queued"), &json!("m-one"))
    );
    assert_eq!(body["provider"], provider);
    assert_eq!(body["spend_limit"], "1.00");
    let profile = &body["profile"];
    let schema = repo_json("contracts/schemas/model-profile.v1.json");
    for key in schema["required"].as_array().unwrap() {
        let key = key.as_str().unwrap();
        assert!(profile.get(key).is_some(), "profile.{key}: {profile}");
    }
    for key in profile.as_object().unwrap().keys() {
        assert!(schema["properties"].get(key).is_some(), "extra {key}");
    }
    assert_eq!(profile["profile_id"], "paper.challenger");
    assert_eq!(profile["revision"], 2);
    assert_eq!(profile["secret_ref"], Value::Null);
    assert!(!body.to_string().contains("sk-demo-secret"));

    // Only the service, only its tenant, only known checks.
    let (status, _) = app.get(&job(check)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let auth = format!("Bearer {}", app.service_token);
    let other = other_tenant(&app).await.ids.tenant.to_string();
    let response = app
        .send(
            Method::GET,
            &job(check),
            None,
            &[("authorization", &auth), ("x-desk-tenant", &other)],
        )
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let (status, _) = app.internal_get(&job(&Uuid::new_v4().to_string())).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A changed draft makes the queued check unrunnable.
    input["prompt"] = json!("Challenge harder.");
    app.post(test, input, &[]).await;
    let (status, body) = app.internal_get(&job(check)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");

    // So does disabling the provider.
    let (status, _) = app
        .post(
            &format!("/v1/providers/{id}/disable"),
            json!({"reason": "Key leaked."}),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = app.internal_get(&job(probe_check)).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn profiles_are_revoked_with_a_reason(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let path = "/v1/model-profiles/paper.challenger/revoke";
    for bad in [
        json!({}),
        json!({"reason": "  "}),
        json!({"reason": "x".repeat(501)}),
    ] {
        let (status, body) = app.post(path, bad, &[]).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
    let (status, body) = app
        .post(path, json!({"reason": "Prompt leaked."}), &[])
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["published"]["status"], "revoked");
    assert_eq!(
        activity_messages(&app).await,
        ["Challenger · Revoked profile v1: Prompt leaked."]
    );
    let (status, _) = app.post(path, json!({"reason": "Again."}), &[]).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = app
        .post(
            "/v1/model-profiles/paper.nobody/revoke",
            json!({"reason": "x"}),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn changing_the_endpoint_drops_the_session_key(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let id = create(&app, "session").await;
    let (_, probed) = probe(&app, &id).await;
    pass(&app, probed["last_check"]["check_id"].as_str().unwrap()).await;
    let update = |input: Value| {
        let path = format!("/v1/providers/{id}");
        let app = &app;
        async move {
            let (status, body) = app.request(Method::PUT, &path, Some(input), &[]).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            body
        }
    };

    // The same endpoint without a key keeps the key.
    let mut input = provider_input("session");
    input.as_object_mut().unwrap().remove("key");
    let kept = update(input.clone()).await;
    assert_eq!(kept["credential_label"], "Session key loaded");

    input["endpoint"] = json!("https://elsewhere.example.test/api/v1");
    let moved = update(input.clone()).await;
    assert_eq!(moved["credential_label"], "Re-enter session key");
    assert_eq!(moved["verified"], false);
    let (status, body) = app.internal_get(&credential(&id)).await;
    assert_eq!(
        (status, &body["code"]),
        (StatusCode::CONFLICT, &json!("NO_CREDENTIAL"))
    );

    // A key entered with the change belongs to the new endpoint.
    input["endpoint"] = json!("https://third.example.test/api/v1");
    input["key"] = json!("sk-new-secret");
    let rekeyed = update(input).await;
    assert_eq!(rekeyed["credential_label"], "Session key loaded");
    assert_eq!(rekeyed["verified"], false);
    // Round 3 (R-F F4): the changed connection serves its credential only to its own check.
    let (status, body) = app.internal_get(&credential(&id)).await;
    assert_eq!(
        (status, &body["code"]),
        (StatusCode::CONFLICT, &json!("NO_CREDENTIAL"))
    );
    probe(&app, &id).await;
    let (_, body) = app.internal_get(&credential(&id)).await;
    assert_eq!(body["key"], "sk-new-secret");
    assert_eq!(body["endpoint"], "https://third.example.test/api/v1");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn providers_are_disabled_and_enabled(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let id = create(&app, "session").await;
    // Round 3 (R-F F4): only a verified connection serves its credential.
    let (_, probed) = probe(&app, &id).await;
    pass(&app, probed["last_check"]["check_id"].as_str().unwrap()).await;
    let path = |action: &str| format!("/v1/providers/{id}/{action}");
    let (status, _) = app.post(&path("disable"), json!({"reason": ""}), &[]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, body) = app
        .post(&path("disable"), json!({"reason": "Key leaked."}), &[])
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["disabled_reason"], "Key leaked.");
    assert!(body["disabled_at"].is_string());
    // No key leaves the API and nothing probes while disabled.
    let (status, _) = app.internal_get(&credential(&id)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = probe(&app, &id).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, body) = app.request(Method::POST, &path("enable"), None, &[]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.get("disabled_at").is_none(), "{body}");
    let (status, _) = app.internal_get(&credential(&id)).await;
    assert_eq!(status, StatusCode::OK);
    let messages = activity_messages(&app).await;
    assert_eq!(
        messages[messages.len() - 2..],
        [
            "Research team · Disabled: Key leaked.",
            "Research team · Enabled"
        ]
    );
}
