//! Owner: task A. Sizing and policy gates. Depends only on `domain`.
pub mod explain;
pub mod gap; // overnight paper N-B (stub by N-P0)
pub mod gates;
pub mod negotiate;
pub mod policy;
pub mod sector;
pub mod sizing;

pub use explain::{binding_name, explain_long, SizingExplained};
pub use gates::{evaluate_gates, GateContext, GateMandate};
pub use policy::{evaluate_policy, PolicyContext, PolicyGuards};
pub use sizing::{size_long, Binding, RiskError, SizingInput, SizingResult};
