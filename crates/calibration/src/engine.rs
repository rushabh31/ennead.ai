//! Backtest engine (design 4.1). Mirrors `storage::market_runs::start_in_tx` and
//! `storage::positions::market_exit` using the same pure functions they call: features
//! (`features::compute_from_bars`), the entry signal (`strategy::market_signal`), the exit levels
//! (`execution::resolve_exit_policy`), the chandelier trail and `execution::next_exit`. It
//! re-implements no signal and no exit rule.
use crate::fill::{close_rule_fill, entry_fill, entry_limit, stop_fill, synthetic_quote};
use crate::types::{
    Backtest, CalibrationError, CostModel, ExitLeg, MethodParams, PairData, SessionBars, Trade,
};
use chrono::Duration;
use execution::exit_resolve::{last_full_bar, resolve_exit_policy};
use execution::{EntryFill, ExitRule, ExitState};
use rust_decimal::{Decimal, RoundingStrategy};

const TICK_HUNDREDTHS: i64 = 1;

fn tick() -> Decimal {
    Decimal::new(TICK_HUNDREDTHS, 2)
}

/// An exit order working until the next bar.
struct Pending {
    rule: &'static str,
    quantity: i64,
    scale_out: bool,
}

struct Position {
    signal_bar: u32,
    entry_bar: u32,
    entry_price: Decimal,
    quantity: i64,
    open: i64,
    policy: domain::proposal::ExitPolicy,
    state: ExitState,
    pending: Option<Pending>,
    legs: Vec<ExitLeg>,
}

impl Position {
    fn exit(&mut self, rule: &str, bar: u32, quantity: i64, price: Decimal) {
        let quantity = quantity.min(self.open);
        self.open -= quantity;
        self.legs.push(ExitLeg {
            rule: rule.to_string(),
            bar,
            quantity,
            price,
        });
    }
}

#[derive(Default)]
struct Counts {
    signals: u32,
    unfilled: u32,
    unresolved: u32,
    late: u32,
}

pub fn backtest(pair: &PairData<'_>, params: &MethodParams) -> Result<Backtest, CalibrationError> {
    let id = &pair.manifest.strategy_version_id;
    let rel = pair
        .manifest
        .relative_exit
        .as_ref()
        .ok_or_else(|| CalibrationError::NoRelativeExit(id.clone()))?;
    // Same JSON shape in both crates (they do not depend on each other), as `market_proposal` does.
    let rel: execution::RelativeExitPolicy = serde_json::to_value(rel)
        .and_then(serde_json::from_value)
        .map_err(|_| CalibrationError::NoRelativeExit(id.clone()))?;
    if pair.sessions.windows(2).any(|w| w[0].date >= w[1].date)
        || pair
            .news
            .windows(2)
            .any(|w| w[0].usable_at > w[1].usable_at)
    {
        return Err(CalibrationError::Unordered);
    }
    let mut counts = Counts::default();
    let mut trades = Vec::new();
    for session in pair.sessions {
        replay_session(pair, params, &rel, session, &mut counts, &mut trades)?;
    }
    let (median_coverage_pct, p10_bar_volume, median_close) = data_stats(pair.sessions);
    Ok(Backtest {
        trades,
        signals: counts.signals,
        unfilled: counts.unfilled,
        unresolved: counts.unresolved,
        late: counts.late,
        median_coverage_pct,
        p10_bar_volume,
        median_close,
    })
}

