//! Owner: task B1.
use chrono::{DateTime, Utc};
use domain::enums::OrderState;
use domain::ids::IntentId;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecFact {
    pub execution_id: String,
    pub qty: i64,
    pub price: Decimal,
    pub fee: Decimal,
    pub at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderView {
    pub intent_id: IntentId,
    pub side: Side,
    pub quantity: i64,
    pub state: OrderState,
    pub filled_qty: i64,
    pub leaves_qty: i64,
    pub broker_order_id: Option<String>,
    pub executions: Vec<ExecFact>,
    pub cancel_requested: bool,
    pub cancel_disposition: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Buy,
    Sell,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum OrderEvent {
    Submitted,
    SendTimedOut,
    Acknowledged {
        broker_order_id: String,
    },
    Rejected {
        reason: String,
    },
    Fill(ExecFact),
    CancelRequested,
    Canceled,
    CancelRejected {
        reason: String,
    },
    Expired,
    LookupFound {
        broker_order_id: String,
        status: String,
    },
    LookupNotFound,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Effect {
    HoldReservation,
    ReleaseReservation,
    FreezeOverlapping,
    EscalateReconciliation,
    BookFill(ExecFact),
    UpdateProtection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BreakKind {
    ConflictingExecution,
    PositionMismatch,
    UnknownSubmission,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApplyResult {
    Applied {
        view: OrderView,
        effects: Vec<Effect>,
    },
    Duplicate,
    Conflict {
        kind: BreakKind,
    },
}

pub fn new_order(intent_id: IntentId, side: Side, quantity: i64) -> OrderView {
    OrderView {
        intent_id,
        side,
        quantity,
        state: OrderState::Ready,
        filled_qty: 0,
        leaves_qty: quantity.max(0),
        broker_order_id: None,
        executions: Vec::new(),
        cancel_requested: false,
        cancel_disposition: None,
    }
}

fn terminal(state: OrderState) -> bool {
    matches!(
        state,
        OrderState::Filled | OrderState::Rejected | OrderState::Expired | OrderState::Canceled
    )
}

/// The working state implied by the fills seen so far.
fn working(filled: i64) -> OrderState {
    if filled > 0 {
        OrderState::PartiallyFilled
    } else {
        OrderState::Acknowledged
    }
}

/// Ends the order: nothing is left working and the reservation can be released.
fn end(view: &mut OrderView, state: OrderState, effects: &mut Vec<Effect>) {
    view.state = state;
    view.leaves_qty = 0;
    effects.push(Effect::ReleaseReservation);
}

/// accounting.json#reducer_sequences
///
/// Events that no longer matter (a late acknowledgement, a cancel of a finished order) apply
/// without changing the state: facts only move an order forward.
pub fn apply(view: &OrderView, ev: &OrderEvent) -> ApplyResult {
    use OrderState as S;
    let mut v = view.clone();
    let mut effects = Vec::new();
    let done = terminal(v.state);
    let unsent = matches!(v.state, S::RiskAccepted | S::Ready);
    match ev {
        OrderEvent::Submitted => {
            if unsent {
                v.state = S::Submitting;
                effects.push(Effect::HoldReservation);
            }
        }
        OrderEvent::SendTimedOut => {
            if !done {
                unknown(&mut v, &mut effects);
            }
        }
        OrderEvent::LookupNotFound => {
            if matches!(v.state, S::Submitting | S::SubmissionUnknown) {
                unknown(&mut v, &mut effects);
            }
        }
        OrderEvent::Acknowledged { broker_order_id } => {
            v.broker_order_id
                .get_or_insert_with(|| broker_order_id.clone());
            if unsent || matches!(v.state, S::Submitting | S::SubmissionUnknown) {
                v.state = working(v.filled_qty);
            }
        }
        OrderEvent::Rejected { .. } => {
            if !done {
                // A venue that already filled part of the order cannot reject those shares.
                let state = if v.filled_qty > 0 {
                    S::Canceled
                } else {
                    S::Rejected
                };
                end(&mut v, state, &mut effects);
            }
        }
        OrderEvent::Fill(f) => {
            if let Some(seen) = v
                .executions
                .iter()
                .find(|e| e.execution_id == f.execution_id)
            {
                return if (seen.qty, seen.price, seen.fee) == (f.qty, f.price, f.fee) {
                    ApplyResult::Duplicate
                } else {
                    ApplyResult::Conflict {
                        kind: BreakKind::ConflictingExecution,
                    }
                };
            }
            if f.qty <= 0 || f.qty > v.quantity - v.filled_qty {
                return ApplyResult::Conflict {
                    kind: BreakKind::PositionMismatch,
                };
            }
            v.executions.push(f.clone());
            v.filled_qty += f.qty;
            effects.push(Effect::BookFill(f.clone()));
            effects.push(Effect::UpdateProtection);
            if !done {
                v.leaves_qty = v.quantity - v.filled_qty;
                if v.leaves_qty == 0 {
                    end(&mut v, S::Filled, &mut effects);
                } else if !matches!(v.state, S::CancelPending | S::ReplacePending) {
                    v.state = S::PartiallyFilled;
                }
            }
        }
        OrderEvent::CancelRequested => {
            if !done {
                v.cancel_requested = true;
                // An unresolved submission stays unresolved until a lookup answers.
                if v.state != S::SubmissionUnknown {
                    v.state = S::CancelPending;
                }
                effects.push(Effect::HoldReservation);
            }
        }
        OrderEvent::Canceled => {
            if !done {
                v.cancel_disposition = Some("canceled".into());
                end(&mut v, S::Canceled, &mut effects);
            }
        }
        OrderEvent::CancelRejected { reason } => {
            v.cancel_disposition = Some(reason.clone());
            if v.state == S::CancelPending {
                v.state = working(v.filled_qty);
            }
        }
        OrderEvent::Expired => {
            if !done {
                end(&mut v, S::Expired, &mut effects);
            }
        }
        OrderEvent::LookupFound {
            broker_order_id,
            status,
        } => {
            // A lookup reads the newest order of the chain: after a replace the venue works the
            // order under a new id, and later commands must go to that one (R2-1).
            v.broker_order_id = Some(broker_order_id.clone());
            if !done {
                match status.as_str() {
                    "canceled" => end(&mut v, S::Canceled, &mut effects),
                    "expired" => end(&mut v, S::Expired, &mut effects),
                    "rejected" if v.filled_qty == 0 => end(&mut v, S::Rejected, &mut effects),
                    // Fill quantities only ever come from execution facts.
                    _ => {
                        if matches!(v.state, S::Submitting | S::SubmissionUnknown) || unsent {
                            v.state = working(v.filled_qty);
                        }
                    }
                }
            }
        }
    }
    ApplyResult::Applied { view: v, effects }
}

fn unknown(view: &mut OrderView, effects: &mut Vec<Effect>) {
    view.state = OrderState::SubmissionUnknown;
    effects.extend([
        Effect::HoldReservation,
        Effect::FreezeOverlapping,
        Effect::EscalateReconciliation,
    ]);
}

/// A resend is only safe when the venue deduplicates the client order id and nothing shows it
/// ever saw the order.
pub fn resend_allowed(view: &OrderView, idempotent_client_order_id: bool) -> bool {
    idempotent_client_order_id
        && view.state == OrderState::SubmissionUnknown
        && view.broker_order_id.is_none()
        && view.filled_qty == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// R2-1: after a replace the venue works the order under a new id; a lookup that reads it
    /// must move the view to that id, or later cancels and replaces go to the dead order.
    #[test]
    fn a_lookup_moves_the_view_to_the_venues_current_order_id() {
        let mut view = new_order(IntentId::new_v4(), Side::Sell, 10);
        view.state = OrderState::Acknowledged;
        view.broker_order_id = Some("old".into());
        let ApplyResult::Applied { view, .. } = apply(
            &view,
            &OrderEvent::LookupFound {
                broker_order_id: "new".into(),
                status: "new".into(),
            },
        ) else {
            panic!("applies");
        };
        assert_eq!(view.broker_order_id.as_deref(), Some("new"));
        assert_eq!(view.state, OrderState::Acknowledged);
    }
}
