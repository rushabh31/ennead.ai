//! Owner: task C. Alpaca paper (REST v2 + trade_updates stream).
//!
//! Built from Alpaca's public documentation and tested against mocks only. Unverified assumptions:
//! a FILL activity carries `cum_qty` and a trade update's order carries `filled_qty`, both the
//! order's filled quantity after the execution (an execution's key on both channels is
//! `<venue order id>:<that quantity>`, see [`execution_key`]); a FEE activity charges
//! `-net_amount`, names its execution, if at all, in `execution_id`, and has an `id` stamped
//! with its `date` (`YYYYMMDD000000000::<unique>`); a second order under a client order id the
//! venue holds is refused with "client_order_id must be unique"; a 403 names its reason in
//! `message`. A FILL activity or streamed fill that is not whole shares is skipped (logged). A
//! whole-share FILL activity that cannot be keyed or read is listed in `FillPage::unreadable`
//! with its order's owner; it never fails the rest of the page.
//! - Cancel 2xx means the venue took the request; the order ends on its `canceled` report.
//!
//! - Paper by default: the paper adapter refuses the live host. The live adapter (`new_live`, live
//!   access only) refuses the paper host and takes only live-tagged credentials. Redirects are
//!   never followed. Alpaca live has never been exercised against the real service.
//! - A write is sent once. Anything that does not prove acceptance or refusal is `Unknown`.
//! - A replacement is a new venue order; it is reported under the original client order id by
//!   following the `replaces` / `replaced_by` chain.
//! - `list_fills` cursors are activity ids (an RFC 3339 time is used as `after`). `next_cursor` is
//!   `Some` whenever the page returned anything.
//! - Fee activities have their own history: the whole of it comes with the first page of a fill
//!   listing (no cursor, or a time) and with `reconcile`.
//! - Desk symbols are translated through `symbol_map` on the way out. On the way back a report
//!   keeps the desk symbol of the order's intent when this process sent the order (the client
//!   order id is remembered); a venue symbol that a plain desk ticker was traded under in this
//!   process is never renamed; any other mapped venue symbol is renamed to its desk symbol. A
//!   map whose venue symbol is another entry's desk symbol, or shared, is refused. After a
//!   restart a venue symbol the map also covers is ambiguous on the way back, so a position also
//!   carries the venue's own symbol (`BrokerPosition::venue_symbol`, never renamed) and the
//!   venue comparison goes forward from each desk instrument to it (R-A 2).
//! - Observed on the real Alpaca paper run (2026-12-01): a sell stop on a symbol whose buy limit
//!   is still working is refused with 403 "potential wash trade detected" (a business rejection,
//!   code `wash_trade`); partial executions arrive one by one at their own prices.
//! - A trade update's `price`/`qty` may be the order's cumulative average and quantity: the
//!   execution's own are derived from the change in `filled_qty` and `filled_avg_price`.
pub use crate::host_policy::{HostPolicy, LiveEndpoints};
use crate::{
    capabilities_for, AccountSnapshot, BrokerAdapter, BrokerError, BrokerEvent,
    BrokerFeeCorrection, BrokerFill, BrokerOrder, BrokerPosition, CancelRequest, Capabilities,
    CapabilityQuery, CommandOutcome, FillPage, OrderLookup, OrderPreview, OrderRequest,
    ReconcileSnapshot, ReplaceRequest, SimOrderRole, UnreadableFill,
};
use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use domain::digest::{canonical_digest, sha256_hex};
use domain::enums::GatewayKind;
use execution::Side;
use futures::stream::{BoxStream, StreamExt};
use futures::SinkExt;
use reqwest::{header, Method, StatusCode};
use rust_decimal::Decimal;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_stream::wrappers::UnboundedReceiverStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use url::Url;

/// The rejection code of an order Alpaca refused as a potential wash trade: a business
/// rejection, never an expired session and never retried.
pub const WASH_TRADE: &str = "wash_trade";

/// The rejection code of a live buy refused because the desk symbol is mapped to another venue
/// ticker (nothing was sent).
pub const LIVE_SYMBOL_NOT_IDENTITY: &str = "live_symbol_not_identity";

pub(crate) const PAPER_HOST: &str = "paper-api.alpaca.markets";
pub(crate) const LIVE_HOST: &str = "api.alpaca.markets";
const READ_TIMEOUT: Duration = Duration::from_secs(10);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const PING_EVERY: Duration = Duration::from_secs(20);
const IDLE_LIMIT: Duration = Duration::from_secs(60);
const PAGE_SIZE: usize = 100;
const MAX_PAGES: usize = 1000;
const MAX_REPLACEMENTS: usize = 50;
/// Alpaca's largest `limit` on the order list.
const OPEN_ORDERS_PAGE: usize = 500;
/// Execution keys a stream remembers to skip in its backfill; the oldest are forgotten first.
const MAX_REMEMBERED: usize = 10_000;

#[derive(Clone)]
pub struct AlpacaConfig {
    pub base_url: String,
    pub stream_url: String,
    pub key_id: String,
    pub secret: String,
    pub allow_non_paper_host_for_tests: bool,
    /// Desk symbol (instrument id, e.g. `SYN:KITE`) -> venue symbol. A synthetic instrument
    /// without an entry is never sent to the venue.
    pub symbol_map: BTreeMap<String, String>,
}

/// Never prints credentials.
impl std::fmt::Debug for AlpacaConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AlpacaConfig")
            .field("base_url", &self.base_url)
            .field("stream_url", &self.stream_url)
            .finish_non_exhaustive()
    }
}

/// Which Alpaca environment an adapter talks to. Each has its own fixed hosts and its own
/// credentials; neither is ever handed the other's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlpacaVenue {
    Paper,
    Live,
}

impl AlpacaVenue {
    pub fn base_url(self) -> &'static str {
        match self {
            AlpacaVenue::Paper => "https://paper-api.alpaca.markets",
            AlpacaVenue::Live => "https://api.alpaca.markets",
        }
    }

    pub fn stream_url(self) -> &'static str {
        match self {
            AlpacaVenue::Paper => "wss://paper-api.alpaca.markets/stream",
            AlpacaVenue::Live => "wss://api.alpaca.markets/stream",
        }
    }

    pub fn gateway(self) -> GatewayKind {
        match self {
            AlpacaVenue::Paper => GatewayKind::AlpacaPaper,
            AlpacaVenue::Live => GatewayKind::AlpacaLive,
        }
    }
}

/// A key pair tagged with the venue it was issued for. Paper keys never reach the live host and
/// live keys never reach the paper host: the constructors check the tag.
#[derive(Clone)]
pub struct AlpacaCredentials {
    venue: AlpacaVenue,
    key_id: String,
    secret: String,
}

impl AlpacaCredentials {
    pub fn new(venue: AlpacaVenue, key_id: String, secret: String) -> Self {
        Self {
            venue,
            key_id,
            secret,
        }
    }

    pub fn venue(&self) -> AlpacaVenue {
        self.venue
    }

    /// Whether two key pairs share a key id (a paper and a live pair never may).
    pub fn same_key(&self, other: &AlpacaCredentials) -> bool {
        self.key_id == other.key_id
    }
}

/// Never prints credentials.
impl std::fmt::Debug for AlpacaCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AlpacaCredentials")
            .field("venue", &self.venue)
            .finish_non_exhaustive()
    }
}

impl AlpacaConfig {
    /// A paper configuration on the fixed paper hosts. Refuses live credentials.
    pub fn paper(
        credentials: AlpacaCredentials,
        symbol_map: BTreeMap<String, String>,
    ) -> Result<Self, BrokerError> {
        if credentials.venue != AlpacaVenue::Paper {
            return Err(BrokerError::Scope(
                "live Alpaca credentials cannot be used for paper".into(),
            ));
        }
        Ok(Self {
            base_url: AlpacaVenue::Paper.base_url().into(),
            stream_url: AlpacaVenue::Paper.stream_url().into(),
            key_id: credentials.key_id,
            secret: credentials.secret,
            allow_non_paper_host_for_tests: false,
            symbol_map,
        })
    }
}

/// Alpaca live (`https://api.alpaca.markets`). Built only from live credentials. Whether an order
/// may go out is decided before the adapter is called (the live gate); the adapter only makes sure
/// it talks to the live host with live keys. Never exercised against the real service.
#[derive(Clone)]
pub struct AlpacaLiveConfig {
    pub credentials: AlpacaCredentials,
    pub symbol_map: BTreeMap<String, String>,
    pub base_url: String,
    pub stream_url: String,
}

impl AlpacaLiveConfig {
    /// The fixed live hosts.
    pub fn new(credentials: AlpacaCredentials, symbol_map: BTreeMap<String, String>) -> Self {
        Self {
            credentials,
            symbol_map,
            base_url: AlpacaVenue::Live.base_url().into(),
            stream_url: AlpacaVenue::Live.stream_url().into(),
        }
    }

    /// Routes the live arm to the loopback stub a testkit build read from the environment
    /// ([`crate::host_policy::live_endpoints_from_env`], which yields endpoints only with both the
    /// base and stream URLs set to loopback IP literals). A release build can never obtain a
    /// [`LiveEndpoints`], so this changes nothing there. The hosts are checked again by the
    /// sealed [`HostPolicy`] when the adapter is built.
    pub fn with_endpoints(mut self, endpoints: &LiveEndpoints) -> Self {
        if let Some(base) = endpoints.base_url() {
            self.base_url = base.to_owned();
        }
        if let Some(stream) = endpoints.stream_url() {
            self.stream_url = stream.to_owned();
        }
        self
    }
}

/// Never prints credentials.
impl std::fmt::Debug for AlpacaLiveConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AlpacaLiveConfig")
            .field("base_url", &self.base_url)
            .field("stream_url", &self.stream_url)
            .finish_non_exhaustive()
    }
}

/// The Alpaca adapter, paper or live (see [`AlpacaVenue`]). The name predates live access.
pub struct AlpacaPaperAdapter {
    client: Arc<Client>,
}

