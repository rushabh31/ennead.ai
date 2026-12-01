//! Owner: task D. Setup, logout and the principal.
use crate::extract::{session_token, ApiJson, Principal, SESSION_COOKIE};
use crate::{ApiResult, AppState};
use axum::extract::{Query, State};
use axum::http::header::{LOCATION, SET_COOKIE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{AppendHeaders, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use domain::error::{ApiError, ErrorCode};
use serde::Deserialize;
use serde_json::json;
use storage::identity::{self, NewSession, SESSION_TTL_HOURS};
use storage::tx;

const BAD_LINK: &str =
    "Setup link is invalid or already used. Run deskctl init again on a fresh install.";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/auth/setup", post(complete_setup))
        .route("/v1/auth/logout", post(logout))
        .route("/v1/me", get(get_me))
        .route("/setup", get(setup_link))
}

fn cookie(state: &AppState, value: &str, max_age: i64) -> String {
    let secure = if state.cfg.cookie_secure {
        "; Secure"
    } else {
        ""
    };
    format!(
        "{SESSION_COOKIE}={value}; HttpOnly; SameSite=Strict; Path=/; Max-Age={max_age}{secure}"
    )
}

fn session_cookie(state: &AppState, session: &NewSession) -> String {
    cookie(state, &session.token, SESSION_TTL_HOURS * 3600)
}

#[derive(Deserialize)]
struct SetupQuery {
    mode: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetupBody {
    token: String,
}

/// completeSetup
async fn complete_setup(
    State(state): State<AppState>,
    Query(query): Query<SetupQuery>,
    ApiJson(body): ApiJson<SetupBody>,
) -> ApiResult<Response> {
    let bearer = match query.mode.as_deref() {
        None | Some("cookie") => false,
        Some("bearer") => true,
        Some(_) => {
            return Err(
                ApiError::new(ErrorCode::Validation, "mode must be cookie or bearer.").into(),
            )
        }
    };
    let session = identity::exchange_setup_token(&state.pool, &body.token)
        .await?
        .ok_or_else(|| {
            ApiError::new(
                ErrorCode::Unauthenticated,
                "Setup token is invalid, expired or already used.",
            )
        })?;
    Ok(if bearer {
        Json(json!({"ok": true, "bearer_token": session.token})).into_response()
    } else {
        (
            AppendHeaders([(SET_COOKIE, session_cookie(&state, &session))]),
            Json(json!({"ok": true})),
        )
            .into_response()
    })
}

/// logout
async fn logout(
    State(state): State<AppState>,
    principal: Principal,
    headers: HeaderMap,
) -> ApiResult<Response> {
    if let Some(token) = session_token(&headers) {
        identity::revoke_session(&state.pool, principal.tenant, token).await?;
    }
    Ok((
        StatusCode::NO_CONTENT,
        AppendHeaders([(SET_COOKIE, cookie(&state, "", 0))]),
    )
        .into_response())
}

/// getMe
async fn get_me(
    State(state): State<AppState>,
    principal: Principal,
) -> ApiResult<Json<identity::MeDto>> {
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    let me = identity::me(&mut t, principal.tenant, principal.user, principal.scopes).await?;
    Ok(Json(me))
}

#[derive(Deserialize)]
struct LinkQuery {
    token: Option<String>,
}

/// GET /setup (HTML, not in OpenAPI)
async fn setup_link(
    State(state): State<AppState>,
    Query(query): Query<LinkQuery>,
) -> ApiResult<Response> {
    let session = match query.token {
        Some(token) => identity::exchange_setup_token(&state.pool, &token).await?,
        None => None,
    };
    Ok(match session {
        Some(session) => (
            StatusCode::SEE_OTHER,
            AppendHeaders([
                (SET_COOKIE, session_cookie(&state, &session)),
                (LOCATION, "/#desk".to_string()),
            ]),
        )
            .into_response(),
        None => (StatusCode::UNAUTHORIZED, BAD_LINK).into_response(),
    })
}
