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
use domain::enums::{Environment, GateCode};
use domain::error::{ApiError, ErrorCode};
use domain::ids::{AccountId, MandateId};
use domain::live::RunSource;
use domain::policy::{
    display_label_for_id, market_strategies_for, strategy_id_for_label, MandatePolicy,
};
use futures::FutureExt;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use storage::mandates::{
    self, ExplorationInput, LossResetDto, LossResetInput, MandateDto, MandateInput,
};
use storage::tx;
use storage::StorageError;
use strategy::StrategyManifest;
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
            "/v1/mandates/{mandateId}/exploration",
            post(set_mandate_exploration),
        )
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
    let manifests = overnight_manifests(&state);
    let dto = tx::with_retry(&state.pool, tenant, move |t| {
        let (mut input, key, manifests) = (input.clone(), key.clone(), manifests.clone());
        async move {
            let environment = storage::identity::visible_account(t, account).await?;
            let pins: Vec<String> = strategy_id_for_label(&input.strategy)
                .map(String::from)
                .into_iter()
                .collect();
            let base = input.policy.clone().unwrap_or_default();
            overnight_input(
                manifests.as_ref().map(|m| m.as_slice()),
                environment,
                &pins,
                base,
                &mut input,
            )?;
            mandates::create(t, tenant, user, account, &input, key.as_deref()).await
        }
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
    let manifests = overnight_manifests(&state);
    let dto = tx::with_retry(&state.pool, tenant, move |t| {
        let (mut input, manifests) = (input.clone(), manifests.clone());
        async move {
            let current = mandates::get(t, mandate).await?;
            // The pins the save keeps, as `storage::mandates` resolves them: the label of the
            // first pin keeps every pin, another label pins its current version.
            let keeps = current
                .strategy_version_ids
                .first()
                .is_some_and(|id| display_label_for_id(id) == Some(input.strategy.as_str()));
            let pins = if keeps {
                current.strategy_version_ids.clone()
            } else {
                strategy_id_for_label(&input.strategy)
                    .map(String::from)
                    .into_iter()
                    .collect()
            };
            let base = input.policy.clone().unwrap_or(current.policy);
            overnight_input(
                manifests.as_ref().map(|m| m.as_slice()),
                current.environment,
                &pins,
                base,
                &mut input,
            )?;
            mandates::patch(t, tenant, user, mandate, revision, &input).await
        }
        .boxed()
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

/// setMandateExploration (finding edge 7, owner decision X-1). A person only (every /v1 principal
/// is a signed-in user); a live mandate is refused 403 `EXPLORATION_NOT_PAPER` in storage.
async fn set_mandate_exploration(
    State(state): State<AppState>,
    principal: Principal,
    Path(mandate): Path<Uuid>,
    ApiJson(body): ApiJson<ExplorationInput>,
) -> ApiResult<Response> {
    principal.require("mandate:activate")?;
    let (tenant, user) = (principal.tenant, principal.user);
    // Turning the lane off reduces risk and is never rate limited; turning it on is.
    if body.enabled {
        if let Err(refused) = crate::ratelimit::charge_write(&state, tenant) {
            return Ok(refused);
        }
    }
    let mandate = MandateId::from_uuid(mandate);
    let now = state.clock.now();
    let dto = tx::with_retry(&state.pool, tenant, move |t| {
        let body = body.clone();
        async move { mandates::set_exploration(t, tenant, user, mandate, &body, now).await }.boxed()
    })
    .await?;
    reply(&state, StatusCode::OK, dto).await
}

/// Every manifest on disk (fixture and Market versions); `None` when they cannot be read, which
/// counts as overnight (overnight-paper design 10: fail closed).
pub(crate) fn overnight_manifests(state: &AppState) -> Option<Arc<Vec<StrategyManifest>>> {
    let dir = &state.cfg.strategies_dir;
    let mut all = strategy::load_manifests(dir).ok()?;
    all.extend(strategy::manifest::load_manifests_for(dir, RunSource::Market).ok()?);
    Some(Arc::new(all))
}

/// Whether any of `ids` holds overnight (`session_rules.hold_overnight`). An id without a
/// readable manifest counts as overnight.
pub(crate) fn holds_overnight(manifests: Option<&[StrategyManifest]>, ids: &[String]) -> bool {
    ids.iter().any(|id| {
        manifests
            .and_then(|all| all.iter().find(|m| &m.strategy_version_id == id))
            .is_none_or(|m| m.session_rules.hold_overnight)
    })
}

/// 403 `OVERNIGHT_NOT_PAPER`.
pub(crate) fn overnight_refusal() -> StorageError {
    let gate = GateCode::OvernightNotPaper;
    StorageError::Api(ApiError {
        gate: Some(gate),
        ..ApiError::new(ErrorCode::Forbidden, gate.message(None, None))
    })
}

/// Overnight-paper design 3 and 10 (owner decision ON-5), the API lock point of a mandate save.
/// Live: a save with `overnight_exposure` or one that pins an overnight version (or its Market
/// sibling) is refused. Paper: the person's `overnight_exposure` is kept, and pinning an overnight
/// version also turns it on (owner decision 2026-12-03: the form's switch or the pin is the
/// consent). `input.policy` is only rewritten when the flag changes, so every other save sends
/// storage exactly what it sent before.
fn overnight_input(
    manifests: Option<&[StrategyManifest]>,
    environment: Environment,
    pins: &[String],
    base: MandatePolicy,
    input: &mut MandateInput,
) -> Result<(), StorageError> {
    let overnight = holds_overnight(manifests, &market_strategies_for(pins));
    if environment != Environment::Paper {
        return if overnight || base.overnight_exposure {
            Err(overnight_refusal())
        } else {
            Ok(())
        };
    }
    // Consent needs a pin whose manifest is read and holds overnight: an unreadable or unknown
    // manifest never opts a paper mandate in (the live branch above treats it as overnight).
    let pinned_overnight = manifests.is_some_and(|all| {
        market_strategies_for(pins).iter().any(|id| {
            all.iter()
                .any(|m| &m.strategy_version_id == id && m.session_rules.hold_overnight)
        })
    });
    if pinned_overnight && !base.overnight_exposure {
        input.policy = Some(MandatePolicy {
            overnight_exposure: true,
            ..base
        });
    }
    Ok(())
}

#[cfg(test)]
mod trading_overnight_consent {
    use super::*;

    fn input() -> MandateInput {
        serde_json::from_value(json!({
            "name": "m", "capital": "1000.00", "planned_loss": "10.00", "stress_limit": "20.00",
            "daily_loss": "30.00", "daily_model_budget": "1.00", "strategy": "daily-reversal",
            "authority": "review"
        }))
        .unwrap()
    }

    /// Invariants review: an unreadable or unknown manifest never opts a paper mandate in;
    /// a read overnight pin does; live still treats the unknown as overnight and refuses.
    #[test]
    fn only_a_read_overnight_pin_is_paper_consent() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../strategies");
        let all = strategy::manifest::load_manifests_for(&dir, RunSource::Market).unwrap();
        let pins = ["daily-reversal@1".to_string()];
        let base = MandatePolicy::default();

        let mut i = input();
        overnight_input(None, Environment::Paper, &pins, base.clone(), &mut i).unwrap();
        assert!(i.policy.is_none());
        let unknown = ["no-such@1".to_string()];
        overnight_input(
            Some(&all),
            Environment::Paper,
            &unknown,
            base.clone(),
            &mut i,
        )
        .unwrap();
        assert!(i.policy.is_none());

        overnight_input(Some(&all), Environment::Paper, &pins, base.clone(), &mut i).unwrap();
        assert!(i.policy.is_some_and(|p| p.overnight_exposure));

        assert!(overnight_input(None, Environment::Live, &pins, base, &mut input()).is_err());
    }
}
