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
use domain::ids::{AccountId, TenantId};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use storage::reconcile::{BreakDto, BreakFilter, DisposeInput, Disposition, ReconcileReportDto};
use storage::{idempotency, identity, providers, reconcile, tx, workspace};
use uuid::Uuid;

const HEARTBEAT_TTL_SECS: i64 = 60;
/// R-G 4: how recent the worker's newest successful price poll must be for the health report to
/// say market data is being ingested.
const MARKET_FEED_RECENT_SECS: i64 = 300;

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

/// R-G 4: the API's own view of market data, from what the account worker stored. `Some((feed
/// name, newest success, whether that feed's newest attempt also succeeded))` only when a quotes, trades or bars poll of one of the workspace's
/// connections succeeded within `MARKET_FEED_RECENT_SECS` (news and the calendar carry no
/// prices). Any failed read is `None`: the report then says `fixture`, never a guessed `market`.
async fn market_feed(
    t: &mut tx::Tx<'_>,
    now: DateTime<Utc>,
) -> Option<(String, DateTime<Utc>, bool)> {
    let mut newest: Option<(domain::ids::ConnectionId, DateTime<Utc>, bool)> = None;
    for connection in storage::connections::list(t).await.ok()? {
        let id = connection.connection_id;
        for status in storage::market_data::feed_status(t, id).await.ok()? {
            let Some(at) = status.last_success_at else {
                continue;
            };
            if !matches!(status.feed.as_str(), "quotes" | "trades" | "bars") {
                continue;
            }
            let recent = at <= now && now - at <= Duration::seconds(MARKET_FEED_RECENT_SECS);
            if recent && newest.is_none_or(|(_, seen, _)| at > seen) {
                newest = Some((id, at, status.last_error.is_none()));
            }
        }
    }
    let (connection, at, healthy) = newest?;
    let name = storage::market_data::universe_feed(t, connection)
        .await
        .ok()?;
    Some((name, at, healthy))
}

/// Longest `venue_break.detail` served (an operator sentence, not a log).
const VENUE_BREAK_DETAIL_MAX: usize = 200;

/// Whether an open break is a venue break of the live book: a critical `venue_unreadable`,
/// `unprotected_position` or `live_baseline_drift`, or the critical `external_activity` break the
/// worker opens for a live venue it cannot accept (reference `live_venue:...`).
fn is_venue_break(b: &BreakDto) -> bool {
    b.severity == "critical"
        && match b.kind.as_str() {
            "venue_unreadable" | "unprotected_position" | "live_baseline_drift" => true,
            "external_activity" => b
                .details
                .get("ref")
                .and_then(Value::as_str)
                .is_some_and(|r| r.starts_with("live_venue:")),
            _ => false,
        }
}

/// The short operator reason of a venue break: its stored `problem` or `reason`, else the kind.
fn venue_break_detail(b: &BreakDto) -> String {
    let text = ["problem", "reason"]
        .iter()
        .find_map(|k| b.details.get(*k).and_then(Value::as_str))
        .unwrap_or(b.kind.as_str());
    text.chars().take(VENUE_BREAK_DETAIL_MAX).collect()
}

