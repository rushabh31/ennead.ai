//! Real desk 5.1, 7.3: the daily discovery scan of one connection. Called once per ingest loop
//! iteration, before the poll and independent of its result; spawns `run_scan` under a
//! per-connection advisory try-lock when the connection has no scan for the session date.
//! Frozen by P0 (signatures); bodies are package D's.
//!
//! Inert unless `DESK_DISCOVERY` is exactly `on` (default off: every existing test unaffected).
//! The Alpaca screener, snapshot and asset endpoints have never been exercised against the real
//! service.
use crate::ingest::IngestConfig;
use brokers::alpaca_data::AlpacaDataClient;
use brokers::alpaca_quotes::QuoteHistory;
use brokers::alpaca_screener::{AssetRow, CandidateSource, SnapshotRow};
use brokers::BrokerError;
use calibration::cost::{discovery_spread_bp, SampleSource, SpreadSample};
use chrono::{DateTime, Duration, NaiveDate, NaiveTime, Utc};
use domain::enums::Environment;
use domain::ids::ConnectionId;
use market::discovery::{
    rank, select, CandidateState, Origin, PairResult, Selected, SymbolFacts, BASE_UNIVERSE,
};
use rust_decimal::Decimal;
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use storage::calibration::CalibrationStatus;
use storage::discovery::{self as sd, CandidateRow, NewScan, Phase};
use storage::market_data as md;
use storage::spread::{self, SpreadSampleRow};
use storage::tx::{self, Tx};
use uuid::Uuid;

/// The operator setting `DESK_DISCOVERY`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscoveryMode {
    Off,
    On,
}

impl DiscoveryMode {
    /// Exactly `on` turns it on; anything else (unset, empty, a typo) is off: failing closed.
    pub fn parse(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some("on") => Self::On,
            _ => Self::Off,
        }
    }

    pub fn from_env() -> Self {
        Self::parse(std::env::var("DESK_DISCOVERY").ok().as_deref())
    }
}

/// The venue sources an ingest loop hands to [`tick`]; `IngestConfig::discovery`. None when the
/// ingest has no Alpaca client (fixture sources, tests): discovery is then not called.
#[derive(Clone, Default)]
pub struct DiscoverySources {
    pub source: Option<Arc<dyn CandidateSource>>,
    pub data: Option<Arc<AlpacaDataClient>>,
}

impl DiscoverySources {
    pub fn alpaca(client: Arc<AlpacaDataClient>) -> Self {
        Self {
            source: Some(client.clone()),
            data: Some(client),
        }
    }
}

impl std::fmt::Debug for DiscoverySources {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.source.is_some() {
            "DiscoverySources(set)"
        } else {
            "DiscoverySources(none)"
        })
    }
}

/// What one scan did (printed by `deskctl market discover`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanReport {
    /// None for a dry run, or when the scan already existed for the session date.
    pub scan_id: Option<Uuid>,
    pub considered: i32,
    pub passed_filter: i32,
    pub calibrated: i32,
    pub with_edge: i32,
    pub candidates: Vec<CandidateRow>,
}

/// The screener's `top` (design 5.2).
const SCREENER_TOP: u32 = 50;
/// A failed scan is retried after this long (design 5.5).
const RETRY_AFTER_MINUTES: i64 = 5;
/// The worker's modes are re-recorded at most this often unless they changed.
const MODES_EVERY_SECONDS: i64 = 60;
const VALID_DAYS: u32 = 7;
const SEED: u64 = 42;

/// The text of the per-connection advisory lock key (`hashtextextended(key, 0)`); public so a
/// test can hold the same lock.
pub fn scan_lock_key(connection: ConnectionId) -> String {
    format!("discovery:{}", connection.as_uuid())
}

fn scan_mode_str() -> &'static str {
    match crate::market_scan::ScanMode::from_env() {
        crate::market_scan::ScanMode::Off => "off",
        crate::market_scan::ScanMode::Paper => "paper",
        crate::market_scan::ScanMode::PaperLive => "paper+live",
    }
}

fn live_trading() -> bool {
    std::env::var("DESK_LIVE_TRADING").as_deref() == Ok("enabled")
}

/// The venue's session date at `now` (US Eastern calendar date).
fn local_date(now: DateTime<Utc>) -> NaiveDate {
    now.with_timezone(&crate::calibrate::us_eastern_offset(now.date_naive()))
        .date_naive()
}

/// The connection's environment, read from the database (never a flag). Fails closed: an
/// unreadable row is an error.
async fn environment(tx: &mut Tx<'_>, connection: ConnectionId) -> anyhow::Result<Environment> {
    Ok(sd::connection_environment(tx, connection).await?)
}

/// The default pre-open scan time, US Eastern (`DESK_DISCOVERY_AT`).
const DEFAULT_SCAN_AT: (u32, u32) = (9, 0);

/// `DESK_DISCOVERY_AT` as `HH:MM` (US Eastern); unset or unreadable is the default 09:00, so a typo
/// can never make the scan run at midnight on stale overnight quotes.
pub fn scan_at(value: Option<&str>) -> NaiveTime {
    let default = NaiveTime::from_hms_opt(DEFAULT_SCAN_AT.0, DEFAULT_SCAN_AT.1, 0).expect("valid");
    match value.map(str::trim).filter(|v| !v.is_empty()) {
        None => default,
        Some(v) => NaiveTime::parse_from_str(v, "%H:%M").unwrap_or_else(|_| {
            tracing::warn!(value = v, "DESK_DISCOVERY_AT is not HH:MM; using 09:00");
            default
        }),
    }
}

/// When the scan of session `date` becomes due: `at` US Eastern on that date. A worker that starts
/// later in the session scans at once; never earlier, when IEX quotes are empty or wide and the
/// previous daily bar may be stale.
pub fn scan_due_at(date: NaiveDate, at: NaiveTime) -> DateTime<Utc> {
    let local = date.and_time(at);
    (local
        - Duration::seconds(i64::from(
            crate::calibrate::us_eastern_offset(date).local_minus_utc(),
        )))
    .and_utc()
}

/// Today's session date when a session opens today or is open at `now`; None on a closed day
/// or before the calendar was ingested.
async fn open_session_date(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    now: DateTime<Utc>,
) -> anyhow::Result<Option<NaiveDate>> {
    let today = local_date(now);
    let sessions = md::sessions_between(tx, connection, today, today).await?;
    Ok(sessions
        .iter()
        .find(|s| s.date == today && s.close_at > now)
        .map(|s| s.date))
}

