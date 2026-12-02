//! Real desk 6.1: `GET /v1/accounts/{accountId}/desk-status`. Codes and counts, computed on read
//! from existing tables plus 0035; nothing stored. The worker's scan and live modes come from
//! `desk.discovery_state` (written by the worker), never from this process's settings.
//! Frozen by P0 (types and signature); the body is package C2's.
use crate::discovery::WorkspaceKind;
use crate::orders::IntentKind;
use crate::tx::Tx;
use crate::StorageError;
use chrono::{DateTime, NaiveDate, Utc};
use domain::enums::{Authority, Environment, OrderState, RunStatus};
use domain::ids::{AccountId, ConnectionId, MandateId, RunId};
use market::session::SessionState;
use rust_decimal::Decimal;
use serde::Serialize;
use sqlx::Row;
use std::collections::BTreeMap;
use uuid::Uuid;

/// Chosen by the server in a fixed priority (design 6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Stage {
    SetupNeeded,
    FeedDown,
    MarketClosed,
    ScanPending,
    Scanning,
    Calibrating,
    NoEdge,
    Watching,
    Researching,
    ProposalReady,
    OrderSent,
    InPosition,
    Closed,
    Paused,
    LimitReached,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeskStatus {
    pub workspace_kind: WorkspaceKind,
    pub stage: Stage,
    pub stage_reason: Option<String>,
    pub market: MarketStatus,
    pub feed: FeedStatus,
    pub discovery: DiscoveryStatus,
    pub watching: Vec<Watched>,
    pub lifecycle: Option<Lifecycle>,
    pub autonomy: Autonomy,
    pub as_of: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MarketStatus {
    /// `open` | `closed`.
    pub session: String,
    pub opens_at: Option<DateTime<Utc>>,
    pub closes_at: Option<DateTime<Utc>>,
    pub session_date: Option<NaiveDate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FeedStatus {
    /// `ok` | `stale` | `down` | `off`.
    pub state: String,
    pub age_ms: Option<i64>,
    pub kinds: Vec<FeedKind>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FeedKind {
    pub kind: String,
    pub last_success_at: Option<DateTime<Utc>>,
    pub consecutive_failures: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiscoveryStatus {
    pub enabled: bool,
    /// `desk.discovery_state.phase`; `idle` when no row.
    pub phase: String,
    pub total: i32,
    pub done: i32,
    pub session_date: Option<NaiveDate>,
    pub last_scan_at: Option<DateTime<Utc>>,
    pub considered: i32,
    pub passed_filter: i32,
    pub calibrated: i32,
    pub with_edge: i32,
    pub source_status: BTreeMap<String, String>,
    pub next_scan_at: Option<DateTime<Utc>>,
    /// While `phase` is `failed`, the worker's reason (one plain sentence); else None.
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Watched {
    pub symbol: String,
    pub strategy_version_id: String,
    pub strategy_name: String,
    pub score_bp: Option<Decimal>,
    pub valid_until: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Lifecycle {
    pub run_id: Uuid,
    pub display_id: String,
    pub symbol: Option<String>,
    pub status: String,
    /// `research` | `decide` | `enter` | `manage` | `exit` | `receipt`.
    pub step: String,
    pub quantity: Option<Decimal>,
    pub entry_price: Option<Decimal>,
    pub stop_price: Option<Decimal>,
    /// `none` | `working` | `moved` | `lost`.
    pub stop_state: String,
    pub target_prices: Vec<Decimal>,
    /// From the receipt, 2 dp half-even.
    pub realized_net: Option<Decimal>,
    pub reason_code: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Autonomy {
    pub authority: Option<String>,
    /// `off` | `paper` | `paper+live`, from `discovery_state`.
    pub scan_mode: String,
    /// `off` | `exits_only` | `enabled`, from `discovery_state`.
    pub live_mode: String,
    pub live_sessions_traded: i32,
    /// Always 3: advice, not a lock.
    pub live_sessions_recommended: i32,
}

/// `api_live_trading`: this API process's operator flag (only to word `LIVE_DISABLED`; the worker's
/// own live mode is read from `discovery_state`).
pub async fn read(
    tx: &mut Tx<'_>,
    account: AccountId,
    env: Environment,
    now: DateTime<Utc>,
    api_live_trading: bool,
) -> Result<DeskStatus, StorageError> {
    // The account of this book, under RLS: another tenant's account or another book is a 404.
    let paused: bool = sqlx::query_scalar(
        "SELECT paused FROM desk.account
          WHERE tenant_id = desk.current_tenant() AND account_id = $1
            AND environment = $2::desk.environment",
    )
    .bind(account.as_uuid())
    .bind(env.as_str())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("account"))?;
    let workspace_kind = crate::discovery::workspace_kind(tx).await?;
    let et_today = et_date(tx, now).await?;

    // ---- market connection, session, feed ----
    let connection = market_connection(tx, account, env).await?;
    let mut market = MarketStatus {
        session: "closed".into(),
        opens_at: None,
        closes_at: None,
        session_date: None,
    };
    let mut feed = FeedStatus {
        state: "off".into(),
        age_ms: None,
        kinds: Vec::new(),
    };
    let mut session_open = false;
    if let Some((conn, max_age_ms)) = connection {
        // A week ahead, so the next open survives a weekend or a holiday.
        let sessions = crate::market_data::sessions_between(
            tx,
            conn,
            (now - chrono::Duration::days(2)).date_naive(),
            (now + chrono::Duration::days(7)).date_naive(),
        )
        .await?;
        match market::session::session_state(&sessions, now) {
            SessionState::Open { session } => {
                session_open = true;
                market.session = "open".into();
                market.closes_at = Some(session.close_at);
                market.session_date = Some(session.date);
            }
            SessionState::PreOpen { session } | SessionState::AfterClose { session } => {
                market.session_date = Some(session.date);
            }
            SessionState::NoSession => {}
        }
        if !session_open {
            market.opens_at = sessions
                .iter()
                .filter(|s| s.open_at > now)
                .map(|s| s.open_at)
                .min();
        }
        let rows = crate::market_data::feed_status(tx, conn).await?;
        feed = feed_of(&rows, session_open, max_age_ms, now);
    }
    let today = market.session_date.unwrap_or(et_today);

    // ---- discovery ----
    let mut discovery = DiscoveryStatus {
        enabled: false,
        phase: "idle".into(),
        total: 0,
        done: 0,
        session_date: None,
        last_scan_at: None,
        considered: 0,
        passed_filter: 0,
        calibrated: 0,
        with_edge: 0,
        source_status: BTreeMap::new(),
        next_scan_at: None,
        last_error: None,
    };
    let mut scan_mode = "off".to_string();
    let mut live_mode = "off".to_string();
    let mut scanning = false;
    let mut calibrating = false;
    let mut scan_today = false;
    let mut candidates = Vec::new();
    if let Some((conn, _)) = connection {
        discovery.enabled = crate::discovery::policy(tx, conn).await?.0.enabled;
        if let Some(s) = worker_state(tx, conn).await? {
            // The worker writes its row each tick; an old row means no worker: fail closed.
            let alive = now - s.seen_at <= chrono::Duration::minutes(2);
            let running = !matches!(s.phase.as_str(), "idle" | "done" | "failed");
            discovery.phase = if running && !alive {
                "idle".into()
            } else {
                s.phase.clone()
            };
            discovery.total = s.total;
            discovery.done = s.done;
            discovery.session_date = s.session_date;
            if s.phase == "failed" {
                discovery.next_scan_at = Some(s.phase_started_at + chrono::Duration::minutes(5));
                discovery.last_error = s.last_error.clone();
            }
            if alive {
                scanning = running && s.phase != "calibrate";
                calibrating = s.phase == "calibrate";
                scan_mode = s.scan_mode;
                live_mode = s.live_mode;
            }
        }
        if let Some(scan) = crate::discovery::latest_scan(tx, conn).await? {
            scan_today = scan.session_date == today;
            discovery.session_date = Some(scan.session_date);
            discovery.last_scan_at = Some(scan.finished_at);
            discovery.considered = scan.considered;
            discovery.passed_filter = scan.passed_filter;
            discovery.calibrated = scan.calibrated;
            discovery.with_edge = scan.with_edge;
            discovery.source_status = scan.source_status;
            candidates = crate::discovery::candidates(tx, scan.scan_id).await?;
        }
    }
    // The worker's live mode counts as enabled only while this API's own flag is on too.
    if !api_live_trading {
        live_mode = "off".into();
    }

    // ---- mandates and the watched symbols ----
    let mandates = active_mandates(tx, account, env).await?;
    let mut followed = std::collections::BTreeSet::new();
    let mut authority: Option<Authority> = None;
    let mut starters = std::collections::BTreeSet::new();
    for (mandate, mandate_paused, auth) in &mandates {
        let symbols = crate::discovery::mandate_symbols(tx, *mandate, now).await?;
        let follows = crate::discovery::follows(tx, *mandate).await?;
        if follows {
            authority = Some(authority.map_or(*auth, |a| most_permissive(a, *auth)));
        }
        // As the scan plans (account-worker `market_scan::plan`, D3): it starts runs for an
        // automatic mandate, and for a review mandate only when it follows the shortlist.
        let scanned = *auth == Authority::AutoPaper || (*auth == Authority::Review && follows);
        if !mandate_paused && scanned {
            starters.extend(symbols.iter().cloned());
        }
        followed.extend(symbols);
    }
    let picked: Vec<_> = candidates
        .into_iter()
        .filter(|c| c.state == "eligible" && followed.contains(&c.symbol))
        .filter_map(|c| c.strategy_version_id.clone().map(|v| (c, v)))
        .collect();
    // Watched means tradable now: in the connection's enabled universe (both books); on the live
    // book also an unlocked, unexpired live access on this connection and a person-approved,
    // usable calibration for the symbol (the same tests the live universe sync applies).
    let universe: std::collections::BTreeSet<String> = match connection {
        Some((conn, _)) => crate::market_data::universe(tx, conn)
            .await?
            .symbols()
            .into_iter()
            .collect(),
        None => Default::default(),
    };
    let (live_ready, live_auto) = match (env, connection) {
        (Environment::Live, Some((conn, _))) => {
            let ready = crate::discovery::live_unchanged(tx, account.as_uuid(), conn, now).await?;
            let facts = crate::live_access::facts(tx, account, true).await?;
            (
                ready,
                facts.authority == Some(domain::live::LiveAuthority::Auto),
            )
        }
        (Environment::Live, None) => (false, false),
        _ => (true, true),
    };
    let had_candidates = !picked.is_empty();
    let mut kept = Vec::new();
    for (c, v) in picked {
        if kept.len() == 20 {
            break;
        }
        if !universe.contains(&c.symbol) {
            continue;
        }
        if env == Environment::Live
            && !(live_ready && crate::discovery::live_approved(tx, &c.symbol, now).await?)
        {
            continue;
        }
        kept.push((c, v));
    }
    let picked = kept;
    let watch_blocked = (env == Environment::Live && had_candidates && picked.is_empty())
        .then_some(if live_ready {
            "NEEDS_APPROVAL"
        } else {
            "LIVE_LOCKED"
        });
    let version_ids: Vec<String> = picked.iter().map(|(_, v)| v.clone()).collect();
    let names: BTreeMap<String, String> = sqlx::query_as::<_, (String, String)>(
        "SELECT strategy_version_id, name FROM desk.strategy_version
          WHERE strategy_version_id = ANY($1)",
    )
    .bind(&version_ids)
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .collect();
    let scan_starts_here = picked.iter().any(|(c, _)| starters.contains(&c.symbol));
    let watching: Vec<Watched> = picked
        .into_iter()
        .map(|(c, v)| Watched {
            symbol: c.symbol,
            strategy_name: names.get(&v).cloned().unwrap_or_else(|| v.clone()),
            strategy_version_id: v,
            score_bp: c.score_bp,
            valid_until: c.valid_until,
        })
        .collect();
    let mode_allows = matches!(
        (scan_mode.as_str(), env),
        ("paper", Environment::Paper) | ("paper+live", _)
    );
    let start_reason = match (env, live_mode.as_str()) {
        (Environment::Live, "off") => Some("LIVE_DISABLED"),
        (Environment::Live, "exits_only") => Some("EXITS_ONLY"),
        // The autonomy claim on live needs the live access ready and automatic.
        (Environment::Live, _) if !live_ready => Some("LIVE_LOCKED"),
        (Environment::Live, _) if !live_auto => Some("LIVE_REVIEW"),
        _ if !(mode_allows && scan_starts_here) => Some("MANUAL_START"),
        _ => None,
    };

    // ---- lifecycle ----
    let lifecycle = lifecycle(tx, account, env, now, et_today, today).await?;
    let run_status: Option<RunStatus> = lifecycle.as_ref().and_then(|l| l.status.parse().ok());

    // ---- limits ----
    let limit_reason = crate::limits::account_loss_headroom(tx, account, env, now)
        .await?
        .and_then(|l| {
            // `latched` is also set for an open lot without a fresh mark: that is not a limit.
            if l.latched && !l.unmarked {
                Some("DAILY_LOSS_LATCHED")
            } else if l.drawdown_breached {
                Some("DRAWDOWN_LATCHED")
            } else if l.cooldown_active {
                Some("COOLDOWN_ACTIVE")
            } else {
                None
            }
        });

    let live_sessions_traded: i64 = sqlx::query_scalar(
        "SELECT count(DISTINCT (closed_at AT TIME ZONE 'America/New_York')::date)
           FROM desk.position_episode
          WHERE tenant_id = desk.current_tenant() AND environment = 'live' AND state = 'closed'
            AND closed_at IS NOT NULL",
    )
    .fetch_one(&mut **tx)
    .await?;

    let setup = match (connection, feed.state.as_str()) {
        (None, _) => Some("NO_DATA_CONNECTION"),
        // A fresh install: no symbols until the crew's first scan, not an ingest that is off.
        (Some(_), "off") if universe.is_empty() && discovery.enabled => Some("NO_SYMBOLS_YET"),
        (Some(_), "off") => Some("INGEST_OFF"),
        _ => None,
    };
    let (stage, reason) = stage(&StageInputs {
        paused,
        limit_reason,
        run_stage: run_status.and_then(run_stage),
        demo: workspace_kind == WorkspaceKind::Demo,
        setup,
        scanning,
        calibrating,
        session_open,
        feed_down: feed.state == "down",
        scan_today,
        discovery_enabled: discovery.enabled,
        watching: !watching.is_empty(),
        with_edge: discovery.with_edge,
        start_reason,
        closed_today: run_status == Some(RunStatus::Closed),
        watch_blocked,
    });

    Ok(DeskStatus {
        workspace_kind,
        stage,
        stage_reason: reason.map(str::to_string),
        market,
        feed,
        discovery,
        watching,
        lifecycle,
        autonomy: Autonomy {
            // On live, autonomy needs the live access ready and automatic too.
            authority: authority
                .map(|a| match a {
                    Authority::AutoPaper if !(live_ready && live_auto) => Authority::Review,
                    a => a,
                })
                .map(|a| a.as_str().to_string()),
            scan_mode,
            live_mode,
            live_sessions_traded: i32::try_from(live_sessions_traded).unwrap_or(i32::MAX),
            live_sessions_recommended: 3,
        },
        as_of: now,
    })
}

/// What [`stage`] decides from; every field is already read.
#[derive(Debug, Clone, Default)]
pub struct StageInputs {
    pub paused: bool,
    /// The latch that blocks entries (`DAILY_LOSS_LATCHED`, ...), if any.
    pub limit_reason: Option<&'static str>,
    /// The stage of today's non-terminal run, if any.
    pub run_stage: Option<Stage>,
    pub demo: bool,
    /// `NO_DATA_CONNECTION` | `INGEST_OFF` when the book cannot read market data.
    pub setup: Option<&'static str>,
    pub scanning: bool,
    pub calibrating: bool,
    pub session_open: bool,
    pub feed_down: bool,
    /// A discovery scan exists for the current session date.
    pub scan_today: bool,
    pub discovery_enabled: bool,
    /// At least one eligible candidate is followed by an active mandate.
    pub watching: bool,
    pub with_edge: i32,
    /// Why the scan cannot start a run for a watched symbol (`MANUAL_START`, `LIVE_DISABLED`,
    /// `EXITS_ONLY`); `None` when it can.
    pub start_reason: Option<&'static str>,
    /// Today's newest run is closed.
    pub closed_today: bool,
    /// Live book: why followed candidates are not watched (`LIVE_LOCKED`, `NEEDS_APPROVAL`).
    pub watch_blocked: Option<&'static str>,
}

/// The fixed priority of design 6.1.
pub fn stage(i: &StageInputs) -> (Stage, Option<&'static str>) {
    if i.paused {
        return (Stage::Paused, Some("ACCOUNT_PAUSED"));
    }
    if let Some(reason) = i.limit_reason {
        return (Stage::LimitReached, Some(reason));
    }
    if let Some(s) = i.run_stage {
        return (s, None);
    }
    // A demo workspace replays recorded sessions: it never needs a data connection.
    let no_symbols_yet = i.setup == Some("NO_SYMBOLS_YET");
    if let (Some(reason), false, false) = (i.setup, i.demo, no_symbols_yet) {
        return (Stage::SetupNeeded, Some(reason));
    }
    if i.scanning {
        return (Stage::Scanning, None);
    }
    if i.calibrating {
        return (Stage::Calibrating, None);
    }
    if no_symbols_yet && !i.demo {
        return (Stage::ScanPending, Some("NO_SYMBOLS_YET"));
    }
    if i.demo && !i.scan_today {
        return (Stage::ScanPending, Some("DEMO_WORKSPACE"));
    }
    if i.session_open && i.feed_down {
        return (Stage::FeedDown, None);
    }
    // A run that closed this session date (none newer) stays CLOSED for the rest of it, ahead of
    // MARKET_CLOSED, SCAN_PENDING, WATCHING and NO_EDGE, so the evening view keeps its receipt;
    // the detail says when the crew is still watching.
    if i.closed_today {
        return (Stage::Closed, i.watching.then_some("STILL_WATCHING"));
    }
    if !i.session_open {
        return (Stage::MarketClosed, None);
    }
    if !i.scan_today && i.discovery_enabled {
        return (Stage::ScanPending, None);
    }
    if i.watching || !i.scan_today {
        // Discovery off: the per-bar scan watches the owner's own symbols.
        return (Stage::Watching, i.start_reason);
    }
    let reason = i
        .watch_blocked
        .or((i.with_edge > 0).then_some("NO_FOLLOWING_MANDATE"));
    (Stage::NoEdge, reason)
}

/// The stage of a non-terminal run.
fn run_stage(status: RunStatus) -> Option<Stage> {
    match status {
        RunStatus::Researching => Some(Stage::Researching),
        RunStatus::ReviewReady => Some(Stage::ProposalReady),
        RunStatus::Accepted => Some(Stage::OrderSent),
        RunStatus::PartialFill | RunStatus::Open | RunStatus::Exiting => Some(Stage::InPosition),
        RunStatus::Closed | RunStatus::Declined | RunStatus::Abstained => None,
    }
}

fn step(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Researching | RunStatus::Abstained => "research",
        RunStatus::ReviewReady | RunStatus::Declined => "decide",
        RunStatus::Accepted | RunStatus::PartialFill => "enter",
        RunStatus::Open => "manage",
        RunStatus::Exiting => "exit",
        RunStatus::Closed => "receipt",
    }
}

fn most_permissive(a: Authority, b: Authority) -> Authority {
    let rank = |x: Authority| match x {
        Authority::AutoPaper => 2,
        Authority::Review => 1,
        Authority::ResearchOnly => 0,
    };
    if rank(b) > rank(a) {
        b
    } else {
        a
    }
}

fn feed_of(
    rows: &[crate::market_data::FeedStatus],
    session_open: bool,
    max_age_ms: i64,
    now: DateTime<Utc>,
) -> FeedStatus {
    let price_feeds = || {
        rows.iter()
            .filter(|r| r.feed == "quotes" || r.feed == "bars")
    };
    let newest = price_feeds().filter_map(|r| r.last_success_at).max();
    let age_ms = newest.map(|t| (now - t).num_milliseconds());
    let state = if rows.is_empty() {
        "off"
    } else if price_feeds().next().is_none() {
        // Only the calendar polled (an empty universe): nothing to be stale yet.
        "ok"
    } else if price_feeds().any(|r| r.consecutive_failures >= 3) {
        "down"
    } else if session_open && age_ms.is_none_or(|a| a > max_age_ms) {
        "stale"
    } else {
        "ok"
    };
    FeedStatus {
        state: state.into(),
        age_ms,
        kinds: rows
            .iter()
            .map(|r| FeedKind {
                kind: r.feed.clone(),
                last_success_at: r.last_success_at,
                consecutive_failures: r.consecutive_failures,
            })
            .collect(),
    }
}

async fn et_date(tx: &mut Tx<'_>, at: DateTime<Utc>) -> Result<NaiveDate, StorageError> {
    Ok(
        sqlx::query_scalar("SELECT ($1::timestamptz AT TIME ZONE 'America/New_York')::date")
            .bind(at)
            .fetch_one(&mut **tx)
            .await?,
    )
}

/// The book's market data connection, as `market_data::symbol_connection` picks one but without
/// a symbol (a fresh real desk has an empty universe), with its quote-age ceiling.
async fn market_connection(
    tx: &mut Tx<'_>,
    account: AccountId,
    env: Environment,
) -> Result<Option<(ConnectionId, i64)>, StorageError> {
    let row: Option<(Uuid, i32)> = sqlx::query_as(
        "SELECT c.connection_id,
                COALESCE((SELECT min(u.max_quote_age_ms) FROM desk.market_universe u
                           WHERE u.tenant_id = c.tenant_id AND u.connection_id = c.connection_id
                             AND u.enabled), $3)
           FROM desk.broker_connection c
          WHERE c.tenant_id = desk.current_tenant() AND c.account_id = $1
            AND c.environment = $2::desk.environment
            AND c.broker = 'alpaca' AND c.support_status <> 'withdrawn'
            AND ($2 = 'paper'
                 OR EXISTS (SELECT 1 FROM desk.live_access l
                             WHERE l.tenant_id = c.tenant_id AND l.account_id = c.account_id
                               AND l.connection_id = c.connection_id))
          ORDER BY c.connection_id
          LIMIT 1",
    )
    .bind(account.as_uuid())
    .bind(env.as_str())
    .bind(i32::try_from(market::staleness::DEFAULT_MAX_QUOTE_AGE_MS).unwrap_or(i32::MAX))
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row.map(|(id, age)| (ConnectionId::from_uuid(id), i64::from(age))))
}

struct WorkerState {
    session_date: Option<NaiveDate>,
    phase: String,
    total: i32,
    done: i32,
    phase_started_at: DateTime<Utc>,
    scan_mode: String,
    live_mode: String,
    seen_at: DateTime<Utc>,
    last_error: Option<String>,
}

async fn worker_state(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
) -> Result<Option<WorkerState>, StorageError> {
    let row = sqlx::query(
        "SELECT session_date, phase, total, done, phase_started_at, scan_mode, live_mode, seen_at,
                last_error
           FROM desk.discovery_state
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1",
    )
    .bind(connection.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    row.map(|r| {
        Ok(WorkerState {
            session_date: r.try_get("session_date")?,
            phase: r.try_get("phase")?,
            total: r.try_get("total")?,
            done: r.try_get("done")?,
            phase_started_at: r.try_get("phase_started_at")?,
            scan_mode: r.try_get("scan_mode")?,
            live_mode: r.try_get("live_mode")?,
            seen_at: r.try_get("seen_at")?,
            last_error: r.try_get("last_error")?,
        })
    })
    .transpose()
}

/// `(mandate, paused, authority)` of the book's active mandates.
async fn active_mandates(
    tx: &mut Tx<'_>,
    account: AccountId,
    env: Environment,
) -> Result<Vec<(MandateId, bool, Authority)>, StorageError> {
    let rows: Vec<(Uuid, bool, String)> = sqlx::query_as(
        "SELECT m.mandate_id, m.paused, v.authority
           FROM desk.mandate m
           JOIN desk.mandate_version v ON v.tenant_id = m.tenant_id AND v.mandate_id = m.mandate_id
                                      AND v.revision = m.active_revision
          WHERE m.tenant_id = desk.current_tenant() AND m.account_id = $1
            AND m.environment = $2::desk.environment
          ORDER BY m.created_at, m.mandate_id",
    )
    .bind(account.as_uuid())
    .bind(env.as_str())
    .fetch_all(&mut **tx)
    .await?;
    rows.into_iter()
        .map(|(id, paused, auth)| Ok((MandateId::from_uuid(id), paused, auth.parse()?)))
        .collect()
}

/// The newest run of the book still in flight; else its newest run, when that was created today
/// (a fixture run's `created_at` is sim time, so a demo's newest run is always shown).
async fn lifecycle(
    tx: &mut Tx<'_>,
    account: AccountId,
    env: Environment,
    now: DateTime<Utc>,
    et_today: NaiveDate,
    today: NaiveDate,
) -> Result<Option<Lifecycle>, StorageError> {
    let in_flight: Option<Uuid> = sqlx::query_scalar(
        "SELECT run_id FROM desk.workflow_run
          WHERE tenant_id = desk.current_tenant() AND account_id = $1
            AND environment = $2::desk.environment
            AND status NOT IN ('Closed','Declined','Abstained')
          ORDER BY substr(display_id, 3)::bigint DESC LIMIT 1",
    )
    .bind(account.as_uuid())
    .bind(env.as_str())
    .fetch_optional(&mut **tx)
    .await?;
    let run = match in_flight {
        Some(id) => crate::runs_read::get(tx, RunId::from_uuid(id), env).await?,
        None => {
            let Some(run) = crate::runs_read::list(tx, account, None, 1)
                .await?
                .items
                .pop()
            else {
                return Ok(None);
            };
            let created = et_date(tx, run.created_at).await?;
            if run.run_source.is_some() && created != today && created != et_today {
                return Ok(None);
            }
            run
        }
    };
    // Only this run's orders and marks (the 5 s poll never walks the account's other runs).
    let item = crate::orders_read::journal_run_at(tx, account, run.run_id, now).await?;
    let mut out = Lifecycle {
        run_id: run.run_id.as_uuid(),
        display_id: run.display_id.clone(),
        symbol: run.market_symbol.clone(),
        status: run.status.as_str().to_string(),
        step: step(run.status).to_string(),
        quantity: None,
        entry_price: None,
        stop_price: None,
        stop_state: "none".into(),
        target_prices: Vec::new(),
        realized_net: None,
        reason_code: run.terminal_reason_code.clone(),
        reason: run.reason.clone(),
    };
    if let Some(j) = item {
        out.symbol = out.symbol.or(Some(j.run.instrument.clone()));
        let orders = &j.run.orders;
        let live = |o: &&crate::orders::OrderSummaryDto| {
            !matches!(
                o.state,
                OrderState::Rejected | OrderState::Expired | OrderState::Canceled
            )
        };
        let entry = orders
            .iter()
            .filter(|o| o.kind == IntentKind::Entry)
            .find(live);
        out.quantity = if j.run.shares_held > 0 {
            Some(Decimal::from(j.run.shares_held))
        } else {
            entry.map(|o| Decimal::from(o.quantity))
        };
        out.entry_price = j
            .avg_entry_price
            .as_deref()
            .and_then(|p| p.parse().ok())
            .or(entry.and_then(|o| o.limit_price))
            .map(price);
        let protective: Vec<_> = orders
            .iter()
            .filter(|o| o.kind == IntentKind::Protective)
            .collect();
        let working = protective.iter().rev().find(|o| is_open(o.state));
        if let Some(stop) = working {
            out.stop_price = stop.stop_price.map(price);
            out.stop_state = if protective.len() > 1 {
                "moved"
            } else {
                "working"
            }
            .into();
        }
        out.target_prices = orders
            .iter()
            .filter(|o| o.kind == IntentKind::Exit)
            .filter(live)
            .filter_map(|o| o.limit_price.map(price))
            .collect();
    }
    // Lost only on the reconciler's own flag (two consecutive "gone" readings).
    let run_ref = run.run_id.to_string();
    let lost = crate::reconcile::list_breaks(tx, account, crate::reconcile::BreakFilter::Open)
        .await?
        .iter()
        .any(|b| {
            b.kind == domain::live::break_kind::UNPROTECTED_POSITION
                && b.details.get("ref").and_then(|r| r.as_str()) == Some(run_ref.as_str())
        });
    if lost {
        out.stop_state = "lost".into();
    }
    // The receipt's own number, only once final.
    if let Some(receipt) = crate::receipts::latest(tx, run.run_id).await? {
        if receipt.get("status").and_then(|s| s.as_str()) == Some("final") {
            out.realized_net = receipt
                .get("net_contribution")
                .and_then(|n| n.as_str())
                .and_then(|n| n.parse().ok());
        }
    }
    Ok(Some(out))
}

/// Working at or on its way to the venue.
fn is_open(state: OrderState) -> bool {
    !matches!(
        state,
        OrderState::Filled | OrderState::Rejected | OrderState::Expired | OrderState::Canceled
    )
}

/// A stored price on the wire as `runs_read` writes amounts: at least two decimals, sub-cent kept.
fn price(value: Decimal) -> Decimal {
    let mut d = value.normalize();
    if d.scale() < 2 {
        d.rescale(2);
    }
    d
}
