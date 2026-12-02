//! Owner: BE-MARKET. Real market data and vendor news for Market runs (migration 0013).
//!
//! - Observations and news are append-only and idempotent (`ON CONFLICT DO NOTHING`).
//! - Only symbols in the connection's enabled universe are written; a bar only once it closed.
//! - Freshness is computed when read, from the newest venue timestamp and the caller's wall-clock
//!   `now`; the feed status the ingest loop writes is diagnostic and never decides an entry.
//! - Everything fails closed: no connection, no listed symbol or no data blocks new entries.
use crate::tx::Tx;
use crate::StorageError;
use chrono::{DateTime, NaiveDate, Utc};
use domain::error::{ApiError, ErrorCode};
use domain::ids::{AccountId, ConnectionId, RunId, TenantId};
use domain::live::RunSource;
use market::news::{NewsItem, Verification};
use market::session::{session_state as pure_session_state, SessionState, TradingSession};
pub use market::source::{MarketBar, MarketQuote, MarketTrade};
use market::staleness::{assess, Freshness, StalenessLimits, MAX_FUTURE_SKEW_MS};
use market::universe::{is_venue_symbol, Universe, MAX_UNIVERSE};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use uuid::Uuid;

/// The longest quote age a universe may allow for entries (the default, 60 s).
pub const MAX_QUOTE_AGE_CEILING_MS: i32 = 60_000;

fn invalid(message: &str) -> StorageError {
    StorageError::Api(ApiError::new(ErrorCode::Validation, message))
}

// ---------- universe ----------

/// Replaces the connection's allowlist: listed symbols are enabled (with `max_quote_age_ms` when
/// given), every other owner symbol of the connection is disabled. API role. Real desk 5.6: only
/// `origin = 'owner'` rows are disabled; a listed symbol that is a discovery row becomes the
/// owner's, so the worker can no longer delete it.
pub async fn set_universe(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    universe: &Universe,
    max_quote_age_ms: Option<i32>,
) -> Result<(), StorageError> {
    // An entry may never rest on a quote older than a minute (R3-12: an hour was allowed).
    if let Some(ms) = max_quote_age_ms {
        if !(1_000..=MAX_QUOTE_AGE_CEILING_MS).contains(&ms) {
            return Err(invalid("max_quote_age_ms must be 1000-60000."));
        }
    }
    let symbols = universe.symbols();
    // Real desk C1: the owner's list plus the crew's held rows must fit the cap (a held discovery
    // row is never deleted), so the universe read never has to cut a symbol the owner listed.
    let account: Option<Uuid> = sqlx::query_scalar(
        "SELECT account_id FROM desk.broker_connection
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1",
    )
    .bind(connection.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(account) = account {
        let held = crate::discovery::held_symbols(tx, account).await?;
        let crew: Vec<String> = sqlx::query_scalar(
            "SELECT symbol FROM desk.market_universe
              WHERE tenant_id = desk.current_tenant() AND connection_id = $1 AND enabled
                AND origin = 'discovery' AND NOT (symbol = ANY($2))",
        )
        .bind(connection.as_uuid())
        .bind(&symbols)
        .fetch_all(&mut **tx)
        .await?;
        let held_crew = crew.iter().filter(|s| held.contains(*s)).count();
        if symbols.len() + held_crew > MAX_UNIVERSE {
            return Err(StorageError::Api(ApiError::new(
                ErrorCode::Validation,
                format!(
                    "{} symbols plus {held_crew} the crew holds in a position or order come to {}; a universe holds at most {MAX_UNIVERSE}.",
                    symbols.len(),
                    symbols.len() + held_crew
                ),
            )));
        }
    }
    sqlx::query(
        "UPDATE desk.market_universe SET enabled = false
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1
            AND origin = 'owner' AND NOT (symbol = ANY($2))",
    )
    .bind(connection.as_uuid())
    .bind(&symbols)
    .execute(&mut **tx)
    .await?;
    // R-E 8: a symbol added later takes the connection's feed, not the column default, so one
    // connection never holds symbols on two feeds (read after the disable: enabled rows first).
    let feed: String = sqlx::query_scalar(
        "SELECT feed FROM desk.market_universe
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1
          ORDER BY enabled DESC, symbol LIMIT 1",
    )
    .bind(connection.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .unwrap_or_else(|| "iex".into());
    for symbol in &symbols {
        sqlx::query(
            "INSERT INTO desk.market_universe (tenant_id, connection_id, symbol, max_quote_age_ms, feed)
             VALUES (desk.current_tenant(), $1, $2, COALESCE($3, 60000), $4)
             ON CONFLICT (tenant_id, connection_id, symbol) DO UPDATE
               SET enabled = true,
                   origin = 'owner',
                   feed = $4,
                   max_quote_age_ms = COALESCE($3, desk.market_universe.max_quote_age_ms)",
        )
        .bind(connection.as_uuid())
        .bind(symbol)
        .bind(max_quote_age_ms)
        .bind(&feed)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

/// Saves the connection's universe (and its feed, when given) and, when anything changed, writes
/// one Broker activity row naming the symbol count and the feed, in the same transaction.
/// Saving the same universe again writes nothing. API role.
#[allow(clippy::too_many_arguments)]
pub async fn save_universe(
    tx: &mut Tx<'_>,
    tenant: domain::ids::TenantId,
    connection: ConnectionId,
    universe: &Universe,
    max_quote_age_ms: Option<i32>,
    feed: Option<&str>,
    user: Option<domain::ids::UserId>,
) -> Result<(), StorageError> {
    let current = crate::connections::get(tx, connection).await?;
    let read = "SELECT symbol, max_quote_age_ms, feed FROM desk.market_universe
                 WHERE tenant_id = desk.current_tenant() AND connection_id = $1 AND enabled
                   AND origin = 'owner'
                 ORDER BY symbol";
    let before: Vec<(String, i32, String)> = sqlx::query_as(read)
        .bind(connection.as_uuid())
        .fetch_all(&mut **tx)
        .await?;
    set_universe(tx, connection, universe, max_quote_age_ms).await?;
    if let Some(feed) = feed {
        set_universe_feed(tx, connection, feed).await?;
    }
    let after: Vec<(String, i32, String)> = sqlx::query_as(read)
        .bind(connection.as_uuid())
        .fetch_all(&mut **tx)
        .await?;
    if before != after {
        let actor = crate::workspace::actor_name(tx, user).await?;
        let n = after.len();
        let message = format!(
            "{} · Market universe saved: {n} symbol{}, feed {}",
            current.name,
            if n == 1 { "" } else { "s" },
            universe_feed(tx, connection).await?
        );
        crate::workspace::log_by(
            tx,
            tenant,
            "Broker",
            &message,
            Some(current.environment),
            &actor,
        )
        .await?;
    }
    Ok(())
}

/// The connection's enabled symbols. Never errors on an over-cap table (owner rows plus held
/// discovery rows past `MAX_UNIVERSE`): owner rows first, then held discovery rows, then the rest
/// by symbol, cut at the cap, so ingest and Market runs keep going.
pub async fn universe(tx: &mut Tx<'_>, connection: ConnectionId) -> Result<Universe, StorageError> {
    // rd_fix M1: owner rows, then held crew rows (open lot, live episode or working order), then
    // the rest by symbol, so a cut never drops a position's quotes.
    let sql = format!(
        "SELECT u.symbol FROM desk.market_universe u
          WHERE u.tenant_id = desk.current_tenant() AND u.connection_id = $1 AND u.enabled
          ORDER BY (u.origin = 'owner') DESC, {} DESC, u.symbol
          LIMIT $2",
        crate::discovery::held_sql(crate::discovery::CONNECTION_ACCOUNT, "u.symbol")
    );
    let mut symbols: Vec<String> = sqlx::query_scalar(&sql)
        .bind(connection.as_uuid())
        .bind(MAX_UNIVERSE as i64 + 1)
        .fetch_all(&mut **tx)
        .await?;
    if symbols.len() > MAX_UNIVERSE {
        symbols.truncate(MAX_UNIVERSE);
        static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            tracing::warn!(%connection, "market universe over the cap of {MAX_UNIVERSE}; unheld discovery rows past it are left out");
        }
    }
    Universe::new(symbols).map_err(|e| invalid(&e.to_string()))
}

/// The owner's own enabled symbols (`origin = 'owner'`), sorted: what "Always include" edits.
pub async fn pinned(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
) -> Result<Vec<String>, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT symbol FROM desk.market_universe
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1 AND enabled
            AND origin = 'owner'
          ORDER BY symbol",
    )
    .bind(connection.as_uuid())
    .fetch_all(&mut **tx)
    .await?)
}

