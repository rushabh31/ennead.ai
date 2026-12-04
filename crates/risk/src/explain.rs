//! Owner: R1. Sizing that explains itself (rust-design.json#sizing): every cap's quantity and the
//! binding one, also when the answer is zero.
use crate::sizing::{caps, size_long_capped, Binding, RiskError, SizingInput};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SizingExplained {
    /// The sized quantity; 0 whenever `error` is set.
    pub quantity: i64,
    /// The smallest cap (first in precedence on a tie); `None` only when no cap could be computed.
    pub binding: Option<Binding>,
    /// Every cap in binding precedence; stress only when a cap was given. Empty on an invalid input.
    pub caps: Vec<(Binding, i64)>,
    pub loss_per_share: Option<Decimal>,
    pub error: Option<RiskError>,
}

impl SizingExplained {
    /// The caps as the wire and `desk.risk_decision.caps` store them: snake_case name -> quantity.
    pub fn caps_by_name(&self) -> std::collections::BTreeMap<&'static str, i64> {
        self.caps
            .iter()
            .map(|(b, q)| (binding_name(*b), *q))
            .collect()
    }
}

/// The serde (snake_case) name of a binding.
pub fn binding_name(b: Binding) -> &'static str {
    match b {
        Binding::Cash => "cash",
        Binding::PlannedLoss => "planned_loss",
        Binding::Liquidity => "liquidity",
        Binding::Exposure => "exposure",
        Binding::Ceiling => "ceiling",
        Binding::Stress => "stress",
    }
}

/// [`size_long_capped`] with its intermediate numbers. Agrees with it on quantity, binding and error.
pub fn explain_long(i: &SizingInput, stress_cap_qty: Option<i64>) -> SizingExplained {
    let (loss_per_share, caps) = match caps(i, stress_cap_qty) {
        Ok((l, c)) => (Some(l), c),
        Err(e) => {
            return SizingExplained {
                quantity: 0,
                binding: None,
                caps: Vec::new(),
                loss_per_share: None,
                error: Some(e),
            }
        }
    };
    let (quantity, binding, error) = match size_long_capped(i, stress_cap_qty) {
        Ok(r) => (r.quantity, Some(r.binding), None),
        // `min_by_key` keeps the first of equal caps, which is the binding precedence.
        Err(e) => (
            0,
            caps.iter().min_by_key(|(_, q)| *q).map(|(b, _)| *b),
            Some(e),
        ),
    };
    SizingExplained {
        quantity,
        binding,
        caps,
        loss_per_share,
        error,
    }
}
