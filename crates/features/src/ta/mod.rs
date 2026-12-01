//! Technical-analysis indicators (library only: `compute()` / `features@1` does not call them yet).
//!
//! Conventions shared by every indicator in `ta` and `stats`:
//! - Money, prices, quantities and ratios are `Decimal`. Never `f64`.
//! - Input is `&[Decimal]` (one price series, oldest first) or `&[market::Bar]` (OHLCV, oldest first).
//! - A `*_series` function returns a [`Series`] of the same length as the input; an element is
//!   `None` until enough bars exist (warmup) or when a denominator is zero.
//! - The plain function returns the latest value (`Option<Decimal>`), normally `latest(&series)`.
//! - No panics: checked division, `None` on too few bars, zero periods or zero denominators.
//! - No wall clock, no hash-map iteration order. Same input, same output, bit for bit.
//! - Full precision internally. Round only when presenting, with [`round_out`] (half-even).
pub mod momentum;
pub mod trend;
pub mod volatility;
pub mod volume;

use rust_decimal::{Decimal, RoundingStrategy};

/// One value per input bar; `None` during warmup or when undefined.
pub type Series = Vec<Option<Decimal>>;

/// The last element of a series, if it is defined.
pub fn latest(series: &[Option<Decimal>]) -> Option<Decimal> {
    series.last().copied().flatten()
}

/// Half-even rounding to `dp` places, the project-wide presentation rule.
pub fn round_out(v: Decimal, dp: u32) -> Decimal {
    v.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven)
}

/// Closing prices of a bar window, oldest first.
pub fn closes(bars: &[market::Bar]) -> Vec<Decimal> {
    bars.iter().map(|b| b.close).collect()
}

/// Typical price (high + low + close) / 3.
pub fn typical_price(b: &market::Bar) -> Decimal {
    (b.high + b.low + b.close) / Decimal::from(3)
}

/// True range against the previous close; the first bar uses high - low.
pub fn true_range(prev_close: Option<Decimal>, b: &market::Bar) -> Decimal {
    let hl = b.high - b.low;
    match prev_close {
        Some(pc) => hl.max((b.high - pc).abs()).max((b.low - pc).abs()),
        None => hl,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn latest_and_rounding() {
        assert_eq!(latest(&[None, Some(dec!(1))]), Some(dec!(1)));
        assert_eq!(latest(&[Some(dec!(1)), None]), None);
        assert_eq!(latest(&[]), None);
        assert_eq!(round_out(dec!(2.345), 2), dec!(2.34));
        assert_eq!(round_out(dec!(2.355), 2), dec!(2.36));
    }
}
