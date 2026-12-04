//! The paper position agent's exit-policy registry (spec §8A–8C; plan 2026-12-04 D2 b, P1).
//!
//! The agent names a policy id (and, for a trim, a fraction from a fixed set); this module
//! decides what that means against the current [`PositionFrame`]. A model's text never carries a
//! price or a quantity: every level and size is computed here. Every action only reduces risk:
//! a sell is at most `held - pending_exit`, and a stop is only ever raised, never to or above
//! the executable mark. Pure: no IO, no clock. Long only.
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};
use std::str::FromStr;

/// The registered exit policies. Versioned ids; a new behaviour gets a new id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PolicyId {
    /// Sell everything held that no exit is already selling, now, at market.
    #[serde(rename = "exit-all/v1")]
    ExitAll,
    /// Sell a fixed fraction ([`TRIM_FRACTIONS_BP`]) of the held quantity, now, at market.
    #[serde(rename = "trim/v1")]
    Trim,
    /// Raise the protective stop to the average cost, rounded up to the tick.
    #[serde(rename = "tighten-to-breakeven/v1")]
    TightenToBreakeven,
}

impl PolicyId {
    pub const ALL: [PolicyId; 3] = [Self::ExitAll, Self::Trim, Self::TightenToBreakeven];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ExitAll => "exit-all/v1",
            Self::Trim => "trim/v1",
            Self::TightenToBreakeven => "tighten-to-breakeven/v1",
        }
    }
}

impl FromStr for PolicyId {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, ()> {
        Self::ALL.into_iter().find(|p| p.as_str() == s).ok_or(())
    }
}

/// The only fractions a trim may ask for, in basis points of the held quantity.
pub const TRIM_FRACTIONS_BP: [i64; 3] = [2500, 5000, 7500];

/// What the agent sees of an open long position (built by storage under the account lock).
/// `position_generation` changes with every fill, exit-policy change or control change; an
/// intent built on an older generation is refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PositionFrame {
    pub position_generation: i64,
    pub held_qty: i64,
    /// Leaves of every working sell (rule exits, operator and agent exits, flatten).
    pub pending_exit_qty: i64,
    pub avg_cost: Decimal,
    /// The protective stop trigger in force.
    pub stop: Decimal,
    pub scale_out_trigger: Decimal,
    pub final_target: Option<Decimal>,
    /// A fresh executable price for a long (the bid when a fresh quote exists); `None` when
    /// nothing fresh exists.
    pub mark: Option<Decimal>,
    pub tick: Decimal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitAction {
    Sell { qty: i64 },
    RaiseStop { from: Decimal, to: Decimal },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    NothingHeld,
    NothingFree,
    FractionRequired,
    FractionNotAllowed,
    ZeroQuantity,
    NoMark,
    NotTighter,
    AtOrAboveMark,
}

impl Refusal {
    pub fn code(self) -> &'static str {
        match self {
            Self::NothingHeld => "NOTHING_HELD",
            Self::NothingFree => "NOTHING_FREE",
            Self::FractionRequired => "FRACTION_REQUIRED",
            Self::FractionNotAllowed => "FRACTION_NOT_ALLOWED",
            Self::ZeroQuantity => "ZERO_QUANTITY",
            Self::NoMark => "NO_MARK",
            Self::NotTighter => "NOT_TIGHTER",
            Self::AtOrAboveMark => "AT_OR_ABOVE_MARK",
        }
    }
}

/// The action `policy` asks for on `f`, or why it cannot act.
pub fn decide(
    policy: PolicyId,
    fraction_bp: Option<i64>,
    f: &PositionFrame,
) -> Result<ExitAction, Refusal> {
    match (policy, fraction_bp) {
        (PolicyId::Trim, None) => return Err(Refusal::FractionRequired),
        (PolicyId::Trim, Some(bp)) if !TRIM_FRACTIONS_BP.contains(&bp) => {
            return Err(Refusal::FractionNotAllowed)
        }
        (PolicyId::ExitAll | PolicyId::TightenToBreakeven, Some(_)) => {
            return Err(Refusal::FractionNotAllowed)
        }
        _ => {}
    }
    if f.held_qty <= 0 {
        return Err(Refusal::NothingHeld);
    }
    let free = f.held_qty - f.pending_exit_qty.max(0);
    match policy {
        PolicyId::ExitAll | PolicyId::Trim => {
            let want = match fraction_bp {
                Some(bp) => f.held_qty * bp / 10_000,
                None => f.held_qty,
            };
            if want < 1 {
                return Err(Refusal::ZeroQuantity);
            }
            if free < 1 {
                return Err(Refusal::NothingFree);
            }
            Ok(ExitAction::Sell {
                qty: want.min(free),
            })
        }
        PolicyId::TightenToBreakeven => {
            let mark = f.mark.ok_or(Refusal::NoMark)?;
            let to = (f.avg_cost / f.tick)
                .round_dp_with_strategy(0, RoundingStrategy::ToPositiveInfinity)
                * f.tick;
            if to <= f.stop {
                return Err(Refusal::NotTighter);
            }
            if to >= mark {
                return Err(Refusal::AtOrAboveMark);
            }
            Ok(ExitAction::RaiseStop { from: f.stop, to })
        }
    }
}
