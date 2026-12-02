//! Owner: task A. Run start, opportunities, the strategy registry and evaluations.
use crate::extract::{ApiJson, IdempotencyKey, Principal};
use crate::{ApiResult, AppState};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use domain::enums::{FixtureId, PaceMode, RunVariant};
use domain::error::{ApiError, ErrorCode};
use domain::ids::{AccountId, EvaluationId, MandateId, RunId};
use domain::money::parse_decimal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use storage::idempotency::{self, Lookup};
use storage::research::{self, CandidateState, NewEvaluation, StartRunInput, StrategyRow};
use storage::tx::{self, Tx};
use uuid::Uuid;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/mandates/{mandateId}/runs", post(start_run))
        .route(
            "/v1/accounts/{accountId}/opportunities/latest",
            get(get_latest_opportunities),
        )
        .route("/v1/runs/{runId}/opportunities", get(get_run_opportunities))
        .route("/v1/strategy-versions", get(list_strategy_versions))
        .route(
            "/v1/strategy-versions/{strategyVersionId}",
            get(get_strategy_version),
        )
        .route(
            "/v1/strategy-versions/{strategyVersionId}/evaluations",
            post(start_evaluation),
        )
        .route("/v1/evaluations", get(list_evaluations))
        .route("/v1/evaluations/{evaluationId}", get(get_evaluation))
}

