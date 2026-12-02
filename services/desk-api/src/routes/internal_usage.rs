//! Owner: task G. Model spend control (reservations, attempts, reconciliation) and the outcome
//! review (internal.v1).
use crate::economics::{invalid, path_id};
use crate::extract::{ApiJson, ServicePrincipal};
use crate::{ApiResult, AppState};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use domain::ids::{AttemptId, RunId};
use serde::Deserialize;
use serde_json::{json, Value};
use storage::usage::{
    self, AttemptSettle, AttemptStart, Reconcile, ReservationDto, ReserveRequest, SettleDto,
};
use storage::{settlement, tx};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/internal/v1/usage/reservations", post(reserve_usage))
        .route(
            "/internal/v1/usage/attempts",
            post(start_usage_attempt).get(list_pending_usage_attempts),
        )
        .route(
            "/internal/v1/usage/attempts/{attemptId}/reconcile",
            post(reconcile_usage_attempt),
        )
        .route(
            "/internal/v1/usage/attempts/{attemptId}/settle",
            post(settle_usage_attempt),
        )
        .route(
            "/internal/v1/runs/{runId}/review",
            post(submit_outcome_review),
        )
}

#[derive(Deserialize)]
struct OutcomeReview {
    research_ticket: Option<String>,
}

/// reserveUsage
async fn reserve_usage(
    State(state): State<AppState>,
    service: ServicePrincipal,
    ApiJson(request): ApiJson<ReserveRequest>,
) -> ApiResult<Json<ReservationDto>> {
    Ok(Json(
        usage::reserve(&state.pool, service.tenant, request).await?,
    ))
}

/// startUsageAttempt
async fn start_usage_attempt(
    State(state): State<AppState>,
    service: ServicePrincipal,
    ApiJson(request): ApiJson<AttemptStart>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let attempt = usage::start_attempt(&state.pool, service.tenant, request).await?;
    Ok((StatusCode::CREATED, Json(json!({ "attempt_id": attempt }))))
}

/// `UsageSettle` plus the optional `cost_basis`.
#[derive(Deserialize)]
struct SettleBody {
    #[serde(flatten)]
    settle: AttemptSettle,
    /// `upper_bound`: the reconciler could not learn the billing of a pending attempt and
    /// settles it at the reserved worst case (R-F F10). The server takes the amount from the
    /// reservation, never from the request.
    #[serde(default)]
    cost_basis: Option<String>,
}

/// settleUsageAttempt
async fn settle_usage_attempt(
    State(state): State<AppState>,
    service: ServicePrincipal,
    Path(attempt): Path<String>,
    ApiJson(body): ApiJson<SettleBody>,
) -> ApiResult<Json<SettleDto>> {
    let attempt: AttemptId = path_id(&attempt, "usage attempt")?;
    let settled = match body.cost_basis.as_deref() {
        None => usage::settle_attempt(&state.pool, service.tenant, attempt, body.settle).await?,
        Some(usage::UPPER_BOUND) if body.settle.finality == usage::Finality::Final => {
            usage::cap_pending(&state.pool, service.tenant, attempt).await?
        }
        Some(_) => {
            return Err(invalid(
                "cost_basis must be 'upper_bound' with finality 'final'.",
            ));
        }
    };
    Ok(Json(settled))
}

#[derive(Deserialize)]
struct PendingQuery {
    finality: Option<String>,
}

/// listPendingUsageAttempts
async fn list_pending_usage_attempts(
    State(state): State<AppState>,
    service: ServicePrincipal,
    Query(query): Query<PendingQuery>,
) -> ApiResult<Json<Value>> {
    if query.finality.as_deref() != Some("pending") {
        return Err(invalid("finality must be 'pending'."));
    }
    let items = usage::list_pending(&state.pool, service.tenant).await?;
    Ok(Json(json!({ "items": items })))
}

/// reconcileUsageAttempt
async fn reconcile_usage_attempt(
    State(state): State<AppState>,
    service: ServicePrincipal,
    Path(attempt): Path<String>,
    ApiJson(record): ApiJson<Reconcile>,
) -> ApiResult<Json<SettleDto>> {
    let attempt: AttemptId = path_id(&attempt, "usage attempt")?;
    Ok(Json(
        usage::reconcile_attempt(&state.pool, service.tenant, attempt, record).await?,
    ))
}

/// submitOutcomeReview
async fn submit_outcome_review(
    State(state): State<AppState>,
    service: ServicePrincipal,
    Path(run): Path<String>,
    ApiJson(review): ApiJson<OutcomeReview>,
) -> ApiResult<Json<Value>> {
    let run: RunId = path_id(&run, "run")?;
    let tenant = service.tenant;
    let (revision, status) = tx::with_retry(&state.pool, tenant, |t| {
        let ticket = review.research_ticket.clone();
        Box::pin(async move { settlement::submit_review(t, tenant, run, ticket.as_deref()).await })
    })
    .await?;
    Ok(Json(json!({ "revision": revision, "status": status })))
}
