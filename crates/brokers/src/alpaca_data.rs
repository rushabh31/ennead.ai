//! Owner: BE-MARKET. Alpaca market data (REST, polled) for Market runs.
//!
//! Built from Alpaca's public OpenAPI (`alpacahq/alpaca-docs` `oas/data/openapi.yaml`) and the
//! trading clock/calendar shapes, and tested against local mocks only: **never verified against
//! the real Alpaca data API.**
//!
//! - GET only. This client has no write method, so the read-only use of the live trading host
//!   (clock and calendar for the Live venue) can never place an order.
//! - Alpaca serves market data from one host (`data.alpaca.markets`) for paper and live keys
//!   alike. Paper and live are separated by credential set (different secret files) and by the
//!   trading host used for clock/calendar: `paper-api.alpaca.markets` vs `api.alpaca.markets`. A
//!   venue never reaches the other venue's trading host, not even in tests.
//! - Prices and sizes arrive as JSON numbers. They are never read through a binary double: the
//!   body's numeric literals are quoted before parsing and read as `Decimal` from their text.
//! - Only venue symbols (`market::universe::is_venue_symbol`) are requested; anything the venue
//!   returns for a symbol that was not asked for is dropped.
//! - Redirects are never followed and credentials are sensitive headers, never in `Debug`.
use crate::BrokerError;
use chrono::{DateTime, FixedOffset, NaiveDate, Utc};
use domain::time::Clock;
use market::source::{
    CalendarDay, MarketBar, MarketDataSource, MarketQuote, MarketTrade, RunSource, SourceError,
    SourceFuture, VenueClock,
};
use market::universe::is_venue_symbol;
use reqwest::{header, StatusCode};
use rust_decimal::Decimal;
use serde::de::{DeserializeOwned, Deserializer};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use url::Url;

pub const DATA_HOST: &str = "data.alpaca.markets";
pub const PAPER_TRADING_HOST: &str = "paper-api.alpaca.markets";
pub const LIVE_TRADING_HOST: &str = "api.alpaca.markets";
const READ_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_PAGES: usize = 100;
const MAX_SYMBOLS_PER_REQUEST: usize = 100;

/// Which Alpaca account's credentials (and trading host) this client reads with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlpacaDataVenue {
    Paper,
    Live,
}

/// Where a venue's credentials are read from: env var naming a file, and its default path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CredentialFiles {
    pub key_id_env: &'static str,
    pub key_id_default: &'static str,
    pub secret_env: &'static str,
    pub secret_default: &'static str,
}

impl AlpacaDataVenue {
    pub fn trading_host(self) -> &'static str {
        match self {
            Self::Paper => PAPER_TRADING_HOST,
            Self::Live => LIVE_TRADING_HOST,
        }
    }

    pub fn default_trading_url(self) -> String {
        format!("https://{}", self.trading_host())
    }

    /// Paper and live data credentials never share a file.
    pub fn credential_files(self) -> CredentialFiles {
        match self {
            Self::Paper => CredentialFiles {
                key_id_env: "DESK_ALPACA_DATA_PAPER_KEY_ID_FILE",
                key_id_default: "/run/secrets/alpaca_paper_data_key_id",
                secret_env: "DESK_ALPACA_DATA_PAPER_SECRET_FILE",
                secret_default: "/run/secrets/alpaca_paper_data_secret",
            },
            Self::Live => CredentialFiles {
                key_id_env: "DESK_ALPACA_DATA_LIVE_KEY_ID_FILE",
                key_id_default: "/run/secrets/alpaca_live_data_key_id",
                secret_env: "DESK_ALPACA_DATA_LIVE_SECRET_FILE",
                secret_default: "/run/secrets/alpaca_live_data_secret",
            },
        }
    }
}

/// `iex` is free; `sip` needs a subscription.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataFeed {
    Iex,
    Sip,
}

impl DataFeed {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Iex => "iex",
            Self::Sip => "sip",
        }
    }
}

