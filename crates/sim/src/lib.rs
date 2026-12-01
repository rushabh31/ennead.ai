//! Owner: task C. Seeded deterministic paper exchange.
pub mod exchange;
pub mod rng;

pub use exchange::{
    SimExchange, SimFaults, SimOrder, SimOrderKind, SimOrderRole, SimOrderStatus, SimReport,
};
pub use rng::SplitMix64;
