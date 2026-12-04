//! Operator position commands (spec §16C–16F): take profit, close all, stale-epoch check, and
//! the target split. Pure integer arithmetic on share quantities; no IO, no clock. Long only.

/// How much of the holding a take-profit command asks to sell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TakeProfit {
    /// Basis points of the held quantity (10000 = all of it), rounded down.
    PercentBp(i64),
    Qty(i64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    NotHeld,
    ZeroQuantity,
    AboveHeld,
    BadPercent,
}

impl Refusal {
    pub fn code(self) -> &'static str {
        match self {
            Self::NotHeld => "NOT_HELD",
            Self::ZeroQuantity => "ZERO_QUANTITY",
            Self::AboveHeld => "ABOVE_HELD",
            Self::BadPercent => "BAD_PERCENT",
        }
    }
}

/// Shares to sell for a take-profit command: rounded down, never zero, never above `held`.
pub fn resolve_take_profit(held: i64, ask: TakeProfit) -> Result<i64, Refusal> {
    if held <= 0 {
        return Err(Refusal::NotHeld);
    }
    let qty = match ask {
        TakeProfit::PercentBp(bp) if !(0..=10_000).contains(&bp) => {
            return Err(Refusal::BadPercent)
        }
        TakeProfit::PercentBp(bp) => held * bp / 10_000,
        TakeProfit::Qty(q) => q,
    };
    if qty <= 0 {
        Err(Refusal::ZeroQuantity)
    } else if qty > held {
        Err(Refusal::AboveHeld)
    } else {
        Ok(qty)
    }
}

/// Shares still to sell for an accepted take-profit that aims to leave `desired_residual_qty`.
/// Never more than the command asked for (`accepted_start_qty - desired_residual_qty`), never
/// below the residual, net of exits already pending, and never negative. 0 means completed.
pub fn remaining_to_sell(
    accepted_start_qty: i64,
    desired_residual_qty: i64,
    held_now: i64,
    pending_exit: i64,
) -> i64 {
    let asked = accepted_start_qty - desired_residual_qty;
    let above_residual = held_now - desired_residual_qty;
    (asked.min(above_residual) - pending_exit)
        .min(held_now - pending_exit)
        .max(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClosePlan {
    pub cancel_entry: bool,
    pub sell: i64,
    /// Nothing held and no working entry: the command completes as `AlreadyFlat`.
    pub already_flat: bool,
}

/// Close everything: cancel a working entry, sell what is held and not already being sold.
/// Run again after a late entry fill with the earlier exit as `pending_exit`.
pub fn close_all(held: i64, pending_exit: i64, working_entry: bool) -> ClosePlan {
    ClosePlan {
        cancel_entry: working_entry,
        sell: (held - pending_exit).max(0),
        already_flat: held <= 0 && !working_entry,
    }
}

/// A command issued under another controller epoch (control changed hands since) is stale.
pub fn is_stale(command_epoch: i64, controller_epoch: i64) -> bool {
    // Epochs only grow; any mismatch fails closed.
    command_epoch != controller_epoch
}

/// Split `qty` across stages by basis points with integer arithmetic; each stage rounds down
/// and the odd shares go to the last stage, so the parts always sum to `qty`.
/// Panics on a negative `qty` or bps, or bps totalling over 10000.
pub fn split_by_bps(qty: i64, bps: &[i64]) -> Vec<i64> {
    // Long only: a negative stage would be a buy-back leg, so bad weights are a caller bug.
    assert!(
        qty >= 0 && bps.iter().all(|&b| b >= 0) && bps.iter().sum::<i64>() <= 10_000,
        "split_by_bps: qty and bps must be non-negative and bps must total at most 10000"
    );
    let mut out: Vec<i64> = bps.iter().map(|b| qty * b / 10_000).collect();
    if let Some(last) = out.last_mut() {
        *last += qty - bps.iter().map(|b| qty * b / 10_000).sum::<i64>();
    }
    out
}
