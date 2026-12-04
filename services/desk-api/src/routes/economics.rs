//! Owner: task G; BE-ROOM (equity anchor). Account economics and receipts.
use crate::economics::{invalid, path_id, revision};
use crate::extract::Principal;
use crate::{ApiResult, AppState};
use axum::extract::{Path, Query, State};
use axum::http::header::CONTENT_DISPOSITION;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use domain::enums::Environment;
use domain::error::{ApiError, ErrorCode};
use domain::ids::{AccountId, RunId, TradeId};
use serde::Deserialize;
use serde_json::{json, Value};
use storage::attention::AttentionDto;
use storage::summary::{AccountSummaryDto, EquityHistoryDto, OutcomeReportDto, PerformanceDto};
use storage::{attention, receipts, runs_read, summary, tx};

const READ_SCOPE: &str = "performance:read";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/accounts/{accountId}/summary", get(get_account_summary))
        .route(
            "/v1/accounts/{accountId}/equity-history",
            get(get_equity_history),
        )
        .route("/v1/runs/{runId}/receipt", get(get_run_receipt))
        .route("/v1/runs/{runId}/receipt/export", get(export_run_receipt))
        .route("/v1/accounts/{accountId}/receipts", get(list_receipts))
        .route("/v1/trades/{tradeId}/receipt", get(get_trade_receipt))
        .route("/v1/accounts/{accountId}/performance", get(get_performance))
        .route("/v1/accounts/{accountId}/outcomes", get(get_outcomes))
        .route("/v1/accounts/{accountId}/attention", get(get_attention))
}

#[derive(Deserialize)]
struct RangeQuery {
    range: Option<String>,
    /// BE-ROOM: index of the pinned point the change of `end` is measured from.
    anchor: Option<String>,
}

#[derive(Deserialize)]
struct RevisionQuery {
    revision: Option<String>,
    /// The book the caller reads; the API process mode when absent. A run of the other
    /// environment is not found.
    environment: Option<Environment>,
}

#[derive(Deserialize)]
struct EnvironmentQuery {
    environment: Option<Environment>,
}

fn no_receipt() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "receipt not found")
}

/// getAccountSummary. Writable transaction: the first read opens the account's ledger.
async fn get_account_summary(
    State(state): State<AppState>,
    principal: Principal,
    Path(account): Path<String>,
) -> ApiResult<Json<AccountSummaryDto>> {
    principal.require(READ_SCOPE)?;
    let account: AccountId = path_id(&account, "account")?;
    let dto = tx::with_retry(&state.pool, principal.tenant, |t| {
        Box::pin(summary::account_summary(t, account))
    })
    .await?;
    Ok(Json(dto))
}

/// getEquityHistory
async fn get_equity_history(
    State(state): State<AppState>,
    principal: Principal,
    Path(account): Path<String>,
    Query(query): Query<RangeQuery>,
) -> ApiResult<Json<EquityHistoryDto>> {
    principal.require(READ_SCOPE)?;
    let account: AccountId = path_id(&account, "account")?;
    let range = query.range.ok_or_else(|| invalid("range is required."))?;
    let anchor = query
        .anchor
        .map(|a| {
            a.parse::<usize>()
                .map_err(|_| invalid("anchor must be a point index."))
        })
        .transpose()?;
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    Ok(Json(
        summary::equity_history_anchored(&mut t, account, &range, anchor).await?,
    ))
}

/// getRunReceipt
async fn get_run_receipt(
    State(state): State<AppState>,
    principal: Principal,
    Path(run): Path<String>,
    Query(query): Query<RevisionQuery>,
) -> ApiResult<Json<Value>> {
    principal.require(READ_SCOPE)?;
    let run: RunId = path_id(&run, "run")?;
    let wanted = revision(query.revision.as_deref())?;
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    runs_read::get(&mut t, run, query.environment.unwrap_or(state.cfg.mode)).await?;
    let body = receipts::revision(&mut t, run, wanted).await?;
    Ok(Json(body.ok_or_else(no_receipt)?))
}

/// exportRunReceipt
async fn export_run_receipt(
    State(state): State<AppState>,
    principal: Principal,
    Path(run): Path<String>,
    Query(query): Query<EnvironmentQuery>,
) -> ApiResult<impl IntoResponse> {
    principal.require(READ_SCOPE)?;
    let run: RunId = path_id(&run, "run")?;
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    runs_read::get(&mut t, run, query.environment.unwrap_or(state.cfg.mode)).await?;
    let (display_id, body) = receipts::export(&mut t, run)
        .await?
        .ok_or_else(no_receipt)?;
    let disposition = format!("attachment; filename=\"{display_id}-receipt.json\"");
    Ok(([(CONTENT_DISPOSITION, disposition)], Json(body)))
}

/// listReceipts
async fn list_receipts(
    State(state): State<AppState>,
    principal: Principal,
    Path(account): Path<String>,
) -> ApiResult<Json<Value>> {
    principal.require(READ_SCOPE)?;
    let account: AccountId = path_id(&account, "account")?;
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    let items = summary::receipts_list(&mut t, account).await?;
    Ok(Json(json!({ "items": items })))
}

/// getTradeReceipt
async fn get_trade_receipt(
    State(state): State<AppState>,
    principal: Principal,
    Path(trade): Path<String>,
    Query(query): Query<RevisionQuery>,
) -> ApiResult<Json<Value>> {
    principal.require(READ_SCOPE)?;
    let trade: TradeId = path_id(&trade, "trade")?;
    let wanted = revision(query.revision.as_deref())?;
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    let body = receipts::by_trade(&mut t, trade, wanted)
        .await?
        .ok_or_else(no_receipt)?;
    // the receipt names its run: the run must belong to the book asked for (404 otherwise)
    let run_id = body
        .get("run_id")
        .and_then(Value::as_str)
        .ok_or_else(no_receipt)?;
    let run: RunId = path_id(run_id, "run")?;
    runs_read::get(&mut t, run, query.environment.unwrap_or(state.cfg.mode)).await?;
    Ok(Json(body))
}

/// getPerformance
async fn get_performance(
    State(state): State<AppState>,
    principal: Principal,
    Path(account): Path<String>,
) -> ApiResult<Json<PerformanceDto>> {
    principal.require(READ_SCOPE)?;
    let account: AccountId = path_id(&account, "account")?;
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    Ok(Json(summary::performance(&mut t, account).await?))
}

/// getOutcomes (G1, Rust design §17): win rate with breakevens in the denominator, its one-sided
/// 95% lower bound, eligible opportunities, fill and abstention rates. Report only.
async fn get_outcomes(
    State(state): State<AppState>,
    principal: Principal,
    Path(account): Path<String>,
) -> ApiResult<Json<OutcomeReportDto>> {
    principal.require(READ_SCOPE)?;
    let account: AccountId = path_id(&account, "account")?;
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    Ok(Json(summary::outcomes(&mut t, account).await?))
}

/// getAttention (Ennead_8 A §4.6): what needs the user now, computed by the server. Scope
/// performance:read, like the other account reads of this tag.
async fn get_attention(
    State(state): State<AppState>,
    principal: Principal,
    Path(account): Path<String>,
) -> ApiResult<Json<AttentionDto>> {
    principal.require(READ_SCOPE)?;
    let account: AccountId = path_id(&account, "account")?;
    let mut t = tx::scoped_snapshot(&state.pool, principal.tenant).await?;
    Ok(Json(attention::get(&mut t, account).await?))
}
