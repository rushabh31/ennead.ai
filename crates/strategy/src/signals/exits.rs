//! Technical exits for a held long position. Pure: bars in, a level out; no clock, no IO.
//!
//! The chandelier trail (Chuck LeBeau; Kaufman, *Trading Systems and Methods*, ch. on stops)
//! hangs a stop `atr_mult` average true ranges below the highest close since entry. It follows a
//! winning trade up and never moves down, so a pullback of more than `atr_mult` ATRs from the
//! best close sells the position and keeps most of the move instead of giving it back.
use features::ta::volatility::atr;
use market::Bar;
use rust_decimal::{Decimal, RoundingStrategy};

/// The chandelier level at the close of the last bar of `bars` (session bars up to and including
/// the bar just closed, oldest first, `bar` ascending): `highest close among bars with
/// bar >= entry_bar - atr_mult * ATR(atr_period)` over all of `bars` (Wilder), rounded **down** to
/// `tick` so the level is never tighter than the rule.
///
/// `None` when there is no bar at or after `entry_bar`, ATR is still warming up, `tick` or
/// `atr_mult` is not positive, or the level is not above zero.
pub fn chandelier_level(
    bars: &[Bar],
    entry_bar: u32,
    atr_period: usize,
    atr_mult: Decimal,
    tick: Decimal,
) -> Option<Decimal> {
    if tick <= Decimal::ZERO || atr_mult <= Decimal::ZERO {
        return None;
    }
    let highest = bars
        .iter()
        .filter(|b| b.bar >= entry_bar)
        .map(|b| b.close)
        .max()?;
    let range = atr(bars, atr_period)?;
    // A flat tape has no volatility to trail by: the level would be the highest close itself and
    // the next close would sell the whole position.
    if range <= Decimal::ZERO {
        return None;
    }
    let raw = highest.checked_sub(atr_mult.checked_mul(range)?)?;
    let ticks = raw
        .checked_div(tick)?
        .round_dp_with_strategy(0, RoundingStrategy::ToNegativeInfinity);
    // `ticks` has no fraction and `tick` two places, so the level keeps the tick's scale ("51.10").
    let level = ticks.checked_mul(tick)?;
    (level > Decimal::ZERO).then_some(level)
}

/// A held position's trailing level after this bar: the higher of the level in force and the new
/// `level`. A trail is never lowered.
pub fn ratchet_trailing(current: Decimal, level: Option<Decimal>) -> Decimal {
    level.map_or(current, |l| current.max(l))
}