/// The connection that serves `symbol` for `account`: the account's non-withdrawn Alpaca
/// connection of the account's own environment that lists the symbol (enabled), lowest id
/// first, with its quote-age ceiling; on the live book only the live-access connection.
/// Staleness, the latest quote and the session all use this one resolver, so a guard and a price
/// can never come from different connections.
pub async fn symbol_connection(
    tx: &mut Tx<'_>,
    account: AccountId,
    symbol: &str,
) -> Result<Option<(ConnectionId, i64)>, StorageError> {
    if !is_venue_symbol(symbol) {
        return Ok(None);
    }
    // The connection of the account's own book: the same environment as the account, and on
    // the live book only the connection live access chose (FIX-MKT2): a symbol listed on the
    // paper connection, or on a live draft, never serves the live book.
    let row = sqlx::query(
        "SELECT u.connection_id, u.max_quote_age_ms
           FROM desk.market_universe u
           JOIN desk.broker_connection c
             ON c.tenant_id = u.tenant_id AND c.connection_id = u.connection_id
           JOIN desk.account a ON a.tenant_id = c.tenant_id AND a.account_id = c.account_id
          WHERE u.tenant_id = desk.current_tenant() AND c.account_id = $1 AND u.symbol = $2
            AND u.enabled AND c.broker = 'alpaca' AND c.support_status <> 'withdrawn'
            AND c.environment = a.environment
            AND (a.environment = 'paper'
                 OR EXISTS (SELECT 1 FROM desk.live_access l
                             WHERE l.tenant_id = c.tenant_id AND l.account_id = c.account_id
                               AND l.connection_id = c.connection_id))
          ORDER BY u.connection_id
          LIMIT 1",
    )
    .bind(account.as_uuid())
    .bind(symbol)
    .fetch_optional(&mut **tx)
    .await?;
    row.map(|r| {
        let id: Uuid = r.try_get("connection_id")?;
        let age: i32 = r.try_get("max_quote_age_ms")?;
        Ok((ConnectionId::from_uuid(id), i64::from(age)))
    })
    .transpose()
}

// ---------- ingest (worker role) ----------

const LISTED: &str = "EXISTS (SELECT 1 FROM desk.market_universe u
     WHERE u.tenant_id = desk.current_tenant() AND u.connection_id = $1 AND u.symbol = $2
       AND u.enabled)";

/// The connection's current feed (the one `universe_feed` reports). A stored row carries the feed
/// of the request that fetched it (`$5`), and a batch fetched from any other feed than this one
/// is discarded: one connection's observations never mix feeds (R-E 8), and rows fetched before a
/// feed switch are never labelled with the new feed.
const CONN_FEED: &str = "(SELECT u.feed FROM desk.market_universe u
     WHERE u.tenant_id = desk.current_tenant() AND u.connection_id = $1 AND u.enabled
     ORDER BY u.symbol LIMIT 1)";

/// Whether quotes from `feed` are indicative: only SIP is the national best bid and offer; IEX
/// (one exchange) and anything else is not (R3-10).
pub fn indicative_feed(feed: &str) -> bool {
    feed != "sip"
}

