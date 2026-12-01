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
    if symbols.is_empty() {
        return Ok(report);
    }
    let c = cfg.connection;

    match data.latest_quotes(&symbols).await {
        Ok(q) => {
            let mut t = tx::scoped(pool, cfg.tenant).await?;
            report.quotes = md::record_quotes(&mut t, c, &q).await?;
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

    match data
        .bars(&symbols, bars_start(cfg, bars_from, now), now)
        .await
    {
        Ok(bars) => {
            let mut t = tx::scoped(pool, cfg.tenant).await?;
            // Closed bars only, and only once the grace has passed (venue time).
            report.bars = md::record_bars(&mut t, c, &bars, now - cfg.bar_grace).await?;
            md::record_feed_attempt(&mut t, c, FeedKind::Bars, now, None).await?;
            t.commit().await?;
        }
        Err(e) => {
            report.failed(FeedKind::Bars, &e);
            note(pool, cfg, FeedKind::Bars, now, Some(&e.to_string())).await?;
        }
    }

    if refresh_calendar {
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
