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
//! Each member is replayed by the daily engine ([`crate::daily::backtest`]), whose initial stop is the
//! manifest's volatility stop (firm review #9) where it has one. Pure: no IO, no clock.
use crate::daily::{week_of, weekly_sessions};
use crate::run;
use crate::types::{
    Backtest, CalibrationBody, CalibrationError, CostModel, MethodParams, PairData, SessionBars,
    Trade,
};
use chrono::NaiveDate;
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

/// Replays one member: the daily engine ([`crate::daily::backtest`], which applies the volatility
/// stop) with no peers and the pool's one cost model.
pub fn backtest_member(
    manifest: &strategy::StrategyManifest,
    symbol: &str,
    days: &[market::Bar],
    cost: &CostModel,
    params: &MethodParams,
) -> Result<Backtest, CalibrationError> {
    crate::daily::backtest(
        &crate::daily::DailyPair {
            symbol,
            manifest,
            days,
            peers: &[],
            cost: cost.clone(),
            feed: "",
            universe_size: 0,
        },
        params,
    )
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
