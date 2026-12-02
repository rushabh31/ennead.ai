//! Owner: task D. Model providers, capabilities and role profiles.
use crate::extract::{ApiJson, Principal, ServicePrincipal};
use crate::{ApiResult, AppState};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderName, StatusCode};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use domain::enums::Environment;
use domain::error::{ApiError, ErrorCode};
use domain::ids::ProviderId;
use domain::money::parse_decimal;
use futures::FutureExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use storage::profiles::{self, ProfileInput, ProfileTestDto, RoleProfileDto};
use storage::providers::{
    self, CheckJobDetailDto, CheckResultInput, ModelCapabilitiesDto, ModelCheckDto, ProviderDto,
    ProviderInput, ProviderRow,
};
use storage::tx;
use uuid::Uuid;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/providers", get(list_providers).post(create_provider))
        .route("/v1/providers/{providerId}", put(update_provider))
        .route("/v1/providers/{providerId}/probe", post(probe_provider))
        .route(
            "/v1/providers/{providerId}/models/{model}/capabilities",
            get(get_model_capabilities),
        )
        .route("/v1/model-profiles", get(list_model_profiles))
        .route(
            "/v1/model-profiles/{profileId}/draft",
            put(save_profile_draft),
        )
        .route(
            "/v1/model-profiles/{profileId}/test",
            post(test_profile_draft),
        )
        .route(
            "/v1/model-profiles/{profileId}/publish",
            post(publish_profile),
        )
        .route(
            "/v1/model-profiles/{profileId}/revoke",
            post(revoke_model_profile),
        )
        .route("/v1/providers/{providerId}/disable", post(disable_provider))
        .route("/v1/providers/{providerId}/enable", post(enable_provider))
        .route("/v1/model-checks/{checkId}", get(get_model_check))
        .route(
            "/internal/v1/providers/{providerId}/credential",
            get(get_provider_credential),
        )
        .route(
            "/internal/v1/model-checks/{checkId}",
            get(get_model_check_job_detail),
        )
        .route(
            "/internal/v1/model-checks/{checkId}/result",
            post(submit_model_check_result),
        )
}

/// The body of revoke and disable.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReasonBody {
    reason: String,
}

/// revokeModelProfile
async fn revoke_model_profile(
    State(state): State<AppState>,
    principal: Principal,
    Path(profile): Path<String>,
    ApiJson(body): ApiJson<ReasonBody>,
) -> ApiResult<Json<RoleProfileDto>> {
    principal.require("models:write")?;
    let tenant = principal.tenant;
    let why = body.reason;
    let revoked = tx::with_retry(&state.pool, tenant, move |t| {
        let (profile, why) = (profile.clone(), why.clone());
        async move { profiles::revoke(t, tenant, &profile, &why).await }.boxed()
    })
    .await?;
    Ok(Json(revoked))
}

/// disableProvider
async fn disable_provider(
    State(state): State<AppState>,
    principal: Principal,
    Path(provider): Path<Uuid>,
    ApiJson(body): ApiJson<ReasonBody>,
) -> ApiResult<Json<ProviderDto>> {
    principal.require("models:write")?;
    let tenant = principal.tenant;
    let provider = id_of(provider);
    let why = body.reason;
    let row = tx::with_retry(&state.pool, tenant, move |t| {
        let why = why.clone();
        async move { providers::disable(t, tenant, provider, &why).await }.boxed()
    })
    .await?;
    Ok(Json(dto(&state, &row)))
}

/// enableProvider
async fn enable_provider(
    State(state): State<AppState>,
    principal: Principal,
    Path(provider): Path<Uuid>,
) -> ApiResult<Json<ProviderDto>> {
    principal.require("models:write")?;
    let tenant = principal.tenant;
    let provider = id_of(provider);
    let row = tx::with_retry(&state.pool, tenant, move |t| {
        async move { providers::enable(t, tenant, provider).await }.boxed()
    })
    .await?;
    Ok(Json(dto(&state, &row)))
}

/// getModelCheck
async fn get_model_check(
    State(state): State<AppState>,
    principal: Principal,
    Path(check): Path<Uuid>,
) -> ApiResult<Json<ModelCheckDto>> {
    // The routes that create a check (probe, profile test) need this scope; so does its result.
    principal.require("models:test")?;
    let mut t = tx::scoped_read(&state.pool, principal.tenant).await?;
    Ok(Json(providers::get_check(&mut t, check).await?))
}

/// OpenAPI `ProviderCredential`. Not `Debug`: `key` is a secret.
#[derive(Serialize)]
struct ProviderCredential {
    provider_type: String,
    endpoint: String,
    method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    key: Option<String>,
}