#[derive(Clone)]
pub struct AlpacaDataConfig {
    pub venue: AlpacaDataVenue,
    pub data_url: String,
    pub trading_url: String,
    pub key_id: String,
    pub secret: String,
    pub feed: DataFeed,
    /// Page size for bars and news.
    pub page_limit: u32,
    /// Allows plain-http loopback hosts (mock servers). Real Alpaca hosts are still checked
    /// against the venue: Paper never reaches the live trading host, and vice versa.
    pub allow_loopback_for_tests: bool,
}

impl AlpacaDataConfig {
    pub fn new(venue: AlpacaDataVenue, key_id: String, secret: String) -> Self {
        Self {
            venue,
            data_url: format!("https://{DATA_HOST}"),
            trading_url: venue.default_trading_url(),
            key_id,
            secret,
            feed: DataFeed::Iex,
            // Alpaca allows up to 10,000 per page; a full backfilled session for a few symbols
            // fits in a handful of pages (R3-12).
            page_limit: 1_000,
            allow_loopback_for_tests: false,
        }
    }
}

/// Never prints credentials.
impl std::fmt::Debug for AlpacaDataConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AlpacaDataConfig")
            .field("venue", &self.venue)
            .field("data_url", &self.data_url)
            .field("trading_url", &self.trading_url)
            .field("feed", &self.feed)
            .finish_non_exhaustive()
    }
}

fn is_alpaca_host(host: &str) -> bool {
    host == "alpaca.markets" || host.ends_with(".alpaca.markets")
}

fn checked_url(raw: &str, expected_host: &str, test: bool) -> Result<Url, BrokerError> {
    // The raw url is never echoed: it may carry credentials.
    let refuse = |why: &str| BrokerError::Scope(format!("refusing Alpaca data url: {why}"));
    let url = Url::parse(raw).map_err(|_| refuse("not a url"))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(refuse("credentials in the url"));
    }
    let host = url
        .host_str()
        .ok_or_else(|| refuse("no host"))?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if is_alpaca_host(&host) {
        if host != expected_host {
            return Err(refuse(&format!("expected {expected_host}")));
        }
        if url.scheme() != "https" || url.port().is_some() {
            return Err(refuse("TLS on the default port is required"));
        }
        return Ok(url);
    }
    let loopback = matches!(host.as_str(), "127.0.0.1" | "localhost" | "[::1]" | "::1");
    if test && loopback && matches!(url.scheme(), "http" | "https") {
        return Ok(url);
    }
    Err(refuse(&format!("only {expected_host} is allowed")))
}

/// The shared GET-only HTTP side of the data and news clients.
pub(crate) struct DataHttp {
    pub(crate) cfg: AlpacaDataConfig,
    pub(crate) data: Url,
    pub(crate) trading: Url,
    http: reqwest::Client,
    pub(crate) clock: Arc<dyn Clock>,
    /// Per path, until when a refusal for a feed the subscription does not cover is not asked again.
    refused_until: Mutex<std::collections::HashMap<String, DateTime<Utc>>>,
}

/// How long a feed the subscription does not cover is left alone after the venue refused it.
const FEED_REFUSAL_BACKOFF_SECS: i64 = 60;
/// The refusal of a feed the subscription does not cover (R-E 7). Not a credential failure.
pub const FEED_NOT_COVERED: &str = "subscription does not cover feed";

impl DataHttp {
    pub(crate) fn new(cfg: AlpacaDataConfig, clock: Arc<dyn Clock>) -> Result<Self, BrokerError> {
        let test = cfg.allow_loopback_for_tests;
        let data = checked_url(&cfg.data_url, DATA_HOST, test)?;
        let trading = checked_url(&cfg.trading_url, cfg.venue.trading_host(), test)?;
        if cfg.key_id.trim().is_empty() || cfg.secret.trim().is_empty() {
            return Err(BrokerError::Scope(
                "Alpaca data credentials are blank".into(),
            ));
        }
        if cfg.page_limit == 0 || cfg.page_limit > 10_000 {
            return Err(BrokerError::Scope("page_limit must be 1-10000".into()));
        }
        let mut headers = header::HeaderMap::new();
        for (name, value) in [
            ("apca-api-key-id", &cfg.key_id),
            ("apca-api-secret-key", &cfg.secret),
        ] {
            let mut value = header::HeaderValue::from_str(value)
                .map_err(|_| BrokerError::Scope("credential is not a valid header".into()))?;
            value.set_sensitive(true);
            headers.insert(name, value);
        }
        let mut http = reqwest::Client::builder()
            .default_headers(headers)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(READ_TIMEOUT);
        if test {
            http = http.no_proxy();
        }
        let http = http
            .build()
            .map_err(|e| BrokerError::Unsupported(format!("http client: {e}")))?;
        Ok(Self {
            cfg,
            data,
            trading,
            http,
            clock,
            refused_until: Mutex::new(Default::default()),
        })
    }

