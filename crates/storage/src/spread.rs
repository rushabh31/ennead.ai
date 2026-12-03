//! `desk.spread_sample` (finding-edge 3.1, migration 0036): measured spread samples per connection,
//! symbol, feed, session and instant. The worker writes, the API reads; RLS scopes every row.
//! `history` rows come from Alpaca's historical quotes endpoint, never exercised against the real
//! service.
use crate::tx::Tx;
use crate::StorageError;
use calibration::cost::{SampleSource, SpreadSample};
use chrono::{DateTime, NaiveDate, Utc};
use domain::ids::ConnectionId;
use rust_decimal::Decimal;

/// The six sample instants of a session, minutes after New York midnight (3.1):
/// 09:35, 10:30, 12:00, 13:30, 15:00, 15:55.
pub const SAMPLE_INSTANTS: [u16; 6] = [575, 630, 720, 810, 900, 955];

/// One row to store. `source` is `history` or `stored` (the table's CHECK).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpreadSampleRow {
    pub symbol: String,
    pub session_date: NaiveDate,
    /// Minutes after New York midnight (09:35 = 575).
    pub instant_min: u16,
    pub sampled_at: DateTime<Utc>,
    pub half_spread_bp: Decimal,
    pub quotes: u32,
    pub source: String,
}

/// Inserts the rows not stored yet (idempotent on the key); the number inserted.
pub async fn record_samples(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    feed: &str,
    rows: &[SpreadSampleRow],
) -> Result<u64, StorageError> {
    let mut inserted = 0;
    for r in rows {
        let quotes = i32::try_from(r.quotes).unwrap_or(i32::MAX);
        inserted += sqlx::query(
            "INSERT INTO desk.spread_sample (tenant_id, connection_id, symbol, feed, session_date,
                instant_min, sampled_at, half_spread_bp, quotes, source)
             VALUES (desk.current_tenant(), $1, $2, $3, $4, $5, $6, $7, $8, $9)
             ON CONFLICT DO NOTHING",
        )
        .bind(connection.as_uuid())
        .bind(&r.symbol)
        .bind(feed)
        .bind(r.session_date)
        .bind(r.instant_min as i16)
        .bind(r.sampled_at)
        .bind(r.half_spread_bp)
        .bind(quotes)
        .bind(&r.source)
        .execute(&mut **tx)
        .await?
        .rows_affected();
    }
    Ok(inserted)
}

/// The stored samples of a symbol with `session_date` in `[from, to]`, every feed, ordered by
/// session, instant and feed.
pub async fn samples(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    symbol: &str,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<Vec<SpreadSample>, StorageError> {
    let rows: Vec<(NaiveDate, i16, Decimal, String, String)> = sqlx::query_as(
        "SELECT session_date, instant_min, half_spread_bp, source, feed
           FROM desk.spread_sample
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1 AND symbol = $2
            AND session_date BETWEEN $3 AND $4
          ORDER BY session_date, instant_min, feed",
    )
    .bind(connection.as_uuid())
    .bind(symbol)
    .bind(from)
    .bind(to)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(session, instant, bp, source, feed)| SpreadSample {
            session,
            instant_min: instant as u16,
            half_spread_bp: bp,
            source: match (source.as_str(), feed.as_str()) {
                ("history", "sip") => SampleSource::HistorySip,
                ("history", _) => SampleSource::HistoryIex,
                _ => SampleSource::StoredIex,
            },
        })
        .collect())
}

/// The same statistic from `desk.market_observation` quotes the ingest already keeps (fallback):
/// per session date in `[from, to]` and sample instant `T`, the lower median half spread of the
/// executable IEX quotes with `bid > 0`, `ask > bid` and `venue_ts` in `[T, T + 60 s)`.
/// No valid quote means no sample.
/// shortcut: early-close days are not cut to the regular session (instants after 13:00 there
/// sample after-hours quotes if the ingest kept any); join desk.market_session if that matters.
pub async fn stored_quote_samples(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    symbol: &str,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<Vec<SpreadSample>, StorageError> {
    let instants: Vec<i32> = SAMPLE_INSTANTS.iter().map(|&m| m as i32).collect();
    let rows: Vec<(NaiveDate, i32, Decimal)> = sqlx::query_as(
        "WITH slot AS (
            SELECT d::date AS session_date, m AS instant_min,
                   (d::date + make_interval(mins => m)) AT TIME ZONE 'America/New_York' AS t
              FROM generate_series($3::date, $4::date, interval '1 day') d,
                   unnest($5::int[]) m)
         SELECT s.session_date, s.instant_min,
                percentile_disc(0.5) WITHIN GROUP (ORDER BY (o.ask - o.bid) / (o.ask + o.bid) * 10000)
           FROM slot s
           JOIN desk.market_observation o
             ON o.tenant_id = desk.current_tenant() AND o.connection_id = $1 AND o.symbol = $2
            AND o.kind = 'quote' AND o.executable AND o.feed = 'iex'
            AND o.bid > 0 AND o.ask > o.bid
            AND o.venue_ts >= s.t AND o.venue_ts < s.t + interval '60 seconds'
          GROUP BY s.session_date, s.instant_min
          ORDER BY s.session_date, s.instant_min",
    )
    .bind(connection.as_uuid())
    .bind(symbol)
    .bind(from)
    .bind(to)
    .bind(&instants)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(session, instant, bp)| SpreadSample {
            session,
            instant_min: instant as u16,
            half_spread_bp: bp,
            source: SampleSource::StoredIex,
        })
        .collect())
}
