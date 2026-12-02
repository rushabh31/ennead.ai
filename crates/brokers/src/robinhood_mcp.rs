//! Owner: task C. Robinhood MCP (JSON-RPC 2.0 over streamable HTTP). Live-only connector.
//!
//! The tool names, argument and result shapes are unverified placeholders, matched only by the
//! mock server. Because the connector is live-only and live execution is disabled, writes are sent
//! to a loopback (mock) server only; any other server is read-only.
//!
//! Every result is filtered to `account_scope`; rows without a matching `account_id` are dropped.
//! There is no event feed or fill endpoint: `list_fills` reads the executions of the scoped orders,
//! with a `<executed_at>|<execution_id>` cursor.
use crate::{
    capabilities_for, AccountSnapshot, BrokerAdapter, BrokerError, BrokerEvent, BrokerFill,
    BrokerOrder, BrokerPosition, CancelRequest, Capabilities, CapabilityQuery, CommandOutcome,
    FillPage, McpIdentity, McpTool, OrderLookup, OrderPreview, OrderRequest, ReconcileSnapshot,
    ReplaceRequest,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use domain::digest::{canonical_digest, canonical_json, sha256_hex};
use domain::enums::GatewayKind;
use execution::Side;
use futures::stream::{BoxStream, StreamExt};
use reqwest::{header, StatusCode};
use rust_decimal::Decimal;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use url::{Host, Url};

const PROTOCOL_VERSION: &str = "2025-06-18";
const READ_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RESPONSE: usize = 4 * 1024 * 1024;
const MAX_TOOL_PAGES: usize = 20;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CertifiedTool {
    pub name: String,
    pub schema_sha256: String,
    pub access: String,
    pub maps_to: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CertifiedManifest {
    pub server_name: String,
    pub protocol_version: String,
    pub tools: Vec<CertifiedTool>,
}

#[derive(Clone)]
pub struct McpConfig {
    pub server_url: String,
    pub manifest: CertifiedManifest,
    pub bearer_token: String,
    pub account_scope: String,
}

/// Never prints credentials.
impl std::fmt::Debug for McpConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpConfig")
            .field("server_url", &self.server_url)
            .finish_non_exhaustive()
    }
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        Some(Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        None => false,
    }
}

/// True only for loopback servers: live execution is disabled in this release.
pub fn writes_permitted(server_url: &str) -> bool {
    Url::parse(server_url).is_ok_and(|u| is_loopback(&u))
}

pub struct RobinhoodMcpAdapter {
    cfg: McpConfig,
    url: Url,
    http: reqwest::Client,
    session_id: Option<String>,
    next_id: AtomicU64,
    writes_suspended: AtomicBool,
}

/// Why a request produced no result.
enum Failure {
    /// The server answered with an HTTP error status.
    Status(StatusCode, u64),
    /// A JSON-RPC error object.
    Rpc { code: i64, message: String },
    /// No usable answer: the effect of the request is not known.
    Lost(String),
}

impl Failure {
    fn read_error(self) -> BrokerError {
        match self {
            Failure::Status(s, retry_after_ms) => match s.as_u16() {
                401 | 403 => BrokerError::AuthExpired,
                429 => BrokerError::Throttled { retry_after_ms },
                code => BrokerError::RetryableRead(format!("HTTP {code}")),
            },
            Failure::Rpc { code, message } => BrokerError::Rejected {
                code: code.to_string(),
                message,
            },
            Failure::Lost(reason) => BrokerError::RetryableRead(reason),
        }
    }

    fn write_outcome(self) -> CommandOutcome {
        let unknown = |reason: String| CommandOutcome::Unknown {
            reason,
            response_digest: None,
        };
        match self {
            Failure::Status(s, _) if s.is_client_error() && s.as_u16() != 408 => {
                nothing_done(Failure::Status(s, 1000).read_error())
            }
            Failure::Status(s, _) => unknown(format!("HTTP {}", s.as_u16())),
            // Parse error, invalid request, unknown method, invalid params: never executed.
            Failure::Rpc { code, message } if matches!(code, -32700 | -32600 | -32601 | -32602) => {
                nothing_done(Failure::Rpc { code, message }.read_error())
            }
            Failure::Rpc { code, message } => unknown(format!("JSON-RPC {code}: {message}")),
            Failure::Lost(reason) => unknown(reason),
        }
    }
}