/// The data feed a connection is ingested from (0019 `market_universe.feed`, default `iex`):
/// never assumed to be SIP.
pub async fn universe_feed(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
) -> Result<String, StorageError> {
    let feed: Option<String> = sqlx::query_scalar(
        "SELECT feed FROM desk.market_universe
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1 AND enabled
          ORDER BY symbol LIMIT 1",
    )
    .bind(connection.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    Ok(feed.unwrap_or_else(|| "iex".into()))
}

/// Sets the feed of every symbol of the connection's universe (`iex` | `sip`). API role.
pub async fn set_universe_feed(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    feed: &str,
) -> Result<(), StorageError> {
    if !matches!(feed, "iex" | "sip") {
        return Err(invalid("feed must be iex or sip."));
    }
    sqlx::query(
        "UPDATE desk.market_universe SET feed = $2
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1",
    )
    .bind(connection.as_uuid())
    .bind(feed)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Whether a quote can be recorded at all: no negative price or size (the columns refuse them).
fn recordable(q: &MarketQuote) -> bool {
    let z = Decimal::ZERO;
    q.bid >= z && q.ask >= z && q.bid_size >= z && q.ask_size >= z
}

/// Quote condition codes that mean the symbol is not trading: a regulatory or news halt, an
/// order imbalance or influx, no open / no resume, or a volatility (LULD) trading pause.
///
/// NEEDS VERIFICATION AGAINST THE REAL API: these are the CTA (CQS) and UTP (UQDF) halt-type
/// quote condition letters as remembered from the SIP specifications, chosen so that none is a
/// regular-quote code (`R`, `A`, `B`, `H`, `O`, `C`, `L`, `N`, `Y`, ...). Whether Alpaca's
/// `c` array on a latest quote carries them during a halt (rather than only its trading-status
/// stream), and with exactly these letters, has not been checked against Alpaca
/// (`GET /v2/stocks/meta/conditions/quote` lists the venue's own table).
pub const HALT_QUOTE_CONDITIONS: [&str; 11] =
    ["D", "I", "J", "K", "M", "P", "Q", "S", "V", "X", "Z"];

/// The condition codes the venue put on one quote, keyed by the quote's symbol and venue time
/// (`market::MarketQuote` has no field for them).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuoteConditions {
    pub symbol: String,
    pub venue_ts: DateTime<Utc>,
    pub codes: Vec<String>,
}

/// Whether any of `codes` is a halt or trading-pause condition ([`HALT_QUOTE_CONDITIONS`]).
pub fn halted(codes: &[String]) -> bool {
    codes
        .iter()
        .any(|code| HALT_QUOTE_CONDITIONS.contains(&code.trim()))
}

/// Whether a quote is executable (R3-10, R-E 9): usable (two-sided, uncrossed) and not carrying
/// a halt or trading-pause condition. Codes of another quote (another symbol or venue time) say
/// nothing about this one.
pub fn quote_executable(quote: &MarketQuote, conditions: &[QuoteConditions]) -> bool {
    quote.is_usable()
        && !conditions
            .iter()
            .any(|c| c.symbol == quote.symbol && c.venue_ts == quote.venue_ts && halted(&c.codes))
}

/// [`record_quotes_with_conditions`] for quotes without condition codes.
pub async fn record_quotes(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    quotes: &[MarketQuote],
) -> Result<u64, StorageError> {
    record_quotes_with_conditions(tx, connection, quotes, &[]).await
}

/// Inserts the quotes of listed symbols; returns how many were new. A usable quote (two-sided,
/// uncrossed) that carries no halt condition is executable; a one-sided, zero or crossed one, or
/// one the venue marked halted or paused (R-E 9, [`quote_executable`]), is stored as not
/// executable (0019, R3-10) so that it supersedes the last good quote and blocks new entries.
/// Rows with negative values are skipped rather than failing the poll.
pub async fn record_quotes_with_conditions(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    quotes: &[MarketQuote],
    conditions: &[QuoteConditions],
) -> Result<u64, StorageError> {
    let mut new = 0;
    for q in quotes
        .iter()
        .filter(|q| recordable(q) && is_venue_symbol(&q.symbol))
    {
        let inserted = sqlx::query(&format!(
            "INSERT INTO desk.market_observation
               (tenant_id, connection_id, symbol, kind, venue_ts, received_at, feed,
                bid, ask, bid_size, ask_size, executable)
             SELECT desk.current_tenant(), $1, $2, 'quote', $3, $4, $5, $6, $7, $8, $9, $10
              WHERE {LISTED} AND {CONN_FEED} = $5
             ON CONFLICT DO NOTHING"
        ))
        .bind(connection.as_uuid())
        .bind(&q.symbol)
        .bind(q.venue_ts)
        .bind(q.received_at)
        .bind(&q.feed)
        .bind(q.bid)
        .bind(q.ask)
        .bind(q.bid_size)
        .bind(q.ask_size)
        .bind(quote_executable(q, conditions))
        .execute(&mut **tx)
        .await?
        .rows_affected();
        new += inserted;
        // R-E 4: a poll that returns a quote it already holds (a conflict, nothing inserted)
        // confirms it. A new quote needs no confirmation: its own venue time is the basis.
        // Only a newer (venue_ts, confirmed_at) replaces a row.
        if inserted > 0 {
            continue;
        }
        sqlx::query(&format!(
            "INSERT INTO desk.market_quote_confirmation
               (tenant_id, connection_id, symbol, venue_ts, confirmed_at)
             SELECT desk.current_tenant(), $1, $2, $3, $4
              WHERE {LISTED} AND {CONN_FEED} = $5
             ON CONFLICT (tenant_id, connection_id, symbol) DO UPDATE
               SET venue_ts = EXCLUDED.venue_ts, confirmed_at = EXCLUDED.confirmed_at
             WHERE (EXCLUDED.venue_ts, EXCLUDED.confirmed_at)
                 > (desk.market_quote_confirmation.venue_ts,
                    desk.market_quote_confirmation.confirmed_at)"
        ))
        .bind(connection.as_uuid())
        .bind(&q.symbol)
        .bind(q.venue_ts)
        .bind(q.received_at)
        .bind(&q.feed)
        .execute(&mut **tx)
        .await?;
    }
    Ok(new)
}

pub async fn record_trades(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    trades: &[MarketTrade],
) -> Result<u64, StorageError> {
    let mut new = 0;
    for t in trades
        .iter()
        .filter(|t| t.is_usable() && is_venue_symbol(&t.symbol))
    {
        new += sqlx::query(&format!(
            "INSERT INTO desk.market_observation
               (tenant_id, connection_id, symbol, kind, venue_ts, received_at, feed, price, size)
             SELECT desk.current_tenant(), $1, $2, 'trade', $3, $4, $5, $6, $7
              WHERE {LISTED} AND {CONN_FEED} = $5
             ON CONFLICT DO NOTHING"
        ))
        .bind(connection.as_uuid())
        .bind(&t.symbol)
        .bind(t.venue_ts)
        .bind(t.received_at)
        .bind(&t.feed)
        .bind(t.price)
        .bind(t.size)
        .execute(&mut **tx)
        .await?
        .rows_affected();
    }
    Ok(new)
}

/// Inserts the bars of listed symbols that have closed at `now`; open minutes are skipped (the
/// venue still revises them, and a stored bar is never updated).
pub async fn record_bars(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    bars: &[MarketBar],
    now: DateTime<Utc>,
) -> Result<u64, StorageError> {
    let mut new = 0;
    for b in bars
        .iter()
        .filter(|b| b.is_closed(now) && b.is_usable() && is_venue_symbol(&b.symbol))
    {
        new += sqlx::query(&format!(
            "INSERT INTO desk.market_observation
               (tenant_id, connection_id, symbol, kind, venue_ts, received_at, feed,
                open, high, low, close, volume, trade_count, vwap)
             SELECT desk.current_tenant(), $1, $2, 'bar_1m', $3, $4, $5, $6, $7, $8, $9, $10, $11, $12
              WHERE {LISTED} AND {CONN_FEED} = $5
             ON CONFLICT DO NOTHING"
        ))
        .bind(connection.as_uuid())
        .bind(&b.symbol)
        .bind(b.start)
        .bind(b.received_at)
        .bind(&b.feed)
        .bind(b.open)
        .bind(b.high)
        .bind(b.low)
        .bind(b.close)
        .bind(b.volume)
        .bind(b.trade_count)
        .bind(b.vwap)
        .execute(&mut **tx)
        .await?
        .rows_affected();
    }
    Ok(new)
}

/// Upserts sessions resolved from the venue calendar and clock.
pub async fn record_sessions(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    sessions: &[TradingSession],
    fetched_at: DateTime<Utc>,
) -> Result<u64, StorageError> {
    let mut n = 0;
    for s in sessions {
        n += sqlx::query(
            "INSERT INTO desk.market_session
               (tenant_id, connection_id, session_date, open_at, close_at, fetched_at)
             VALUES (desk.current_tenant(), $1, $2, $3, $4, $5)
             ON CONFLICT (tenant_id, connection_id, session_date) DO UPDATE
               SET open_at = EXCLUDED.open_at, close_at = EXCLUDED.close_at,
                   fetched_at = EXCLUDED.fetched_at",
        )
        .bind(connection.as_uuid())
        .bind(s.date)
        .bind(s.open_at)
        .bind(s.close_at)
        .bind(fetched_at)
        .execute(&mut **tx)
        .await?
        .rows_affected();
    }
    Ok(n)
}

/// Inserts news items that mention a listed symbol, idempotent on the vendor id (a later
/// revision of a stored article is not taken). Refuses an item claiming issuer confirmation:
/// there is no source that could justify it.
pub async fn record_news(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    items: &[NewsItem],
) -> Result<u64, StorageError> {
    if items
        .iter()
        .any(|i| i.verification != Verification::VendorReported)
    {
        return Err(invalid("Only vendor-reported news can be stored."));
    }
    let listed = universe(tx, connection).await?;
    let mut new = 0;
    for i in items {
        let symbols = listed.intersect(&i.symbols);
        if symbols.is_empty() {
            continue;
        }
        new += sqlx::query(
            "INSERT INTO desk.news_item
               (tenant_id, connection_id, venue_id, published_at, updated_at, received_at,
                headline, source, url, symbols, verification)
             VALUES (desk.current_tenant(), $1, $2, $3, $4, $5, $6, $7, $8, $9, 'vendor_reported')
             ON CONFLICT DO NOTHING",
        )
        .bind(connection.as_uuid())
        .bind(&i.venue_id)
        .bind(i.published_at)
        .bind(i.updated_at)
        .bind(i.received_at)
        .bind(&i.headline)
        .bind(&i.source)
        .bind(&i.url)
        .bind(&symbols)
        .execute(&mut **tx)
        .await?
        .rows_affected();
    }
    Ok(new)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeedKind {
    Quotes,
    Trades,
    Bars,
    Calendar,
    News,
}

impl FeedKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Quotes => "quotes",
            Self::Trades => "trades",
            Self::Bars => "bars",
            Self::Calendar => "calendar",
            Self::News => "news",
        }
    }
}

