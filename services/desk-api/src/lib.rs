//! HTTP API of the desk. This file is frozen after Wave 0: owners add code in their modules.
use axum::extract::Request;
use axum::response::{IntoResponse, Response};
use axum::Router;
use domain::error::{ApiError, ErrorCode};
use domain::time::{Clock, SystemClock};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use tower_http::services::{ServeDir, ServeFile};

pub mod config;
pub mod error;
pub mod extract;
pub mod models;
pub mod origin;
pub mod ratelimit;
pub mod routes;
pub mod sse;
#[cfg(feature = "testkit")]
pub mod testkit;

/// Task helper modules.
pub mod economics; // G
pub mod platform; // D
pub mod research; // A
pub mod trading; // B2

pub use config::ApiConfig;
pub use error::{ApiErrorResponse, ApiResult};

#[derive(Clone)]
pub struct AppState {
    /// Connected as `desk_api`.
    pub pool: sqlx::PgPool,
    pub cfg: Arc<ApiConfig>,
    pub clock: Arc<dyn Clock>,
    pub sse: crate::sse::SseHub,
    pub session_keys: crate::models::SessionKeyStore,
    /// In-memory platform state (heartbeats, rate-limit buckets), owned by task D.
    pub platform: crate::platform::PlatformState,
    /// Where Market runs' pair statistics come from. In production this is `StoredOrNone`: a Market
    /// run loads the tenant's usable stored calibrations (written only by the operator's calibrate
    /// job, approved for live only by a person) and, with none usable, abstains with
    /// `NO_MODEL_SUPPORT` exactly as `NoCalibration` does. Nothing is read from files or
    /// configuration; a test may replace it in code with its own labelled calibration.
    pub scoring: Arc<dyn storage::scoring::ScoringSource>,
}

impl AppState {
    pub fn new(pool: sqlx::PgPool, cfg: ApiConfig) -> Self {
        Self {
            sse: crate::sse::SseHub::new(pool.clone()),
            pool,
            cfg: Arc::new(cfg),
            clock: Arc::new(SystemClock),
            session_keys: Default::default(),
            platform: Default::default(),
            scoring: Arc::new(storage::scoring::StoredOrNone),
        }
    }
}

fn is_api_path(path: &str) -> bool {
    ["/v1", "/internal"].iter().any(|p| {
        path.strip_prefix(p)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}

/// Unknown API paths answer with the JSON error; other paths serve the built UI (SPA fallback).
async fn fallback(web_dir: Option<std::path::PathBuf>, req: Request) -> Response {
    let not_found =
        || ApiErrorResponse::from(ApiError::new(ErrorCode::NotFound, "Not found.")).into_response();
    match web_dir {
        Some(dir) if !is_api_path(req.uri().path()) => {
            let files = ServeDir::new(&dir).fallback(ServeFile::new(dir.join("index.html")));
            match files.oneshot(req).await {
                Ok(res) => res.into_response(),
                Err(never) => match never {},
            }
        }
        _ => not_found(),
    }
}

pub fn router(state: AppState) -> Router {
    let web_dir = state.cfg.web_dir.clone();
    let app = routes::routes()
        .fallback(move |req: Request| fallback(web_dir.clone(), req))
        .with_state(state.clone());
    let app = app.layer(axum::middleware::from_fn_with_state(
        state.clone(),
        origin::check,
    ));
    ratelimit::apply(app, &state).layer(axum::middleware::from_fn(error::correlation))
}

/// Serves until `shutdown` is cancelled.
pub async fn serve(cfg: ApiConfig, shutdown: CancellationToken) -> anyhow::Result<()> {
    let pool = storage::connect(&cfg.database_url, 10).await?;
    let listen = cfg.listen;
    let state = AppState::new(pool, cfg);
    let sse = state.sse.clone();
    let app = router(state);
    let listener = tokio::net::TcpListener::bind(listen).await?;
    tracing::info!(%listen, "desk-api listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            shutdown.cancelled().await;
            sse.shutdown();
        })
        .await?;
    Ok(())
}
