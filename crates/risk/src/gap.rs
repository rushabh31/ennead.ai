//! Overnight-paper design 7 (slice N-B, frozen by N-P0): gap stress and the stress size cap of an
//! overnight version. Pure, `Decimal` only (vectors: contracts/test-vectors/gap-stress.json).
//!
//! Rules N-B implements:
//! - `gap_fraction`: over `days` (one per session, oldest first, split-adjusted), the largest
//!   one-night drop `(close[i-1] - open[i]) / close[i-1]`, exact (not rounded), never below
//!   [`GAP_FLOOR`]. Fewer than [`MIN_SESSIONS`] days is refused (`feature_unavailable:gap_stress`).
//! - `gap_stress_exit`: the lower of today's stress exit and `entry_limit * (1 - g)`, the latter
//!   rounded to 2 dp half-even (`Decimal::round_dp`, as every proposal money value).
//! - `stress_cap_qty`: `floor(stress_limit / (expected_entry - stress_exit))`, floored to whole
//!   lots; reported as `Binding::Stress` when it binds.
//!
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;

/// The least gap any symbol is stressed with (owner decision ON-2): 10%.
pub const GAP_FLOOR: Decimal = Decimal::from_parts(10, 0, 0, false, 2);

/// The least daily history a gap is measured on.
pub const MIN_SESSIONS: usize = 250;

/// One stored daily bar (split-adjusted), oldest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GapDay {
    pub open: Decimal,
    pub close: Decimal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum GapError {
    #[error("fewer than 250 sessions of daily history")]
    TooFewSessions,
    #[error("a daily price is not positive")]
    InvalidPrice,
    #[error("the stress exit is not below the expected entry")]
    InvalidStress,
    #[error("the lot size must be positive")]
    InvalidLot,
    #[error("arithmetic overflow")]
    Overflow,
    #[error("gap stress is not built (N-P0 stub)")]
    NotBuilt,
}

/// The gap `g` of `days`: the worst one-night drop as a fraction, at least [`GAP_FLOOR`].
pub fn gap_fraction(days: &[GapDay]) -> Result<Decimal, GapError> {
    if days.len() < MIN_SESSIONS {
        return Err(GapError::TooFewSessions);
    }
    if days
        .iter()
        .any(|d| d.open <= Decimal::ZERO || d.close <= Decimal::ZERO)
    {
        return Err(GapError::InvalidPrice);
    }
    days.windows(2).try_fold(GAP_FLOOR, |worst, w| {
        let drop = (w[0].close - w[1].open)
            .checked_div(w[0].close)
            .ok_or(GapError::Overflow)?;
        Ok(worst.max(drop))
    })
}

/// The overnight stress exit: `min(today_stress_exit, round_2dp_half_even(entry_limit * (1 - g)))`.
pub fn gap_stress_exit(
    today_stress_exit: Decimal,
    entry_limit: Decimal,
    gap: Decimal,
) -> Result<Decimal, GapError> {
    if entry_limit <= Decimal::ZERO || today_stress_exit <= Decimal::ZERO {
        return Err(GapError::InvalidPrice);
    }
    if gap < Decimal::ZERO {
        return Err(GapError::InvalidStress);
    }
    let gapped = entry_limit
        .checked_mul(Decimal::ONE - gap)
        .ok_or(GapError::Overflow)?
        .round_dp(2) // banker's rounding: half-even, as every proposal money value
        .max(Decimal::new(1, 2));
    Ok(today_stress_exit.min(gapped))
}

/// The most shares, in whole lots, whose gap loss stays within `stress_limit`.
pub fn stress_cap_qty(
    stress_limit: Decimal,
    expected_entry: Decimal,
    stress_exit: Decimal,
    lot_size: i64,
) -> Result<i64, GapError> {
    if lot_size <= 0 {
        return Err(GapError::InvalidLot);
    }
    if expected_entry <= stress_exit {
        return Err(GapError::InvalidStress);
    }
    if stress_limit <= Decimal::ZERO {
        return Ok(0);
    }
    let shares = stress_limit
        .checked_div(expected_entry - stress_exit)
        .and_then(|q| q.floor().to_i64())
        .ok_or(GapError::Overflow)?;
    Ok(shares / lot_size * lot_size)
}
