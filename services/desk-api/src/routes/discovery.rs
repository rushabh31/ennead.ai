//! Real desk 6.1, 7.1, 7.2 (package E owns this file; stubs by P0).
//!
//! Scopes (P0, read from `market.rs` and `mandates.rs`): `putDiscovery` takes `connection:write`, as
//! `putMarketUniverse`, plus `live:unlock` for a live connection, and saving a live connection's
//! policy re-locks (`live_access::relock_for_connection(.., "discovery")`). `putMandateDiscovery`
//! takes `mandate:write`, as mandate edits; a live mandate re-locks through its connection.
//! `getDiscovery` takes `connection:read`. The proposals route is service-token only and returns
//! nothing a research worker could learn the list's effect from.
//!
//! No handler computes money: policy and scan values pass through as storage `Decimal`s.
use crate::extract::{ApiJson, Principal, ServicePrincipal};
use crate::platform::add_previews;
use crate::routes::live_access::LIVE_SCOPE;
use crate::{ApiResult, AppState};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use domain::enums::Environment;
use domain::error::{ApiError, ErrorCode};
use domain::ids::{AccountId, ConnectionId, MandateId};
use futures::FutureExt;
use market::discovery::{DiscoveryPolicy, MAX_WATCH_CEILING};
use market::universe::is_venue_symbol;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{json, Value};
use storage::discovery as disc;
use storage::{connections, tx, StorageError};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/accounts/{accountId}/desk-status", get(get_desk_status))
        .route(
            "/v1/connections/{connectionId}/discovery",
            get(get_discovery).put(put_discovery),
        )
        .route(
            "/v1/mandates/{mandateId}/discovery",
            put(put_mandate_discovery),
        )
        .route(
            "/internal/v1/discovery/proposals",
            post(post_discovery_proposals),
        )
}

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::Validation, message)
}

/// The book the status is for (as `runs_read.rs`); absent, the API process mode.
#[derive(Deserialize)]
struct BookQuery {
    environment: Option<Environment>,
}

/// getDeskStatus. The account must be the tenant's and of the requested book (404 otherwise;
/// `desk_status::read` decides both under RLS).
async fn get_desk_status(
    State(state): State<AppState>,
    principal: Principal,
    Path(account): Path<AccountId>,
    Query(book): Query<BookQuery>,
) -> ApiResult<Json<Value>> {
    principal.require("research:read")?;
    let env = book.environment.unwrap_or(state.cfg.mode);
    let mut t = tx::scoped_read(&state.pool, principal.tenant).await?;
    let status = storage::desk_status::read(
        &mut t,
        account,
        env,
        state.clock.now(),
        state.cfg.live_trading,
    )
    .await?;
    t.commit().await.map_err(StorageError::from)?;
    Ok(Json(json!(status)))
}

async fn discovery_body(
    t: &mut tx::Tx<'_>,
    connection: ConnectionId,
) -> Result<Value, StorageError> {
    let (policy, revision) = disc::policy(t, connection).await?;
    let scan = disc::latest_scan(t, connection).await?;
    Ok(json!({
        "connection_id": connection,
        "policy": policy,
        "revision": revision,
        "scan": scan,
    }))
}

/// getDiscovery
async fn get_discovery(
    State(state): State<AppState>,
    principal: Principal,
    Path(connection): Path<ConnectionId>,
) -> ApiResult<Json<Value>> {
    principal.require("connection:read")?;
    let mut t = tx::scoped_read(&state.pool, principal.tenant).await?;
    connections::get(&mut t, connection).await?;
    let body = discovery_body(&mut t, connection).await?;
    t.commit().await.map_err(StorageError::from)?;
    Ok(Json(body))
}

