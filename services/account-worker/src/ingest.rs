//! Owner: BE-MARKET. Market-data and news ingest for one connection, polled.
//!
//! Each poll reads the connection's universe, fetches latest quotes and trades, recent one-minute
//! bars (only closed ones are stored), the venue calendar (when due) and news since the last
//! stored item, and writes them idempotently. A feed that fails is recorded in
//! `market_feed_status` and retried next poll; the others carry on. Entries never trust that
//! status: staleness is computed from venue timestamps when read, so a stopped loop blocks
//! entries by itself.
//!
//! Only `RunSource::Market` sources are accepted: fixture data never enters these tables.
//! This file uses only external crate paths so it can be compiled by its integration test before
//! it is registered in `lib.rs` (Phase 2).
use chrono::{DateTime, Duration, Utc};
use domain::ids::{ConnectionId, TenantId};
use domain::time::Clock;
use market::session::sessions_from_venue;
use market::source::{MarketDataSource, NewsSource, RunSource, SourceError};
use sqlx::PgPool;
use std::sync::Arc;
use storage::market_data::{self as md, FeedKind};
use storage::{tx, StorageError};
use tokio_util::sync::CancellationToken;

/// A venue's `retry-after` is honoured up to five minutes (the data goes stale meanwhile, which
/// blocks entries by itself).
pub const MAX_THROTTLE_MS: u64 = 300_000;

/// Where the condition codes of the quotes a source just returned are read (R-E 9): the Alpaca
/// data client keeps them beside the quotes, because `market::MarketQuote` has no field for
/// them. Without one (a fixture source), quotes carry no conditions.
#[derive(Clone, Default)]
pub struct QuoteConditionSource(Option<Arc<dyn Fn() -> Vec<md::QuoteConditions> + Send + Sync>>);

impl QuoteConditionSource {
    pub fn new(read: impl Fn() -> Vec<md::QuoteConditions> + Send + Sync + 'static) -> Self {
        Self(Some(Arc::new(read)))
    }

    /// The conditions held for `client`'s newest quotes.
    pub fn alpaca(client: Arc<brokers::alpaca_data::AlpacaDataClient>) -> Self {
        Self::new(move || {
            client
                .quote_conditions()
                .into_iter()
                .map(|c| md::QuoteConditions {
                    symbol: c.symbol,
                    venue_ts: c.venue_ts,
                    codes: c.codes,
                })
                .collect()
        })
    }

    fn read(&self) -> Vec<md::QuoteConditions> {
        self.0.as_ref().map(|read| read()).unwrap_or_default()
    }
}

impl std::fmt::Debug for QuoteConditionSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "QuoteConditionSource(set)"
        } else {
            "QuoteConditionSource(none)"
        })
    }
}

#[derive(Debug, Clone)]
pub struct IngestConfig {
    pub tenant: TenantId,
    pub connection: ConnectionId,
    pub poll_every: std::time::Duration,
    /// How far back each poll asks for bars at least (re-asking is harmless: inserts are
    /// idempotent).
    pub bar_lookback: Duration,
    /// After an outage, how far back a poll reaches to backfill missed bars (R3-9): from the
    /// oldest of the listed symbols' newest stored bar, never further than this.
    pub bar_backfill: Duration,
    /// A bar is stored only once this long has passed after its minute ended (venue time), so a
    /// late trade the venue still folds into the bar is not lost: a stored bar is never revised.
    pub bar_grace: Duration,
    /// News is re-asked from this long before the newest stored item, so an article published
    /// earlier but delivered late is still taken (inserts are idempotent on the vendor id).
    pub news_overlap: Duration,
    /// How far back the first news poll reaches.
    pub news_lookback: Duration,
    pub calendar_every: Duration,
    /// The condition codes of the quotes `data` returns (R-E 9); none by default.
    pub quote_conditions: QuoteConditionSource,
    /// Real desk 5.1: the venue sources of the daily discovery scan; none by default (fixture
    /// sources, tests), and then discovery is not called.
    pub discovery: crate::discovery::DiscoverySources,
}

