//! Owner: task A. The research worker's read tools and role event intake.
use crate::extract::{ApiJson, ServicePrincipal};
use crate::research::role_output::RoleOutput;
use crate::{ApiResult, AppState};
use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use domain::digest::canonical_digest;
use domain::enums::FixtureId;
use domain::error::{ApiError, ErrorCode};
use domain::events::TapeDisplay;
use domain::ids::RunId;
use domain::money::{fmt2, parse_decimal};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use storage::research::{
    self, EvidenceCitation, ResearchData, RoleAudit, RoleEvent, RunRecord, ToolCall,
};
use storage::tx::{self, Tx};
use strategy::{PairScore, Ranking, ScreenRow};
use uuid::Uuid;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/internal/v1/runs/{runId}/context", get(get_run_context))
        .route(
            "/internal/v1/snapshots/{snapshotId}/evidence",
            get(get_snapshot_evidence),
        )
        .route(
            "/internal/v1/snapshots/{snapshotId}/features",
            get(get_snapshot_features),
        )
        .route("/internal/v1/runs/{runId}/score", post(score_run))
        .route("/internal/v1/runs/{runId}/size-preview", post(size_preview))
        .route("/internal/v1/scenarios/evaluate", post(evaluate_scenario))
        .route("/internal/v1/runs/{runId}/events", post(append_role_event))
        .route(
            "/internal/v1/runs/{runId}/no-model-call",
            post(record_no_model_call),
        )
        .route(
            "/internal/v1/runs/{runId}/node-results/{logicalInvocation}",
            get(get_node_result),
        )
}

fn validation(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::Validation, message)
}

fn load(state: &AppState, fixture: FixtureId) -> ApiResult<ResearchData> {
    Ok(ResearchData::load(
        &state.cfg.fixtures_dir,
        &state.cfg.strategies_dir,
        fixture,
    )?)
}

/// The run's ranking, recomputed under its pinned mandate revision. The persisted candidate rows
/// are authoritative: a recomputation that disagrees with them is refused.
async fn pinned_ranking(
    t: &mut Tx<'_>,
    data: &ResearchData,
    run: &RunRecord,
) -> ApiResult<(Vec<ScreenRow>, Ranking)> {
    let pinned = research::mandate_state(
        t,
        run.mandate_id,
        Some(run.mandate_revision),
        Some(run.run_id),
    )
    .await?;
    let (screen, ranking, _) = data.rank(&pinned.policy);
    if !research::ranking_matches(t, run.run_id, &ranking).await? {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "The scorer inputs changed since the run was created.",
        )
        .into());
    }
    Ok((screen, ranking))
}

