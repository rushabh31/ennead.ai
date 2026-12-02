//! Owner: task D. Mandate drafts, activation and pause.
use crate::extract::{ApiJson, IdempotencyKey, IfMatch, Principal};
use crate::platform::add_previews;
use crate::{ApiResult, AppState};
use axum::extract::{Path, State};
use axum::http::header::ETAG;
use axum::http::StatusCode;
use axum::response::{AppendHeaders, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use domain::ids::{AccountId, MandateId};
use futures::FutureExt;
use serde::Deserialize;
use serde_json::json;
use storage::mandates::{self, LossResetDto, LossResetInput, MandateDto, MandateInput};
use storage::tx;
use uuid::Uuid;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/accounts/{accountId}/mandates",
            get(list_mandates).post(create_mandate),
        )
        .route(
            "/v1/mandates/{mandateId}",
            get(get_mandate).patch(patch_mandate),
        )
        .route("/v1/mandates/{mandateId}/activate", post(activate_mandate))
        .route("/v1/mandates/{mandateId}/pause", post(set_mandate_paused))
        .route(
            "/v1/mandates/{mandateId}/reset-loss-limits",
            post(reset_loss_limits),
        )
}

/// resetLossLimits. Reopening entries takes the scope that activates a mandate's limits.
async fn reset_loss_limits(
    State(state): State<AppState>,
    principal: Principal,
    Path(mandate): Path<Uuid>,
    key: IdempotencyKey,
    ApiJson(input): ApiJson<LossResetInput>,
) -> ApiResult<Json<LossResetDto>> {
    principal.require("mandate:activate")?;
    let key = key.required()?;
    let (tenant, user) = (principal.tenant, principal.user);
    let mandate = MandateId::from_uuid(mandate);
    let now = Utc::now();
    let live = state.cfg.live_trading;
    let dto = tx::with_retry(&state.pool, tenant, move |t| {
        let (input, key) = (input.clone(), key.clone());
        async move {
            mandates::reset_loss_limits_gated(t, tenant, user, mandate, &input, now, &key, live)
                .await
        }
        .boxed()
    })
    .await?;
    Ok(Json(dto))
}

/// One mandate with its preview and `ETag: "<revision>"`.
async fn reply(state: &AppState, status: StatusCode, mut dto: MandateDto) -> ApiResult<Response> {
    add_previews(state, std::slice::from_mut(&mut dto)).await?;
    let etag = format!("\"{}\"", dto.revision);
    Ok((status, AppendHeaders([(ETAG, etag)]), Json(dto)).into_response())
}

/// listMandates
async fn list_mandates(
    State(state): State<AppState>,
    principal: Principal,
    Path(account): Path<Uuid>,
) -> ApiResult<Response> {
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    let mut items = mandates::list(&mut t, AccountId::from_uuid(account)).await?;
    drop(t);
    add_previews(&state, &mut items).await?;
    Ok(Json(json!({ "items": items })).into_response())
}

/// createMandate
async fn create_mandate(
    State(state): State<AppState>,
    principal: Principal,
    Path(account): Path<Uuid>,
    IdempotencyKey(key): IdempotencyKey,
    ApiJson(input): ApiJson<MandateInput>,
) -> ApiResult<Response> {
    principal.require("mandate:write")?;
    let (tenant, user) = (principal.tenant, principal.user);
    let account = AccountId::from_uuid(account);
    let dto = tx::with_retry(&state.pool, tenant, move |t| {
        let (input, key) = (input.clone(), key.clone());
        async move { mandates::create(t, tenant, user, account, &input, key.as_deref()).await }
            .boxed()
    })
    .await?;
    reply(&state, StatusCode::CREATED, dto).await
}

/// getMandate
async fn get_mandate(
    State(state): State<AppState>,
    principal: Principal,
    Path(mandate): Path<Uuid>,
) -> ApiResult<Response> {
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    let dto = mandates::get(&mut t, MandateId::from_uuid(mandate)).await?;
    drop(t);
    reply(&state, StatusCode::OK, dto).await
}

/// patchMandate
async fn patch_mandate(
    State(state): State<AppState>,
    principal: Principal,
    Path(mandate): Path<Uuid>,
    IfMatch(revision): IfMatch,
    ApiJson(input): ApiJson<MandateInput>,
) -> ApiResult<Response> {
    principal.require("mandate:write")?;
    let (tenant, user) = (principal.tenant, principal.user);
    let mandate = MandateId::from_uuid(mandate);
    let dto = tx::with_retry(&state.pool, tenant, move |t| {
        let input = input.clone();
        async move { mandates::patch(t, tenant, user, mandate, revision, &input).await }.boxed()
    })
    .await?;
    reply(&state, StatusCode::OK, dto).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ActivateBody {
    policy_digest: String,
}

/// activateMandate
async fn activate_mandate(
    State(state): State<AppState>,
    principal: Principal,
    Path(mandate): Path<Uuid>,
    IfMatch(revision): IfMatch,
    IdempotencyKey(key): IdempotencyKey,
    ApiJson(body): ApiJson<ActivateBody>,
) -> ApiResult<Response> {
    principal.require("mandate:activate")?;
    let tenant = principal.tenant;
    let mandate = MandateId::from_uuid(mandate);
    let digest = body.policy_digest;
    let gate = (state.cfg.live_trading, state.clock.now());
    let dto = tx::with_retry(&state.pool, tenant, move |t| {
        let (digest, key) = (digest.clone(), key.clone());
        async move {
            let key = key.as_deref();
            mandates::activate_gated(t, tenant, mandate, revision, &digest, key, gate).await
        }
        .boxed()
    })
    .await?;
    reply(&state, StatusCode::OK, dto).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PauseBody {
    paused: bool,
    #[serde(default = "user_request")]
    reason: String,
}

fn user_request() -> String {
    "User request".into()
}

/// setMandatePaused
async fn set_mandate_paused(
    State(state): State<AppState>,
    principal: Principal,
    Path(mandate): Path<Uuid>,
    ApiJson(body): ApiJson<PauseBody>,
) -> ApiResult<Response> {
    principal.require("risk:pause")?;
    let (tenant, user) = (principal.tenant, principal.user);
    // The path is exempt from the rate limit because pausing reduces risk; a resume adds it and is limited.
    if !body.paused {
        if let Err(refused) = crate::ratelimit::charge_write(&state, tenant) {
            return Ok(refused);
        }
    }
    let mandate = MandateId::from_uuid(mandate);
    let dto = tx::with_retry(&state.pool, tenant, move |t| {
        let reason = body.reason.clone();
        let paused = body.paused;
        async move { mandates::set_paused(t, tenant, user, mandate, paused, &reason).await }.boxed()
    })
    .await?;
    reply(&state, StatusCode::OK, dto).await
}
