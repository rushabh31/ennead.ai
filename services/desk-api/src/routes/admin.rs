//! Owner: task D. Health, reconciliation and egress (delegated to the account worker's code), and
//! the research heartbeat.
use crate::extract::{ApiJson, IdempotencyKey, Principal, ServiceAuth};
use crate::{ApiResult, AppState};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Duration, Utc};
use domain::digest::sha256_hex;
use domain::enums::GatewayKind;
use domain::fixture::SessionFixture;
use domain::ids::AccountId;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use storage::reconcile::{BreakDto, BreakFilter, DisposeInput, Disposition, ReconcileReportDto};
use storage::{idempotency, identity, providers, reconcile, tx, workspace};
use uuid::Uuid;

const HEARTBEAT_TTL_SECS: i64 = 60;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/health", get(get_health))
        .route("/v1/admin/health-report", get(get_health_report))
        .route(
            "/v1/admin/accounts/{accountId}/reconcile",
            post(reconcile_account),
        )
        .route(
            "/v1/admin/accounts/{accountId}/egress",
            post(set_account_egress),
        )
        .route("/v1/accounts/{accountId}/breaks", get(list_account_breaks))
        .route(
            "/v1/accounts/{accountId}/breaks/{breakId}/disposition",
            post(set_break_disposition),
        )
        .route("/internal/v1/heartbeat", post(research_heartbeat))
}

/// getHealth
async fn get_health(State(state): State<AppState>) -> Json<Value> {
    let (ready, version) = match workspace::schema_state(&state.pool).await {
        Ok(schema) => (schema.migrations_applied, schema.version),
        Err(error) => {
            tracing::warn!(%error, "database not ready");
            (false, 0)
        }
    };
    Json(json!({"status": "ok", "ready": ready, "schema_version": version}))
}

