//! The calibrate job (design 7.4; package D owns this file): backfill one-minute bars for the
//! window, replay every (symbol, Market strategy version) pair through the pure `calibration`
//! crate and store one digested calibration per pair.
//!
//! Finding-edge (slice D): the job also samples historical quotes into `desk.spread_sample` and
//! builds the measured cost model from them (`calibration::cost`, design 3.1, 3.2), and feeds the
//! engine the stored news as stamps and each session's prior close (4.1, 4.3). Alpaca historical
//! quotes and news history have never been exercised against the real service; a refused or
//! failing sampler degrades to stored quotes or the 3 bp default, as before.
//!
//! This code only reads the venue (the data client is GET-only), writes `desk.calibration_bar`,
//! `desk.market_session` and `desk.calibration` as the `desk_worker` role, and never touches
//! `desk.market_observation`. A calibration is evidence from past data: it supplies a score and
//! never relaxes a live condition.
use brokers::alpaca_data::{AlpacaDataClient, AlpacaDataConfig, AlpacaDataVenue, DataFeed};
use brokers::alpaca_quotes::QuoteHistory;
use calibration::cost::{MeasuredSlippage, SampleSource, SpreadSample};
use calibration::{CalibrationBody, CostModel, MethodParams, NewsStamp, PairData, SessionBars};
use chrono::{DateTime, Duration, FixedOffset, NaiveDate, TimeZone, Utc};
use domain::enums::{Environment, GatewayKind};
use domain::ids::{AccountId, ConnectionId, TenantId};
use market::TradingSession;
use rust_decimal::{Decimal, RoundingStrategy};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use storage::calibration as cal;
use storage::market_data as md;
use storage::spread;
use storage::tx;

/// The backfill asks for at most this many symbols at a time (design 5).
const SYMBOLS_PER_REQUEST: usize = 20;
/// A spread sample reads the quotes of `[T, T + 60 s)` (3.1).
const SAMPLE_SECS: i64 = 60;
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
    domain::live::us_eastern_offset(date)
}

/// The instant `instant_min` minutes after New York midnight on the session's date, when its
/// sample window `[T, T + 60 s)` lies inside the regular session (an early close drops the later
/// instants).
pub fn sample_instant(session: &TradingSession, instant_min: u16) -> Option<DateTime<Utc>> {
    let midnight = us_eastern_offset(session.date)
        .from_local_datetime(&session.date.and_hms_opt(0, 0, 0)?)
        .single()?
        .with_timezone(&Utc);
    let t = midnight + Duration::minutes(i64::from(instant_min));
    (t >= session.open_at && t + Duration::seconds(SAMPLE_SECS) <= session.close_at).then_some(t)
}

/// The sessions sampled for a calibration (3.1): every 5th session of the window plus the last 5.
pub fn sampled_sessions(window: &[TradingSession]) -> Vec<&TradingSession> {
    let n = window.len();
    window
        .iter()
        .enumerate()
        .filter(|(i, _)| i % 5 == 0 || i + 5 >= n)
        .map(|(_, s)| s)
        .collect()
}

/// The measured cost model of one pair (3.2) from the stored `history` samples and the `stored`
/// fallback: only samples of a window session at an instant inside its regular session, history of
/// the job's feed only, one sample per (session, instant) with history first and stored quotes
/// filling the gaps.
pub fn measured_cost(
    history: &[SpreadSample],
    stored: &[SpreadSample],
    window: &[TradingSession],
    feed: &str,
    median_close: Decimal,
    fee_per_execution: Decimal,
) -> CostModel {
    let own = if feed == "sip" {
        SampleSource::HistorySip
    } else {
        SampleSource::HistoryIex
    };
    let by_date: BTreeMap<NaiveDate, &TradingSession> =
        window.iter().map(|s| (s.date, s)).collect();
    let mut picked: BTreeMap<(NaiveDate, u16), SpreadSample> = BTreeMap::new();
    let history = history.iter().filter(|s| s.source == own);
    let stored = stored
        .iter()
        .filter(|s| s.source == SampleSource::StoredIex);
    for s in history.chain(stored) {
        let regular = by_date
            .get(&s.session)
            .is_some_and(|w| sample_instant(w, s.instant_min).is_some());
        if regular {
            picked
                .entry((s.session, s.instant_min))
                .or_insert_with(|| s.clone());
        }
    }
    let samples: Vec<SpreadSample> = picked.into_values().collect();
    calibration::cost::cost_model(&samples, median_close, fee_per_execution)
}

/// The median close of the bars (mean of the middle two on an even count); zero when none.
pub fn median_close(sessions: &[SessionBars]) -> Decimal {
    let mut closes: Vec<Decimal> = sessions
        .iter()
        .flat_map(|s| s.bars.iter().map(|b| b.close))
        .collect();
    closes.sort();
    let n = closes.len();
    match n {
        0 => Decimal::ZERO,
        _ if n % 2 == 1 => closes[n / 2],
        _ => (closes[n / 2 - 1] + closes[n / 2]) / Decimal::TWO,
    }
}

