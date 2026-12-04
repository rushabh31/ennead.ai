//! Owner: BE-MARKET. Starting a Market run: one real symbol from the account's market connection,
//! on the wall clock, inside the open regular session, from fresh ingested data.
//!
//! The snapshot is built from what was ingested and known at `now` (closed bars since the open,
//! the latest quote, fresh de-duplicated vendor news). Each market-only strategy version is
//! checked for eligibility (`strategy::market_run_eligibility_for`) and scored through a
//! `ScoringSource`. The production default (`StoredOrNone`) loads the tenant's stored, usable
//! calibrations for the symbol (`calibration::load_for_run`) and scores from them, pinning each
//! in the snapshot; with none, every pair is `NO_MODEL_SUPPORT` and the run abstains, visibly in
//! its transcript: no score is invented. A test may inject its own `ScoringSource`.
//!
//! A pair that qualifies (from a stored calibration or one a test injects) gets a real proposal,
//! built by the server from the run's own snapshot (`market_proposal`): entry limit from the
//! latest ask, exits resolved from the strategy's `relative_exit`, the same sizing and gates as a
//! fixture run, then the same decision path (`decisions::submit_server_proposal`), including the
//! live gate on a live account. Nothing here loosens a gate: a live entry that the live gate
//! refuses is a rejected decision (`LIVE_DISABLED`) and the run abstains.
use crate::market_proposal::{self, MarketTerms, Selected};
use crate::scoring::{all_unsupported, score_pairs, MarketFacts, ScoringSource, StoredOrNone};
use crate::trace::{self, NewEvent};
use crate::tx::{self, Tx};
use crate::{decisions, market_data as md, research, StorageError};
use chrono::{DateTime, Utc};
use domain::digest::canonical_digest;
use domain::enums::{RoleKey, TapeKind};
use domain::error::{ApiError, ErrorCode};
use domain::events::{EventType, TapeDisplay};
use domain::ids::{MandateId, RunId, TenantId};
use domain::live::RunSource;
use domain::proposal::RunnerUp;
use futures::FutureExt;
use market::news::{cluster_news, resolve_news, NewsEvent, NewsWindow};
use market::session::{session_bars, HoursPolicy, SessionState};
use market::Universe;
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgPool;
use std::path::Path;
use std::sync::Arc;
use strategy::{market_run_eligibility_for, market_signal, StrategyManifest};

#[derive(Debug, Clone)]
pub struct StartMarketRunInput {
    pub mandate_id: MandateId,
    pub symbol: String,
    pub trigger: String,
    pub idempotency_key: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarketRunStart {
    pub run_id: RunId,
    pub display_id: String,
    pub status: String,
    pub reason_code: Option<String>,
    pub reason: Option<String>,
    pub scoring_source: String,
    pub snapshot_id: String,
    pub environment: domain::enums::Environment,
    /// The decision of a qualifying run's proposal.
    #[serde(default)]
    pub decision_id: Option<domain::ids::DecisionId>,
}

fn refused(code: ErrorCode, message: impl Into<String>) -> StorageError {
    StorageError::Api(ApiError::new(code, message))
}

/// A market version is allowed only when the mandate pins that exact version id: a mandate that
/// approved a fixture version has not approved its market sibling.
fn allowed(manifest: &StrategyManifest, mandate_strategies: &[String]) -> bool {
    mandate_strategies.contains(&manifest.strategy_version_id)
}

/// One pair's outcome, for the transcript and the run's reason.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PairOutcome {
    pub strategy_version: String,
    pub score_bp: Option<Decimal>,
    pub code: Option<String>,
}

pub async fn start_market_run(
    pool: &PgPool,
    tenant: TenantId,
    input: StartMarketRunInput,
    strategies_dir: &Path,
    scoring: Arc<dyn ScoringSource>,
    now: DateTime<Utc>,
    live_trading: bool,
) -> Result<MarketRunStart, StorageError> {
    let manifests = Arc::new(
        strategy::load_manifests_for(strategies_dir, RunSource::Market)
            .map_err(|e| refused(ErrorCode::Validation, e.to_string()))?,
    );
    let input = Arc::new(input);
    let started = tx::with_retry(pool, tenant, move |t| {
        let (input, manifests, scoring) = (input.clone(), manifests.clone(), scoring.clone());
        async move {
            start_in_tx(
                t,
                tenant,
                &input,
                &manifests,
                scoring.as_ref(),
                now,
                live_trading,
            )
            .await
        }
        .boxed()
    })
    .await?;
    let Some(decision) = started.decision_id else {
        return Ok(started);
    };
    // A mandate-authorised entry goes through the gated accept (`automatic = true`); a person
    // approves an approval-required one through the API.
    decisions::admit_mandate_authorized(pool, tenant, started.run_id, decision, now, live_trading)
        .await?;
    let mut t = tx::scoped_read(pool, tenant).await?;
    let (status, code, reason): (String, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT status, terminal_reason_code, reason FROM desk.workflow_run
          WHERE tenant_id = desk.current_tenant() AND run_id = $1",
    )
    .bind(started.run_id.as_uuid())
    .fetch_one(&mut *t)
    .await?;
    Ok(MarketRunStart {
        status,
        reason_code: code,
        reason,
        ..started
    })
}

const REQUOTE_PREFIX: &str = "requote:";

/// R3-11: requotes a Market run whose decision expired unapproved. A Market decision lives 60 s
/// on the wall clock and its quote is never reused: the requote is a new Market run on the same
/// mandate and symbol, started through the same path as any Market run (fresh snapshot from the
/// newest ingested observations, session, freshness, executable quote, warmup, features,
/// signal, scoring, sizing, the live gate), so it gets a new snapshot and a new decision. Its
/// `run.created` payload names the original (`requote_of`) and its trigger is
/// `requote:<original run id>`, so one original is requoted at most once.
///
/// Refused (409) unless `run` is a Market run of this tenant whose newest decision is expired,
/// or pending past its expiry, and which never sent an entry. Entry point for
/// `POST /v1/runs/{runId}/requote` (route to add) and the web app's "Requote" action.
#[allow(clippy::too_many_arguments)]
pub async fn requote_market_run(
    pool: &PgPool,
    tenant: TenantId,
    run: RunId,
    idempotency_key: String,
    strategies_dir: &Path,
    scoring: Arc<dyn ScoringSource>,
    now: DateTime<Utc>,
    live_trading: bool,
) -> Result<MarketRunStart, StorageError> {
    let mut t = tx::scoped_read(pool, tenant).await?;
    type Original = (
        Option<String>,
        Option<String>,
        uuid::Uuid,
        Option<String>,
        Option<DateTime<Utc>>,
        bool,
    );
    let original: Option<Original> = sqlx::query_as(
        "SELECT r.run_source, r.market_symbol, r.mandate_id,
                (SELECT d.status FROM desk.decision d
                  WHERE d.tenant_id = r.tenant_id AND d.run_id = r.run_id
                  ORDER BY (d.status = 'superseded'), d.created_at DESC, d.decision_id LIMIT 1),
                (SELECT d.expires_at FROM desk.decision d
                  WHERE d.tenant_id = r.tenant_id AND d.run_id = r.run_id
                  ORDER BY (d.status = 'superseded'), d.created_at DESC, d.decision_id LIMIT 1),
                EXISTS (SELECT 1 FROM desk.order_intent i
                         WHERE i.tenant_id = r.tenant_id AND i.run_id = r.run_id
                           AND i.kind = 'entry')
           FROM desk.workflow_run r
          WHERE r.tenant_id = desk.current_tenant() AND r.run_id = $1",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut *t)
    .await?;
    t.commit().await?;
    let (source, symbol, mandate, status, expires, entered) =
        original.ok_or(StorageError::NotFound("run"))?;
    let conflict = |m: &str| refused(ErrorCode::Conflict, m.to_string());
    if source.as_deref() != Some("market") {
        return Err(conflict("Only a Market run is requoted here."));
    }
    let symbol = symbol.ok_or_else(|| conflict("The Market run has no symbol."))?;
    if entered {
        return Err(conflict("This Market run already sent an entry."));
    }
    let expired = match (status.as_deref(), expires) {
        (Some("expired"), _) => true,
        (Some("pending_approval"), Some(at)) => at <= now,
        _ => false,
    };
    if !expired {
        return Err(conflict(
            "Only a Market run whose decision expired unapproved can be requoted.",
        ));
    }
    start_market_run(
        pool,
        tenant,
        StartMarketRunInput {
            mandate_id: MandateId::from_uuid(mandate),
            symbol,
            trigger: format!("{REQUOTE_PREFIX}{run}"),
            idempotency_key,
        },
        strategies_dir,
        scoring,
        now,
        live_trading,
    )
    .await
}

/// The run already started under `key`. A key used with a different request (another mandate,
/// symbol or trigger, or a fixture start) is an idempotency conflict, never a silent replay.
async fn existing(
    tx: &mut Tx<'_>,
    key: &str,
    hash: &str,
) -> Result<Option<MarketRunStart>, StorageError> {
    type Prior = (
        uuid::Uuid,
        String,
        String,
        Option<String>,
        Option<String>,
        String,
        String,
        String,
    );
    let row: Option<Prior> = sqlx::query_as(
        "SELECT run_id, display_id, status, terminal_reason_code, reason, environment::text,
                run_source, request_hash
           FROM desk.workflow_run
          WHERE tenant_id = desk.current_tenant() AND idempotency_key = $1",
    )
    .bind(key)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((id, display_id, status, code, reason, env, source, stored)) = row else {
        return Ok(None);
    };
    if source != "market" || stored != hash {
        return Err(refused(
            ErrorCode::IdempotencyConflict,
            "Idempotency-Key was already used with a different request.",
        ));
    }
    // The run's decision, so that a replay re-admits a mandate-authorised entry whose first
    // call ended before admission (admission is idempotent per decision; R3-12).
    let decision: Option<uuid::Uuid> = sqlx::query_scalar(
        "SELECT decision_id FROM desk.decision
          WHERE tenant_id = desk.current_tenant() AND run_id = $1
          ORDER BY (status = 'superseded'), created_at DESC, decision_id LIMIT 1",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(Some(MarketRunStart {
        run_id: RunId::from_uuid(id),
        snapshot_id: format!("market:{id}"),
        display_id,
        status,
        reason_code: code,
        reason,
        scoring_source: String::new(),
        environment: env.parse()?,
        decision_id: decision.map(domain::ids::DecisionId::from_uuid),
    }))
}