/// One loop tick: records this worker's scan and live modes, and spawns a scan when one is due.
/// Returns at once when `DESK_DISCOVERY` is not `on`. Never blocks on the scan itself.
pub async fn tick(
    pool: &PgPool,
    cfg: &IngestConfig,
    source: Arc<dyn CandidateSource>,
    data: Option<Arc<AlpacaDataClient>>,
    now: DateTime<Utc>,
) -> anyhow::Result<()> {
    if std::env::var("DESK_READ_ONLY").as_deref() == Ok("1") {
        return Ok(());
    }
    let connection = cfg.connection;
    // This worker's own settings, so the status read never guesses another process's.
    {
        let mut t = tx::scoped(pool, cfg.tenant).await?;
        let env = environment(&mut t, connection).await?;
        let scan_mode = scan_mode_str();
        let live_mode = match (live_trading(), env) {
            (true, _) => "enabled",
            (false, Environment::Live) => "exits_only",
            (false, _) => "off",
        };
        let seen = sd::state_row(&mut t, connection).await?;
        let fresh = seen.is_some_and(|r| {
            r.scan_mode == scan_mode
                && r.live_mode == live_mode
                && r.seen_at <= now
                && now - r.seen_at < Duration::seconds(MODES_EVERY_SECONDS)
        });
        if !fresh {
            sd::record_modes(&mut t, connection, scan_mode, live_mode, now).await?;
        }
        t.commit().await?;
    }
    if DiscoveryMode::from_env() == DiscoveryMode::Off {
        return Ok(());
    }

    // Due: the owner's switch is on, a session opens today or is open, no scan for it yet, and
    // a failure of the same date is at least five minutes old.
    {
        let mut t = tx::scoped_read(pool, cfg.tenant).await?;
        let (policy, _) = sd::policy(&mut t, connection).await?;
        if !policy.enabled {
            t.commit().await?;
            return Ok(());
        }
        let Some(date) = open_session_date(&mut t, connection, now).await? else {
            t.commit().await?;
            return Ok(());
        };
        let at = scan_at(std::env::var("DESK_DISCOVERY_AT").ok().as_deref());
        if now < scan_due_at(date, at) {
            t.commit().await?;
            return Ok(());
        }
        if sd::scan_for(&mut t, connection, date).await?.is_some() {
            t.commit().await?;
            // The day's scan exists: the intraday spread re-check may be due (paper only).
            return recheck_tick(pool, cfg, data, now, date).await;
        }
        let state = sd::state_row(&mut t, connection).await?;
        t.commit().await?;
        if let Some(r) = state {
            if r.phase == Phase::Failed
                && r.session_date == Some(date)
                && now - r.phase_started_at < Duration::minutes(RETRY_AFTER_MINUTES)
            {
                return Ok(());
            }
        }
    }

    // Single flight across workers and polls: a session-level try-lock held by the scan task on
    // its own connection.
    let mut lock = pool.acquire().await?;
    let key = scan_lock_key(connection);
    if !sd::try_scan_lock(&mut lock, &key).await? {
        return Ok(());
    }
    let (pool, cfg) = (pool.clone(), cfg.clone());
    tokio::spawn(async move {
        // The scan runs in its own task so a panic in it is caught here (as a JoinError) and the
        // lock below is still released.
        let scan = {
            let (pool, cfg) = (pool.clone(), cfg.clone());
            tokio::spawn(async move { run_scan(&pool, &cfg, source, data, now, false).await })
        };
        match scan.await {
            Ok(Ok(r)) => tracing::info!(
                connection = %cfg.connection.as_uuid(),
                considered = r.considered,
                passed_filter = r.passed_filter,
                calibrated = r.calibrated,
                with_edge = r.with_edge,
                "discovery scan finished"
            ),
            Ok(Err(e)) => tracing::warn!(error = %e, "discovery scan failed"),
            Err(e) => tracing::error!(error = %e, "discovery scan panicked"),
        }
        if !matches!(sd::release_scan_lock(&mut lock, &key).await, Ok(true)) {
            // The session lock ends with the connection: close it rather than return it.
            drop(lock.detach());
        }
    });
    Ok(())
}

#[allow(clippy::too_many_arguments)] // a private writer of one row's columns; a struct would only rename them
async fn set_state(
    pool: &PgPool,
    cfg: &IngestConfig,
    dry_run: bool,
    date: NaiveDate,
    phase: Phase,
    total: usize,
    done: usize,
    error: Option<&str>,
) -> anyhow::Result<()> {
    if dry_run {
        return Ok(());
    }
    let mut t = tx::scoped(pool, cfg.tenant).await?;
    sd::set_state(
        &mut t,
        cfg.connection,
        Some(date),
        phase,
        i32::try_from(total)?,
        i32::try_from(done)?,
        error,
    )
    .await?;
    t.commit().await?;
    Ok(())
}

/// Runs one scan now (sources, filter, universe sync, calibrate, rank, record). `dry_run` writes
/// nothing and returns the ranked list.
pub async fn run_scan(
    pool: &PgPool,
    cfg: &IngestConfig,
    source: Arc<dyn CandidateSource>,
    data: Option<Arc<AlpacaDataClient>>,
    now: DateTime<Utc>,
    dry_run: bool,
) -> anyhow::Result<ScanReport> {
    let (date, existing) = {
        let mut t = tx::scoped_read(pool, cfg.tenant).await?;
        let date = open_session_date(&mut t, cfg.connection, now)
            .await?
            .unwrap_or_else(|| local_date(now));
        let existing = sd::scan_for(&mut t, cfg.connection, date).await?;
        let rows = match &existing {
            Some(s) => sd::candidates(&mut t, s.scan_id).await?,
            None => Vec::new(),
        };
        t.commit().await?;
        (date, existing.map(|s| (s, rows)))
    };
    // One scan per connection and session date: a second run writes nothing.
    if let Some((s, candidates)) = existing {
        return Ok(ScanReport {
            scan_id: None,
            considered: s.considered,
            passed_filter: s.passed_filter,
            calibrated: s.calibrated,
            with_edge: s.with_edge,
            candidates,
        });
    }
    match scan_body(pool, cfg, source, data, now, dry_run, date).await {
        Ok(r) => Ok(r),
        Err(e) => {
            let mut msg = e.to_string();
            msg.truncate(500);
            if let Err(e2) =
                set_state(pool, cfg, dry_run, date, Phase::Failed, 0, 0, Some(&msg)).await
            {
                tracing::warn!(error = %e2, "discovery state");
            }
            Err(e)
        }
    }
}