/// Every `<dir>/<fixture>/session.json`: its content digest and whether it parses.
async fn fixtures(state: &AppState) -> Vec<Value> {
    let mut names = Vec::new();
    if let Ok(mut dir) = tokio::fs::read_dir(&state.cfg.fixtures_dir).await {
        while let Ok(Some(entry)) = dir.next_entry().await {
            if entry.path().join("session.json").is_file() {
                names.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
    }
    names.sort();
    let mut out = Vec::with_capacity(names.len());
    for name in names {
        let path = state.cfg.fixtures_dir.join(&name).join("session.json");
        let text = tokio::fs::read_to_string(path).await.unwrap_or_default();
        out.push(json!({
            "fixture": name,
            "digest": format!("sha256:{}", sha256_hex(text.as_bytes())),
            "ok": SessionFixture::from_json_str(&text).is_ok(),
        }));
    }
    out
}

/// getHealthReport
async fn get_health_report(
    State(state): State<AppState>,
    principal: Principal,
) -> ApiResult<Json<Value>> {
    principal.require("admin:operate")?;
    let now = state.clock.now();
    let schema = workspace::schema_state(&state.pool).await?;
    let time_skew_ms = workspace::time_skew_ms(&state.pool, Utc::now()).await?;
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    let (account_epoch, _) = workspace::writer_state(&mut t).await?;
    let worker = reconcile::worker_status(&mut t).await?;
    let has_key = |id| state.session_keys.contains(id);
    let model_routes: Vec<Value> = providers::list(&mut t)
        .await?
        .iter()
        .map(|p| {
            let reason = match (p.verified, p.ready(&has_key)) {
                (_, true) => "",
                (false, _) => "Not verified.",
                (true, _) => "Re-enter session key.",
            };
            json!({"provider": p.name, "healthy": reason.is_empty(), "reason": reason})
        })
        .collect();
    drop(t);
    let fixtures = fixtures(&state).await;
    let feed_healthy = !fixtures.is_empty() && fixtures.iter().all(|f| f["ok"] == true);
    let research = state.platform.research_heartbeat();
    let research_healthy =
        research.is_some_and(|at| now - at <= Duration::seconds(HEARTBEAT_TTL_SECS));
    // The writer lease is the account worker's heartbeat: healthy while it has not expired, or
    // while no worker has been needed yet.
    let lease = worker.lease_expires_at;
    let account_healthy = lease.map_or(!worker.has_work, |expires| expires > now);
    let account_seen: Option<DateTime<Utc>> = lease.map(|expires| expires.min(now));
    // Without a lease nothing has chosen a broker: the simulator is the default.
    let gateway = worker.gateway.unwrap_or(GatewayKind::Simulator);
    let writer_epoch = worker.writer_epoch.unwrap_or(account_epoch);
    // Zero means there is no stream; `stream` says so.
    let (stream, stream_lag_ms) = match worker.stream_lag_ms {
        Some(lag) => ("broker", lag.max(1)),
        None => ("none", 0),
    };
    Ok(Json(json!({
        "schema_version": schema.version,
        "migrations_applied": schema.migrations_applied,
        "fixtures": fixtures,
        "mode": "paper",
        "gateway": {"kind": gateway, "capabilities_ok": !worker.schema_drift,
                    "writer_epoch": writer_epoch},
        "time_skew_ms": time_skew_ms,
        "feed": {"kind": "fixture", "healthy": feed_healthy},
        "stream_lag_ms": stream_lag_ms,
        "stream": stream,
        "model_routes": model_routes,
        "research_worker": {"last_heartbeat_at": research, "healthy": research_healthy},
        "account_worker": {"last_heartbeat_at": account_seen, "healthy": account_healthy},
        "egress": {"live": "disabled", "paper_broker": gateway},
    })))
}

/// The account must be visible to the caller before the worker code touches it.
async fn operable(state: &AppState, principal: &Principal, account: Uuid) -> ApiResult<AccountId> {
    principal.require("admin:operate")?;
    let account = AccountId::from_uuid(account);
    let mut t = tx::scoped_read(&state.pool, principal.tenant).await?;
    identity::visible_account(&mut t, account).await?;
    Ok(account)
}

/// reconcileAccount
async fn reconcile_account(
    State(state): State<AppState>,
    principal: Principal,
    Path(account): Path<Uuid>,
) -> ApiResult<Json<ReconcileReportDto>> {
    let account = operable(&state, &principal, account).await?;
    let report = account_worker::reconcile::sweep(&state.pool, principal.tenant, account).await?;
    Ok(Json(report))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EgressBody {
    enable: bool,
    disposition: String,
}

/// setAccountEgress
async fn set_account_egress(
    State(state): State<AppState>,
    principal: Principal,
    Path(account): Path<Uuid>,
    ApiJson(body): ApiJson<EgressBody>,
) -> ApiResult<Json<ReconcileReportDto>> {
    let account = operable(&state, &principal, account).await?;
    let report = account_worker::reconcile::set_egress(
        &state.pool,
        principal.tenant,
        account,
        body.enable,
        &body.disposition,
    )
    .await?;
    Ok(Json(report))
}

#[derive(Deserialize)]
struct BreakQuery {
    #[serde(default)]
    status: BreakFilter,
}

/// listAccountBreaks
async fn list_account_breaks(
    State(state): State<AppState>,
    principal: Principal,
    Path(account): Path<Uuid>,
    Query(query): Query<BreakQuery>,
) -> ApiResult<Json<Value>> {
    principal.require("research:read")?;
    let account = AccountId::from_uuid(account);
    let mut t = tx::scoped_read(&state.pool, principal.tenant).await?;
    identity::visible_account(&mut t, account).await?;
    let items = reconcile::list_breaks(&mut t, account, query.status).await?;
    Ok(Json(json!({ "items": items })))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DispositionBody {
    disposition: Disposition,
    reason: String,
}

/// setBreakDisposition
async fn set_break_disposition(
    State(state): State<AppState>,
    principal: Principal,
    Path((account, break_id)): Path<(Uuid, Uuid)>,
    key: IdempotencyKey,
    ApiJson(body): ApiJson<DispositionBody>,
) -> ApiResult<Json<BreakDto>> {
    let account = operable(&state, &principal, account).await?;
    let input = DisposeInput {
        disposition: body.disposition,
        request_hash: idempotency::request_hash(&body),
        reason: body.reason,
        user: principal.user,
        idempotency_key: key.required()?,
    };
    let resolved =
        reconcile::dispose_break(&state.pool, principal.tenant, account, break_id, input).await?;
    Ok(Json(resolved))
}

#[derive(Deserialize)]
struct Heartbeat {
    worker_id: String,
    provider: String,
}

/// researchHeartbeat
async fn research_heartbeat(
    State(state): State<AppState>,
    _service: ServiceAuth,
    ApiJson(beat): ApiJson<Heartbeat>,
) -> StatusCode {
    tracing::debug!(worker = %beat.worker_id, provider = %beat.provider, "research heartbeat");
    state.platform.record_research_heartbeat(state.clock.now());
    StatusCode::NO_CONTENT
}
