//! Owner: task D. Broker connection tiles, drafts and read-only checks.
use crate::extract::{ApiJson, IdempotencyKey, Principal};
use crate::{ApiResult, AppState};
use axum::extract::{Path, Query, State};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use brokers::alpaca::{probe_account, AlpacaConfig};
use brokers::{capabilities_for, BrokerError, Capabilities};
use domain::enums::{Environment, GatewayKind};
use domain::error::{ApiError, ErrorCode};
use domain::ids::ConnectionId;
use futures::FutureExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use storage::connections::{self, ConnectionDraft, ConnectionDto, RoutingSwitch, SwitchInput};
use storage::{idempotency, tx};
use uuid::Uuid;

/// 403 of a generic edit of a live connection.
pub const LIVE_CONNECTION_MESSAGE: &str =
    "The live broker connection is changed only in Go live, step 1.";
const NO_CREDENTIAL: &str = "Credential reference not resolvable in this local install.";
const PAPER_API: &str = "https://paper-api.alpaca.markets";
const PAPER_STREAM: &str = "wss://paper-api.alpaca.markets/stream";
/// How old the account worker's last venue read may be and still count (it reads every 30 s).
const WORKER_READ_MAX_AGE_SECS: u32 = 120;
const NO_WORKER_READ: &str =
    "The account worker has not read the paper account in the last 2 minutes.";
const NOT_PAPER_ENDPOINT: &str = "The account worker reads the Alpaca paper endpoint only.";
/// 409 of a switch to Alpaca paper while another desk account routes there (V-11).
pub use storage::connections::ALPACA_PAPER_TAKEN;

#[cfg(test)]
thread_local! {
    /// The key id and secret files of one test. Tests never read the installed ones.
    pub(crate) static TEST_KEY_FILES: std::cell::RefCell<Option<(std::path::PathBuf, std::path::PathBuf)>> =
        const { std::cell::RefCell::new(None) };
    /// One test's `DESK_ALPACA_CHECK=worker`.
    pub(crate) static TEST_WORKER_CHECKS: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

#[cfg(test)]
#[path = "fix_switch_tests.rs"]
mod fix_switch_tests;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/connections", get(list_connections))
        .route("/v1/connections/{connectionId}", put(save_connection_draft))
        .route(
            "/v1/connections/{connectionId}/capabilities",
            get(get_connection_capabilities),
        )
        .route("/v1/connections/{connectionId}/test", post(test_connection))
        .route(
            "/v1/connections/{connectionId}/activate",
            post(activate_connection),
        )
}

async fn find(state: &AppState, principal: &Principal, id: Uuid) -> ApiResult<ConnectionDto> {
    let mut t = tx::scoped_read(&state.pool, principal.tenant).await?;
    Ok(connections::get(&mut t, ConnectionId::from_uuid(id)).await?)
}

/// The book of a connections read; absent, the API process mode (as `BookEnvironment`).
#[derive(Debug, serde::Deserialize)]
struct ConnectionsBook {
    environment: Option<domain::enums::Environment>,
}

/// listConnections: one tile per broker of the requested book (paper: simulator, Alpaca,
/// Robinhood MCP; live: the live account's own connections).
async fn list_connections(
    State(state): State<AppState>,
    principal: Principal,
    axum::extract::Query(book): axum::extract::Query<ConnectionsBook>,
) -> ApiResult<Json<Value>> {
    principal.require("connection:read")?;
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    let env = book.environment.unwrap_or(state.cfg.mode);
    let items = connections::list_in(&mut t, env).await?;
    Ok(Json(json!({ "items": items })))
}

/// saveConnectionDraft
async fn save_connection_draft(
    State(state): State<AppState>,
    principal: Principal,
    Path(connection): Path<Uuid>,
    ApiJson(draft): ApiJson<ConnectionDraft>,
) -> ApiResult<Json<ConnectionDto>> {
    principal.require("connection:write")?;
    let tenant = principal.tenant;
    let id = ConnectionId::from_uuid(connection);
    let saved = tx::with_retry(&state.pool, tenant, move |t| {
        let draft = draft.clone();
        async move {
            // R1-7: the live connection has one writer, live-access step 1 (scope live:unlock,
            // re-lock and audit event). Read under the same transaction as the save.
            if connections::get(t, id).await?.environment == Environment::Live {
                return Err(storage::StorageError::Api(ApiError::new(
                    ErrorCode::Forbidden,
                    LIVE_CONNECTION_MESSAGE,
                )));
            }
            connections::save_draft(t, tenant, id, &draft).await
        }
        .boxed()
    })
    .await?;
    Ok(Json(saved))
}

