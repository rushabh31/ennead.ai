//! Operator position commands, paper only (Rust design §16C-16G; plan 2026-12-04 W0 stub, built
//! by S4). Scope `risk:flatten`; a live episode is 403 LIVE_DISABLED.
use crate::economics::path_id;
use crate::extract::{ApiJson, IdempotencyKey, Principal};
use crate::{ApiResult, AppState};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use domain::enums::{CommandStatus, Controller, OperatorAction};
use domain::error::{ApiError, ErrorCode};
use domain::ids::EpisodeId;
use serde::Deserialize;
use serde_json::{json, Value};
use storage::idempotency;
use storage::position_commands::{self, CommandInput, CommandReceipt};

pub fn routes() -> Router<AppState> {
    Router::new().route(
        "/v1/positions/{episodeId}/operator-commands",
        post(submit_operator_command).get(list_operator_commands),
    )
}

/// Contracts `OperatorCommandInput`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    action: OperatorAction,
    quantity: Option<i64>,
    percent_bp: Option<i32>,
    expected_held_qty: i64,
    #[serde(default = "agent")]
    remainder_owner: Controller,
}

fn agent() -> Controller {
    Controller::Agent
}

/// submitOperatorCommand: 202 for a new command, 200 for a replay of the same key and body; a
/// stored refusal is 422 with its message, on replay too.
async fn submit_operator_command(
    State(state): State<AppState>,
    principal: Principal,
    Path(episode): Path<String>,
    key: IdempotencyKey,
    ApiJson(raw): ApiJson<Value>,
) -> ApiResult<(StatusCode, Json<CommandReceipt>)> {
    principal.require("risk:flatten")?;
    let episode: EpisodeId = path_id(&episode, "position episode")?;
    let key = key.required()?;
    let request_hash = idempotency::request_hash(&raw);
    let body: Body = serde_json::from_value(raw)
        .map_err(|e| ApiError::new(ErrorCode::Validation, e.to_string()))?;
    let replay = position_commands::receipt(&state.pool, principal.tenant, episode, &key)
        .await?
        .is_some();
    let receipt = position_commands::submit(
        &state.pool,
        principal.tenant,
        principal.user,
        episode,
        CommandInput {
            action: body.action,
            quantity: body.quantity,
            percent_bp: body.percent_bp,
            expected_held_qty: body.expected_held_qty,
            remainder_owner: body.remainder_owner,
            idempotency_key: key,
            request_hash,
        },
        state.clock.now(),
    )
    .await?;
    if receipt.status == CommandStatus::Rejected {
        let message = receipt.message.clone().unwrap_or_default();
        return Err(ApiError::new(ErrorCode::Validation, message).into());
    }
    let status = if replay {
        StatusCode::OK
    } else {
        StatusCode::ACCEPTED
    };
    Ok((status, Json(receipt)))
}

/// listOperatorCommands
async fn list_operator_commands(
    State(state): State<AppState>,
    principal: Principal,
    Path(episode): Path<String>,
) -> ApiResult<Json<Value>> {
    principal.require("risk:flatten")?;
    let episode: EpisodeId = path_id(&episode, "position episode")?;
    let items = position_commands::list(&state.pool, principal.tenant, episode).await?;
    Ok(Json(json!({ "items": items })))
}