    pub(crate) async fn get<T: DeserializeOwned>(
        &self,
        base: &Url,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<T, BrokerError> {
        let refusal = || BrokerError::Rejected {
            code: "feed_not_covered".into(),
            message: FEED_NOT_COVERED.into(),
        };
        let now = self.clock.now();
        if self
            .refused_until
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(path)
            .is_some_and(|t| now < *t)
        {
            return Err(refusal());
        }
        let mut url = base
            .join(path)
            .map_err(|e| BrokerError::Unsupported(format!("url: {e}")))?;
        url.query_pairs_mut()
            .extend_pairs(query.iter().map(|(k, v)| (*k, v.as_str())));
        let response =
            self.http.get(url).send().await.map_err(|e| {
                BrokerError::RetryableRead(format!("GET {path}: {}", e.without_url()))
            })?;
        let status = response.status();
        let retry_after_ms = throttle_ms(response.headers(), self.clock.now());
        let body = response.text().await.map_err(|e| {
            BrokerError::RetryableRead(format!("GET {path} body: {}", e.without_url()))
        })?;
        match status {
            s if s.is_success() => {}
            StatusCode::UNAUTHORIZED => return Err(BrokerError::AuthExpired),
            StatusCode::FORBIDDEN => {
                // R-E 7: Alpaca answers 403 both for bad credentials (code 40110000 or a bare
                // "forbidden") and for a feed the subscription does not cover.
                let message = serde_json::from_str::<serde_json::Value>(&body).unwrap_or_default();
                let code = message["code"].to_string();
                let text = message["message"]
                    .as_str()
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if code.starts_with("401") || matches!(text.trim(), "forbidden" | "forbidden.") {
                    return Err(BrokerError::AuthExpired);
                }
                self.refused_until
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(
                        path.to_string(),
                        now + chrono::Duration::seconds(FEED_REFUSAL_BACKOFF_SECS),
                    );
                return Err(refusal());
            }
            StatusCode::TOO_MANY_REQUESTS => return Err(BrokerError::Throttled { retry_after_ms }),
            s if s.is_server_error() => {
                return Err(BrokerError::RetryableRead(format!("GET {path}: {s}")))
            }
            s => {
                return Err(BrokerError::Rejected {
                    code: s.as_u16().to_string(),
                    message: format!("GET {path}"),
                })
            }
        }
        if let Some((_, asked)) = query.iter().find(|(k, _)| *k == "feed") {
            check_feed(path, asked, &body)?;
        }
        serde_json::from_str(&quote_numbers(&body))
            .map_err(|e| BrokerError::SchemaDrift(format!("GET {path}: {e}")))
    }
}

/// B1 (§3A, 3C): a reply that names a feed other than the one requested is out of scope, never
/// data. A reply that names no feed is taken as the feed requested.
fn check_feed(path: &str, asked: &str, body: &str) -> Result<(), BrokerError> {
    #[derive(Deserialize)]
    struct FeedTag {
        feed: Option<serde_json::Value>,
    }
    let named = serde_json::from_str::<FeedTag>(body)
        .ok()
        .and_then(|t| t.feed);
    match named {
        Some(serde_json::Value::String(f)) if f == asked => Ok(()),
        None => Ok(()),
        Some(other) => Err(BrokerError::Scope(format!(
            "GET {path}: reply names feed {other} but feed {asked:?} was requested"
        ))),
    }
}

/// How long a throttled read waits: `Retry-After` (seconds) when sent, else until Alpaca's
/// `X-RateLimit-Reset` (Unix seconds) at `now`, else one second (R3-12).
pub fn throttle_ms(headers: &reqwest::header::HeaderMap, now: DateTime<Utc>) -> u64 {
    let number = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<i64>().ok())
    };
    if let Some(s) = number(header::RETRY_AFTER.as_str()) {
        return u64::try_from(s.max(0))
            .unwrap_or(0)
            .saturating_mul(1_000)
            .max(1_000);
    }
    match number("x-ratelimit-reset") {
        Some(reset) => {
            let ms = reset.saturating_mul(1_000) - now.timestamp_millis();
            u64::try_from(ms).unwrap_or(0).max(1_000)
        }
        None => 1_000,
    }
}

