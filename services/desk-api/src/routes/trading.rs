//! Owner: task B2. Decisions, account commands, the order journal, flatten and clock control.
use crate::extract::{ApiJson, IdempotencyKey, Principal};
use crate::trading::{self, check_clock_request};
use crate::{ApiResult, AppState};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use domain::enums::Environment;
use domain::ids::{AccountId, DecisionId, IntentId, MandateId, RunId};
use serde::Deserialize;
use serde_json::Value;
use storage::admission::{self, ApproveInput};
use storage::clock::{self, ClockAction, RunClockDto};
use storage::decisions::{self, DecisionDto, DispositionDto};
use storage::orders::{self, FlattenPlanDto, OrderSummaryDto, PauseResultDto};
use storage::plan_options::{self, PlanOptionsDto, PlanOverride};
use storage::tx;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/runs/{runId}/clock", post(control_run_clock))
        .route("/v1/decisions/{decisionId}", get(get_decision))
        .route("/v1/decisions/{decisionId}/approve", post(approve_decision))
        .route(
            "/v1/decisions/{decisionId}/plan-options",
            get(get_plan_options),
        )
        .route("/v1/decisions/{decisionId}/decline", post(decline_decision))
        .route("/v1/decisions/{decisionId}/requote", post(requote_decision))
        .route("/v1/accounts/{accountId}/pause", post(pause_account))
        .route("/v1/accounts/{accountId}/resume", post(resume_account))
        .route("/v1/accounts/{accountId}/orders", get(list_orders))
        .route("/v1/orders/{intentId}/cancel", post(cancel_order))
        .route(
            "/v1/accounts/{accountId}/flatten/preview",
            post(preview_flatten),
        )
        .route("/v1/accounts/{accountId}/flatten", post(execute_flatten))
}

/// controlRunClock
async fn control_run_clock(
    State(state): State<AppState>,
    principal: Principal,
    Path(run): Path<RunId>,
    ApiJson(body): ApiJson<Value>,
) -> ApiResult<Json<RunClockDto>> {
    principal.require("research:run")?;
    let (action, bars) = check_clock_request(body)?;
    // Moving simulated time is a developer and test facility.
    if action == ClockAction::Advance {
        principal.require("dev:clock")?;
    }
    decisions::require_simulated_run(&state.pool, principal.tenant, run).await?;
    let mut clock = clock::control(&state.pool, principal.tenant, run, action).await?;
    for _ in 1..bars {
        clock = clock::control(&state.pool, principal.tenant, run, action).await?;
    }
    Ok(Json(clock))
}

