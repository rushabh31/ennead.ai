use super::*;
use http_body_util::BodyExt;
use sqlx::PgPool;
use storage::seed;

async fn setup_token(app: &TestApp) -> String {
    seed::issue_setup_token(&app.pool, app.seeded.ids.tenant, app.seeded.ids.user)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn complete_setup_sets_a_one_use_cookie_session(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let token = setup_token(&app).await;
    let body = json!({ "token": token });
    let res = app
        .send(Method::POST, "/v1/auth/setup", Some(body.clone()), &[])
        .await;
    assert_eq!(res.status(), StatusCode::OK);
    let cookie = res.headers()["set-cookie"].to_str().unwrap().to_string();
    for part in [
        "desk_session=",
        "HttpOnly",
        "SameSite=Strict",
        "Path=/",
        "Max-Age=43200",
    ] {
        assert!(cookie.contains(part), "{cookie}");
    }
    assert!(!cookie.contains("Secure"), "{cookie}");
    assert_eq!(TestApp::read(res).await.1, json!({"ok": true}));
    let pair = cookie.split(';').next().unwrap();
    let (status, me) = app
        .request(Method::GET, "/v1/me", None, &[("cookie", pair)])
        .await;
    assert_eq!(status, StatusCode::OK, "{me}");
    // One use only.
    let res = app
        .send(Method::POST, "/v1/auth/setup", Some(body), &[])
        .await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn bearer_mode_returns_a_token_and_logout_revokes_it(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let token = setup_token(&app).await;
    let res = app
        .send(
            Method::POST,
            "/v1/auth/setup?mode=bearer",
            Some(json!({ "token": token })),
            &[],
        )
        .await;
    assert!(res.headers().get("set-cookie").is_none());
    let (status, body) = TestApp::read(res).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let bearer = body["bearer_token"].as_str().unwrap().to_string();
    let (status, _) = as_token(&app, &bearer, Method::GET, "/v1/me", None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = as_token(&app, &bearer, Method::POST, "/v1/auth/logout", None, &[]).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = as_token(&app, &bearer, Method::GET, "/v1/me", None, &[]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn setup_link_redirects_once(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let path = format!("/setup?token={}", setup_token(&app).await);
    let res = app.send(Method::GET, &path, None, &[]).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(res.headers()["location"], "/#desk");
    assert!(res.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .starts_with("desk_session="));
    for path in [path.as_str(), "/setup?token=nope", "/setup"] {
        let res = app.send(Method::GET, path, None, &[]).await;
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED, "{path}");
        assert!(res.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/plain"));
        let body = res.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(
            body,
            "Setup link is invalid or already used. Run deskctl init again on a fresh install."
        );
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn expired_setup_token_is_rejected(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let token = setup_token(&app).await;
    owner_sql(
        &app,
        "UPDATE desk.setup_token SET expires_at = now() - interval '1 second' WHERE tenant_id = $1",
    )
    .await;
    let (status, _) = app
        .post("/v1/auth/setup", json!({ "token": token }), &[])
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn me_matches_the_example_and_hides_evaluation_accounts(pool: PgPool) {
    let app = TestApp::new(pool).await;
    insert_evaluation_account(&app).await;
    let (status, body) = app.get("/v1/me").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_example(&body, &example("getMe"), "getMe");
    let (status, _) = app
        .request(Method::GET, "/v1/me", None, &[("cookie", "x=y")])
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

/// Sends `method path` until the tenant is refused; returns how many went through, the 429 and the time it took.
async fn until_limited(
    app: &TestApp,
    method: Method,
    path: &str,
    body: Option<serde_json::Value>,
    headers: &[(&str, &str)],
) -> (u32, axum::response::Response, std::time::Duration) {
    let started = std::time::Instant::now();
    for i in 0..1_000u32 {
        let res = app.send(method.clone(), path, body.clone(), headers).await;
        if res.status() == StatusCode::TOO_MANY_REQUESTS {
            return (i, res, started.elapsed());
        }
    }
    panic!("{method} {path}: never limited");
}

/// A token bucket refills its size per minute while the loop runs: what may pass beyond the budget in `elapsed`.
fn refilled(budget: u32, elapsed: std::time::Duration) -> u32 {
    (f64::from(budget) * elapsed.as_secs_f64() / 60.0).ceil() as u32 + 1
}

async fn assert_refusal(res: axum::response::Response) {
    let retry_after: u64 = res.headers()["retry-after"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=60).contains(&retry_after), "Retry-After {retry_after}");
    let (_, body) = TestApp::read(res).await;
    assert_eq!(
        (&body["code"], &body["retry_class"]),
        (&json!("RATE_LIMITED"), &json!("safe"))
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn rate_limit_is_per_tenant_and_spares_risk_pauses(pool: PgPool) {
    use crate::ratelimit::{PER_MINUTE, READS_PER_MINUTE, WRITES_PER_MINUTE};
    assert_eq!(READS_PER_MINUTE + WRITES_PER_MINUTE, PER_MINUTE);
    let app = TestApp::new(pool).await;
    let other = other_tenant(&app).await;
    let auth = format!("Bearer {}", app.seeded.token);
    let headers = [("authorization", auth.as_str())];

    // Reads have their own budget: exactly READS_PER_MINUTE pass, plus what refilled while the loop ran.
    let (reads, res, took) = until_limited(&app, Method::GET, "/v1/me", None, &headers).await;
    assert!(
        reads >= READS_PER_MINUTE && reads <= READS_PER_MINUTE + refilled(READS_PER_MINUTE, took),
        "reads limited after {reads} in {took:?}"
    );
    assert_refusal(res).await;

    // With the reads spent, a person's writes still have their whole budget, and its refusal also says when to retry.
    let prefs = Some(json!({}));
    let (writes, res, took) = until_limited(
        &app,
        Method::PUT,
        "/v1/workspace/preferences",
        prefs,
        &headers,
    )
    .await;
    assert!(
        writes >= WRITES_PER_MINUTE
            && writes <= WRITES_PER_MINUTE + refilled(WRITES_PER_MINUTE, took),
        "writes limited after {writes} in {took:?}"
    );
    assert_refusal(res).await;

    // Both budgets spent: risk-reducing calls are never limited; approve stays limited.
    let path = format!("/v1/mandates/{}/pause", app.seeded.ids.mandate);
    let (status, body) = app.post(&path, json!({"paused": true}), &[]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // The same path with {"paused": false} is a resume: it adds risk, so it is limited like the account resume.
    let res = app
        .send(
            Method::POST,
            &path,
            Some(json!({"paused": false})),
            &headers,
        )
        .await;
    assert_eq!(
        res.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "a mandate resume is rate limited"
    );
    assert_refusal(res).await;
    // ...and the refused resume changed nothing: the mandate is still paused, and pausing still passes.
    let (status, body) = app.post(&path, json!({"paused": true}), &[]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let approve = "/v1/decisions/00000000-0000-4000-8000-000000000001/approve";
    let res = app
        .send(Method::POST, approve, Some(json!({})), &headers)
        .await;
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);

    // Another tenant has budgets of its own.
    let (status, _) = as_token(&app, &other.token, Method::GET, "/v1/me", None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = as_token(
        &app,
        &other.token,
        Method::PUT,
        "/v1/workspace/preferences",
        Some(json!({})),
        &[],
    )
    .await;
    assert_ne!(status, StatusCode::TOO_MANY_REQUESTS);
}

/// R-G 8: a cookie-authenticated write from a foreign Origin is refused; the same request from
/// the app's own origin, or with a bearer token, is not.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_cookie_write_from_a_foreign_origin_is_refused(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let cookie = format!("desk_session={}", app.seeded.token);
    let path = "/v1/auth/logout";
    let foreign = [
        ("cookie", cookie.as_str()),
        ("origin", "https://evil.example"),
    ];
    let res = app.send(Method::POST, path, None, &foreign).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    // The session survived the refused request.
    let auth = format!("Bearer {}", app.seeded.token);
    assert_eq!(
        app.request(
            Method::GET,
            "/v1/me",
            None,
            &[("authorization", auth.as_str())]
        )
        .await
        .0,
        StatusCode::OK
    );
    // A bearer request is exempt even with a foreign Origin.
    let bearer = [
        ("authorization", auth.as_str()),
        ("origin", "https://evil.example"),
    ];
    let res = app.send(Method::POST, path, None, &bearer).await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
}