/// Rewrites every JSON numeric literal outside a string as a JSON string with the same text, so
/// prices are parsed as Decimal from their digits and never through `f64`. Anything that is not
/// valid JSON stays invalid and fails to parse afterwards.
pub fn quote_numbers(body: &str) -> String {
    let mut out = String::with_capacity(body.len() + 64);
    let mut chars = body.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            match c {
                '\\' => {
                    if let Some(next) = chars.next() {
                        out.push(next);
                    }
                }
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => {
                in_string = true;
                out.push(c);
            }
            '-' | '0'..='9' => {
                out.push('"');
                out.push(c);
                while let Some(&n) = chars.peek() {
                    if n.is_ascii_digit() || matches!(n, '.' | 'e' | 'E' | '+' | '-') {
                        out.push(n);
                        chars.next();
                    } else {
                        break;
                    }
                }
                out.push('"');
            }
            _ => out.push(c),
        }
    }
    out
}

pub(crate) fn parse_decimal(text: &str) -> Result<Decimal, String> {
    let parsed = if text.contains(['e', 'E']) {
        Decimal::from_scientific(text)
    } else {
        Decimal::from_str(text)
    };
    parsed.map_err(|_| format!("not a decimal: {text:?}"))
}

pub(crate) fn decimal<'de, D: Deserializer<'de>>(d: D) -> Result<Decimal, D::Error> {
    let text = String::deserialize(d)?;
    parse_decimal(&text).map_err(serde::de::Error::custom)
}

pub(crate) fn opt_decimal<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Decimal>, D::Error> {
    Option::<String>::deserialize(d)?
        .map(|t| parse_decimal(&t).map_err(serde::de::Error::custom))
        .transpose()
}

fn opt_i64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    Option::<String>::deserialize(d)?
        .map(|t| t.parse::<i64>().map_err(serde::de::Error::custom))
        .transpose()
}

pub(crate) fn rfc3339_seconds(t: DateTime<Utc>) -> String {
    t.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

#[derive(Deserialize)]
struct RawQuote {
    t: DateTime<Utc>,
    #[serde(deserialize_with = "decimal")]
    bp: Decimal,
    #[serde(deserialize_with = "decimal")]
    ap: Decimal,
    #[serde(rename = "bs", deserialize_with = "decimal")]
    bid_size: Decimal,
    #[serde(rename = "as", deserialize_with = "decimal")]
    ask_size: Decimal,
    /// The venue's quote condition codes (`c`), kept as sent.
    #[serde(default)]
    c: Option<Vec<String>>,
}

/// The condition codes the venue put on one quote (R-E 9). `market::MarketQuote` has no field
/// for them, so they travel beside it, keyed by the quote's symbol and venue time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuoteConditions {
    pub symbol: String,
    pub venue_ts: DateTime<Utc>,
    pub codes: Vec<String>,
}

#[derive(Deserialize)]
struct RawTrade {
    t: DateTime<Utc>,
    #[serde(deserialize_with = "decimal")]
    p: Decimal,
    #[serde(deserialize_with = "decimal")]
    s: Decimal,
}

