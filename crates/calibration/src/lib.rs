//! Market-run calibration: a pure replay of a Market strategy over stored history and the statistics
//! that turn it into a stored, digested score (design: docs/superpowers/specs/2026-12-01-market-calibration-design.md).
//!
//! No IO, no wall clock, no `f64`: every input is explicit. Package A owns `engine` and `fill`,
//! package B owns `stats` and `run`; `types` is frozen by P0.

pub mod cost;
pub mod daily;
pub mod engine;
pub mod fill;
pub mod pool;
pub mod run;
pub mod stats;
pub mod types;
pub mod win_rate;

pub use types::*;
