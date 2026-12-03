//! Daily-bar calibration engine (finding-edge design 5.3, decision D-S part 1, method `calib-d@1`).
//! Pure: entry at the next open, stops on each day's low with gaps filled at the open, statistics
//! clustered by week, thresholds unchanged in number. Daily history depth on the Alpaca plan is
//! unverified and was never exercised against the real service.
//!
//! What it simulates (overnight-paper design L-3): the native stop and a time stop in sessions
//! (`max_hold_sessions`: sell at the next open after the close of the Nth session counted from the
//! entry day). Nothing else: no scale-out, trailing exit, Target 2, chandelier or signal exit.
//!
//! Units: a "session" of [`MethodParams`] is a **week** here (ISO week, keyed by its Monday). The
//! numbers are unchanged (60 + 120 weeks, 40 trades, 20 weeks with a trade, a 40-week span, 5 trades
//! in the last 20 weeks), so the bar is the intraday bar measured in weeks. The statistics are the
//! intraday ones ([`crate::run::assess`]), clustered by week; only `method_version` differs.
use crate::fill::{ceil_cent, close_rule_fill, stop_fill};
use crate::run;
use crate::types::{
    Backtest, CalibrationBody, CalibrationError, CostModel, ExitLeg, MethodParams, PairData,
    SessionBars, Trade,
};
use chrono::{Datelike, Duration, NaiveDate, NaiveTime};
use execution::exit_resolve::resolve_exit_policy;
use execution::EntryFill;
use rust_decimal::{Decimal, RoundingStrategy};
use std::collections::BTreeMap;

/// The daily method. A body with this method scores only an overnight version, on paper only
/// (`storage::calibration::derive_status_for`); an intraday version reads it as unsupported.
pub const METHOD_VERSION: &str = "calib-d@1";

/// The manifest parameter that holds the time stop in sessions (1 to 10).
pub const MAX_HOLD: &str = "max_hold_sessions";

/// One (symbol, strategy version) on daily bars. `days`: oldest first, one bar per session,
/// `start.date_naive()` is the session date. `peers`: every symbol's daily bars in the job, for
/// cross-sectional features (`peer_rank`).
#[derive(Debug, Clone)]
pub struct DailyPair<'a> {
    pub symbol: &'a str,
    pub manifest: &'a strategy::StrategyManifest,
    pub days: &'a [market::Bar],
    pub peers: &'a [(&'a str, &'a [market::Bar])],
    pub cost: CostModel,
    pub feed: &'a str,
    pub universe_size: u32,
}

/// The Monday of `d`'s ISO week: the cluster key of a trade and the date of a weekly session.
pub fn week_of(d: NaiveDate) -> NaiveDate {
    d - Duration::days(i64::from(d.weekday().num_days_from_monday()))
}

fn day(b: &market::Bar) -> NaiveDate {
    b.start.date_naive()
}

fn tick() -> Decimal {
    Decimal::new(1, 2)
}

struct Position {
    signal_day: u32,
    entry_day: u32,
    entry_price: Decimal,
    quantity: i64,
    stop: Decimal,
    legs: Vec<ExitLeg>,
}