impl AlpacaPaperAdapter {
    /// Paper. Always rejects the live host; rejects any host other than paper-api.alpaca.markets
    /// unless `allow_non_paper_host_for_tests`.
    pub fn new(cfg: AlpacaConfig) -> Result<Self, BrokerError> {
        let test = cfg.allow_non_paper_host_for_tests;
        let base = checked_url(&cfg.base_url, "https", "http", test)?;
        checked_url(&cfg.stream_url, "wss", "ws", test)?;
        Self::build(cfg, base, AlpacaVenue::Paper, test)
    }

    /// Live. Only live credentials, only the live host (or a loopback mock in tests); the paper
    /// host is always refused.
    pub fn new_live(cfg: AlpacaLiveConfig) -> Result<Self, BrokerError> {
        if cfg.credentials.venue != AlpacaVenue::Live {
            return Err(BrokerError::Scope(
                "paper Alpaca credentials cannot be used live".into(),
            ));
        }
        // Sealed (decision D1): a release build can reach only the live host, a testkit build
        // only a loopback stub. The choice is the build's, never a runtime field.
        let policy = HostPolicy::for_build();
        let test = policy.allows_loopback();
        let base = policy.check_live_url(&cfg.base_url, "https", "http")?;
        policy.check_live_url(&cfg.stream_url, "wss", "ws")?;
        let inner = AlpacaConfig {
            base_url: cfg.base_url,
            stream_url: cfg.stream_url,
            key_id: cfg.credentials.key_id,
            secret: cfg.credentials.secret,
            allow_non_paper_host_for_tests: false,
            symbol_map: cfg.symbol_map,
        };
        Self::build(inner, base, AlpacaVenue::Live, test)
    }

    /// Paper or live.
    pub fn venue(&self) -> AlpacaVenue {
        self.client.venue
    }

    fn build(
        cfg: AlpacaConfig,
        base: Url,
        venue: AlpacaVenue,
        test: bool,
    ) -> Result<Self, BrokerError> {
        let mut venue_symbols = HashSet::new();
        if let Some(shared) = cfg
            .symbol_map
            .values()
            .find(|v| !venue_symbols.insert(v.as_str()))
        {
            // Venue reports could not be translated back.
            return Err(BrokerError::Scope(format!(
                "two desk symbols map to {shared:?}"
            )));
        }
        // R-A 2: a venue symbol that is itself another entry's desk symbol is ambiguous (a
        // report under it could be either instrument's).
        if let Some((desk, venue)) = cfg
            .symbol_map
            .iter()
            .find(|(desk, venue)| desk != venue && cfg.symbol_map.contains_key(venue.as_str()))
        {
            return Err(BrokerError::Scope(format!(
                "{desk:?} maps to {venue:?}, which is also a desk symbol"
            )));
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
            .redirect(reqwest::redirect::Policy::none());
        if test {
            http = http.no_proxy();
        }
        let http = http
            .build()
            .map_err(|e| BrokerError::Unsupported(format!("http client: {e}")))?;
        Ok(Self {
            client: Arc::new(Client {
                cfg,
                base,
                venue,
                http,
                roots: Mutex::new(HashMap::new()),
                intents: Mutex::new(HashMap::new()),
                plain: Mutex::new(HashSet::new()),
                progress: Mutex::new(HashMap::new()),
                no_shorting: Mutex::new(None),
            }),
        })
    }
}

fn checked_url(raw: &str, tls: &str, plain: &str, test: bool) -> Result<Url, BrokerError> {
    let refuse = |why: &str| BrokerError::Scope(format!("refusing Alpaca url {raw:?}: {why}"));
    let url = Url::parse(raw).map_err(|_| refuse("not a url"))?;
    let host = url
        .host_str()
        .ok_or_else(|| refuse("no host"))?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host == LIVE_HOST || host.ends_with(&format!(".{LIVE_HOST}")) {
        return Err(refuse("live trading is disabled"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(refuse("credentials in the url"));
    }
    // Tests may use a loopback mock, and nothing else but the paper host.
    let loopback = matches!(host.as_str(), "127.0.0.1" | "localhost" | "[::1]" | "::1");
    if test && loopback && (url.scheme() == tls || url.scheme() == plain) {
        return Ok(url);
    }
    if url.scheme() != tls {
        return Err(refuse("TLS is required"));
    }
    if host != PAPER_HOST || url.port().is_some() {
        return Err(refuse("only the paper host is allowed"));
    }
    Ok(url)
}

struct Client {
    cfg: AlpacaConfig,
    base: Url,
    venue: AlpacaVenue,
    http: reqwest::Client,
    /// Venue order id -> original client order id.
    roots: Mutex<HashMap<String, String>>,
    /// Original client order id -> the desk symbol this process sent the order for.
    intents: Mutex<HashMap<String, String>>,
    /// Venue symbols a plain desk ticker was traded under in this process: never renamed.
    plain: Mutex<HashSet<String>>,
    /// Venue order id -> (filled quantity, average fill price) after the last streamed fill.
    progress: Mutex<HashMap<String, (i64, Decimal)>>,
    /// `no_shorting` of the account configuration and when it was read (paper only).
    no_shorting: Mutex<Option<(bool, std::time::Instant)>>,
}

#[derive(Debug, Deserialize)]
struct Order {
    id: String,
    client_order_id: String,
    status: String,
    qty: Option<String>,
    #[serde(default)]
    filled_qty: Option<String>,
    #[serde(default)]
    filled_avg_price: Option<String>,
    side: Option<String>,
    #[serde(default)]
    symbol: Option<String>,
    #[serde(default)]
    replaced_by: Option<String>,
    #[serde(default)]
    replaces: Option<String>,
    #[serde(default)]
    submitted_at: Option<DateTime<Utc>>,
    #[serde(default)]
    stop_price: Option<String>,
    #[serde(default)]
    limit_price: Option<String>,
}

/// A FILL activity. Read leniently: one activity the desk cannot use (a fractional or notional
/// trade, an unknown shape) is skipped, never a reason to fail the page.
#[derive(Deserialize)]
struct Activity {
    id: String,
    #[serde(default)]
    order_id: Option<String>,
    #[serde(default)]
    side: Option<String>,
    #[serde(default)]
    qty: Option<String>,
    #[serde(default)]
    price: Option<String>,
    /// The order's filled quantity after this execution.
    #[serde(default)]
    cum_qty: Option<String>,
    #[serde(default)]
    symbol: Option<String>,
    #[serde(default)]
    transaction_time: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
struct FeeActivity {
    id: String,
    net_amount: Decimal,
    #[serde(default)]
    execution_id: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    date: Option<NaiveDate>,
    #[serde(default)]
    symbol: Option<String>,
    /// Not documented for non-trade activities; read when the venue sends it.
    #[serde(default)]
    transaction_time: Option<DateTime<Utc>>,
}

impl FeeActivity {
    /// Desk books date a fee from the id stamp. When the venue's own date disagrees, the id is
    /// marked so it reads as undated: the fee is flagged for an operator and not dated by guess.
    fn correction(self) -> BrokerFeeCorrection {
        let mut correction = BrokerFeeCorrection {
            execution_id: self.execution_id.unwrap_or_default(),
            fee: -self.net_amount,
            correction_id: Some(self.id),
            symbol: self.symbol,
            canceled: self.status.as_deref() == Some("canceled"),
            transaction_time: self.transaction_time,
        };
        if let (Some(stamped), Some(date)) = (correction.venue_date(), self.date) {
            if stamped != date {
                tracing::warn!(%stamped, %date, "fee activity dates disagree");
                correction.correction_id = correction
                    .correction_id
                    .map(|id| format!("disputed-date:{id}"));
            }
        }
        correction
    }
}

/// How long a `no_shorting: true` reading of the paper account is reused before it is read again.
pub const NO_SHORTING_TTL: Duration = Duration::from_secs(60);

/// What a read-only look at the account behind a key pair shows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlpacaAccountProbe {
    #[serde(alias = "id")]
    pub account_id: String,
    pub status: String,
    pub currency: String,
}

/// Checks the credentials and host with a single `GET /v2/account`.
pub async fn probe_account(cfg: &AlpacaConfig) -> Result<AlpacaAccountProbe, BrokerError> {
    let adapter = AlpacaPaperAdapter::new(cfg.clone())?;
    adapter.client.read(&["v2", "account"], &[]).await
}

/// What the GO LIVE unlock reads from the live account: its id and cash (Decimal).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlpacaLiveAccount {
    #[serde(alias = "id")]
    pub account_id: String,
    pub status: String,
    pub currency: String,
    pub cash: Decimal,
}

/// A single read-only `GET /v2/account` at the live host, with live credentials.
pub async fn read_live_account(cfg: &AlpacaLiveConfig) -> Result<AlpacaLiveAccount, BrokerError> {
    let adapter = AlpacaPaperAdapter::new_live(cfg.clone())?;
    adapter.client.read(&["v2", "account"], &[]).await
}

/// The part of `GET /v2/account/configurations` the desk relies on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlpacaAccountConfiguration {
    /// True when the venue refuses any sell that would open a short. The desk's oversell guard
    /// counts only its own orders, so a live account must have this on (R1-11).
    #[serde(default)]
    pub no_shorting: bool,
}

/// A single read-only `GET /v2/account/configurations` at the live host, with live credentials.
/// A missing `no_shorting` reads as false (fail closed).
pub async fn read_live_account_configuration(
    cfg: &AlpacaLiveConfig,
) -> Result<AlpacaAccountConfiguration, BrokerError> {
    let adapter = AlpacaPaperAdapter::new_live(cfg.clone())?;
    adapter
        .client
        .read(&["v2", "account", "configurations"], &[])
        .await
}

/// One position of the live account exactly as the venue reports it (`GET /v2/positions`): the
/// venue symbol, never renamed through the symbol map, and the quantity as a Decimal (fractional
/// and short positions included; a short reads negative). Feeds the GO LIVE baseline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlpacaLivePosition {
    pub symbol: String,
    pub qty: Decimal,
}

