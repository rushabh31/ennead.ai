//! The pure job (design 4.6, 11.4). Package B owns this file.
//!
//! `calibrate` backtests every pair with `engine::backtest`, selects on A, fixes the family size and
//! evaluates B. [`assess`] is the per-pair evaluation on an already computed [`Backtest`]; it is
//! public so the statistics can be tested without the engine.
use crate::stats;
use crate::types::{
    Backtest, CalibrationBody, CalibrationError, MethodParams, PairData, Trade, METHOD_VERSION,
};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use rust_decimal::{Decimal, RoundingStrategy};
use std::collections::BTreeSet;

/// Backtests every pair (engine), selects on A, sets the family size, evaluates on B. `prior_family`:
/// lineages already calibrated with selection passed for the same `data_to` (4.6). One body per pair,
/// in input order.
pub fn calibrate(
    pairs: &[PairData<'_>],
    params: &MethodParams,
    seed: u64,
    prior_family: u32,
) -> Result<Vec<CalibrationBody>, CalibrationError> {
    let calendar: Vec<NaiveDate> = pairs
        .iter()
        .flat_map(|p| p.sessions.iter().map(|s| s.date))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    calibrate_on(pairs, params, seed, prior_family, &calendar)
}

/// [`calibrate`] with the job's own session calendar (ascending), so a pair that lacks the last
/// sessions of the job is judged stale against the calendar and not only against the other pairs.
pub fn calibrate_on(
    pairs: &[PairData<'_>],
    params: &MethodParams,
    seed: u64,
    prior_family: u32,
    calendar: &[NaiveDate],
) -> Result<Vec<CalibrationBody>, CalibrationError> {
    for p in pairs {
        if p.sessions.windows(2).any(|w| w[0].date >= w[1].date) {
            return Err(CalibrationError::Unordered);
        }
    }
    let mut backtests: Vec<Option<Backtest>> = Vec::with_capacity(pairs.len());
    for p in pairs {
        if p.manifest.relative_exit.is_none() {
            backtests.push(None); // no_exit_policy: nothing to replay
        } else {
            backtests.push(Some(crate::engine::backtest(p, params)?));
        }
    }
    let passed = pairs
        .iter()
        .zip(&backtests)
        .filter(|(p, bt)| bt.as_ref().is_some_and(|b| selection_passed(p, params, b)))
        .count() as u32;
    let family = family_size(passed, prior_family);
    pairs
        .iter()
        .zip(&backtests)
        .map(|(p, bt)| assess(p, params, seed, family, calendar, bt.as_ref()))
        .collect()
}

/// The family size `m` (4.6): this job's selection-passed pairs plus the selection-passed lineages of
/// other jobs on the same data window, at least 1. Additive, so splitting the work over several
/// invocations never shrinks `m`.
pub fn family_size(passed: u32, prior_family: u32) -> u32 {
    passed.saturating_add(prior_family).max(1)
}

fn dates(p: &PairData<'_>) -> Vec<NaiveDate> {
    p.sessions.iter().map(|s| s.date).collect()
}

/// The sessions the window covers: the last `selection + evaluation` ones, or all when fewer.
fn window<'a>(p: &PairData<'a>, params: &MethodParams) -> &'a [crate::types::SessionBars] {
    let n = (params.selection_sessions + params.evaluation_sessions) as usize;
    let s = p.sessions;
    &s[s.len().saturating_sub(n)..]
}

/// A, selection: at least `min_selection_trades` trades in the selection sessions and a positive mean.
pub fn selection_passed(p: &PairData<'_>, params: &MethodParams, bt: &Backtest) -> bool {
    let Some(sp) = stats::split(&dates(p), params) else {
        return false;
    };
    let a = series(&bt.trades, &sp.selection);
    selection_ok(&a, params)
}

fn selection_ok(a: &[(NaiveDate, Decimal)], params: &MethodParams) -> bool {
    if a.len() < params.min_selection_trades as usize || a.is_empty() {
        return false;
    }
    let sum = a.iter().fold(Decimal::ZERO, |s, (_, v)| s + *v);
    sum > Decimal::ZERO
}

fn series(trades: &[Trade], in_sessions: &[NaiveDate]) -> Vec<(NaiveDate, Decimal)> {
    trades
        .iter()
        .filter(|t| in_sessions.binary_search(&t.session).is_ok())
        .map(|t| (t.session, t.net_per_reserved))
        .collect()
}

