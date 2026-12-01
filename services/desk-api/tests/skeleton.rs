//! Wave 0 skeleton: every contract operation is routed, and the shared extractors work.
use axum::http::{Method, StatusCode};
use desk_api::testkit::TestApp;
use serde_json::json;
use sqlx::PgPool;

fn concrete(path: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for c in path.chars() {
        match c {
            '{' => {
                inside = true;
                out.push_str("00000000-0000-4000-8000-000000000001");
            }
            '}' => inside = false,
            c if !inside => out.push(c),
            _ => {}
        }
    }
    out
}

/// (method, path) of every operation in both OpenAPI documents.
fn operations() -> Vec<(Method, String)> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts/openapi");
    let mut out = Vec::new();
    for file in ["desk-api.v1.yaml", "internal.v1.yaml"] {
        let text = std::fs::read_to_string(root.join(file)).unwrap();
        let (mut in_paths, mut path) = (false, String::new());
        for line in text.lines() {
            if line.trim().is_empty() || line.trim_start().starts_with('#') {
                continue;
            }
            if !line.starts_with(' ') {
                in_paths = line.starts_with("paths:");
            } else if in_paths && line.starts_with("  /") {
                path = line.trim().trim_end_matches(':').to_string();
            } else if in_paths && line.starts_with("    ") && !line.starts_with("     ") {
                let key = line.trim().split(':').next().unwrap_or_default();
                if ["get", "post", "put", "patch", "delete"].contains(&key) {
                    out.push((key.to_uppercase().parse().unwrap(), path.clone()));
                }
            }
        }
    }
    out
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn platform_every_contract_operation_is_routed(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let ops = operations();
    assert_eq!(
        ops.len(),
        116,
        "operation count changed; update the routers"
    );
    let user = format!("Bearer {}", app.seeded.token);
    let service = format!("Bearer {}", app.service_token);
    for (method, path) in ops {
        let res = app.send(method.clone(), &concrete(&path), None, &[]).await;
        // Not the 404 fallback and not 405: a handler is registered.
        let status = res.status();
        assert!(
            status != StatusCode::NOT_FOUND && status != StatusCode::METHOD_NOT_ALLOWED,
            "{method} {path}: {status}"
        );
        // Past authentication, the handler is not a "not implemented" stub.
        let auth = if path.starts_with("/internal/") {
            &service
        } else {
            &user
        };
        let res = app
            .send(
                method.clone(),
                &concrete(&path),
                None,
                &[("authorization", auth)],
            )
            .await;
        assert!(
            res.status() != StatusCode::METHOD_NOT_ALLOWED
                && res.status() != StatusCode::NOT_IMPLEMENTED,
            "{method} {path} (authenticated): {}",
            res.status()
        );
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn platform_errors_have_the_contract_shape(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let id = "11111111-1111-4111-8111-111111111111";
    let (status, body) = app
        .request(Method::GET, "/v1/nope", None, &[("x-correlation-id", id)])
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body,
        json!({"code":"NOT_FOUND","message":"Not found.","retry_class":"none","correlation_id":id})
    );
}

mod extractors {
    use super::*;
    use axum::routing::get;
    use axum::Router;
    use desk_api::extract::{IdempotencyKey, IfMatch, Principal, ServicePrincipal};
    use desk_api::testkit::test_config;
    use desk_api::{ApiResult, AppState};

    async fn me(p: Principal) -> ApiResult<String> {
        p.require("trade:approve")?;
        Ok(p.tenant.to_string())
    }
    async fn admin(p: Principal) -> ApiResult<()> {
        p.require("dev:clock")
    }
    async fn service(p: ServicePrincipal) -> String {
        p.tenant.to_string()
    }
    async fn headers(k: IdempotencyKey, m: IfMatch) -> String {
        format!("{:?} {:?}", k.0, m.0)
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn platform_extractors(pool: PgPool) {
        let mut app = TestApp::new(pool).await;
        app.router = Router::new()
            .route("/me", get(me))
            .route("/admin", get(admin))
            .route("/service", get(service))
            .route("/headers", get(headers))
            .with_state(AppState::new(
                app.api_pool.clone(),
                test_config(&app.service_token),
            ));
        let tenant = app.seeded.ids.tenant.to_string();
        let (status, body) = app.get("/me").await;
        assert_eq!(
            (status, body.as_str()),
            (StatusCode::OK, Some(tenant.as_str()))
        );
        let cookie = format!("a=b; desk_session={}", app.seeded.token);
        let (status, _) = app
            .request(Method::GET, "/me", None, &[("cookie", &cookie)])
            .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = app
            .request(
                Method::GET,
                "/me",
                None,
                &[("authorization", "Bearer wrong")],
            )
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(app.get("/admin").await.0, StatusCode::FORBIDDEN);
        assert_eq!(app.internal_get("/service").await.0, StatusCode::OK);
        assert_eq!(app.get("/service").await.0, StatusCode::UNAUTHORIZED);
        let (_, body) = app
            .request(
                Method::GET,
                "/headers",
                None,
                &[("idempotency-key", "abcdefgh"), ("if-match", "\"3\"")],
            )
            .await;
        assert_eq!(body, json!("Some(\"abcdefgh\") Some(3)"));
        let (status, _) = app
            .request(
                Method::GET,
                "/headers",
                None,
                &[("idempotency-key", "short")],
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }
}