fn validation(message: &str) -> ApiError {
    ApiError::new(ErrorCode::Validation, message)
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StartRunRequest {
    /// `market`: a wall-clock run on ingested data for `symbol` (the fixture is then unused).
    /// Absent fields are not serialised, so a fixture request hashes exactly as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    run_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    symbol: Option<String>,
    /// Required for a fixture run; a market run has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fixture: Option<FixtureId>,
    #[serde(default = "full_team")]
    variant: RunVariant,
    #[serde(default = "stream")]
    pace_mode: PaceMode,
    #[serde(default = "manual")]
    trigger: String,
    #[serde(default = "default_seed")]
    seed: i64,
}

fn full_team() -> RunVariant {
    RunVariant::FullTeam
}
fn stream() -> PaceMode {
    PaceMode::Stream
}
fn manual() -> String {
    "manual".into()
}
fn default_seed() -> i64 {
    42
}

/// startRun
async fn start_run(
    principal: Principal,
    State(state): State<AppState>,
    Path(mandate): Path<Uuid>,
    key: IdempotencyKey,
    ApiJson(request): ApiJson<StartRunRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    principal.require("research:run")?;
    let key = key.required()?;
    let mandate = MandateId::from_uuid(mandate);
    match request.run_source.as_deref() {
        None | Some("fixture") => {}
        Some("market") => return start_market_run(&state, &principal, mandate, key, request).await,
        Some(_) => return Err(validation("run_source must be fixture or market.").into()),
    }
    let fixture = request
        .fixture
        .ok_or_else(|| validation("A fixture run needs a fixture."))?;
    let hash = idempotency::request_hash(&request);
    research::start_run(
        &state.pool,
        principal.tenant,
        &state.cfg.fixtures_dir,
        &state.cfg.strategies_dir,
        StartRunInput {
            mandate_id: mandate,
            fixture,
            variant: request.variant,
            pace_mode: request.pace_mode,
            trigger: request.trigger,
            seed: request.seed,
            idempotency_key: key.clone(),
            request_hash: hash.clone(),
            evaluation: None,
        },
        state.clock.as_ref(),
    )
    .await?;
    // The response is the stored one, so a replay returns the identical body.
    let mut t = tx::scoped_read(&state.pool, principal.tenant).await?;
    let scope = research::start_run_scope(mandate);
    match idempotency::lookup(&mut t, &scope, &key, &hash).await? {
        Lookup::Hit { body, .. } => Ok((StatusCode::ACCEPTED, Json(body))),
        _ => Err(ApiError::new(ErrorCode::Internal, "Internal error.").into()),
    }
}

/// startRun with `run_source = market` (BE-MARKET): scored through the app's scoring source. In
/// production that is `StoredOrNone`: the run scores from the tenant's usable stored calibrations
/// and, with none, abstains with `NO_MODEL_SUPPORT`; a qualifying pair gets a server-built proposal
/// that goes through every gate.
async fn start_market_run(
    state: &AppState,
    principal: &Principal,
    mandate: MandateId,
    key: String,
    request: StartRunRequest,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let symbol = request
        .symbol
        .ok_or_else(|| validation("A market run needs a symbol."))?;
    let started = storage::market_runs::start_market_run(
        &state.pool,
        principal.tenant,
        storage::market_runs::StartMarketRunInput {
            mandate_id: mandate,
            symbol: symbol.clone(),
            trigger: request.trigger,
            idempotency_key: key,
        },
        &state.cfg.strategies_dir,
        state.scoring.clone(),
        state.clock.now(),
        state.cfg.live_trading,
    )
    .await?;
    let mut t = tx::scoped_read(&state.pool, principal.tenant).await?;
    let run = storage::runs_read::get(&mut t, started.run_id, started.environment).await?;
    let body = serde_json::to_value(run)
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Internal error."))?;
    Ok((StatusCode::ACCEPTED, Json(body)))
}

async fn opportunities(t: &mut Tx<'_>, run: RunId, filter: &str) -> ApiResult<Json<Value>> {
    let (display_id, as_of) = research::opportunity_header(t, run).await?;
    let mut items = storage::research_read::candidates(t, run).await?;
    match filter {
        "eligible" => items.retain(|c| c.candidate.state == CandidateState::Eligible),
        "skipped" => items.retain(|c| c.candidate.state == CandidateState::Skipped),
        _ => {}
    }
    let as_of = as_of.map(research::timestamp);
    Ok(Json(json!({
        "run_id": run,
        "display_id": display_id,
        "as_of": as_of,
        "items": items,
        "last_evaluation_at": as_of,
        "next_trigger": research::NEXT_TRIGGER,
    })))
}

/// getLatestOpportunities
async fn get_latest_opportunities(
    principal: Principal,
    State(state): State<AppState>,
    Path(account): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    principal.require("research:read")?;
    let account = AccountId::from_uuid(account);
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    research::require_account(&mut t, account).await?;
    // Real desk 6.1: a real workspace answers from the newest discovery scan; a demo workspace
    // from its newest scored run, else from a scan.
    let real = storage::discovery::workspace_kind(&mut t).await?
        == storage::discovery::WorkspaceKind::Real;
    let run = if real {
        None
    } else {
        research::latest_opportunities(&mut t, account).await?
    };
    if let Some(run) = run {
        let Json(mut body) = opportunities(&mut t, run, "all").await?;
        body["source"] = json!("run");
        return Ok(Json(body));
    }
    if let Some(body) =
        crate::routes::discovery::latest_opportunities(&mut t, account, state.clock.now()).await?
    {
        return Ok(Json(body));
    }
    let mut empty = json!({
        "run_id": null, "display_id": null, "as_of": null, "items": [],
        "last_evaluation_at": null, "next_trigger": null,
    });
    if real {
        empty["source"] = json!("discovery");
    }
    Ok(Json(empty))
}

#[derive(Debug, Deserialize)]
struct Filter {
    filter: Option<String>,
}

/// getRunOpportunities
async fn get_run_opportunities(
    principal: Principal,
    State(state): State<AppState>,
    Path(run): Path<Uuid>,
    Query(query): Query<Filter>,
) -> ApiResult<Json<Value>> {
    principal.require("research:read")?;
    let filter = query.filter.as_deref().unwrap_or("all");
    if !["all", "eligible", "skipped"].contains(&filter) {
        return Err(validation("filter must be all, eligible or skipped.").into());
    }
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    opportunities(&mut t, RunId::from_uuid(run), filter).await
}

/// OpenAPI `StrategyVersion`.
fn strategy_body(row: StrategyRow, fallback_why: String) -> Value {
    // The registry holds only the current release; earlier version numbers are its lineage.
    let first = if row.strategy_version_id.starts_with("trend-following@") {
        3
    } else {
        1
    };
    let base = row
        .strategy_version_id
        .split('@')
        .next()
        .unwrap_or_default();
    let lineage: Vec<String> = (first..=row.version)
        .map(|v| format!("{base}@{v}"))
        .collect();
    let brokers: &[&str] = match row.status.as_str() {
        "forward_paper" | "canary" | "approved" => &["simulator", "alpaca"],
        _ => &["simulator"],
    };
    json!({
        "strategy_version_id": row.strategy_version_id,
        "name": row.name,
        "version": row.version,
        "status": row.status,
        "horizon": row.horizon,
        "content_digest": row.content_digest,
        "observed_score_bp": row.observed_score_bp,
        "instrument": row.instrument,
        "description": row.why.unwrap_or(fallback_why),
        "inputs": "Point-in-time quotes and issuer events",
        "invalidation": "Stale evidence or failed stress test",
        "validation": "Illustrative fixed scenario",
        "approved_brokers": brokers,
        "requires_native_protection": row.manifest["requires_native_protection"],
        "capacity": row.manifest["capacity"],
        "lineage": lineage,
    })
}

async fn registry(
    state: &AppState,
    principal: &Principal,
    only: Option<&str>,
) -> ApiResult<Vec<Value>> {
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    let rows = research::strategy_versions(&mut t, only).await?;
    // Before any run, the description comes from the earnings fixture's candidate copy.
    let fx = market::load_by_id(&state.cfg.fixtures_dir, FixtureId::EarningsSession).map_err(
        |error| {
            tracing::error!(%error, "earnings fixture");
            ApiError::new(ErrorCode::Internal, "Internal error.")
        },
    )?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let why = fx
                .pairs
                .rows
                .iter()
                .find(|p| p.strategy_version == row.strategy_version_id)
                .map(|p| strategy::candidate_why(&fx, &p.instrument_id))
                .unwrap_or_default();
            strategy_body(row, why)
        })
        .collect())
}

