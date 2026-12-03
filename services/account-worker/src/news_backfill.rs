//! Finding-edge 4.1: news backfill for the symbols and window a calibration is about to replay, one
//! symbol and one week per call (a week past the page cap is asked again a day at a time), stored
//! through `market_data::record_news` (idempotent on the vendor id). Alpaca news history (depth,
//! rate) has never been exercised against the real service.
//!
//! A backfilled row keeps `received_at` = when it was read (today), so a replay never treats it as
//! seen at the time; the calibration engine makes an item usable from `published_at + 120 s`.
//! It does not record a feed attempt: a backfill says nothing about the live news feed's health.
//! `record_news` keeps only items about a symbol in the connection's universe.
use brokers::alpaca_news::{AlpacaNewsClient, NewsChunk};
use brokers::BrokerError;
use chrono::{DateTime, Duration, Utc};
use domain::ids::{ConnectionId, TenantId};
use sqlx::PgPool;
use storage::market_data as md;
use storage::tx;

const WEEK: Duration = Duration::days(7);
const DAY: Duration = Duration::days(1);
/// Throttled retries of one chunk, and the longest wait honoured between them.
const THROTTLE_RETRIES: u32 = 3;
const MAX_THROTTLE_WAIT_MS: u64 = 60_000;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct BackfillReport {
    /// Calls made to the venue (one symbol, one week or one day each; retries not counted).
    pub calls: u32,
    /// Items read from the venue.
    pub read: u64,
    /// Rows newly stored (0 on a second run over the same window).
    pub stored: u64,
}

/// `[from, to)` cut into consecutive windows of at most `step`; adjacent windows share their
/// boundary instant (the insert is idempotent, and a gap could lose an item).
fn windows(
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    step: Duration,
) -> Vec<(DateTime<Utc>, DateTime<Utc>)> {
    let mut out = Vec::new();
    let mut start = from;
    while start < to {
        let end = (start + step).min(to);
        out.push((start, end));
        start = end;
    }
    out
}

async fn chunk(
    client: &AlpacaNewsClient,
    symbol: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<NewsChunk, BrokerError> {
    let mut tries = 0;
    loop {
        match client.news_chunk(symbol, start, end).await {
            Err(BrokerError::Throttled { retry_after_ms }) if tries < THROTTLE_RETRIES => {
                tries += 1;
                let wait = retry_after_ms.clamp(1_000, MAX_THROTTLE_WAIT_MS);
                tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
            }
            other => return other,
        }
    }
}

async fn store(
    pool: &PgPool,
    tenant: TenantId,
    connection: ConnectionId,
    items: &[market::NewsItem],
    report: &mut BackfillReport,
) -> anyhow::Result<()> {
    report.read += items.len() as u64;
    // One commit per chunk: a later failure keeps the weeks already stored.
    let mut t = tx::scoped(pool, tenant).await?;
    report.stored += md::record_news(&mut t, connection, items).await?;
    t.commit().await?;
    Ok(())
}

/// Backfills news published in `[from, to)` for each symbol: one call per symbol and week; a
/// week that does not end within the client's page cap is asked again day by day, and a day that
/// still overflows is an error (never a truncated history).
pub async fn backfill(
    pool: &PgPool,
    tenant: TenantId,
    connection: ConnectionId,
    client: &AlpacaNewsClient,
    symbols: &[String],
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> anyhow::Result<BackfillReport> {
    let mut report = BackfillReport::default();
    for symbol in symbols {
        for (ws, we) in windows(from, to, WEEK) {
            report.calls += 1;
            match chunk(client, symbol, ws, we).await? {
                NewsChunk::Items(items) => {
                    store(pool, tenant, connection, &items, &mut report).await?
                }
                NewsChunk::Overflow => {
                    for (ds, de) in windows(ws, we, DAY) {
                        report.calls += 1;
                        match chunk(client, symbol, ds, de).await? {
                            NewsChunk::Items(items) => {
                                store(pool, tenant, connection, &items, &mut report).await?
                            }
                            NewsChunk::Overflow => anyhow::bail!(
                                "news for {symbol} on {ds}..{de} did not end within the page cap"
                            ),
                        }
                    }
                }
            }
        }
    }
    Ok(report)
}

/// A GET-only news client from the venue's data credential files, as `calibrate::context` builds
/// its data client: the paper data credentials, the live ones only on an `alpaca-live` gateway with
/// `DESK_LIVE_TRADING=enabled`.
pub fn alpaca_client(cfg: &crate::WorkerConfig) -> anyhow::Result<AlpacaNewsClient> {
    use brokers::alpaca_data::{AlpacaDataConfig, AlpacaDataVenue};
    let venue = match cfg.gateway {
        domain::enums::GatewayKind::AlpacaLive => {
            if !cfg.live_trading {
                anyhow::bail!("live market data needs DESK_LIVE_TRADING=enabled");
            }
            AlpacaDataVenue::Live
        }
        _ => AlpacaDataVenue::Paper,
    };
    let files = venue.credential_files();
    let dc = AlpacaDataConfig::new(
        venue,
        crate::secret(files.key_id_env, files.key_id_default)?,
        crate::secret(files.secret_env, files.secret_default)?,
    );
    Ok(AlpacaNewsClient::new(
        dc,
        std::sync::Arc::new(domain::time::SystemClock),
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_cover_the_range_without_gaps() {
        let t = |s: &str| s.parse::<DateTime<Utc>>().unwrap();
        let w = windows(t("2026-11-01T00:00:00Z"), t("2026-11-16T12:00:00Z"), WEEK);
        assert_eq!(w.len(), 3);
        assert_eq!(w[0], (t("2026-11-01T00:00:00Z"), t("2026-11-08T00:00:00Z")));
        assert_eq!(w[2], (t("2026-11-15T00:00:00Z"), t("2026-11-16T12:00:00Z")));
        assert!(w.windows(2).all(|p| p[0].1 == p[1].0));
        assert!(windows(t("2026-11-02T00:00:00Z"), t("2026-11-01T00:00:00Z"), DAY).is_empty());
    }
}