/// Records one poll of a feed: `error` None for success. Diagnostic only.
pub async fn record_feed_attempt(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    feed: FeedKind,
    at: DateTime<Utc>,
    error: Option<&str>,
) -> Result<(), StorageError> {
    let error = error.map(|e| e.chars().take(500).collect::<String>());
    sqlx::query(
        "INSERT INTO desk.market_feed_status
           (tenant_id, connection_id, feed_kind, last_attempt_at, last_success_at, last_error,
            consecutive_failures)
         VALUES (desk.current_tenant(), $1, $2, $3,
                 CASE WHEN $4::text IS NULL THEN $3 END, $4,
                 CASE WHEN $4::text IS NULL THEN 0 ELSE 1 END)
         ON CONFLICT (tenant_id, connection_id, feed_kind) DO UPDATE SET
           last_attempt_at = EXCLUDED.last_attempt_at,
           last_success_at = COALESCE(EXCLUDED.last_success_at, desk.market_feed_status.last_success_at),
           last_error = EXCLUDED.last_error,
           consecutive_failures = CASE WHEN $4::text IS NULL THEN 0
                                       ELSE desk.market_feed_status.consecutive_failures + 1 END",
    )
    .bind(connection.as_uuid())
    .bind(feed.as_str())
    .bind(at)
    .bind(error)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedStatus {
    pub feed: String,
    pub last_attempt_at: DateTime<Utc>,
    pub last_success_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub consecutive_failures: i32,
}

pub async fn feed_status(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
) -> Result<Vec<FeedStatus>, StorageError> {
    let rows = sqlx::query(
        "SELECT feed_kind, last_attempt_at, last_success_at, last_error, consecutive_failures
           FROM desk.market_feed_status
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1 ORDER BY feed_kind",
    )
    .bind(connection.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    rows.into_iter()
        .map(|r| {
            Ok(FeedStatus {
                feed: r.try_get("feed_kind")?,
                last_attempt_at: r.try_get("last_attempt_at")?,
                last_success_at: r.try_get("last_success_at")?,
                last_error: r.try_get("last_error")?,
                consecutive_failures: r.try_get("consecutive_failures")?,
            })
        })
        .collect()
}

// ---------- reads for runs and guards ----------

/// What the `stale_data` guard reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketStaleness {
    pub symbol: String,
    pub connection_id: Option<ConnectionId>,
    pub latest_venue_ts: Option<DateTime<Utc>>,
    pub max_age_ms: i64,
    pub freshness: Freshness,
    /// False when the newest quote is one-sided, zero or crossed (R3-10): not a price anyone
    /// could trade at, so it blocks entries however fresh it is.
    #[serde(default = "yes")]
    pub executable: bool,
}

fn yes() -> bool {
    true
}

impl MarketStaleness {
    pub fn blocks_entry(&self) -> bool {
        self.freshness.blocks_entry() || !self.executable
    }

    /// `freshness.code()`, or `quote_not_executable` when fresh data is not executable.
    pub fn code(&self) -> &'static str {
        if self.freshness.blocks_entry() || self.executable {
            self.freshness.code()
        } else {
            "quote_not_executable"
        }
    }
}

