//! Owner: BE-MARKET. Data freshness in wall time, from the venue's own timestamp.
//!
//! Freshness is always computed when it is read, from the newest stored venue timestamp and the
//! caller's `now`. Nothing the ingest loop writes about itself is trusted: a dead loop simply lets
//! the data age into `Stale`.
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

/// Default ceiling on quote age; `desk.market_universe.max_quote_age_ms` overrides it per symbol.
pub const DEFAULT_MAX_QUOTE_AGE_MS: i64 = 60_000;
/// A venue timestamp this far ahead of `now` means one of the two clocks is wrong.
pub const MAX_FUTURE_SKEW_MS: i64 = 2_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StalenessLimits {
    pub max_age_ms: i64,
    pub max_future_skew_ms: i64,
}

impl Default for StalenessLimits {
    fn default() -> Self {
        Self {
            max_age_ms: DEFAULT_MAX_QUOTE_AGE_MS,
            max_future_skew_ms: MAX_FUTURE_SKEW_MS,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Freshness {
    Fresh {
        age_ms: i64,
    },
    Stale {
        age_ms: i64,
    },
    NoData,
    ClockSkew {
        ahead_ms: i64,
    },
    /// No connection of the account lists the symbol.
    NotAllowed,
}

impl Freshness {
    /// Everything but `Fresh` blocks a new entry.
    pub fn blocks_entry(&self) -> bool {
        !matches!(self, Self::Fresh { .. })
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::Fresh { .. } => "fresh",
            Self::Stale { .. } => "stale_data",
            Self::NoData => "no_market_data",
            Self::ClockSkew { .. } => "clock_skew",
            Self::NotAllowed => "symbol_not_allowed",
        }
    }
}

pub fn assess(
    latest_venue_ts: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    limits: StalenessLimits,
) -> Freshness {
    let Some(ts) = latest_venue_ts else {
        return Freshness::NoData;
    };
    let age_ms = (now - ts).num_milliseconds();
    if age_ms < 0 {
        let ahead_ms = -age_ms;
        return if ahead_ms > limits.max_future_skew_ms {
            Freshness::ClockSkew { ahead_ms }
        } else {
            Freshness::Fresh { age_ms: 0 }
        };
    }
    if age_ms <= limits.max_age_ms {
        Freshness::Fresh { age_ms }
    } else {
        Freshness::Stale { age_ms }
    }
}

/// Whether a news item published at `published_at` is still inside `window` at `now`. Items from
/// the future (beyond the skew tolerance) are not fresh either.
pub fn within_window(published_at: DateTime<Utc>, now: DateTime<Utc>, window: Duration) -> bool {
    let skew = Duration::milliseconds(MAX_FUTURE_SKEW_MS);
    published_at <= now + skew && now - published_at <= window
}