/// Replays one pair: a signal at the close of day `i` (on `days[..=i]`, warmup respected) enters at
/// the open of day `i + 1` at `ceil_cent(open * (1 + half spread + slippage))`; the stop is the
/// manifest's relative stop resolved from that fill. On each later day the time stop goes first (at
/// the open), then the stop on the day's low (a gap through it fills at the open). One position at
/// a time; a new signal may come at the close of the day a position closed. Trades carry the week
/// of their entry day as `session`.
pub fn backtest(pair: &DailyPair<'_>, params: &MethodParams) -> Result<Backtest, CalibrationError> {
    let manifest = pair.manifest;
    let id = &manifest.strategy_version_id;
    let rel = manifest
        .relative_exit
        .as_ref()
        .ok_or_else(|| CalibrationError::NoRelativeExit(id.clone()))?;
    let rel: execution::RelativeExitPolicy = serde_json::to_value(rel)
        .and_then(serde_json::from_value)
        .map_err(|_| CalibrationError::NoRelativeExit(id.clone()))?;
    let days = pair.days;
    if days.windows(2).any(|w| day(&w[0]) >= day(&w[1])) {
        return Err(CalibrationError::Unordered);
    }
    let hold = manifest
        .parameters
        .get(MAX_HOLD)
        .map(|p| p.value)
        .filter(|v| v.fract().is_zero() && *v >= Decimal::ONE && *v <= Decimal::TEN)
        .and_then(|v| rust_decimal::prelude::ToPrimitive::to_usize(&v));
    let wants_rank = manifest
        .feature_dependencies
        .iter()
        .any(|f| f == strategy::signals::relative_strength::PEER_RANK);
    let quantity = manifest.sizing.sizing_ceiling_qty;
    let cost = &pair.cost;
    let h = cost.half_spread_bp / Decimal::from(10_000);
    let s = cost.slippage_bp / Decimal::from(10_000);

    let (mut signals, mut unfilled, mut unresolved) = (0u32, 0u32, 0u32);
    let mut trades = Vec::new();
    let mut position: Option<Position> = None;
    for (i, bar) in days.iter().enumerate() {
        let idx = u32::try_from(i).map_err(|_| CalibrationError::Overflow)?;
        if let Some(p) = position.as_mut() {
            let held = i - p.entry_day as usize; // sessions completed since the entry day's close
            let hold = hold.unwrap_or(usize::MAX);
            if held >= hold {
                let px = close_rule_fill(Some(bar.open), bar.close, cost);
                p.legs.push(leg("time_stop", idx, p.quantity, px));
            } else if let Some(px) = stop_fill(p.stop, bar, cost) {
                p.legs.push(leg("stop", idx, p.quantity, px));
            } else if i + 1 == days.len() {
                let px = close_rule_fill(None, bar.close, cost);
                p.legs.push(leg("data_end", idx, p.quantity, px));
            }
            if !p.legs.is_empty() {
                if let Some(p) = position.take() {
                    trades.push(finish(p, days, params, cost)?);
                }
            }
        }
        if position.is_some() || (i + 1) < manifest.warmup_bars as usize {
            continue;
        }
        let mut values = Vec::new();
        if wants_rank {
            if let Some(v) = strategy::signals::relative_strength::peer_rank_feature(
                manifest,
                pair.symbol,
                pair.peers,
                day(bar),
            ) {
                values.push(features::FeatureValue {
                    computation_id: "calibration-daily".into(),
                    name: strategy::signals::relative_strength::PEER_RANK.into(),
                    value: v,
                    unit: "rank".into(),
                });
            }
        }
        // #9: a volatility stop is computed from the bars so far (the market run does the same).
        let atr_stop = strategy::manifest::atr_stop_offset_bp(manifest, &days[..=i]);
        if let Some(v) = atr_stop {
            values.push(features::FeatureValue {
                computation_id: "calibration-daily".into(),
                name: strategy::manifest::ATR_STOP_FEATURE.into(),
                value: v,
                unit: "bp".into(),
            });
        }
        let fs = features::FeatureSet {
            snapshot_id: "calibration-daily".into(),
            instrument_id: pair.symbol.to_string(),
            window_end: bar.start + Duration::days(1),
            lookback_bars: idx + 1,
            warmup_ok: true,
            quality_flags: Vec::new(),
            values,
        };
        if strategy::market_signal(manifest, &days[..=i], &fs).is_err() {
            continue;
        }
        signals += 1;
        let Some(next) = days.get(i + 1) else {
            unfilled += 1; // the data ends before the next open
            continue;
        };
        if hold.is_none() {
            unresolved += 1; // no time stop in sessions: the trade cannot be replayed
            continue;
        }
        let fill = ceil_cent(next.open * (Decimal::ONE + h + s));
        let mut rel = rel.clone();
        if let Some(off) = atr_stop {
            rel.protective_stop.offset_bp = off;
        }
        let Ok(policy) = resolve_exit_policy(
            &rel,
            &[EntryFill {
                quantity,
                price: fill,
            }],
            tick(),
            manifest.sizing.lot_size,
            0,
            u32::MAX,
        ) else {
            unresolved += 1;
            continue;
        };
        position = Some(Position {
            signal_day: idx,
            entry_day: idx + 1,
            entry_price: fill,
            quantity,
            stop: policy.protective_stop.trigger,
            legs: Vec::new(),
        });
    }
    let (median_coverage_pct, p10_bar_volume, median_close) = data_stats(days);
    Ok(Backtest {
        trades,
        signals,
        unfilled,
        unresolved,
        late: 0,
        median_coverage_pct,
        p10_bar_volume,
        median_close,
    })
}