/// getRunContext
async fn get_run_context(
    service: ServicePrincipal,
    State(state): State<AppState>,
    Path(run): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let mut t = tx::scoped_snapshot(&state.pool, service.tenant).await?;
    // FIX-MKT2: a Market run has no fixture snapshot; its context comes from its own row and
    // `run.created` snapshot (`run_source`, `market_symbol`), for the News analyst's vendor news.
    if let Some(body) =
        storage::market_runs::research_context(&mut t, service.tenant, RunId::from_uuid(run))
            .await?
    {
        return Ok(Json(body));
    }
    let run = research::run_record(&mut t, RunId::from_uuid(run)).await?;
    let m = research::mandate_state(
        &mut t,
        run.mandate_id,
        Some(run.mandate_revision),
        Some(run.run_id),
    )
    .await?;
    let [run_budget, day] = research::budgets(&mut t, &run, &m).await?;
    let profiles = research::pinned_profiles(&mut t, &run.profile_pins).await?;
    let decision = research::latest_decision(&mut t, run.run_id).await?;
    let position = research::position(&mut t, run.run_id).await?;
    let selected = research::selected_strategy_version(&mut t, run.run_id).await?;
    let data = load(&state, run.fixture)?;
    let s = &run.snapshot;
    let versions: Vec<Value> = s
        .strategy_versions
        .iter()
        .map(|(id, digest)| json!({ "id": id, "digest": digest }))
        .collect();
    let mut body = json!({
        "run_id": run.run_id,
        "display_id": run.display_id,
        "tenant_id": service.tenant,
        "account_id": run.account_id,
        "environment": run.environment,
        "variant": run.variant,
        "fixture": run.fixture,
        "seed": run.seed,
        "graph_revision": run.graph_revision,
        "required_roles": research::required_roles(run.variant),
        "mandate": {
            "mandate_id": run.mandate_id,
            "revision": m.revision,
            "name": m.name,
            "authority": m.authority,
            "policy_digest": m.policy_digest,
            "capital": fmt2(m.capital),
            "planned_loss": fmt2(m.planned_loss),
            "stress_limit": fmt2(m.stress_limit),
            "daily_model_budget": fmt2(m.daily_model_budget),
            "strategy_version_ids": m.strategies,
            "max_spread_bp": m.policy.max_spread_bp.to_string(),
            "per_run_model_cap": fmt2(m.policy.per_run_model_cap),
            "per_call_model_cap": fmt2(m.policy.per_call_model_cap),
        },
        "snapshot": {
            "snapshot_id": s.snapshot_id,
            "session_id": s.session_id,
            "as_of": research::timestamp(s.as_of),
            "digest": s.digest,
            "evidence_refs": s.evidence_refs,
            "security_master_rev": s.security_master_rev,
            "calendar_rev": s.calendar_rev,
            "feature_versions": s.feature_versions,
            "strategy_versions": versions,
        },
        "profiles": profiles,
        "budgets": {
            "run_limit": fmt2(run_budget.0),
            "run_settled": fmt2(run_budget.1),
            "run_reserved": fmt2(run_budget.2),
            "day_limit": fmt2(day.0),
            "day_settled": fmt2(day.1),
            "day_reserved": fmt2(day.2),
        },
        "clock": {
            "session_start": research::timestamp(run.session_start),
            "bar": run.bar,
            "clock_kind": run.clock_kind,
        },
        "decision": decision,
        "position": position,
        "decision_ttl_s": data.fx.decision.expires_after_seconds,
    });
    // The exit policy of the selected release, which the proposal must repeat exactly.
    if let Some(manifest) = selected.and_then(|id| data.manifest(&id)) {
        body["exit_policy"] = json!(manifest.exit_policy);
    }
    Ok(Json(body))
}

/// getNodeResult
async fn get_node_result(
    service: ServicePrincipal,
    State(state): State<AppState>,
    Path((run, logical_invocation)): Path<(Uuid, String)>,
) -> ApiResult<Json<research::NodeResult>> {
    let mut t = tx::scoped_read(&state.pool, service.tenant).await?;
    let run = RunId::from_uuid(run);
    Ok(Json(
        research::node_result(&mut t, run, &logical_invocation).await?,
    ))
}

