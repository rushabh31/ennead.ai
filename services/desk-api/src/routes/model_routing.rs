//! Owner: BE-ROUTING (B4). The "Model routing" screen: catalog traits, routing summary, presets,
//! discard and the all-or-none publish of every staged draft. Profiles stay per environment.
use crate::extract::{IdempotencyKey, Principal};
use crate::{ApiResult, AppState};
use axum::extract::{Path, Query, State};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use domain::enums::Environment;
use futures::FutureExt;
use serde::Deserialize;
use serde_json::{json, Value};
use storage::idempotency::{self, Lookup};
use storage::model_routing::{self as routing, DiscardDto, RoutingSummaryDto, StagePresetDto};
use storage::profiles::{self, BulkPublishDto, RoleProfileDto};
use storage::tx::{self, Tx};
use storage::StorageError;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/model-catalog", get(list_model_catalog))
        .route("/v1/model-routing/summary", get(get_routing_summary))
        .route("/v1/model-routing/presets", get(list_routing_presets))
        .route(
            "/v1/model-routing/presets/{presetKey}/stage",
            post(stage_routing_preset),
        )
        .route("/v1/model-routing/discard", post(discard_routing))
        .route("/v1/model-routing/publish", post(publish_routing))
        // Merged with models.rs's PUT on the same path.
        .route(
            "/v1/model-profiles/{profileId}/draft",
            delete(discard_profile_draft),
        )
}

/// discardProfileDraft: removes one role's staged draft (idempotent).
async fn discard_profile_draft(
    State(state): State<AppState>,
    principal: Principal,
    Path(profile): Path<String>,
) -> ApiResult<Json<RoleProfileDto>> {
    principal.require("models:write")?;
    let tenant = principal.tenant;
    let out = tx::with_retry(&state.pool, tenant, move |t| {
        let profile = profile.clone();
        async move { profiles::discard_draft(t, tenant, &profile).await }.boxed()
    })
    .await?;
    Ok(Json(out))
}

#[derive(Deserialize)]
struct EnvironmentQuery {
    environment: Option<Environment>,
}

impl EnvironmentQuery {
    fn get(&self) -> Environment {
        self.environment.unwrap_or(Environment::Paper)
    }
}

/// listModelCatalog
async fn list_model_catalog(
    State(state): State<AppState>,
    principal: Principal,
) -> ApiResult<Json<Value>> {
    let mut t = tx::scoped_read(&state.pool, principal.tenant).await?;
    let items = routing::catalog(&mut t).await?;
    Ok(Json(json!({ "items": items })))
}

/// getModelRoutingSummary
async fn get_routing_summary(
    State(state): State<AppState>,
    principal: Principal,
    Query(query): Query<EnvironmentQuery>,
) -> ApiResult<Json<RoutingSummaryDto>> {
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    Ok(Json(routing::summary(&mut t, query.get()).await?))
}

/// listModelRoutingPresets
async fn list_routing_presets(
    State(state): State<AppState>,
    principal: Principal,
) -> ApiResult<Json<Value>> {
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    let items = routing::presets(&mut t).await?;
    Ok(Json(json!({ "items": items })))
}

/// The stored response of an earlier request with the same `Idempotency-Key` (R4-8), looked up
/// inside the request's own transaction. A key reused with another request is refused.
async fn replayed<T: serde::de::DeserializeOwned>(
    t: &mut Tx<'_>,
    scope: &str,
    key: Option<&str>,
    hash: &str,
) -> Result<Option<T>, StorageError> {
    let Some(key) = key else { return Ok(None) };
    match idempotency::lookup(t, scope, key, hash).await? {
        Lookup::Miss => Ok(None),
        Lookup::Hit { body, .. } => serde_json::from_value(body).map(Some).map_err(|e| {
            domain::error::DomainError::Invalid(format!("stored response: {e}")).into()
        }),
        Lookup::Conflict => Err(StorageError::Api(domain::error::ApiError::new(
            domain::error::ErrorCode::IdempotencyConflict,
            "This Idempotency-Key was used with a different request.",
        ))),
    }
}

/// Stores the response under the key, in the same transaction as the change.
async fn remember<T: serde::Serialize>(
    t: &mut Tx<'_>,
    tenant: domain::ids::TenantId,
    scope: &str,
    key: Option<&str>,
    hash: &str,
    out: &T,
) -> Result<(), StorageError> {
    if let Some(key) = key {
        let body = serde_json::to_value(out)
            .map_err(|e| domain::error::DomainError::Invalid(e.to_string()))?;
        idempotency::store(t, tenant, scope, key, hash, 200, &body).await?;
    }
    Ok(())
}

