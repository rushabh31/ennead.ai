//! Owner: task D. The run event stream.
use crate::extract::{session_token, Principal};
use crate::{ApiResult, AppState};
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use domain::digest::sha256_hex;
use domain::enums::Environment;
use domain::error::{ApiError, ErrorCode};
use domain::events::EventEnvelope;
use domain::ids::{RunId, TenantId};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::convert::Infallible;
use std::time::Duration;
use storage::clock::RunClockDto;
use storage::runs_read::{self, RunDto};
use storage::{tx, StorageError};
use tokio::sync::broadcast::error::RecvError;
use tokio::time::MissedTickBehavior;
use uuid::Uuid;

const STREAM_BATCH: i64 = 500;
const JSON_PAGE: i64 = 1000;
const TICK: Duration = Duration::from_secs(1);
const KEEP_ALIVE: Duration = Duration::from_secs(15);
/// R-G 10: open event streams one session may hold; more is a 429. One tab can hold the Desk's
/// and the Room's run streams, the receipt dialog's and the account stream (the web keeps its own
/// per-tab budget below this), so the server cap leaves room for a second tab.
pub const MAX_STREAMS_PER_SESSION: usize = 16;
/// What a client is told to wait before reconnecting after a stream ended on a terminal run.
const RECONNECT_AFTER_END: Duration = Duration::from_secs(300);
/// How long a terminal run must stay silent before its stream ends. The outcome review, the settled
/// usage and the final receipt revision are all appended AFTER the run turns terminal, and an open
/// page learns of them only through this stream: ending at the first terminal status left receipts
/// showing "Provisional" until a reload (found by the real-backend suite, 2026-12-01).
#[cfg(not(test))]
const TERMINAL_QUIET: Duration = Duration::from_secs(120);
#[cfg(test)]
const TERMINAL_QUIET: Duration = Duration::from_millis(300);

fn open_streams() -> &'static std::sync::Mutex<std::collections::HashMap<String, usize>> {
    static OPEN: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, usize>>> =
        std::sync::OnceLock::new();
    OPEN.get_or_init(Default::default)
}

/// One open stream of a session; released when the stream is dropped.
struct StreamSlot(String);

impl StreamSlot {
    fn acquire(session: &str) -> Option<Self> {
        let mut open = crate::platform::lock(open_streams());
        let n = open.entry(session.to_string()).or_insert(0);
        if *n >= MAX_STREAMS_PER_SESSION {
            return None;
        }
        *n += 1;
        Some(Self(session.to_string()))
    }
}

impl Drop for StreamSlot {
    fn drop(&mut self) {
        let mut open = crate::platform::lock(open_streams());
        if let Some(n) = open.get_mut(&self.0) {
            *n -= 1;
            if *n == 0 {
                open.remove(&self.0);
            }
        }
    }
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/v1/runs/{runId}/events", get(stream_run_events))
}

#[derive(Deserialize)]
struct EventsQuery {
    after: Option<i64>,
    format: Option<String>,
    /// The book the caller reads (B1); the API process mode when absent. A run of the other
    /// environment is not found.
    environment: Option<Environment>,
}

/// streamRunEvents
async fn stream_run_events(
    State(state): State<AppState>,
    principal: Principal,
    Path(run): Path<Uuid>,
    Query(query): Query<EventsQuery>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    principal.require("trace:read")?;
    let run = RunId::from_uuid(run);
    let environment = query.environment.unwrap_or(state.cfg.mode);
    let json_page = match query.format.as_deref() {
        None | Some("sse") => false,
        Some("json") => true,
        Some(_) => {
            return Err(ApiError::new(ErrorCode::Validation, "format must be sse or json.").into())
        }
    };
    // The browser repeats the original query when it reconnects, so the header wins.
    let after = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .or(query.after)
        .unwrap_or(0)
        .max(0);
    // Visibility first: a run of another tenant or environment is not found.
    let batch = read(&state, principal.tenant, run, environment, after, JSON_PAGE).await?;
    if json_page {
        let last_seq = batch.events.last().map_or(after, |e| e.seq);
        return Ok(Json(json!({"items": batch.events, "last_seq": last_seq})).into_response());
    }
    let session = session_token(&headers)
        .map(|t| sha256_hex(t.as_bytes()))
        .unwrap_or_default();
    let Some(slot) = StreamSlot::acquire(&session) else {
        return Err(ApiError::new(
            ErrorCode::RateLimited,
            "Too many open event streams for this session.",
        )
        .into());
    };
    let stream = events(
        state,
        principal.tenant,
        run,
        environment,
        after,
        session,
        slot,
    );
    Ok(Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(KEEP_ALIVE).text("ka"))
        .into_response())
}

