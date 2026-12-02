//! Owner: task A. Point-in-time market data from fixture sessions.
pub mod bars;
pub mod discovery; // real desk P0
pub mod error;
pub mod evidence;
pub mod fixture;
pub mod news; // BE-MARKET
pub mod policy; // BE-MARKET
pub mod session; // BE-MARKET
pub mod snapshot;
pub mod source; // BE-MARKET
pub mod staleness; // BE-MARKET
pub mod universe; // BE-MARKET

pub use bars::{bars, quote_at_decision, spread_bp, Bar, Quote};
pub use domain::fixture::SessionFixture;
pub use error::MarketError;
pub use evidence::{
    evidence_as_of, primary_source_versions_at, resolve_syndication, EvidenceCategory,
    EvidenceRevision, ResolvedEvent,
};
pub use fixture::{load_by_id, load_session};
pub use news::{NewsItem, Verification};
pub use session::{SessionState, TradingSession};
pub use snapshot::{freeze, SnapshotManifest};
pub use source::{
    CalendarDay, FixtureSource, MarketBar, MarketDataSource, MarketQuote, MarketTrade, NewsSource,
    RunSource, SourceError, SourceFuture, VenueClock,
};
pub use staleness::{Freshness, StalenessLimits};
pub use universe::{Universe, UniverseError};