impl IngestConfig {
    pub fn new(tenant: TenantId, connection: ConnectionId) -> Self {
        Self {
            tenant,
            connection,
            poll_every: std::time::Duration::from_secs(5),
            bar_lookback: Duration::minutes(5),
            bar_backfill: Duration::hours(8),
            bar_grace: Duration::seconds(20),
            news_overlap: Duration::minutes(15),
            news_lookback: Duration::hours(4),
            calendar_every: Duration::hours(1),
            quote_conditions: QuoteConditionSource::default(),
            discovery: crate::discovery::DiscoverySources::default(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PollReport {
    pub quotes: u64,
    pub trades: u64,
    pub bars: u64,
    pub sessions: u64,
    pub news: u64,
    /// Feeds that failed this poll, with the source error.
    pub failures: Vec<(FeedKind, String)>,
    /// The longest `retry-after` any feed asked for.
    pub throttle_ms: Option<u64>,
}

impl PollReport {
    fn failed(&mut self, feed: FeedKind, e: &SourceError) {
        if let SourceError::Throttled { retry_after_ms } = e {
            self.throttle_ms = Some(self.throttle_ms.unwrap_or(0).max(*retry_after_ms));
        }
        self.failures.push((feed, e.to_string()));
    }
}

#[derive(Debug, thiserror::Error)]
pub enum IngestError {
    #[error("ingest accepts real market data only, not {0:?} sources")]
    NotMarket(RunSource),
    #[error(transparent)]
    Storage(#[from] StorageError),
}

impl From<sqlx::Error> for IngestError {
    fn from(e: sqlx::Error) -> Self {
        Self::Storage(e.into())
    }
}

async fn note(
    pool: &PgPool,
    cfg: &IngestConfig,
    feed: FeedKind,
    now: DateTime<Utc>,
    error: Option<&str>,
) -> Result<(), StorageError> {
    let mut t = tx::scoped(pool, cfg.tenant).await?;
    md::record_feed_attempt(&mut t, cfg.connection, feed, now, error).await?;
    t.commit().await?;
    Ok(())
}

/// The venue calendar (sessions) of one poll; a source failure is recorded, not returned.
async fn poll_calendar(
    pool: &PgPool,
    cfg: &IngestConfig,
    data: &dyn MarketDataSource,
    now: DateTime<Utc>,
    report: &mut PollReport,
) -> Result<(), IngestError> {
    let c = cfg.connection;
    let sessions = async {
        let clock = data.clock().await?;
        let today = clock.timestamp.date_naive();
        let days = data.calendar(today, today + chrono::Days::new(7)).await?;
        sessions_from_venue(&days, &clock)
    }
    .await;
    match sessions {
        Ok(s) => {
            let mut t = tx::scoped(pool, cfg.tenant).await?;
            report.sessions = md::record_sessions(&mut t, c, &s, now).await?;
            md::record_feed_attempt(&mut t, c, FeedKind::Calendar, now, None).await?;
            t.commit().await?;
        }
        Err(e) => {
            report.failed(FeedKind::Calendar, &e);
            note(pool, cfg, FeedKind::Calendar, now, Some(&e.to_string())).await?;
        }
    }
    Ok(())
}

/// One poll at wall-clock `now`. Source failures are recorded, not returned; storage failures
/// are returned.
pub async fn poll_once(
    pool: &PgPool,
    cfg: &IngestConfig,
    data: &dyn MarketDataSource,
    news: Option<&dyn NewsSource>,
    refresh_calendar: bool,
    now: DateTime<Utc>,
) -> Result<PollReport, IngestError> {
    if data.run_source() != RunSource::Market {
        return Err(IngestError::NotMarket(data.run_source()));
    }
    if let Some(n) = news.filter(|n| n.run_source() != RunSource::Market) {
        return Err(IngestError::NotMarket(n.run_source()));
    }
    let mut report = PollReport::default();
    let (symbols, news_from, bars_from) = {
        let mut t = tx::scoped_read(pool, cfg.tenant).await?;
        let symbols = md::universe(&mut t, cfg.connection).await?.symbols();
        let latest = md::latest_news_at(&mut t, cfg.connection).await?;
        let bars = md::bar_resume_from(&mut t, cfg.connection).await?;
        (symbols, latest, bars)
    };
    let c = cfg.connection;
    if symbols.is_empty() {
        // Even on an empty universe: a fresh real install has no symbols until the crew scans,
        // and the scan is due only once today's session is stored.
        if refresh_calendar {
            poll_calendar(pool, cfg, data, now, &mut report).await?;
        }
        return Ok(report);
    }

    match data.latest_quotes(&symbols).await {
        Ok(q) => {
            let mut t = tx::scoped(pool, cfg.tenant).await?;
            // R-E 9: a quote the venue marked halted or paused is stored as not executable.
            let conditions = cfg.quote_conditions.read();
            report.quotes = md::record_quotes_with_conditions(&mut t, c, &q, &conditions).await?;
            md::record_feed_attempt(&mut t, c, FeedKind::Quotes, now, None).await?;
            t.commit().await?;
        }
        Err(e) => {
            report.failed(FeedKind::Quotes, &e);
            note(pool, cfg, FeedKind::Quotes, now, Some(&e.to_string())).await?;
        }
    }

    match data.latest_trades(&symbols).await {
        Ok(trades) => {
            let mut t = tx::scoped(pool, cfg.tenant).await?;
            report.trades = md::record_trades(&mut t, c, &trades).await?;
            md::record_feed_attempt(&mut t, c, FeedKind::Trades, now, None).await?;
            t.commit().await?;
        }
        Err(e) => {
            report.failed(FeedKind::Trades, &e);
            note(pool, cfg, FeedKind::Trades, now, Some(&e.to_string())).await?;
        }
    }

    match fetch_bars(cfg, data, &symbols, bars_from, now).await {
        Ok(bars) => {
            let mut t = tx::scoped(pool, cfg.tenant).await?;
            // Closed bars only, and only once the grace has passed (venue time).
            report.bars = md::record_bars(&mut t, c, &bars, now - cfg.bar_grace).await?;
            md::record_feed_attempt(&mut t, c, FeedKind::Bars, now, None).await?;
            t.commit().await?;
            // Only now, with the bars stored, do the symbols count as read.
            if bars_from.is_none() {
                mark_bars_read(cfg, &symbols, now);
            }
        }
        Err(e) => {
            report.failed(FeedKind::Bars, &e);
            note(pool, cfg, FeedKind::Bars, now, Some(&e.to_string())).await?;
        }
    }

    if refresh_calendar {
        poll_calendar(pool, cfg, data, now, &mut report).await?;
    }

    if let Some(source) = news {
        // Resume `news_overlap` before the newest stored item (inserts are idempotent).
        let from = news_from
            .map(|t| t - cfg.news_overlap)
            .unwrap_or(now - cfg.news_lookback)
            .max(now - cfg.news_lookback)
            // A future-dated article must not push the cursor past now.
            .min(now - Duration::minutes(1));
        match source.news(&symbols, from, now).await {
            Ok(items) => {
                let mut t = tx::scoped(pool, cfg.tenant).await?;
                report.news = md::record_news(&mut t, c, &items).await?;
                md::record_feed_attempt(&mut t, c, FeedKind::News, now, None).await?;
                t.commit().await?;
            }
            Err(e) => {
                report.failed(FeedKind::News, &e);
                note(pool, cfg, FeedKind::News, now, Some(&e.to_string())).await?;
            }
        }
    }
    Ok(report)
}

/// When each symbol's bars were last read successfully in this process, per connection (R-E 6).
/// A listed symbol with no stored bar at all (a quiet IEX symbol) keeps the whole connection in
/// "backfill" mode, and reaching back eight hours for every symbol at every poll would spend the
/// data rate limit; a symbol read successfully before is read again only from that read.
type BarsRead =
    std::collections::HashMap<ConnectionId, std::collections::HashMap<String, DateTime<Utc>>>;
static BARS_READ: std::sync::LazyLock<std::sync::Mutex<BarsRead>> =
    std::sync::LazyLock::new(Default::default);

/// The bars of one poll. While every listed symbol has a stored bar (`resume_from` is `Some`) the
/// poll starts at [`bars_start`]. Otherwise a symbol never read in this process reaches back
/// `bar_backfill`, and one already read (even if the venue had no bars for it) only to its last
/// successful read, so the backfill is not repeated on every poll.
async fn fetch_bars(
    cfg: &IngestConfig,
    data: &dyn MarketDataSource,
    symbols: &[String],
    resume_from: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Result<Vec<market::source::MarketBar>, SourceError> {
    if resume_from.is_some() {
        return data
            .bars(symbols, bars_start(cfg, resume_from, now), now)
            .await;
    }
    let read = BARS_READ
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&cfg.connection)
        .cloned()
        .unwrap_or_default();
    let mut groups: std::collections::BTreeMap<DateTime<Utc>, Vec<String>> = Default::default();
    for symbol in symbols {
        let start = bars_start(cfg, read.get(symbol).copied(), now);
        groups.entry(start).or_default().push(symbol.clone());
    }
    let mut bars = Vec::new();
    for (start, group) in &groups {
        bars.extend(data.bars(group, *start, now).await?);
    }
    Ok(bars)
}

/// Marks `symbols` as read at `now`, once the bars of the poll that read them are stored: a poll
/// whose reads succeeded but whose bars were not stored must read the same span again.
fn mark_bars_read(cfg: &IngestConfig, symbols: &[String], now: DateTime<Utc>) {
    let mut all = BARS_READ
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let seen = all.entry(cfg.connection).or_default();
    for symbol in symbols {
        seen.insert(symbol.clone(), now);
    }
}

/// Where a bar poll starts: at least `bar_lookback` back; after a gap, from the newest stored bar
/// of the symbol that is furthest behind (or `bar_backfill` back when one has none), never more
/// than `bar_backfill` back.
pub fn bars_start(
    cfg: &IngestConfig,
    resume_from: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> DateTime<Utc> {
    let floor = now - cfg.bar_backfill;
    let recent = now - cfg.bar_lookback;
    match resume_from {
        Some(t) => t.min(recent).max(floor),
        None => floor,
    }
}

/// Polls until `cancel`. A storage error is logged and retried next poll; a throttled feed
/// delays the next poll by its `retry-after`.
pub async fn run(
    pool: PgPool,
    cfg: IngestConfig,
    data: Arc<dyn MarketDataSource>,
    news: Option<Arc<dyn NewsSource>>,
    clock: Arc<dyn Clock>,
    cancel: CancellationToken,
) -> Result<(), IngestError> {
    if data.run_source() != RunSource::Market {
        return Err(IngestError::NotMarket(data.run_source()));
    }
    let mut last_calendar: Option<DateTime<Utc>> = None;
    loop {
        let now = clock.now();
        let due = last_calendar.is_none_or(|t| now - t >= cfg.calendar_every);
        let mut wait = cfg.poll_every;
        // Real desk 5.1: before the poll and independent of its result (a fresh install has an
        // empty universe, and `poll_once` returns early on one).
        if let Some(source) = cfg.discovery.source.clone() {
            let data = cfg.discovery.data.clone();
            if let Err(e) = crate::discovery::tick(&pool, &cfg, source, data, now).await {
                tracing::warn!(error = %e, "discovery");
            }
        }
        match poll_once(&pool, &cfg, data.as_ref(), news.as_deref(), due, now).await {
            Ok(report) => {
                if due
                    && !report
                        .failures
                        .iter()
                        .any(|(f, _)| *f == FeedKind::Calendar)
                {
                    last_calendar = Some(now);
                }
                for (feed, error) in &report.failures {
                    tracing::warn!(feed = feed.as_str(), %error, "market data poll failed");
                }
                if report.bars > 0 {
                    // Deterministic Market scan (inert unless DESK_MARKET_SCAN is set).
                    if let Err(e) = crate::market_scan::after_poll(&pool, &cfg, now).await {
                        tracing::warn!(error = %e, "market scan");
                    }
                }
                if let Some(ms) = report.throttle_ms {
                    wait = wait.max(std::time::Duration::from_millis(ms.min(MAX_THROTTLE_MS)));
                }
            }
            Err(IngestError::NotMarket(s)) => return Err(IngestError::NotMarket(s)),
            Err(e) => tracing::error!(error = %e, "market data ingest"),
        }
        tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            _ = tokio::time::sleep(wait) => {}
        }
    }
}