/// Adds what only the live account's own rows can say to the health `live` block: the writer
/// lease (`worker_healthy`, `worker_lease_expires_at`), the newest open venue break and whether
/// the account holds exposure. A field whose read fails is left out: unknown is never reported
/// healthy.
async fn live_operator_facts(
    state: &AppState,
    tenant: TenantId,
    account: AccountId,
    block: &mut Value,
) {
    let Ok(mut t) = tx::scoped_read(&state.pool, tenant).await else {
        return;
    };
    // Wall clock: the lease is written against the database's clock, never the sim clock.
    let wall = Utc::now();
    if let Ok(expires) = storage::lease::live_expiry(&mut t, account).await {
        block["worker_healthy"] = json!(expires.is_some_and(|at| at > wall));
        block["worker_lease_expires_at"] = json!(expires);
    }
    if let Ok(open) = reconcile::list_breaks(&mut t, account, BreakFilter::Open).await {
        let newest = open
            .iter()
            .filter(|b| is_venue_break(b))
            .max_by_key(|b| b.created_at);
        block["venue_break"] = match newest {
            Some(b) => json!({"kind": b.kind, "opened_at": b.created_at,
                              "detail": venue_break_detail(b)}),
            None => Value::Null,
        };
    }
    if let Ok(exposure) = storage::live_access::live_exposure(&mut t, account).await {
        block["live_exposure"] = json!(exposure);
    }
    let _ = t.commit().await;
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
    let routing = workspace::paper_routing(&mut t).await?;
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
    // Keep this the last read on `t`: a failed statement inside it leaves the transaction aborted.
    let market_feed = market_feed(&mut t, now).await;
    drop(t);
    // R-G 4: the operator flag and the live state are read, never assumed. Egress to Alpaca live
    // is enabled only when the flag is on and live access is ready (conditions (a)-(d)); a read
    // that fails counts as not ready, and then the `live` block is left out (unknown, not healthy).
    let live_trading = state.cfg.live_trading;
    let live_view =
        storage::live_access::get_live_access(&state.pool, principal.tenant, live_trading, now)
            .await
            .ok();
    let live_egress = live_trading && live_view.as_ref().is_some_and(|view| view.live_ready);
    let live_block = match &live_view {
        Some(view) => {
            let mode = storage::live_access::live_mode(
                &state.pool,
                principal.tenant,
                view.account_id,
                live_trading,
            )
            .await
            .ok();
            match mode {
                Some(mode) => {
                    let mut block = json!({
                        "mode": mode.as_str(),
                        "operator_enabled": live_trading,
                        "live_ready": view.live_ready,
                        "blocked_reason": view.blocked_reason,
                        "authority_expires_at": view.authority_expires_at,
                        "revoked_at": view.revoked_at,
                        // The compiled build, never guessed: `testkit` may route the live arm to
                        // a loopback stub, a release build never can (decision D1).
                        "build": brokers::host_policy::build_kind(),
                    });
                    live_operator_facts(&state, principal.tenant, view.account_id, &mut block)
                        .await;
                    Some(block)
                }
                None => None,
            }
        }
        None => None,
    };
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
    // The lease holder's venue; without a lease, where the paper account routes (a worker takes
    // the account when a run starts), and the simulator only when there is no paper account.
    let held = worker.gateway.is_some();
    let gateway = worker.gateway.or(routing).unwrap_or(GatewayKind::Simulator);
    let writer_epoch = worker.writer_epoch.unwrap_or(account_epoch);
    // Zero means there is no stream; `stream` says so.
    let (stream, stream_lag_ms) = match worker.stream_lag_ms {
        Some(lag) => ("broker", lag.max(1)),
        None => ("none", 0),
    };
    let mut report = json!({
        "schema_version": schema.version,
        "migrations_applied": schema.migrations_applied,
        "fixtures": fixtures,
        "mode": state.cfg.mode,
        "live_trading": live_trading,
        "gateway": {"kind": gateway, "capabilities_ok": !worker.schema_drift,
                    "writer_epoch": writer_epoch, "held": held},
        "time_skew_ms": time_skew_ms,
        "feed": match &market_feed {
            Some((name, at, healthy)) => json!({"kind": "market", "name": name, "last_success_at": at,
                                       "healthy": healthy}),
            None => json!({"kind": "fixture", "healthy": feed_healthy}),
        },
        "stream_lag_ms": stream_lag_ms,
        "stream": stream,
        "model_routes": model_routes,
        "research_worker": {"last_heartbeat_at": research, "healthy": research_healthy},
        "account_worker": {"last_heartbeat_at": account_seen, "healthy": account_healthy},
        "egress": {"live": if live_egress { "enabled" } else { "disabled" },
                   "paper_broker": gateway},
    });
    if let Some(live) = live_block {
        report["live"] = live;
    }
    Ok(Json(report))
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
