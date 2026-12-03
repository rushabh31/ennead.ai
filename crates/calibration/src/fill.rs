//! Fill model (design 4.2). Pure `Decimal` arithmetic: buys round up to the cent, sells round down.
use crate::types::CostModel;
use chrono::Duration;
use rust_decimal::{Decimal, RoundingStrategy};

const BP: i64 = 10_000;
const TICK: Decimal = Decimal::from_parts(1, 0, 0, false, 2);

fn bp(v: Decimal) -> Decimal {
    v / Decimal::from(BP)
}

pub(crate) fn ceil_cent(v: Decimal) -> Decimal {
    let mut d = v.round_dp_with_strategy(2, RoundingStrategy::ToPositiveInfinity);
    d.rescale(2);
    d
}

pub(crate) fn floor_cent(v: Decimal) -> Decimal {
    let mut d = v.round_dp_with_strategy(2, RoundingStrategy::ToNegativeInfinity);
    d.rescale(2);
    d
}

/// The ask a run would see at the decision: `ceil_cent(close * (1 + h))`. Never the signal bar's close.
pub fn entry_limit(close: Decimal, cost: &CostModel) -> Decimal {
    ceil_cent(close * (Decimal::ONE + bp(cost.half_spread_bp)))
}

/// The entry fill in the bar after the signal (a Market decision lives 60 s): the marketable price
/// at the open when it is within the limit, else the limit when the ask at the bar's low traded
/// through it by more than a tick (`< limit - 0.01`; a touch is not a fill), else no fill.
pub fn entry_fill(limit: Decimal, next: &market::Bar, cost: &CostModel) -> Option<Decimal> {
    let h = bp(cost.half_spread_bp);
    let s = bp(cost.slippage_bp);
    let at_open = ceil_cent(next.open * (Decimal::ONE + h + s));
    if at_open <= limit {
        return Some(at_open);
    }
    (ceil_cent(next.low * (Decimal::ONE + h)) < limit - TICK).then_some(limit)
}

/// The native stop's fill in `bar`: `None` when the low never reached the stop; otherwise the lower
/// of the stop and the open (a gap through the stop fills at the open), less stop slippage.
pub fn stop_fill(stop: Decimal, bar: &market::Bar, cost: &CostModel) -> Option<Decimal> {
    (bar.low <= stop)
        .then(|| floor_cent(stop.min(bar.open) * (Decimal::ONE - bp(cost.stop_slippage_bp))))
}

/// A close-rule exit goes out after the close and fills at the next bar's open; with no next bar it
/// fills at the closing price. Either way less the half spread and slippage.
pub fn close_rule_fill(next_open: Option<Decimal>, close: Decimal, cost: &CostModel) -> Decimal {
    let reference = next_open.unwrap_or(close);
    floor_cent(reference * (Decimal::ONE - bp(cost.half_spread_bp) - bp(cost.slippage_bp)))
}

/// The quote the features see at the close of `bar`: history has none, so it is the cost model's
/// spread around the close, rounded outward to the cent, sizes 100, observed at the end of the bar.
pub fn synthetic_quote(symbol: &str, bar: &market::Bar, cost: &CostModel) -> market::Quote {
    let h = bp(cost.half_spread_bp);
    market::Quote {
        instrument_id: symbol.to_string(),
        bid: floor_cent(bar.close * (Decimal::ONE - h)),
        ask: ceil_cent(bar.close * (Decimal::ONE + h)),
        bid_size: 100,
        ask_size: 100,
        observed_at: bar.start + Duration::minutes(1),
        age_ms: 0,
    }
}