#[derive(Deserialize)]
struct RawBar {
    t: DateTime<Utc>,
    #[serde(deserialize_with = "decimal")]
    o: Decimal,
    #[serde(deserialize_with = "decimal")]
    h: Decimal,
    #[serde(deserialize_with = "decimal")]
    l: Decimal,
    #[serde(deserialize_with = "decimal")]
    c: Decimal,
    #[serde(deserialize_with = "decimal")]
    v: Decimal,
    #[serde(default, deserialize_with = "opt_i64")]
    n: Option<i64>,
    #[serde(default, deserialize_with = "opt_decimal")]
    vw: Option<Decimal>,
}

#[derive(Deserialize)]
struct LatestQuotes {
    quotes: BTreeMap<String, RawQuote>,
}

#[derive(Deserialize)]
struct LatestTrades {
    trades: BTreeMap<String, RawTrade>,
}

#[derive(Deserialize)]
struct BarsPage {
    #[serde(default)]
    bars: Option<BTreeMap<String, Vec<RawBar>>>,
    #[serde(default)]
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
struct RawClock {
    timestamp: DateTime<FixedOffset>,
    is_open: bool,
    next_open: DateTime<FixedOffset>,
    next_close: DateTime<FixedOffset>,
}

#[derive(Deserialize)]
struct RawCalendarDay {
    date: NaiveDate,
    open: String,
    close: String,
}

/// Venue symbols only, de-duplicated and sorted; at most 100 per request.
pub(crate) fn request_symbols(symbols: &[String]) -> Result<Vec<String>, BrokerError> {
    let set: BTreeSet<&String> = symbols.iter().collect();
    if let Some(bad) = set.iter().find(|s| !is_venue_symbol(s)) {
        return Err(BrokerError::Scope(format!(
            "{bad:?} is not a venue symbol; Market runs use real symbols only"
        )));
    }
    if set.len() > MAX_SYMBOLS_PER_REQUEST {
        return Err(BrokerError::Scope(format!(
            "at most {MAX_SYMBOLS_PER_REQUEST} symbols per request"
        )));
    }
    Ok(set.into_iter().cloned().collect())
}

pub(crate) fn to_source_error(e: BrokerError) -> SourceError {
    match e {
        BrokerError::AuthExpired => SourceError::Auth,
        BrokerError::Throttled { retry_after_ms } => SourceError::Throttled { retry_after_ms },
        BrokerError::RetryableRead(m) | BrokerError::UnknownWrite(m) => SourceError::Unavailable(m),
        BrokerError::Rejected { code, .. } if code == "feed_not_covered" => {
            SourceError::Refused(FEED_NOT_COVERED.into())
        }
        BrokerError::Rejected { code, message } => {
            SourceError::Refused(format!("{code} {message}"))
        }
        // Order rejections never come from a data read; treated like any other refusal.
        BrokerError::InsufficientQty { message } | BrokerError::WashTrade { message } => {
            SourceError::Refused(message)
        }
        BrokerError::SchemaDrift(m) => SourceError::Schema(m),
        BrokerError::Scope(m) => SourceError::SymbolNotAllowed(m),
        BrokerError::Unsupported(m) => SourceError::Unsupported(m),
    }
}

pub struct AlpacaDataClient {
    pub(crate) http: DataHttp,
    /// The condition codes of the newest quote read per symbol (R-E 9).
    quote_conditions: Mutex<BTreeMap<String, QuoteConditions>>,
}

impl std::fmt::Debug for AlpacaDataClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AlpacaDataClient")
            .field("cfg", &self.http.cfg)
            .finish_non_exhaustive()
    }
}

impl AlpacaDataClient {
    /// `clock` stamps `received_at` (the wall clock in production).
    pub fn new(cfg: AlpacaDataConfig, clock: Arc<dyn Clock>) -> Result<Self, BrokerError> {
        Ok(Self {
            http: DataHttp::new(cfg, clock)?,
            quote_conditions: Mutex::new(BTreeMap::new()),
        })
    }

    /// The condition codes of the newest quote [`Self::latest_quotes`] returned for each symbol
    /// (R-E 9), for the caller that decides whether a quote is executable. A quote without
    /// codes is listed with none.
    pub fn quote_conditions(&self) -> Vec<QuoteConditions> {
        let held = self
            .quote_conditions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        held.values().cloned().collect()
    }

