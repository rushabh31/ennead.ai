//! Owner: task B1.
use crate::order::OrderView;
use domain::digest::canonical_digest;
use domain::enums::OrderState;
use domain::ids::{IntentId, MandateId};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PositionView {
    pub instrument_id: String,
    pub mandate_id: MandateId,
    pub held_qty: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlattenLine {
    pub instrument_id: String,
    pub mandate_id: MandateId,
    pub sell_qty: i64,
    pub held_qty: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlattenPlan {
    pub lines: Vec<FlattenLine>,
    pub cancels: Vec<IntentId>,
    pub blocked_reasons: Vec<String>,
    pub digest: String,
}

const MARKET_CLOSED: &str = "Market is closed.";
const UNRESOLVED: &str = "An order submission is unresolved; reconcile before flattening.";

/// Sell everything held and cancel every working order. Orders whose fate is unknown block the
/// plan: selling on top of them could oversell. The digest covers lines, cancels and blockers, so
/// an operator confirms exactly what will run.
pub fn plan_flatten(
    positions: &[PositionView],
    open_orders: &[OrderView],
    market_open: bool,
) -> FlattenPlan {
    use OrderState as S;
    let mut lines: Vec<FlattenLine> = positions
        .iter()
        .filter(|p| p.held_qty > 0)
        .map(|p| FlattenLine {
            instrument_id: p.instrument_id.clone(),
            mandate_id: p.mandate_id,
            sell_qty: p.held_qty,
            held_qty: p.held_qty,
        })
        .collect();
    lines.sort_by(|a, b| (&a.instrument_id, a.mandate_id).cmp(&(&b.instrument_id, b.mandate_id)));
    let mut cancels: Vec<IntentId> = open_orders
        .iter()
        .filter(|o| {
            !matches!(
                o.state,
                S::Filled | S::Rejected | S::Expired | S::Canceled | S::SubmissionUnknown
            )
        })
        .map(|o| o.intent_id)
        .collect();
    cancels.sort();
    let mut blocked_reasons = Vec::new();
    if !market_open {
        blocked_reasons.push(MARKET_CLOSED.to_string());
    }
    if open_orders.iter().any(|o| o.state == S::SubmissionUnknown) {
        blocked_reasons.push(UNRESOLVED.to_string());
    }
    let digest = canonical_digest(&(&lines, &cancels, &blocked_reasons));
    FlattenPlan {
        lines,
        cancels,
        blocked_reasons,
        digest,
    }
}