/// The contract's bounds (`DiscoveryPolicy`): checked here so a bad body is a 422 even before the
/// storage layer sees it.
fn validate_policy(p: &DiscoveryPolicy) -> Result<(), ApiError> {
    if !(1..=MAX_WATCH_CEILING).contains(&p.max_watch) {
        return Err(invalid(format!(
            "max_watch must be between 1 and {MAX_WATCH_CEILING}."
        )));
    }
    if p.max_new_per_day > MAX_WATCH_CEILING {
        return Err(invalid(format!(
            "max_new_per_day must be between 0 and {MAX_WATCH_CEILING}."
        )));
    }
    if [p.min_price, p.min_dollar_volume, p.max_spread_bp]
        .iter()
        .any(|d| *d < Decimal::ZERO)
    {
        return Err(invalid(
            "min_price, min_dollar_volume and max_spread_bp cannot be negative.",
        ));
    }
    for (name, list) in [("pins", &p.pins), ("excludes", &p.excludes)] {
        if list.len() > 100 {
            return Err(invalid(format!("{name} holds at most 100 symbols.")));
        }
        if let Some(bad) = list.iter().find(|s| !is_venue_symbol(s)) {
            return Err(invalid(format!(
                "{name}: {bad:?} is not an upper-case venue symbol."
            )));
        }
    }
    Ok(())
}