fn replay_session(
    pair: &PairData<'_>,
    params: &MethodParams,
    rel: &execution::RelativeExitPolicy,
    session: &SessionBars,
    counts: &mut Counts,
    trades: &mut Vec<Trade>,
) -> Result<(), CalibrationError> {
    let manifest = pair.manifest;
    let cost = &pair.cost;
    let bars = &session.bars;
    if bars.windows(2).any(|w| w[0].bar >= w[1].bar) {
        return Err(CalibrationError::Unordered);
    }
    // The last bar of the regular session, as a Market run counts it (`close_at - 1 minute`).
    let session_close_bar = u32::try_from(
        (session.close_at - session.open_at)
            .num_minutes()
            .saturating_sub(1),
    )
    .unwrap_or(u32::MAX);
    let last_full = last_full_bar(session_close_bar);
    let quantity = manifest.sizing.sizing_ceiling_qty;
    let mut position: Option<Position> = None;

    for (i, bar) in bars.iter().enumerate() {
        let next = bars.get(i + 1);
        if let Some(p) = position.as_mut() {
            // 1. Stop and the working exit order, in this bar. A breached stop wins over a working
            // order for the shares still open (the stop is native, the order only goes at the open).
            if let Some(px) = stop_fill(p.policy.protective_stop.trigger, bar, cost) {
                p.pending = None;
                p.exit("stop", bar.bar, p.open, px);
            } else if let Some(pend) = p.pending.take() {
                let px = close_rule_fill(Some(bar.open), bar.close, cost);
                p.exit(pend.rule, bar.bar, pend.quantity, px);
                if pend.scale_out {
                    p.state.scale_out_working = false;
                }
            }
            if p.open > 0 {
                // 2. Close rules at the close of this bar: one per close.
                let fire = close_rule(p, manifest, bars, i, last_full);
                match (fire, next) {
                    (Some(f), Some(_)) => {
                        if f.scale_out {
                            p.state.scale_out_submitted = true;
                            p.state.scale_out_working = true;
                        }
                        p.pending = Some(f);
                    }
                    (Some(f), None) => {
                        // No next bar to work an order on: the whole open quantity closes here,
                        // never only the scale-out part (a Market position is never carried).
                        let px = close_rule_fill(None, bar.close, cost);
                        p.exit(f.rule, bar.bar, p.open, px);
                    }
                    (None, None) => {
                        // The data ends before the flatten bar: a Market position is never carried.
                        let px = close_rule_fill(None, bar.close, cost);
                        p.exit("data_end", bar.bar, p.open, px);
                    }
                    (None, Some(_)) => {}
                }
            }
            if position.as_ref().is_some_and(|p| p.open == 0) {
                if let Some(p) = position.take() {
                    trades.push(finish(p, session, params, cost)?);
                }
            }
        }
        if position.is_some() || (i + 1) < manifest.warmup_bars as usize {
            continue;
        }
        // 3. A new signal at the close of this bar (one position at a time; none while an exit works).
        let window_end = bar.start + Duration::minutes(1);
        let quote = synthetic_quote(pair.symbol, bar, cost);
        let Ok(mut features) = features::compute_from_bars(
            "calibration",
            pair.symbol,
            &bars[..=i],
            Some(&quote),
            window_end,
        ) else {
            continue;
        };
        // Context (finding-edge 4.1, 4.3): the prior session's close from the map only, and only the
        // stories usable by this close, so no later story can leak in (a backfilled row carries no
        // `received_at`, so it replays like a live one). Alpaca news history is unverified.
        let ctx = features::context::DayContext {
            prev_close: pair.prev_closes.get(&session.date).copied(),
            news: &pair.news[..pair.news.partition_point(|n| n.usable_at <= window_end)],
        };
        features::context::add_context(&mut features, &bars[..=i], &ctx, window_end);
        if strategy::market_signal(manifest, &bars[..=i], &features).is_err() {
            continue;
        }
        counts.signals += 1;
        let limit = entry_limit(bar.close, cost);
        let entry_bar = bar.bar + 1;
        let resolve = |price: Decimal| {
            resolve_exit_policy(
                rel,
                &[EntryFill { quantity, price }],
                tick(),
                manifest.sizing.lot_size,
                entry_bar,
                session_close_bar,
            )
        };
        let Ok(at_limit) = resolve(limit) else {
            counts.unresolved += 1;
            continue;
        };
        if at_limit.time_stop_bar > last_full {
            counts.late += 1;
            continue;
        }
        let Some(fill) = next
            .filter(|n| n.bar == entry_bar)
            .and_then(|n| entry_fill(limit, n, cost))
        else {
            counts.unfilled += 1;
            continue;
        };
        let Ok(policy) = resolve(fill) else {
            counts.unresolved += 1;
            continue;
        };
        position = Some(Position {
            signal_bar: bar.bar,
            entry_bar,
            entry_price: fill,
            quantity,
            open: quantity,
            policy,
            state: ExitState::default(),
            pending: None,
            legs: Vec::new(),
        });
    }
    Ok(())
}