/// getSnapshotEvidence
async fn get_snapshot_evidence(
    service: ServicePrincipal,
    State(state): State<AppState>,
    Path(snapshot_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let mut t = tx::scoped_read(&state.pool, service.tenant).await?;
    let (manifest, fixture) = research::tenant_snapshot(&mut t, &snapshot_id).await?;
    let data = load(&state, fixture)?;
    let wanted: Option<Vec<&str>> = query
        .get("ids")
        .map(|ids| ids.split(',').map(str::trim).collect());
    let items: Vec<Value> = market::evidence_as_of(&data.fx, manifest.as_of)
        .into_iter()
        .filter(|e| manifest.evidence_refs.contains(&e.r#ref))
        .filter(|e| {
            wanted
                .as_ref()
                .is_none_or(|ids| ids.contains(&e.r#ref.as_str()))
        })
        .map(|e| {
            let source = data
                .fx
                .evidence
                .iter()
                .find(|s| s.evidence_id == e.evidence_id && s.revision == e.revision);
            json!({
                "ref": e.r#ref,
                "evidence_id": e.evidence_id,
                "revision": e.revision,
                "source_version_id": e.source_version_id,
                "document_id": e.document_id,
                "publisher": e.publisher,
                "published_at": research::timestamp(e.published_at),
                "known_at": research::timestamp(e.known_at),
                "instrument_id": e.instrument_id,
                "headline": e.headline,
                "syndicated_of": e.syndicated_of,
                "category": e.category,
                "trusted": false,
                "rights_tag": source.map(|s| s.rights_tag.clone()),
                "payload": source.map(|s| s.payload.clone()).filter(|p| p.is_object())
                    .unwrap_or_else(|| json!({})),
            })
        })
        .collect();
    Ok(Json(json!({ "snapshot_id": snapshot_id, "items": items })))
}

/// getSnapshotFeatures
async fn get_snapshot_features(
    service: ServicePrincipal,
    State(state): State<AppState>,
    Path(snapshot_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let instrument = query
        .get("instrument_id")
        .ok_or_else(|| validation("instrument_id is required."))?;
    let mut t = tx::scoped_read(&state.pool, service.tenant).await?;
    let (manifest, fixture) = research::tenant_snapshot(&mut t, &snapshot_id).await?;
    let data = load(&state, fixture)?;
    // The window closes at the snapshot's information time.
    let elapsed = (manifest.as_of - data.fx.session_start).num_seconds();
    let bar = u32::try_from(elapsed / i64::from(data.fx.bar_seconds.max(1)))
        .map_err(|_| validation("The snapshot precedes the session."))?;
    let set = features::compute(&data.fx, &snapshot_id, instrument, bar).map_err(|e| match e {
        features::FeatureError::UnknownInstrument(_) => {
            ApiError::new(ErrorCode::NotFound, e.to_string())
        }
        other => validation(other.to_string()),
    })?;
    let values: Vec<Value> = set
        .values
        .iter()
        .map(|v| {
            json!({ "computation_id": v.computation_id, "name": v.name,
                    "value": v.value.to_string(), "unit": v.unit })
        })
        .collect();
    Ok(Json(json!({
        "snapshot_id": set.snapshot_id,
        "instrument_id": set.instrument_id,
        "feature_version": features::FEATURE_VERSION,
        "window_end": research::timestamp(set.window_end),
        "lookback_bars": set.lookback_bars,
        "warmup_ok": set.warmup_ok,
        "quality_flags": set.quality_flags,
        "values": values,
    })))
}

fn pair_body(p: &PairScore) -> Value {
    json!({
        "instrument_id": p.input.instrument_id,
        "strategy_version": p.input.strategy_version,
        "score_bp": p.score_bp.map(fmt2),
        "state": p.state,
        "rejection_code": p.rejection,
        "lower_bound": p.input.lower_bound.map(fmt2),
        "es95": p.input.es95.map(fmt2),
        "ev_net": p.input.ev_net.map(fmt2),
    })
}

/// scoreRun
async fn score_run(
    service: ServicePrincipal,
    State(state): State<AppState>,
    Path(run): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let mut t = tx::scoped_snapshot(&state.pool, service.tenant).await?;
    research::refuse_market_tool(&mut t, RunId::from_uuid(run), "score").await?;
    let run = research::run_record(&mut t, RunId::from_uuid(run)).await?;
    let data = load(&state, run.fixture)?;
    let (_, ranking) = pinned_ranking(&mut t, &data, &run).await?;
    let pairs: Vec<Value> = ranking.pairs.iter().map(pair_body).collect();
    Ok(Json(json!({
        "ranking_id": ranking.ranking_id,
        "scorer_version": ranking.scorer_version,
        "pairs": pairs,
        // Exactly the contract's three members: the worker's model accepts no others here.
        "selected": ranking.selected.as_ref().map(|p| json!({
            "instrument_id": p.input.instrument_id,
            "strategy_version": p.input.strategy_version,
            "score_bp": p.score_bp.map(fmt2),
        })),
        "runner_up": ranking.runner_up.as_ref().map(pair_body),
        "strongest_rejection": ranking.strongest_rejection.map(|code| json!({
            "code": code, "next_reevaluation": research::NEXT_TRIGGER,
        })),
    })))
}

#[derive(Debug, Deserialize)]
struct PairRequest {
    instrument_id: String,
    strategy_version: String,
}

/// sizePreview
async fn size_preview(
    service: ServicePrincipal,
    State(state): State<AppState>,
    Path(run): Path<Uuid>,
    ApiJson(request): ApiJson<PairRequest>,
) -> ApiResult<Json<Value>> {
    let mut t = tx::scoped_snapshot(&state.pool, service.tenant).await?;
    research::refuse_market_tool(&mut t, RunId::from_uuid(run), "size-preview").await?;
    let run = research::run_record(&mut t, RunId::from_uuid(run)).await?;
    let data = load(&state, run.fixture)?;
    let (screen, ranking) = pinned_ranking(&mut t, &data, &run).await?;
    // Sizing inputs are certified for the selected pair only.
    let is_selected = ranking.selected.as_ref().is_some_and(|s| {
        s.input.instrument_id == request.instrument_id
            && s.input.strategy_version == request.strategy_version
    });
    if ranking.selected.is_some() && !is_selected {
        return Err(validation("Only the selected pair can be sized.").into());
    }
    // Gates and sizing read the mandate and account as they are now.
    let current = research::mandate_state(&mut t, run.mandate_id, None, Some(run.run_id)).await?;
    let assessment = research::assess(&data, &screen, &ranking, &current, run.variant)?;
    if let Some((_, message)) = assessment.gate {
        return Err(match assessment.gate_code {
            Some(code) => ApiError::policy(code, message),
            None => ApiError::new(ErrorCode::PolicyRejected, message),
        }
        .into());
    }
    let (input, sizing) = assessment
        .sizing
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "Internal error."))?;
    let mut body = json!({
        "quantity": sizing.quantity,
        "limit_price": fmt2(input.entry_limit),
        "stop_trigger": fmt2(input.stop_trigger),
        "fee_reserve": fmt2(input.fee_reserve),
        "cash_reservation": fmt2(sizing.cash_reservation),
        "planned_loss_at_stop": fmt2(sizing.planned_loss_at_stop),
        "stress_exit_price": fmt2(input.stress_exit_price),
        "stress_loss": fmt2(sizing.stress_loss),
        "expected_model_cost": fmt2(input.expected_model_cost),
        "binding": sizing.binding,
        "components": {
            "cash_max": sizing.cash_max,
            "loss_max": sizing.loss_max,
            "liquidity_max": input.liquidity_cap_qty,
            "exposure_max": input.exposure_cap_qty,
        },
        "gate_message": null,
    });
    body["sizing_id"] = json!(canonical_digest(&body));
    Ok(Json(body))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ScenarioRequest {
    run_id: Uuid,
    instrument_id: String,
    strategy_version: String,
    quantity: i64,
    exit_price: String,
}

/// evaluateScenario
async fn evaluate_scenario(
    service: ServicePrincipal,
    State(state): State<AppState>,
    ApiJson(request): ApiJson<ScenarioRequest>,
) -> ApiResult<Json<Value>> {
    let exit_price = parse_decimal(&request.exit_price)?;
    if request.quantity < 0 || exit_price < Decimal::ZERO {
        return Err(validation("quantity and exit_price must not be negative.").into());
    }
    let mut t = tx::scoped_snapshot(&state.pool, service.tenant).await?;
    research::refuse_market_tool(&mut t, RunId::from_uuid(request.run_id), "scenario").await?;
    let run = research::run_record(&mut t, RunId::from_uuid(request.run_id)).await?;
    let data = load(&state, run.fixture)?;
    // The scenario model (expected entry price) exists for the session's primary instrument.
    if request.instrument_id != data.fx.primary_instrument {
        return Err(validation("No scenario model for this instrument.").into());
    }
    let manifest = data
        .manifest(&request.strategy_version)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "strategy version not found"))?;
    let m = research::mandate_state(&mut t, run.mandate_id, None, Some(run.run_id)).await?;
    let s = &data.fx.sizing_inputs;
    let stress_loss = s
        .expected_entry_price
        .checked_sub(exit_price)
        .and_then(|gap| gap.checked_mul(Decimal::from(request.quantity)))
        .map(|loss| {
            loss + manifest.fee_per_execution * Decimal::from(s.expected_executions)
                + data.expected_model_cost(run.variant)
                + s.other_allocated_cost
        })
        .ok_or_else(|| validation("The scenario is out of range."))?;
    Ok(Json(json!({
        "scenario_id": format!(
            "scenario:{}:{}:{}@{}",
            request.instrument_id, request.strategy_version, request.quantity, fmt2(exit_price)
        ),
        "stress_loss": fmt2(stress_loss),
        "within_limit": stress_loss <= m.stress_limit,
        "stress_limit": fmt2(m.stress_limit),
    })))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RoleEventRequest {
    role_output: Value,
    node_id: String,
    attempt: i32,
    lease_epoch: i64,
    input_hash: String,
    occurred_at: DateTime<Utc>,
    #[serde(default)]
    usage_attempt_ids: Vec<Uuid>,
    #[serde(default)]
    tool_calls: Option<Vec<ToolCall>>,
    #[serde(default)]
    reasoning_tokens: Option<u64>,
    #[serde(default)]
    evidence: Option<Vec<EvidenceCitation>>,
    #[serde(default)]
    parent_event_ids: Vec<String>,
    #[serde(default)]
    causation_id: Option<Uuid>,
}

const NODES: [&str; 8] = [
    "freeze",
    "plan",
    "collect",
    "challenge",
    "select",
    "authority",
    "watch",
    "review",
];

/// appendRoleEvent
async fn append_role_event(
    service: ServicePrincipal,
    State(state): State<AppState>,
    Path(run): Path<Uuid>,
    ApiJson(request): ApiJson<RoleEventRequest>,
) -> ApiResult<Json<Value>> {
    if !NODES.contains(&request.node_id.as_str()) || request.attempt < 1 {
        return Err(validation("Unknown node_id or attempt below 1.").into());
    }
    let output = RoleOutput::deserialize(&request.role_output)
        .map_err(|e| validation(format!("role_output: {e}")))?;
    // FIX3-NEWS: a Market run is on the wall clock (display bars 0..389).
    let market = {
        let mut t = tx::scoped_read(&state.pool, service.tenant).await?;
        research::is_market_run(&mut t, RunId::from_uuid(run)).await?
    };
    output
        .validate_on_clock(run, market)
        .map_err(|e| validation(format!("role_output: {e}")))?;
    let selected = match &output.output {
        crate::research::role_output::Output::StrategySelector { selected, .. } => selected.clone(),
        _ => None,
    };
    let audit = RoleAudit {
        tool_calls: request.tool_calls,
        reasoning_tokens: request.reasoning_tokens,
        evidence: request.evidence,
        parent_event_ids: request.parent_event_ids,
        causation_id: request.causation_id,
    };
    let appended = research::append_role_event_audited(
        &state.pool,
        service.tenant,
        RoleEvent {
            run_id: RunId::from_uuid(run),
            role: output.role,
            node_id: request.node_id,
            logical_invocation: output.logical_invocation,
            attempt: request.attempt,
            lease_epoch: request.lease_epoch,
            input_hash: request.input_hash,
            occurred_at: request.occurred_at,
            summary: output.summary,
            display: TapeDisplay {
                bar: output.display.bar,
                role: output.role.index(),
                kind: output.display.kind,
                title: output.display.title,
                detail: output.display.detail,
                qty: 0,
                price: Decimal::ZERO,
            },
            tape: output.display.tape,
            evidence_refs: output.output.evidence_refs(),
            strategy_version: selected,
            usage_attempt_ids: request.usage_attempt_ids,
            role_output: request.role_output,
        },
        audit,
        &state.cfg.fixtures_dir,
    )
    .await?;
    Ok(Json(json!({
        "seq": appended.seq,
        "event_id": appended.event_id,
        "replayed": appended.replayed,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NoModelCallRequest {
    role: domain::enums::RoleKey,
    reason_code: String,
}

/// recordNoModelCall (FIX3-NEWS): the worker records, by code, why a Market role made no model
/// call; the desk writes the lane's reason line once. Market runs and `MARKET_ROLES` only.
async fn record_no_model_call(
    service: ServicePrincipal,
    State(state): State<AppState>,
    Path(run): Path<Uuid>,
    ApiJson(request): ApiJson<NoModelCallRequest>,
) -> ApiResult<Json<Value>> {
    let appended = storage::market_runs::record_no_model_call(
        &state.pool,
        service.tenant,
        RunId::from_uuid(run),
        request.role,
        &request.reason_code,
    )
    .await?;
    Ok(Json(json!({
        "seq": appended.seq,
        "event_id": appended.event_id,
        "replayed": appended.replayed,
    })))
}
