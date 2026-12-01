//! Owner: BE-MARKET. Where a run's prices, clock and news come from.
//!
//! Two implementations of each trait: the fixture reader (`FixtureSource`, sim time, synthetic
//! symbols) and the Alpaca clients in `brokers::alpaca_data` / `brokers::alpaca_news` (wall time,
//! real symbols). The traits return hand-boxed futures because this crate has no async runtime
//! dependency; implementations are free to use one.
use crate::news::{NewsItem, Verification};
use chrono::{DateTime, Duration, FixedOffset, NaiveDate, Utc};
use domain::fixture::SessionFixture;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::pin::Pin;

/// Where a run's market facts come from: BE-LIVE's gate input, re-exported so both sides share
/// one type. The live gate refuses live entries for `Fixture`.
pub use domain::live::RunSource;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SourceError {
    #[error("authorization refused by the data venue")]
    Auth,
    #[error("throttled; retry after {retry_after_ms} ms")]
    Throttled { retry_after_ms: u64 },
    #[error("data venue unavailable: {0}")]
    Unavailable(String),
    #[error("data venue refused the request: {0}")]
    Refused(String),
    #[error("unexpected data shape: {0}")]
    Schema(String),
    #[error("symbol not allowed: {0}")]
    SymbolNotAllowed(String),
    #[error("not available from this source: {0}")]
    Unsupported(String),
}

/// Latest top of book. Sizes are Decimal: the venue sends JSON numbers that need not be whole.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarketQuote {
    pub symbol: String,
    pub bid: Decimal,
    pub ask: Decimal,
    pub bid_size: Decimal,
    pub ask_size: Decimal,
    /// Timestamp the venue put on the quote.
    pub venue_ts: DateTime<Utc>,
    /// When the desk received it (wall clock, from the injected Clock).
    pub received_at: DateTime<Utc>,
    pub feed: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarketTrade {
    pub symbol: String,
    pub price: Decimal,
    pub size: Decimal,
    pub venue_ts: DateTime<Utc>,
    pub received_at: DateTime<Utc>,
    pub feed: String,
}

/// A one-minute bar. `start` is the venue's bar timestamp (the start of the minute).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarketBar {
    pub symbol: String,
    pub start: DateTime<Utc>,
    pub open: Decimal,
    pub high: Decimal,
    pub low: Decimal,
    pub close: Decimal,
    pub volume: Decimal,
    pub trade_count: Option<i64>,
    pub vwap: Option<Decimal>,
    pub received_at: DateTime<Utc>,
    pub feed: String,
}

impl MarketQuote {
    /// A two-sided, uncrossed book with non-negative sizes. One-sided (a zero side) or crossed
    /// quotes are not stored, so they cannot make a symbol look fresh.
    pub fn is_usable(&self) -> bool {
        self.bid > Decimal::ZERO
            && self.ask > Decimal::ZERO
            && self.bid <= self.ask
            && self.bid_size >= Decimal::ZERO
            && self.ask_size >= Decimal::ZERO
    }
}

impl MarketTrade {
    pub fn is_usable(&self) -> bool {
        self.price > Decimal::ZERO && self.size >= Decimal::ZERO
    }
}

pub const BAR_SECONDS: i64 = 60;

impl MarketBar {
    pub fn end(&self) -> DateTime<Utc> {
        self.start + Duration::seconds(BAR_SECONDS)
    }

    /// A bar may be stored only once its minute is over: the venue revises the current minute.
    pub fn is_closed(&self, now: DateTime<Utc>) -> bool {
        self.end() <= now
    }

    /// Positive prices, low <= open/close <= high, non-negative volume.
    pub fn is_usable(&self) -> bool {
        let z = Decimal::ZERO;
        self.low > z
            && self.low <= self.high
            && (self.low..=self.high).contains(&self.open)
            && (self.low..=self.high).contains(&self.close)
            && self.volume >= z
            && self.vwap.is_none_or(|v| v > z)
            && self.trade_count.is_none_or(|n| n >= 0)
    }
}

/// `/v2/clock`, with the venue's own UTC offsets kept.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VenueClock {
    pub timestamp: DateTime<FixedOffset>,
    pub is_open: bool,
    pub next_open: DateTime<FixedOffset>,
    pub next_close: DateTime<FixedOffset>,
}

/// `/v2/calendar` row: local exchange times as the venue writes them (`"09:30"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarDay {
    pub date: NaiveDate,
    pub open: String,
    pub close: String,
}

pub type SourceFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, SourceError>> + Send + 'a>>;

pub trait MarketDataSource: Send + Sync {
    fn run_source(&self) -> RunSource;
    fn latest_quotes<'a>(&'a self, symbols: &'a [String]) -> SourceFuture<'a, Vec<MarketQuote>>;
    fn latest_trades<'a>(&'a self, symbols: &'a [String]) -> SourceFuture<'a, Vec<MarketTrade>>;
    /// One-minute bars with `start` in `[start, end]`, closed or not (callers filter).
    fn bars<'a>(
        &'a self,
        symbols: &'a [String],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> SourceFuture<'a, Vec<MarketBar>>;
    fn clock(&self) -> SourceFuture<'_, VenueClock>;
    fn calendar(&self, from: NaiveDate, to: NaiveDate) -> SourceFuture<'_, Vec<CalendarDay>>;
}

pub trait NewsSource: Send + Sync {
    fn run_source(&self) -> RunSource;
    /// Items published in `[start, end]` that mention any of `symbols`.
    fn news<'a>(
        &'a self,
        symbols: &'a [String],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> SourceFuture<'a, Vec<NewsItem>>;
}

