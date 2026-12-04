//! The paper position agent (Rust design §8A–8C; plan 2026-12-04 D2 b, P1), service token only.
//! The research worker reads the run's position frame and sends exit intents naming a registered
//! policy id and the frame's generation; Rust computes every level and quantity. Paper Market runs
//! only; a live episode is 403 LIVE_DISABLED.
use crate::economics::path_id;
use crate::extract::{ApiJson, ServicePrincipal};
use crate::{ApiResult, AppState};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use domain::error::{ApiError, ErrorCode, Violation};
use domain::ids::{EpisodeId, RunId};
use execution::exit_registry::PolicyId;
use serde::Deserialize;
use storage::position_agent::{self, FrameDto, IntentInput, IntentReceipt};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/internal/v1/runs/{runId}/position-frame",
            get(get_position_frame),
        )
        .route(
            "/internal/v1/positions/{episodeId}/exit-intents",
            post(submit_exit_intent),
        )
}

/// Contracts `ExitIntentInput`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    policy: String,
    fraction_bp: Option<i64>,
    position_generation: i64,
    key: String,
    reason: String,
}

/// getPositionFrame
async fn get_position_frame(
    service: ServicePrincipal,
    State(state): State<AppState>,
    Path(run): Path<String>,
) -> ApiResult<Json<FrameDto>> {
    let run: RunId = path_id(&run, "run")?;
    let frame = position_agent::frame(&state.pool, service.tenant, run, state.clock.now()).await?;
    Ok(Json(frame))
}

/// submitExitIntent: 202 for a new intent, 200 for a replay of the same key and body; a stored
/// refusal and a stale frame are 409.
async fn submit_exit_intent(
    service: ServicePrincipal,
    State(state): State<AppState>,
    Path(episode): Path<String>,
    ApiJson(body): ApiJson<Body>,
) -> ApiResult<(StatusCode, Json<IntentReceipt>)> {
    let episode: EpisodeId = path_id(&episode, "position episode")?;
    let policy: PolicyId = body.policy.parse().map_err(|()| {
        let message = "policy is not a registered exit policy.";
        ApiError {
            violations: vec![Violation {
                field: "policy".into(),
                message: message.into(),
            }],
            ..ApiError::new(ErrorCode::Validation, message)
        }
    })?;
    let replay = position_agent::exists(&state.pool, service.tenant, episode, &body.key).await?;
    let receipt = position_agent::submit(
        &state.pool,
        service.tenant,
        episode,
        IntentInput {
            policy,
            fraction_bp: body.fraction_bp,
            position_generation: body.position_generation,
            key: body.key,
            reason: body.reason,
        },
        state.clock.now(),
    )
    .await?;
    let status = if replay {
        StatusCode::OK
    } else {
        StatusCode::ACCEPTED
    };
    Ok((status, Json(receipt)))
}
