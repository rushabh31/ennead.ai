//! Owner: BE-STRAT. Resolves a relative exit policy (a strategy manifest's `relative_exit`) to the
//! absolute `ExitPolicy` the position supervisor already runs, from the actual entry fills.
//!
//! Pure: no IO, no clock. Rules:
//! - Anchor: the volume-weighted average of the entry fills given, as an exact `Decimal` (not
//!   rounded). The caller passes the fills so far; resolving after the first partial fill gives the
//!   protective stop the supervisor places at once. Re-resolving after later fills may move the
//!   levels; a held position may only raise its stop (`plan::check_revision`), so the caller keeps
//!   the higher stop.
//! - Price: `anchor * (10000 + offset_bp) / 10000`, then rounded to the instrument's tick with
//!   banker's rounding: `round_half_even(price / tick) * tick`. A sub-cent tick (or any result
//!   with more than 2 decimal places) is refused, never re-rounded, because every policy price is
//!   2 dp.
//! - Scale-out quantity: `floor(filled * fraction_of_filled)`, floored to whole lots and capped at
//!   the filled quantity. Zero is refused (no zero-share exit).
//! - Time stop: `entry_bar + time_stop_after_entry_minutes` (bar index = session minute), clamped to
//!   `session_close_bar` so an intraday policy never asks to hold overnight. An overnight version
//!   (`time_stop_after_entry_sessions`) resolves `time_stop_session` to that count and
//!   `time_stop_bar` to the entry session's close bar (overnight-paper design 5).
//! - Coherence: `0 < stop < anchor`, and the stop sits below the trailing and scale-out triggers.
//! - Final target (optional): resolved with the same `level` rule and must sit above the
//!   scale-out trigger. No remainder check here: a held position re-resolved after a small
//!   partial fill must still book (the remainder rule is enforced at manifest load and submit).
//!
//! The JSON shape mirrors `strategy::manifest::RelativeExitPolicy` (the crates do not depend on
//! each other); both deny unknown fields, and `tests/exit_resolve.rs` parses every on-disk market
//! manifest with this type.
use domain::proposal::{ExitPolicy, FinalTarget, ProtectiveStop, ScaleOut, TrailingExit};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelativeStop {
    /// Basis points from the average entry price; negative (below entry).
    #[serde(with = "rust_decimal::serde::str")]
    pub offset_bp: Decimal,
    pub order_type: String,
    pub native_required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelativeScaleOut {
    /// Close at or above this many bp from the average entry triggers the scale-out.
    #[serde(with = "rust_decimal::serde::str")]
    pub trigger_offset_bp: Decimal,
    /// Share of the filled quantity sold at the scale-out, in (0, 1].
    #[serde(with = "rust_decimal::serde::str")]
    pub fraction_of_filled: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelativeTrailing {
    pub after_scale_out: bool,
    /// Close at or below this many bp from the average entry triggers the trailing exit.
    #[serde(with = "rust_decimal::serde::str")]
    pub trigger_offset_bp: Decimal,
}

/// Target 2: after the scale-out, sell the rest on a close at or above this many bp from the
/// average entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelativeFinalTarget {
    #[serde(with = "rust_decimal::serde::str")]
    pub trigger_offset_bp: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelativeExitPolicy {
    pub protective_stop: RelativeStop,
    pub scale_out: RelativeScaleOut,
    pub trailing_exit: RelativeTrailing,
    pub review_after_entry_bars: u32,
    pub time_stop_after_entry_minutes: u32,
    /// Optional; absent keeps manifests without it parsing and serializing as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_target: Option<RelativeFinalTarget>,
    /// Optional ATR chandelier trail, applied bar by bar by the supervisor (it ratchets the
    /// resolved `trailing_exit` level up, never down). Not used by the resolution here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chandelier: Option<RelativeChandelier>,
    /// Overnight-paper design 3/5: the time stop in whole sessions after the entry session
    /// (1..=10, checked at manifest load). Absent is never serialised. Resolved to
    /// `ExitPolicy::time_stop_session`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_stop_after_entry_sessions: Option<u32>,
}

/// ATR chandelier trail parameters (mirror of `strategy::manifest::RelativeChandelier`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelativeChandelier {
    pub atr_period: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub atr_mult: Decimal,
}

/// One entry execution (deduplicated by the caller).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryFill {
    pub quantity: i64,
    pub price: Decimal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ResolveError {
    #[error("no entry fills")]
    NoFills,
    #[error("an entry fill has a non-positive quantity or price")]
    InvalidFill,
    #[error("the tick size must be positive")]
    InvalidTick,
    #[error("the lot size must be positive")]
    InvalidLot,
    #[error("the scale-out fraction must be in (0, 1]")]
    InvalidFraction,
    #[error("a resolved price has more than 2 decimal places")]
    NotTwoDecimals,
    #[error(
        "the resolved levels are not ordered 0 < stop < entry, stop < trailing, stop < scale-out < final target"
    )]
    Ordering,
    #[error("the scale-out quantity rounds to less than one lot")]
    ScaleOutBelowOneLot,
    #[error("arithmetic overflow")]
    Overflow,
}

