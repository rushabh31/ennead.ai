//! The calibrate job (design 7.4; package D owns this file): backfill one-minute bars for the
//! window, replay every (symbol, Market strategy version) pair through the pure `calibration`
//! crate and store one digested calibration per pair.
//!
//! This code only reads the venue (the data client is GET-only), writes `desk.calibration_bar`,
//! `desk.market_session` and `desk.calibration` as the `desk_worker` role, and never touches
//! `desk.market_observation`. A calibration is evidence from past data: it supplies a score and
//! never relaxes a live condition.
use brokers::alpaca_data::{AlpacaDataClient, AlpacaDataConfig, AlpacaDataVenue, DataFeed};
use calibration::{CalibrationBody, CostModel, MethodParams, PairData, SessionBars};
use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, Utc, Weekday};
use domain::enums::GatewayKind;
use domain::ids::{ConnectionId, TenantId};
use market::TradingSession;
use rust_decimal::Decimal;
use sqlx::PgPool;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use storage::calibration as cal;
use storage::market_data as md;
use storage::tx;

/// The backfill asks for at most this many symbols at a time (design 5).
const SYMBOLS_PER_REQUEST: usize = 20;
/// Stored quotes needed before their median half-spread replaces the floor (design 4.3).
const MIN_QUOTES_FOR_SPREAD: i64 = 500;
const HALF_SPREAD_FLOOR_BP: Decimal = Decimal::from_parts(3, 0, 0, false, 0);
const SLIPPAGE_BP: Decimal = Decimal::from_parts(2, 0, 0, false, 0);
const STOP_SLIPPAGE_BP: Decimal = Decimal::from_parts(5, 0, 0, false, 0);
/// A stored session whose last bar starts this close to the close counts as already fetched.
const COMPLETE_TAIL_MINUTES: i64 = 30;
/// `valid_days` is capped at four weeks (design 6.2).
const MAX_VALID_DAYS: u32 = 28;

#[derive(Debug, Clone)]
pub struct CalibrateArgs {
    pub tenant: TenantId,
    pub connection: ConnectionId,
    pub symbols: Vec<String>,
    pub versions: Vec<String>,
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub seed: u64,
    pub valid_days: u32,
    pub backfill: bool,
    pub dry_run: bool,
}

/// One printed row of the job's table.
#[derive(Debug, Clone, PartialEq)]
pub struct PairReport {
    pub label: String,
    pub symbol: String,
    pub strategy_version_id: String,
    pub trades: u32,
    pub ev_net: Option<Decimal>,
    pub lower_bound: Option<Decimal>,
    pub es95: Option<Decimal>,
    pub score_bp: Option<Decimal>,
    pub model_support: bool,
    pub support_reasons: Vec<String>,
    /// False when an identical calibration (same digest) already existed, and on a dry run.
    pub created: bool,
}

#[derive(Debug, Clone, Default)]
pub struct CalibrateReport {
    pub bars_stored: u64,
    pub pairs: Vec<PairReport>,
}

/// US Eastern's UTC offset on a calendar date: UTC-4 from the second Sunday of March to the day
/// before the first Sunday of November, UTC-5 otherwise. Regular sessions never straddle the
/// 02:00 switch, so a date is enough. The venue calendar carries local times only and the repo has
/// no timezone table; past sessions need this rule (today's and the next one are dated by the
/// venue clock in the live ingest).
pub fn us_eastern_offset(date: NaiveDate) -> FixedOffset {
    let nth_sunday = |month: u32, n: u32| -> NaiveDate {
        NaiveDate::from_weekday_of_month_opt(date.year(), month, Weekday::Sun, n as u8)
            .expect("a month has at least four Sundays")
    };
    let dst = date >= nth_sunday(3, 2) && date < nth_sunday(11, 1);
    FixedOffset::west_opt(if dst { 4 } else { 5 } * 3600).expect("a valid offset")
}