fn venue_symbol(s: &str) -> Option<String> {
    let s = s.trim().to_uppercase();
    market::universe::is_venue_symbol(&s).then_some(s)
}

/// `(ask - bid) / mid * 10000`; None for a missing, crossed or zero quote.
fn spread_bp(bid: Option<Decimal>, ask: Option<Decimal>) -> Option<Decimal> {
    let (bid, ask) = (bid?, ask?);
    if bid <= Decimal::ZERO || ask < bid {
        return None;
    }
    let mid = (bid + ask) / Decimal::TWO;
    Some(((ask - bid) / mid * Decimal::from(10_000)).round_dp(4))
}

/// The New York instants (minutes after midnight) the discovery spread samples (finding-edge 3.3).
const SPREAD_INSTANTS: [u16; 3] = [630, 720, 900];
/// The discovery spread reads the samples of this many completed sessions.
const SPREAD_SESSIONS: usize = 5;
/// How often one throttled quote request is asked again before the scan falls back.
const THROTTLE_RETRIES: usize = 5;

/// Finding-edge 3.3: the full spread of each of `symbols` from historical quote samples of the
/// last five completed sessions (stored samples are reused; missing ones are asked of the venue
/// and stored unless `dry_run`). A symbol with too few samples maps to None (NO_DATA, fail
/// closed). Returns None, and the scan keeps the snapshot rule, when there is no data client or
/// the venue refuses or fails the calendar or any quote request. Alpaca's historical quotes
/// endpoint was never exercised against the real service.
async fn measured_spreads(
    pool: &PgPool,
    cfg: &IngestConfig,
    data: Option<&AlpacaDataClient>,
    symbols: &[String],
    date: NaiveDate,
    dry_run: bool,
) -> anyhow::Result<Option<BTreeMap<String, Option<Decimal>>>> {
    let Some(data) = data else {
        return Ok(None);
    };
    let from = date - Duration::days(14);
    let days = match data.calendar(from, date - Duration::days(1)).await {
        Ok(days) => days,
        Err(e) => {
            tracing::warn!(error = %e, "discovery spread: calendar unavailable, snapshot rule");
            return Ok(None);
        }
    };
    let mut sessions = Vec::new();
    for day in days.iter().filter(|d| d.date >= from && d.date < date) {
        sessions.push(
            market::session::session_at_offset(day, crate::calibrate::us_eastern_offset(day.date))
                .map_err(|e| anyhow::anyhow!("calendar {}: {e}", day.date))?,
        );
    }
    sessions.sort_by_key(|s| s.date);
    let sessions = &sessions[sessions.len().saturating_sub(SPREAD_SESSIONS)..];
    let (Some(first), Some(last)) = (sessions.first(), sessions.last()) else {
        return Ok(None);
    };
    let feed = {
        let mut t = tx::scoped_read(pool, cfg.tenant).await?;
        let feed = md::universe_feed(&mut t, cfg.connection).await?;
        t.commit().await?;
        feed
    };
    let source = if feed == "sip" {
        SampleSource::HistorySip
    } else {
        SampleSource::HistoryIex
    };
    let mut out = BTreeMap::new();
    for symbol in symbols {
        let mut all = {
            let mut t = tx::scoped_read(pool, cfg.tenant).await?;
            let s = spread::samples(&mut t, cfg.connection, symbol, first.date, last.date).await?;
            t.commit().await?;
            s
        };
        let have: BTreeSet<(NaiveDate, u16)> =
            all.iter().map(|s| (s.session, s.instant_min)).collect();
        let mut rows = Vec::new();
        for s in sessions {
            for m in SPREAD_INSTANTS {
                let at = scan_due_at(
                    s.date,
                    NaiveTime::from_hms_opt(u32::from(m / 60), u32::from(m % 60), 0)
                        .expect("valid instant"),
                );
                // An early close has no quotes at a later instant.
                if have.contains(&(s.date, m)) || at >= s.close_at {
                    continue;
                }
                // A rate limit waits and asks again (the first scan makes ~15 calls a symbol);
                // anything else falls back to the snapshot rule.
                let mut answer = data.sample(symbol, at, &feed).await;
                for _ in 0..THROTTLE_RETRIES {
                    let Err(BrokerError::Throttled { retry_after_ms }) = answer else {
                        break;
                    };
                    tokio::time::sleep(std::time::Duration::from_millis(
                        retry_after_ms.clamp(250, 60_000),
                    ))
                    .await;
                    answer = data.sample(symbol, at, &feed).await;
                }
                let q = match answer {
                    Ok(Some(q)) => q,
                    Ok(None) => {
                        tracing::warn!(feed, "discovery spread: quotes not served, snapshot rule");
                        return Ok(None);
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "discovery spread: quotes failed, snapshot rule");
                        return Ok(None);
                    }
                };
                // No valid quote in the minute is no sample.
                // shortcut: such a slot is asked again on each scan; store a marker if calls matter.
                let Some(bp) = q.half_spread_bp else { continue };
                all.push(SpreadSample {
                    session: s.date,
                    instant_min: m,
                    half_spread_bp: bp,
                    source,
                });
                rows.push(SpreadSampleRow {
                    symbol: symbol.clone(),
                    session_date: s.date,
                    instant_min: m,
                    sampled_at: at,
                    half_spread_bp: bp,
                    quotes: q.quotes,
                    source: "history".into(),
                });
            }
        }
        if !dry_run && !rows.is_empty() {
            let mut t = tx::scoped(pool, cfg.tenant).await?;
            spread::record_samples(&mut t, cfg.connection, &feed, &rows).await?;
            t.commit().await?;
        }
        out.insert(
            symbol.clone(),
            discovery_spread_bp(&all).map(|s| s.round_dp(4)),
        );
    }
    Ok(Some(out))
}

/// Enough stored calibration bars: at least one method window of sessions on this connection.
async fn has_history(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    symbol: &str,
) -> anyhow::Result<bool> {
    let p = calibration::MethodParams::default();
    let need = i64::from(p.selection_sessions + p.evaluation_sessions);
    Ok(sd::history_sessions(tx, connection, symbol).await? >= need)
}