#[derive(Deserialize)]
struct CapabilitiesQuery {
    session: Option<String>,
}

/// getConnectionCapabilities
async fn get_connection_capabilities(
    State(state): State<AppState>,
    principal: Principal,
    Path(connection): Path<Uuid>,
    Query(query): Query<CapabilitiesQuery>,
) -> ApiResult<Json<Capabilities>> {
    principal.require("connection:read")?;
    let connection = find(&state, &principal, connection).await?;
    if query.session.is_some_and(|s| s != "regular") {
        return Err(ApiError::new(
            ErrorCode::Validation,
            "Only the regular session is supported.",
        )
        .into());
    }
    // An answer about a paper Alpaca account is only given once the account has been read.
    if is_alpaca_paper(&connection) {
        require_readable(&state, &principal, &connection).await?;
    }
    Ok(Json(capabilities_for(
        connection.gateway(),
        connection.environment,
    )))
}

fn is_alpaca_paper(connection: &ConnectionDto) -> bool {
    connection.gateway() == GatewayKind::AlpacaPaper && connection.environment == Environment::Paper
}

/// With `DESK_ALPACA_CHECK=worker` (the Compose paper-broker overlay) this process holds no
/// broker key and calls no venue: the account worker's reads answer for it.
#[cfg(not(test))]
fn worker_checks() -> bool {
    std::env::var("DESK_ALPACA_CHECK").is_ok_and(|v| v == "worker")
}

#[cfg(test)]
fn worker_checks() -> bool {
    TEST_WORKER_CHECKS.get()
}

/// Why the account worker's reads do not vouch for this connection; `None` when they do.
async fn worker_failure(
    state: &AppState,
    principal: &Principal,
    connection: &ConnectionDto,
) -> ApiResult<Option<String>> {
    let endpoint = connection.draft.as_ref().map(|d| d.endpoint.as_str());
    if endpoint.is_some_and(|e| e.trim_end_matches('/') != PAPER_API) {
        return Ok(Some(NOT_PAPER_ENDPOINT.into()));
    }
    let mut t = tx::scoped_read(&state.pool, principal.tenant).await?;
    let read = connections::worker_read_since(
        &mut t,
        connection.connection_id.as_uuid(),
        WORKER_READ_MAX_AGE_SECS,
    )
    .await?;
    Ok(read.is_none().then(|| NO_WORKER_READ.to_owned()))
}

/// The paper account can be read now, by the account worker or with this process's key.
async fn require_readable(
    state: &AppState,
    principal: &Principal,
    connection: &ConnectionDto,
) -> ApiResult<()> {
    if worker_checks() {
        if let Some(message) = worker_failure(state, principal, connection).await? {
            return Err(ApiError::new(ErrorCode::Conflict, message).into());
        }
    } else if let Err(error) = probe(connection).await? {
        return Err(match error {
            BrokerError::AuthExpired => no_credential(),
            other => ApiError::new(ErrorCode::Conflict, other.to_string()),
        }
        .into());
    }
    Ok(())
}