/// Volume-weighted average entry price, exact (no rounding).
pub fn average_entry_price(fills: &[EntryFill]) -> Result<Decimal, ResolveError> {
    if fills.is_empty() {
        return Err(ResolveError::NoFills);
    }
    let mut qty = Decimal::ZERO;
    let mut notional = Decimal::ZERO;
    for f in fills {
        if f.quantity <= 0 || f.price <= Decimal::ZERO {
            return Err(ResolveError::InvalidFill);
        }
        let q = Decimal::from(f.quantity);
        qty = qty.checked_add(q).ok_or(ResolveError::Overflow)?;
        notional = q
            .checked_mul(f.price)
            .and_then(|n| notional.checked_add(n))
            .ok_or(ResolveError::Overflow)?;
    }
    notional
        .checked_div(qty)
        .map(|d| d.normalize())
        .ok_or(ResolveError::Overflow)
}

/// `anchor` moved by `offset_bp`, rounded half-even to `tick`; refused beyond 2 dp.
fn level(anchor: Decimal, offset_bp: Decimal, tick: Decimal) -> Result<Decimal, ResolveError> {
    let bp = Decimal::from(10_000);
    let raw = bp
        .checked_add(offset_bp)
        .and_then(|f| anchor.checked_mul(f))
        .and_then(|n| n.checked_div(bp))
        .ok_or(ResolveError::Overflow)?;
    let ticks = raw
        .checked_div(tick)
        .ok_or(ResolveError::Overflow)?
        .round_dp_with_strategy(0, RoundingStrategy::MidpointNearestEven);
    let price = ticks
        .checked_mul(tick)
        .ok_or(ResolveError::Overflow)?
        .normalize();
    if price.scale() > 2 {
        return Err(ResolveError::NotTwoDecimals);
    }
    // Policy prices carry exactly 2 dp.
    let mut price = price;
    price.rescale(2);
    Ok(price)
}

/// The last bar on which a Market position may still be held: the bar before the session close
/// bar (FIX-MKT1, lead decision on R3-2 / R2-11: a Market position is never carried overnight).
pub fn last_full_bar(session_close_bar: u32) -> u32 {
    session_close_bar.saturating_sub(1)
}

/// The time stop bar of an entry at `entry_bar` before any clamp to the session close.
pub fn unclamped_time_stop_bar(rel: &RelativeExitPolicy, entry_bar: u32) -> u32 {
    entry_bar.saturating_add(rel.time_stop_after_entry_minutes)
}

/// The absolute exit policy for a position entered with `fills`.
///
/// `entry_bar` is the session minute of the first entry fill; `session_close_bar` is the last bar
/// of the regular session.
pub fn resolve_exit_policy(
    rel: &RelativeExitPolicy,
    fills: &[EntryFill],
    tick: Decimal,
    lot_size: i64,
    entry_bar: u32,
    session_close_bar: u32,
) -> Result<ExitPolicy, ResolveError> {
    resolve(
        rel,
        fills,
        tick,
        lot_size,
        entry_bar,
        session_close_bar,
        None,
    )
}

/// [`resolve_exit_policy`] for a position that is already held (re-resolution at each entry fill,
/// inside the booking transaction). A scale-out of the filled quantity below one lot (a 1-share
/// first partial fill) falls back to the same fraction of `approved_qty`, capped at the filled
/// quantity, instead of failing: booking a real fill must never fail on its exit policy (R3-1).
pub fn resolve_exit_policy_for_fills(
    rel: &RelativeExitPolicy,
    fills: &[EntryFill],
    tick: Decimal,
    lot_size: i64,
    entry_bar: u32,
    session_close_bar: u32,
    approved_qty: i64,
) -> Result<ExitPolicy, ResolveError> {
    resolve(
        rel,
        fills,
        tick,
        lot_size,
        entry_bar,
        session_close_bar,
        Some(approved_qty),
    )
}

/// `floor(base * fraction)`, floored to whole lots.
fn scale_share(base: i64, fraction: Decimal, lot_size: i64) -> Result<i64, ResolveError> {
    let share = Decimal::from(base)
        .checked_mul(fraction)
        .ok_or(ResolveError::Overflow)?
        .floor();
    let share = i64::try_from(share).map_err(|_| ResolveError::Overflow)?;
    Ok(share / lot_size * lot_size)
}