/// A single read-only `GET /v2/positions` at the live host, with live credentials. The symbols are
/// the venue's own (never renamed through the symbol map) and the quantities are not required to
/// be whole shares, so that nothing in the account is hidden from the GO LIVE baseline. A body
/// that does not read is an error (the unlock is then refused), never an empty list.
pub async fn read_live_positions(
    cfg: &AlpacaLiveConfig,
) -> Result<Vec<AlpacaLivePosition>, BrokerError> {
    let adapter = AlpacaPaperAdapter::new_live(cfg.clone())?;
    adapter.client.read(&["v2", "positions"], &[]).await
}

/// The venue clock (`GET /v2/clock`). Times are the venue's, in UTC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VenueClock {
    pub timestamp: DateTime<Utc>,
    pub is_open: bool,
    pub next_open: DateTime<Utc>,
    pub next_close: DateTime<Utc>,
}

/// A single read-only `GET /v2/clock` at the live host, with live credentials (the venue answers
/// with an Eastern offset; the times are read as the instants they are). A live entry is refused
/// unless this reads `is_open: true`; an unreadable clock refuses (fail closed); exits never wait
/// for it.
pub async fn read_clock(cfg: &AlpacaLiveConfig) -> Result<VenueClock, BrokerError> {
    let adapter = AlpacaPaperAdapter::new_live(cfg.clone())?;
    adapter.client.read(&["v2", "clock"], &[]).await
}

#[derive(Deserialize)]
struct Account {
    cash: Decimal,
    buying_power: Decimal,
}

#[derive(Deserialize)]
struct Position {
    symbol: String,
    qty: String,
}

struct Reply {
    status: StatusCode,
    retry_after_ms: u64,
    body: Vec<u8>,
}

/// A request that got no answer.
struct Failure {
    /// False only when the request provably never left: the connection was never made.
    sent: bool,
    reason: String,
}

impl Failure {
    /// The outcome of a write that got no answer.
    fn outcome(self) -> CommandOutcome {
        if self.sent {
            CommandOutcome::Unknown {
                reason: self.reason,
                response_digest: None,
            }
        } else {
            nothing_sent(BrokerError::RetryableRead(format!(
                "not sent: {}",
                self.reason
            )))
        }
    }
}

/// How long to wait after a throttled request: `Retry-After` (seconds), else Alpaca's
/// `X-RateLimit-Reset` (epoch seconds, read against `now`), else one second.
fn retry_after_ms(headers: &header::HeaderMap, now: DateTime<Utc>) -> u64 {
    let number = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<i64>().ok())
    };
    if let Some(secs) = number(header::RETRY_AFTER.as_str()) {
        return u64::try_from(secs.max(0)).unwrap_or(0).saturating_mul(1000);
    }
    if let Some(reset) = number("x-ratelimit-reset") {
        let wait = (reset * 1000 - now.timestamp_millis()).clamp(0, 60_000);
        return u64::try_from(wait).unwrap_or(0).max(100);
    }
    1000
}

impl Reply {
    /// Alpaca refused a second order with a client order id it already holds.
    fn duplicate(&self) -> bool {
        self.status.is_client_error() && self.message().1.contains("client_order_id must be unique")
    }

    fn digest(&self) -> String {
        format!("sha256:{}", sha256_hex(&self.body))
    }
    fn message(&self) -> (String, String) {
        let body: Value = serde_json::from_slice(&self.body).unwrap_or_default();
        let code = match &body["code"] {
            Value::Null => self.status.as_u16().to_string(),
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        let message = body["message"].as_str().unwrap_or("request failed");
        (code, message.to_string())
    }
    /// The error a failed read reports.
    fn read_error(&self) -> BrokerError {
        let (code, message) = self.message();
        match self.status.as_u16() {
            401 => BrokerError::AuthExpired,
            403 => forbidden(code, message),
            429 => BrokerError::Throttled {
                retry_after_ms: self.retry_after_ms,
            },
            s if s >= 500 || s == 408 => BrokerError::RetryableRead(format!("HTTP {s}")),
            _ => BrokerError::Rejected { code, message },
        }
    }
    /// `Err` is the outcome of a write that was not accepted.
    fn write_result(self) -> Result<Reply, CommandOutcome> {
        if self.status.is_success() {
            return Ok(self);
        }
        let digest = Some(self.digest());
        let status = self.status.as_u16();
        let (_, message) = self.message();
        // A duplicate id means an order with this id exists: only a lookup can settle it.
        let duplicate = message.contains("client_order_id must be unique");
        if self.status.is_client_error() && status != 408 && !duplicate {
            Err(CommandOutcome::Rejected {
                error: self.read_error(),
                response_digest: digest,
            })
        } else {
            Err(CommandOutcome::Unknown {
                reason: format!("HTTP {status}: {message}"),
                response_digest: digest,
            })
        }
    }
}

/// A 403. Alpaca answers 403 for bad credentials and for business refusals alike (buying power,
/// shares held by other orders, pattern day trading, wash trades, short sales, a restricted
/// account). Only a credential refusal expires the session; everything else is a rejection, so
/// that a refused stop opens the uncovered path instead of being retried forever. The messages
/// are from Alpaca's documentation and forums, checked against mocks only.
pub(crate) fn forbidden(code: String, message: String) -> BrokerError {
    let reason = message.to_ascii_lowercase();
    let reason = reason.trim();
    // R-A 8: only Alpaca's authentication code (40110000) or a bare "forbidden" is a credential
    // failure. A 403 whose message merely mentions authorization is a business refusal.
    let credential =
        code.starts_with("401") || (code == "403" && matches!(reason, "forbidden" | "forbidden."));
    if credential {
        return BrokerError::AuthExpired;
    }
    let named = if reason.contains("insufficient buying power") {
        Some("insufficient_buying_power")
    } else if reason.contains("pattern day") || reason.contains("day trad") {
        Some("pattern_day_trading")
    } else if reason.contains("wash trade") {
        Some(WASH_TRADE)
    } else if reason.contains("short") {
        Some("short_sale_refused")
    } else {
        None
    };
    BrokerError::Rejected {
        code: named.map_or(code, str::to_string),
        message,
    }
}

/// The live arm names two refusals that the desk must tell apart (design "Gap 2"): a sell refused
/// for want of available shares (`InsufficientQty`, which pages the operator: it means a stop or
/// target holds the shares) and a potential wash trade (`WashTrade`). Paper keeps its plain
/// `Rejected` codes, so its behaviour is unchanged.
fn named_for(venue: AlpacaVenue, outcome: CommandOutcome) -> CommandOutcome {
    if venue != AlpacaVenue::Live {
        return outcome;
    }
    match outcome {
        CommandOutcome::Rejected {
            error: BrokerError::Rejected { code, message },
            response_digest,
        } => {
            let error = if code == WASH_TRADE {
                BrokerError::WashTrade { message }
            } else if message.to_ascii_lowercase().contains("insufficient qty") {
                tracing::error!(%message, "alpaca live refused an order for insufficient quantity");
                BrokerError::InsufficientQty { message }
            } else {
                BrokerError::Rejected { code, message }
            };
            CommandOutcome::Rejected {
                error,
                response_digest,
            }
        }
        other => other,
    }
}

fn nothing_sent(error: BrokerError) -> CommandOutcome {
    CommandOutcome::Rejected {
        error,
        response_digest: None,
    }
}

fn not_found() -> BrokerError {
    BrokerError::Rejected {
        code: "not_found".into(),
        message: "no such order".into(),
    }
}

fn shares(value: &str) -> Result<i64, BrokerError> {
    value
        .parse::<Decimal>()
        .ok()
        .filter(Decimal::is_integer)
        .and_then(|d| i64::try_from(d).ok())
        .ok_or_else(|| BrokerError::SchemaDrift(format!("not a whole share quantity: {value:?}")))
}

/// The whole shares of a position. A fractional holding (bought outside the desk) reports its
/// whole part, so that one fractional position never stops the broker comparison; the fraction
/// is logged for an operator.
fn whole_shares_held(symbol: &str, qty: &str) -> Result<i64, BrokerError> {
    let held = qty
        .parse::<Decimal>()
        .map_err(|_| BrokerError::SchemaDrift(format!("bad position quantity {qty:?}")))?;
    if !held.is_integer() {
        tracing::error!(page = "execution", %symbol, %held,
            "fractional position: only its whole shares are compared");
    }
    i64::try_from(held.trunc())
        .map_err(|_| BrokerError::SchemaDrift(format!("bad position quantity {qty:?}")))
}

/// An optional venue price (a decimal string).
fn price(value: Option<&str>) -> Result<Option<Decimal>, BrokerError> {
    value
        .map(|v| {
            v.parse::<Decimal>()
                .map_err(|_| BrokerError::SchemaDrift(format!("bad price {v:?}")))
        })
        .transpose()
}

/// Whether a quantity is a positive whole number of shares.
/// An order whose quantity and filled quantity are whole shares (the desk sends nothing else).
fn whole_order(order: &Order) -> bool {
    whole(order.qty.as_deref().unwrap_or_default())
        && shares(order.filled_qty.as_deref().unwrap_or("0")).is_ok()
}

fn whole(value: &str) -> bool {
    shares(value).is_ok_and(|q| q > 0)
}

/// The key one execution has on both channels: the venue order and the order's filled quantity
/// after it (`cum_qty` on a FILL activity, `order.filled_qty` on a trade update). Alpaca's
/// stream `execution_id` and its activity `id` are not documented to match, so neither is used.
/// `None` unless the cumulative quantity is whole shares.
pub fn execution_key(order_id: &str, cum_qty: &str) -> Option<String> {
    let cum = shares(cum_qty).ok().filter(|q| *q > 0)?;
    (!order_id.is_empty()).then(|| format!("{order_id}:{cum}"))
}

/// The fields of a FILL activity the desk can book.
struct UsableActivity<'a> {
    key: String,
    order_id: &'a str,
    side: &'a str,
    qty: &'a str,
    price: &'a str,
    at: DateTime<Utc>,
}

