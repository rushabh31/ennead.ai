//! Owner: task A.
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SizingInput {
    pub allocation_available: Decimal,
    pub fee_reserve: Decimal,
    pub entry_limit: Decimal,
    pub stop_trigger: Decimal,
    pub adverse_execution_per_share: Decimal,
    pub planned_loss: Decimal,
    pub liquidity_cap_qty: i64,
    pub exposure_cap_qty: i64,
    pub sizing_ceiling_qty: i64,
    pub lot_size: i64,
    pub stress_exit_price: Decimal,
    pub expected_entry_price: Decimal,
    pub fee_per_execution: Decimal,
    pub expected_executions: i64,
    pub expected_model_cost: Decimal,
    pub other_allocated_cost: Decimal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Binding {
    Cash,
    PlannedLoss,
    Liquidity,
    Exposure,
    Ceiling,
    /// Overnight-paper design 7: `floor(stress_limit / (expected entry - gap stress exit))` in
    /// whole lots (`risk::gap::stress_cap_qty`, slice N-B). Only an overnight version reports it.
    Stress,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SizingResult {
    pub quantity: i64,
    pub loss_per_share: Decimal,
    pub cash_max: i64,
    pub loss_max: i64,
    pub binding: Binding,
    pub cash_reservation: Decimal,
    pub planned_loss_at_stop: Decimal,
    pub stress_loss: Decimal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
pub enum RiskError {
    #[error("stop must be below the entry limit")]
    #[serde(rename = "INVALID_STOP")]
    InvalidStop,
    #[error("no whole lot fits the limits")]
    #[serde(rename = "ZERO_SIZE")]
    ZeroSize,
}

/// Whole shares affordable at `per_share`, never negative.
fn whole_shares(amount: Decimal, per_share: Decimal) -> i64 {
    if amount <= Decimal::ZERO {
        return 0;
    }
    amount
        .checked_div(per_share)
        .and_then(|q| q.floor().to_i64())
        .unwrap_or(i64::MAX)
}

/// #10, graded drawdown throttle: from half the drawdown limit on, sizing uses half the planned
/// loss. Like the drawdown latch, no drawdown is never a breach. Never more than `planned_loss`.
pub fn throttled_planned_loss(planned_loss: Decimal, drawdown: Decimal, limit: Decimal) -> Decimal {
    let deep = drawdown > Decimal::ZERO
        && drawdown
            .checked_mul(Decimal::TWO)
            .is_none_or(|twice| twice >= limit);
    if deep {
        planned_loss / Decimal::TWO
    } else {
        planned_loss
    }
}

/// numeric.json#sizing
pub fn size_long(i: &SizingInput) -> Result<SizingResult, RiskError> {
    size_long_capped(i, None)
}

/// [`size_long`] with an overnight version's gap-stress cap (`risk::gap::stress_cap_qty`). The cap
/// comes last in the binding precedence; `None` (every intraday version) sizes exactly as before.
pub fn size_long_capped(
    i: &SizingInput,
    stress_cap_qty: Option<i64>,
) -> Result<SizingResult, RiskError> {
    let money = |v: Option<Decimal>| v.ok_or(RiskError::ZeroSize);
    if i.stop_trigger >= i.entry_limit {
        return Err(RiskError::InvalidStop);
    }
    let loss_per_share = i
        .entry_limit
        .checked_sub(i.stop_trigger)
        .and_then(|v| v.checked_add(i.adverse_execution_per_share))
        .filter(|v| *v > Decimal::ZERO)
        .ok_or(RiskError::InvalidStop)?;
    if i.entry_limit <= Decimal::ZERO || i.lot_size <= 0 || i.fee_reserve < Decimal::ZERO {
        return Err(RiskError::ZeroSize);
    }
    let loss_max = whole_shares(i.planned_loss, loss_per_share);
    let cash_max = whole_shares(
        money(i.allocation_available.checked_sub(i.fee_reserve))?,
        i.entry_limit,
    );
    let caps = [
        (cash_max, Binding::Cash),
        (loss_max, Binding::PlannedLoss),
        (i.liquidity_cap_qty, Binding::Liquidity),
        (i.exposure_cap_qty, Binding::Exposure),
        (i.sizing_ceiling_qty, Binding::Ceiling),
        (stress_cap_qty.unwrap_or(i64::MAX), Binding::Stress),
    ];
    // `min_by_key` keeps the first of equal caps, which is the binding precedence.
    let (cap, binding) = caps
        .into_iter()
        .min_by_key(|(q, _)| *q)
        .ok_or(RiskError::ZeroSize)?;
    let quantity = cap.max(0) / i.lot_size * i.lot_size;
    if quantity == 0 {
        return Err(RiskError::ZeroSize);
    }
    let q = Decimal::from(quantity);
    let times = |a: Decimal, b: Decimal| money(a.checked_mul(b));
    let sum = |a: Decimal, b: Decimal| money(a.checked_add(b));
    let cash_reservation = sum(times(q, i.entry_limit)?, i.fee_reserve)?;
    let planned_loss_at_stop = times(q, loss_per_share)?;
    let price_gap = money(i.expected_entry_price.checked_sub(i.stress_exit_price))?;
    let fees = times(i.fee_per_execution, Decimal::from(i.expected_executions))?;
    let stress_loss = sum(
        sum(sum(times(q, price_gap)?, fees)?, i.expected_model_cost)?,
        i.other_allocated_cost,
    )?;
    Ok(SizingResult {
        quantity,
        loss_per_share,
        cash_max,
        loss_max,
        binding,
        cash_reservation,
        planned_loss_at_stop,
        stress_loss,
    })
}