fn leg(rule: &str, bar: u32, quantity: i64, price: Decimal) -> ExitLeg {
    ExitLeg {
        rule: rule.to_string(),
        bar,
        quantity,
        price,
    }
}

/// A closed position as a trade, normalized to the reserved capital (the intraday rule, 4.4).
fn finish(
    p: Position,
    days: &[market::Bar],
    params: &MethodParams,
    cost: &CostModel,
) -> Result<Trade, CalibrationError> {
    let q = Decimal::from(p.quantity);
    let mut proceeds = Decimal::ZERO;
    for l in &p.legs {
        proceeds = Decimal::from(l.quantity)
            .checked_mul(l.price)
            .and_then(|v| proceeds.checked_add(v))
            .ok_or(CalibrationError::Overflow)?;
    }
    let cost_basis = q
        .checked_mul(p.entry_price)
        .ok_or(CalibrationError::Overflow)?;
    let gross = proceeds
        .checked_sub(cost_basis)
        .ok_or(CalibrationError::Overflow)?;
    let executions = u32::try_from(p.legs.len() + 1).map_err(|_| CalibrationError::Overflow)?;
    let scaled = gross
        .checked_mul(params.reserved_capital)
        .and_then(|v| v.checked_div(cost_basis))
        .ok_or(CalibrationError::Overflow)?;
    let fees = cost
        .fee_per_execution
        .checked_mul(Decimal::from(executions))
        .ok_or(CalibrationError::Overflow)?;
    let entry_date = day(&days[p.entry_day as usize]);
    Ok(Trade {
        session: week_of(entry_date),
        signal_bar: p.signal_day,
        entry_bar: p.entry_day,
        exit_bar: p.legs.last().map_or(p.entry_day, |l| l.bar),
        quantity: p.quantity,
        entry_price: p.entry_price,
        gross_usd: gross,
        executions,
        net_per_reserved: scaled - fees,
        exits: p.legs,
    })
}

fn median(mut v: Vec<Decimal>) -> Decimal {
    if v.is_empty() {
        return Decimal::ZERO;
    }
    v.sort();
    let n = v.len();
    let m = if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / Decimal::TWO
    };
    m.round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven)
}

/// Coverage is 100 per day present (the job's calendar check is in [`weekly_sessions`]); the 10th
/// percentile (nearest rank) of daily volume; the median daily close.
fn data_stats(days: &[market::Bar]) -> (Decimal, i64, Decimal) {
    let mut volumes: Vec<i64> = days.iter().map(|b| b.volume).collect();
    volumes.sort_unstable();
    let p10 = if volumes.is_empty() {
        0
    } else {
        volumes[volumes.len().div_ceil(10).max(1) - 1]
    };
    let coverage = if days.is_empty() {
        Decimal::ZERO
    } else {
        Decimal::ONE_HUNDRED
    };
    (
        coverage,
        p10,
        median(days.iter().map(|b| b.close).collect()),
    )
}

