//! Owner: task G.
use crate::LedgerError;
use rust_decimal::{Decimal, RoundingStrategy};
use std::collections::BTreeMap;

/// numeric.json#allocation. Weights are positive and sum to exactly 1; each share is rounded
/// half-even to cents and the largest weight (ties: lowest id) takes the remainder.
pub fn allocate(
    pool_total: Decimal,
    weights: &BTreeMap<String, Decimal>,
) -> Result<BTreeMap<String, Decimal>, LedgerError> {
    let invalid = |code: &str| LedgerError::Invalid(code.to_string());
    if weights.values().copied().sum::<Decimal>() != Decimal::ONE {
        return Err(invalid("WEIGHTS_NOT_ONE"));
    }
    if pool_total < Decimal::ZERO || weights.values().any(|w| *w < Decimal::ZERO) {
        return Err(invalid("NEGATIVE_ALLOCATION"));
    }
    // BTreeMap iterates by id, so only a strictly larger weight replaces the current largest.
    let largest = weights
        .iter()
        .reduce(|best, next| if next.1 > best.1 { next } else { best })
        .map(|(id, _)| id.clone())
        .ok_or_else(|| invalid("WEIGHTS_NOT_ONE"))?;
    let mut shares = BTreeMap::new();
    let mut assigned = Decimal::ZERO;
    for (id, weight) in weights.iter().filter(|(id, _)| **id != largest) {
        let share =
            (pool_total * weight).round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven);
        assigned += share;
        shares.insert(id.clone(), share);
    }
    shares.insert(largest, pool_total - assigned);
    Ok(shares)
}
