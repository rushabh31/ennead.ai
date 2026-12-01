//! Statistical and quantitative methods (library only: `compute()` / `features@1` does not call them yet).
//! Same conventions as [`crate::ta`]: Decimal only, `None` instead of panics, deterministic,
//! full precision internally, round with [`crate::ta::round_out`] only when presenting.
//!
//! - `descriptive`: rolling mean/stdev/z-score, OLS and beta, correlation, autocorrelation.
//! - `performance`: returns, Sharpe, Sortino, max drawdown, Calmar, Kelly fraction, VaR/ES.
//! - `timeseries`: variance ratio, Hurst exponent, ADF statistic, OU half-life, scalar Kalman filter.
pub mod descriptive;
pub mod performance;
pub mod timeseries;