/// The cost model of design 4.3 for one pair.
pub fn cost_model(
    stored_half_spread: Option<(Decimal, i64)>,
    fee_per_execution: Decimal,
) -> CostModel {
    let (half_spread_bp, source) = match stored_half_spread {
        Some((bp, n)) if n >= MIN_QUOTES_FOR_SPREAD => {
            (bp.max(HALF_SPREAD_FLOOR_BP), "stored_quotes")
        }
        _ => (HALF_SPREAD_FLOOR_BP, "floor"),
    };
    CostModel {
        half_spread_bp,
        slippage_bp: SLIPPAGE_BP,
        stop_slippage_bp: STOP_SLIPPAGE_BP,
        fee_per_execution,
        half_spread_source: source.to_owned(),
    }
}

/// `(lower_bound - lambda * es95) / reserved_capital * 10000`, the scorer's formula
/// (`strategy::score_pair`), for display only.
pub fn score_bp(body: &CalibrationBody) -> Option<Decimal> {
    let (lower, es) = (body.lower_bound?, body.es95?);
    if body.reserved_capital.is_zero() {
        return None;
    }
    let bp = (lower - body.lambda * es) / body.reserved_capital * Decimal::from(10_000);
    Some(bp.round_dp(2))
}

fn validate(args: &CalibrateArgs) -> anyhow::Result<()> {
    if args.seed > i64::MAX as u64 {
        anyhow::bail!("--seed must be at most {}", i64::MAX);
    }
    if args.valid_days == 0 || args.valid_days > MAX_VALID_DAYS {
        anyhow::bail!("--valid-days must be 1 to {MAX_VALID_DAYS}");
    }
    if args.from > args.to {
        anyhow::bail!("--from {} is after --to {}", args.from, args.to);
    }
    Ok(())
}

/// Fetches the calendar of `[from, to]` and stores the sessions (idempotent upsert on the date).
async fn backfill_sessions(
    pool: &PgPool,
    data: &AlpacaDataClient,
    args: &CalibrateArgs,
    now: DateTime<Utc>,
) -> anyhow::Result<()> {
    let days = data
        .calendar(args.from, args.to)
        .await
        .map_err(|e| anyhow::anyhow!("calendar: {e}"))?;
    // Past sessions only: today's and the next session belong to the live ingest, which dates
    // them with the venue clock, and this job must not overwrite those rows.
    let mut sessions = Vec::with_capacity(days.len());
    for day in &days {
        let s = market::session::session_at_offset(day, us_eastern_offset(day.date))
            .map_err(|e| anyhow::anyhow!("calendar {}: {e}", day.date))?;
        if s.close_at <= now {
            sessions.push(s);
        }
    }
    let mut t = tx::scoped(pool, args.tenant).await?;
    md::record_sessions(&mut t, args.connection, &sessions, now).await?;
    t.commit().await?;
    Ok(())
}

/// Fetches the bars of every session, at most [`SYMBOLS_PER_REQUEST`] symbols per request, and
/// stores them (`ON CONFLICT DO NOTHING`). A (session, symbol) whose stored bars already reach
/// the end of the session is skipped, so a second run asks the venue for nothing.
async fn backfill_bars(
    pool: &PgPool,
    data: &AlpacaDataClient,
    args: &CalibrateArgs,
    feed: &str,
    sessions: &[TradingSession],
    symbols: &[String],
) -> anyhow::Result<u64> {
    let mut stored = 0;
    for session in sessions {
        let mut missing: Vec<String> = Vec::new();
        {
            let mut t = tx::scoped_read(pool, args.tenant).await?;
            for symbol in symbols {
                let tail_from = session.close_at - Duration::minutes(COMPLETE_TAIL_MINUTES);
                let tail = cal::bars_between(
                    &mut t,
                    args.connection,
                    symbol,
                    feed,
                    tail_from,
                    session.close_at,
                )
                .await?;
                if tail.is_empty() {
                    missing.push(symbol.clone());
                }
            }
            t.commit().await?;
        }
        for group in missing.chunks(SYMBOLS_PER_REQUEST) {
            let bars = data
                .bars(group, session.open_at, session.close_at)
                .await
                .map_err(|e| anyhow::anyhow!("bars {}: {e}", session.date))?;
            if bars.is_empty() {
                continue;
            }
            let mut t = tx::scoped(pool, args.tenant).await?;
            stored += cal::record_bars(&mut t, args.connection, &bars).await?;
            t.commit().await?;
        }
    }
    Ok(stored)
}