/// The news stamps of one symbol (4.1). One rule for the calibration and the live Market run:
/// `storage::market_runs::news_stamps`.
pub fn news_stamps(
    items: &[market::NewsItem],
    symbol: &str,
    now: DateTime<Utc>,
    delay_secs: u32,
) -> anyhow::Result<Vec<NewsStamp>> {
    Ok(storage::market_runs::news_stamps(
        items, symbol, now, delay_secs,
    )?)
}

/// `prev_closes` of the engine: for each session after the first, the last bar close of the
/// calendar session right before it. A prior session without bars gives no entry; nothing reaches
/// further back.
pub fn prev_closes(calendar: &[SessionBars]) -> BTreeMap<NaiveDate, Decimal> {
    calendar
        .windows(2)
        .filter_map(|w| Some((w[1].date, w[0].bars.last()?.close)))
        .collect()
}

/// Samples the historical quotes of the sampled sessions at the six instants and stores them
/// (`source = history`). (session, instant) keys already stored are not asked again. The first
/// refusal (`Ok(None)`: the plan does not serve the feed) or error stops the sampling for the job:
/// the calibration then uses what is stored, else the default. Never exercised against the real
/// Alpaca service.
/// shortcut: a window with no valid quote stores nothing, so it is asked again on the next run.
async fn sample_spreads(
    pool: &PgPool,
    sampler: &dyn QuoteHistory,
    args: &CalibrateArgs,
    feed: &str,
    window: &[TradingSession],
    symbols: &[String],
) -> anyhow::Result<u64> {
    let (Some(first), Some(last)) = (window.first(), window.last()) else {
        return Ok(0);
    };
    if !matches!(feed, "iex" | "sip") {
        return Ok(0);
    }
    let own = if feed == "sip" {
        SampleSource::HistorySip
    } else {
        SampleSource::HistoryIex
    };
    let mut stored = 0;
    for symbol in symbols {
        let have: BTreeSet<(NaiveDate, u16)> = {
            let mut t = tx::scoped_read(pool, args.tenant).await?;
            let s = spread::samples(&mut t, args.connection, symbol, first.date, last.date).await?;
            t.commit().await?;
            s.into_iter()
                .filter(|s| s.source == own)
                .map(|s| (s.session, s.instant_min))
                .collect()
        };
        let mut rows = Vec::new();
        let mut refused = false;
        'sessions: for session in sampled_sessions(window) {
            for &instant in &spread::SAMPLE_INSTANTS {
                let Some(at) = sample_instant(session, instant) else {
                    continue;
                };
                if have.contains(&(session.date, instant)) {
                    continue;
                }
                match sampler.sample(symbol, at, feed).await {
                    Ok(Some(q)) => {
                        if let Some(bp) = q.half_spread_bp {
                            rows.push(spread::SpreadSampleRow {
                                symbol: symbol.clone(),
                                session_date: session.date,
                                instant_min: instant,
                                sampled_at: at,
                                half_spread_bp: bp,
                                quotes: q.quotes,
                                source: "history".into(),
                            });
                        }
                    }
                    Ok(None) => {
                        tracing::warn!(%symbol, feed, "historical quotes not served; using stored samples");
                        refused = true;
                        break 'sessions;
                    }
                    Err(e) => {
                        tracing::warn!(%symbol, feed, error = %e, "historical quotes failed; using stored samples");
                        refused = true;
                        break 'sessions;
                    }
                }
            }
        }
        if !rows.is_empty() {
            let mut t = tx::scoped(pool, args.tenant).await?;
            stored += spread::record_samples(&mut t, args.connection, feed, &rows).await?;
            t.commit().await?;
        }
        if refused {
            break;
        }
    }
    Ok(stored)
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

/// The cost model of a pair raised by `fills`' measured slippage (firm review #4): the latest
/// [`MEASURED_FILLS`] venue fills per order type of that account and environment; `None` (no
/// account known) leaves `cost` as it is. The mean is rounded up to 0.01 bp, so the value stored,
/// and digested, with the calibration is the one the replay used, and rounding only raises.
pub async fn measured_slippage(
    pool: &PgPool,
    tenant: TenantId,
    fills: Option<(AccountId, Environment)>,
) -> anyhow::Result<impl Fn(CostModel) -> CostModel> {
    let mut m = [None; 3];
    if let Some((account, env)) = fills {
        let mut t = tx::scoped_read(pool, tenant).await?;
        for (slot, order_type) in m.iter_mut().zip(["limit", "market", "stop"]) {
            *slot = storage::fill_quality::measured_slippage(
                &mut t,
                account,
                env,
                order_type,
                MEASURED_FILLS,
            )
            .await?
            .map(|s| MeasuredSlippage {
                mean_bp: s
                    .mean_bp
                    .round_dp_with_strategy(2, RoundingStrategy::ToPositiveInfinity),
                ..s
            });
        }
        t.commit().await?;
    }
    Ok(move |cost| calibration::cost::with_measured_slippage(cost, m[0], m[1], m[2]))
}

/// How many of the latest venue fills per order type the measured slippage reads.
pub const MEASURED_FILLS: u32 = calibration::cost::MIN_MEASURED_FILLS;