/// getDecision
async fn get_decision(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<DecisionId>,
) -> ApiResult<Json<DecisionDto>> {
    principal.require("research:read")?;
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    Ok(Json(decisions::get_decision(&mut t, id).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApproveRequest {
    proposal_digest: String,
    account_id: AccountId,
    environment: Environment,
    expires_at: DateTime<Utc>,
    /// The review dialog's "this order uses real money" acknowledgement (R1-13). Required for a
    /// live approval (422 without it); ignored for paper.
    #[serde(default)]
    live_acknowledged: bool,
    /// Ennead_8 plan negotiation (A §4.3): the selected grid point. Re-validated in T1.
    #[serde(default)]
    plan_override: Option<PlanOverride>,
}

/// getPlanOptions (Ennead_8 A §4.2). A signed-in person only: the `Principal` extractor resolves
/// a user session, so the `/internal/v1` service token is 401 here.
async fn get_plan_options(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<DecisionId>,
) -> ApiResult<Json<PlanOptionsDto>> {
    principal.require("trade:approve")?;
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    Ok(Json(
        plan_options::get(&mut t, id, state.clock.now()).await?,
    ))
}

/// approveDecision
async fn approve_decision(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<DecisionId>,
    key: IdempotencyKey,
    ApiJson(body): ApiJson<ApproveRequest>,
) -> ApiResult<Json<DispositionDto>> {
    principal.require("trade:approve")?;
    let input = ApproveInput {
        decision_id: id,
        proposal_digest: body.proposal_digest,
        account_id: body.account_id,
        environment: body.environment,
        expires_at: body.expires_at,
        idem_key: key.required()?,
    };
    let gate = admission::LiveGate {
        operator_enabled: state.cfg.live_trading,
        now: state.clock.now(),
    };
    let result = admission::accept_with_plan(
        &state.pool,
        &principal.ctx(),
        input,
        gate,
        body.live_acknowledged,
        body.plan_override,
    )
    .await?;
    Ok(Json(result))
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeclineRequest {
    #[serde(default)]
    reason: Option<String>,
}

/// declineDecision
async fn decline_decision(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<DecisionId>,
    key: IdempotencyKey,
    body: Bytes,
) -> ApiResult<Json<DispositionDto>> {
    principal.require("trade:approve")?;
    let key = key.required()?;
    let body: DeclineRequest = trading::optional_body(&body)?;
    let result = decisions::decline(&state.pool, &principal.ctx(), id, &key, body.reason).await?;
    Ok(Json(result))
}

/// requoteDecision
async fn requote_decision(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<DecisionId>,
    key: IdempotencyKey,
) -> ApiResult<(StatusCode, Json<DecisionDto>)> {
    principal.require("trade:approve")?;
    let key = key.required()?;
    let result = decisions::requote(
        &state.pool,
        &principal.ctx(),
        id,
        &key,
        &state.cfg.fixtures_dir,
    )
    .await?;
    Ok((StatusCode::CREATED, Json(result)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReasonRequest {
    reason: String,
}

async fn set_paused(
    state: AppState,
    principal: Principal,
    account: AccountId,
    key: IdempotencyKey,
    reason: String,
    pause: bool,
) -> ApiResult<Json<PauseResultDto>> {
    principal.require("risk:pause")?;
    let result = orders::pause_account(
        &state.pool,
        &principal.ctx(),
        account,
        &reason,
        &key.required()?,
        pause,
    )
    .await?;
    Ok(Json(result))
}

/// pauseAccount
async fn pause_account(
    State(state): State<AppState>,
    principal: Principal,
    Path(account): Path<AccountId>,
    key: IdempotencyKey,
    ApiJson(body): ApiJson<ReasonRequest>,
) -> ApiResult<Json<PauseResultDto>> {
    set_paused(state, principal, account, key, body.reason, true).await
}

/// resumeAccount
async fn resume_account(
    State(state): State<AppState>,
    principal: Principal,
    Path(account): Path<AccountId>,
    key: IdempotencyKey,
    ApiJson(body): ApiJson<ReasonRequest>,
) -> ApiResult<Json<PauseResultDto>> {
    set_paused(state, principal, account, key, body.reason, false).await
}

/// listOrders
async fn list_orders(
    State(state): State<AppState>,
    principal: Principal,
    Path(account): Path<AccountId>,
) -> ApiResult<Json<storage::orders_read::OrderJournalReadDto>> {
    principal.require("research:read")?;
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    Ok(Json(storage::orders_read::journal(&mut t, account).await?))
}

/// cancelOrder
async fn cancel_order(
    State(state): State<AppState>,
    principal: Principal,
    Path(intent): Path<IntentId>,
    key: IdempotencyKey,
) -> ApiResult<(StatusCode, Json<OrderSummaryDto>)> {
    principal.require("risk:cancel")?;
    let result =
        orders::request_cancel(&state.pool, &principal.ctx(), intent, &key.required()?).await?;
    Ok((StatusCode::ACCEPTED, Json(result)))
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviewRequest {
    #[serde(default)]
    mandate_id: Option<MandateId>,
}

/// previewFlatten
async fn preview_flatten(
    State(state): State<AppState>,
    principal: Principal,
    Path(account): Path<AccountId>,
    body: Bytes,
) -> ApiResult<Json<storage::orders_read::FlattenPlanReadDto>> {
    principal.require("risk:flatten")?;
    let body: PreviewRequest = trading::optional_body(&body)?;
    let plan = storage::orders_read::preview_flatten(
        &state.pool,
        principal.tenant,
        account,
        body.mandate_id,
    )
    .await?;
    Ok(Json(plan))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FlattenRequest {
    plan_digest: String,
    reason: String,
}

/// executeFlatten
async fn execute_flatten(
    State(state): State<AppState>,
    principal: Principal,
    Path(account): Path<AccountId>,
    key: IdempotencyKey,
    ApiJson(body): ApiJson<FlattenRequest>,
) -> ApiResult<(StatusCode, Json<FlattenPlanDto>)> {
    principal.require("risk:flatten")?;
    let result = orders::execute_flatten_gated(
        &state.pool,
        &principal.ctx(),
        account,
        &body.plan_digest,
        &body.reason,
        &key.required()?,
        (state.cfg.live_trading, state.clock.now()),
    )
    .await?;
    Ok((StatusCode::ACCEPTED, Json(result)))
}