/// The job. `data` is `None` only when `args.backfill` is false.
pub async fn run(
    pool: &PgPool,
    data: Option<Arc<AlpacaDataClient>>,
    strategies_dir: &Path,
    args: CalibrateArgs,
) -> anyhow::Result<CalibrateReport> {
    validate(&args)?;
    let now = Utc::now();
    let params = MethodParams {
        valid_days: args.valid_days,
        ..MethodParams::default()
    };

    // The strategy versions: every Market manifest unless named.
    let all =
        strategy::manifest::load_manifests_for(strategies_dir, domain::live::RunSource::Market)
            .map_err(|e| anyhow::anyhow!("strategy manifests: {e}"))?;
    let manifests: Vec<_> = if args.versions.is_empty() {
        all
    } else {
        let mut picked = Vec::new();
        for v in &args.versions {
            let m = all
                .iter()
                .find(|m| &m.strategy_version_id == v)
                .ok_or_else(|| anyhow::anyhow!("{v} is not a Market strategy version"))?;
            picked.push(m.clone());
        }
        picked
    };
    if manifests.is_empty() {
        anyhow::bail!("no Market strategy version to calibrate");
    }

    // The universe: the symbols named, else the connection's; the feed the connection reads.
    let (feed, universe) = {
        let mut t = tx::scoped_read(pool, args.tenant).await?;
        let feed = md::universe_feed(&mut t, args.connection).await?;
        let universe = md::universe(&mut t, args.connection).await?;
        t.commit().await?;
        (feed, universe.symbols().to_vec())
    };
    let symbols: Vec<String> = if args.symbols.is_empty() {
        universe.clone()
    } else {
        let mut s: Vec<String> = args
            .symbols
            .iter()
            .map(|s| s.trim().to_uppercase())
            .collect();
        s.sort();
        s.dedup();
        s
    };
    if symbols.is_empty() {
        anyhow::bail!("no symbols: the connection's universe is empty and none were named");
    }
    let universe_size = u32::try_from(universe.len().max(symbols.len()))?;

    // Backfill: sessions first, then the bars of the sessions that will be replayed.
    let mut report = CalibrateReport::default();
    let window_len = (params.selection_sessions + params.evaluation_sessions) as usize;
    if args.backfill {
        let data = data.as_deref().ok_or_else(|| {
            anyhow::anyhow!("backfill needs a data client (or pass --no-backfill)")
        })?;
        backfill_sessions(pool, data, &args, now).await?;
        let sessions = stored_sessions(pool, &args, now, window_len).await?;
        report.bars_stored = backfill_bars(pool, data, &args, &feed, &sessions, &symbols).await?;
    }

    // The data window: the last complete sessions ending at --to.
    let sessions = stored_sessions(pool, &args, now, window_len).await?;
    let (Some(first), Some(last)) = (sessions.first(), sessions.last()) else {
        anyhow::bail!(
            "no stored session between {} and {}: backfill first (omit --no-backfill)",
            args.from,
            args.to
        );
    };
    // One session cannot be calibrated (`Unordered`): report every pair as too little data and
    // store nothing, rather than failing the job. The sessions are only those up to `--to`, so
    // the pure job's `stale` rule is judged against the operator's end date.
    if sessions.len() < 2 {
        for symbol in &symbols {
            for m in &manifests {
                report.pairs.push(PairReport {
                    label: "-".into(),
                    symbol: symbol.clone(),
                    strategy_version_id: m.strategy_version_id.clone(),
                    trades: 0,
                    ev_net: None,
                    lower_bound: None,
                    es95: None,
                    score_bp: None,
                    model_support: false,
                    support_reasons: vec!["too_little_data".into()],
                    created: false,
                });
            }
        }
        return Ok(report);
    }
    let (window_from, window_to) = (first.open_at, last.close_at);
    let data_to = last.date;

    // Per symbol: session bars and the half-spread; then one pair per (symbol, version).
    struct SymbolData {
        symbol: String,
        sessions: Vec<SessionBars>,
        stored_spread: Option<(Decimal, i64)>,
    }
    let mut per_symbol = Vec::with_capacity(symbols.len());
    for symbol in &symbols {
        let mut t = tx::scoped_read(pool, args.tenant).await?;
        let bars = cal::bars_between(
            &mut t,
            args.connection,
            symbol,
            &feed,
            window_from,
            window_to,
        )
        .await?;
        let stored_spread =
            cal::median_half_spread_bp(&mut t, args.connection, symbol, window_from, window_to)
                .await?;
        t.commit().await?;
        let mut session_bars = Vec::with_capacity(sessions.len());
        for s in &sessions {
            let bars = market::session::session_bars(&bars, symbol, s, now)
                .map_err(|e| anyhow::anyhow!("{symbol} {}: {e}", s.date))?;
            session_bars.push(SessionBars {
                date: s.date,
                open_at: s.open_at,
                close_at: s.close_at,
                bars,
            });
        }
        session_bars = own_sessions(session_bars);
        per_symbol.push(SymbolData {
            symbol: symbol.clone(),
            sessions: session_bars,
            stored_spread,
        });
    }
    let mut pairs = Vec::new();
    for sd in &per_symbol {
        for m in &manifests {
            pairs.push(PairData {
                symbol: &sd.symbol,
                manifest: m,
                sessions: &sd.sessions,
                cost: cost_model(sd.stored_spread, m.cost_assumptions.fee_per_execution),
                feed: &feed,
                universe_size,
            });
        }
    }

    let calendar: Vec<NaiveDate> = sessions.iter().map(|s| s.date).collect();
    // The family: lineages already calibrated for this data_to (other than the ones in this job)
    // count too, so splitting the work over several invocations does not shrink it.
    let excluding: Vec<(String, String)> = pairs
        .iter()
        .map(|p| (p.symbol.to_owned(), p.manifest.strategy_version_id.clone()))
        .collect();
    // The evaluation window the job's pairs will be judged on (the last selection + evaluation
    // sessions, split as the method splits them): a lineage calibrated for another `--to` still
    // counts when its evaluation sessions overlap these.
    let (eval_from, eval_to) = {
        let n = (params.selection_sessions + params.evaluation_sessions) as usize;
        let win = &calendar[calendar.len().saturating_sub(n)..];
        match calibration::stats::split(&calendar, &params) {
            Some(sp) => (
                sp.evaluation.first().copied().unwrap_or(data_to),
                sp.evaluation.last().copied().unwrap_or(data_to),
            ),
            None => {
                let k = (win.len() / 3).max(1);
                (win.get(k).copied().unwrap_or(data_to), data_to)
            }
        }
    };
    let prior_family = {
        let mut t = tx::scoped_read(pool, args.tenant).await?;
        let n = cal::family_for(&mut t, eval_from, eval_to, &excluding, now).await?;
        t.commit().await?;
        n
    };
    // Pure CPU work (the design budgets minutes per pair); the job is a CLI, so it runs here.
    let bodies =
        calibration::run::calibrate_on(&pairs, &params, args.seed, prior_family, &calendar)
            .map_err(|e| anyhow::anyhow!("calibrate: {e}"))?;

    for body in &bodies {
        let created = if args.dry_run {
            false
        } else {
            let mut t = tx::scoped(pool, args.tenant).await?;
            let (_, created) = cal::insert(&mut t, args.connection, body).await?;
            t.commit().await?;
            created
        };
        report.pairs.push(PairReport {
            label: body.label(),
            symbol: body.symbol.clone(),
            strategy_version_id: body.strategy_version_id.clone(),
            trades: body.sample_size,
            ev_net: body.ev_net,
            lower_bound: body.lower_bound,
            es95: body.es95,
            score_bp: score_bp(body),
            model_support: body.model_support,
            support_reasons: body.support_reasons.clone(),
            created,
        });
    }
    Ok(report)
}