/// listStrategyVersions
async fn list_strategy_versions(
    principal: Principal,
    State(state): State<AppState>,
) -> ApiResult<Json<Value>> {
    principal.require("research:read")?;
    let items = registry(&state, &principal, None).await?;
    Ok(Json(json!({ "items": items })))
}

/// getStrategyVersion
async fn get_strategy_version(
    principal: Principal,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    principal.require("research:read")?;
    registry(&state, &principal, Some(&id))
        .await?
        .pop()
        .map(Json)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "strategy version not found").into())
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EvaluationRequest {
    dataset: String,
    capital: String,
}

/// startEvaluation
async fn start_evaluation(
    principal: Principal,
    State(state): State<AppState>,
    Path(strategy_version_id): Path<String>,
    key: IdempotencyKey,
    ApiJson(request): ApiJson<EvaluationRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    principal.require("strategy:evaluate")?;
    let idempotency_key = key.required()?;
    let dataset = FixtureId::ALL
        .into_iter()
        .find(|f| f.dataset_label() == request.dataset)
        .ok_or_else(|| validation("Unknown dataset."))?;
    let capital = parse_decimal(&request.capital)?;
    if capital < research::EVALUATION_CAPITAL {
        return Err(validation("Evaluation capital must be at least 2050.00.").into());
    }
    let id = research::start_evaluation(
        &state.pool,
        principal.tenant,
        &state.cfg.fixtures_dir,
        &state.cfg.strategies_dir,
        NewEvaluation {
            strategy_version_id,
            dataset,
            capital,
            idempotency_key,
            request_hash: idempotency::request_hash(&request),
        },
        state.clock.as_ref(),
    )
    .await?;
    let body = research::evaluation_report(&state.pool, principal.tenant, id, state.clock.as_ref())
        .await?;
    Ok((StatusCode::ACCEPTED, Json(body)))
}

/// listEvaluations
async fn list_evaluations(
    principal: Principal,
    State(state): State<AppState>,
) -> ApiResult<Json<Value>> {
    principal.require("research:read")?;
    let mut t = tx::scoped_read(&state.pool, principal.tenant).await?;
    let ids = research::evaluation_ids(&mut t).await?;
    drop(t);
    let mut items = Vec::with_capacity(ids.len());
    for id in ids {
        items.push(
            research::evaluation_report(&state.pool, principal.tenant, id, state.clock.as_ref())
                .await?,
        );
    }
    Ok(Json(json!({ "items": items })))
}

/// getEvaluation
async fn get_evaluation(
    principal: Principal,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    principal.require("research:read")?;
    let body = research::evaluation_report(
        &state.pool,
        principal.tenant,
        EvaluationId::from_uuid(id),
        state.clock.as_ref(),
    )
    .await?;
    Ok(Json(body))
}
