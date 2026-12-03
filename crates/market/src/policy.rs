//! Owner: BE-MARKET. Whether a Market run may produce an entry, or abstains and why.
//!
//! The strategy's news policy is passed in (Phase 2 reads it from the manifest's
//! `evidence_policy.news_verification`; an absent field means `IssuerConfirmed`). Accepting
//! vendor-reported news never relabels it: the returned event keeps `VendorReported`.
use crate::news::{NewsEvent, Verification};
use crate::session::{entry_hours_ok, HoursPolicy, SessionState};
use crate::staleness::Freshness;
use crate::universe::Universe;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NewsVerificationPolicy {
    /// Only issuer-confirmed events qualify (every strategy today).
    #[default]
    IssuerConfirmed,
    /// Vendor-reported events qualify too (a strategy version must declare this explicitly).
    VendorReported,
}

impl NewsVerificationPolicy {
    pub fn accepts(self, v: Verification) -> bool {
        match self {
            Self::IssuerConfirmed => v == Verification::IssuerConfirmed,
            Self::VendorReported => true,
        }
    }
}

/// Features a Market run can compute from real price and volume data. `event_surprise` is absent:
/// its inputs (EPS actual and consensus) exist only in fixture payloads. The last six are the
/// session context of `features::context` (finding-edge 4.3), from stored bars and `news_item`.
pub const MARKET_RUN_FEATURES: [&str; 11] = [
    "spread_bp",
    "dollar_volume",
    "atr",
    "trend_slope",
    "volatility",
    "prev_close",
    "open_return_bp",
    "news_age_min",
    "news_cluster_size",
    "news_reaction_bp",
    "relative_volume",
];

/// Features that need a qualifying news event before they mean anything.
pub const EVENT_FEATURES: [&str; 1] = ["event_surprise"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", content = "detail", rename_all = "snake_case")]
pub enum AbstainReason {
    SymbolNotAllowed,
    /// The data freshness code (`stale_data`, `no_market_data`, `clock_skew`, ...).
    MarketData(String),
    OutsideRegularHours(String),
    NoQualifyingEvent,
    VendorReportedNotAccepted,
    FeatureUnavailable(String),
}

impl AbstainReason {
    pub fn code(&self) -> String {
        match self {
            Self::SymbolNotAllowed => "symbol_not_allowed".into(),
            Self::MarketData(code) => code.clone(),
            Self::OutsideRegularHours(state) => format!("outside_regular_hours:{state}"),
            Self::NoQualifyingEvent => "no_qualifying_event".into(),
            Self::VendorReportedNotAccepted => "vendor_reported_not_accepted".into(),
            Self::FeatureUnavailable(f) => format!("feature_unavailable:{f}"),
        }
    }
}

/// The newest event about `symbol` that `policy` accepts. Events are expected deduplicated and
/// fresh (`news::cluster_news`), so each story counts once.
pub fn qualifying_event<'a>(
    events: &'a [NewsEvent],
    symbol: &str,
    policy: NewsVerificationPolicy,
) -> Result<&'a NewsEvent, AbstainReason> {
    let about: Vec<&NewsEvent> = events.iter().filter(|e| e.symbol == symbol).collect();
    if about.is_empty() {
        return Err(AbstainReason::NoQualifyingEvent);
    }
    about
        .into_iter()
        .filter(|e| policy.accepts(e.verification))
        .max_by(|a, b| {
            (a.first_published_at, &a.resolved.document_id)
                .cmp(&(b.first_published_at, &b.resolved.document_id))
        })
        .ok_or(AbstainReason::VendorReportedNotAccepted)
}

pub struct MarketRunInputs<'a> {
    pub symbol: &'a str,
    pub universe: &'a Universe,
    pub freshness: Freshness,
    pub session: SessionState,
    pub hours: HoursPolicy,
    pub feature_dependencies: &'a [String],
    pub news_policy: NewsVerificationPolicy,
    /// Output of `news::resolve_news(&news::cluster_news(..))`.
    pub events: &'a [NewsEvent],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Eligible<'a> {
    /// The qualifying event, for strategies with an event feature.
    pub event: Option<&'a NewsEvent>,
}

/// Checks in a fixed order: allowlist, data freshness, session hours, news policy (for event
/// strategies), then whether every required feature has a real source.
pub fn market_run_eligibility<'a>(
    inputs: &MarketRunInputs<'a>,
) -> Result<Eligible<'a>, AbstainReason> {
    if !inputs.universe.contains(inputs.symbol) || inputs.freshness == Freshness::NotAllowed {
        return Err(AbstainReason::SymbolNotAllowed);
    }
    if inputs.freshness.blocks_entry() {
        return Err(AbstainReason::MarketData(inputs.freshness.code().into()));
    }
    if !entry_hours_ok(&inputs.session, inputs.hours) {
        return Err(AbstainReason::OutsideRegularHours(
            inputs.session.code().into(),
        ));
    }
    let needs_event = inputs
        .feature_dependencies
        .iter()
        .any(|f| EVENT_FEATURES.contains(&f.as_str()));
    let event = if needs_event {
        Some(qualifying_event(
            inputs.events,
            inputs.symbol,
            inputs.news_policy,
        )?)
    } else {
        None
    };
    if let Some(missing) = inputs
        .feature_dependencies
        .iter()
        .find(|f| !MARKET_RUN_FEATURES.contains(&f.as_str()))
    {
        return Err(AbstainReason::FeatureUnavailable(missing.clone()));
    }
    Ok(Eligible { event })
}