fn no_credential() -> ApiError {
    ApiError::new(ErrorCode::NoCredential, NO_CREDENTIAL)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ActivateBody {
    reason: String,
}

/// activateConnection: routes the connection's paper account to its venue. Alpaca must be set up
/// and readable first; the storage transaction refuses while anything is open.
async fn activate_connection(
    State(state): State<AppState>,
    principal: Principal,
    Path(connection): Path<Uuid>,
    key: IdempotencyKey,
    ApiJson(body): ApiJson<ActivateBody>,
) -> ApiResult<Json<RoutingSwitch>> {
    // Where orders go is trade authority, not only connection setup.
    principal.require("trade:approve")?;
    principal.require("connection:write")?;
    let input = SwitchInput {
        connection: ConnectionId::from_uuid(connection),
        request_hash: idempotency::request_hash(&body),
        reason: body.reason,
        user: principal.user,
        idempotency_key: key.required()?,
        fresh_read: true,
    };
    // A replay answers from the record, whatever the venue says today.
    let mut t = tx::scoped_read(&state.pool, principal.tenant).await?;
    if let Some(done) = connections::switch_replay(&mut t, &input).await? {
        return Ok(Json(done));
    }
    let target = connections::get(&mut t, input.connection).await?;
    let gateway = connections::switch_target(&target)?;
    // Already routed there: nothing switches, so no fresh venue read is needed (a worker with no
    // run holds no lease and reads nothing). The switch below still answers changed: false.
    let current = gateway == GatewayKind::AlpacaPaper
        && connections::routes_to(&mut t, input.connection, gateway).await?;
    drop(t);
    let input = SwitchInput {
        fresh_read: !current,
        ..input
    };
    if gateway == GatewayKind::AlpacaPaper && !current {
        // V-11 (a second desk account on the install's Alpaca paper account) is refused inside
        // switch_routing's transaction. No transaction is held across a venue call.
        require_readable(&state, &principal, &target).await?;
    }
    Ok(Json(
        connections::switch_routing(&state.pool, principal.tenant, input).await?,
    ))
}

/// The Alpaca paper key files given to this process, named as for the account worker. Both must
/// be set: files that merely lie at a default path are never sent anywhere.
#[cfg(not(test))]
fn key_files() -> Option<(PathBuf, PathBuf)> {
    let file = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    Some((
        file("DESK_ALPACA_KEY_ID_FILE")?,
        file("DESK_ALPACA_SECRET_FILE")?,
    ))
}

#[cfg(test)]
fn key_files() -> Option<(PathBuf, PathBuf)> {
    TEST_KEY_FILES.with_borrow(Clone::clone)
}

/// A loopback address: where a test's mock venue listens.
fn is_loopback(endpoint: &str) -> bool {
    url::Url::parse(endpoint).is_ok_and(|u| u.host_str() == Some("127.0.0.1"))
}

/// One read-only look (`GET /v2/account`) at the account behind the installed key, at the
/// connection's endpoint. `Err` is a missing key (`NO_CREDENTIAL`), before anything is called; the
/// inner result is what the venue, or the paper host allowlist, answered.
async fn probe(connection: &ConnectionDto) -> Result<Result<(), BrokerError>, ApiError> {
    let read = |path: PathBuf| {
        std::fs::read_to_string(path)
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    };
    let (key_id, secret) = key_files()
        .and_then(|(id, secret)| Some((read(id)?, read(secret)?)))
        .ok_or_else(no_credential)?;
    let base_url = connection
        .draft
        .as_ref()
        .map_or(PAPER_API, |d| d.endpoint.as_str())
        .to_owned();
    // Only a test build may talk to anything but the paper host, and only on loopback.
    let mock = cfg!(test) && is_loopback(&base_url);
    let config = AlpacaConfig {
        base_url,
        // Validated, never opened by a probe.
        stream_url: PAPER_STREAM.into(),
        key_id,
        secret,
        allow_non_paper_host_for_tests: mock,
        symbol_map: Default::default(),
    };
    Ok(probe_account(&config).await.map(|_| ()))
}

#[derive(Serialize)]
struct Check {
    name: &'static str,
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
}

/// testConnection: read-only. Nothing is submitted; the only external call is the account read of
/// a paper Alpaca connection, and none when the account worker answers for it.
async fn test_connection(
    State(state): State<AppState>,
    principal: Principal,
    Path(connection): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    principal.require("connection:read")?;
    let connection = find(&state, &principal, connection).await?;
    let failure = if is_alpaca_paper(&connection) && worker_checks() {
        worker_failure(&state, &principal, &connection).await?
    } else if is_alpaca_paper(&connection) {
        probe(&connection).await?.err().map(|e| e.to_string())
    } else {
        // No other broker has credentials here; only the simulator can be read.
        (connection.gateway() != GatewayKind::Simulator).then(|| NO_CREDENTIAL.to_owned())
    };
    let checks = [
        Check {
            name: "read_account",
            ok: failure.is_none(),
            message: failure,
        },
        Check {
            name: "capabilities",
            ok: true,
            message: None,
        },
    ];
    Ok(Json(json!({
        "ok": checks.iter().all(|c| c.ok),
        "checks": checks,
        "tested_at": state.clock.now(),
    })))
}
