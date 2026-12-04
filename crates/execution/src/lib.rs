//! Owner: task B1. Pure order reducer, protection planner and flatten planner.
pub mod exit_registry;
pub mod exit_resolve;
pub mod exits;
pub mod flatten;
pub mod operator;
pub mod order;
pub mod overnight; // overnight paper N-A (stub by N-P0)
pub mod protection;

pub use exit_resolve::{
    average_entry_price, resolve_exit_policy, EntryFill, RelativeChandelier, RelativeExitPolicy,
    RelativeFinalTarget, RelativeScaleOut, RelativeStop, RelativeTrailing, ResolveError,
};
pub use exits::{next_exit, ExitRule, ExitState};
pub use flatten::{plan_flatten, FlattenLine, FlattenPlan, PositionView};
pub use order::{
    apply, new_order, resend_allowed, ApplyResult, BreakKind, Effect, ExecFact, OrderEvent,
    OrderView, Side,
};
pub use protection::{
    plan_protection, protective_stop, ProtectionCommand, ProtectionPlan, ProtectiveStop,
    StopSupport,
};
pub mod plan;
pub use plan::{check_revision, PlanTerms, RevisionRefusal};