struct Batch {
    events: Vec<EventEnvelope>,
    clock: RunClockDto,
    run: RunDto,
}

/// One consistent look at the run.
async fn read(
    state: &AppState,
    tenant: TenantId,
    run: RunId,
    environment: Environment,
    after: i64,
    limit: i64,
) -> Result<Batch, StorageError> {
    let mut t = tx::scoped_snapshot(&state.pool, tenant).await?;
    let dto = runs_read::get(&mut t, run, environment).await?;
    let clock = runs_read::clock(&mut t, run, state.clock.now()).await?;
    let bar = runs_read::visible_bar(&clock);
    let events = runs_read::deliverable(&mut t, run, after, bar, limit).await?;
    t.commit().await?;
    Ok(Batch {
        events,
        clock,
        run: dto,
    })
}

async fn session_alive(state: &AppState, digest: &str) -> bool {
    sqlx::query_scalar::<_, Uuid>("SELECT tenant_id FROM desk.resolve_session($1)")
        .bind(digest)
        .fetch_optional(&state.pool)
        .await
        .is_ok_and(|row| row.is_some())
}

fn message<T: Serialize>(name: &str, data: &T) -> Option<Event> {
    Event::default().event(name).json_data(data).ok()
}

/// Trace events with strictly increasing ids, `clock` on every bar change and `run` on every
/// status change. Ends on shutdown, when the session ends or on a read error (the client resumes
/// with `Last-Event-ID`).
fn events(
    state: AppState,
    tenant: TenantId,
    run: RunId,
    environment: Environment,
    mut sent: i64,
    session: String,
    slot: StreamSlot,
) -> impl futures::Stream<Item = Result<Event, Infallible>> {
    let mut notified = state.sse.subscribe(run);
    let closed = state.sse.closed();
    async_stream::stream! {
        let _slot = slot;
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut bar = None;
        let mut status = None;
        // when the run was last seen terminal with nothing new to send
        let mut quiet_since: Option<tokio::time::Instant> = None;
        while !closed.is_cancelled() && session_alive(&state, &session).await {
            let batch = match read(&state, tenant, run, environment, sent, STREAM_BATCH).await {
                Ok(batch) => batch,
                Err(error) => {
                    tracing::warn!(%error, %run, "event stream read failed");
                    break;
                }
            };
            let more = batch.events.len() as i64 == STREAM_BATCH;
            if batch.events.iter().any(|event| event.seq > sent) {
                quiet_since = None;
            }
            for event in &batch.events {
                if event.seq <= sent {
                    continue;
                }
                sent = event.seq;
                if let Some(m) = message("trace", event) {
                    yield Ok(m.id(event.seq.to_string()));
                }
            }
            if more {
                continue;
            }
            // A bar change on a simulated clock; each wall minute for a running Market run.
            let key = runs_read::stream_clock_key(&batch.clock);
            if bar != Some(key) {
                bar = Some(key);
                if let Some(m) = message("clock", &batch.clock) {
                    yield Ok(m);
                }
            }
            if status != Some(batch.run.status) {
                status = Some(batch.run.status);
                if let Some(m) = message("run", &batch.run) {
                    yield Ok(m);
                }
            }
            // R-G 10: a terminal run that has stayed silent for TERMINAL_QUIET ends the stream, and
            // the client is told not to come straight back. Not at the first terminal status: the
            // review, the usage settlement and the final receipt follow it.
            if batch.run.status.is_terminal() {
                let since = *quiet_since.get_or_insert_with(tokio::time::Instant::now);
                if since.elapsed() >= TERMINAL_QUIET {
                    yield Ok(Event::default()
                        .event("end")
                        .retry(RECONNECT_AFTER_END)
                        .data("{}"));
                    break;
                }
            } else {
                quiet_since = None;
            }
            tokio::select! {
                _ = closed.cancelled() => break,
                _ = tick.tick() => {}
                received = notified.recv() => {
                    if matches!(received, Err(RecvError::Closed)) {
                        notified = state.sse.subscribe(run);
                    }
                }
            }
        }
    }
}