/// The exit order the close of `bars[i]` raises, if any. Flatten before the close, then the
/// chandelier ratchet, then `execution::next_exit`.
fn close_rule(
    p: &mut Position,
    manifest: &strategy::StrategyManifest,
    bars: &[market::Bar],
    i: usize,
    last_full: u32,
) -> Option<Pending> {
    let bar = &bars[i];
    if bar.bar >= last_full {
        return Some(Pending {
            rule: "session_close",
            quantity: p.open,
            scale_out: false,
        });
    }
    if let Some(ch) = manifest
        .relative_exit
        .as_ref()
        .and_then(|r| r.chandelier.as_ref())
    {
        let level = strategy::signals::exits::chandelier_level(
            &bars[..=i],
            p.entry_bar,
            ch.atr_period as usize,
            ch.atr_mult,
            tick(),
        );
        let current = p.policy.trailing_exit.trigger_close_lte;
        p.policy.trailing_exit.trigger_close_lte =
            strategy::signals::exits::ratchet_trailing(current, level);
    }
    execution::next_exit(&p.policy, p.state, bar.bar, bar.close, p.open).map(|(rule, qty, _)| {
        Pending {
            rule: rule.name(),
            quantity: qty,
            scale_out: rule == ExitRule::ScaleOut,
        }
    })
}

/// A closed position as a trade, normalized to the reserved capital (design 4.4).
fn finish(
    p: Position,
    session: &SessionBars,
    params: &MethodParams,
    cost: &CostModel,
) -> Result<Trade, CalibrationError> {
    let q = Decimal::from(p.quantity);
    let mut proceeds = Decimal::ZERO;
    for leg in &p.legs {
        proceeds = Decimal::from(leg.quantity)
            .checked_mul(leg.price)
            .and_then(|v| proceeds.checked_add(v))
            .ok_or(CalibrationError::Overflow)?;
    }
    let gross = proceeds
        .checked_sub(
            q.checked_mul(p.entry_price)
                .ok_or(CalibrationError::Overflow)?,
        )
        .ok_or(CalibrationError::Overflow)?;
    let executions = u32::try_from(p.legs.len() + 1).map_err(|_| CalibrationError::Overflow)?;
    let scaled = gross
        .checked_mul(params.reserved_capital)
        .and_then(|v| v.checked_div(q.checked_mul(p.entry_price)?))
        .ok_or(CalibrationError::Overflow)?;
    let fees = cost
        .fee_per_execution
        .checked_mul(Decimal::from(executions))
        .ok_or(CalibrationError::Overflow)?;
    let exit_bar = p.legs.last().map_or(p.entry_bar, |l| l.bar);
    Ok(Trade {
        session: session.date,
        signal_bar: p.signal_bar,
        entry_bar: p.entry_bar,
        exit_bar,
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

/// Median session coverage (bars present / minutes of the session, in percent), the 10th
/// percentile (nearest rank) of one-minute bar volume, and the median close, over all sessions.
fn data_stats(sessions: &[SessionBars]) -> (Decimal, i64, Decimal) {
    let coverage = sessions
        .iter()
        .map(|s| {
            let minutes = (s.close_at - s.open_at).num_minutes().max(1);
            Decimal::from(s.bars.len() as i64) * Decimal::ONE_HUNDRED / Decimal::from(minutes)
        })
        .collect();
    let mut volumes: Vec<i64> = sessions
        .iter()
        .flat_map(|s| s.bars.iter().map(|b| b.volume))
        .collect();
    volumes.sort_unstable();
    let p10 = if volumes.is_empty() {
        0
    } else {
        volumes[volumes.len().div_ceil(10).max(1) - 1]
    };
    let closes = sessions
        .iter()
        .flat_map(|s| s.bars.iter().map(|b| b.close))
        .collect();
    (median(coverage), p10, median(closes))
}