/// Firm review #2 (owner decision 2026-12-03): research on 1-minute bars is frozen. A version
/// whose manifest `horizon` is "Intraday" gets no new scheduled calibration; its stored ones and
/// their approvals are untouched and still rank until they expire. The manual `deskctl calibrate`
/// is not a schedule and is not frozen.
pub fn research_frozen(m: &strategy::StrategyManifest) -> bool {
    m.horizon == "Intraday"
}

/// What the daily retest does with the Market versions the following mandates may run. The
/// minute-bar job gets none: every family it replays is frozen.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Schedule {
    /// Ranked from stored calibrations, as before the freeze: every minute-engine version.
    pub rank: Vec<String>,
    /// Calibrated by `calibrate_daily` (paper evidence only; never ranked here).
    pub daily: Vec<String>,
    /// The pooled ones among `daily` (D-P): due on their own `desk.pooled_calibration` rows,
    /// never per symbol.
    pub pooled: Vec<String>,
}

/// The [`Schedule`] of the `followed` version ids among the Market `manifests`. Pure. The pooled
/// `gap-drift@1` is scheduled with the daily versions: `calibrate_daily` calibrates it over the group.
pub fn schedule(manifests: &[strategy::StrategyManifest], followed: &BTreeSet<String>) -> Schedule {
    let mut s = Schedule::default();
    for m in manifests
        .iter()
        .filter(|m| followed.contains(&m.strategy_version_id))
    {
        let id = m.strategy_version_id.clone();
        let imp = m.implementation.as_str();
        if crate::calibrate_daily::DAILY_IMPLEMENTATIONS.contains(&imp)
            || crate::calibrate_daily::POOLED_IMPLEMENTATIONS.contains(&imp)
        {
            if !research_frozen(m) {
                if crate::calibrate_daily::POOLED_IMPLEMENTATIONS.contains(&imp) {
                    s.pooled.push(id.clone());
                }
                s.daily.push(id);
            }
        } else if research_frozen(m) {
            s.rank.push(id);
        }
    }
    s
}

/// The [`schedule`] of the Market versions the active mandates of the connection that follow
/// discovery may run: `MandateState.strategies`, the list a Market run uses (every Market version
/// on paper, the pinned twins on live). Also the account and environment of those mandates (the
/// connection's), whose measured slippage feeds the cost model; `None` when none follows.
async fn following_versions(
    pool: &PgPool,
    cfg: &IngestConfig,
    strategies_dir: &std::path::Path,
) -> anyhow::Result<(Schedule, Option<(domain::ids::AccountId, Environment)>)> {
    let market =
        strategy::manifest::load_manifests_for(strategies_dir, domain::live::RunSource::Market)
            .map_err(|e| anyhow::anyhow!("strategy manifests: {e}"))?;
    let mut t = tx::scoped_read(pool, cfg.tenant).await?;
    let mut followed = BTreeSet::new();
    let mut fills = None;
    for m in storage::scan::scannable_mandates(&mut t, cfg.connection).await? {
        if !sd::follows(&mut t, m).await? {
            continue;
        }
        let state = storage::research::mandate_state(&mut t, m, None, None).await?;
        fills = Some((state.account_id, state.environment));
        followed.extend(state.strategies);
    }
    t.commit().await?;
    Ok((schedule(&market, &followed), fills))
}

/// Calibrations that may be shown for a pair: not expired, revoked, suspended, superseded or of a
/// stale manifest.
fn shown(status: CalibrationStatus) -> bool {
    matches!(
        status,
        CalibrationStatus::Draft | CalibrationStatus::Approved | CalibrationStatus::Unsupported
    )
}