/// The fixture session seen at a sim time `as_of` (the run clock). Nothing it returns is later
/// than `as_of`, so point-in-time reads stay honest.
#[derive(Debug, Clone)]
pub struct FixtureSource {
    pub fx: SessionFixture,
    pub as_of: DateTime<Utc>,
}

impl FixtureSource {
    pub fn new(fx: SessionFixture, as_of: DateTime<Utc>) -> Self {
        Self { fx, as_of }
    }

    fn session_end(&self) -> DateTime<Utc> {
        self.fx.session_start + Duration::seconds(BAR_SECONDS * i64::from(self.fx.bar_count()))
    }

    fn quotes_now(&self, symbols: &[String]) -> Vec<MarketQuote> {
        symbols
            .iter()
            .filter_map(|s| crate::quote_at_decision(&self.fx, s))
            .filter(|q| q.observed_at <= self.as_of)
            .map(|q| MarketQuote {
                symbol: q.instrument_id,
                bid: q.bid,
                ask: q.ask,
                bid_size: Decimal::from(q.bid_size),
                ask_size: Decimal::from(q.ask_size),
                venue_ts: q.observed_at,
                received_at: q.observed_at,
                feed: "fixture".into(),
            })
            .collect()
    }

    fn bars_between(
        &self,
        symbols: &[String],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Vec<MarketBar> {
        if !symbols.contains(&self.fx.bars.instrument_id) {
            return Vec::new();
        }
        crate::bars(&self.fx)
            .into_iter()
            .filter(|b| b.start >= start && b.start <= end)
            .filter(|b| b.start + Duration::seconds(BAR_SECONDS) <= self.as_of)
            .map(|b| MarketBar {
                symbol: self.fx.bars.instrument_id.clone(),
                start: b.start,
                open: b.open,
                high: b.high,
                low: b.low,
                close: b.close,
                volume: Decimal::from(b.volume),
                trade_count: None,
                vwap: None,
                received_at: b.start + Duration::seconds(BAR_SECONDS),
                feed: "fixture".into(),
            })
            .collect()
    }

    /// Fixture evidence as news items. The fixture itself declares which items are issuer
    /// releases (synthetic data); fixture runs are never `Market` runs, so this label cannot reach
    /// a live entry.
    fn news_between(
        &self,
        symbols: &[String],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Vec<NewsItem> {
        crate::evidence_as_of(&self.fx, self.as_of)
            .into_iter()
            .filter(|e| e.published_at >= start && e.published_at <= end)
            .filter(|e| {
                e.instrument_id
                    .as_ref()
                    .is_some_and(|i| symbols.iter().any(|s| s == i))
            })
            .map(|e| NewsItem {
                venue_id: e.r#ref.clone(),
                published_at: e.published_at,
                updated_at: e.published_at,
                received_at: e.known_at,
                headline: e.headline.clone(),
                source: e.publisher.clone(),
                url: None,
                symbols: e.instrument_id.iter().cloned().collect(),
                verification: if e.category == crate::EvidenceCategory::IssuerRelease {
                    Verification::IssuerConfirmed
                } else {
                    Verification::VendorReported
                },
            })
            .collect()
    }
}

fn ready<'a, T: Send + 'a>(value: Result<T, SourceError>) -> SourceFuture<'a, T> {
    Box::pin(std::future::ready(value))
}

impl MarketDataSource for FixtureSource {
    fn run_source(&self) -> RunSource {
        RunSource::Fixture
    }

    fn latest_quotes<'a>(&'a self, symbols: &'a [String]) -> SourceFuture<'a, Vec<MarketQuote>> {
        ready(Ok(self.quotes_now(symbols)))
    }

    fn latest_trades<'a>(&'a self, _symbols: &'a [String]) -> SourceFuture<'a, Vec<MarketTrade>> {
        ready(Err(SourceError::Unsupported(
            "fixture sessions have no trade tape".into(),
        )))
    }

    fn bars<'a>(
        &'a self,
        symbols: &'a [String],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> SourceFuture<'a, Vec<MarketBar>> {
        ready(Ok(self.bars_between(symbols, start, end)))
    }

    fn clock(&self) -> SourceFuture<'_, VenueClock> {
        let utc = FixedOffset::east_opt(0).expect("zero offset");
        let open = self.fx.session_start;
        let close = self.session_end();
        let is_open = self.as_of >= open && self.as_of < close;
        ready(Ok(VenueClock {
            timestamp: self.as_of.with_timezone(&utc),
            is_open,
            next_open: open.with_timezone(&utc),
            next_close: close.with_timezone(&utc),
        }))
    }

    fn calendar(&self, from: NaiveDate, to: NaiveDate) -> SourceFuture<'_, Vec<CalendarDay>> {
        let open = self.fx.session_start;
        let date = open.date_naive();
        let days = if date >= from && date <= to {
            vec![CalendarDay {
                date,
                open: open.format("%H:%M").to_string(),
                close: self.session_end().format("%H:%M").to_string(),
            }]
        } else {
            Vec::new()
        };
        ready(Ok(days))
    }
}

impl NewsSource for FixtureSource {
    fn run_source(&self) -> RunSource {
        RunSource::Fixture
    }

    fn news<'a>(
        &'a self,
        symbols: &'a [String],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> SourceFuture<'a, Vec<NewsItem>> {
        ready(Ok(self.news_between(symbols, start, end)))
    }
}