/// The pair's days grouped into the calendar's weeks: one [`SessionBars`] per week of `calendar`
/// (ascending trading dates), dated by its Monday, `open_at` the first trading date of the week at
/// 00:00 UTC and `close_at` the day after its last trading date at 00:00 UTC, holding the pair's
/// daily bars of that week (possibly none).
pub fn weekly_sessions(days: &[market::Bar], calendar: &[NaiveDate]) -> Vec<SessionBars> {
    let mut weeks: BTreeMap<NaiveDate, (NaiveDate, NaiveDate)> = BTreeMap::new();
    for d in calendar {
        let e = weeks.entry(week_of(*d)).or_insert((*d, *d));
        e.0 = e.0.min(*d);
        e.1 = e.1.max(*d);
    }
    let midnight = |d: NaiveDate| d.and_time(NaiveTime::MIN).and_utc();
    weeks
        .into_iter()
        .map(|(monday, (first, last))| SessionBars {
            date: monday,
            open_at: midnight(first),
            close_at: midnight(last + Duration::days(1)),
            bars: days
                .iter()
                .filter(|b| week_of(day(b)) == monday)
                .cloned()
                .collect(),
        })
        .collect()
}

/// The daily job: backtests every pair, selects on A, fixes the family size and evaluates B with
/// the intraday statistics over weekly clusters. `calendar`: the job's trading dates, ascending.
/// One body per pair, in input order, each with `method_version` [`METHOD_VERSION`]. A week of the
/// calendar where the pair has no bar lowers its coverage (`thin_data` below `min_coverage_pct`).
pub fn calibrate(
    pairs: &[DailyPair<'_>],
    params: &MethodParams,
    seed: u64,
    prior_family: u32,
    calendar: &[NaiveDate],
) -> Result<Vec<CalibrationBody>, CalibrationError> {
    if calendar.windows(2).any(|w| w[0] >= w[1]) {
        return Err(CalibrationError::Unordered);
    }
    let week_calendar: Vec<NaiveDate> = calendar
        .iter()
        .map(|d| week_of(*d))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut weekly = Vec::with_capacity(pairs.len());
    let mut backtests = Vec::with_capacity(pairs.len());
    for p in pairs {
        let mut bt = backtest(p, params)?;
        let weeks = weekly_sessions(p.days, calendar);
        bt.median_coverage_pct = coverage(&weeks, calendar);
        weekly.push(weeks);
        backtests.push(bt);
    }
    let no_prev = BTreeMap::new();
    let views: Vec<PairData<'_>> = pairs
        .iter()
        .zip(&weekly)
        .map(|(p, weeks)| PairData {
            symbol: p.symbol,
            manifest: p.manifest,
            sessions: weeks,
            cost: p.cost.clone(),
            feed: p.feed,
            universe_size: p.universe_size,
            news: &[],
            prev_closes: &no_prev,
        })
        .collect();
    let passed = views
        .iter()
        .zip(&backtests)
        .filter(|(p, bt)| run::selection_passed(p, params, bt))
        .count() as u32;
    let family = run::family_size(passed, prior_family);
    views
        .iter()
        .zip(&backtests)
        .map(|(p, bt)| {
            let mut body = run::assess(p, params, seed, family, &week_calendar, Some(bt))?;
            body.method_version = METHOD_VERSION.to_string();
            Ok(body)
        })
        .collect()
}

/// Median over the calendar's weeks of (the pair's days in the week / the calendar's trading days in
/// the week) x 100, rounded to 0.01.
fn coverage(weeks: &[SessionBars], calendar: &[NaiveDate]) -> Decimal {
    median(
        weeks
            .iter()
            .map(|w| {
                let trading = calendar.iter().filter(|d| week_of(**d) == w.date).count();
                Decimal::from(w.bars.len() as i64) * Decimal::ONE_HUNDRED
                    / Decimal::from(trading.max(1) as i64)
            })
            .collect(),
    )
}