/// The request's own digest (not the snapshot's), the idempotency hash of a market start.
fn request_hash(input: &StartMarketRunInput) -> String {
    canonical_digest(&json!({
        "run_source": "market",
        "mandate_id": input.mandate_id,
        "symbol": input.symbol,
        "trigger": input.trigger,
    }))
}

/// Everything a Market run's start decides before it writes: shared by `start_in_tx` and the
/// read-only `would_qualify`, so the scan evaluates exactly what a start would.
struct Evaluation {
    mandate: research::MandateState,
    account: domain::ids::AccountId,
    connection: domain::ids::ConnectionId,
    open: market::session::TradingSession,
    quote: market::source::MarketQuote,
    bars: Vec<market::Bar>,
    events: Vec<NewsEvent>,
    outcomes: Vec<PairOutcome>,
    selected: Option<Selected>,
    qualified: bool,
    code: String,
    reason: String,
    /// The label of the source that scored (stored calibrations or the fallback).
    label: String,
    /// The stored calibrations that scored this run, when any were loaded.
    stored: Option<crate::calibration::StoredCalibration>,
    /// Finding edge 7 (X-1): the pair was selected by the paper-only exploration lane, without
    /// model support.
    exploration: bool,
    /// Overnight-paper design 4: the stored daily bars of the symbol through the prior session
    /// (empty when no allowed version holds overnight).
    daily: Vec<market::Bar>,
    /// S1: what the funnel row records (features, spread, quote age; Decimals as strings).
    inputs: serde_json::Value,
}

/// Overnight-paper design 4: the entry window, in whole minutes after the regular open.
pub const OVERNIGHT_ENTRY_WINDOW_MIN: (i64, i64) = (2, 15);

/// Whether `m` may hold overnight (overnight-paper design 3). Either field counts (fail closed;
/// manifest load requires both).
pub fn holds_overnight(m: &StrategyManifest) -> bool {
    m.session_rules.hold_overnight || overnight_sessions(m).is_some()
}

fn overnight_sessions(m: &StrategyManifest) -> Option<u32> {
    m.relative_exit
        .as_ref()
        .and_then(|r| r.time_stop_after_entry_sessions)
}

/// The engine's feature set for a daily signal (as `calibration::daily::backtest` builds it):
/// warmup from the bars, and `peer_rank` on the last day when the version depends on it.
fn daily_features(
    m: &StrategyManifest,
    symbol: &str,
    days: &[market::Bar],
    peers: &[(String, Vec<market::Bar>)],
) -> features::FeatureSet {
    use strategy::signals::relative_strength::{peer_rank_feature, PEER_RANK};
    let mut values = Vec::new();
    // #9: the volatility stop, as `calibration::daily::backtest` builds it.
    if let Some(v) = strategy::manifest::atr_stop_offset_bp(m, days) {
        values.push(features::FeatureValue {
            computation_id: "market-daily".into(),
            name: strategy::manifest::ATR_STOP_FEATURE.into(),
            value: v,
            unit: "bp".into(),
        });
    }
    if let Some(last) = days.last() {
        if m.feature_dependencies.iter().any(|f| f == PEER_RANK) {
            let peers: Vec<(&str, &[market::Bar])> = peers
                .iter()
                .map(|(s, b)| (s.as_str(), b.as_slice()))
                .collect();
            if let Some(v) = peer_rank_feature(m, symbol, &peers, last.start.date_naive()) {
                values.push(features::FeatureValue {
                    computation_id: "market-daily".into(),
                    name: PEER_RANK.into(),
                    value: v,
                    unit: "rank".into(),
                });
            }
        }
    }
    features::FeatureSet {
        snapshot_id: "market-daily".into(),
        instrument_id: symbol.to_string(),
        window_end: days.last().map_or(DateTime::<Utc>::MIN_UTC, |b| {
            b.start + chrono::Duration::days(1)
        }),
        lookback_bars: u32::try_from(days.len()).unwrap_or(u32::MAX),
        warmup_ok: true,
        quality_flags: Vec::new(),
        values,
    }
}

/// The gap `g` of an overnight entry from its stored daily bars (design 7); `None` when it cannot
/// be measured (fewer than 250 sessions, a bad price), so the proposal is unpriced.
fn daily_gap(days: &[market::Bar]) -> Option<Decimal> {
    let days: Vec<risk::gap::GapDay> = days
        .iter()
        .map(|b| risk::gap::GapDay {
            open: b.open,
            close: b.close,
        })
        .collect();
    risk::gap::gap_fraction(&days).ok()
}

/// The news stamps of one symbol, built exactly like the calibration job's
/// (`account-worker::calibrate::news_stamps`, finding edge 4.1): items clustered so one story
/// counts once, each cluster usable from its first item's `published_at + delay_secs` rounded up
/// to a bar close (never `received_at`), `cluster_size` counting only the items usable by that
/// instant, sorted by `(usable_at, venue_id)`. Alpaca news history was never exercised against
/// the real service.
pub fn news_stamps(
    items: &[market::NewsItem],
    symbol: &str,
    now: DateTime<Utc>,
    delay_secs: u32,
) -> Result<Vec<features::context::NewsStamp>, StorageError> {
    use features::context::{usable_at, NewsStamp};
    let universe = Universe::new([symbol])
        .map_err(|e| refused(ErrorCode::Validation, format!("news for {symbol}: {e}")))?;
    // Every item passed counts, however old: freshness is judged per bar by the features.
    let window = NewsWindow {
        freshness_secs: 100 * 366 * 86_400,
        ..NewsWindow::default()
    };
    let mut stamps: Vec<NewsStamp> = cluster_news(items, &universe, now, window)
        .into_iter()
        .map(|c| {
            let at = usable_at(c.items[0].published_at, delay_secs);
            NewsStamp {
                usable_at: at,
                venue_id: c.items[0].venue_id.clone(),
                cluster_size: c
                    .items
                    .iter()
                    .filter(|i| usable_at(i.published_at, delay_secs) <= at)
                    .count() as u32,
            }
        })
        .collect();
    stamps.sort_by(|a, b| (a.usable_at, &a.venue_id).cmp(&(b.usable_at, &b.venue_id)));
    Ok(stamps)
}