/// getProviderCredential
async fn get_provider_credential(
    State(state): State<AppState>,
    service: ServicePrincipal,
    Path(provider): Path<Uuid>,
) -> ApiResult<([(HeaderName, &'static str); 1], Json<ProviderCredential>)> {
    let provider = id_of(provider);
    let mut t = tx::scoped_read(&state.pool, service.tenant).await?;
    // The tenant-scoped row is read first, so a key is never served across tenants.
    let row = providers::get(&mut t, provider).await?;
    let unavailable = |why: &str| ApiError::new(ErrorCode::NoCredential, why);
    if row.disabled_at.is_some() {
        return Err(unavailable(providers::DISABLED).into());
    }
    // R-F F4: a connection that changed and has not passed its check again serves no credential,
    // so a role pinned to it falls to its fallback route or abstains (PROVIDER_OUTAGE) instead of
    // calling an untested endpoint. The one exception is the check itself: a provider probe
    // queued since the last change and no older than five minutes (m2:
    // `providers::PROBE_CREDENTIAL_WINDOW_SECS`). Fixture connections make no call and stay as
    // they are.
    if !row.verified
        && row.method != "fixture"
        && !providers::probe_is_queued(&mut t, provider).await?
    {
        return Err(unavailable(providers::NOT_VERIFIED).into());
    }
    let key = match row.method.as_str() {
        "session" => Some(
            state
                .session_keys
                .get(provider)
                .ok_or_else(|| unavailable(providers::NEEDS_KEY))?,
        ),
        _ => None,
    };
    // An update may have committed between the two reads: never pair a key with another
    // endpoint than the one it was read for.
    drop(t);
    let mut after = tx::scoped_read(&state.pool, service.tenant).await?;
    if providers::get(&mut after, provider).await?.endpoint != row.endpoint {
        return Err(unavailable(providers::NEEDS_KEY).into());
    }
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(ProviderCredential {
            provider_type: row.kind,
            endpoint: row.endpoint,
            method: row.method,
            key,
        }),
    ))
}

/// getModelCheckJobDetail
async fn get_model_check_job_detail(
    State(state): State<AppState>,
    service: ServicePrincipal,
    Path(check): Path<Uuid>,
) -> ApiResult<Json<CheckJobDetailDto>> {
    // One snapshot, so the draft and its provider are read together.
    let mut t = tx::scoped_snapshot(&state.pool, service.tenant).await?;
    Ok(Json(providers::check_job_detail(&mut t, check).await?))
}

/// submitModelCheckResult
async fn submit_model_check_result(
    State(state): State<AppState>,
    service: ServicePrincipal,
    Path(check): Path<Uuid>,
    ApiJson(result): ApiJson<CheckResultInput>,
) -> ApiResult<Json<Value>> {
    let tenant = service.tenant;
    let stored = tx::with_retry(&state.pool, tenant, move |t| {
        let result = result.clone();
        async move { providers::submit_check_result(t, tenant, check, &result).await }.boxed()
    })
    .await?;
    Ok(Json(
        json!({ "check_id": stored.check_id, "status": stored.status }),
    ))
}

fn dto(state: &AppState, row: &ProviderRow) -> ProviderDto {
    row.dto(&|id| state.session_keys.contains(id))
}

fn id_of(id: Uuid) -> ProviderId {
    ProviderId::from_uuid(id)
}

/// listProviders
async fn list_providers(
    State(state): State<AppState>,
    principal: Principal,
) -> ApiResult<Json<Value>> {
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    let items: Vec<ProviderDto> = providers::list(&mut t)
        .await?
        .iter()
        .map(|row| dto(&state, row))
        .collect();
    Ok(Json(json!({ "items": items })))
}

/// Saves the row, then keeps or drops the session key (memory only).
async fn save_provider(
    state: &AppState,
    principal: &Principal,
    id: Option<ProviderId>,
    input: ProviderInput,
) -> ApiResult<ProviderDto> {
    principal.require("models:write")?;
    let tenant = principal.tenant;
    let key = input.key.clone().filter(|k| !k.is_empty());
    let method = input.method.clone();
    let keys = state.session_keys.clone();
    let row = tx::with_retry(&state.pool, tenant, move |t| {
        let (input, keys) = (input.clone(), keys.clone());
        async move {
            let before = match id {
                Some(id) => providers::find(t, id).await?,
                None => None,
            };
            let row = providers::save(t, tenant, id, &input).await?;
            // A key is only for the endpoint it was entered for. Dropped before the commit,
            // so the new endpoint is never visible next to the old key.
            if before.is_some_and(|b| b.endpoint != row.endpoint) {
                keys.remove(row.id);
            }
            Ok(row)
        }
        .boxed()
    })
    .await?;
    match (method.as_str(), key) {
        ("session", Some(key)) => state.session_keys.set(row.id, key),
        ("session", None) => {}
        _ => state.session_keys.remove(row.id),
    }
    Ok(dto(state, &row))
}

/// createProvider
async fn create_provider(
    State(state): State<AppState>,
    principal: Principal,
    ApiJson(input): ApiJson<ProviderInput>,
) -> ApiResult<(StatusCode, Json<ProviderDto>)> {
    let created = save_provider(&state, &principal, None, input).await?;
    Ok((StatusCode::CREATED, Json(created)))
}

