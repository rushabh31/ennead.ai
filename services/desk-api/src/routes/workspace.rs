//! Owner: task D. Preferences and the activity log.
use crate::extract::{ApiJson, Principal};
use crate::platform::page_limit;
use crate::{ApiResult, AppState};
use axum::extract::{Query, State};
use axum::http::header::CONTENT_DISPOSITION;
use axum::response::{AppendHeaders, IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use futures::FutureExt;
use serde::Deserialize;
use storage::tx;
use storage::workspace::{self, ActivityPage, Preferences};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/workspace/preferences",
            get(get_preferences).put(put_preferences),
        )
        .route("/v1/activity", get(list_activity))
        .route("/v1/activity/export", get(export_activity))
}

/// getPreferences
async fn get_preferences(
    State(state): State<AppState>,
    principal: Principal,
) -> ApiResult<Json<Preferences>> {
    let mut t = tx::scoped_read(&state.pool, principal.tenant).await?;
    Ok(Json(workspace::preferences(&mut t).await?))
}

/// putPreferences
async fn put_preferences(
    State(state): State<AppState>,
    principal: Principal,
    ApiJson(input): ApiJson<Preferences>,
) -> ApiResult<Json<Preferences>> {
    principal.require("workspace:write")?;
    let tenant = principal.tenant;
    let saved = tx::with_retry(&state.pool, tenant, move |t| {
        let input = input.clone();
        async move { workspace::save_preferences(t, tenant, input).await }.boxed()
    })
    .await?;
    Ok(Json(saved))
}

#[derive(Deserialize)]
struct PageQuery {
    cursor: Option<String>,
    limit: Option<i64>,
}

/// listActivity
async fn list_activity(
    State(state): State<AppState>,
    principal: Principal,
    Query(query): Query<PageQuery>,
) -> ApiResult<Json<ActivityPage>> {
    let limit = page_limit(query.limit)?;
    let mut t = tx::scoped_read(&state.pool, principal.tenant).await?;
    Ok(Json(
        workspace::activity_page(&mut t, query.cursor.as_deref(), limit).await?,
    ))
}

/// exportActivity
async fn export_activity(
    State(state): State<AppState>,
    principal: Principal,
) -> ApiResult<Response> {
    let mut t = tx::scoped_read(&state.pool, principal.tenant).await?;
    let items = workspace::activity_export(&mut t).await?;
    Ok((
        AppendHeaders([(
            CONTENT_DISPOSITION,
            "attachment; filename=\"vector-activity.json\"",
        )]),
        Json(items),
    )
        .into_response())
}