fn round(v: Decimal, dp: u32, how: RoundingStrategy) -> Decimal {
    v.round_dp_with_strategy(dp, how)
}

/// Evaluates one pair on B and builds its stored body (4.6). `family_size` is `m`; `calendar` is the
/// ascending union of the job's session dates (used for the "B ends at most 3 sessions before the end"
/// rule, since the job's `--to` is the last date of the calendar). `bt` is `None` when the manifest has
/// no exit policy (then nothing is replayed and every statistic is absent).
pub fn assess(
    p: &PairData<'_>,
    params: &MethodParams,
    seed: u64,
    family_size: u32,
    calendar: &[NaiveDate],
    bt: Option<&Backtest>,
) -> Result<CalibrationBody, CalibrationError> {
    let win = window(p, params);
    let win_dates: Vec<NaiveDate> = win.iter().map(|s| s.date).collect();
    // The stored row requires selection_to < evaluation_from, so a window needs two sessions at least.
    // Fewer than selection + evaluation sessions still yields a (never supported) body: the first
    // third, at least one session, plays A; the `too_few_sessions` reason is always added.
    if win_dates.len() < 2 {
        return Err(CalibrationError::Unordered);
    }
    let data_from = win_dates[0];
    let data_to = win_dates[win_dates.len() - 1];
    let full_window =
        win_dates.len() >= (params.selection_sessions + params.evaluation_sessions) as usize;
    let (selection, evaluation) = match stats::split(&win_dates, params) {
        Some(sp) => (sp.selection, sp.evaluation),
        None => {
            let k = (win_dates.len() / 3).max(1);
            (win_dates[..k].to_vec(), win_dates[k..].to_vec())
        }
    };
    let (sel_from, sel_to) = (selection[0], selection[selection.len() - 1]);
    let (ev_from, ev_to) = (evaluation[0], evaluation[evaluation.len() - 1]);
    let valid_until: DateTime<Utc> = win
        .last()
        .map(|s| s.close_at)
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
        + Duration::days(i64::from(params.valid_days));

    let empty = Backtest {
        trades: Vec::new(),
        signals: 0,
        unfilled: 0,
        unresolved: 0,
        late: 0,
        median_coverage_pct: Decimal::ZERO,
        p10_bar_volume: 0,
        median_close: Decimal::ZERO,
    };
    let b = bt.unwrap_or(&empty);
    let a_x = series(&b.trades, &selection);
    let b_x = series(&b.trades, &evaluation);
    let n = b_x.len() as u32;
    let trade_sessions = b_x.iter().map(|(d, _)| *d).collect::<BTreeSet<_>>();
    let g = trade_sessions.len() as u32;

    // support reasons, in the order of the 4.6 table
    let mut reasons: Vec<&str> = Vec::new();
    if !selection_ok(&a_x, params) {
        reasons.push("selection_failed");
    }
    if n < params.min_trades {
        reasons.push("too_few_trades");
    }
    if g < params.min_trade_sessions || !full_window {
        reasons.push("too_few_sessions");
    }
    let idx = |d: &NaiveDate| evaluation.iter().position(|e| e == d);
    let span = match (
        trade_sessions.first().and_then(idx),
        trade_sessions.last().and_then(idx),
    ) {
        (Some(f), Some(l)) => l - f,
        _ => 0,
    };
    if (span as u32) < params.min_span_sessions {
        reasons.push("short_span");
    }
    let recent: Vec<NaiveDate> = evaluation
        .iter()
        .rev()
        .take(params.recent_sessions as usize)
        .copied()
        .collect();
    let recent_trades = b_x.iter().filter(|(d, _)| recent.contains(d)).count() as u32;
    // Measured from the pair's own last session that has bars (never later than B's end), so a
    // symbol missing its last sessions of bars is stale. Without any bars at all, from B's end.
    let own_end = p
        .sessions
        .iter()
        .rev()
        .find(|s| !s.bars.is_empty())
        .map_or(ev_to, |s| s.date.min(ev_to));
    let behind = calendar.iter().filter(|d| **d > own_end).count() as u32;
    if recent_trades < params.min_recent_trades || behind > params.max_gap_to_end_sessions {
        reasons.push("stale");
    }
    if b.median_coverage_pct < params.min_coverage_pct {
        reasons.push("thin_data");
    }
    if bt.is_none() || (b.signals > 0 && b.unresolved >= b.signals) {
        reasons.push("no_exit_policy");
    }
    if b.median_close < Decimal::ONE || b.median_close > params.reserved_capital {
        reasons.push("price_out_of_range");
    }

    // statistics, from B only
    let m = family_size.max(1);
    let mut ev_net = None;
    let mut lower_bound = None;
    let mut es95 = None;
    let mut stdev = None;
    let mut stress_ratio = None;
    let floor = stats::stop_floor(p.manifest, &p.cost, params);
    if let (Some(cm), Some(sf)) = (stats::cluster_mean(&b_x), floor) {
        let pseed = stats::pair_seed(seed, p.symbol, &p.manifest.strategy_version_id.clone());
        let z = stats::bonferroni_z(params.alpha, m);
        let boot = stats::bootstrap_lcb(&b_x, params.alpha, params.bootstrap_resamples, pseed);
        let vals: Vec<Decimal> = b_x.iter().map(|(_, v)| *v).collect();
        let es = features::stats::performance::historical_es(&vals, Decimal::new(95, 2));
        let sd = features::stats::descriptive::stdev(&vals, 1);
        if let (Some(z), Some(boot), Some(es), Some(sd)) = (z, boot, es, sd) {
            let normal = z
                .checked_mul(cm.se)
                .and_then(|zs| cm.mean.checked_sub(zs))
                .ok_or(CalibrationError::Overflow)?;
            let lb = normal.min(boot);
            let es_v = es.max(sf).max(Decimal::ZERO);
            let worst = b
                .trades
                .iter()
                .filter(|t| {
                    selection.binary_search(&t.session).is_ok()
                        || evaluation.binary_search(&t.session).is_ok()
                })
                .map(|t| -t.net_per_reserved)
                .fold(Decimal::ZERO, Decimal::max);
            let ratio = if sf > Decimal::ZERO {
                worst.checked_div(sf).ok_or(CalibrationError::Overflow)?
            } else {
                Decimal::ZERO
            }
            .max(params.stress_floor);
            ev_net = Some(round(cm.mean, 2, RoundingStrategy::MidpointNearestEven));
            lower_bound = Some(round(lb, 2, RoundingStrategy::ToNegativeInfinity));
            es95 = Some(round(es_v, 2, RoundingStrategy::ToPositiveInfinity));
            stdev = Some(round(sd, 4, RoundingStrategy::MidpointNearestEven));
            stress_ratio = Some(round(ratio, 4, RoundingStrategy::ToPositiveInfinity));
        }
    }

    let model_support = reasons.is_empty() && lower_bound.is_some();
    let capacity_ok = capacity_ok(p, params, b);
    Ok(CalibrationBody {
        symbol: p.symbol.to_string(),
        strategy_version_id: p.manifest.strategy_version_id.clone(),
        manifest_digest: p.manifest.content_digest.clone(),
        method_version: METHOD_VERSION.to_string(),
        params: params.clone(),
        cost_model: p.cost.clone(),
        seed,
        feed: p.feed.to_string(),
        universe_size: p.universe_size,
        data_from,
        data_to,
        selection_from: sel_from,
        selection_to: sel_to,
        evaluation_from: ev_from,
        evaluation_to: ev_to,
        data_digest: stats::data_digest(p.feed, win, p.news, p.prev_closes),
        family_size: m,
        signals: b.signals,
        unfilled: b.unfilled,
        selection_trades: a_x.len() as u32,
        sample_size: n,
        trade_sessions: g,
        ev_net,
        lower_bound,
        es95,
        stdev,
        stress_ratio,
        model_support,
        support_reasons: reasons.iter().map(|s| s.to_string()).collect(),
        capacity_ok,
        lambda: params.lambda,
        reserved_capital: params.reserved_capital,
        valid_until,
    })
}

/// `floor(p10 bar volume * max_participation_pct / 100) >= ceil(R / median close)` (4.6).
fn capacity_ok(p: &PairData<'_>, params: &MethodParams, b: &Backtest) -> bool {
    if b.median_close <= Decimal::ZERO {
        return false;
    }
    let cap = Decimal::from(b.p10_bar_volume)
        .checked_mul(p.manifest.capacity.max_participation_pct)
        .and_then(|v| v.checked_div(Decimal::from(100)))
        .map(|v| v.floor());
    let need = params
        .reserved_capital
        .checked_div(b.median_close)
        .map(|v| v.ceil());
    matches!((cap, need), (Some(c), Some(n)) if c >= n)
}
