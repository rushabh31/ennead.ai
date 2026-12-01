//! Owner: task B1.
use domain::policy::MandatePolicy;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// What a venue can express natively.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StopSupport {
    pub native_stop: bool,
    pub stop_limit: bool,
}

/// The protective sell of a long position: a stop-market order, or a stop-limit with `limit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtectiveStop {
    pub trigger: Decimal,
    pub limit: Option<Decimal>,
}

/// The order a mandate's stop policy asks for at `trigger`, or why it cannot be placed as asked.
/// Brackets, bid triggers and trailing stops have no order form here, on any venue.
pub fn protective_stop(
    policy: &MandatePolicy,
    venue: StopSupport,
    trigger: Decimal,
) -> Result<ProtectiveStop, &'static str> {
    if !venue.native_stop {
        return Err("the venue has no native stop");
    }
    if policy.stop_type != "native_stop" {
        return Err("only the native stop type is supported");
    }
    if policy.trigger_reference != "last_trade" {
        return Err("only the last trade can trigger a stop");
    }
    if !policy.trailing_distance.is_zero() {
        return Err("trailing stops are not supported");
    }
    let offset = policy.protective_limit_offset;
    if offset.is_zero() {
        return Ok(ProtectiveStop {
            trigger,
            limit: None,
        });
    }
    if !venue.stop_limit {
        return Err("the venue has no stop-limit order");
    }
    if offset < Decimal::ZERO || offset >= trigger {
        return Err("the protective limit offset leaves no valid limit price");
    }
    Ok(ProtectiveStop {
        trigger,
        limit: Some(trigger - offset),
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtectionPlan {
    pub desired: i64,
    pub command: Option<ProtectionCommand>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProtectionCommand {
    Place { qty: i64 },
    Replace { qty: i64 },
    Cancel,
}

/// accounting.json#protection_vectors
///
/// `confirmed` is the quantity the venue has acknowledged as protected.
pub fn plan_protection(held: i64, confirmed: i64, pending_exit: i64) -> ProtectionPlan {
    let desired = (held - pending_exit).max(0);
    let command = match (desired, confirmed) {
        (d, c) if d == c => None,
        (0, _) => Some(ProtectionCommand::Cancel),
        (qty, 0) => Some(ProtectionCommand::Place { qty }),
        (qty, _) => Some(ProtectionCommand::Replace { qty }),
    };
    ProtectionPlan { desired, command }
}
