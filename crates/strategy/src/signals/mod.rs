//! Rule-based signal generators built on `features::ta` and `features::stats` (library only: the
//! scorer, ranking and baseline proposal do not call them yet; a model's text never reaches here).
//!
//! The desk is long-only cash US equity, so a signal can only ask to enter long, exit or hold.
//! A signal never sizes or places an order: deterministic sizing and the gates decide that.
pub mod daily_reversal;
pub mod ensemble;
pub mod exits;
pub mod gap_drift;
pub mod intraday_momentum;
pub mod news_reaction;
pub mod regime;
pub mod relative_strength;
pub mod reversion;
pub mod trend;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalSide {
    /// Open or add to a long position.
    EnterLong,
    /// Close an existing long position.
    ExitLong,
    /// Do nothing.
    Hold,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Signal {
    pub side: SignalSide,
    /// Conviction in [0, 1]; 0 for `Hold`.
    pub strength: Decimal,
    /// Stable snake_case reason codes, for example `ma_cross_up`, `rsi_oversold`.
    pub reason_codes: Vec<String>,
}

impl Signal {
    pub fn hold(reason: &str) -> Self {
        Signal {
            side: SignalSide::Hold,
            strength: Decimal::ZERO,
            reason_codes: vec![reason.to_string()],
        }
    }

    /// Strength clamped into [0, 1] and normalised (no trailing zeros).
    pub fn new(side: SignalSide, strength: Decimal, reason_codes: Vec<String>) -> Self {
        let strength = if side == SignalSide::Hold {
            Decimal::ZERO
        } else {
            // Normalised so equal strengths compare and serialise identically ("1" vs "1.000").
            strength.max(Decimal::ZERO).min(Decimal::ONE).normalize()
        };
        Signal {
            side,
            strength,
            reason_codes,
        }
    }
}