    pub fn venue(&self) -> AlpacaDataVenue {
        self.http.cfg.venue
    }

    fn feed(&self) -> String {
        self.http.cfg.feed.as_str().to_string()
    }

    pub async fn latest_quotes(&self, symbols: &[String]) -> Result<Vec<MarketQuote>, BrokerError> {
        let wanted = request_symbols(symbols)?;
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        let page: LatestQuotes = self
            .http
            .get(
                &self.http.data,
                "/v2/stocks/quotes/latest",
                &[("symbols", wanted.join(",")), ("feed", self.feed())],
            )
            .await?;
        let received_at = self.http.clock.now();
        {
            let mut held = self
                .quote_conditions
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for (symbol, q) in page.quotes.iter().filter(|(s, _)| wanted.contains(*s)) {
                let read = QuoteConditions {
                    symbol: symbol.clone(),
                    venue_ts: q.t,
                    codes: q.c.clone().unwrap_or_default(),
                };
                held.insert(symbol.clone(), read);
            }
        }
        Ok(page
            .quotes
            .into_iter()
            .filter(|(s, _)| wanted.contains(s))
            .map(|(symbol, q)| MarketQuote {
                symbol,
                bid: q.bp,
                ask: q.ap,
                bid_size: q.bid_size,
                ask_size: q.ask_size,
                venue_ts: q.t,
                received_at,
                feed: self.feed(),
            })
            .collect())
    }

    pub async fn latest_trades(&self, symbols: &[String]) -> Result<Vec<MarketTrade>, BrokerError> {
        let wanted = request_symbols(symbols)?;
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        let page: LatestTrades = self
            .http
            .get(
                &self.http.data,
                "/v2/stocks/trades/latest",
                &[("symbols", wanted.join(",")), ("feed", self.feed())],
            )
            .await?;
        let received_at = self.http.clock.now();
        Ok(page
            .trades
            .into_iter()
            .filter(|(s, _)| wanted.contains(s))
            .map(|(symbol, t)| MarketTrade {
                symbol,
                price: t.p,
                size: t.s,
                venue_ts: t.t,
                received_at,
                feed: self.feed(),
            })
            .collect())
    }

    /// One-minute bars, all pages (raw, unadjusted prices).
    pub async fn bars(
        &self,
        symbols: &[String],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<MarketBar>, BrokerError> {
        let wanted = request_symbols(symbols)?;
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut query = vec![
                ("symbols", wanted.join(",")),
                ("timeframe", "1Min".to_string()),
                ("start", rfc3339_seconds(start)),
                ("end", rfc3339_seconds(end)),
                ("limit", self.http.cfg.page_limit.to_string()),
                ("adjustment", "raw".to_string()),
                ("feed", self.feed()),
            ];
            if let Some(t) = &token {
                query.push(("page_token", t.clone()));
            }
            let page: BarsPage = self
                .http
                .get(&self.http.data, "/v2/stocks/bars", &query)
                .await?;
            let received_at = self.http.clock.now();
            for (symbol, bars) in page.bars.unwrap_or_default() {
                if !wanted.contains(&symbol) {
                    continue;
                }
                out.extend(bars.into_iter().map(|b| MarketBar {
                    symbol: symbol.clone(),
                    start: b.t,
                    open: b.o,
                    high: b.h,
                    low: b.l,
                    close: b.c,
                    volume: b.v,
                    trade_count: b.n,
                    vwap: b.vw,
                    received_at,
                    feed: self.feed(),
                }));
            }
            match page.next_page_token.filter(|t| !t.is_empty()) {
                Some(t) => token = Some(t),
                None => return Ok(out),
            }
        }
        Err(BrokerError::SchemaDrift(format!(
            "bars did not end within {MAX_PAGES} pages"
        )))
    }

