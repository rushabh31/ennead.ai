//! Owner: task D; BE-ROOM (B1 two-book reads). Run read models.
use crate::extract::Principal;
use crate::platform::{page_limit, session_fixture};
use crate::{ApiResult, AppState};
use axum::extract::{Path, Query, State};
use axum::routing::get;
use axum::{Json, Router};
use domain::enums::Environment;
use domain::ids::{AccountId, RunId};
use serde::Deserialize;
use storage::run_evidence::{self, RunEvidenceDto};
use storage::runs_read::{self, RunDto, RunPage, RunSnapshotDto};
use storage::tx;
use uuid::Uuid;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/accounts/{accountId}/runs", get(list_runs))
        .route("/v1/runs/{runId}", get(get_run))
        .route("/v1/runs/{runId}/snapshot", get(get_run_snapshot))
        .route("/v1/runs/{runId}/evidence", get(get_run_evidence))
}

/// The book a run read is for (B1). One API serves both books: a run of the other environment is
/// not found. Absent, the API process mode applies (spec test 6 for clients that do not pass it).
#[derive(Deserialize)]
struct BookQuery {
    environment: Option<Environment>,
}

impl BookQuery {
    fn env(&self, state: &AppState) -> Environment {
        self.environment.unwrap_or(state.cfg.mode)
    }
}

#[derive(Deserialize)]
struct PageQuery {
    cursor: Option<String>,
    limit: Option<i64>,
}

/// listRuns
async fn list_runs(
    State(state): State<AppState>,
    principal: Principal,
    Path(account): Path<Uuid>,
    Query(query): Query<PageQuery>,
) -> ApiResult<Json<RunPage>> {
    principal.require("research:read")?;
    let limit = page_limit(query.limit)?;
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    let page = runs_read::list(
        &mut t,
        AccountId::from_uuid(account),
        query.cursor.as_deref(),
        limit,
    )
    .await?;
    Ok(Json(page))
}

/// getRun
async fn get_run(
    State(state): State<AppState>,
    principal: Principal,
    Path(run): Path<Uuid>,
    Query(book): Query<BookQuery>,
) -> ApiResult<Json<RunDto>> {
    principal.require("research:read")?;
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    Ok(Json(
        runs_read::get(&mut t, RunId::from_uuid(run), book.env(&state)).await?,
    ))
}

/// getRunSnapshot
async fn get_run_snapshot(
    State(state): State<AppState>,
    principal: Principal,
    Path(run): Path<Uuid>,
    Query(book): Query<BookQuery>,
) -> ApiResult<Json<RunSnapshotDto>> {
    principal.require("research:read")?;
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    let run = runs_read::get(&mut t, RunId::from_uuid(run), book.env(&state)).await?;
    let now = state.clock.now();
    let snapshot = match run.fixture {
        Some(fixture) => {
            let fx = session_fixture(&state, fixture.as_str()).await?;
            runs_read::snapshot(&mut t, run, &fx, now).await?
        }
        // A Market run: built from its own trace and ingested market data (FIX-MKT2).
        None => runs_read::market_snapshot(&mut t, run, now, state.cfg.live_trading).await?,
    };
    Ok(Json(snapshot))
}

#[derive(Deserialize)]
struct EvidenceQuery {
    environment: Option<Environment>,
    bar: Option<u32>,
}

/// getRunEvidence (Ennead_8 A §4.4, tag `trace`, scope trace:read like the event stream). Cards
/// with `bar <= bar` (default: the run clock bar); 404 when the run is of the other book.
async fn get_run_evidence(
    State(state): State<AppState>,
    principal: Principal,
    Path(run): Path<Uuid>,
    Query(query): Query<EvidenceQuery>,
) -> ApiResult<Json<RunEvidenceDto>> {
    principal.require("trace:read")?;
    let env = query.environment.unwrap_or(state.cfg.mode);
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    let run = runs_read::get(&mut t, RunId::from_uuid(run), env).await?;
    let now = state.clock.now();
    Ok(Json(
        run_evidence::get(&mut t, run.run_id, query.bar, now).await?,
    ))
}