/// stageModelRoutingPreset
async fn stage_routing_preset(
    State(state): State<AppState>,
    principal: Principal,
    Path(key): Path<String>,
    Query(query): Query<EnvironmentQuery>,
    idem: IdempotencyKey,
) -> ApiResult<Json<StagePresetDto>> {
    principal.require("models:write")?;
    let tenant = principal.tenant;
    let environment = query.get();
    let hash = idempotency::request_hash(&json!({ "preset": key, "environment": environment }));
    let idem = idem.0;
    let out = tx::with_retry(&state.pool, tenant, move |t| {
        let (key, idem, hash) = (key.clone(), idem.clone(), hash.clone());
        async move {
            let scope = "POST /v1/model-routing/presets/stage";
            if let Some(prior) = replayed(t, scope, idem.as_deref(), &hash).await? {
                return Ok(prior);
            }
            let out = routing::stage_preset(t, tenant, environment, &key).await?;
            remember(t, tenant, scope, idem.as_deref(), &hash, &out).await?;
            Ok(out)
        }
        .boxed()
    })
    .await?;
    Ok(Json(out))
}

/// discardModelRouting
async fn discard_routing(
    State(state): State<AppState>,
    principal: Principal,
    Query(query): Query<EnvironmentQuery>,
    idem: IdempotencyKey,
) -> ApiResult<Json<DiscardDto>> {
    principal.require("models:write")?;
    let tenant = principal.tenant;
    let environment = query.get();
    let hash = idempotency::request_hash(&json!({ "environment": environment }));
    let idem = idem.0;
    let out = tx::with_retry(&state.pool, tenant, move |t| {
        let (idem, hash) = (idem.clone(), hash.clone());
        async move {
            let scope = "POST /v1/model-routing/discard";
            if let Some(prior) = replayed(t, scope, idem.as_deref(), &hash).await? {
                return Ok(prior);
            }
            let out = routing::discard(t, tenant, environment).await?;
            remember(t, tenant, scope, idem.as_deref(), &hash, &out).await?;
            Ok(out)
        }
        .boxed()
    })
    .await?;
    Ok(Json(out))
}

/// publishModelRouting: tests every staged draft, then publishes all of them or none.
async fn publish_routing(
    State(state): State<AppState>,
    principal: Principal,
    Query(query): Query<EnvironmentQuery>,
    idem: IdempotencyKey,
) -> ApiResult<Json<BulkPublishDto>> {
    principal.require("models:test")?;
    principal.require("models:write")?;
    let tenant = principal.tenant;
    let environment = query.get();
    let keys = state.session_keys.clone();
    let hash = idempotency::request_hash(&json!({ "environment": environment }));
    let idem = idem.0;
    let out = tx::with_retry(&state.pool, tenant, move |t| {
        let (keys, idem, hash) = (keys.clone(), idem.clone(), hash.clone());
        async move {
            let scope = "POST /v1/model-routing/publish";
            if let Some(prior) = replayed(t, scope, idem.as_deref(), &hash).await? {
                return Ok(prior);
            }
            let out = routing::publish(t, tenant, environment, &|id| keys.contains(id)).await?;
            remember(t, tenant, scope, idem.as_deref(), &hash, &out).await?;
            Ok(out)
        }
        .boxed()
    })
    .await?;
    Ok(Json(out))
}

#[cfg(test)]
mod platform_tests {
    use crate::testkit::TestApp;
    use axum::http::StatusCode;
    use serde_json::{json, Value};
    use sqlx::PgPool;

    fn roles(list: &Value) -> Vec<&str> {
        list.as_array()
            .unwrap()
            .iter()
            .map(|v| v["role"].as_str().or(v.as_str()).unwrap())
            .collect()
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn catalog_summary_and_presets(pool: PgPool) {
        let app = TestApp::new(pool).await;
        let (status, body) = app.get("/v1/model-catalog").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let first = &body["items"][0];
        assert_eq!(
            first,
            &json!({"provider_type": "OpenAI", "model": "openai-reasoning-demo", "tier": "Deep",
                    "depth": 5, "speed": 2, "cost_per_call": "0.14", "cost_level": 5,
                    "illustrative": true})
        );
        let (status, body) = app.get("/v1/model-routing/summary?environment=paper").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body,
            json!({"est_cost_per_run": "0.70", "providers_in_use": 6, "deep_agents": 5, "staged": 0})
        );
        let (_, live) = app.get("/v1/model-routing/summary?environment=live").await;
        assert_eq!(live["providers_in_use"], 0);
        let (status, body) = app.get("/v1/model-routing/presets").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let keys: Vec<_> = body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["key"].as_str().unwrap())
            .collect();
        assert_eq!(keys, ["balanced", "frugal", "deep"]);
        assert_eq!(body["items"][0]["assignments"][0]["role"], "coordinator");
        let (status, _) = app.get("/v1/model-routing/summary?environment=nope").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn stage_discard_and_publish(pool: PgPool) {
        let app = TestApp::new(pool).await;
        let (status, body) = app
            .post("/v1/model-routing/presets/nope/stage", json!({}), &[])
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

        let (status, body) = app
            .post("/v1/model-routing/presets/deep/stage", json!({}), &[])
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["staged"].as_array().unwrap().len(), 5);
        assert_eq!(roles(&body["skipped"]), ["outcome_reviewer"]);
        let (_, summary) = app.get("/v1/model-routing/summary").await;
        assert_eq!(summary["staged"], 5);