    /// `/v2/clock` on the venue's trading host (GET).
    pub async fn clock(&self) -> Result<VenueClock, BrokerError> {
        let c: RawClock = self.http.get(&self.http.trading, "/v2/clock", &[]).await?;
        Ok(VenueClock {
            timestamp: c.timestamp,
            is_open: c.is_open,
            next_open: c.next_open,
            next_close: c.next_close,
        })
    }

    /// `/v2/calendar` on the venue's trading host (GET).
    pub async fn calendar(
        &self,
        from: NaiveDate,
        to: NaiveDate,
    ) -> Result<Vec<CalendarDay>, BrokerError> {
        let days: Vec<RawCalendarDay> = self
            .http
            .get(
                &self.http.trading,
                "/v2/calendar",
                &[("start", from.to_string()), ("end", to.to_string())],
            )
            .await?;
        Ok(days
            .into_iter()
            .map(|d| CalendarDay {
                date: d.date,
                open: d.open,
                close: d.close,
            })
            .collect())
    }
}

impl MarketDataSource for AlpacaDataClient {
    fn run_source(&self) -> RunSource {
        RunSource::Market
    }

    fn latest_quotes<'a>(&'a self, symbols: &'a [String]) -> SourceFuture<'a, Vec<MarketQuote>> {
        Box::pin(async move {
            AlpacaDataClient::latest_quotes(self, symbols)
                .await
                .map_err(to_source_error)
        })
    }

    fn latest_trades<'a>(&'a self, symbols: &'a [String]) -> SourceFuture<'a, Vec<MarketTrade>> {
        Box::pin(async move {
            AlpacaDataClient::latest_trades(self, symbols)
                .await
                .map_err(to_source_error)
        })
    }

    fn bars<'a>(
        &'a self,
        symbols: &'a [String],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> SourceFuture<'a, Vec<MarketBar>> {
        Box::pin(async move {
            AlpacaDataClient::bars(self, symbols, start, end)
                .await
                .map_err(to_source_error)
        })
    }

    fn clock(&self) -> SourceFuture<'_, VenueClock> {
        Box::pin(async move { AlpacaDataClient::clock(self).await.map_err(to_source_error) })
    }

    fn calendar(&self, from: NaiveDate, to: NaiveDate) -> SourceFuture<'_, Vec<CalendarDay>> {
        Box::pin(async move {
            AlpacaDataClient::calendar(self, from, to)
                .await
                .map_err(to_source_error)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_throttled_read_waits_for_retry_after_or_the_rate_limit_reset() {
        use reqwest::header::{HeaderMap, HeaderValue};
        let now: DateTime<Utc> = "2026-12-01T15:00:00Z".parse().unwrap();
        let mut h = HeaderMap::new();
        assert_eq!(throttle_ms(&h, now), 1_000);
        h.insert("x-ratelimit-reset", HeaderValue::from(now.timestamp() + 42));
        assert_eq!(throttle_ms(&h, now), 42_000);
        h.insert(header::RETRY_AFTER, HeaderValue::from(7));
        assert_eq!(throttle_ms(&h, now), 7_000, "Retry-After wins when sent");
        let mut past = HeaderMap::new();
        past.insert("x-ratelimit-reset", HeaderValue::from(now.timestamp() - 5));
        assert_eq!(throttle_ms(&past, now), 1_000);
    }

    #[test]
    fn numbers_are_quoted_outside_strings_only() {
        let body = r#"{"a":189.37,"b":-0.1,"c":"x 1.5 \"2\"","d":[1e3,0],"e":true,"f":null}"#;
        assert_eq!(
            quote_numbers(body),
            r#"{"a":"189.37","b":"-0.1","c":"x 1.5 \"2\"","d":["1e3","0"],"e":true,"f":null}"#
        );
    }

    #[test]
    fn decimals_round_trip_exactly() {
        for (text, want) in [
            ("189.37", "189.37"),
            ("0.1", "0.1"),
            ("1234.5678", "1234.5678"),
            ("100", "100"),
            ("1e3", "1000"),
            ("0.30000000000000004", "0.30000000000000004"),
        ] {
            assert_eq!(parse_decimal(text).unwrap().to_string(), want, "{text}");
        }
    }
}
