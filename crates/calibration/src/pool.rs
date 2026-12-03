//! Pooled calibration (finding-edge design 5.3 and 9 row P, decision D-P, 2026-12-03: paper only
//! at first). One calibration for a daily strategy version over a fixed, recorded symbol group:
//! every member is replayed on its own daily bars, the trades are pooled and judged once with the
//! single-symbol statistics ([`run::assess`]: selection/evaluation split, week-clustered errors,
//! bootstrap, Bonferroni over the job's family). Same-week trades of different members share a
//! cluster, so the pool is never treated as more independent than its weeks.
//!
//! The group is part of the digest: the body's `symbol` is [`group_label`] (members joined by
//! `+`, strictly ascending) and its data digest covers every member's bars. Data checks (stale,
//! thin data, price range, capacity) must hold for the worst member. A pooled body is never
//! usable live: it is stored apart from `desk.calibration` (0042) and nothing approves it.
//!
//! The initial stop is the manifest's volatility stop (firm review #9,
//! [`strategy::manifest::atr_stop_offset_bp`]) computed from the bars up to the signal day, or the
//! fixed `relative_exit` offset for a version without one. Otherwise the replay is the daily
//! engine's ([`crate::daily`]): entry at the next open, time stop in sessions at the open, stop on
//! the day's low with a gap filled at the open. Pure: no IO, no clock.
use crate::daily::{week_of, weekly_sessions, MAX_HOLD};
use crate::fill::{ceil_cent, close_rule_fill, stop_fill};
use crate::run;
use crate::types::{
    Backtest, CalibrationBody, CalibrationError, CostModel, ExitLeg, MethodParams, PairData,
    SessionBars, Trade,
};
use chrono::{Duration, NaiveDate};
use execution::exit_resolve::resolve_exit_policy;
use execution::EntryFill;
use rust_decimal::{Decimal, RoundingStrategy};
use std::collections::BTreeMap;

/// The pooled daily method. Stored only in `desk.pooled_calibration`.
pub const METHOD_VERSION: &str = "calib-pd@1";

/// Data reasons that must hold for every member, not only for the pooled series.
const MEMBER_REASONS: [&str; 3] = ["stale", "thin_data", "price_out_of_range"];
/// The support reasons in the order of design 4.6.
const REASON_ORDER: [&str; 8] = [
    "selection_failed",
    "too_few_trades",
    "too_few_sessions",
    "short_span",
    "stale",
    "thin_data",
    "no_exit_policy",
    "price_out_of_range",
];

/// One fixed group for one daily strategy version.
#[derive(Debug, Clone)]
pub struct Pool<'a> {
    pub manifest: &'a strategy::StrategyManifest,
    /// `(symbol, daily bars oldest first)`; symbols strictly ascending, at least two.
    pub members: &'a [(&'a str, &'a [market::Bar])],
    /// One cost model for every member: the caller passes the widest of the members' models.
    pub cost: CostModel,
    pub feed: &'a str,
    pub universe_size: u32,
}

/// The recorded group: the members joined by `+` (`AAPL+MSFT+NVDA`).
pub fn group_label(symbols: &[&str]) -> String {
    symbols.join("+")
}

fn day(b: &market::Bar) -> NaiveDate {
    b.start.date_naive()
}