/// What a Market run knows besides today's bars (finding edge 4.3), from stored rows: the last
/// close of the calendar session right before `open` (none when that session has no bars; never
/// an older session) and the symbol's news stamps known by `now`.
pub async fn context_inputs(
    tx: &mut Tx<'_>,
    connection: domain::ids::ConnectionId,
    symbol: &str,
    open: &market::session::TradingSession,
    now: DateTime<Utc>,
) -> Result<(Option<Decimal>, Vec<features::context::NewsStamp>), StorageError> {
    let prior = md::sessions_between(
        tx,
        connection,
        open.date - chrono::Duration::days(10),
        open.date - chrono::Duration::days(1),
    )
    .await?
    .pop();
    let prev_close = match prior {
        Some(p) => {
            let stored = md::bars_between(tx, connection, symbol, p.open_at, p.close_at).await?;
            // A malformed stored bar leaves the feature out, so the signal abstains.
            session_bars(&stored, symbol, &p, now)
                .ok()
                .and_then(|b| b.last().map(|b| b.close))
        }
        None => None,
    };
    // shortcut: clustering sees one day of items, not the calibration's whole window; a story's
    // anchor can differ only if a chain of similar headlines spans the day edge, which is far
    // older than the 30 minutes `news_age_min` reads.
    let items = md::news_between(tx, connection, now - chrono::Duration::days(1), now, now).await?;
    let news = news_stamps(
        &items,
        symbol,
        now,
        features::context::NEWS_USABLE_DELAY_SECS,
    )?;
    Ok((prev_close, news))
}