impl<'a> UsableActivity<'a> {
    /// `Ok(None)` for an activity that is never a desk fill (no order, not whole shares, or a
    /// field missing). A whole-share fill whose `cum_qty` is missing or not whole shares is
    /// schema drift (V-5): keyed any other way, its stream report (keyed by order and cumulative
    /// quantity) could be booked a second time.
    fn of(a: &'a Activity) -> Result<Option<Self>, BrokerError> {
        let (Some(order_id), Some(qty)) = (a.order_id.as_deref(), a.qty.as_deref()) else {
            return Ok(None);
        };
        if !whole(qty) {
            return Ok(None);
        }
        let key = a
            .cum_qty
            .as_deref()
            .and_then(|cum| execution_key(order_id, cum))
            .ok_or_else(|| {
                BrokerError::SchemaDrift(format!(
                    "fill activity {} of order {order_id} without a whole-share cum_qty",
                    a.id
                ))
            })?;
        let (Some(side), Some(price), Some(at)) =
            (a.side.as_deref(), a.price.as_deref(), a.transaction_time)
        else {
            return Ok(None);
        };
        Ok(Some(Self {
            key,
            order_id,
            side,
            qty,
            price,
            at,
        }))
    }
}

fn side(value: &str) -> Result<Side, BrokerError> {
    match value {
        "buy" => Ok(Side::Buy),
        "sell" | "sell_short" => Ok(Side::Sell),
        other => Err(BrokerError::SchemaDrift(format!("unknown side {other:?}"))),
    }
}

#[allow(clippy::too_many_arguments)]
fn broker_fill(
    execution_id: &str,
    order_id: &str,
    client_order_id: Option<String>,
    side_name: &str,
    qty: &str,
    price: &str,
    venue_time: DateTime<Utc>,
) -> Result<BrokerFill, BrokerError> {
    let side = side(side_name)?;
    let qty = shares(qty)?;
    let price: Decimal = price
        .parse()
        .map_err(|_| BrokerError::SchemaDrift(format!("bad price {price:?}")))?;
    // Only fields that the stream and the activities endpoint both carry, normalized, so one
    // execution has one digest however it arrives.
    let raw_digest = canonical_digest(&json!({
        "execution_id": execution_id, "order_id": order_id, "side": side,
        "qty": qty, "price": price.normalize().to_string(),
    }));
    Ok(BrokerFill {
        execution_id: execution_id.into(),
        client_order_id,
        side,
        qty,
        price,
        // Alpaca paper charges no fee and reports none.
        fee: Decimal::ZERO,
        venue_time,
        raw_digest,
        symbol: None,
    })
}

impl Client {
    /// The venue symbol of an order and the desk symbol it was sent for. Refuses a synthetic
    /// instrument that has no mapping.
    fn venue_symbol(&self, r: &OrderRequest) -> Result<(String, String), BrokerError> {
        let map = &self.cfg.symbol_map;
        for desk in [&r.instrument_id, &r.symbol] {
            if let Some(venue) = map.get(desk) {
                return Ok((venue.clone(), desk.clone()));
            }
        }
        match [&r.instrument_id, &r.symbol]
            .into_iter()
            .find(|s| s.starts_with("SYN:"))
        {
            Some(s) => Err(BrokerError::Unsupported(format!("unmapped symbol {s}"))),
            None => {
                // One venue ticker is never traded under two desk instruments in one account:
                // an ENTRY under a plain symbol that the map assigns to another desk symbol is
                // refused. Sells, stops and cancels are never refused for this (they reduce
                // risk, and the position they close was opened under one of the two).
                let taken = r.role == SimOrderRole::Entry
                    && map
                        .iter()
                        .any(|(desk, venue)| *venue == r.symbol && *desk != r.symbol);
                if taken {
                    return Err(BrokerError::Rejected {
                        code: "venue_symbol_taken".into(),
                        message: format!(
                            "{} is the venue symbol of another desk instrument in this account",
                            r.symbol
                        ),
                    });
                }
                Ok((r.symbol.clone(), r.symbol.clone()))
            }
        }
    }

    /// Remembers what an order was sent for, so that its reports keep that desk symbol.
    fn remember_intent(&self, client_order_id: &str, venue: &str, desk: &str) {
        let mut intents = self.intents.lock().unwrap_or_else(|e| e.into_inner());
        intents.insert(client_order_id.into(), desk.into());
        if venue == desk {
            let mut plain = self.plain.lock().unwrap_or_else(|e| e.into_inner());
            plain.insert(venue.into());
        }
    }

