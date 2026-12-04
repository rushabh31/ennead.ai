//! Selection funnel and missed opportunities (Rust design §5, 3B; plan 2026-12-04, built by API1).
//! Read only, tenant-scoped and cursor-paged.
use crate::extract::Principal;
use crate::platform::page_limit;
use crate::{ApiResult, AppState};
use axum::extract::{Path, Query, State};
use axum::routing::get;
use axum::{Json, Router};
use chrono::NaiveDate;
use domain::ids::AccountId;
use serde::Deserialize;
use storage::funnel::{self, FunnelPage, FunnelQuery};
use storage::missed::{self, MissedPage};
use storage::tx;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/accounts/{accountId}/selection-funnel",
            get(list_selection_funnel),
        )
        .route(
            "/v1/accounts/{accountId}/missed-opportunities",
            get(list_missed_opportunities),
        )
}

#[derive(Deserialize)]
struct FunnelParams {
    session_date: Option<NaiveDate>,
    symbol: Option<String>,
    after: Option<i32>,
    cursor: Option<String>,
    limit: Option<i64>,
}

#[derive(Deserialize)]
struct PageParams {
    cursor: Option<String>,
    limit: Option<i64>,
}

/// listSelectionFunnel
async fn list_selection_funnel(
    State(state): State<AppState>,
    principal: Principal,
    Path(account): Path<AccountId>,
    Query(p): Query<FunnelParams>,
) -> ApiResult<Json<FunnelPage>> {
    principal.require("research:read")?;
    let q = FunnelQuery {
        session_date: p.session_date,
        symbol: p.symbol,
        after: p.after,
        cursor: p.cursor,
        limit: Some(page_limit(p.limit)?),
    };
    let mut t = tx::scoped_read(&state.pool, principal.tenant).await?;
    Ok(Json(funnel::page(&mut t, account, &q).await?))
}

/// listMissedOpportunities
async fn list_missed_opportunities(
    State(state): State<AppState>,
    principal: Principal,
    Path(account): Path<AccountId>,
    Query(p): Query<PageParams>,
) -> ApiResult<Json<MissedPage>> {
    principal.require("research:read")?;
    let limit = page_limit(p.limit)?;
    let mut t = tx::scoped_read(&state.pool, principal.tenant).await?;
    Ok(Json(
        missed::page(&mut t, account, p.cursor.as_deref(), limit).await?,
    ))
}