/// The longest a quote can be kept fresh by confirmations alone, from its own venue time:
/// 10 x the universe's `max_quote_age_ms`, never more than 15 minutes.
pub const MAX_CONFIRMATION_CEILING_MS: i64 = 15 * 60 * 1000;

/// See [`MAX_CONFIRMATION_CEILING_MS`].
pub fn confirmation_ceiling_ms(max_age_ms: i64) -> i64 {
    max_age_ms
        .saturating_mul(10)
        .clamp(0, MAX_CONFIRMATION_CEILING_MS)
}

/// Freshness of `symbol`'s newest quote for `account` at wall-clock `now`. Fails closed:
/// `NotAllowed` when no non-withdrawn Alpaca connection of the account lists the symbol, `NoData`
/// when nothing was ingested. The connection is `symbol_connection`'s.
pub async fn staleness(
    tx: &mut Tx<'_>,
    account: AccountId,
    symbol: &str,
    now: DateTime<Utc>,
) -> Result<MarketStaleness, StorageError> {
    let mut out = MarketStaleness {
        symbol: symbol.to_string(),
        connection_id: None,
        latest_venue_ts: None,
        max_age_ms: market::staleness::DEFAULT_MAX_QUOTE_AGE_MS,
        freshness: Freshness::NotAllowed,
        executable: true,
    };
    let Some((connection, max_age_ms)) = symbol_connection(tx, account, symbol).await? else {
        return Ok(out);
    };
    out.connection_id = Some(connection);
    out.max_age_ms = max_age_ms;
    // Age is measured from the newest quote's venue time, or, when a later poll returned that
    // same quote again (R-E 4), from that poll's time: never later than `now`, and only for the
    // newest quote, so a dead poller still lets the data age into stale.
    let newest: Option<(DateTime<Utc>, bool, Option<DateTime<Utc>>)> = sqlx::query_as(
        "SELECT o.venue_ts, o.executable,
                (SELECT c.confirmed_at FROM desk.market_quote_confirmation c
                  WHERE c.tenant_id = o.tenant_id AND c.connection_id = o.connection_id
                    AND c.symbol = o.symbol AND c.venue_ts = o.venue_ts)
           FROM desk.market_observation o
          WHERE o.tenant_id = desk.current_tenant() AND o.connection_id = $1 AND o.symbol = $2
            AND o.kind = 'quote'
          ORDER BY o.venue_ts DESC LIMIT 1",
    )
    .bind(connection.as_uuid())
    .bind(symbol)
    .fetch_optional(&mut **tx)
    .await?;
    out.latest_venue_ts = newest.map(|n| n.0);
    out.executable = newest.is_none_or(|n| n.1);
    // A confirmation extends freshness only while the quote itself is younger than a hard
    // ceiling (10 x the universe's max age, at most 15 minutes): a feed that keeps answering
    // with a frozen quote, or a halted symbol, goes stale whatever the poller says.
    let ceiling = chrono::Duration::milliseconds(confirmation_ceiling_ms(out.max_age_ms));
    let basis = newest.map(|(venue_ts, _, confirmed)| match confirmed {
        // A confirmation stamped ahead of the reader's clock is a clock fault: ignored.
        Some(c)
            if c <= now + chrono::Duration::milliseconds(MAX_FUTURE_SKEW_MS)
                && now - venue_ts < ceiling =>
        {
            venue_ts.max(c.min(now))
        }
        _ => venue_ts,
    });
    out.freshness = assess(
        basis,
        now,
        StalenessLimits {
            max_age_ms: out.max_age_ms,
            max_future_skew_ms: MAX_FUTURE_SKEW_MS,
        },
    );
    Ok(out)
}