fn resolve(
    rel: &RelativeExitPolicy,
    fills: &[EntryFill],
    tick: Decimal,
    lot_size: i64,
    entry_bar: u32,
    session_close_bar: u32,
    approved_qty: Option<i64>,
) -> Result<ExitPolicy, ResolveError> {
    if tick <= Decimal::ZERO {
        return Err(ResolveError::InvalidTick);
    }
    // A sub-cent tick can produce prices off the 2 dp grid: refused up front, never re-rounded.
    if tick.normalize().scale() > 2 {
        return Err(ResolveError::NotTwoDecimals);
    }
    if lot_size <= 0 {
        return Err(ResolveError::InvalidLot);
    }
    let fraction = rel.scale_out.fraction_of_filled;
    if fraction <= Decimal::ZERO || fraction > Decimal::ONE {
        return Err(ResolveError::InvalidFraction);
    }
    let anchor = average_entry_price(fills)?;
    let stop = level(anchor, rel.protective_stop.offset_bp, tick)?;
    let scale_trigger = level(anchor, rel.scale_out.trigger_offset_bp, tick)?;
    let trailing = level(anchor, rel.trailing_exit.trigger_offset_bp, tick)?;
    if stop <= Decimal::ZERO || stop >= anchor || stop >= trailing || stop >= scale_trigger {
        return Err(ResolveError::Ordering);
    }
    let final_target = match &rel.final_target {
        Some(t) => {
            let t2 = level(anchor, t.trigger_offset_bp, tick)?;
            if t2 <= scale_trigger {
                return Err(ResolveError::Ordering);
            }
            Some(FinalTarget {
                trigger_close_gte: t2,
            })
        }
        None => None,
    };

    let filled: i64 = fills.iter().map(|f| f.quantity).sum();
    let mut quantity = scale_share(filled, fraction, lot_size)?.min(filled);
    if quantity < 1 {
        if let Some(approved) = approved_qty {
            quantity = scale_share(approved, fraction, lot_size)?.min(filled);
        }
    }
    if quantity < 1 {
        return Err(ResolveError::ScaleOutBelowOneLot);
    }

    Ok(ExitPolicy {
        protective_stop: ProtectiveStop {
            trigger: stop,
            order_type: rel.protective_stop.order_type.clone(),
            native_required: rel.protective_stop.native_required,
        },
        scale_out: ScaleOut {
            trigger_close_gte: scale_trigger,
            quantity,
        },
        trailing_exit: TrailingExit {
            after_scale_out: rel.trailing_exit.after_scale_out,
            trigger_close_lte: trailing,
        },
        review_after_entry_bars: rel.review_after_entry_bars,
        // Overnight (design 5): the entry session's close bar; readers check `time_stop_session`
        // first. Manifest load guarantees minutes 0 for an overnight version.
        time_stop_bar: match rel.time_stop_after_entry_sessions {
            Some(_) => session_close_bar,
            None => entry_bar
                .saturating_add(rel.time_stop_after_entry_minutes)
                .min(session_close_bar),
        },
        final_target,
        time_stop_session: rel.time_stop_after_entry_sessions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    fn geometry() -> RelativeExitPolicy {
        serde_json::from_value(serde_json::json!({
            "protective_stop": {"offset_bp": "-105.94", "order_type": "stop", "native_required": true},
            "scale_out": {"trigger_offset_bp": "143.91", "fraction_of_filled": "0.625"},
            "trailing_exit": {"after_scale_out": true, "trigger_offset_bp": "113.93"},
            "review_after_entry_bars": 2,
            "time_stop_after_entry_minutes": 11
        }))
        .unwrap()
    }

    fn one_share() -> [EntryFill; 1] {
        [EntryFill {
            quantity: 1,
            price: dec!(189.30),
        }]
    }

    /// R3-1: a 1-share first partial fill of a 2-share entry. 0.625 of 1 share is below one lot;
    /// the strict resolver (used at sizing) still refuses it, the held-position resolver falls
    /// back to 0.625 of the approved 2 shares (1), capped at the 1 share held.
    #[test]
    fn a_sub_lot_first_partial_fill_resolves_from_the_approved_quantity() {
        let rel = geometry();
        assert_eq!(
            resolve_exit_policy(&rel, &one_share(), dec!(0.01), 1, 31, 389),
            Err(ResolveError::ScaleOutBelowOneLot)
        );
        let p =
            resolve_exit_policy_for_fills(&rel, &one_share(), dec!(0.01), 1, 31, 389, 2).unwrap();
        assert_eq!(p.scale_out.quantity, 1);
        assert_eq!(p.protective_stop.trigger, dec!(187.29));
        // Once the second share fills the filled quantity rules again.
        let both = [
            one_share()[0],
            EntryFill {
                quantity: 1,
                price: dec!(189.30),
            },
        ];
        let p = resolve_exit_policy_for_fills(&rel, &both, dec!(0.01), 1, 31, 389, 2).unwrap();
        assert_eq!(p.scale_out.quantity, 1);
        // An approved quantity whose share is below a lot too is still refused, never zero.
        assert_eq!(
            resolve_exit_policy_for_fills(&rel, &one_share(), dec!(0.01), 1, 31, 389, 1),
            Err(ResolveError::ScaleOutBelowOneLot)
        );
    }

    #[test]
    fn the_last_full_bar_is_the_bar_before_the_close() {
        assert_eq!(last_full_bar(389), 388);
        assert_eq!(last_full_bar(0), 0);
        assert_eq!(unclamped_time_stop_bar(&geometry(), 385), 396);
    }
}
