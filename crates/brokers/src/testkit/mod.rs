//! Test-only Alpaca stub and loopback override. Compiled only with the `testkit` feature, never
//! in a release image (`scripts/check-release-features.sh`). The mock Alpaca (promoted from
//! `tests/support/alpaca.rs`, live-readiness P1) is [`alpaca::MockAlpaca`].
pub mod alpaca;
pub use crate::host_policy::{
    live_endpoints_from_env, LiveEndpoints, ENV_DATA_LIVE_URL, ENV_LIVE_BASE_URL,
    ENV_LIVE_STREAM_URL,
};