fn quote_of(r: &sqlx::postgres::PgRow) -> Result<MarketQuote, StorageError> {
    Ok(MarketQuote {
        symbol: r.try_get("symbol")?,
        bid: r.try_get::<Decimal, _>("bid")?,
        ask: r.try_get("ask")?,
        bid_size: r.try_get("bid_size")?,
        ask_size: r.try_get("ask_size")?,
        venue_ts: r.try_get("venue_ts")?,
        received_at: r.try_get("received_at")?,
        feed: r.try_get("feed")?,
    })
}

/// The newest stored quote of `symbol` on `symbol_connection`, `None` when that newest quote is
/// not executable (no freshness judgement: pair it with `staleness`, which reads the same
/// connection).
pub async fn latest_quote(
    tx: &mut Tx<'_>,
    account: AccountId,
    symbol: &str,
) -> Result<Option<MarketQuote>, StorageError> {
    let Some((connection, _)) = symbol_connection(tx, account, symbol).await? else {
        return Ok(None);
    };
    // A newer quote that is not executable (one-sided, zero, crossed) voids every older one:
    // there is no price to trade at, so callers get none (fail closed, R3-10).
    let row = sqlx::query(
        "SELECT * FROM (
           SELECT symbol, bid, ask, bid_size, ask_size, venue_ts, received_at, feed, executable
             FROM desk.market_observation
            WHERE tenant_id = desk.current_tenant() AND connection_id = $1 AND symbol = $2
              AND kind = 'quote'
            ORDER BY venue_ts DESC LIMIT 1) q
          WHERE q.executable",
    )
    .bind(connection.as_uuid())
    .bind(symbol)
    .fetch_optional(&mut **tx)
    .await?;
    row.as_ref().map(quote_of).transpose()
}

/// Where a mark came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarkSource {
    /// The bid of a two-sided quote: what a long position could be sold at.
    QuoteBid,
    /// The close of a closed one-minute bar.
    BarClose,
    /// The price of a last trade.
    Trade,
}

/// A price for valuing an open long Market lot, taken from ingested market data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketMark {
    pub symbol: String,
    pub connection_id: ConnectionId,
    pub price: Decimal,
    pub source: MarkSource,
    /// When the observation became known at the venue: a quote's or trade's timestamp, a bar's
    /// end (start + 1 minute).
    pub observed_at: DateTime<Utc>,
    pub age_ms: i64,
}

/// Picks the mark among the newest quote bid, closed bar close and trade observed at or before
/// `at` (each `(price, observed_at)`), keeping only those within `max_age_ms` of `at`. A fresh
/// quote bid wins (conservative for a long); otherwise the newer of a fresh bar close and a
/// fresh trade. None when nothing is fresh. Pure.
pub fn choose_mark(
    quote_bid: Option<(Decimal, DateTime<Utc>)>,
    bar_close: Option<(Decimal, DateTime<Utc>)>,
    trade: Option<(Decimal, DateTime<Utc>)>,
    at: DateTime<Utc>,
    max_age_ms: i64,
) -> Option<(Decimal, MarkSource, DateTime<Utc>, i64)> {
    let fresh = |o: Option<(Decimal, DateTime<Utc>)>, source: MarkSource| {
        o.and_then(|(price, ts)| {
            let age_ms = (at - ts).num_milliseconds();
            (price > Decimal::ZERO && (0..=max_age_ms).contains(&age_ms))
                .then_some((price, source, ts, age_ms))
        })
    };
    if let Some(q) = fresh(quote_bid, MarkSource::QuoteBid) {
        return Some(q);
    }
    match (
        fresh(bar_close, MarkSource::BarClose),
        fresh(trade, MarkSource::Trade),
    ) {
        (Some(b), Some(t)) => Some(if t.2 > b.2 { t } else { b }),
        (b, t) => b.or(t),
    }
}