fn nothing_done(error: BrokerError) -> CommandOutcome {
    CommandOutcome::Rejected {
        error,
        response_digest: None,
    }
}

struct Answer {
    result: Value,
    session_id: Option<String>,
    digest: String,
}

#[derive(Deserialize)]
struct Balance {
    cash: Decimal,
    buying_power: Decimal,
}

#[derive(Deserialize)]
struct Holding {
    symbol: String,
    quantity: String,
}

#[derive(Deserialize)]
struct Order {
    order_id: String,
    client_order_id: String,
    status: String,
    quantity: String,
    filled_quantity: String,
    #[serde(default)]
    executions: Vec<Execution>,
}

#[derive(Deserialize)]
struct Execution {
    execution_id: String,
    side: Side,
    quantity: String,
    price: Decimal,
    fee: Decimal,
    executed_at: DateTime<Utc>,
}

impl Order {
    fn is_open(&self) -> bool {
        !matches!(
            self.status.as_str(),
            "filled" | "canceled" | "cancelled" | "rejected" | "expired"
        )
    }
    fn broker_order(&self) -> Result<BrokerOrder, BrokerError> {
        Ok(BrokerOrder {
            client_order_id: self.client_order_id.clone(),
            broker_order_id: self.order_id.clone(),
            status: self.status.clone(),
            qty: shares(&self.quantity)?,
            filled_qty: shares(&self.filled_quantity)?,
            stop_price: None,
            limit_price: None,
            symbol: None,
        })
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

/// The JSON a tool returned: `structuredContent`, else the first text block.
fn payload(result: &Value) -> Option<Value> {
    if !result["structuredContent"].is_null() {
        return Some(result["structuredContent"].clone());
    }
    serde_json::from_str(result["content"][0]["text"].as_str()?).ok()
}

fn tool_error(result: &Value) -> Option<BrokerError> {
    let body = payload(result).unwrap_or_default();
    let error = &body["error"];
    Some(BrokerError::Rejected {
        code: error["code"].as_str()?.to_string(),
        message: error["message"].as_str().unwrap_or_default().to_string(),
    })
}

/// The response to request `id`, from a JSON body or an event stream.
async fn response_message(
    response: reqwest::Response,
    id: u64,
) -> Result<(Value, Vec<u8>), String> {
    let event_stream = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/event-stream"));
    let mut body = response.bytes_stream();
    let mut buffer = Vec::new();
    let mut scanned = 0;
    while let Some(chunk) = body.next().await {
        buffer.extend_from_slice(&chunk.map_err(|e| e.to_string())?);
        if buffer.len() > MAX_RESPONSE {
            return Err("response too large".into());
        }
        if !event_stream {
            continue;
        }
        // The server may keep the stream open after answering: stop at our response.
        while let Some(end) = buffer[scanned..].iter().position(|b| *b == b'\n') {
            let line = String::from_utf8_lossy(&buffer[scanned..scanned + end]).into_owned();
            scanned += end + 1;
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            if let Ok(message) = serde_json::from_str::<Value>(data.trim()) {
                if message["id"] == id {
                    return Ok((message, data.trim().as_bytes().to_vec()));
                }
            }
        }
    }
    if event_stream {
        return Err("event stream ended without a response".into());
    }
    let message: Value = serde_json::from_slice(&buffer).map_err(|e| e.to_string())?;
    if message["id"] != id {
        return Err("response id mismatch".into());
    }
    Ok((message, buffer))
}

impl RobinhoodMcpAdapter {
    /// initialize, tools/list, fingerprint verification, read-only probe.
    pub async fn connect(cfg: McpConfig) -> Result<Self, BrokerError> {
        let refuse = |why: &str| BrokerError::Scope(format!("refusing MCP server: {why}"));
        let url = Url::parse(&cfg.server_url).map_err(|_| refuse("not a url"))?;
        if !url.username().is_empty() || url.password().is_some() {
            return Err(refuse("credentials in the url"));
        }
        let loopback = is_loopback(&url);
        if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
            return Err(refuse("TLS is required"));
        }
        if cfg.account_scope.is_empty() {
            return Err(refuse("no account scope"));
        }
        let mut http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none());
        if loopback {
            http = http.no_proxy();
        }
        let mut adapter = Self {
            http: http
                .build()
                .map_err(|e| BrokerError::Unsupported(format!("http client: {e}")))?,
            url,
            cfg,
            session_id: None,
            next_id: AtomicU64::new(1),
            writes_suspended: AtomicBool::new(false),
        };
        adapter.initialize().await?;
        adapter.verify_tools(READ_TIMEOUT).await?;
        adapter.read_account().await?;
        Ok(adapter)
    }