/// Replays one member. Same rules as [`crate::daily::backtest`], with the volatility stop.
pub fn backtest_member(
    manifest: &strategy::StrategyManifest,
    symbol: &str,
    days: &[market::Bar],
    cost: &CostModel,
    params: &MethodParams,
) -> Result<Backtest, CalibrationError> {
    let id = &manifest.strategy_version_id;
    let rel: execution::RelativeExitPolicy = manifest
        .relative_exit
        .as_ref()
        .and_then(|r| serde_json::to_value(r).ok())
        .and_then(|v| serde_json::from_value(v).ok())
        .ok_or_else(|| CalibrationError::NoRelativeExit(id.clone()))?;
    if days.windows(2).any(|w| day(&w[0]) >= day(&w[1])) {
        return Err(CalibrationError::Unordered);
    }
    let hold = manifest
        .parameters
        .get(MAX_HOLD)
        .map(|p| p.value)
        .filter(|v| v.fract().is_zero() && *v >= Decimal::ONE && *v <= Decimal::TEN)
        .and_then(|v| rust_decimal::prelude::ToPrimitive::to_usize(&v));
    let quantity = manifest.sizing.sizing_ceiling_qty;
    let entry_cost =
        Decimal::ONE + (cost.half_spread_bp + cost.slippage_bp) / Decimal::from(10_000);
    let (mut signals, mut unfilled, mut unresolved) = (0u32, 0u32, 0u32);
    let mut trades = Vec::new();
    // (entry day, entry price, stop, exit leg once closed)
    let mut open: Option<(u32, Decimal, Decimal)> = None;
    for (i, bar) in days.iter().enumerate() {
        let idx = u32::try_from(i).map_err(|_| CalibrationError::Overflow)?;
        if let Some((entry_day, entry_price, stop)) = open {
            let held = i - entry_day as usize;
            let exit = if held >= hold.unwrap_or(usize::MAX) {
                Some((
                    "time_stop",
                    close_rule_fill(Some(bar.open), bar.close, cost),
                ))
            } else if let Some(px) = stop_fill(stop, bar, cost) {
                Some(("stop", px))
            } else if i + 1 == days.len() {
                Some(("data_end", close_rule_fill(None, bar.close, cost)))
            } else {
                None
            };
            if let Some((rule, price)) = exit {
                let leg = ExitLeg {
                    rule: rule.into(),
                    bar: idx,
                    quantity,
                    price,
                };
                trades.push(finish(
                    entry_day,
                    entry_price,
                    quantity,
                    leg,
                    days,
                    params,
                    cost,
                )?);
                open = None;
            }
        }
        if open.is_some() || (i + 1) < manifest.warmup_bars as usize {
            continue;
        }
        let atr_stop = strategy::manifest::atr_stop_offset_bp(manifest, &days[..=i]);
        let fs = features::FeatureSet {
            snapshot_id: "calibration-pool".into(),
            instrument_id: symbol.to_string(),
            window_end: bar.start + Duration::days(1),
            lookback_bars: idx + 1,
            warmup_ok: true,
            quality_flags: Vec::new(),
            values: atr_stop
                .map(|v| features::FeatureValue {
                    computation_id: "calibration-pool".into(),
                    name: strategy::manifest::ATR_STOP_FEATURE.into(),
                    value: v,
                    unit: "bp".into(),
                })
                .into_iter()
                .collect(),
        };
        if strategy::market_signal(manifest, &days[..=i], &fs).is_err() {
            continue;
        }
        signals += 1;
        let Some(next) = days.get(i + 1) else {
            unfilled += 1;
            continue;
        };
        if hold.is_none() {
            unresolved += 1;
            continue;
        }
        let fill = ceil_cent(next.open * entry_cost);
        let mut rel = rel.clone();
        if let Some(off) = atr_stop {
            rel.protective_stop.offset_bp = off;
        }
        let fills = [EntryFill {
            quantity,
            price: fill,
        }];
        let tick = Decimal::new(1, 2);
        match resolve_exit_policy(&rel, &fills, tick, manifest.sizing.lot_size, 0, u32::MAX) {
            Ok(p) => open = Some((idx + 1, fill, p.protective_stop.trigger)),
            Err(_) => unresolved += 1,
        }
    }
    let mut volumes: Vec<i64> = days.iter().map(|b| b.volume).collect();
    volumes.sort_unstable();
    let p10 = volumes
        .get(volumes.len().div_ceil(10).max(1) - 1)
        .copied()
        .unwrap_or(0);
    Ok(Backtest {
        trades,
        signals,
        unfilled,
        unresolved,
        late: 0,
        median_coverage_pct: Decimal::ZERO, // set against the job calendar by `calibrate`
        p10_bar_volume: p10,
        median_close: median(days.iter().map(|b| b.close).collect()),
    })
}

