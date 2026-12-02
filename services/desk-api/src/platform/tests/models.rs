use super::*;
use sqlx::PgPool;

fn provider_input(method: &str) -> Value {
    json!({"name": "Research team", "type": "OpenAI", "endpoint": "https://api.example.test",
           "method": method, "key": "sk-demo-secret", "models": "m-one, m-two, m-one"})
}

async fn profile(app: &TestApp, id: &str) -> Value {
    let (_, body) = app.get("/v1/model-profiles").await;
    body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["profile_id"] == id)
        .unwrap()
        .clone()
}

/// The published values as a ProfileInput.
fn as_input(published: &Value) -> Value {
    let mut v = published.clone();
    v.as_object_mut().unwrap().remove("rev");
    v.as_object_mut().unwrap().remove("digest");
    v
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn providers_and_capabilities_match_the_examples(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (status, body) = app.get("/v1/providers").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut want = example("listProviders");
    want.as_object_mut().unwrap().remove("$note");
    assert_example(&body, &want, "listProviders");
    let id = body["items"][0]["id"].as_str().unwrap();
    let (status, caps) = app
        .get(&format!(
            "/v1/providers/{id}/models/openai-reasoning-demo/capabilities"
        ))
        .await;
    assert_eq!(status, StatusCode::OK, "{caps}");
    assert_example(
        &caps,
        &example("getModelCapabilities")["example_openai"],
        "capabilities",
    );
    let (status, _) = app
        .get(&format!("/v1/providers/{id}/models/unknown/capabilities"))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    for (i, kind, label, values) in [
        (1, "adaptive", "Adaptive thinking effort", 4),
        (2, "tokens", "Thinking budget · tokens", 1),
        (4, "toggle", "Thinking mode", 3),
    ] {
        let p = &body["items"][i];
        let (_, caps) = app
            .get(&format!(
                "/v1/providers/{}/models/{}/capabilities",
                p["id"].as_str().unwrap(),
                p["models"][0].as_str().unwrap()
            ))
            .await;
        assert_eq!(caps["reasoning"]["kind"], kind);
        assert_eq!(caps["reasoning"]["label"], label);
        assert_eq!(
            caps["reasoning"]["allowed_values"]
                .as_array()
                .unwrap()
                .len(),
            values
        );
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn model_profiles_match_the_rule(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (_, providers) = app.get("/v1/providers").await;
    let (status, body) = app.get("/v1/model-profiles").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.len(), 9);
    let assigned = [0, 1, 4, 2, 0, 3, 0, 4, 5];
    for (i, role) in RoleKey::ALL.into_iter().enumerate() {
        let p = &providers["items"][assigned[i]];
        let want = json!({
            "profile_id": format!("paper.{}", role.key()), "role": role.key(), "index": i,
            "name": role.display_name(), "duty": role.duty(), "allowed_tools": role.allowed_tools(),
            "published": {"provider": p["id"], "model": p["models"][0], "reason": "default",
                "output": 1800, "cap": "0.08", "day": "3.00", "timeout": 15,
                "prompt": format!("{}. Return a cited structured result.", role.duty()),
                "fallback": "", "tools": role.allowed_tools(), "rounds": 2, "retries": 1,
                "context": 8192, "memory": "Run and mandate", "rev": 1, "digest": "<digest>"},
            "draft": null, "draft_tested": false
        });
        assert_example(&items[i], &want, role.key());
        // The stored digest is the digest of the values shown.
        let digest = storage::seed::profile_digest(&as_input(&items[i]["published"]));
        assert_eq!(items[i]["published"]["digest"], digest);
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn provider_validation_messages(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let method = "Choose fixture, session or vault credentials for this provider.";
    let parts = "Use an HTTP(S) base URL without embedded credentials or query parameters.";
    for (field, value, message) in [
        (
            "name",
            " ",
            "Enter a name and at least one model identifier.",
        ),
        (
            "models",
            " , ",
            "Enter a name and at least one model identifier.",
        ),
        ("endpoint", "not a url", "Enter a valid endpoint URL."),
        ("endpoint", "ftp://x.test", parts),
        ("endpoint", "https://u:p@x.test", parts),
        ("endpoint", "https://x.test?a=1", parts),
        ("endpoint", "https://x.test#f", parts),
        ("method", "none", method),
        ("method", "vault", method),
    ] {
        let mut body = provider_input("session");
        body[field] = json!(value);
        let (status, err) = app.post("/v1/providers", body, &[]).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{field}={value}");
        assert_eq!(err["message"], message, "{field}={value}");
    }
    // Removing a model that a published profile uses is refused.
    let (_, list) = app.get("/v1/providers").await;
    let first = &list["items"][0];
    let (status, err) = app
        .request(
            Method::PUT,
            &format!("/v1/providers/{}", first["id"].as_str().unwrap()),
            Some(
                json!({"name": "OpenAI fixture", "type": "OpenAI", "endpoint": first["endpoint"],
                        "method": "fixture", "models": "something-else"}),
            ),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        err["message"],
        "Retain models assigned to published agent profiles."
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn session_keys_stay_in_memory(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (status, created) = app
        .post("/v1/providers", provider_input("session"), &[])
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["credential"], "session");
    assert_eq!(created["credential_label"], "Session key loaded");
    assert_eq!(created["verified"], false);
    assert_eq!(created["models"], json!(["m-one", "m-two"]));
    assert_eq!(created["endpoint"], "https://api.example.test/");
    assert!(!created.to_string().contains("sk-demo-secret"));
    let stored: String = sqlx::query_scalar(
        "SELECT (SELECT jsonb_agg(p)::text FROM desk.model_provider p)
             || (SELECT jsonb_agg(a)::text FROM desk.activity a)",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert!(!stored.contains("sk-demo-secret"));
    let id = created["id"].as_str().unwrap();
    let probe = format!("/v1/providers/{id}/probe");
    // A session provider is probed by the research worker (SC-5), so it is queued here.
    let (status, probed) = app.request(Method::POST, &probe, None, &[]).await;
    assert_eq!(
        (status, &probed["verified"]),
        (StatusCode::OK, &json!(false))
    );
    assert_eq!(probed["last_check"]["status"], "queued");
    assert_eq!(
        activity_messages(&app).await,
        [
            "Research team · Connection saved",
            "Research team · Provider check queued"
        ]
    );
    // A restarted API holds no keys.
    let mut restarted = app;
    restarted.router = crate::router(crate::AppState::new(
        restarted.api_pool.clone(),
        crate::testkit::test_config(&restarted.service_token),
    ));
    let (_, list) = restarted.get("/v1/providers").await;
    assert_eq!(list["items"][6]["credential_label"], "Re-enter session key");
    let (status, err) = restarted.request(Method::POST, &probe, None, &[]).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(err["message"], "Re-enter a session demo key first.");
    // Updating without a key leaves none; switching to vault stores the reference only.
    let mut body = provider_input("vault");
    body["ref"] = json!("vault:workspace/research");
    let (status, updated) = restarted
        .request(Method::PUT, &format!("/v1/providers/{id}"), Some(body), &[])
        .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["credential"], "vault:workspace/research");
    assert_eq!(updated["credential_label"], "Vault reference");
    assert_eq!(updated["verified"], false);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn profile_draft_test_publish_flow(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let id = "paper.challenger";
    let path = |action: &str| format!("/v1/model-profiles/{id}/{action}");
    let published = profile(&app, id).await["published"].clone();
    let mut input = as_input(&published);
    input["prompt"] = json!("Challenge harder.");

    let mut bad = input.clone();
    bad["day"] = json!("0.01");
    let (status, err) = app
        .request(Method::PUT, &path("draft"), Some(bad), &[])
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        err["message"],
        "Add instructions and a tool. Daily budget must cover one call."
    );
    let mut foreign = input.clone();
    foreign["tools"] = json!(["ledger.read"]);
    let (status, _) = app
        .request(Method::PUT, &path("draft"), Some(foreign), &[])
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, saved) = app
        .request(Method::PUT, &path("draft"), Some(input.clone()), &[])
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["draft"]["rev"], 2);
    assert_eq!(saved["draft_tested"], false);
    let digest = saved["draft"]["digest"].clone();
    let not_tested = "Test this draft with a verified provider before publishing.";
    let (status, err) = app
        .post(&path("publish"), json!({"draft_digest": digest}), &[])
        .await;
    assert_eq!(
        (status, &err["message"]),
        (StatusCode::CONFLICT, &json!(not_tested))
    );

    // A spend limit below the per-call cap fails the budget check.
    let (status, result) = app
        .post(&path("test"), json!({"test_spend_limit": "0.01"}), &[])
        .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["passed"], false);
    assert_eq!(profile(&app, id).await["draft_tested"], false);

    let (status, result) = app.request(Method::POST, &path("test"), None, &[]).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["passed"], true);
    assert_eq!(result["draft_digest"], digest);
    assert_eq!(result["projected_max_cost"], "0.08");
    assert_eq!(result["probe_cost"], "0.00");
    assert_eq!(result["checks"].as_array().unwrap().len(), 5);
    assert_eq!(profile(&app, id).await["draft_tested"], true);

    // Editing after the test invalidates it.
    input["output"] = json!(900);
    let (_, edited) = app
        .request(Method::PUT, &path("draft"), Some(input.clone()), &[])
        .await;
    assert_eq!(edited["draft_tested"], false);
    let (status, _) = app
        .post(&path("publish"), json!({"draft_digest": digest}), &[])
        .await;
    assert_eq!(status, StatusCode::CONFLICT);

    let (_, result) = app.post(&path("test"), input.clone(), &[]).await;
    let (status, done) = app
        .post(
            &path("publish"),
            json!({"draft_digest": result["draft_digest"]}),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(done["published"]["rev"], 2);
    assert_eq!(done["published"]["output"], 900);
    assert_eq!(done["draft"], Value::Null);
    let rows: Vec<(i32, String)> = sqlx::query_as(
        "SELECT revision, status FROM desk.model_profile_version WHERE profile_id = $1 ORDER BY revision",
    )
    .bind(id)
    .fetch_all(&app.pool)
    .await
    .unwrap();
    assert_eq!(rows, [(1, "superseded".into()), (2, "published".into())]);
    assert_eq!(
        activity_messages(&app).await,
        [
            "Challenger · Saved draft",
            "Challenger · Fixture validation passed",
            "Challenger · Saved draft",
            "Challenger · Fixture validation passed",
            "Challenger · Published profile v2",
        ]
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn profile_test_needs_a_ready_provider(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let id = "paper.challenger";
    let published = profile(&app, id).await["published"].clone();
    let (_, created) = app
        .post("/v1/providers", provider_input("session"), &[])
        .await;
    let ready = "Check the selected provider and fallback fixture first.";
    for field in ["provider", "fallback"] {
        let mut input = as_input(&published);
        input[field] = created["id"].clone();
        if field == "provider" {
            input["model"] = json!("m-one");
        }
        let (status, err) = app
            .post(&format!("/v1/model-profiles/{id}/test"), input, &[])
            .await;
        assert_eq!(
            (status, &err["message"]),
            (StatusCode::CONFLICT, &json!(ready)),
            "{field}"
        );
    }
    // A model outside the catalog fails the route check.
    let mut input = as_input(&published);
    input["model"] = json!("not-listed");
    let (status, result) = app
        .post(&format!("/v1/model-profiles/{id}/test"), input, &[])
        .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["passed"], false);
    assert_eq!(result["checks"][1]["name"], "route");
    assert_eq!(result["checks"][1]["ok"], false);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn models_are_tenant_isolated(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (_, list) = app.get("/v1/providers").await;
    let id = list["items"][0]["id"].as_str().unwrap();
    let other = other_tenant(&app).await;
    for (method, path, body) in [
        (
            Method::PUT,
            format!("/v1/providers/{id}"),
            Some(provider_input("fixture")),
        ),
        (Method::POST, format!("/v1/providers/{id}/probe"), None),
        (
            Method::GET,
            format!("/v1/providers/{id}/models/openai-reasoning-demo/capabilities"),
            None,
        ),
    ] {
        let (status, body) = as_token(&app, &other.token, method.clone(), &path, body, &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}: {body}");
    }
    let (_, theirs) = as_token(&app, &other.token, Method::GET, "/v1/providers", None, &[]).await;
    assert!(!theirs.to_string().contains(id));
    // Another tenant's provider cannot be used in a profile.
    let published = profile(&app, "paper.challenger").await["published"].clone();
    let (status, _) = as_token(
        &app,
        &other.token,
        Method::PUT,
        "/v1/model-profiles/paper.challenger/draft",
        Some(as_input(&published)),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

/// W10-4: a model check is created by routes that need `models:test` (probe, profile test), and
/// reading one needs the same scope. The scope is checked before the row is looked up.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn reading_a_model_check_needs_the_test_scope(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let path = format!("/v1/model-checks/{}", uuid::Uuid::new_v4());
    let session = |scopes: &'static [&'static str]| {
        storage::seed::issue_session(
            &app.pool,
            app.seeded.ids.tenant,
            app.seeded.ids.user,
            scopes,
            1,
        )
    };
    let without = session(&["research:read", "models:write"]).await.unwrap();
    let (status, body) = as_token(&app, &without, Method::GET, &path, None, &[]).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let with = session(&["models:test"]).await.unwrap();
    let (status, body) = as_token(&app, &with, Method::GET, &path, None, &[]).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}