/// The market mark of `symbol` for `account` at `at`: the newest fresh observation (quote bid,
/// closed bar close or trade) at or before `at` on `symbol_connection` (a newer quote that is not
/// executable voids the older bid; a bar or trade may still mark), fresh meaning within the
/// connection's `max_quote_age_ms` of `at`. None when no connection lists the symbol or nothing
/// fresh exists: callers that gate on it (loss limits) must fail closed; read models fall back
/// to cost and say so. Observations after `at` are never used, so a mark is point in time.
pub async fn mark(
    tx: &mut Tx<'_>,
    account: AccountId,
    symbol: &str,
    at: DateTime<Utc>,
) -> Result<Option<MarketMark>, StorageError> {
    let Some((connection, max_age_ms)) = symbol_connection(tx, account, symbol).await? else {
        return Ok(None);
    };
    let row = sqlx::query(
        "SELECT
           (SELECT CASE WHEN executable THEN bid END FROM desk.market_observation
             WHERE tenant_id = desk.current_tenant() AND connection_id = $1 AND symbol = $2
               AND kind = 'quote' AND venue_ts <= $3
             ORDER BY venue_ts DESC LIMIT 1) AS q_bid,
           (SELECT venue_ts FROM desk.market_observation
             WHERE tenant_id = desk.current_tenant() AND connection_id = $1 AND symbol = $2
               AND kind = 'quote' AND venue_ts <= $3
             ORDER BY venue_ts DESC LIMIT 1) AS q_ts,
           (SELECT close FROM desk.market_observation
             WHERE tenant_id = desk.current_tenant() AND connection_id = $1 AND symbol = $2
               AND kind = 'bar_1m' AND venue_ts <= $3 - interval '1 minute'
             ORDER BY venue_ts DESC LIMIT 1) AS b_close,
           (SELECT venue_ts + interval '1 minute' FROM desk.market_observation
             WHERE tenant_id = desk.current_tenant() AND connection_id = $1 AND symbol = $2
               AND kind = 'bar_1m' AND venue_ts <= $3 - interval '1 minute'
             ORDER BY venue_ts DESC LIMIT 1) AS b_end,
           (SELECT price FROM desk.market_observation
             WHERE tenant_id = desk.current_tenant() AND connection_id = $1 AND symbol = $2
               AND kind = 'trade' AND venue_ts <= $3
             ORDER BY venue_ts DESC LIMIT 1) AS t_price,
           (SELECT venue_ts FROM desk.market_observation
             WHERE tenant_id = desk.current_tenant() AND connection_id = $1 AND symbol = $2
               AND kind = 'trade' AND venue_ts <= $3
             ORDER BY venue_ts DESC LIMIT 1) AS t_ts",
    )
    .bind(connection.as_uuid())
    .bind(symbol)
    .bind(at)
    .fetch_one(&mut **tx)
    .await?;
    let pair = |p: &str, t: &str| -> Result<Option<(Decimal, DateTime<Utc>)>, StorageError> {
        let price: Option<Decimal> = row.try_get(p)?;
        let ts: Option<DateTime<Utc>> = row.try_get(t)?;
        Ok(price.zip(ts))
    };
    let chosen = choose_mark(
        pair("q_bid", "q_ts")?,
        pair("b_close", "b_end")?,
        pair("t_price", "t_ts")?,
        at,
        max_age_ms,
    );
    Ok(
        chosen.map(|(price, source, observed_at, age_ms)| MarketMark {
            symbol: symbol.to_string(),
            connection_id: connection,
            price,
            source,
            observed_at,
            age_ms,
        }),
    )
}

/// The session of the connection serving `symbol` for `account` (`symbol_connection`), judged
/// at `now`. `NoSession` when no connection lists the symbol or no calendar was ingested.
pub async fn session_state(
    tx: &mut Tx<'_>,
    account: AccountId,
    symbol: &str,
    now: DateTime<Utc>,
) -> Result<SessionState, StorageError> {
    let Some((connection, _)) = symbol_connection(tx, account, symbol).await? else {
        return Ok(SessionState::NoSession);
    };
    let sessions = sessions_between(
        tx,
        connection,
        (now - chrono::Duration::days(2)).date_naive(),
        (now + chrono::Duration::days(2)).date_naive(),
    )
    .await?;
    Ok(pure_session_state(&sessions, now))
}

pub async fn sessions_between(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<Vec<TradingSession>, StorageError> {
    let rows = sqlx::query(
        "SELECT session_date, open_at, close_at FROM desk.market_session
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1
            AND session_date BETWEEN $2 AND $3
          ORDER BY session_date",
    )
    .bind(connection.as_uuid())
    .bind(from)
    .bind(to)
    .fetch_all(&mut **tx)
    .await?;
    rows.into_iter()
        .map(|r| {
            Ok(TradingSession {
                date: r.try_get("session_date")?,
                open_at: r.try_get("open_at")?,
                close_at: r.try_get("close_at")?,
            })
        })
        .collect()
}

/// Stored closed bars of `symbol` with start in `[from, to]`, oldest first.
pub async fn bars_between(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    symbol: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<Vec<MarketBar>, StorageError> {
    let rows = sqlx::query(
        "SELECT symbol, venue_ts, open, high, low, close, volume, trade_count, vwap, received_at,
                feed
           FROM desk.market_observation
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1 AND symbol = $2
            AND kind = 'bar_1m' AND venue_ts BETWEEN $3 AND $4
          ORDER BY venue_ts",
    )
    .bind(connection.as_uuid())
    .bind(symbol)
    .bind(from)
    .bind(to)
    .fetch_all(&mut **tx)
    .await?;
    rows.iter().map(bar_of).collect()
}

/// Where the next bar poll must resume so that no minute is skipped after an outage (R3-9): the
/// oldest of the listed symbols' newest stored bar starts, `None` when a listed symbol has no
/// stored bar at all (the caller then reaches back as far as it allows).
pub async fn bar_resume_from(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
) -> Result<Option<DateTime<Utc>>, StorageError> {
    let (missing, oldest): (bool, Option<DateTime<Utc>>) = sqlx::query_as(
        "SELECT bool_or(b.newest IS NULL), min(b.newest)
           FROM desk.market_universe u
           LEFT JOIN LATERAL (
             SELECT max(o.venue_ts) AS newest FROM desk.market_observation o
              WHERE o.tenant_id = u.tenant_id AND o.connection_id = u.connection_id
                AND o.symbol = u.symbol AND o.kind = 'bar_1m') b ON true
          WHERE u.tenant_id = desk.current_tenant() AND u.connection_id = $1 AND u.enabled",
    )
    .bind(connection.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .map(|(m, o): (Option<bool>, Option<DateTime<Utc>>)| (m.unwrap_or(true), o))
    .unwrap_or((true, None));
    Ok(if missing { None } else { oldest })
}

/// The newest stored closed bar of `symbol` on `connection` whose minute ended at or before
/// `at`: what an exit rule evaluates when the bar of the exact minute is missing (sparse IEX
/// bars, an ingest gap). R3-9; for `positions` (FIX-MKT1).
pub async fn latest_bar_at_or_before(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    symbol: &str,
    at: DateTime<Utc>,
) -> Result<Option<MarketBar>, StorageError> {
    let row = sqlx::query(
        "SELECT symbol, venue_ts, open, high, low, close, volume, trade_count, vwap, received_at,
                feed
           FROM desk.market_observation
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1 AND symbol = $2
            AND kind = 'bar_1m' AND venue_ts <= $3 - interval '1 minute'
          ORDER BY venue_ts DESC LIMIT 1",
    )
    .bind(connection.as_uuid())
    .bind(symbol)
    .bind(at)
    .fetch_optional(&mut **tx)
    .await?;
    row.as_ref().map(bar_of).transpose()
}

fn bar_of(r: &sqlx::postgres::PgRow) -> Result<MarketBar, StorageError> {
    Ok(MarketBar {
        symbol: r.try_get("symbol")?,
        start: r.try_get("venue_ts")?,
        open: r.try_get("open")?,
        high: r.try_get("high")?,
        low: r.try_get("low")?,
        close: r.try_get("close")?,
        volume: r.try_get("volume")?,
        trade_count: r.try_get("trade_count")?,
        vwap: r.try_get("vwap")?,
        received_at: r.try_get("received_at")?,
        feed: r.try_get("feed")?,
    })
}

/// Stored news published in `[from, to]` and received by `known_by` (point in time), oldest
/// first. Every item is `VendorReported`.
pub async fn news_between(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    known_by: DateTime<Utc>,
) -> Result<Vec<NewsItem>, StorageError> {
    let rows = sqlx::query(
        "SELECT venue_id, published_at, updated_at, received_at, headline, source, url, symbols
           FROM desk.news_item
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1
            AND published_at BETWEEN $2 AND $3 AND received_at <= $4
          ORDER BY published_at, venue_id",
    )
    .bind(connection.as_uuid())
    .bind(from)
    .bind(to)
    .bind(known_by)
    .fetch_all(&mut **tx)
    .await?;
    rows.into_iter()
        .map(|r| {
            Ok(NewsItem {
                venue_id: r.try_get("venue_id")?,
                published_at: r.try_get("published_at")?,
                updated_at: r.try_get("updated_at")?,
                received_at: r.try_get("received_at")?,
                headline: r.try_get("headline")?,
                source: r.try_get("source")?,
                url: r.try_get("url")?,
                symbols: r.try_get("symbols")?,
                verification: Verification::VendorReported,
            })
        })
        .collect()
}

/// The newest `published_at` stored for the connection: where the next news poll resumes.
pub async fn latest_news_at(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
) -> Result<Option<DateTime<Utc>>, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT max(published_at) FROM desk.news_item
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1",
    )
    .bind(connection.as_uuid())
    .fetch_one(&mut **tx)
    .await?)
}