    async fn initialize(&mut self) -> Result<(), BrokerError> {
        if self.cfg.manifest.protocol_version != PROTOCOL_VERSION {
            return Err(BrokerError::SchemaDrift(
                "manifest certifies another protocol version".into(),
            ));
        }
        let params = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {"name": "agent-trading-desk", "version": env!("CARGO_PKG_VERSION")},
        });
        let answer = self
            .request("initialize", params, READ_TIMEOUT)
            .await
            .map_err(Failure::read_error)?;
        let server = answer.result["serverInfo"]["name"]
            .as_str()
            .unwrap_or_default();
        if answer.result["protocolVersion"] != PROTOCOL_VERSION
            || server != self.cfg.manifest.server_name
        {
            return Err(BrokerError::SchemaDrift(format!(
                "server identity differs from the certified one: {server:?} {}",
                answer.result["protocolVersion"]
            )));
        }
        self.session_id = answer.session_id;
        let notification = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        let response = self
            .post(&notification, READ_TIMEOUT)
            .await
            .map_err(BrokerError::RetryableRead)?;
        if !response.status().is_success() {
            return Err(Failure::Status(response.status(), 1000).read_error());
        }
        Ok(())
    }

    async fn post(&self, body: &Value, timeout: Duration) -> Result<reqwest::Response, String> {
        let mut request = self
            .http
            .post(self.url.clone())
            .timeout(timeout)
            .bearer_auth(&self.cfg.bearer_token)
            .header(header::ACCEPT, "application/json, text/event-stream")
            .json(body);
        if body["method"] != "initialize" {
            request = request.header("MCP-Protocol-Version", PROTOCOL_VERSION);
            if let Some(id) = &self.session_id {
                request = request.header("Mcp-Session-Id", id);
            }
        }
        request.send().await.map_err(|e| e.to_string())
    }

    /// One JSON-RPC request, sent once.
    async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Answer, Failure> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let body = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let response = self.post(&body, timeout).await.map_err(Failure::Lost)?;
        if !response.status().is_success() {
            let retry_after_ms = response
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok())
                .map_or(1000, |s| s.saturating_mul(1000));
            return Err(Failure::Status(response.status(), retry_after_ms));
        }
        let session_id = response
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let (message, raw) = response_message(response, id)
            .await
            .map_err(Failure::Lost)?;
        if let Some(code) = message["error"]["code"].as_i64() {
            let message = message["error"]["message"].as_str().unwrap_or_default();
            return Err(Failure::Rpc {
                code,
                message: message.into(),
            });
        }
        if message["result"].is_null() {
            return Err(Failure::Lost("response without a result".into()));
        }
        Ok(Answer {
            result: message["result"].clone(),
            session_id,
            digest: format!("sha256:{}", sha256_hex(&raw)),
        })
    }

    /// Every served tool is certified with an identical input schema, and none is missing.
    async fn verify_tools(&self, timeout: Duration) -> Result<(), BrokerError> {
        let mut served = BTreeMap::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_TOOL_PAGES {
            let params = match &cursor {
                Some(c) => json!({"cursor": c}),
                None => json!({}),
            };
            let answer = self
                .request("tools/list", params, timeout)
                .await
                .map_err(Failure::read_error)?;
            let tools = answer.result["tools"]
                .as_array()
                .ok_or_else(|| BrokerError::SchemaDrift("tools/list without tools".into()))?;
            for tool in tools {
                let name = tool["name"].as_str().unwrap_or_default().to_string();
                let digest = sha256_hex(canonical_json(&tool["inputSchema"]).as_bytes());
                if served.insert(name.clone(), digest).is_some() {
                    return Err(BrokerError::SchemaDrift(format!(
                        "tool {name} listed twice"
                    )));
                }
            }
            cursor = answer.result["nextCursor"].as_str().map(str::to_string);
            if cursor.is_none() {
                let certified: BTreeMap<_, _> = self
                    .cfg
                    .manifest
                    .tools
                    .iter()
                    .map(|t| (t.name.clone(), t.schema_sha256.clone()))
                    .collect();
                if served == certified {
                    return Ok(());
                }
                let changed: Vec<_> = certified
                    .iter()
                    .filter(|(n, d)| served.get(*n) != Some(d))
                    .map(|(n, _)| n.as_str())
                    .chain(
                        served
                            .keys()
                            .filter(|n| !certified.contains_key(*n))
                            .map(String::as_str),
                    )
                    .collect();
                return Err(BrokerError::SchemaDrift(format!(
                    "tools differ from the certified manifest: {}",
                    changed.join(", ")
                )));
            }
        }
        Err(BrokerError::SchemaDrift("tools/list does not end".into()))
    }

    /// The certified tool for an operation, only if certified with the expected access.
    fn tool(&self, operation: &str, access: &str) -> Result<&str, BrokerError> {
        self.cfg
            .manifest
            .tools
            .iter()
            .find(|t| t.maps_to == operation && t.access == access)
            .map(|t| t.name.as_str())
            .ok_or_else(|| {
                BrokerError::Unsupported(format!("no certified {access} tool for {operation}"))
            })
    }

    fn arguments(&self, mut extra: Value) -> Value {
        extra["account_id"] = json!(self.cfg.account_scope);
        extra
    }

    async fn read_tool(
        &self,
        operation: &str,
        extra: Value,
        timeout: Duration,
    ) -> Result<Value, BrokerError> {
        let name = self.tool(operation, "read")?;
        let params = json!({"name": name, "arguments": self.arguments(extra)});
        let answer = self
            .request("tools/call", params, timeout)
            .await
            .map_err(Failure::read_error)?;
        if answer.result["isError"] == true {
            return Err(tool_error(&answer.result)
                .unwrap_or_else(|| BrokerError::RetryableRead(format!("tool {name} failed"))));
        }
        payload(&answer.result)
            .ok_or_else(|| BrokerError::SchemaDrift(format!("tool {name} returned no JSON")))
    }

    /// Keeps only the rows of the scoped account. Rows of other accounts are never parsed further.
    fn scoped<T: DeserializeOwned>(&self, rows: &Value) -> Result<Vec<T>, BrokerError> {
        let rows = rows
            .as_array()
            .ok_or_else(|| BrokerError::SchemaDrift("expected a list".into()))?;
        rows.iter()
            .filter(|r| r["account_id"] == self.cfg.account_scope.as_str())
            .map(|r| {
                serde_json::from_value(r.clone())
                    .map_err(|e| BrokerError::SchemaDrift(e.to_string()))
            })
            .collect()
    }

    async fn orders(&self, timeout: Duration) -> Result<Vec<Order>, BrokerError> {
        let body = self
            .read_tool("list_open_orders", json!({}), timeout)
            .await?;
        self.scoped(&body["orders"])
    }

    async fn find(
        &self,
        lookup: &OrderLookup,
        timeout: Duration,
    ) -> Result<Option<Order>, BrokerError> {
        match lookup {
            OrderLookup::ByClientId(c) => Ok(self
                .orders(timeout)
                .await?
                .into_iter()
                .find(|o| &o.client_order_id == c)),
            OrderLookup::ByBrokerId(b) => {
                let body = self
                    .read_tool("get_order", json!({"order_id": b}), timeout)
                    .await?;
                Ok(self
                    .scoped::<Order>(&json!([body["order"]]))?
                    .into_iter()
                    .find(|o| &o.order_id == b))
            }
        }
    }

    /// Guards a write, then calls its tool once.
    async fn write_tool(
        &self,
        operation: &str,
        extra: Value,
        deadline: Duration,
    ) -> CommandOutcome {
        if !is_loopback(&self.url) {
            return nothing_done(BrokerError::Unsupported(
                "live execution is disabled in this release".into(),
            ));
        }
        if self.writes_suspended.load(Ordering::SeqCst) {
            return nothing_done(BrokerError::SchemaDrift(
                "writes are suspended until the connector is certified again".into(),
            ));
        }
        let name = match self.tool(operation, "write") {
            Ok(name) => name,
            Err(e) => return nothing_done(e),
        };
        if let Err(e) = self.verify_tools(deadline).await {
            if matches!(e, BrokerError::SchemaDrift(_)) {
                self.writes_suspended.store(true, Ordering::SeqCst);
            }
            return nothing_done(e);
        }
        let params = json!({"name": name, "arguments": self.arguments(extra)});
        let answer = match self.request("tools/call", params, deadline).await {
            Ok(a) => a,
            Err(failure) => return failure.write_outcome(),
        };
        let digest = Some(answer.digest.clone());
        let unknown = |reason: &str| CommandOutcome::Unknown {
            reason: reason.into(),
            response_digest: digest.clone(),
        };
        if answer.result["isError"] == true {
            // Only a coded error is a definite refusal.
            return match tool_error(&answer.result) {
                Some(error) => CommandOutcome::Rejected {
                    error,
                    response_digest: digest,
                },
                None => unknown("tool failed without an error code"),
            };
        }
        let body = payload(&answer.result).unwrap_or_default();
        match self
            .scoped::<Order>(&json!([body["order"]]))
            .ok()
            .and_then(|mut o| o.pop())
        {
            Some(order) => CommandOutcome::Accepted {
                broker_order_id: order.order_id,
                native_status: order.status,
                response_digest: answer.digest,
            },
            None => unknown("no order of the scoped account in the response"),
        }
    }

    fn fills(&self, orders: Vec<Order>) -> Result<Vec<(String, BrokerFill)>, BrokerError> {
        let mut out = Vec::new();
        for order in orders {
            for e in order.executions {
                let qty = shares(&e.quantity)?;
                let raw_digest = canonical_digest(&json!({
                    "execution_id": e.execution_id, "order_id": order.order_id, "side": e.side,
                    "qty": qty, "price": e.price.normalize().to_string(),
                    "fee": e.fee.normalize().to_string(),
                }));
                // Fixed-width time so the keys sort chronologically.
                let key = format!(
                    "{}|{}",
                    e.executed_at.format("%Y-%m-%dT%H:%M:%S%.9fZ"),
                    e.execution_id
                );
                out.push((
                    key,
                    BrokerFill {
                        execution_id: e.execution_id,
                        client_order_id: Some(order.client_order_id.clone()),
                        side: e.side,
                        qty,
                        price: e.price,
                        fee: e.fee,
                        venue_time: e.executed_at,
                        raw_digest,
                        symbol: None,
                    },
                ));
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }
}

#[async_trait]
impl BrokerAdapter for RobinhoodMcpAdapter {
    fn kind(&self) -> GatewayKind {
        GatewayKind::RobinhoodMcp
    }

    async fn capabilities(&self, q: &CapabilityQuery) -> Result<Capabilities, BrokerError> {
        let mut caps = capabilities_for(self.kind(), q.environment);
        if self.writes_suspended.load(Ordering::SeqCst) {
            caps.support_status = "degraded".into();
            caps.degraded_flags
                .push("writes_suspended_schema_drift".into());
        }
        caps.mcp = Some(McpIdentity {
            server_url: self.cfg.server_url.clone(),
            protocol_version: self.cfg.manifest.protocol_version.clone(),
            server_name: self.cfg.manifest.server_name.clone(),
            tools: self
                .cfg
                .manifest
                .tools
                .iter()
                .map(|t| McpTool {
                    name: t.name.clone(),
                    schema_sha256: t.schema_sha256.clone(),
                    access: t.access.clone(),
                })
                .collect(),
        });
        Ok(caps)
    }

    async fn read_account(&self) -> Result<AccountSnapshot, BrokerError> {
        let body = self
            .read_tool("read_account", json!({}), READ_TIMEOUT)
            .await?;
        let balance = self
            .scoped::<Balance>(&body["accounts"])?
            .pop()
            .ok_or_else(|| BrokerError::Scope("the scoped account is not visible".into()))?;
        Ok(AccountSnapshot {
            cash: balance.cash,
            buying_power: balance.buying_power,
            read_at: Utc::now(),
            no_shorting: None,
        })
    }

    /// The venue has no desk instrument id: `instrument_id` carries the symbol.
    async fn list_positions(&self) -> Result<Vec<BrokerPosition>, BrokerError> {
        let body = self
            .read_tool("list_positions", json!({}), READ_TIMEOUT)
            .await?;
        self.scoped::<Holding>(&body["positions"])?
            .into_iter()
            .map(|h| {
                Ok(BrokerPosition {
                    instrument_id: h.symbol.clone(),
                    qty: shares(&h.quantity)?,
                    venue_symbol: Some(h.symbol.clone()),
                    symbol: h.symbol,
                })
            })
            .collect()
    }

    async fn list_open_orders(&self) -> Result<Vec<BrokerOrder>, BrokerError> {
        self.orders(READ_TIMEOUT)
            .await?
            .iter()
            .filter(|o| o.is_open())
            .map(Order::broker_order)
            .collect()
    }

    async fn get_order(&self, l: &OrderLookup) -> Result<Option<BrokerOrder>, BrokerError> {
        self.find(l, READ_TIMEOUT)
            .await?
            .map(|o| o.broker_order())
            .transpose()
    }

    async fn list_fills(&self, cursor: Option<String>) -> Result<FillPage, BrokerError> {
        let mut fills = self.fills(self.orders(READ_TIMEOUT).await?)?;
        if let Some(after) = &cursor {
            fills.retain(|(key, _)| key > after);
        }
        Ok(FillPage {
            next_cursor: fills.last().map(|(key, _)| key.clone()),
            fills: fills.into_iter().map(|(_, f)| f).collect(),
            fee_corrections: Vec::new(),
            unreadable: Vec::new(),
        })
    }

    async fn preview(&self, _r: &OrderRequest) -> Result<OrderPreview, BrokerError> {
        Err(BrokerError::Unsupported("no certified preview tool".into()))
    }

    async fn submit(&self, r: &OrderRequest, deadline: Duration) -> CommandOutcome {
        if !matches!(r.order_type.as_str(), "market" | "limit") {
            return nothing_done(BrokerError::Unsupported(format!(
                "order type {}",
                r.order_type
            )));
        }
        let order = json!({
            "client_order_id": r.client_order_id, "symbol": r.symbol, "side": r.side,
            "quantity": r.qty.to_string(), "order_type": r.order_type,
            "limit_price": r.limit_price.map(|p| p.to_string()),
            "time_in_force": r.time_in_force,
        });
        self.write_tool("submit", order, deadline).await
    }

    /// The order must belong to the scoped account before anything is sent.
    async fn cancel(&self, r: &CancelRequest, deadline: Duration) -> CommandOutcome {
        let lookup = match &r.broker_order_id {
            Some(id) => OrderLookup::ByBrokerId(id.clone()),
            None => OrderLookup::ByClientId(r.client_order_id.clone()),
        };
        match self.find(&lookup, deadline).await {
            Ok(Some(order)) => {
                self.write_tool("cancel", json!({"order_id": order.order_id}), deadline)
                    .await
            }
            Ok(None) => nothing_done(BrokerError::Scope(
                "no such order in the scoped account".into(),
            )),
            Err(e) => nothing_done(e),
        }
    }

    async fn replace(&self, _r: &ReplaceRequest, _deadline: Duration) -> CommandOutcome {
        nothing_done(BrokerError::Unsupported("replace".into()))
    }

    async fn subscribe_events(
        &self,
        _from: Option<String>,
    ) -> Result<BoxStream<'static, BrokerEvent>, BrokerError> {
        Err(BrokerError::Unsupported(
            "no event feed; poll list_fills".into(),
        ))
    }

    async fn reconcile(&self) -> Result<ReconcileSnapshot, BrokerError> {
        let account = self.read_account().await?;
        let positions = self.list_positions().await?;
        let orders = self.orders(READ_TIMEOUT).await?;
        let open_orders = orders
            .iter()
            .filter(|o| o.is_open())
            .map(Order::broker_order)
            .collect::<Result<_, _>>()?;
        Ok(ReconcileSnapshot {
            account,
            positions,
            open_orders,
            fills: self.fills(orders)?.into_iter().map(|(_, f)| f).collect(),
            fee_corrections: Vec::new(),
        })
    }
}