/// updateProvider
async fn update_provider(
    State(state): State<AppState>,
    principal: Principal,
    Path(provider): Path<Uuid>,
    ApiJson(input): ApiJson<ProviderInput>,
) -> ApiResult<Json<ProviderDto>> {
    Ok(Json(
        save_provider(&state, &principal, Some(id_of(provider)), input).await?,
    ))
}

/// probeProvider
async fn probe_provider(
    State(state): State<AppState>,
    principal: Principal,
    Path(provider): Path<Uuid>,
) -> ApiResult<Json<ProviderDto>> {
    principal.require("models:test")?;
    let tenant = principal.tenant;
    let provider = id_of(provider);
    let keys = state.session_keys.clone();
    let row = tx::with_retry(&state.pool, tenant, move |t| {
        let keys = keys.clone();
        async move { providers::probe_or_queue(t, tenant, provider, &|id| keys.contains(id)).await }
            .boxed()
    })
    .await?;
    Ok(Json(dto(&state, &row)))
}

/// getModelCapabilities
async fn get_model_capabilities(
    State(state): State<AppState>,
    principal: Principal,
    Path((provider, model)): Path<(Uuid, String)>,
) -> ApiResult<Json<ModelCapabilitiesDto>> {
    let mut t = tx::scoped_read(&state.pool, principal.tenant).await?;
    Ok(Json(
        providers::capabilities(&mut t, id_of(provider), &model, state.clock.now()).await?,
    ))
}

#[derive(Deserialize)]
struct EnvironmentQuery {
    environment: Option<Environment>,
}

/// listModelProfiles
async fn list_model_profiles(
    State(state): State<AppState>,
    principal: Principal,
    Query(query): Query<EnvironmentQuery>,
) -> ApiResult<Json<Value>> {
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    let environment = query.environment.unwrap_or(Environment::Paper);
    let items = profiles::list(&mut t, environment).await?;
    Ok(Json(json!({ "items": items })))
}

/// saveProfileDraft
async fn save_profile_draft(
    State(state): State<AppState>,
    principal: Principal,
    Path(profile): Path<String>,
    ApiJson(input): ApiJson<ProfileInput>,
) -> ApiResult<Json<RoleProfileDto>> {
    principal.require("models:write")?;
    let tenant = principal.tenant;
    let saved = tx::with_retry(&state.pool, tenant, move |t| {
        let (profile, input) = (profile.clone(), input.clone());
        async move { profiles::save_draft(t, tenant, &profile, &input).await }.boxed()
    })
    .await?;
    Ok(Json(saved))
}

/// The optional test body: a `ProfileInput`, `test_spend_limit`, both or neither.
fn test_body(body: &[u8]) -> Result<(Option<ProfileInput>, Option<String>), ApiError> {
    let invalid = |e: &dyn std::fmt::Display| ApiError::new(ErrorCode::Validation, e.to_string());
    if body.is_empty() {
        return Ok((None, None));
    }
    let mut value: serde_json::Map<String, Value> =
        serde_json::from_slice(body).map_err(|e| invalid(&e))?;
    let limit = match value.remove("test_spend_limit") {
        None => None,
        Some(Value::String(s)) => Some(s),
        Some(_) => return Err(invalid(&"test_spend_limit must be a decimal string.")),
    };
    let input = if value.is_empty() {
        None
    } else {
        Some(serde_json::from_value(Value::Object(value)).map_err(|e| invalid(&e))?)
    };
    Ok((input, limit))
}

/// testProfileDraft
async fn test_profile_draft(
    State(state): State<AppState>,
    principal: Principal,
    Path(profile): Path<String>,
    body: Bytes,
) -> ApiResult<Json<ProfileTestDto>> {
    principal.require("models:test")?;
    let (input, limit) = test_body(&body)?;
    // Saving a draft through this route needs the write scope too.
    if input.is_some() {
        principal.require("models:write")?;
    }
    let limit = limit.as_deref().map(parse_decimal).transpose()?;
    let tenant = principal.tenant;
    let keys = state.session_keys.clone();
    let result = tx::with_retry(&state.pool, tenant, move |t| {
        let (profile, input, keys) = (profile.clone(), input.clone(), keys.clone());
        async move {
            profiles::test_or_queue(t, tenant, &profile, input, limit, &|id| keys.contains(id))
                .await
        }
        .boxed()
    })
    .await?;
    Ok(Json(result))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PublishBody {
    draft_digest: String,
}

/// publishProfile
async fn publish_profile(
    State(state): State<AppState>,
    principal: Principal,
    Path(profile): Path<String>,
    ApiJson(body): ApiJson<PublishBody>,
) -> ApiResult<Json<RoleProfileDto>> {
    principal.require("models:write")?;
    let tenant = principal.tenant;
    let keys = state.session_keys.clone();
    let digest = body.draft_digest;
    let published = tx::with_retry(&state.pool, tenant, move |t| {
        let (profile, digest, keys) = (profile.clone(), digest.clone(), keys.clone());
        async move {
            profiles::publish(t, tenant, &profile, &digest, &|id| keys.contains(id)).await
        }
        .boxed()
    })
    .await?;
    Ok(Json(published))
}