/// putDiscovery
async fn put_discovery(
    State(state): State<AppState>,
    principal: Principal,
    Path(connection): Path<ConnectionId>,
    ApiJson(policy): ApiJson<DiscoveryPolicy>,
) -> ApiResult<Json<Value>> {
    principal.require("connection:write")?;
    validate_policy(&policy)?;
    let (tenant, user) = (principal.tenant, principal.user);
    let may_change_live = principal.require(LIVE_SCOPE).is_ok();
    let body = tx::with_retry(&state.pool, tenant, move |t| {
        let policy = policy.clone();
        async move {
            let env = connections::get(t, connection).await?.environment;
            // A live connection's discovery policy is a live term (5.7), as its universe.
            if env == Environment::Live && !may_change_live {
                return Err(StorageError::Api(ApiError::new(
                    ErrorCode::Forbidden,
                    "The live connection's discovery rules need the live:unlock scope.",
                )));
            }
            let (_, before) = disc::policy(t, connection).await?;
            // `save_policy` writes the activity row (with the actor) when the rules changed.
            let revision = disc::save_policy(t, tenant, connection, &policy, user).await?;
            if revision == before {
                // The same rules again: nothing changed, so no re-lock.
                return discovery_body(t, connection).await;
            }
            // Locks an unlocked live account whose live-access connection this is; a no-op for
            // any other connection. It never unlocks or widens.
            storage::live_access::relock_for_connection(t, tenant, user, connection, "discovery")
                .await?;
            discovery_body(t, connection).await
        }
        .boxed()
    })
    .await?;
    Ok(Json(body))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct FollowInput {
    follow_discovery: bool,
}

/// putMandateDiscovery. Answers the mandate (`Mandate`) with `follow_discovery`.
async fn put_mandate_discovery(
    State(state): State<AppState>,
    principal: Principal,
    Path(mandate): Path<MandateId>,
    ApiJson(input): ApiJson<FollowInput>,
) -> ApiResult<Json<Value>> {
    principal.require("mandate:write")?;
    let (tenant, user) = (principal.tenant, principal.user);
    let follow = input.follow_discovery;
    let now = state.clock.now();
    let dto = tx::with_retry(&state.pool, tenant, move |t| {
        async move {
            let m = storage::mandates::get(t, mandate).await?;
            disc::set_follow(t, tenant, mandate, follow, user).await?;
            let what = if follow {
                "Trades the crew's shortlist"
            } else {
                "Stopped trading the crew's shortlist"
            };
            storage::activity::log(
                t,
                tenant,
                "Risk",
                &format!("{} · {what}", m.name),
                now,
                Some(m.environment),
            )
            .await?;
            if m.environment == Environment::Live {
                // The live book's connections; `relock_for_connection` locks only through the one
                // live access chose, so calling it for each is exact.
                for c in connections::list_in(t, Environment::Live).await? {
                    storage::live_access::relock_for_connection(
                        t,
                        tenant,
                        user,
                        c.connection_id,
                        "discovery",
                    )
                    .await?;
                }
            }
            storage::mandates::get(t, mandate).await
        }
        .boxed()
    })
    .await?;
    let mut dto = dto;
    add_previews(&state, std::slice::from_mut(&mut dto)).await?;
    Ok(Json(json!(dto)))
}

/// `getLatestOpportunities` from the newest discovery scan of the account's connections (design
/// 6.1): the `Opportunities` shape with `source: "discovery"`, or None when no scan exists. The
/// scan is found by account, so one that added no symbol to the universe still counts.
pub(crate) async fn latest_opportunities(
    t: &mut tx::Tx<'_>,
    account: AccountId,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<Option<Value>, StorageError> {
    let newest = disc::latest_scan_for_account(t, account).await?;
    let Some(scan) = newest else {
        return Ok(None);
    };
    let mut items = Vec::new();
    for c in disc::candidates(t, scan.scan_id).await? {
        let pairs = match c.calibration_id {
            Some(best) => disc::symbol_pairs(t, &c.symbol, Some(best), now).await?,
            None => Vec::new(),
        };
        items.push(candidate(c, &pairs));
    }
    let at = storage::research::timestamp(scan.finished_at);
    Ok(Some(json!({
        "run_id": null,
        "display_id": null,
        "as_of": at,
        "items": items,
        "last_evaluation_at": at,
        "next_trigger": null,
        "source": "discovery",
    })))
}

/// `(strategy label, version number)` of a strategy version id; empty and 0 for none.
fn label_of(version: &str) -> (String, u32) {
    if version.is_empty() {
        return (String::new(), 0);
    }
    let v = version
        .rsplit_once('@')
        .and_then(|(_, n)| n.parse::<u32>().ok())
        .unwrap_or(0);
    let strategy = domain::policy::display_label_for_id(version)
        .map(str::to_string)
        .unwrap_or_else(|| version.split('@').next().unwrap_or_default().to_string());
    (strategy, v)
}

/// One discovery row as a contract `Candidate`, with every calibrated pair of its symbol. Values
/// are the stored Decimals as strings. An uncalibrated symbol names no strategy.
fn candidate(c: disc::CandidateRow, pairs: &[storage::calibration::CalibrationRow]) -> Value {
    let version = c.strategy_version_id.clone().unwrap_or_default();
    let (strategy, v) = label_of(&version);
    let s = |d: Option<Decimal>| d.map(|d| d.to_string());
    let eligible = c.state == "eligible";
    let state = if eligible { "Eligible" } else { "Skipped" };
    let reason = if eligible {
        None
    } else {
        c.reason_code.clone()
    };
    let why = why(reason.as_deref(), c.calibration_id.is_some());
    let pairs: Vec<Value> = pairs
        .iter()
        .map(|p| {
            let score = p.score_bp();
            let edge = p.model_support && score.is_some_and(|s| s > Decimal::ZERO);
            // The rank's own codes (market::discovery::rank): an edge is skipped only for the
            // item's reason (a cap); no support names its first reason; else no positive score.
            let code = if edge {
                reason.clone()
            } else if !p.model_support {
                Some(
                    p.support_reasons
                        .first()
                        .cloned()
                        .unwrap_or_else(|| "NO_MODEL_SUPPORT".into()),
                )
            } else {
                Some("NO_POSITIVE_SCORE".into())
            };
            let (label, _) = label_of(&p.strategy_version_id);
            json!({
                "strategy_version": p.strategy_version_id, "strategy": label,
                "score": s(score), "state": if code.is_none() { "Eligible" } else { "Skipped" },
                "rejection_code": code, "edge": s(p.lower_bound), "tail": s(p.es95),
                "note": code.as_deref().map(|r| self::why(Some(r), true)),
            })
        })
        .collect();
    let valid_until = c.valid_until.map(|u| {
        let local = u.with_timezone(&domain::live::us_eastern_offset(u.date_naive()));
        format!("Until {}", local.format("%b %-d"))
    });
    json!({
        "instrument_id": c.symbol,
        "sym": c.symbol,
        "name": c.name.clone().unwrap_or_else(|| c.symbol.clone()),
        "strategy": strategy,
        "strategy_version": version,
        "v": v,
        "score": s(c.score_bp),
        "edge": s(c.lower_bound),
        "tail": s(c.es95),
        "ev_net": s(c.ev_net),
        "state": state,
        "why": why,
        "rejection_code": reason,
        "reason_code": reason,
        "candidate_rank": c.rank,
        "valid_until": valid_until,
        "pairs": pairs,
    })
}

/// The server sentence for a discovery item (6.1 "why").
fn why(reason: Option<&str>, calibrated: bool) -> String {
    match reason {
        None => "Calibrated on its own history: the expected edge after costs cleared the bar.",
        Some("EXCLUDED_BY_OWNER") => "You excluded this symbol.",
        Some("NOT_TRADABLE") => "The venue does not list it as tradable.",
        Some("NO_DATA") => "No recent market data for it.",
        Some("PRICE_BELOW_MIN") => "Its price is below your minimum.",
        Some("ILLIQUID") => "Its dollar volume is below your minimum.",
        Some("SPREAD_WIDE") => "Its spread is wider than your maximum.",
        Some("OVER_CAP") => "Ranked below the watchlist limit.",
        Some("NEW_SYMBOL_CAP") => "Today's limit of new symbols to backfill was reached.",
        Some("NOT_CALIBRATED") => "Not calibrated yet.",
        Some(_) if calibrated => "Calibrated, but no strategy showed an edge after costs.",
        Some(_) => "Did not pass the scan.",
    }
    .to_string()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProposalsInput {
    connection_id: ConnectionId,
    symbols: Vec<String>,
    reason_code: String,
}

/// postDiscoveryProposals (internal, service token).
async fn post_discovery_proposals(
    State(state): State<AppState>,
    service: ServicePrincipal,
    ApiJson(input): ApiJson<ProposalsInput>,
) -> ApiResult<StatusCode> {
    if input.symbols.is_empty() || input.symbols.len() > 10 {
        return Err(invalid("symbols holds 1 to 10 venue symbols.").into());
    }
    if let Some(bad) = input.symbols.iter().find(|s| !is_venue_symbol(s)) {
        return Err(invalid(format!("{bad:?} is not an upper-case venue symbol.")).into());
    }
    if !["news", "sector", "earnings", "other"].contains(&input.reason_code.as_str()) {
        return Err(invalid("reason_code must be news, sector, earnings or other.").into());
    }
    // The session the next scan is for: the New York date of the current or next close.
    let close = domain::live::session_close_after(state.clock.now());
    let session_date = close
        .with_timezone(&domain::live::us_eastern_offset(close.date_naive()))
        .date_naive();
    let tenant = service.tenant;
    tx::with_retry(&state.pool, tenant, move |t| {
        let input = input.clone();
        async move {
            // An unknown connection is a bad input here (the contract answers 204 or 422 only).
            let connection =
                connections::get(t, input.connection_id)
                    .await
                    .map_err(|e| match e {
                        StorageError::NotFound(_) => {
                            StorageError::Api(invalid("Unknown connection."))
                        }
                        other => other,
                    })?;
            // Proposals feed paper discovery only: a live universe never takes an agent's pick.
            if connection.environment != Environment::Paper {
                return Err(StorageError::Api(invalid(
                    "Proposals are for paper connections only.",
                )));
            }
            disc::record_proposals(
                t,
                input.connection_id,
                session_date,
                &input.symbols,
                &input.reason_code,
            )
            .await
        }
        .boxed()
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