/// The sessions a symbol has bars for. A session without bars is not one of its sessions, so the
/// pure job measures staleness from the last one it has. With fewer than two such sessions (the
/// pure job needs two) all of them stay: the pair then reports too little data instead of failing.
pub fn own_sessions(all: Vec<SessionBars>) -> Vec<SessionBars> {
    if all.iter().filter(|s| !s.bars.is_empty()).count() < 2 {
        return all;
    }
    all.into_iter().filter(|s| !s.bars.is_empty()).collect()
}

/// The last `n` complete sessions (closed by `now`) stored for the connection in
/// `[from, to]`, oldest first.
async fn stored_sessions(
    pool: &PgPool,
    args: &CalibrateArgs,
    now: DateTime<Utc>,
    n: usize,
) -> anyhow::Result<Vec<TradingSession>> {
    let mut t = tx::scoped_read(pool, args.tenant).await?;
    let mut all = md::sessions_between(&mut t, args.connection, args.from, args.to).await?;
    t.commit().await?;
    all.retain(|s| s.close_at <= now);
    all.sort_by_key(|s| s.date);
    let skip = all.len().saturating_sub(n);
    Ok(all.split_off(skip))
}

/// What the CLI needs to run the job: the worker's pool and binding, the connection and a
/// GET-only data client built from the venue's data credential files.
pub struct Context {
    pub pool: PgPool,
    pub tenant: TenantId,
    pub connection: ConnectionId,
    pub data: Option<Arc<AlpacaDataClient>>,
    pub strategies_dir: PathBuf,
}