async fn evaluate(
    tx: &mut Tx<'_>,
    mandate_id: MandateId,
    symbol: &str,
    manifests: &[StrategyManifest],
    scoring: &dyn ScoringSource,
    now: DateTime<Utc>,
    explore: bool,
) -> Result<Evaluation, StorageError> {
    let mandate = research::mandate_state(tx, mandate_id, None, None).await?;
    let account = mandate.account_id;
    // A Market run trades a real symbol: never on the fixture simulator. (A live account routes to
    // Alpaca live or nowhere; the live gate decides whether anything may be sent.)
    let gateway =
        match crate::connections::gateway_for_account(tx, account, mandate.environment).await {
            Ok(domain::enums::GatewayKind::Simulator) => {
                return Err(refused(
                    ErrorCode::PolicyRejected,
                    "Market runs need the account to route orders to Alpaca, not the simulator.",
                ))
            }
            Ok(g) => Some(g),
            Err(StorageError::Api(e)) if e.code == ErrorCode::LiveDisabled => None,
            Err(e) => return Err(e),
        };
    let Some((connection, _)) = md::symbol_connection(tx, account, symbol).await? else {
        return Err(refused(
            ErrorCode::Validation,
            format!("{symbol} is not in the market universe of the account's Alpaca connection."),
        ));
    };
    // R-E 2: the mandate's own `allowed_symbols` bound a Market run, as they bound the fixture
    // screen. Fail closed: a symbol the list does not name is refused, so a mandate that still
    // carries the fixture default list (KITE, ORLN, VLTA, MRDN) trades no real symbol until the
    // user edits the list. Real desk 5.6: a mandate that follows discovery also trades the
    // connection's eligible, unexpired shortlist (an exploration-lane mandate also its calibrated
    // no-edge rows; a standard run on one still abstains); excludes win (`discovery::mandate_symbols`).
    let tradable = crate::discovery::mandate_symbols(tx, mandate_id, now).await?;
    if !tradable.iter().any(|s| s == symbol) {
        return Err(refused(
            ErrorCode::PolicyRejected,
            format!("NOT_IN_UNIVERSE: {symbol} is not in the mandate's allowed symbols."),
        ));
    }
    let session = md::session_state(tx, account, symbol, now).await?;
    let SessionState::Open { session: open } = session else {
        return Err(refused(
            ErrorCode::PolicyRejected,
            format!(
                "Market runs start only inside the regular session ({}).",
                session.code()
            ),
        ));
    };
    let fresh = md::staleness(tx, account, symbol, now).await?;
    if fresh.blocks_entry() {
        return Err(refused(
            ErrorCode::PolicyRejected,
            format!("No fresh market data for {symbol} ({}).", fresh.code()),
        ));
    }
    let quote = md::latest_quote(tx, account, symbol)
        .await?
        .ok_or_else(|| refused(ErrorCode::PolicyRejected, "No quote has been ingested."))?;
    let stored_bars = md::bars_between(tx, connection, symbol, open.open_at, now).await?;
    let bars = session_bars(&stored_bars, symbol, &open, now)
        .map_err(|e| refused(ErrorCode::Validation, e.to_string()))?;
    let universe: Universe = md::universe(tx, connection).await?;
    let window = NewsWindow::default();
    let from = now - chrono::Duration::seconds(window.freshness_secs);
    let items = md::news_between(tx, connection, from, now, now).await?;
    let events: Vec<NewsEvent> = resolve_news(&cluster_news(&items, &universe, now, window))
        .into_iter()
        .filter(|e| e.symbol == symbol)
        .collect();

    // Eligibility, then the scoring source, per market version the mandate allows.
    let spread_bp = market::spread_bp(quote.bid, quote.ask);
    let facts = MarketFacts {
        instrument_id: symbol.to_string(),
        spread_bp,
        max_spread_bp: mandate.policy.max_spread_bp,
        executable_quote: quote.is_usable(),
    };
    // Features from the run's own closed session bars and quote (R3-5): a version enters only
    // when its warmup, feature dependencies and own signal agree, before any score is asked.
    let feature_quote = market::Quote {
        instrument_id: symbol.to_string(),
        bid: quote.bid,
        ask: quote.ask,
        bid_size: quote.bid_size.trunc().to_i64().unwrap_or(0),
        ask_size: quote.ask_size.trunc().to_i64().unwrap_or(0),
        // The staleness check above already accepted this quote, including a venue clock up to
        // MAX_FUTURE_SKEW_MS ahead of ours; the features must see it too, not drop it as future.
        observed_at: quote.venue_ts.min(now),
        age_ms: (now - quote.venue_ts).num_milliseconds().max(0),
    };
    let mut feature_set = features::compute_from_bars(
        &format!("market:{symbol}:{}", open.date),
        symbol,
        &bars,
        Some(&feature_quote),
        now,
    );
    // Finding edge 4.3 (live parity): the same context features the calibration engine computes,
    // or a strategy that needs them would calibrate and then abstain live.
    if let Ok(f) = &mut feature_set {
        let (prev_close, news) = context_inputs(tx, connection, symbol, &open, now).await?;
        let ctx = features::context::DayContext {
            prev_close,
            news: &news,
        };
        features::context::add_context(f, &bars, &ctx, now);
    }
    // A version id whose stored reference row has another digest than its file is two
    // different strategies under one name: never traded (R3-12).
    let stored_digests: Vec<(String, String)> = sqlx::query_as(
        "SELECT strategy_version_id, content_digest FROM desk.strategy_version
          WHERE strategy_version_id = ANY($1)",
    )
    .bind(&mandate.strategies)
    .fetch_all(&mut **tx)
    .await?;
    let diverged = |m: &StrategyManifest| {
        stored_digests
            .iter()
            .any(|(id, digest)| *id == m.strategy_version_id && *digest != m.content_digest)
    };
    // Overnight-paper design 4/6/10: what an overnight version needs besides its signal, refused
    // per pair (first match): a paper account, the mandate's consent, a venue that rests a native
    // `gtc` stop, the entry window after the open. Then its signal reads stored daily bars through
    // the prior session only. Alpaca paper overnight and `gtc` stops were never exercised against
    // the real service.
    let wants_daily = manifests
        .iter()
        .any(|m| allowed(m, &mandate.strategies) && holds_overnight(m));
    let mut daily = Vec::new();
    let mut peers: Vec<(String, Vec<market::Bar>)> = Vec::new();
    let mut prior_session = None;
    if wants_daily {
        let feed = brokers::alpaca_daily::FEED;
        prior_session = md::sessions_between(
            tx,
            connection,
            open.date - chrono::Duration::days(14),
            open.date - chrono::Duration::days(1),
        )
        .await?
        .last()
        .map(|s| s.date);
        if let Some(prior) = prior_session {
            // All stored history: the gap is the worst drop of every stored night (design 7), and
            // the signal sees the whole series as the daily engine does.
            let from = chrono::NaiveDate::from_ymd_opt(1900, 1, 1).unwrap_or(prior);
            daily = crate::daily_bars::between(tx, connection, symbol, feed, from, prior).await?;
            let wants_rank = manifests.iter().any(|m| {
                allowed(m, &mandate.strategies)
                    && holds_overnight(m)
                    && m.feature_dependencies
                        .iter()
                        .any(|f| f == strategy::signals::relative_strength::PEER_RANK)
            });
            if wants_rank {
                for peer in strategy::signals::relative_strength::PEER_GROUP {
                    let bars =
                        crate::daily_bars::between(tx, connection, peer, feed, from, prior).await?;
                    peers.push((peer.to_string(), bars));
                }
            }
        }
    }
    let daily_ok =
        prior_session.is_some() && daily.last().map(|b| b.start.date_naive()) == prior_session;
    let venue_holds = gateway.is_some_and(|g| {
        decisions::venue_holds_overnight(&brokers::capabilities_for(g, mandate.environment))
    });
    let since_open = (now - open.open_at).num_minutes();
    let overnight_refusal = || -> Option<&'static str> {
        if mandate.environment != domain::enums::Environment::Paper {
            Some("OVERNIGHT_NOT_PAPER")
        } else if !mandate.policy.overnight_exposure || !venue_holds {
            Some("OVERNIGHT_EXPOSURE")
        } else if !(OVERNIGHT_ENTRY_WINDOW_MIN.0..=OVERNIGHT_ENTRY_WINDOW_MIN.1)
            .contains(&since_open)
        {
            Some("outside_entry_window")
        } else if !daily_ok {
            Some("feature_unavailable:daily_bar")
        } else {
            None
        }
    };
    let mut outcomes = Vec::new();
    let mut scorable = Vec::new();
    for m in manifests.iter().filter(|m| allowed(m, &mandate.strategies)) {
        if diverged(m) {
            outcomes.push(PairOutcome {
                strategy_version: m.strategy_version_id.clone(),
                score_bp: None,
                code: Some("manifest_digest_mismatch".into()),
            });
            continue;
        }
        let checked = market_run_eligibility_for(
            m,
            symbol,
            &universe,
            fresh.freshness,
            session,
            HoursPolicy::RegularOnly,
            &events,
        )
        .map_err(|a| a.code())
        .and_then(|_| {
            if holds_overnight(m) {
                if let Some(code) = overnight_refusal() {
                    return Err(code.to_string());
                }
                let f = daily_features(m, symbol, &daily, &peers);
                return market_signal(m, &daily, &f)
                    .map(|_| ())
                    .map_err(|a| a.code());
            }
            match &feature_set {
                Ok(f) => market_signal(m, &bars, f).map(|_| ()).map_err(|a| a.code()),
                Err(_) => Err("feature_unavailable:features".to_string()),
            }
        });
        match checked {
            Ok(_) => scorable.push(m.strategy_version_id.clone()),
            Err(code) => outcomes.push(PairOutcome {
                strategy_version: m.strategy_version_id.clone(),
                score_bp: None,
                code: Some(code),
            }),
        }
    }
    // Stored calibrations (market calibration 7.3): loaded per run inside the run's transaction.
    // With none usable the fallback source scores exactly as before.
    // Overnight design 4 (method match): `calibration::derive_status_for` reads an overnight
    // version's calibration as usable only from the daily method (`calib-d@1`) and an intraday
    // version's only from `calib@2`; any other pairing reads NO_MODEL_SUPPORT (fails closed).
    let stored = if scoring.defers_to_stored() {
        crate::calibration::load_for_run(
            tx,
            mandate.environment,
            symbol,
            &scorable,
            mandate.planned_loss,
            mandate.stress_limit,
            now,
        )
        .await?
    } else {
        None
    };
    let scoring: &dyn ScoringSource = stored.as_ref().map_or(scoring, |s| s);
    let label = scoring.label().to_string();
    let scores = score_pairs(scoring, &facts, &scorable);
    outcomes.extend(scores.iter().map(|s| PairOutcome {
        strategy_version: s.input.strategy_version.clone(),
        score_bp: s.score_bp,
        code: s.rejection.map(|r| r.as_str().to_string()),
    }));
    outcomes.sort_by(|a, b| a.strategy_version.cmp(&b.strategy_version));
    // The qualifying pairs, best first (score, then version id).
    let mut ranked: Vec<(Decimal, String)> = scores
        .iter()
        .filter(|s| s.rejection.is_none())
        .filter_map(|s| {
            s.score_bp
                .filter(|b| *b > Decimal::ZERO)
                .map(|b| (b, s.input.strategy_version.clone()))
        })
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let selected = ranked.first().map(|(score, version)| Selected {
        strategy_version: version.clone(),
        score_bp: *score,
        runner_up: ranked.get(1).map(|(score, version)| RunnerUp {
            strategy_version: version.clone(),
            instrument_id: symbol.to_string(),
            score_bp: *score,
        }),
    });
    // Finding edge 7 (X-1): with no supported pair, a paper mandate in the exploration lane may
    // still trade the best-ranked pair whose only shortfall is model support. Every other check
    // stands: eligibility, the strategy's own signal, spread, an executable quote, and later
    // sizing, gates and T1 with the lane's limits. Ranked by the stored score where there is one
    // (never invented; a missing one reads as zero), then version id.
    let mut exploration = false;
    let selected = match selected {
        Some(s) => Some(s),
        None if explore
            && mandate.environment == domain::enums::Environment::Paper
            && facts.executable_quote
            && crate::admission::exploration::refusal(
                &crate::admission::exploration::facts(tx, mandate_id, now, None).await?,
                None,
            )
            .is_none() =>
        {
            use domain::enums::RejectionCode as R;
            // Overnight design 4: an exploration run never holds overnight.
            let overnight = |v: &str| {
                manifests
                    .iter()
                    .any(|m| m.strategy_version_id == v && holds_overnight(m))
            };
            let mut candidates: Vec<(Decimal, String)> = scores
                .iter()
                .filter(|s| {
                    matches!(
                        s.rejection,
                        Some(R::NoModelSupport | R::LowerBoundNotPositive | R::ScoreNotPositive)
                    ) && !overnight(&s.input.strategy_version)
                })
                .map(|s| {
                    (
                        s.score_bp.unwrap_or(Decimal::ZERO),
                        s.input.strategy_version.clone(),
                    )
                })
                .collect();
            candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            exploration = !candidates.is_empty();
            candidates.first().map(|(score, version)| Selected {
                strategy_version: version.clone(),
                score_bp: *score,
                runner_up: None,
            })
        }
        None => None,
    };
    let qualified = selected.is_some();
    let (code, reason) = if outcomes.is_empty() {
        (
            "NOT_IN_UNIVERSE".to_string(),
            "The mandate allows no strategy that has a market version.".to_string(),
        )
    } else if qualified {
        (String::new(), String::new())
    } else if !scores.is_empty() && all_unsupported(&scores) {
        (
            "NO_MODEL_SUPPORT".to_string(),
            format!(
                "No calibrated model supports any strategy for {symbol} (scoring source: {}).",
                label
            ),
        )
    } else {
        let first = outcomes
            .iter()
            .find_map(|o| o.code.clone())
            .unwrap_or_else(|| "NO_ELIGIBLE_SCORE".into());
        (
            first.clone(),
            format!("No strategy is eligible for {symbol}: {first}."),
        )
    };

    let inputs = json!({
        "bid": quote.bid,
        "ask": quote.ask,
        "spread_bp": spread_bp,
        "quote_age_ms": (now - quote.venue_ts).num_milliseconds().max(0),
        "closed_bars": bars.len(),
        "last_close": bars.last().map(|b| b.close),
        "features": feature_set.as_ref().ok().map(|f| &f.values),
    });
    Ok(Evaluation {
        inputs,
        mandate,
        account,
        connection,
        open,
        quote,
        bars,
        events,
        outcomes,
        selected,
        qualified,
        code,
        reason,
        label,
        stored,
        exploration,
        daily,
    })
}

