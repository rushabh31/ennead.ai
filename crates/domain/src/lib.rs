//! Pure domain types shared by every crate. No IO, no database driver, no wall-clock reads
//! outside `time::SystemClock`.
pub mod digest;
pub mod enums;
pub mod error;
pub mod events;
pub mod fixture;
pub mod ids;
pub mod live;
pub mod money;
pub mod policy;
pub mod proposal;
pub mod time;

pub use rust_decimal::Decimal;
