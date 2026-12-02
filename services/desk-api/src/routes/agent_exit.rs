//! The team in the trade (docs/superpowers/specs/2026-12-01-team-in-trade.md): the position
//! monitor asks the desk to exit part or all of the run's open position (`requestRunExit`,
//! service token). The desk queues the supervisor's own exit order; the agent never places one.
use crate::economics::path_id;
use crate::extract::{ApiJson, ServicePrincipal};
use crate::{ApiResult, AppState};
use axum::extract::{Path, State};
use axum::routing::post;
use axum::{Json, Router};
use domain::ids::RunId;
use serde::Deserialize;
use storage::agent_exit::{self, ExitDto};

pub fn routes() -> Router<AppState> {
    Router::new().route("/internal/v1/runs/{runId}/exit", post(request_run_exit))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExitRequest {
    quantity: i64,
    reason: String,
}

/// requestRunExit
async fn request_run_exit(
    service: ServicePrincipal,
    State(state): State<AppState>,
    Path(run): Path<String>,
    ApiJson(body): ApiJson<ExitRequest>,
) -> ApiResult<Json<ExitDto>> {
    let run: RunId = path_id(&run, "run")?;
    let dto = agent_exit::request(
        &state.pool,
        service.tenant,
        run,
        body.quantity,
        &body.reason,
        state.clock.now(),
    )
    .await?;
    Ok(Json(dto))
}