async fn start_in_tx(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    input: &StartMarketRunInput,
    manifests: &[StrategyManifest],
    scoring: &dyn ScoringSource,
    now: DateTime<Utc>,
    live_trading: bool,
) -> Result<MarketRunStart, StorageError> {
    if input.idempotency_key.len() < 8 || input.idempotency_key.len() > 200 {
        return Err(refused(
            ErrorCode::Validation,
            "Idempotency-Key must be 8-200 characters.",
        ));
    }
    let hash = request_hash(input);
    if let Some(prior) = existing(tx, &input.idempotency_key, &hash).await? {
        return Ok(prior);
    }
    // A requote (`requote:<run id>`, see `requote_market_run`) happens once per original run.
    if input.trigger.starts_with(REQUOTE_PREFIX) {
        let taken: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM desk.workflow_run
              WHERE tenant_id = desk.current_tenant() AND trigger = $1)",
        )
        .bind(&input.trigger)
        .fetch_one(&mut **tx)
        .await?;
        if taken {
            return Err(refused(
                ErrorCode::Conflict,
                "This Market run was already requoted.",
            ));
        }
    }
    if matches!(input.trigger.as_str(), "replay" | "evaluation") {
        return Err(refused(
            ErrorCode::PolicyRejected,
            "Replays and evaluations run on fixture sessions and the simulator only.",
        ));
    }
    // A live account is not refused here: its proposal goes through the live gate
    // (`live_access::check_entry` with `RunSource::Market`) where the decision is created, and
    // again in T1 and at send time. Every failed condition is `LIVE_DISABLED`.
    let symbol = input.symbol.as_str();
    let Evaluation {
        mandate,
        account,
        connection,
        open,
        quote,
        bars,
        events,
        outcomes,
        selected,
        qualified,
        code,
        reason,
        label,
        stored,
        exploration,
        daily,
        inputs,
    } = evaluate(
        tx,
        input.mandate_id,
        symbol,
        manifests,
        scoring,
        now,
        input.trigger == "scan",
    )
    .await?;
    // Snapshot of what the run saw.
    let versions: Vec<(String, String)> = manifests
        .iter()
        .map(|m| (m.strategy_version_id.clone(), m.content_digest.clone()))
        .collect();
    let news_refs: Vec<String> = events
        .iter()
        .map(|e| e.resolved.evidence_ref.clone())
        .collect();
    let session_id = format!("market:{symbol}:{}", open.date);
    let minutes = |t: DateTime<Utc>| ((t - open.open_at).num_minutes()).clamp(0, 389) as i32;
    let bar = minutes(now);
    let last_bar = minutes(open.close_at - chrono::Duration::minutes(1));
    // Overnight design 3/7: the selected version's hold in sessions and the symbol's gap, fixed at
    // start; both absent for every intraday run.
    let hold_sessions = selected.as_ref().and_then(|sel| {
        manifests
            .iter()
            .find(|m| m.strategy_version_id == sel.strategy_version && holds_overnight(m))
            // A flag without a count (impossible after manifest load) still holds overnight.
            .map(|m| overnight_sessions(m).unwrap_or(0))
    });
    let gap = hold_sessions.and_then(|_| daily_gap(&daily));
    // #9: the selected version's volatility stop from the same stored daily bars.
    let atr_stop_bp = selected.as_ref().and_then(|sel| {
        manifests
            .iter()
            .find(|m| m.strategy_version_id == sel.strategy_version)
            .and_then(|m| strategy::manifest::atr_stop_offset_bp(m, &daily))
    });
    // What the proposal is priced from (`market_proposal`), fixed by the server at start.
    let terms = MarketTerms {
        symbol: symbol.to_string(),
        bid: quote.bid,
        ask: quote.ask,
        quote_venue_ts: quote.venue_ts,
        as_of: now,
        last_volume: bars.last().map(|b| b.volume),
        entry_bar: bar.unsigned_abs(),
        session_close_bar: last_bar.unsigned_abs(),
        selected: selected.clone(),
        hold_sessions,
        gap,
        atr_stop_bp,
    };
    // A Market snapshot holds tenant-private facts (the connection, its quote and news), so it is
    // never written to the global `desk.snapshot` table: it lives in the run's own (RLS-scoped)
    // `run.created` trace payload, and `workflow_run.snapshot_id` stays NULL.
    let mut manifest = json!({
        "session_id": session_id,
        "run_source": "market",
        "as_of": research::timestamp(now),
        "symbol": symbol,
        "connection_id": connection,
        "quote": {"bid": quote.bid, "ask": quote.ask, "venue_ts": research::timestamp(quote.venue_ts),
                  "feed": quote.feed},
        "closed_bars": bars.len(),
        "last_close": bars.last().map(|b| b.close),
        "news": events.iter().map(|e| json!({
            "evidence_ref": e.resolved.evidence_ref,
            "verification": e.verification.as_str(),
            "item_count": e.item_count,
        })).collect::<Vec<_>>(),
        "evidence_refs": news_refs,
        "strategy_versions": versions,
        "scoring_source": label,
        "terms": terms,
    });
    // The pinned calibrations are inside the snapshot digest, so receipts and replays show the
    // numbers used. No stored source loaded: no key, so every existing snapshot keeps its bytes.
    if let Some(s) = &stored {
        manifest["calibrations"] = json!(s.pinned());
    }
    // Finding edge 7: only an exploration run carries the key, so every other snapshot keeps its
    // bytes and digest.
    if exploration {
        manifest["lane"] = json!(crate::admission::exploration::LANE);
    }
    let digest = canonical_digest(&manifest);
    manifest["digest"] = json!(digest);

    // The model profiles, pinned as a fixture run pins them (FIX3-NEWS), from the run's own book.
    // They are kept out of the snapshot, its digest and the request hash: role output is
    // commentary and evidence only, and a revoked profile neither refuses nor alters the start.
    let pins = research::profile_pins_in(tx, mandate.environment).await?;
    let news_refusal = news_call_refusal(tx, &pins, events.is_empty(), mandate.environment).await?;

    sqlx::query("INSERT INTO desk.run_display_seq (tenant_id) VALUES ($1) ON CONFLICT DO NOTHING")
        .bind(tenant.as_uuid())
        .execute(&mut **tx)
        .await?;
    let number: i64 = sqlx::query_scalar(
        "UPDATE desk.run_display_seq SET next_number = next_number + 1
          WHERE tenant_id = $1 RETURNING next_number - 1",
    )
    .bind(tenant.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    let display_id = format!("R-{number}");
    let run_id = RunId::new_v4();
    sqlx::query(
        "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
           mandate_id, mandate_revision, variant, fixture, trigger, snapshot_id, status, reason,
           terminal_reason_code, profile_pins, idempotency_key, request_hash, created_at,
           run_source, market_symbol, market_connection_id, lane, hold_overnight)
         VALUES ($1,$2,$3,$4,$5::desk.environment,$6,$7,'full_team',NULL,$8,NULL,$16,
           NULLIF($9,''),NULLIF($10,''),$17,$11,$12,$13,'market',$14,$15,$18,$19)",
    )
    .bind(tenant.as_uuid())
    .bind(run_id.as_uuid())
    .bind(&display_id)
    .bind(account.as_uuid())
    .bind(mandate.environment.as_str())
    .bind(input.mandate_id.as_uuid())
    .bind(mandate.revision)
    .bind(&input.trigger)
    .bind(&reason)
    .bind(&code)
    .bind(&input.idempotency_key)
    .bind(&hash)
    .bind(now)
    .bind(symbol)
    .bind(connection.as_uuid())
    .bind(if qualified {
        "Researching"
    } else {
        "Abstained"
    })
    .bind(serde_json::Value::from(pins))
    .bind(if exploration {
        crate::admission::exploration::LANE
    } else {
        "standard"
    })
    // Overnight design 10 / N-P0: set before T1; 0039 stamps it on every order intent of the run.
    .bind(hold_sessions.is_some())
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO desk.run_clock (tenant_id, run_id, clock_kind, session_start, bar, last_bar,
           pace_mode, pace_ms, terminal)
         VALUES ($1,$2,'wall',$3,$4,$5,'stream',0,$6)",
    )
    .bind(tenant.as_uuid())
    .bind(run_id.as_uuid())
    .bind(open.open_at)
    .bind(bar)
    .bind(last_bar)
    .bind(!qualified)
    .execute(&mut **tx)
    .await?;
    // S1: the candidate record of this run, at the run's own bar (minutes since the open). A scan
    // keys its rows on the newest closed bar, always earlier, so a scan row never takes a run's.
    let reason_code = (!qualified).then(|| code.clone());
    crate::funnel::archive(
        tx,
        &crate::funnel::FunnelRow {
            mandate_id: input.mandate_id,
            account_id: account,
            environment: mandate.environment,
            symbol: symbol.to_string(),
            session_date: open.date,
            bar,
            scan_key: input.idempotency_key.clone(),
            qualified,
            codes_digest: crate::funnel::codes_digest(&outcomes, qualified, reason_code.as_deref()),
            reason_code,
            pairs: json!(outcomes),
            inputs,
            run_id: Some(run_id),
            as_of: now,
        },
    )
    .await?;

    // The calibration the selected pair was scored from, for the monitor and the paper record.
    // An exploration run is never evidence: it records no use.
    if let (Some(s), Some(sel), false) = (&stored, &selected, exploration) {
        if let Some(p) = s
            .pinned()
            .iter()
            .find(|p| p.strategy_version == sel.strategy_version)
        {
            crate::calibration::record_use(tx, run_id, p, symbol, mandate.environment, now).await?;
        }
    }

    // The transcript: created, the News analyst's vendor-reported findings, the abstention.
    let ev = |event_type: EventType,
              key: &str,
              role: i16,
              kind: TapeKind,
              title: &str,
              detail: String| {
        NewEvent {
            run_id,
            account_id: account,
            environment: mandate.environment,
            decision_id: None,
            event_type,
            producer: "api".into(),
            producer_key: format!("{key}:{run_id}"),
            occurred_at: now,
            parent_event_ids: Vec::new(),
            causation_id: None,
            strategy_version: None,
            evidence_refs: Vec::new(),
            summary: detail.clone(),
            payload: json!({}),
            display: Some(TapeDisplay {
                bar: bar.unsigned_abs(),
                role,
                kind,
                title: title.to_string(),
                detail,
                qty: 0,
                price: Decimal::ZERO,
            }),
            tape: true,
        }
    };
    let mut created = ev(
        EventType::RunCreated,
        "run.created",
        RoleKey::Coordinator.index(),
        TapeKind::Observe,
        "Market run",
        format!("{display_id}: {symbol} on the wall clock, from ingested market data."),
    );
    created.tape = false;
    created.display = None;
    created.payload = json!({"display_id": display_id, "run_source": "market", "symbol": symbol,
                             "snapshot": manifest, "trigger": input.trigger,
                             "requote_of": input.trigger.strip_prefix(REQUOTE_PREFIX)});
    trace::append(tx, tenant, created).await?;
    let news_text = if events.is_empty() {
        format!("{symbol}: no fresh vendor news.")
    } else {
        events
            .iter()
            .map(|e| {
                let n = e.item_count;
                let copies = if n == 1 {
                    "headline".into()
                } else {
                    format!("{n} headlines, counted once")
                };
                format!("{symbol}: vendor-reported news ({copies}); not confirmed by the issuer.")
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut news = ev(
        RoleKey::NewsAnalyst.event_type(),
        "news.market",
        RoleKey::NewsAnalyst.index(),
        TapeKind::Observe,
        "News",
        news_text,
    );
    news.evidence_refs = events
        .iter()
        .map(|e| e.resolved.evidence_ref.clone())
        .collect();
    // Each role that makes no model call on a Market run says so, with its reason, in its own
    // lane (FIX3-NEWS). These lines are written here, at start, whatever the research worker
    // does later, so the run's outcome and transcript up to here never depend on it. They use
    // `usage.recorded` (no usage), an event type no decision, gate or read model consumes. The
    // News analyst's own factual line (what vendor news the run saw) follows its no-call line,
    // so it is that lane's newest line until the worker appends its commentary.
    let no_call_line = |role: RoleKey, reason: String| {
        let mut line = ev(
            EventType::UsageRecorded,
            &no_call_key(role),
            role.index(),
            TapeKind::Observe,
            NO_MODEL_CALL,
            format!("{NO_MODEL_CALL}: {reason}"),
        );
        line.payload = json!({"role": role.key(), "model_call": false, "reason": reason});
        line
    };
    // A paper crew role (M1) calls a model itself on a run the worker resumes (a qualified one),
    // so it gets no line here; if the proposal then abstains, the run is never resumed and the
    // line is written after all (below).
    let mut crew_waiting = Vec::new();
    for role in RoleKey::ALL {
        if qualified
            && role != RoleKey::NewsAnalyst
            && crate::usage::market_roles(mandate.environment).contains(&role)
        {
            crew_waiting.push(role);
            continue;
        }
        let reason = if role == RoleKey::NewsAnalyst {
            news_refusal.clone()
        } else {
            Some(market_role_reason(role, &label))
        };
        let Some(reason) = reason else { continue };
        trace::append(tx, tenant, no_call_line(role, reason)).await?;
    }
    trace::append(tx, tenant, news).await?;
    if qualified {
        let started = propose(
            tx,
            tenant,
            run_id,
            &mandate,
            &manifest_json_of(manifests, selected.as_ref()),
            MarketRunStart {
                run_id,
                display_id,
                status: "Researching".into(),
                reason_code: None,
                reason: None,
                scoring_source: label.clone(),
                snapshot_id: market_proposal::snapshot_id(run_id),
                environment: mandate.environment,
                decision_id: None,
            },
            now,
            live_trading,
            input.trigger.starts_with(REQUOTE_PREFIX),
        )
        .await?;
        // The research worker is resumed only for a Market run still open after the proposal:
        // it reads the pinned profiles and the snapshot's vendor news and appends the News
        // analyst's commentary through /internal/v1. It never proposes, sizes, gates or abstains
        // a Market run (the server refuses its role events for any other role), so nothing it
        // does can change what follows. An abstained run is not resumed: it spends no model
        // turn (firm review #8).
        if matches!(started.status.as_str(), "Abstained" | "Declined") {
            // Fable wave-2 #3: never resumed, so a waiting crew lane says why now.
            for role in &crew_waiting {
                let reason = market_role_reason(*role, &label);
                trace::append(tx, tenant, no_call_line(*role, reason)).await?;
            }
        }
        if !matches!(started.status.as_str(), "Abstained" | "Declined") {
            sqlx::query(
                "INSERT INTO desk.research_job (tenant_id, run_id, kind, dedupe_key)
                 VALUES ($1,$2,'run.start','start')",
            )
            .bind(tenant.as_uuid())
            .bind(run_id.as_uuid())
            .execute(&mut **tx)
            .await?;
        }
        log_start(tx, tenant, &started, mandate.environment, now).await?;
        return Ok(started);
    }
    let mut abstained = ev(
        EventType::RunAbstained,
        "run.abstained",
        -1,
        TapeKind::Gate,
        "Abstained",
        reason.clone(),
    );
    abstained.payload = json!({"reason_code": code, "message": reason, "pairs": outcomes,
                               "scoring_source": label});
    trace::append(tx, tenant, abstained).await?;
    // The abstention's receipt, as for a fixture run that abstains (R4-6).
    crate::settlement::settle_receipt(tx, tenant, run_id).await?;
    let started = MarketRunStart {
        run_id,
        display_id,
        status: "Abstained".into(),
        reason_code: Some(code),
        reason: Some(reason),
        scoring_source: label.clone(),
        snapshot_id: format!("market:{run_id}"),
        environment: mandate.environment,
        decision_id: None,
    };
    log_start(tx, tenant, &started, mandate.environment, now).await?;
    Ok(started)
}

/// The Research activity row of a Market run start (Ennead: "R-12 · Abstained · <reason>" or
/// "R-12 · Research started"), once: an idempotent replay returns before reaching it.
async fn log_start(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    started: &MarketRunStart,
    environment: domain::enums::Environment,
    now: DateTime<Utc>,
) -> Result<(), StorageError> {
    let message = match (started.status.as_str(), started.reason.as_deref()) {
        ("Abstained", Some(reason)) => format!("{} · Abstained · {reason}", started.display_id),
        (status, _) => format!("{} · Research started · {status}", started.display_id),
    };
    crate::activity::log(tx, tenant, "Research", &message, now, Some(environment)).await
}

/// The lane title of a role that makes no model call on a Market run (matches the Room's
/// `usage_source` wording).
pub const NO_MODEL_CALL: &str = "No model call";

/// Why a role other than the News analyst makes no model call on a Market run. Each reason says
/// what is missing; none claims more than the server has.
pub fn market_role_reason(role: RoleKey, scoring_label: &str) -> String {
    match role {
        RoleKey::Coordinator => {
            "the server fixes a Market run's plan at start; only the News analyst reads data \
             (the run's vendor news)."
                .into()
        }
        RoleKey::NewsAnalyst => "no vendor news to read.".into(),
        RoleKey::TechnicalAnalyst => {
            "there is no Market feature tool yet; the server computed this run's features from \
             ingested bars at start."
                .into()
        }
        RoleKey::QuantResearcher => format!(
            "the score, size-preview and scenario tools serve fixture runs only; the server \
             scored this run at start (scoring source: {scoring_label})."
        ),
        RoleKey::StrategySelector => {
            "the server selects from its own scores at start; there is no ranking tool for a \
             Market run."
                .into()
        }
        RoleKey::Challenger => {
            "its stress inputs (the scenario tool) are fixture-only; the server's gates apply."
                .into()
        }
        RoleKey::PortfolioPlanner => {
            "the server sizes a Market proposal itself; there is no size-preview tool for a \
             Market run."
                .into()
        }
        RoleKey::PositionMonitor => {
            "a Market position is supervised by Rust from ingested bars; on a filled paper run \
             the monitor only picks a registered exit policy."
                .into()
        }
        RoleKey::OutcomeReviewer => "no outcome review on Market runs yet.".into(),
    }
}

/// The reasons the research worker may record for a Market role that made no model call
/// (`record_no_model_call`). The worker sends a code, never text: the desk owns the wording.
pub const WORKER_NO_CALL_REASONS: [(&str, &str); 6] = [
    (
        "fixture_provider",
        "the research worker runs the fixture model provider, which has no recording for a \
         Market run.",
    ),
    ("budget_exhausted", "the model budget is exhausted."),
    (
        "profile_revoked",
        "its model profile is revoked or its provider is disabled.",
    ),
    ("provider_outage", "no model route answered."),
    ("deadline", "the research deadline passed before the call."),
    (
        "schema_failure",
        "the model's reply failed validation twice.",
    ),
];

fn no_call_key(role: RoleKey) -> String {
    format!("role.no_model_call.{}", role.key())
}

/// FIX3-NEWS: the research worker records why a Market role made no model call (`code` from
/// `WORKER_NO_CALL_REASONS`). The desk writes that lane's "No model call: <reason>" line, once
/// per role and run (the same producer key as a line written at start, so the first reason
/// stands). Only for a role that may call a model on a Market run (`usage::market_roles`).
/// It is a `usage.recorded` tape line and changes nothing else.
pub async fn record_no_model_call(
    pool: &PgPool,
    tenant: TenantId,
    run: RunId,
    role: RoleKey,
    code: &str,
) -> Result<trace::AppendResult, StorageError> {
    let Some((_, reason)) = WORKER_NO_CALL_REASONS.iter().find(|(c, _)| *c == code) else {
        return Err(refused(
            ErrorCode::Validation,
            "Unknown no-model-call reason code.",
        ));
    };
    let reason = reason.to_string();
    tx::with_retry(pool, tenant, move |t| {
        let reason = reason.clone();
        async move {
            type Row = (uuid::Uuid, String, i32);
            let row: Option<Row> = sqlx::query_as(
                "SELECT r.account_id, r.environment::text, c.bar
                   FROM desk.workflow_run r JOIN desk.run_clock c USING (tenant_id, run_id)
                  WHERE r.tenant_id = desk.current_tenant() AND r.run_id = $1
                    AND r.run_source = 'market'",
            )
            .bind(run.as_uuid())
            .fetch_optional(&mut **t)
            .await?;
            let Some((account, env, bar)) = row else {
                return Err(refused(ErrorCode::Conflict, "Not a Market run."));
            };
            let environment: domain::enums::Environment = env.parse()?;
            // The run's own crew: a live run's monitor makes no call, so it records no line.
            if !crate::usage::market_roles(environment).contains(&role) {
                return Err(refused(
                    ErrorCode::PolicyRejected,
                    format!(
                        "The {} makes no model call on a Market run; its reason was written at start.",
                        role.display_name()
                    ),
                ));
            }
            let detail = format!("{NO_MODEL_CALL}: {reason}");
            trace::append(
                t,
                tenant,
                NewEvent {
                    run_id: run,
                    account_id: domain::ids::AccountId::from_uuid(account),
                    environment,
                    decision_id: None,
                    event_type: EventType::UsageRecorded,
                    producer: "api".into(),
                    producer_key: format!("{}:{run}", no_call_key(role)),
                    occurred_at: Utc::now(),
                    parent_event_ids: Vec::new(),
                    causation_id: None,
                    strategy_version: None,
                    evidence_refs: Vec::new(),
                    summary: detail.clone(),
                    payload: json!({"role": role.key(), "model_call": false, "reason": reason,
                                    "recorded_by": "research_worker"}),
                    display: Some(TapeDisplay {
                        bar: bar.clamp(0, 389).unsigned_abs(),
                        role: role.index(),
                        kind: TapeKind::Observe,
                        title: NO_MODEL_CALL.to_string(),
                        detail,
                        qty: 0,
                        price: Decimal::ZERO,
                    }),
                    tape: true,
                },
            )
            .await
        }
        .boxed()
    })
    .await
}

/// Why the News analyst makes no model call on this Market run, or `None` when it can: there is
/// fresh vendor news in the snapshot and a pinned profile whose provider can answer. The fixture
/// provider replays recorded fixture sessions only and has no recording for a Market run.
async fn news_call_refusal(
    tx: &mut Tx<'_>,
    pins: &[serde_json::Value],
    no_news: bool,
    environment: domain::enums::Environment,
) -> Result<Option<String>, StorageError> {
    if no_news {
        return Ok(Some("no fresh vendor news in the run's snapshot.".into()));
    }
    let Some(pin) = pins
        .iter()
        .find(|p| p["role"] == RoleKey::NewsAnalyst.key())
    else {
        return Ok(Some(format!(
            "no News analyst model profile is published for the {} book.",
            environment.as_str()
        )));
    };
    let method: Option<String> = sqlx::query_scalar(
        "SELECT CASE WHEN pr.disabled_at IS NOT NULL THEN 'disabled' ELSE pr.credential_method END
           FROM desk.model_profile_version p
           JOIN desk.model_provider pr ON pr.tenant_id = p.tenant_id AND pr.provider_id = p.provider_id
          WHERE p.tenant_id = desk.current_tenant() AND p.profile_id = $1 AND p.revision = $2",
    )
    .bind(pin["profile_id"].as_str())
    .bind(pin["revision"].as_i64().map(|v| v as i32))
    .fetch_optional(&mut **tx)
    .await?;
    Ok(match method.as_deref() {
        Some("fixture") => Some(
            "its model profile uses the fixture provider, which replays fixture sessions only \
             and has no recording for a Market run."
                .into(),
        ),
        None => Some("its pinned model profile cannot be read.".into()),
        Some("disabled") => Some("its model provider is disabled.".into()),
        Some(_) => None,
    })
}

fn manifest_json_of<'a>(
    manifests: &'a [StrategyManifest],
    selected: Option<&Selected>,
) -> Option<&'a StrategyManifest> {
    let selected = selected?;
    manifests
        .iter()
        .find(|m| m.strategy_version_id == selected.strategy_version)
}