// ---------- run source and send-time checks ----------

/// The persisted source of `run` (`workflow_run.run_source`, 0014). Only a stored `market` on a
/// wall-clock run is `Market`; anything else is `Fixture`, which the live gate refuses.
pub async fn run_source(
    pool: &sqlx::PgPool,
    tenant: TenantId,
    run: RunId,
) -> Result<RunSource, StorageError> {
    let mut tx = crate::tx::scoped_read(pool, tenant).await?;
    let stored: Option<String> = sqlx::query_scalar(
        "SELECT r.run_source FROM desk.workflow_run r
           JOIN desk.run_clock c ON c.tenant_id = r.tenant_id AND c.run_id = r.run_id
          WHERE r.tenant_id = desk.current_tenant() AND r.run_id = $1
            AND c.clock_kind = 'wall'",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(match stored.as_deref() {
        Some("market") => RunSource::Market,
        _ => RunSource::Fixture,
    })
}

/// The send-time freshness check of a Market entry, in its own read transaction (never cached):
/// `staleness` of `symbol` for `account` at wall-clock `now`.
pub async fn staleness_now(
    pool: &sqlx::PgPool,
    tenant: TenantId,
    account: AccountId,
    symbol: &str,
    now: DateTime<Utc>,
) -> Result<MarketStaleness, StorageError> {
    let mut tx = crate::tx::scoped_read(pool, tenant).await?;
    let out = staleness(&mut tx, account, symbol, now).await?;
    tx.commit().await?;
    Ok(out)
}

/// The account's non-withdrawn Alpaca connections in `environment` that list at least one
/// enabled symbol: what the worker ingests for.
pub async fn ingest_connections(
    tx: &mut Tx<'_>,
    account: AccountId,
    environment: domain::enums::Environment,
) -> Result<Vec<ConnectionId>, StorageError> {
    market_connections(tx, account, environment, false).await
}

/// [`ingest_connections`], plus (`with_discovery`) every such connection whose discovery policy
/// is on (no stored policy is the default, on) even with an empty universe: a fresh real install
/// has no symbols until the crew's first scan, which needs the ingest loop and its calendar.
pub async fn market_connections(
    tx: &mut Tx<'_>,
    account: AccountId,
    environment: domain::enums::Environment,
    with_discovery: bool,
) -> Result<Vec<ConnectionId>, StorageError> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT c.connection_id FROM desk.broker_connection c
          WHERE c.tenant_id = desk.current_tenant() AND c.account_id = $1
            AND c.environment = $2::desk.environment
            AND c.broker = 'alpaca' AND c.support_status <> 'withdrawn'
            AND (EXISTS (SELECT 1 FROM desk.market_universe u
                          WHERE u.tenant_id = c.tenant_id AND u.connection_id = c.connection_id
                            AND u.enabled)
                 OR ($3 AND COALESCE((SELECT (p.policy->>'enabled')::boolean
                                        FROM desk.discovery_policy p
                                       WHERE p.tenant_id = c.tenant_id
                                         AND p.connection_id = c.connection_id),
                                      c.environment <> 'live')))
          ORDER BY c.connection_id",
    )
    .bind(account.as_uuid())
    .bind(environment.as_str())
    .bind(with_discovery)
    .fetch_all(&mut **tx)
    .await?;
    Ok(ids.into_iter().map(ConnectionId::from_uuid).collect())
}
