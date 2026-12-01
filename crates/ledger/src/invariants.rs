//! Owner: task G.
use crate::LotView;
use rust_decimal::Decimal;

/// `available + reserved` must equal the ledger's trade-date cash.
pub fn check_balanced_cash(
    account_available: Decimal,
    account_reserved: Decimal,
    ledger_cash: Decimal,
) -> Result<(), String> {
    let account = account_available + account_reserved;
    if account == ledger_cash {
        Ok(())
    } else {
        Err(format!(
            "account cash {account} (available {account_available} + reserved {account_reserved}) \
             differs from ledger cash {ledger_cash}"
        ))
    }
}

pub fn check_lots_vs_position(lots: &[LotView], position_qty: i64) -> Result<(), String> {
    if let Some(lot) = lots.iter().find(|l| l.qty_open < 0) {
        return Err(format!("lot {} has a negative open quantity", lot.lot_id));
    }
    let open: i64 = lots.iter().map(|l| l.qty_open).sum();
    if open == position_qty {
        Ok(())
    } else {
        Err(format!(
            "open lots {open} differ from position {position_qty}"
        ))
    }
}

/// An order's filled quantity is the sum of its active (not busted) executions.
pub fn check_filled_matches_executions(filled_qty: i64, active: &[i64]) -> Result<(), String> {
    let executed: i64 = active.iter().sum();
    if filled_qty == executed {
        Ok(())
    } else {
        Err(format!(
            "filled quantity {filled_qty} differs from active executions {executed}"
        ))
    }
}

/// Filled plus leaves stays within the effective order quantity. A quarantined broker discrepancy
/// is the only exception.
pub fn check_fill_bounds(
    order_qty: i64,
    filled_qty: i64,
    leaves_qty: i64,
    quarantined: bool,
) -> Result<(), String> {
    if filled_qty < 0 || leaves_qty < 0 {
        return Err(format!(
            "negative quantity: filled {filled_qty}, leaves {leaves_qty}"
        ));
    }
    if quarantined || filled_qty.saturating_add(leaves_qty) <= order_qty {
        Ok(())
    } else {
        Err(format!(
            "filled {filled_qty} plus leaves {leaves_qty} exceed the order quantity {order_qty}"
        ))
    }
}

/// The mandates' reservations together stay within what the account has reserved for them.
pub fn check_mandate_reservations(
    mandate_reserved: &[Decimal],
    account_authorized: Decimal,
) -> Result<(), String> {
    let total: Decimal = mandate_reserved.iter().sum();
    if total <= account_authorized {
        Ok(())
    } else {
        Err(format!(
            "mandate reservations {total} exceed the account-authorized {account_authorized}"
        ))
    }
}

/// Protection never covers more than the confirmed exposure, unless the venue certifies that the
/// order can only reduce the position.
pub fn check_protection_coverage(
    protective_qty: i64,
    confirmed_exposure: i64,
    certified_reduce_only: bool,
) -> Result<(), String> {
    if certified_reduce_only || protective_qty <= confirmed_exposure {
        Ok(())
    } else {
        Err(format!(
            "protective quantity {protective_qty} exceeds the exposure {confirmed_exposure}"
        ))
    }
}

/// An execution belongs to a local intent or is in the external-activity workflow.
pub fn check_execution_attributed(
    execution_id: &str,
    has_local_intent: bool,
    in_external_workflow: bool,
) -> Result<(), String> {
    if has_local_intent || in_external_workflow {
        Ok(())
    } else {
        Err(format!(
            "execution {execution_id} has no local intent and is not external activity"
        ))
    }
}