    /// The desk symbol of a venue report (R-A 2): the intent of the order it belongs to when this
    /// process sent it; else the venue symbol itself when a plain desk ticker was traded under it
    /// here; else the desk symbol the map names; else the venue symbol.
    fn desk_symbol(&self, venue: String, client_order_id: Option<&str>) -> String {
        if let Some(desk) = client_order_id.and_then(|c| {
            let intents = self.intents.lock().unwrap_or_else(|e| e.into_inner());
            intents.get(c).cloned()
        }) {
            return desk;
        }
        if self
            .plain
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&venue)
        {
            return venue;
        }
        let mapped = self.cfg.symbol_map.iter().find(|(_, v)| **v == venue);
        mapped.map_or(venue, |(desk, _)| desk.clone())
    }

    /// R-A 10: on paper, whether the account refuses short sales (`GET
    /// /v2/account/configurations`). `true` is reused for [`NO_SHORTING_TTL`] and then read
    /// again; `false` is read again every time, so that the worker's warning opens and resolves
    /// as the setting changes. `None` when
    /// unread or not paper: it only raises a warning, it never blocks.
    async fn no_shorting(&self) -> Option<bool> {
        if self.venue != AlpacaVenue::Paper {
            return None;
        }
        let known = *self.no_shorting.lock().unwrap_or_else(|e| e.into_inner());
        // Only the safe answer is reused: shorting allowed (or unread) is asked again at once.
        if let Some((true, at)) = known {
            if at.elapsed() < NO_SHORTING_TTL {
                return Some(true);
            }
        }
        match self
            .read::<AlpacaAccountConfiguration>(&["v2", "account", "configurations"], &[])
            .await
        {
            Ok(configuration) => {
                *self.no_shorting.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some((configuration.no_shorting, std::time::Instant::now()));
                Some(configuration.no_shorting)
            }
            Err(error) => {
                tracing::warn!(%error, "account configuration unreadable");
                None
            }
        }
    }

    async fn send(
        &self,
        method: Method,
        path: &[&str],
        query: &[(&str, &str)],
        body: Option<Value>,
        timeout: Duration,
    ) -> Result<Reply, Failure> {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|_| Failure {
                sent: false,
                reason: "base url cannot hold a path".into(),
            })?
            .pop_if_empty()
            .extend(path);
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let mut request = self.http.request(method, url).timeout(timeout);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.map_err(|e| Failure {
            // A connection that was never made carried no request.
            sent: !e.is_connect(),
            reason: e.to_string(),
        })?;
        let status = response.status();
        let retry_after_ms = retry_after_ms(response.headers(), Utc::now());
        let body = response
            .bytes()
            .await
            .map_err(|e| Failure {
                sent: true,
                reason: e.to_string(),
            })?
            .to_vec();
        Ok(Reply {
            status,
            retry_after_ms,
            body,
        })
    }

    /// `Ok(None)` for 404.
    async fn read_optional<T: DeserializeOwned>(
        &self,
        path: &[&str],
        query: &[(&str, &str)],
        timeout: Duration,
    ) -> Result<Option<T>, BrokerError> {
        let reply = self
            .send(Method::GET, path, query, None, timeout)
            .await
            .map_err(|f| BrokerError::RetryableRead(f.reason))?;
        if reply.status == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !reply.status.is_success() {
            return Err(reply.read_error());
        }
        serde_json::from_slice(&reply.body)
            .map(Some)
            .map_err(|e| BrokerError::SchemaDrift(format!("{}: {e}", path.join("/"))))
    }

    async fn read<T: DeserializeOwned>(
        &self,
        path: &[&str],
        query: &[(&str, &str)],
    ) -> Result<T, BrokerError> {
        self.read_optional(path, query, READ_TIMEOUT)
            .await?
            .ok_or_else(not_found)
    }

    async fn order_by_id(&self, id: &str) -> Result<Option<Order>, BrokerError> {
        self.read_optional(&["v2", "orders", id], &[], READ_TIMEOUT)
            .await
    }

    /// The client id under which we submitted this order, however often it was replaced.
    async fn root_of(&self, order: &Order) -> Result<String, BrokerError> {
        if let Some(root) = self.cached_root(&order.id) {
            return Ok(root);
        }
        let mut root = order.client_order_id.clone();
        let mut previous = order.replaces.clone();
        for _ in 0..MAX_REPLACEMENTS {
            let Some(id) = previous else {
                self.remember(&order.id, &root);
                return Ok(root);
            };
            if let Some(known) = self.cached_root(&id) {
                self.remember(&order.id, &known);
                return Ok(known);
            }
            let older = self.order_by_id(&id).await?.ok_or_else(|| {
                BrokerError::RetryableRead(format!("replaced order {id} not found"))
            })?;
            root = older.client_order_id;
            previous = older.replaces;
        }
        Err(BrokerError::SchemaDrift(
            "replacement chain too long".into(),
        ))
    }

    fn cached_root(&self, order_id: &str) -> Option<String> {
        let roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        roots.get(order_id).cloned()
    }

    fn remember(&self, order_id: &str, root: &str) {
        let mut roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        roots.insert(order_id.into(), root.into());
    }

    async fn normalize(&self, order: Order) -> Result<BrokerOrder, BrokerError> {
        let client_order_id = self.root_of(&order).await?;
        let symbol = order
            .symbol
            .clone()
            .map(|s| self.desk_symbol(s, Some(&client_order_id)));
        Ok(BrokerOrder {
            symbol,
            client_order_id,
            qty: shares(order.qty.as_deref().unwrap_or_default())?,
            filled_qty: shares(order.filled_qty.as_deref().unwrap_or("0"))?,
            stop_price: price(order.stop_price.as_deref())?,
            limit_price: price(order.limit_price.as_deref())?,
            broker_order_id: order.id,
            status: order.status,
        })
    }

    /// The newest order of the chain that started with `client_order_id`.
    async fn current_order(
        &self,
        client_order_id: &str,
        timeout: Duration,
    ) -> Result<Option<Order>, BrokerError> {
        let found: Option<Order> = self
            .read_optional(
                &["v2", "orders:by_client_order_id"],
                &[("client_order_id", client_order_id)],
                timeout,
            )
            .await?;
        let Some(mut order) = found else {
            return Ok(None);
        };
        let root = self.root_of(&order).await?;
        for _ in 0..MAX_REPLACEMENTS {
            // R-A 12: only a replaced order points at its successor.
            let Some(next) = order
                .replaced_by
                .clone()
                .filter(|_| order.status == "replaced")
            else {
                return Ok(Some(order));
            };
            self.remember(&next, &root);
            order = self.order_by_id(&next).await?.ok_or_else(|| {
                BrokerError::RetryableRead(format!("replacement order {next} not found"))
            })?;
        }
        Err(BrokerError::SchemaDrift(
            "replacement chain too long".into(),
        ))
    }

    async fn target_order(
        &self,
        client_order_id: &str,
        broker_order_id: &Option<String>,
        deadline: Duration,
    ) -> Result<String, CommandOutcome> {
        if let Some(id) = broker_order_id {
            return Ok(id.clone());
        }
        match self.current_order(client_order_id, deadline).await {
            Ok(Some(order)) => Ok(order.id),
            Ok(None) => Err(nothing_sent(not_found())),
            Err(e) => Err(nothing_sent(e)),
        }
    }

    async fn fills_page(&self, cursor: Option<&str>) -> Result<FillPage, BrokerError> {
        let size = PAGE_SIZE.to_string();
        let mut query = vec![("direction", "asc"), ("page_size", size.as_str())];
        if let Some(c) = cursor {
            let key = if DateTime::parse_from_rfc3339(c).is_ok() {
                "after"
            } else {
                "page_token"
            };
            query.push((key, c));
        }
        let raw: Vec<Value> = self
            .read(&["v2", "account", "activities", "FILL"], &query)
            .await?;
        let next_cursor = raw.last().and_then(|a| a["id"].as_str()).map(String::from);
        let mut fills = Vec::with_capacity(raw.len());
        let mut unreadable = Vec::new();
        for value in raw {
            let Ok(a) = serde_json::from_value::<Activity>(value) else {
                tracing::error!(page = "execution", "unreadable fill activity skipped");
                continue;
            };
            // One activity at a time (FIX3-EXEC, review A): an activity the desk cannot read
            // never fails the page, so that the fills after it are still booked.
            let usable = match UsableActivity::of(&a) {
                Ok(Some(usable)) => usable,
                Ok(None) => {
                    // Fractional, notional or otherwise not whole shares: never a desk order,
                    // which always trades whole shares. The broker comparison sees the
                    // difference.
                    tracing::error!(page = "execution", activity = %a.id,
                        "fill activity the desk cannot book skipped (not whole shares)");
                    continue;
                }
                Err(error) => {
                    // Whose order is it? A read failure fails the page: an unknown owner must
                    // never be taken for a foreign one. The consumer decides from the owner.
                    let order_id = a.order_id.clone().unwrap_or_default();
                    let client_order_id = self.root_of_order_id(&order_id).await?;
                    unreadable.push(UnreadableFill {
                        activity_id: a.id.clone(),
                        order_id,
                        client_order_id,
                        venue_time: a.transaction_time,
                        detail: error.to_string(),
                    });
                    continue;
                }
            };
            // A read failure fails the page: booking a desk fill as foreign would be worse.
            let client_order_id = self.root_of_order_id(usable.order_id).await?;
            let mut fill = match broker_fill(
                &usable.key,
                usable.order_id,
                client_order_id.clone(),
                usable.side,
                usable.qty,
                usable.price,
                usable.at,
            ) {
                Ok(fill) => fill,
                Err(error) => {
                    tracing::error!(page = "execution", activity = %a.id, %error,
                        "fill activity unreadable");
                    unreadable.push(UnreadableFill {
                        activity_id: a.id.clone(),
                        order_id: usable.order_id.to_owned(),
                        client_order_id,
                        venue_time: Some(usable.at),
                        detail: error.to_string(),
                    });
                    continue;
                }
            };
            fill.symbol = a
                .symbol
                .clone()
                .map(|s| self.desk_symbol(s, fill.client_order_id.as_deref()));
            fills.push(fill);
        }
        Ok(FillPage {
            fills,
            next_cursor,
            fee_corrections: Vec::new(),
            unreadable,
        })
    }

    /// The desk's client id of a venue order; `None` for an order the key cannot see. Found
    /// answers are cached for the life of the adapter (every order of the key, the desk's and
    /// others', is looked up once); a miss is not, so that an order the venue was slow to show
    /// is never booked as foreign for good.
    async fn root_of_order_id(&self, order_id: &str) -> Result<Option<String>, BrokerError> {
        if let Some(root) = self.cached_root(order_id) {
            return Ok(Some(root));
        }
        match self.order_by_id(order_id).await? {
            Some(order) => Ok(Some(self.root_of(&order).await?)),
            None => Ok(None),
        }
    }

    /// Every FEE activity after `after` (all of them without it), canceled ones marked
    /// `canceled`, and the id of the last one read. A venue without the endpoint has none.
    async fn all_fees(
        &self,
        after: Option<String>,
    ) -> Result<(Vec<BrokerFeeCorrection>, Option<String>), BrokerError> {
        let size = PAGE_SIZE.to_string();
        let mut out = Vec::new();
        let mut token = after;
        for _ in 0..MAX_PAGES {
            let mut query = vec![("direction", "asc"), ("page_size", size.as_str())];
            if let Some(t) = &token {
                query.push(("page_token", t.as_str()));
            }
            let page: Vec<FeeActivity> = self
                .read_optional(
                    &["v2", "account", "activities", "FEE"],
                    &query,
                    READ_TIMEOUT,
                )
                .await?
                .unwrap_or_default();
            let full = page.len() >= PAGE_SIZE;
            token = page.last().map(|a| a.id.clone()).or(token);
            for activity in page {
                // A canceled one is listed too, marked, so that a fee booked before the venue
                // canceled it is reversed (R2-13).
                if !activity.net_amount.is_zero() {
                    let mut correction = activity.correction();
                    correction.symbol = correction.symbol.map(|s| self.desk_symbol(s, None));
                    out.push(correction);
                }
            }
            if !full {
                return Ok((out, token));
            }
        }
        Err(BrokerError::RetryableRead(
            "fee history exceeds the page limit".into(),
        ))
    }

    /// [`Self::all_fees`], or nothing when it cannot be read. Fills, recovery and dispatch do not
    /// depend on fees; the next sweep reads them again and the cash comparison shows a missing one.
    /// Always the whole history: a fee the venue canceled after the desk booked it is only seen
    /// that way, and the booking side reverses it once (R2-13). An incremental read that advanced
    /// inside the adapter would lose a correction whenever the caller failed before booking it.
    async fn readable_fees(&self) -> Vec<BrokerFeeCorrection> {
        match self.all_fees(None).await {
            Ok((fees, _)) => fees,
            Err(error) => {
                tracing::warn!(%error, "fee history unreadable");
                Vec::new()
            }
        }
    }

    async fn all_fills(&self) -> Result<Vec<BrokerFill>, BrokerError> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let page = self.fills_page(cursor.as_deref()).await?;
            out.extend(page.fills);
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => return Ok(out),
            }
        }
        Err(BrokerError::RetryableRead(
            "fill history exceeds the page limit".into(),
        ))
    }

    async fn connect_stream(&self) -> Result<Socket, BrokerError> {
        tokio::time::timeout(HANDSHAKE_TIMEOUT, self.handshake())
            .await
            .map_err(|_| BrokerError::RetryableRead("stream handshake timed out".into()))?
    }

    async fn handshake(&self) -> Result<Socket, BrokerError> {
        let io = |e: tokio_tungstenite::tungstenite::Error| {
            BrokerError::RetryableRead(format!("stream: {e}"))
        };
        let (mut ws, _) = tokio_tungstenite::connect_async(self.cfg.stream_url.as_str())
            .await
            .map_err(io)?;
        let auth = json!({"action": "auth", "key": self.cfg.key_id, "secret": self.cfg.secret});
        ws.send(Message::Text(auth.to_string().into()))
            .await
            .map_err(io)?;
        let reply = control_message(&mut ws, "authorization").await?;
        if reply["data"]["status"] != "authorized" {
            return Err(BrokerError::AuthExpired);
        }
        let listen = json!({"action": "listen", "data": {"streams": ["trade_updates"]}});
        ws.send(Message::Text(listen.to_string().into()))
            .await
            .map_err(io)?;
        control_message(&mut ws, "listening").await?;
        Ok(ws)
    }

    fn note_progress(&self, order_id: &str, cum: i64, average: Option<Decimal>) {
        let mut progress = self.progress.lock().unwrap_or_else(|e| e.into_inner());
        match average {
            Some(avg) => {
                progress.insert(order_id.into(), (cum, avg));
            }
            None => {
                progress.remove(order_id);
            }
        }
    }

    /// Forgets what the stream saw (a reconnect may have skipped events).
    fn forget_progress(&self) {
        self.progress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// The quantity and price of the execution that took an order from its previous cumulative
    /// state to `(cum, average)`: the change in `filled_qty` and in the filled notional. `None`
    /// unless the previous state is known from the last streamed fill, the quantity grew and the
    /// division is exact (a price that does not divide exactly could differ from the activity's).
    fn derive_execution(
        &self,
        order_id: &str,
        cum: i64,
        average: Option<Decimal>,
        own_price: Option<Decimal>,
    ) -> Option<(i64, Decimal)> {
        let average = average?;
        let (previous, previous_average) = *self
            .progress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(order_id)?;
        let quantity = cum.checked_sub(previous).filter(|q| *q > 0)?;
        let notional = Decimal::from(cum) * average - Decimal::from(previous) * previous_average;
        let each = notional.checked_div(Decimal::from(quantity))?;
        // An exact division is not proof: Alpaca rounds `filled_avg_price`, and the quotient of a
        // rounded average can be a long fraction that conflicts with the activity's price under
        // the same execution key. Only the event's own price, or a price a venue can quote (at
        // most 4 decimals), is taken; anything else falls back to the FILL activity.
        let each = each.normalize();
        (each * Decimal::from(quantity) == notional
            && each > Decimal::ZERO
            && (own_price == Some(each) || each.scale() <= 4))
            .then_some((quantity, each))
    }

    /// The FILL activity of one execution (`key`), looked for from shortly before `at`.
    async fn activity_fill(&self, key: &str, at: DateTime<Utc>) -> Option<BrokerFill> {
        let mut cursor =
            (at - chrono::Duration::minutes(10)).to_rfc3339_opts(SecondsFormat::Secs, true);
        for _ in 0..5 {
            let page = match self.fills_page(Some(&cursor)).await {
                Ok(page) => page,
                Err(error) => {
                    tracing::warn!(%error, "fill activity lookup failed");
                    return None;
                }
            };
            if let Some(found) = page.fills.into_iter().find(|f| f.execution_id == key) {
                return Some(found);
            }
            cursor = page.next_cursor?;
        }
        None
    }

    /// `Ok(None)` for messages that carry no order event.
    async fn stream_event(&self, message: &Value) -> Result<Option<BrokerEvent>, BrokerError> {
        if message["stream"] != "trade_updates" {
            // Control frames of the stream are expected; anything else is logged, never acted on.
            if !matches!(
                message["stream"].as_str(),
                Some("authorization" | "listening")
            ) {
                tracing::warn!(stream = %message["stream"], "unknown alpaca stream message ignored");
            }
            return Ok(None);
        }
        let data = &message["data"];
        let order: Order = serde_json::from_value(data["order"].clone())
            .map_err(|e| BrokerError::SchemaDrift(format!("trade update order: {e}")))?;
        let client_order_id = self.root_of(&order).await?;
        let reason = || data["event"].as_str().unwrap_or_default().to_string();
        Ok(Some(match data["event"].as_str().unwrap_or_default() {
            "new" => {
                // Nothing of the order is filled and this stream follows it from here on (a
                // reconnect forgets the progress): its first fill is the whole change since
                // zero, so it is derivable without waiting for its FILL activity to be listed.
                if order
                    .filled_qty
                    .as_deref()
                    .is_none_or(|q| matches!(shares(q), Ok(0)))
                {
                    // Never over what a fill already taught: a late or repeated `new` would
                    // reset the order to zero and the next fill would be its cumulative figure.
                    self.progress
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .entry(order.id.clone())
                        .or_insert((0, Decimal::ZERO));
                }
                BrokerEvent::Ack {
                    client_order_id,
                    broker_order_id: order.id,
                }
            }
            "fill" | "partial_fill" => {
                let field = |name: &str| {
                    data[name].as_str().ok_or_else(|| {
                        BrokerError::SchemaDrift(format!("trade update without {name}"))
                    })
                };
                let at: DateTime<Utc> = field("timestamp")?
                    .parse()
                    .map_err(|_| BrokerError::SchemaDrift("bad timestamp".into()))?;
                // R-A 9: an order that is not whole shares (another trader's, or fractional) is
                // never a desk order: skipped like the activity path skips it, never a reason to
                // reconnect.
                let whole_or_absent =
                    |v: &Option<String>| v.as_deref().is_none_or(|q| shares(q).is_ok());
                if !whole(field("qty")?)
                    || !whole_or_absent(&order.qty)
                    || !whole_or_absent(&order.filled_qty)
                {
                    tracing::error!(page = "execution", order = %order.id,
                        "streamed fill the desk cannot book skipped (not whole shares)");
                    return Ok(None);
                }
                // V-5: never keyed by the stream's execution id, which the activity listing
                // does not share: the same execution could then be booked twice.
                let cum_text = order.filled_qty.as_deref().ok_or_else(|| {
                    BrokerError::SchemaDrift(format!(
                        "trade update of order {} without filled_qty",
                        order.id
                    ))
                })?;
                let key = execution_key(&order.id, cum_text).ok_or_else(|| {
                    BrokerError::SchemaDrift(format!("trade update filled_qty {cum_text:?}"))
                })?;
                let cum = shares(cum_text)?;
                let average = price(order.filled_avg_price.as_deref())?;
                let own = (shares(field("qty")?)?, price(Some(field("price")?))?);
                // R-A 4: the event's `qty` and `price` may be the order's cumulative figures.
                let derived = self.derive_execution(&order.id, cum, average, own.1);
                let mut fill = match derived {
                    Some((qty, at_price)) => broker_fill(
                        &key,
                        &order.id,
                        Some(client_order_id.clone()),
                        order.side.as_deref().unwrap_or_default(),
                        &qty.to_string(),
                        &at_price.to_string(),
                        at,
                    )?,
                    None => match self.activity_fill(&key, at).await {
                        // The FILL activity is the execution's own record: it wins.
                        Some(found) => found,
                        // Neither derivable nor listed yet: the event's own `qty` and `price`
                        // may be the order's cumulative figures (R-A 4), and a fill booked from
                        // them would be wrong and only later flagged `conflicting_execution`.
                        // Nothing is emitted. The order's progress is still noted, so the next
                        // event derives its own execution only. The FILL activity books this one:
                        // the account worker lists activities on every reconcile sweep
                        // (`reconcile::venue` -> `booking::sync_shared`, every
                        // `DESK_RECONCILE_SECS`), around every cancel and replace it sends
                        // (`dispatch::send`, `settle_now`) and on every stream reconnect.
                        None => {
                            tracing::warn!(order = %order.id, qty = own.0,
                                "streamed fill not derivable and not yet listed: left to the \
                                 fill activity sync");
                            self.note_progress(&order.id, cum, average);
                            return Ok(None);
                        }
                    },
                };
                self.note_progress(&order.id, cum, average);
                fill.symbol = order
                    .symbol
                    .map(|s| self.desk_symbol(s, Some(&client_order_id)));
                BrokerEvent::Fill(fill)
            }
            "canceled" | "expired" => BrokerEvent::Canceled { client_order_id },
            "rejected" => BrokerEvent::Rejected {
                client_order_id,
                reason: reason(),
            },
            // A refused replace leaves the old order working: both make the consumer look the
            // order up and take the venue's quantity.
            "order_cancel_rejected" | "order_replace_rejected" => BrokerEvent::CancelRejected {
                client_order_id,
                reason: reason(),
            },
            "replaced" => {
                let Some(next) = order.replaced_by else {
                    return Err(BrokerError::SchemaDrift(
                        "replaced without replaced_by".into(),
                    ));
                };
                self.remember(&next, &client_order_id);
                let replacement = self.order_by_id(&next).await?.ok_or_else(|| {
                    BrokerError::RetryableRead(format!("replacement order {next} not found"))
                })?;
                BrokerEvent::Replaced {
                    client_order_id,
                    qty: shares(replacement.qty.as_deref().unwrap_or_default())?,
                }
            }
            // Events Alpaca documents that need no action here: the order is followed by the
            // events above, or the lookups settle it.
            "pending_new" | "accepted" | "pending_cancel" | "pending_replace" | "stopped"
            | "calculated" | "suspended" | "done_for_day" | "held" | "trade_correct"
            | "trade_cancel" => return Ok(None),
            other => {
                tracing::warn!(event = other, order = %order.id,
                    "unknown alpaca trade update event ignored");
                return Ok(None);
            }
        }))
    }
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn decode(message: Message) -> Option<Value> {
    match message {
        Message::Text(t) => serde_json::from_str(t.as_str()).ok(),
        Message::Binary(b) => serde_json::from_slice(&b).ok(),
        _ => None,
    }
}

async fn control_message(ws: &mut Socket, stream: &str) -> Result<Value, BrokerError> {
    while let Some(message) = ws.next().await {
        let message = message.map_err(|e| BrokerError::RetryableRead(format!("stream: {e}")))?;
        if let Some(value) = decode(message) {
            if value["stream"] == stream {
                return Ok(value);
            }
        }
    }
    Err(BrokerError::RetryableRead(format!(
        "stream closed before {stream}"
    )))
}

/// The consumer went away.
struct Closed;

/// Forwards one stream connection after another until the consumer drops or auth expires.
struct Pump {
    client: Arc<Client>,
    tx: mpsc::UnboundedSender<BrokerEvent>,
    /// Where the next activities backfill starts.
    cursor: String,
    seen: Seen,
}

/// Execution keys already delivered, at most [`MAX_REMEMBERED`] (oldest forgotten first). A key
/// forgotten and delivered again is a duplicate the consumer's booking already deduplicates.
#[derive(Default)]
struct Seen {
    keys: HashSet<String>,
    order: std::collections::VecDeque<String>,
}

impl Seen {
    fn insert(&mut self, key: &str) {
        if self.keys.insert(key.to_string()) {
            self.order.push_back(key.to_string());
            while self.order.len() > MAX_REMEMBERED {
                if let Some(old) = self.order.pop_front() {
                    self.keys.remove(&old);
                }
            }
        }
    }

    fn contains(&self, key: &str) -> bool {
        self.keys.contains(key)
    }
}

impl Pump {
    fn emit(&mut self, event: BrokerEvent) -> Result<(), Closed> {
        if let BrokerEvent::Fill(fill) = &event {
            self.seen.insert(&fill.execution_id);
        }
        self.tx.send(event).map_err(|_| Closed)
    }

    /// Delivers every execution since the cursor that this stream has not delivered.
    async fn backfill(&mut self) -> Result<Result<(), BrokerError>, Closed> {
        for _ in 0..MAX_PAGES {
            let page = match self.client.fills_page(Some(&self.cursor)).await {
                Ok(p) => p,
                Err(e) => return Ok(Err(e)),
            };
            for fill in page.fills {
                if !self.seen.contains(&fill.execution_id) {
                    self.emit(BrokerEvent::Fill(fill))?;
                }
            }
            match page.next_cursor {
                Some(next) => self.cursor = next,
                None => break,
            }
        }
        Ok(Ok(()))
    }

    /// Returns when the connection is unusable.
    async fn forward(&mut self, mut ws: Socket) -> Result<(), Closed> {
        let tx = self.tx.clone();
        let mut ping = tokio::time::interval(PING_EVERY);
        let mut heard = tokio::time::Instant::now();
        loop {
            let message = tokio::select! {
                _ = tx.closed() => return Err(Closed),
                _ = ping.tick() => {
                    let silent = heard.elapsed() > IDLE_LIMIT;
                    if silent || ws.send(Message::Ping(Vec::new().into())).await.is_err() {
                        return Ok(());
                    }
                    continue;
                }
                message = ws.next() => message,
            };
            let Some(Ok(message)) = message else {
                return Ok(());
            };
            heard = tokio::time::Instant::now();
            // Control frames carry no event. A data frame that cannot be decoded may have been
            // an order event: like an unusable one below it is not skipped with the known fill
            // progress kept; the stream reconnects (progress forgotten, fills backfilled).
            let data = matches!(message, Message::Text(_) | Message::Binary(_));
            let Some(value) = decode(message) else {
                if data {
                    tracing::warn!("undecodable trade update frame; reconnecting");
                    return Ok(());
                }
                continue;
            };
            match self.client.stream_event(&value).await {
                Ok(Some(event)) => self.emit(event)?,
                Ok(None) => {}
                // Do not skip an order event: reconnect and let the backfill and the
                // consumer's reconcile recover it.
                Err(error) => {
                    tracing::warn!(%error, "unusable trade update; reconnecting");
                    return Ok(());
                }
            }
        }
    }

    async fn run(mut self, first: Socket, backfill_first: bool) -> Result<(), Closed> {
        let tx = self.tx.clone();
        let mut socket = Some(first);
        let mut backfill = backfill_first;
        let mut delay = Duration::from_millis(100);
        let mut down = false;
        loop {
            let ws = match socket.take() {
                Some(ws) => ws,
                None => {
                    tokio::select! {
                        _ = tx.closed() => return Err(Closed),
                        _ = tokio::time::sleep(delay) => {}
                    }
                    delay = (delay * 2).min(Duration::from_secs(5));
                    match self.client.connect_stream().await {
                        Ok(ws) => ws,
                        Err(BrokerError::AuthExpired) => {
                            tracing::error!("trade update stream: authorization expired");
                            return Ok(());
                        }
                        Err(error) => {
                            tracing::warn!(%error, "trade update stream: reconnect failed");
                            continue;
                        }
                    }
                }
            };
            if down {
                self.client.forget_progress();
                self.emit(BrokerEvent::Reconnected)?;
                backfill = true;
            }
            if backfill {
                if let Err(error) = self.backfill().await? {
                    tracing::warn!(%error, "fill backfill failed; reconnecting");
                    self.emit(BrokerEvent::Disconnected)?;
                    down = true;
                    continue;
                }
                delay = Duration::from_millis(100);
            }
            self.forward(ws).await?;
            self.emit(BrokerEvent::Disconnected)?;
            down = true;
        }
    }
}

#[async_trait]
impl BrokerAdapter for AlpacaPaperAdapter {
    fn kind(&self) -> GatewayKind {
        self.client.venue.gateway()
    }

    async fn capabilities(&self, q: &CapabilityQuery) -> Result<Capabilities, BrokerError> {
        Ok(capabilities_for(self.kind(), q.environment))
    }

    async fn read_account(&self) -> Result<AccountSnapshot, BrokerError> {
        let account: Account = self.client.read(&["v2", "account"], &[]).await?;
        Ok(AccountSnapshot {
            cash: account.cash,
            buying_power: account.buying_power,
            read_at: Utc::now(),
            no_shorting: self.client.no_shorting().await,
        })
    }

    /// Alpaca has no desk instrument id: `instrument_id` carries the desk symbol, which after a
    /// restart is only the map's guess (R-A 2). `venue_symbol` is the venue's own, never renamed.
    async fn list_positions(&self) -> Result<Vec<BrokerPosition>, BrokerError> {
        let positions: Vec<Position> = self.client.read(&["v2", "positions"], &[]).await?;
        positions
            .into_iter()
            .map(|p| {
                let venue_symbol = Some(p.symbol.clone());
                let symbol = self.client.desk_symbol(p.symbol, None);
                Ok(BrokerPosition {
                    instrument_id: symbol.clone(),
                    qty: whole_shares_held(&symbol, &p.qty)?,
                    symbol,
                    venue_symbol,
                })
            })
            .collect()
    }

    /// Every open order, in pages of 500 (oldest first, each page after the last one's
    /// submission time, overlapping by a microsecond and deduplicated by id). An order that is
    /// not whole shares is another trader's and is left out; one that is whole shares but cannot
    /// be read (schema drift) fails the listing.
    async fn list_open_orders(&self) -> Result<Vec<BrokerOrder>, BrokerError> {
        let limit = OPEN_ORDERS_PAGE.to_string();
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        let mut after: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut query = vec![
                ("status", "open"),
                ("limit", limit.as_str()),
                ("direction", "asc"),
            ];
            if let Some(a) = &after {
                query.push(("after", a.as_str()));
            }
            let orders: Vec<Order> = self.client.read(&["v2", "orders"], &query).await?;
            let full = orders.len() >= OPEN_ORDERS_PAGE;
            let mut newest = None;
            let mut fresh = 0;
            for order in orders {
                newest = order.submitted_at.or(newest);
                if !seen.insert(order.id.clone()) {
                    continue;
                }
                fresh += 1;
                // Another trader's order (fractional or notional) is not the desk's: left out.
                // Any other order that cannot be read (a replacement chain too long, a price
                // that does not parse) is a FAILED listing, never an absent order: reconcile
                // would take its absence for a stop the venue lost (R4-B).
                if !whole_order(&order) {
                    tracing::warn!(order = %order.id, "open order that is not whole shares left out");
                    continue;
                }
                out.push(self.client.normalize(order).await?);
            }
            let Some(newest) = newest.filter(|_| full && fresh > 0) else {
                return Ok(out);
            };
            let from = newest - chrono::Duration::microseconds(1);
            after = Some(from.to_rfc3339_opts(SecondsFormat::Micros, true));
        }
        Err(BrokerError::RetryableRead(
            "open orders exceed the page limit".into(),
        ))
    }

    async fn get_order(&self, l: &OrderLookup) -> Result<Option<BrokerOrder>, BrokerError> {
        let order = match l {
            OrderLookup::ByClientId(c) => self.client.current_order(c, READ_TIMEOUT).await?,
            OrderLookup::ByBrokerId(b) => self.client.order_by_id(b).await?,
        };
        match order {
            Some(order) => self.client.normalize(order).await.map(Some),
            None => Ok(None),
        }
    }

    async fn list_fills(&self, cursor: Option<String>) -> Result<FillPage, BrokerError> {
        let mut page = self.client.fills_page(cursor.as_deref()).await?;
        let first = cursor.is_none_or(|c| DateTime::parse_from_rfc3339(&c).is_ok());
        if first {
            page.fee_corrections = self.client.readable_fees().await;
        }
        Ok(page)
    }

    async fn preview(&self, _r: &OrderRequest) -> Result<OrderPreview, BrokerError> {
        Err(BrokerError::Unsupported(
            "Alpaca has no order preview".into(),
        ))
    }

    async fn submit(&self, r: &OrderRequest, deadline: Duration) -> CommandOutcome {
        let (symbol, desk) = match self.client.venue_symbol(r) {
            Ok(symbols) => symbols,
            Err(error) => return nothing_sent(error),
        };
        // Live, identity only for a buy (plan P1, owner decision 4): a desk symbol that the map
        // sends to another ticker would buy the wrong stock with real money. Sells, cancels and
        // reads keep translating, so existing exposure can always be closed.
        if self.client.venue == AlpacaVenue::Live && r.side == Side::Buy && symbol != desk {
            tracing::error!(desk = %desk, venue = %symbol,
                "alpaca live refused a buy whose venue symbol differs from the desk symbol");
            return nothing_sent(BrokerError::Rejected {
                code: LIVE_SYMBOL_NOT_IDENTITY.into(),
                message: format!(
                    "{desk} is mapped to {symbol}; a live buy is only sent under its own ticker"
                ),
            });
        }
        self.client
            .remember_intent(&r.client_order_id, &symbol, &desk);
        let mut body = json!({
            "client_order_id": r.client_order_id, "symbol": symbol, "qty": r.qty.to_string(),
            "side": r.side, "type": r.order_type, "time_in_force": r.time_in_force,
        });
        // Observed on the real paper run (2026-12-01): a limit price sent as "50.05000000" was
        // accepted, so the decimal is sent as it is.
        if let Some(p) = r.limit_price {
            body["limit_price"] = json!(p.to_string());
        }
        if let Some(p) = r.stop_price {
            body["stop_price"] = json!(p.to_string());
        }
        let sent = self
            .client
            .send(Method::POST, &["v2", "orders"], &[], Some(body), deadline)
            .await;
        if matches!(&sent, Ok(reply) if reply.duplicate()) {
            // The venue already holds an order under this id (a resend after an unknown
            // outcome): that order is the answer.
            return match self
                .client
                .current_order(&r.client_order_id, deadline)
                .await
            {
                Ok(Some(order)) => {
                    self.client.remember(&order.id, &r.client_order_id);
                    CommandOutcome::Accepted {
                        broker_order_id: order.id,
                        native_status: order.status,
                        response_digest: sent.map(|r| r.digest()).unwrap_or_default(),
                    }
                }
                _ => CommandOutcome::Unknown {
                    reason: "duplicate client order id; the order could not be read".into(),
                    response_digest: sent.ok().map(|r| r.digest()),
                },
            };
        }
        self.order_outcome(sent, &r.client_order_id)
    }

    /// A 2xx is a cancel request the venue took, not a cancel: the order ends only when the
    /// venue reports it canceled (trade update or lookup). Until then it may still fill.
    async fn cancel(&self, r: &CancelRequest, deadline: Duration) -> CommandOutcome {
        let request = |id: String| async move {
            let sent = self
                .client
                .send(Method::DELETE, &["v2", "orders", &id], &[], None, deadline)
                .await;
            (id, sent)
        };
        let (id, sent) = match self
            .on_current_order(
                r.client_order_id.as_str(),
                &r.broker_order_id,
                deadline,
                request,
            )
            .await
        {
            Ok(done) => done,
            Err(outcome) => return outcome,
        };
        match sent {
            Ok(reply) => match reply.write_result() {
                Ok(reply) => CommandOutcome::Accepted {
                    broker_order_id: id,
                    native_status: "pending_cancel".into(),
                    response_digest: reply.digest(),
                },
                Err(outcome) => named_for(self.client.venue, outcome),
            },
            Err(failure) => failure.outcome(),
        }
    }

    /// A replace is a new venue order. The answer carries the new order's id; the replacement is
    /// confirmed only when the venue reports the old order replaced (or a lookup shows it).
    async fn replace(&self, r: &ReplaceRequest, deadline: Duration) -> CommandOutcome {
        let mut body = json!({"qty": r.new_qty.to_string()});
        if let Some(p) = r.stop_price {
            body["stop_price"] = json!(p.to_string());
        }
        if let Some(p) = r.limit_price {
            body["limit_price"] = json!(p.to_string());
        }
        let request = |id: String| {
            let body = body.clone();
            async move {
                let sent = self
                    .client
                    .send(
                        Method::PATCH,
                        &["v2", "orders", &id],
                        &[],
                        Some(body),
                        deadline,
                    )
                    .await;
                (id, sent)
            }
        };
        match self
            .on_current_order(&r.client_order_id, &r.broker_order_id, deadline, request)
            .await
        {
            // The new order's own status says nothing about the old one: the replacement is a
            // request until the venue reports the old order replaced.
            Ok((_, sent)) => match self.order_outcome(sent, &r.client_order_id) {
                CommandOutcome::Accepted {
                    broker_order_id,
                    response_digest,
                    ..
                } => CommandOutcome::Accepted {
                    broker_order_id,
                    native_status: "pending_replace".into(),
                    response_digest,
                },
                other => other,
            },
            Err(outcome) => outcome,
        }
    }

    /// `from` is a `list_fills` cursor. Without one, backfills after a reconnect start just before
    /// this subscription.
    async fn subscribe_events(
        &self,
        from: Option<String>,
    ) -> Result<BoxStream<'static, BrokerEvent>, BrokerError> {
        let backfill_first = from.is_some();
        let cursor = from.unwrap_or_else(|| {
            (Utc::now() - chrono::Duration::seconds(60)).to_rfc3339_opts(SecondsFormat::Secs, true)
        });
        let socket = self.client.connect_stream().await?;
        // What an earlier subscription on this client knew of each order's fills is stale: fills
        // it never heard would make the next cumulative event look like one execution. A fill
        // that cannot be derived falls back to the activity lookup.
        self.client.forget_progress();
        let (tx, rx) = mpsc::unbounded_channel();
        let pump = Pump {
            client: self.client.clone(),
            tx,
            cursor,
            seen: Seen::default(),
        };
        tokio::spawn(async move {
            // `Closed` only means the consumer dropped the stream.
            let _ = pump.run(socket, backfill_first).await;
        });
        Ok(UnboundedReceiverStream::new(rx).boxed())
    }

    async fn reconcile(&self) -> Result<ReconcileSnapshot, BrokerError> {
        Ok(ReconcileSnapshot {
            account: self.read_account().await?,
            positions: self.list_positions().await?,
            open_orders: self.list_open_orders().await?,
            fills: self.client.all_fills().await?,
            fee_corrections: self.client.readable_fees().await,
        })
    }
}