#[allow(clippy::too_many_lines)]
async fn scan_body(
    pool: &PgPool,
    cfg: &IngestConfig,
    source: Arc<dyn CandidateSource>,
    data: Option<Arc<AlpacaDataClient>>,
    now: DateTime<Utc>,
    dry_run: bool,
    date: NaiveDate,
) -> anyhow::Result<ScanReport> {
    let connection = cfg.connection;
    // The finish time is `now` plus the scan's own duration (it can run for minutes).
    let started = std::time::Instant::now();
    let strategies_dir = std::env::var("DESK_STRATEGIES_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("strategies"));

    // Sources.
    set_state(pool, cfg, dry_run, date, Phase::Sources, 4, 0, None).await?;
    let (policy, revision, env, proposals, universe) = {
        let mut t = tx::scoped_read(pool, cfg.tenant).await?;
        let (policy, revision) = sd::policy(&mut t, connection).await?;
        let env = environment(&mut t, connection).await?;
        let proposals = sd::proposals(&mut t, connection, date).await?;
        let universe = md::universe(&mut t, connection).await?.symbols().to_vec();
        t.commit().await?;
        (policy, revision, env, proposals, universe)
    };
    let mut status: BTreeMap<String, String> = BTreeMap::new();
    let mut origins: BTreeMap<String, BTreeSet<Origin>> = BTreeMap::new();
    let mut add = |s: &str, o: Origin| {
        if let Some(s) = venue_symbol(s) {
            origins.entry(s).or_default().insert(o);
        }
    };
    for s in BASE_UNIVERSE {
        add(s, Origin::Base);
    }
    status.insert("base".into(), "ok".into());
    for s in &policy.pins {
        add(s, Origin::Pin);
    }
    for s in &proposals {
        add(s, Origin::Agent);
    }
    let agent = if proposals.is_empty() { "none" } else { "ok" };
    status.insert("agent".into(), agent.into());
    let screener = if !policy.use_screener {
        "off"
    } else {
        match source.most_actives(SCREENER_TOP).await {
            Ok(rows) => {
                for r in &rows {
                    add(&r.symbol, Origin::Screener);
                }
                "ok"
            }
            Err(e) => {
                tracing::warn!(error = %e, "discovery source screener unavailable");
                "unavailable"
            }
        }
    };
    status.insert("screener".into(), screener.into());
    set_state(pool, cfg, dry_run, date, Phase::Sources, 4, 3, None).await?;

    // Facts. A missing fact stays None (the filter fails closed on it).
    let symbols: Vec<String> = origins.keys().cloned().collect();
    let assets: BTreeMap<String, AssetRow> = match source.assets().await {
        Ok(rows) => {
            status.insert("assets".into(), "ok".into());
            rows.into_iter().map(|a| (a.symbol.clone(), a)).collect()
        }
        Err(e) => {
            tracing::warn!(error = %e, "discovery source assets unavailable");
            status.insert("assets".into(), "unavailable".into());
            BTreeMap::new()
        }
    };
    let snaps: BTreeMap<String, SnapshotRow> = match source.snapshots(&symbols).await {
        Ok(rows) => {
            status.insert("snapshots".into(), "ok".into());
            rows.into_iter().map(|s| (s.symbol.clone(), s)).collect()
        }
        Err(e) => {
            tracing::warn!(error = %e, "discovery source snapshots unavailable");
            status.insert("snapshots".into(), "unavailable".into());
            BTreeMap::new()
        }
    };
    // A scan without asset or snapshot facts would skip every symbol as NO_DATA and then empty
    // the crew rows: fail instead (retried in five minutes, design 5.5).
    let missing: Vec<&str> = ["assets", "snapshots"]
        .into_iter()
        .filter(|k| status.get(*k).map(String::as_str) != Some("ok"))
        .collect();
    if !missing.is_empty() {
        anyhow::bail!(
            "{} did not load from Alpaca.",
            match missing.as_slice() {
                ["assets"] => "The asset list",
                ["snapshots"] => "Prices and volume",
                _ => "The asset list and prices",
            }
        );
    }
    // Measured spread (3.3) for the symbols the earlier checks keep; the rest skip before spread.
    let to_sample: Vec<String> = symbols
        .iter()
        .filter(|s| !policy.excludes.contains(s))
        .filter(|s| {
            assets
                .get(*s)
                .is_some_and(|a| a.tradable && a.active && a.exchange != "OTC")
        })
        .cloned()
        .collect();
    let measured = measured_spreads(pool, cfg, data.as_deref(), &to_sample, date, dry_run).await?;
    let spread_status = if measured.is_some() {
        "samples"
    } else {
        "snapshot"
    };
    status.insert("spread".into(), spread_status.into());
    let mut facts = Vec::with_capacity(symbols.len());
    {
        let mut t = tx::scoped_read(pool, cfg.tenant).await?;
        // Intraday spread re-checks of the most recent earlier session: paper only (never read for
        // a live connection; spec 2026-12-04-intraday-spread-recheck-design).
        let rechecks = if env == Environment::Paper {
            sd::recheck_spreads_before(&mut t, connection, date).await?
        } else {
            BTreeMap::new()
        };
        for (symbol, o) in &origins {
            let asset = assets.get(symbol);
            let snap = snaps.get(symbol);
            facts.push(SymbolFacts {
                symbol: symbol.clone(),
                name: asset.map(|a| a.name.clone()).filter(|n| !n.is_empty()),
                origins: o.clone(),
                tradable: asset.map(|a| a.tradable),
                listed: asset.map(|a| a.active && a.exchange != "OTC"),
                last_price: snap.and_then(|s| s.last_price),
                prev_dollar_volume: snap
                    .and_then(|s| Some((s.prev_close? * s.prev_volume?).round_dp(2))),
                spread_bp: match &measured {
                    Some(m) => m.get(symbol).copied().flatten(),
                    None => snap.and_then(|s| spread_bp(s.bid, s.ask)),
                },
                recheck_spread_bp: rechecks.get(symbol).copied(),
                has_history: has_history(&mut t, connection, symbol).await?,
            });
        }
        t.commit().await?;
    }
    set_state(pool, cfg, dry_run, date, Phase::Sources, 4, 4, None).await?;

    // Filter.
    let considered = facts.len();
    set_state(pool, cfg, dry_run, date, Phase::Filter, considered, 0, None).await?;
    let selected = select(&policy, facts.clone());
    let watch: Vec<String> = selected.watch.iter().map(|f| f.symbol.clone()).collect();
    set_state(
        pool,
        cfg,
        dry_run,
        date,
        Phase::Filter,
        considered,
        considered,
        None,
    )
    .await?;

    // Universe. Paper: the whole watchlist. Live (D2): storage adds only symbols with a
    // person-approved calibration and refuses the rest; nothing here decides that.
    set_state(
        pool,
        cfg,
        dry_run,
        date,
        Phase::Backfill,
        watch.len(),
        0,
        None,
    )
    .await?;
    if !dry_run {
        let mut t = tx::scoped(pool, cfg.tenant).await?;
        match sd::sync_discovery_universe_for(&mut t, connection, &watch, now, live_trading()).await
        {
            Ok(changed) => {
                t.commit().await?;
                status.insert("universe".into(), format!("{changed} changed"));
            }
            // A live refusal leaves the live universe as it was; the scan still records the list.
            Err(e) if env == Environment::Live => {
                drop(t);
                tracing::warn!(error = %e, "discovery: live universe unchanged");
                status.insert("universe".into(), "refused".into());
            }
            Err(e) => return Err(e.into()),
        }
    }
    set_state(
        pool,
        cfg,
        dry_run,
        date,
        Phase::Backfill,
        watch.len(),
        watch.len(),
        None,
    )
    .await?;

    // Calibrate: one daily job for every symbol that needs it, so the family and the Bonferroni
    // level are computed over the whole batch (5.4). The minute-bar job is never scheduled: its
    // families are frozen (firm review #2), their stored calibrations still rank below.
    let (versions, fills) = following_versions(pool, cfg, &strategies_dir).await?;
    let has_hist: BTreeSet<&str> = selected
        .watch
        .iter()
        .filter(|f| f.has_history)
        .map(|f| f.symbol.as_str())
        .collect();
    let mut need = Vec::new();
    let mut watched = Vec::new();
    for symbol in &watch {
        // Live: never backfill a symbol the live ingest does not already list.
        if env == Environment::Live
            && !universe.contains(symbol)
            && !has_hist.contains(symbol.as_str())
        {
            continue;
        }
        watched.push(symbol.clone());
        let views = storage::calibration::list(
            pool,
            cfg.tenant,
            storage::calibration::ListFilter {
                symbol: Some(symbol.clone()),
                ..Default::default()
            },
            now,
        )
        .await?;
        let valid = |v: &str| {
            views.iter().any(|c| {
                c.row.strategy_version_id == v
                    && shown(c.status)
                    && c.row.valid_until > now + Duration::days(1)
            })
        };
        if !versions
            .daily
            .iter()
            .filter(|v| !versions.pooled.contains(v))
            .all(|v| valid(v))
        {
            need.push(symbol.clone());
        }
    }
    // A pooled version is due on its own rows; then the whole watched group is recalibrated.
    let mut pooled_due = false;
    if !versions.pooled.is_empty() {
        let mut t = tx::scoped_read(pool, cfg.tenant).await?;
        for v in &versions.pooled {
            let after = now + Duration::days(1);
            pooled_due |= !storage::pooled_calibration::fresh(&mut t, v, after).await?;
        }
        t.commit().await?;
    }
    if pooled_due && need.is_empty() {
        need = watched;
    }
    set_state(
        pool,
        cfg,
        dry_run,
        date,
        Phase::Calibrate,
        need.len(),
        0,
        None,
    )
    .await?;
    // Daily versions (paper evidence, never ranked here): a failure is reported, not fatal, as
    // ranking does not read their calibrations.
    let calibrate = if versions.rank.is_empty() && versions.daily.is_empty() {
        "skipped: no mandate follows discovery".to_owned()
    } else if versions.daily.is_empty() || env != Environment::Paper {
        // Daily calibrations are paper evidence; the peer group is never backfilled for live.
        "ok: 1-minute research frozen".to_owned()
    } else if need.is_empty() {
        "ok: nothing due".to_owned()
    } else {
        let to = date.pred_opt().unwrap_or(date);
        let args = crate::calibrate_daily::CalibrateDailyArgs {
            tenant: cfg.tenant,
            connection,
            versions: versions.daily.clone(),
            seed: SEED,
            valid_days: VALID_DAYS,
            dry_run,
            fills,
        };
        let data = data.as_deref().filter(|_| !dry_run);
        let from = to - chrono::Days::new(crate::calibrate_daily::DEFAULT_LOOKBACK_DAYS);
        match crate::calibrate_daily::job(pool, data, &strategies_dir, args, &need, from, to).await
        {
            Ok(r) => format!("ok: {} pairs", r.pairs.len()),
            Err(e) => {
                tracing::warn!(error = %e, "discovery daily calibration failed");
                "failed: daily calibration did not finish".to_owned()
            }
        }
    };
    status.insert("calibrate".into(), calibrate);
    set_state(
        pool,
        cfg,
        dry_run,
        date,
        Phase::Calibrate,
        need.len(),
        need.len(),
        None,
    )
    .await?;

    // Rank from the stored calibrations of the following mandates' versions.
    set_state(pool, cfg, dry_run, date, Phase::Rank, watch.len(), 0, None).await?;
    let mut pairs = Vec::new();
    let mut valid_until: BTreeMap<String, DateTime<Utc>> = BTreeMap::new();
    for symbol in &watch {
        let views = storage::calibration::list(
            pool,
            cfg.tenant,
            storage::calibration::ListFilter {
                symbol: Some(symbol.clone()),
                ..Default::default()
            },
            now,
        )
        .await?;
        for v in &versions.rank {
            // Newest first: the first shown one is the pair's current calibration.
            let Some(c) = views
                .iter()
                .find(|c| &c.row.strategy_version_id == v && shown(c.status))
            else {
                continue;
            };
            let id = c.row.calibration_id.to_string();
            valid_until.insert(id.clone(), c.row.valid_until);
            pairs.push(PairResult {
                symbol: symbol.clone(),
                strategy_version_id: v.clone(),
                calibration_id: id,
                model_support: c.row.model_support,
                support_reasons: c.row.support_reasons.clone(),
                score_bp: c.row.score_bp(),
                ev_net: c.row.ev_net,
                es95: c.row.es95,
                lower_bound: c.row.lower_bound,
            });
        }
    }
    let ranked = rank(&selected.watch, &pairs);
    let calibrated = watch
        .iter()
        .filter(|s| pairs.iter().any(|p| &p.symbol == *s))
        .count();
    let with_edge = ranked
        .iter()
        .filter(|r| r.state == CandidateState::Eligible)
        .count();

    let by_symbol: BTreeMap<&str, &SymbolFacts> = facts_of(&selected)
        .map(|f| (f.symbol.as_str(), f))
        .collect();
    let mut candidates = Vec::new();
    for r in &ranked {
        let f = by_symbol.get(r.symbol.as_str()).copied();
        let best = r.best.as_ref();
        candidates.push(CandidateRow {
            symbol: r.symbol.clone(),
            name: f.and_then(|f| f.name.clone()),
            origins: f.map(origin_strings).unwrap_or_default(),
            rank: i32::try_from(r.rank)?,
            state: match r.state {
                CandidateState::Eligible => "eligible".into(),
                CandidateState::Skipped => "skipped".into(),
            },
            reason_code: r.reason_code.clone(),
            last_price: f.and_then(|f| f.last_price),
            prev_dollar_volume: f.and_then(|f| f.prev_dollar_volume),
            spread_bp: f.and_then(|f| f.spread_bp),
            calibration_id: best.and_then(|b| b.calibration_id.parse().ok()),
            strategy_version_id: best.map(|b| b.strategy_version_id.clone()),
            score_bp: best.and_then(|b| b.score_bp),
            ev_net: best.and_then(|b| b.ev_net),
            es95: best.and_then(|b| b.es95),
            lower_bound: best.and_then(|b| b.lower_bound),
            valid_until: best.and_then(|b| valid_until.get(&b.calibration_id).copied()),
        });
    }
    // The filter's skips follow, so the list explains every symbol considered.
    let mut next = candidates.len();
    for (f, skip) in &selected.skipped {
        next += 1;
        candidates.push(CandidateRow {
            symbol: f.symbol.clone(),
            name: f.name.clone(),
            origins: origin_strings(f),
            rank: i32::try_from(next)?,
            state: "skipped".into(),
            reason_code: serde_json::to_value(skip)?.as_str().map(str::to_owned),
            last_price: f.last_price,
            prev_dollar_volume: f.prev_dollar_volume,
            spread_bp: f.spread_bp,
            calibration_id: None,
            strategy_version_id: None,
            score_bp: None,
            ev_net: None,
            es95: None,
            lower_bound: None,
            valid_until: None,
        });
    }
    // Informational only: `record_scan` computes the stored digest itself.
    let digest = domain::digest::canonical_digest(&serde_json::json!({
        "policy": policy,
        "facts": facts_of(&selected).collect::<Vec<_>>(),
        "ranked": ranked,
    }));
    let mut report = ScanReport {
        scan_id: None,
        considered: i32::try_from(considered)?,
        passed_filter: i32::try_from(watch.len())?,
        calibrated: i32::try_from(calibrated)?,
        with_edge: i32::try_from(with_edge)?,
        candidates,
    };
    if !dry_run {
        let mut t = tx::scoped(pool, cfg.tenant).await?;
        let id = sd::record_scan(
            &mut t,
            connection,
            NewScan {
                session_date: date,
                policy_revision: revision,
                policy: policy.clone(),
                source_status: status,
                considered: report.considered,
                passed_filter: report.passed_filter,
                calibrated: report.calibrated,
                with_edge: report.with_edge,
                digest,
                finished_at: now + Duration::from_std(started.elapsed()).unwrap_or_default(),
                candidates: report.candidates.clone(),
            },
        )
        .await?;
        t.commit().await?;
        report.scan_id = Some(id);
    }
    set_state(
        pool,
        cfg,
        dry_run,
        date,
        Phase::Done,
        watch.len(),
        watch.len(),
        None,
    )
    .await?;
    Ok(report)
}

fn facts_of(s: &Selected) -> impl Iterator<Item = &SymbolFacts> {
    s.watch.iter().chain(s.skipped.iter().map(|(f, _)| f))
}

fn origin_strings(f: &SymbolFacts) -> Vec<String> {
    f.origins
        .iter()
        .filter_map(|o| serde_json::to_value(o).ok()?.as_str().map(str::to_owned))
        .collect()
}

// ---------- intraday spread re-check (spec 2026-12-04-intraday-spread-recheck-design) ----------

/// Re-check slots, minutes after midnight New York time: hourly from 10:30 to 14:30.
pub const RECHECK_SLOTS: [i16; 5] = [630, 690, 750, 810, 870];
/// Most SPREAD_WIDE symbols re-checked per slot, in scan rank order (about 120 quote calls).
const RECHECK_MAX_SYMBOLS: usize = 10;
/// One-minute quote samples per symbol, every five minutes over the last hour.
const RECHECK_INSTANTS: i64 = 12;
const RECHECK_STEP_MINUTES: i64 = 5;

/// The re-check slot due at `now` for a session closing at `close_at`: the slot that started within
/// the last hour, while the session is open. Pure.
pub fn recheck_slot(now: DateTime<Utc>, close_at: DateTime<Utc>) -> Option<i16> {
    use chrono::Timelike;
    if now >= close_at {
        return None;
    }
    let local = now.with_timezone(&crate::calibrate::us_eastern_offset(local_date(now)));
    let minute = i16::try_from(local.hour() * 60 + local.minute()).ok()?;
    RECHECK_SLOTS
        .iter()
        .copied()
        .find(|slot| minute >= *slot && minute < *slot + 60)
}

/// Spawns the slot's re-check when one is due: a paper connection with a data client, the session
/// open, the slot not yet recorded. Single flight under the scan lock. Never blocks on it.
async fn recheck_tick(
    pool: &PgPool,
    cfg: &IngestConfig,
    data: Option<Arc<AlpacaDataClient>>,
    now: DateTime<Utc>,
    date: NaiveDate,
) -> anyhow::Result<()> {
    let Some(data) = data else {
        return Ok(());
    };
    let connection = cfg.connection;
    let slot = {
        let mut t = tx::scoped_read(pool, cfg.tenant).await?;
        if environment(&mut t, connection).await? != Environment::Paper {
            t.commit().await?;
            return Ok(());
        }
        let sessions = md::sessions_between(&mut t, connection, date, date).await?;
        let Some(session) = sessions.iter().find(|s| s.date == date && s.open_at <= now) else {
            t.commit().await?;
            return Ok(());
        };
        let Some(slot) = recheck_slot(now, session.close_at) else {
            t.commit().await?;
            return Ok(());
        };
        let done = sd::recheck_slot_done(&mut t, connection, date, slot).await?;
        t.commit().await?;
        if done {
            return Ok(());
        }
        slot
    };
    let mut lock = pool.acquire().await?;
    let key = scan_lock_key(connection);
    if !sd::try_scan_lock(&mut lock, &key).await? {
        return Ok(());
    }
    let (pool, cfg) = (pool.clone(), cfg.clone());
    tokio::spawn(async move {
        let run = {
            let (pool, cfg) = (pool.clone(), cfg.clone());
            tokio::spawn(
                async move { run_recheck(&pool, &cfg, data.as_ref(), now, date, slot).await },
            )
        };
        match run.await {
            Ok(Ok((checked, passed))) => tracing::info!(
                connection = %cfg.connection.as_uuid(),
                slot,
                checked,
                passed,
                "spread re-check finished"
            ),
            Ok(Err(e)) => tracing::warn!(error = %e, slot, "spread re-check failed"),
            Err(e) => tracing::error!(error = %e, slot, "spread re-check panicked"),
        }
        if !matches!(sd::release_scan_lock(&mut lock, &key).await, Ok(true)) {
            drop(lock.detach());
        }
    });
    Ok(())
}

/// Re-measures today's SPREAD_WIDE candidates (rank order, at most 10, none that already passed
/// today) on the last hour of quotes and records the slot. A symbol whose quotes fail or are too
/// few records no spread (fails closed). Returns (checked, passed).
pub async fn run_recheck(
    pool: &PgPool,
    cfg: &IngestConfig,
    data: &dyn QuoteHistory,
    now: DateTime<Utc>,
    date: NaiveDate,
    slot: i16,
) -> anyhow::Result<(usize, usize)> {
    let connection = cfg.connection;
    let (policy, feed, symbols) = {
        let mut t = tx::scoped_read(pool, cfg.tenant).await?;
        let (policy, _) = sd::policy(&mut t, connection).await?;
        let feed = md::universe_feed(&mut t, connection).await?;
        // Checked again under the scan lock: another tick may have finished this slot meanwhile.
        let scan = match sd::scan_for(&mut t, connection, date).await? {
            Some(scan) if !sd::recheck_slot_done(&mut t, connection, date, slot).await? => scan,
            _ => {
                t.commit().await?;
                return Ok((0, 0));
            }
        };
        let passed = sd::passed_rechecks_on(&mut t, connection, date).await?;
        let mut wide: Vec<CandidateRow> = sd::candidates(&mut t, scan.scan_id)
            .await?
            .into_iter()
            .filter(|c| c.reason_code.as_deref() == Some("SPREAD_WIDE"))
            .filter(|c| !passed.contains(&c.symbol) && !policy.excludes.contains(&c.symbol))
            .collect();
        t.commit().await?;
        wide.sort_by_key(|c| c.rank);
        let symbols: Vec<String> = wide
            .into_iter()
            .take(RECHECK_MAX_SYMBOLS)
            .map(|c| c.symbol)
            .collect();
        (policy, feed, symbols)
    };
    let mut rows = Vec::with_capacity(symbols.len());
    for symbol in &symbols {
        let mut half = Vec::new();
        for k in 1..=RECHECK_INSTANTS {
            let at = now - Duration::minutes(k * RECHECK_STEP_MINUTES);
            let mut answer = data.sample(symbol, at, &feed).await;
            for _ in 0..THROTTLE_RETRIES {
                let Err(BrokerError::Throttled { retry_after_ms }) = answer else {
                    break;
                };
                tokio::time::sleep(std::time::Duration::from_millis(
                    retry_after_ms.clamp(250, 60_000),
                ))
                .await;
                answer = data.sample(symbol, at, &feed).await;
            }
            match answer {
                Ok(Some(q)) => half.extend(q.half_spread_bp),
                Ok(None) => {}
                Err(e) => {
                    tracing::warn!(error = %e, symbol, "spread re-check: quotes failed");
                    half.clear();
                    break;
                }
            }
        }
        let spread = calibration::cost::recheck_spread_bp(&half).map(|s| s.round_dp(4));
        rows.push(sd::RecheckRow {
            symbol: symbol.clone(),
            spread_bp: spread,
            samples: i32::try_from(half.len()).unwrap_or(i32::MAX),
            passed: spread.is_some_and(|s| s <= policy.max_spread_bp),
        });
    }
    let passed = rows.iter().filter(|r| r.passed).count();
    let mut t = tx::scoped(pool, cfg.tenant).await?;
    sd::record_rechecks(&mut t, connection, date, slot, now, &rows).await?;
    t.commit().await?;
    Ok((rows.len(), passed))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SW2 INT, firm review #2 (owner decisions 2026-12-03): a following paper mandate ranks every
    /// minute-engine Market version (the list its Market runs use) from stored calibrations, but
    /// the daily retest schedules no new 1-minute calibration; its daily versions are scheduled.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_following_paper_mandate_schedules_daily_versions_and_no_1_minute_research(
        owner: PgPool,
    ) {
        let t = storage::testkit::seeded(&owner).await;
        let conn: uuid::Uuid = sqlx::query_scalar(
            "SELECT c.connection_id FROM desk.broker_connection c JOIN desk.mandate m
               ON m.account_id = c.account_id AND m.environment = c.environment
              WHERE m.mandate_id = $1 LIMIT 1",
        )
        .bind(t.ids.mandate.as_uuid())
        .fetch_one(&owner)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO desk.mandate_discovery (tenant_id, mandate_id, follow_discovery, updated_by)
             VALUES ($1, $2, true, $3)",
        )
        .bind(t.ids.tenant.as_uuid())
        .bind(t.ids.mandate.as_uuid())
        .bind(t.ids.user.as_uuid())
        .execute(&owner)
        .await
        .unwrap();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../strategies");
        let worker = storage::testkit::role_pool(&owner, "desk_worker").await;
        let cfg = IngestConfig::new(t.ids.tenant, ConnectionId::from_uuid(conn));
        let (got, fills) = following_versions(&worker, &cfg, &dir).await.unwrap();
        let market =
            strategy::manifest::load_manifests_for(&dir, domain::live::RunSource::Market).unwrap();
        let minute: Vec<String> = market
            .iter()
            .filter(|m| m.horizon == "Intraday")
            .map(|m| m.strategy_version_id.clone())
            .collect();
        assert_eq!(got.rank, minute);
        // Overnight versions are the mandate's only with overnight exposure.
        assert!(got.daily.is_empty(), "{got:?}");
        assert_eq!(fills.map(|f| f.1), Some(Environment::Paper));
        sqlx::query(
            "UPDATE desk.mandate_version
                SET policy = jsonb_set(policy, '{overnight_exposure}', 'true'::jsonb)
              WHERE mandate_id = $1",
        )
        .bind(t.ids.mandate.as_uuid())
        .execute(&owner)
        .await
        .unwrap();
        let (got, _) = following_versions(&worker, &cfg, &dir).await.unwrap();
        assert_eq!(got.rank, minute);
        // gap-drift@1 is calibrated by the daily job too, pooled over the group (D-P).
        assert_eq!(
            got.daily,
            ["daily-reversal@1", "gap-drift@1", "relative-strength@1"]
        );
    }

    /// Firm review #2: a 1-minute family is ranked but not scheduled; a daily one is scheduled
    /// (by the daily job) and not ranked; an unfollowed version is neither.
    #[test]
    fn the_freeze_skips_1_minute_families_and_schedules_daily_ones() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../strategies");
        let market =
            strategy::manifest::load_manifests_for(&dir, domain::live::RunSource::Market).unwrap();
        let by_id = |id: &str| market.iter().find(|m| m.strategy_version_id == id).unwrap();
        assert!(research_frozen(by_id("event-continuation@6")));
        assert!(research_frozen(by_id("range-breakout@3")));
        assert!(!research_frozen(by_id("daily-reversal@1")));
        let followed: BTreeSet<String> = ["event-continuation@6", "daily-reversal@1"]
            .map(String::from)
            .into();
        assert_eq!(
            schedule(&market, &followed),
            Schedule {
                rank: vec!["event-continuation@6".into()],
                daily: vec!["daily-reversal@1".into()],
                pooled: vec![],
            }
        );
        // D-P: gap-drift@1 is daily and pooled, so it is due on its own rows.
        let pooled: BTreeSet<String> = ["gap-drift@1".to_string()].into();
        let s = schedule(&market, &pooled);
        assert_eq!(
            (s.daily.clone(), s.pooled),
            (vec!["gap-drift@1".to_string()], s.daily)
        );
        // A daily-engine version marked intraday would be frozen too.
        let mut minute = by_id("daily-reversal@1").clone();
        minute.horizon = "Intraday".into();
        assert!(schedule(std::slice::from_ref(&minute), &followed)
            .daily
            .is_empty());
    }

    #[test]
    fn only_exactly_on_turns_discovery_on() {
        assert_eq!(DiscoveryMode::parse(Some("on")), DiscoveryMode::On);
        for v in [None, Some(""), Some("ON"), Some("yes"), Some("true")] {
            assert_eq!(DiscoveryMode::parse(v), DiscoveryMode::Off);
        }
    }
}