/// A closed position as a trade normalised to the reserved capital (the daily engine's rule).
fn finish(
    entry_day: u32,
    entry_price: Decimal,
    quantity: i64,
    leg: ExitLeg,
    days: &[market::Bar],
    params: &MethodParams,
    cost: &CostModel,
) -> Result<Trade, CalibrationError> {
    let q = Decimal::from(quantity);
    let basis = q
        .checked_mul(entry_price)
        .ok_or(CalibrationError::Overflow)?;
    let gross = q
        .checked_mul(leg.price)
        .and_then(|p| p.checked_sub(basis))
        .ok_or(CalibrationError::Overflow)?;
    let scaled = gross
        .checked_mul(params.reserved_capital)
        .and_then(|v| v.checked_div(basis))
        .ok_or(CalibrationError::Overflow)?;
    let fees = cost.fee_per_execution * Decimal::TWO;
    Ok(Trade {
        session: week_of(day(&days[entry_day as usize])),
        signal_bar: entry_day - 1,
        entry_bar: entry_day,
        exit_bar: leg.bar,
        quantity,
        entry_price,
        gross_usd: gross,
        executions: 2,
        net_per_reserved: scaled - fees,
        exits: vec![leg],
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

/// The daily engine's coverage: median over the calendar's weeks of member days / trading days x 100.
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

fn view<'a>(
    pool: &Pool<'a>,
    symbol: &'a str,
    sessions: &'a [SessionBars],
    no_prev: &'a BTreeMap<NaiveDate, Decimal>,
) -> PairData<'a> {
    PairData {
        symbol,
        manifest: pool.manifest,
        sessions,
        cost: pool.cost.clone(),
        feed: pool.feed,
        universe_size: pool.universe_size,
        news: &[],
        prev_closes: no_prev,
    }
}

/// The pooled job: one body per pool, in input order, `method_version` [`METHOD_VERSION`].
/// `prior_family`: selection-passed lineages of other jobs on the same data window (single-symbol
/// and pooled alike); the family is this job's selection-passed pools plus that
/// ([`run::family_size`]). `calendar`: the job's trading dates, ascending. A group that is not
/// strictly ascending or has fewer than two members is refused as [`CalibrationError::Unordered`].
pub fn calibrate(
    pools: &[Pool<'_>],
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
    // per pool: label, pooled weekly sessions, pooled backtest, member (sessions, backtest)
    let mut built = Vec::with_capacity(pools.len());
    for pool in pools {
        let symbols: Vec<&str> = pool.members.iter().map(|(s, _)| *s).collect();
        if symbols.len() < 2 || symbols.windows(2).any(|w| w[0] >= w[1]) {
            return Err(CalibrationError::Unordered);
        }
        let mut members = Vec::with_capacity(symbols.len());
        let mut all_days = Vec::new();
        for (symbol, days) in pool.members {
            let mut bt = backtest_member(pool.manifest, symbol, days, &pool.cost, params)?;
            let weeks = weekly_sessions(days, calendar);
            bt.median_coverage_pct = coverage(&weeks, calendar);
            all_days.extend_from_slice(days);
            members.push((weeks, bt));
        }
        let worst = |f: fn(&Backtest) -> Decimal| {
            members
                .iter()
                .map(|(_, b)| f(b))
                .min()
                .unwrap_or(Decimal::ZERO)
        };
        let mut trades: Vec<(usize, Trade)> = members
            .iter()
            .enumerate()
            .flat_map(|(k, (_, b))| b.trades.iter().cloned().map(move |t| (k, t)))
            .collect();
        trades.sort_by_key(|(k, t)| (t.session, *k, t.entry_bar)); // week, then member
        let pooled = Backtest {
            trades: trades.into_iter().map(|(_, t)| t).collect(),
            signals: members.iter().map(|(_, b)| b.signals).sum(),
            unfilled: members.iter().map(|(_, b)| b.unfilled).sum(),
            unresolved: members.iter().map(|(_, b)| b.unresolved).sum(),
            late: 0,
            median_coverage_pct: worst(|b| b.median_coverage_pct),
            p10_bar_volume: members
                .iter()
                .map(|(_, b)| b.p10_bar_volume)
                .min()
                .unwrap_or(0),
            median_close: worst(|b| b.median_close),
        };
        // every member's bars, in member order within each week: the data digest covers the group
        let weeks = weekly_sessions(&all_days, calendar);
        built.push((group_label(&symbols), weeks, pooled, members));
    }
    let no_prev = BTreeMap::new();
    let passed = pools
        .iter()
        .zip(&built)
        .filter(|(p, (label, weeks, bt, _))| {
            run::selection_passed(&view(p, label, weeks, &no_prev), params, bt)
        })
        .count() as u32;
    let family = run::family_size(passed, prior_family);
    pools
        .iter()
        .zip(&built)
        .map(|(p, (label, weeks, bt, members))| {
            let mut body = run::assess(
                &view(p, label, weeks, &no_prev),
                params,
                seed,
                family,
                &week_calendar,
                Some(bt),
            )?;
            let mut capacity_ok = body.capacity_ok;
            let mut member_reasons = Vec::new();
            for ((symbol, _), (msessions, mbt)) in p.members.iter().zip(members) {
                let m = run::assess(
                    &view(p, symbol, msessions, &no_prev),
                    params,
                    seed,
                    family,
                    &week_calendar,
                    Some(mbt),
                )?;
                capacity_ok &= m.capacity_ok;
                member_reasons.extend(m.support_reasons);
            }
            body.support_reasons = REASON_ORDER
                .iter()
                .filter(|r| {
                    body.support_reasons.iter().any(|s| s == *r)
                        || (MEMBER_REASONS.contains(r) && member_reasons.iter().any(|s| s == *r))
                })
                .map(|r| r.to_string())
                .collect();
            body.model_support = body.support_reasons.is_empty() && body.lower_bound.is_some();
            body.capacity_ok = capacity_ok;
            body.method_version = METHOD_VERSION.to_string();
            Ok(body)
        })
        .collect()
}