impl AlpacaPaperAdapter {
    /// Sends `request` to the order the desk knows (`given`, else the newest of the chain that
    /// started with `client_order_id`). A replace gives the venue order a new id, so when the
    /// known id answers "not found" or "not open", the request goes once more to the newest order
    /// of the chain, if that is another one.
    async fn on_current_order<F, Fut>(
        &self,
        client_order_id: &str,
        given: &Option<String>,
        deadline: Duration,
        request: F,
    ) -> Result<(String, Result<Reply, Failure>), CommandOutcome>
    where
        F: Fn(String) -> Fut,
        Fut: std::future::Future<Output = (String, Result<Reply, Failure>)>,
    {
        let id = self
            .client
            .target_order(client_order_id, given, deadline)
            .await?;
        let (id, sent) = request(id).await;
        let stale = matches!(&sent, Ok(reply)
            if matches!(reply.status.as_u16(), 404 | 422));
        if given.is_some() && stale {
            if let Ok(Some(current)) = self.client.current_order(client_order_id, deadline).await {
                if current.id != id {
                    return Ok(request(current.id).await);
                }
            }
        }
        Ok((id, sent))
    }

    /// Outcome of a write that answers with the order object.
    fn order_outcome(&self, sent: Result<Reply, Failure>, client_order_id: &str) -> CommandOutcome {
        let reply = match sent.map(Reply::write_result) {
            Ok(Ok(reply)) => reply,
            Ok(Err(outcome)) => return named_for(self.client.venue, outcome),
            Err(failure) => return failure.outcome(),
        };
        let digest = reply.digest();
        match serde_json::from_slice::<Order>(&reply.body) {
            Ok(order) => {
                self.client.remember(&order.id, client_order_id);
                CommandOutcome::Accepted {
                    broker_order_id: order.id,
                    native_status: order.status,
                    response_digest: digest,
                }
            }
            Err(e) => CommandOutcome::Unknown {
                reason: format!("unreadable order response: {e}"),
                response_digest: Some(digest),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(status: u16, body: &str) -> Reply {
        Reply {
            status: StatusCode::from_u16(status).expect("status"),
            retry_after_ms: 0,
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn insufficient_buying_power_is_a_rejection_not_an_expired_session() {
        let funds = r#"{"code":40310000,"message":"insufficient buying power"}"#;
        assert!(matches!(
            reply(403, funds).read_error(),
            BrokerError::Rejected { code, .. } if code == "insufficient_buying_power"
        ));
        let held = r#"{"code":40310000,"message":"insufficient qty available for order"}"#;
        assert!(matches!(
            reply(403, held).read_error(),
            BrokerError::Rejected { code, .. } if code == "40310000"
        ));
        let auth = r#"{"code":40110000,"message":"request is not authorized"}"#;
        for status in [401, 403] {
            assert!(matches!(
                reply(status, auth).read_error(),
                BrokerError::AuthExpired
            ));
        }
        assert!(matches!(
            reply(403, r#"{"message":"forbidden."}"#).read_error(),
            BrokerError::AuthExpired
        ));
    }

    /// R2-4 / R1-11: a business refusal answered with 403 is a rejection with a named code,
    /// never an expired session that would be retried forever.
    #[test]
    fn forbidden_business_refusals_are_rejections() {
        for (message, code) in [
            (
                "trade denied due to pattern day trading protection",
                "pattern_day_trading",
            ),
            (
                "potential wash trade detected. use complex orders",
                "wash_trade",
            ),
            ("account is not allowed to short", "short_sale_refused"),
            ("account is restricted to liquidation only", "40310000"),
            ("forbidden: trading suspended for this account", "40310000"),
        ] {
            let body = json!({"code": 40310000, "message": message}).to_string();
            let got = reply(403, &body).read_error();
            assert!(
                matches!(&got, BrokerError::Rejected { code: c, .. } if c == code),
                "{message}: {got:?}"
            );
        }
    }

    /// R-A 8: a 403 that merely mentions authorization is a business refusal; only code
    /// 40110000 or a bare "forbidden" is a credential failure.
    #[test]
    fn only_the_authentication_code_or_a_bare_forbidden_expires_the_session() {
        for message in [
            "account is not authorized to trade this symbol",
            "not authorized to short this security",
            "unauthorized order type for this account",
            "your api key does not allow this order",
        ] {
            let body = json!({"code": 40310000, "message": message}).to_string();
            assert!(
                matches!(reply(403, &body).read_error(), BrokerError::Rejected { .. }),
                "{message}"
            );
        }
        let auth = r#"{"code":40110000,"message":"anything"}"#;
        assert!(matches!(
            reply(403, auth).read_error(),
            BrokerError::AuthExpired
        ));
    }

    #[test]
    fn throttling_waits_for_retry_after_or_the_rate_limit_reset() {
        let now = DateTime::parse_from_rfc3339("2026-12-01T15:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let mut h = header::HeaderMap::new();
        assert_eq!(retry_after_ms(&h, now), 1000);
        h.insert(
            "x-ratelimit-reset",
            (now.timestamp() + 7).to_string().parse().unwrap(),
        );
        assert_eq!(retry_after_ms(&h, now), 7000);
        h.insert(header::RETRY_AFTER, "2".parse().unwrap());
        assert_eq!(retry_after_ms(&h, now), 2000);
    }

    #[test]
    fn one_execution_has_one_key_on_both_channels() {
        assert_eq!(execution_key("o-1", "16").as_deref(), Some("o-1:16"));
        assert_eq!(execution_key("o-1", "16.0").as_deref(), Some("o-1:16"));
        assert_eq!(execution_key("o-1", "0.5"), None);
        assert_eq!(execution_key("o-1", "0"), None);
        assert_eq!(execution_key("", "3"), None);
    }
}