/// The server builds the qualifying run's proposal from its own snapshot and creates the decision
/// through the common path. A proposal that cannot be priced abstains the run with its reason.
#[allow(clippy::too_many_arguments)]
async fn propose(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run_id: RunId,
    mandate: &research::MandateState,
    manifest: &Option<&StrategyManifest>,
    mut started: MarketRunStart,
    now: DateTime<Utc>,
    live_trading: bool,
    requote: bool,
) -> Result<MarketRunStart, StorageError> {
    let Some(manifest) = manifest else {
        return Err(StorageError::NotFound("strategy version"));
    };
    let snap = market_proposal::snapshot(tx, run_id).await?;
    let current = decisions::current_mandate_at(tx, mandate.mandate_id, run_id, Some(now)).await?;
    let head = market_proposal::ProposalHead {
        run_id,
        account_id: mandate.account_id,
        environment: mandate.environment,
        mandate_id: mandate.mandate_id,
    };
    match market_proposal::build(&head, &snap, manifest, &current) {
        Ok(proposal) => {
            // A requote is always approved by a person, whatever the mandate allows.
            let authority = requote.then_some(domain::enums::Authority::Review);
            let id = decisions::submit_server_proposal_with(
                tx,
                tenant,
                run_id,
                proposal,
                now,
                live_trading,
                authority,
            )
            .await?;
            // An approval-required decision waits for a person.
            sqlx::query(
                "UPDATE desk.workflow_run SET status = 'Review ready', updated_at = now()
                  WHERE tenant_id = desk.current_tenant() AND run_id = $1
                    AND status = 'Researching'
                    AND EXISTS (SELECT 1 FROM desk.decision d
                                 WHERE d.tenant_id = desk.current_tenant() AND d.decision_id = $2
                                   AND d.status = 'pending_approval'
                                   AND d.authority = 'approval_required')",
            )
            .bind(run_id.as_uuid())
            .bind(id.as_uuid())
            .execute(&mut **tx)
            .await?;
            started.decision_id = Some(id);
        }
        Err(unpriced) => {
            // S2: a Market refusal still stores its risk decision with every cap (§7).
            if let Some(row) = market_proposal::refused_risk_decision(
                run_id,
                &snap,
                manifest,
                &current,
                (&unpriced.code, &unpriced.message),
                now,
            )? {
                crate::risk_decision::record(tx, &row).await?;
            }
            decisions::abstain_run_in_tx(tx, tenant, run_id, &unpriced.code, &unpriced.message)
                .await?;
        }
    }
    let (status, code, reason): (String, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT status, terminal_reason_code, reason FROM desk.workflow_run
          WHERE tenant_id = desk.current_tenant() AND run_id = $1",
    )
    .bind(run_id.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    started.status = status;
    started.reason_code = code;
    started.reason = reason;
    Ok(started)
}

/// The research worker's run context for a Market run (`GET /internal/v1/runs/{id}/context`),
/// `None` for any other run (FIX-MKT2). Same shape as a fixture run's (internal.v1
/// `RunContext`) with `fixture: null`, `run_source: "market"`, `market_symbol`, and the snapshot
/// taken from the run's own `run.created` payload: its news evidence refs, its strategy versions
/// and its digest. Profiles are the run's pins (FIX3-NEWS: a Market start pins its book's
/// published profiles, as a fixture run does; only the News analyst may call a model on it).
pub async fn research_context(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: RunId,
) -> Result<Option<serde_json::Value>, StorageError> {
    type Row = (
        String,
        uuid::Uuid,
        String,
        uuid::Uuid,
        i32,
        String,
        Option<String>,
        String,
        serde_json::Value,
        DateTime<Utc>,
        i32,
        String,
        Option<serde_json::Value>,
    );
    let row: Option<Row> = sqlx::query_as(
        "SELECT r.display_id, r.account_id, r.environment::text, r.mandate_id, r.mandate_revision,
                r.variant, r.market_symbol, r.graph_revision, r.profile_pins, c.session_start,
                c.bar, c.clock_kind,
                (SELECT e.payload->'snapshot' FROM desk.trace_event e
                  WHERE e.tenant_id = r.tenant_id AND e.run_id = r.run_id
                    AND e.event_type = 'run.created' ORDER BY e.seq LIMIT 1)
           FROM desk.workflow_run r JOIN desk.run_clock c USING (tenant_id, run_id)
          WHERE r.tenant_id = desk.current_tenant() AND r.run_id = $1
            AND r.run_source = 'market'",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let Some((
        display_id,
        account,
        env,
        mandate,
        revision,
        variant,
        symbol,
        graph_revision,
        pins,
        session_start,
        bar,
        clock_kind,
        snap,
    )) = row
    else {
        return Ok(None);
    };
    let m = research::mandate_state(tx, MandateId::from_uuid(mandate), Some(revision), Some(run))
        .await?;
    let profiles = research::pinned_profiles(tx, &pins).await?;
    let snap = snap.unwrap_or(serde_json::Value::Null);
    let strategy_versions: Vec<serde_json::Value> = snap["strategy_versions"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|v| {
            let pair = v.as_array()?;
            Some(json!({"id": pair.first()?, "digest": pair.get(1)?}))
        })
        .collect();
    let money = |d: Decimal| domain::money::fmt2(d);
    Ok(Some(json!({
        "run_id": run,
        "display_id": display_id,
        "tenant_id": tenant,
        "account_id": account,
        "environment": env,
        "variant": variant,
        "fixture": null,
        "seed": 0,
        "graph_revision": graph_revision,
        "required_roles": research::required_roles(variant.parse()?),
        "mandate": {
            "mandate_id": mandate,
            "revision": m.revision,
            "name": m.name,
            "authority": m.authority,
            "policy_digest": m.policy_digest,
            "capital": money(m.capital),
            "planned_loss": money(m.planned_loss),
            "stress_limit": money(m.stress_limit),
            "daily_model_budget": money(m.daily_model_budget),
            "strategy_version_ids": m.strategies,
            "max_spread_bp": m.policy.max_spread_bp.to_string(),
            "per_run_model_cap": money(m.policy.per_run_model_cap),
            "per_call_model_cap": money(m.policy.per_call_model_cap),
        },
        "snapshot": {
            "snapshot_id": market_proposal::snapshot_id(run),
            "session_id": snap["session_id"],
            "as_of": snap["as_of"],
            "digest": snap["digest"],
            "evidence_refs": snap["evidence_refs"],
            "security_master_rev": "market",
            "calendar_rev": "venue",
            "feature_versions": [],
            "strategy_versions": strategy_versions,
        },
        "profiles": profiles,
        "budgets": {
            "run_limit": money(m.policy.per_run_model_cap),
            "run_settled": "0.00",
            "run_reserved": "0.00",
            "day_limit": money(m.daily_model_budget),
            "day_settled": "0.00",
            "day_reserved": "0.00",
        },
        "clock": {
            "session_start": research::timestamp(session_start),
            "bar": bar,
            "clock_kind": clock_kind,
        },
        "decision_ttl_s": market_proposal::DECISION_TTL_SECS,
        "run_source": "market",
        "market_symbol": symbol,
    })))
}