/// Resolves the tenant and connection as `deskctl market poll-once` does (the worker's bound
/// account; the connection named, else its first Alpaca connection with a universe). The data
/// client uses the paper data credentials; the live data credentials only on an `alpaca-live`
/// gateway with `DESK_LIVE_TRADING=enabled` (the same refusal as the live ingest). `with_data`
/// is false for `--no-backfill` and `list`.
pub async fn context(
    cfg: &crate::WorkerConfig,
    connection: Option<&str>,
    with_data: bool,
) -> anyhow::Result<Context> {
    let pool = storage::connect(&cfg.database_url, 2).await?;
    let (tenant, account) = crate::shared_binding(&pool, cfg.gateway).await?;
    let env = match cfg.gateway {
        GatewayKind::AlpacaLive => domain::enums::Environment::Live,
        _ => domain::enums::Environment::Paper,
    };
    let mut t = tx::scoped_read(&pool, tenant).await?;
    let known = md::ingest_connections(&mut t, account, env).await?;
    let feed = match (connection, known.first()) {
        (Some(c), _) => {
            let id: ConnectionId = c
                .parse()
                .map_err(|e| anyhow::anyhow!("--connection {c:?}: {e}"))?;
            if !known.contains(&id) {
                anyhow::bail!("--connection {id} is not an ingest connection of the bound account");
            }
            id
        }
        (None, Some(first)) => *first,
        (None, None) => anyhow::bail!(
            "the bound account has no Alpaca connection with a universe (deskctl market universe set)"
        ),
    };
    let connection = feed;
    let feed = md::universe_feed(&mut t, connection).await?;
    t.commit().await?;
    let data = if with_data {
        let venue = match cfg.gateway {
            GatewayKind::AlpacaLive => {
                if !cfg.live_trading {
                    anyhow::bail!("live market data needs DESK_LIVE_TRADING=enabled");
                }
                AlpacaDataVenue::Live
            }
            _ => AlpacaDataVenue::Paper,
        };
        let files = venue.credential_files();
        let mut dc = AlpacaDataConfig::new(
            venue,
            crate::secret(files.key_id_env, files.key_id_default)?,
            crate::secret(files.secret_env, files.secret_default)?,
        );
        dc.feed = if feed == "sip" {
            DataFeed::Sip
        } else {
            DataFeed::Iex
        };
        Some(Arc::new(AlpacaDataClient::new(
            dc,
            Arc::new(domain::time::SystemClock),
        )?))
    } else {
        None
    };
    Ok(Context {
        pool,
        tenant,
        connection,
        data,
        strategies_dir: cfg.strategies_dir.clone(),
    })
}

/// `deskctl calibrate list`: the stored calibrations of the bound tenant, newest first.
pub async fn list(
    pool: &PgPool,
    tenant: TenantId,
    symbol: Option<String>,
) -> anyhow::Result<Vec<cal::CalibrationView>> {
    let filter = cal::ListFilter {
        symbol,
        ..cal::ListFilter::default()
    };
    Ok(cal::list(pool, tenant, filter, Utc::now()).await?)
}