        let (status, body) = app.post("/v1/model-routing/discard", json!({}), &[]).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["discarded"].as_array().unwrap().len(), 5);

        app.post("/v1/model-routing/presets/deep/stage", json!({}), &[])
            .await;
        // A failing fixture check (unverified provider) publishes nothing.
        let google = app.seeded.ids.providers[2].as_uuid();
        sqlx::query("UPDATE desk.model_provider SET verified = false WHERE provider_id = $1")
            .bind(google)
            .execute(&app.pool)
            .await
            .unwrap();
        let (status, body) = app.post("/v1/model-routing/publish", json!({}), &[]).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["published"], json!([]));
        assert_eq!(
            roles(&body["failed"]),
            ["technical_analyst", "position_monitor"]
        );
        let (_, profiles) = app.get("/v1/model-profiles").await;
        assert!(profiles["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["published"]["rev"] == 1));

        sqlx::query("UPDATE desk.model_provider SET verified = true WHERE provider_id = $1")
            .bind(google)
            .execute(&app.pool)
            .await
            .unwrap();
        let (status, body) = app.post("/v1/model-routing/publish", json!({}), &[]).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["failed"], json!([]));
        assert_eq!(
            body["published"][0],
            json!({"role": "technical_analyst", "rev": 2, "model": "gemini-thinking-demo"})
        );
        assert_eq!(body["published"].as_array().unwrap().len(), 5);
        let (_, summary) = app.get("/v1/model-routing/summary").await;
        assert_eq!(summary["staged"], 0);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn per_profile_discard_and_equal_drafts(pool: PgPool) {
        use axum::http::Method;
        let app = TestApp::new(pool).await;
        let path = "/v1/model-profiles/paper.challenger/draft";
        let (_, list) = app.get("/v1/model-profiles").await;
        let p = list["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["profile_id"] == "paper.challenger")
            .unwrap()
            .clone();
        let mut published = p["published"].clone();
        published.as_object_mut().unwrap().remove("rev");
        published.as_object_mut().unwrap().remove("digest");
        let mut changed = published.clone();
        changed["prompt"] = json!("Challenge harder.");
        let (status, saved) = app
            .request(Method::PUT, path, Some(changed.clone()), &[])
            .await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(saved["draft"]["rev"], 2);
        // Saving the published values again clears the draft.
        let (status, back) = app.request(Method::PUT, path, Some(published), &[]).await;
        assert_eq!(status, StatusCode::OK, "{back}");
        assert_eq!(back["draft"], Value::Null);
        let (_, summary) = app.get("/v1/model-routing/summary").await;
        assert_eq!(summary["staged"], 0);
        // DELETE removes a staged draft and is idempotent.
        app.request(Method::PUT, path, Some(changed), &[]).await;
        let (status, gone) = app.request(Method::DELETE, path, None, &[]).await;
        assert_eq!(status, StatusCode::OK, "{gone}");
        assert_eq!(gone["draft"], Value::Null);
        let (status, _) = app.request(Method::DELETE, path, None, &[]).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = app
            .request(
                Method::DELETE,
                "/v1/model-profiles/paper.nobody/draft",
                None,
                &[],
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn routing_needs_a_session(pool: PgPool) {
        let app = TestApp::new(pool).await;
        let bearer = format!("Bearer {}", app.service_token);
        for path in ["/v1/model-catalog", "/v1/model-routing/summary"] {
            let (status, _) = app
                .request(
                    axum::http::Method::GET,
                    path,
                    None,
                    &[("authorization", "Bearer nope")],
                )
                .await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
            let (status, _) = app
                .request(
                    axum::http::Method::GET,
                    path,
                    None,
                    &[("authorization", bearer.as_str())],
                )
                .await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{path} as service");
        }
    }
}