/// S1: the scan's verdict on (mandate, symbol) at `now`, for the selection funnel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScanVerdict {
    pub qualified: bool,
    /// `None` when qualified; else the run-level code (or the refusal's gate or error code).
    pub reason_code: Option<String>,
    pub pairs: Vec<PairOutcome>,
    /// Features, spread and quote age; `{}` for a refusal before evaluation.
    pub inputs: serde_json::Value,
}

/// Read-only: would a Market run of (mandate, symbol) at `now` select a pair?
/// [`evaluate_for_scan`]'s `qualified`.
pub async fn would_qualify(
    pool: &PgPool,
    tenant: TenantId,
    mandate: MandateId,
    symbol: &str,
    strategies_dir: &Path,
    now: DateTime<Utc>,
) -> Result<bool, StorageError> {
    evaluate_for_scan(pool, tenant, mandate, symbol, strategies_dir, now)
        .await
        .map(|v| v.qualified)
}

/// Read-only: runs the same eligibility, signal, calibration load and scoring as `start_in_tx`
/// (one shared `evaluate`), writes nothing. A refusal a start would raise (closed session, stale
/// data, symbol not allowed) is a "no" with its code, not an error; storage faults still are
/// errors.
pub async fn evaluate_for_scan(
    pool: &PgPool,
    tenant: TenantId,
    mandate: MandateId,
    symbol: &str,
    strategies_dir: &Path,
    now: DateTime<Utc>,
) -> Result<ScanVerdict, StorageError> {
    let manifests = strategy::load_manifests_for(strategies_dir, RunSource::Market)
        .map_err(|e| refused(ErrorCode::Validation, e.to_string()))?;
    let mut t = tx::scoped_snapshot(pool, tenant).await?;
    // Only the scan asks: an exploration mandate may qualify through its lane, as a scan start would.
    let evaluated = evaluate(
        &mut t,
        mandate,
        symbol,
        &manifests,
        &StoredOrNone,
        now,
        true,
    )
    .await;
    // A READ ONLY snapshot: the database refuses any write; nothing to commit, it rolls back on drop.
    match evaluated {
        Ok(e) => Ok(ScanVerdict {
            qualified: e.qualified,
            reason_code: (!e.qualified).then_some(e.code),
            pairs: e.outcomes,
            inputs: e.inputs,
        }),
        Err(StorageError::Api(e)) => Ok(refusal_verdict(&e)),
        Err(e) => Err(e),
    }
}

/// A "no" from a refusal: the gate code when the refusal names one, else the error code.
pub fn refusal_verdict(e: &ApiError) -> ScanVerdict {
    let code = match e.gate {
        Some(g) => serde_json::to_value(g),
        None => serde_json::to_value(e.code),
    };
    ScanVerdict {
        qualified: false,
        reason_code: Some(
            code.ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_else(|| "REFUSED".into()),
        ),
        pairs: Vec::new(),
        inputs: json!({}),
    }
}
