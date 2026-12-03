//! Finding edge SW1: stored adjusted daily bars (`desk.calibration_bar_daily`, migration 0038) for
//! the daily-bar calibration. The worker inserts (`ON CONFLICT DO NOTHING`, append-only); the API
//! may only read. Alpaca daily history was never exercised against the real service.
use crate::error::StorageError;
use crate::tx::Tx;
use chrono::{DateTime, NaiveDate, NaiveTime, Utc};
use domain::ids::ConnectionId;
use market::source::MarketBar;
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;

/// Stores `bars` keyed by `start.date_naive()` (the session date); returns the rows stored.
pub async fn record(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    bars: &[MarketBar],
) -> Result<u64, StorageError> {
    let mut stored = 0;
    for chunk in bars.chunks(1000) {
        let symbols: Vec<&str> = chunk.iter().map(|b| b.symbol.as_str()).collect();
        let feeds: Vec<&str> = chunk.iter().map(|b| b.feed.as_str()).collect();
        let dates: Vec<NaiveDate> = chunk.iter().map(|b| b.start.date_naive()).collect();
        let col = |f: fn(&MarketBar) -> Decimal| -> Vec<Decimal> { chunk.iter().map(f).collect() };
        let received: Vec<DateTime<Utc>> = chunk.iter().map(|b| b.received_at).collect();
        stored += sqlx::query(
            "INSERT INTO desk.calibration_bar_daily (tenant_id, connection_id, symbol, feed,
                session_date, open, high, low, close, volume, received_at)
             SELECT desk.current_tenant(), $1, * FROM UNNEST($2::text[], $3::text[], $4::date[],
                $5::numeric[], $6::numeric[], $7::numeric[], $8::numeric[], $9::numeric[],
                $10::timestamptz[])
             ON CONFLICT DO NOTHING",
        )
        .bind(connection.as_uuid())
        .bind(&symbols)
        .bind(&feeds)
        .bind(&dates)
        .bind(col(|b| b.open))
        .bind(col(|b| b.high))
        .bind(col(|b| b.low))
        .bind(col(|b| b.close))
        .bind(col(|b| b.volume))
        .bind(&received)
        .execute(&mut **tx)
        .await?
        .rows_affected();
    }
    Ok(stored)
}

/// Stored daily bars of `symbol` with the session date in `[from, to]`, oldest first, as engine
/// bars: `bar` is the index, `start` the session date at 00:00 UTC, volume truncated to whole shares.
pub async fn between(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    symbol: &str,
    feed: &str,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<Vec<market::Bar>, StorageError> {
    let rows: Vec<(NaiveDate, Decimal, Decimal, Decimal, Decimal, Decimal)> = sqlx::query_as(
        "SELECT session_date, open, high, low, close, volume FROM desk.calibration_bar_daily
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1 AND symbol = $2
            AND feed = $3 AND session_date BETWEEN $4 AND $5
          ORDER BY session_date",
    )
    .bind(connection.as_uuid())
    .bind(symbol)
    .bind(feed)
    .bind(from)
    .bind(to)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows
        .into_iter()
        .enumerate()
        .map(|(i, r)| market::Bar {
            bar: u32::try_from(i).unwrap_or(u32::MAX),
            start: r.0.and_time(NaiveTime::MIN).and_utc(),
            open: r.1,
            high: r.2,
            low: r.3,
            close: r.4,
            volume: r.5.trunc().to_i64().unwrap_or(i64::MAX),
        })
        .collect())
}
