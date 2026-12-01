//! In-process API harness. Handlers run on a `desk_api` pool so row-level security is real.
use crate::{ApiConfig, AppState};
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::response::Response;
use axum::Router;
use domain::enums::Environment;
use http_body_util::BodyExt;
use serde_json::Value;
use sqlx::PgPool;
use std::path::PathBuf;
use storage::testkit::{role_pool, seeded, SeededTenant};
use tower::ServiceExt;

pub struct TestApp {
    pub router: Router,
    /// Owner pool, for seeding and inserts.
    pub pool: PgPool,
    /// `desk_api` pool used by the router.
    pub api_pool: PgPool,
    pub seeded: SeededTenant,
    pub service_token: String,
}

pub fn test_config(service_token: &str) -> ApiConfig {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    ApiConfig {
        listen: ([127, 0, 0, 1], 0).into(),
        database_url: String::new(),
        mode: Environment::Paper,
        web_dir: None,
        fixtures_dir: root.join("fixtures"),
        strategies_dir: root.join("strategies"),
        service_token: service_token.into(),
        cookie_secure: false,
        live_trading: false,
    }
}

impl TestApp {
    pub async fn new(pool: PgPool) -> Self {
        Self::with_state(pool, |_| {}).await
    }

    /// [`TestApp::new`] with the app state adjusted in code (a fixed clock, a test-only scoring
    /// source); never through configuration.
    pub async fn with_state(pool: PgPool, adjust: impl FnOnce(&mut AppState)) -> Self {
        let seeded = seeded(&pool).await;
        let api_pool = role_pool(&pool, "desk_api").await;
        let service_token = "test-service-token".to_string();
        let mut state = AppState::new(api_pool.clone(), test_config(&service_token));
        adjust(&mut state);
        let router = crate::router(state);
        Self {
            router,
            pool,
            api_pool,
            seeded,
            service_token,
        }
    }

    /// Sends exactly these headers (no implicit authentication).
    pub async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        headers: &[(&str, &str)],
    ) -> Response {
        let mut req = Request::builder().method(method).uri(path);
        if body.is_some() {
            req = req.header("content-type", "application/json");
        }
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let body = body.map_or_else(Body::empty, |b| Body::from(b.to_string()));
        let req = req.body(body).expect("valid request");
        self.router.clone().oneshot(req).await.expect("infallible")
    }

    /// Status and body: JSON, or a string for non-JSON, or null when empty.
    pub async fn read(response: Response) -> (StatusCode, Value) {
        let status = response.status();
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("response body")
            .to_bytes();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into()))
        };
        (status, value)
    }

    /// As the seeded owner unless `headers` provides `authorization` or `cookie`.
    pub async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        headers: &[(&str, &str)],
    ) -> (StatusCode, Value) {
        let auth = format!("Bearer {}", self.seeded.token);
        let mut all = headers.to_vec();
        if !headers.iter().any(|(k, _)| {
            k.eq_ignore_ascii_case("authorization") || k.eq_ignore_ascii_case("cookie")
        }) {
            all.push(("authorization", &auth));
        }
        Self::read(self.send(method, path, body, &all).await).await
    }

    pub async fn get(&self, path: &str) -> (StatusCode, Value) {
        self.request(Method::GET, path, None, &[]).await
    }

    pub async fn post(
        &self,
        path: &str,
        body: Value,
        headers: &[(&str, &str)],
    ) -> (StatusCode, Value) {
        self.request(Method::POST, path, Some(body), headers).await
    }

    async fn internal(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let auth = format!("Bearer {}", self.service_token);
        let tenant = self.seeded.ids.tenant.to_string();
        let headers = [
            ("authorization", auth.as_str()),
            ("x-desk-tenant", tenant.as_str()),
        ];
        Self::read(self.send(method, path, body, &headers).await).await
    }

    pub async fn internal_get(&self, path: &str) -> (StatusCode, Value) {
        self.internal(Method::GET, path, None).await
    }

    pub async fn internal_post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        self.internal(Method::POST, path, Some(body)).await
    }
}