/// The job. `data` is `None` only when `args.backfill` is false. No measured slippage: see
/// [`run_measured`].
pub async fn run(
    pool: &PgPool,
    data: Option<Arc<AlpacaDataClient>>,
    strategies_dir: &Path,
    args: CalibrateArgs,
) -> anyhow::Result<CalibrateReport> {
    run_measured(pool, data, strategies_dir, args, None).await
}

/// [`run`] with the cost model raised by the measured slippage of `fills`
/// ([`measured_slippage`]): the account and environment of the connection.
pub async fn run_measured(
    pool: &PgPool,
    data: Option<Arc<AlpacaDataClient>>,
    strategies_dir: &Path,
    args: CalibrateArgs,
    fills: Option<(AccountId, Environment)>,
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
    // Only intraday versions replay on minute bars: daily ones belong to `calibrate_daily`, the
    // pooled daily `gap-drift@1` to its own job; replayed on minute bars they are noise.
    let manifests: Vec<_> = manifests
        .into_iter()
        .filter(|m| m.horizon == "Intraday")
        .collect();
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
        // One session more than the window: its last close is the first session's prior close.
        let sessions = stored_sessions(pool, &args, now, window_len + 1).await?;
        report.bars_stored = backfill_bars(pool, data, &args, &feed, &sessions, &symbols).await?;
        let window = &sessions[sessions.len().saturating_sub(window_len)..];
        sample_spreads(pool, data, &args, &feed, window, &symbols).await?;
    }

    // The data window: the last complete sessions ending at --to, and the session before it.
    let mut sessions = stored_sessions(pool, &args, now, window_len + 1).await?;
    let prior = (sessions.len() > window_len).then(|| sessions.remove(0));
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
    let bars_from = prior.as_ref().map_or(window_from, |p| p.open_at);
    let data_to = last.date;

    // News of the window (a day before it too: pre-open stories count at the open), as known now:
    // a backfilled row replays from `published_at + delay`, never from `received_at`.
    let news_items = {
        let mut t = tx::scoped_read(pool, args.tenant).await?;
        let items = md::news_between(
            &mut t,
            args.connection,
            window_from - Duration::days(1),
            window_to,
            now,
        )
        .await?;
        t.commit().await?;
        items
    };

    // Per symbol: session bars, prior closes, news stamps and the spread samples; then one pair
    // per (symbol, version).
    struct SymbolData {
        symbol: String,
        sessions: Vec<SessionBars>,
        prev_closes: BTreeMap<NaiveDate, Decimal>,
        news: Vec<NewsStamp>,
        history: Vec<SpreadSample>,
        stored: Vec<SpreadSample>,
        median_close: Decimal,
    }
    let mut per_symbol = Vec::with_capacity(symbols.len());
    for symbol in &symbols {
        let mut t = tx::scoped_read(pool, args.tenant).await?;
        let bars =
            cal::bars_between(&mut t, args.connection, symbol, &feed, bars_from, window_to).await?;
        let history =
            spread::samples(&mut t, args.connection, symbol, first.date, last.date).await?;
        let stored =
            spread::stored_quote_samples(&mut t, args.connection, symbol, first.date, last.date)
                .await?;
        t.commit().await?;
        let mut calendar = Vec::with_capacity(sessions.len() + 1);
        for s in prior.iter().chain(&sessions) {
            let bars = market::session::session_bars(&bars, symbol, s, now)
                .map_err(|e| anyhow::anyhow!("{symbol} {}: {e}", s.date))?;
            calendar.push(SessionBars {
                date: s.date,
                open_at: s.open_at,
                close_at: s.close_at,
                bars,
            });
        }
        let prev_closes = prev_closes(&calendar);
        if prior.is_some() {
            calendar.remove(0);
        }
        let session_bars = own_sessions(calendar);
        per_symbol.push(SymbolData {
            symbol: symbol.clone(),
            median_close: median_close(&session_bars),
            sessions: session_bars,
            prev_closes,
            news: news_stamps(&news_items, symbol, now, params.news_usable_delay_secs)?,
            history,
            stored,
        });
    }
    let measured = measured_slippage(pool, args.tenant, fills).await?;
    let mut pairs = Vec::new();
    for sd in &per_symbol {
        for m in &manifests {
            pairs.push(PairData {
                symbol: &sd.symbol,
                manifest: m,
                sessions: &sd.sessions,
                cost: measured(measured_cost(
                    &sd.history,
                    &sd.stored,
                    &sessions,
                    &feed,
                    sd.median_close,
                    m.cost_assumptions.fee_per_execution,
                )),
                feed: &feed,
                universe_size,
                news: &sd.news,
                prev_closes: &sd.prev_closes,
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
    /// The bound account and its environment: whose measured slippage feeds the cost model.
    pub fills: (AccountId, Environment),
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
    // A fresh install's connection has no universe yet; its discovery policy makes it known.
    let known = md::market_connections(&mut t, account, env, true).await?;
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
            "the bound account has no Alpaca connection with a universe or discovery on (deskctl market universe set)"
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
        fills: (account, env),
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
