//! Mock MCP server (JSON-RPC 2.0 over streamable HTTP) with placeholder Robinhood tools.
use brokers::conformance::ScenarioDriver;
use brokers::robinhood_mcp::{CertifiedManifest, McpConfig, RobinhoodMcpAdapter};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

pub const TOKEN: &str = "test-bearer-token";
pub const SCOPE: &str = "agentic-001";
pub const OTHER: &str = "personal-999";
const SESSION: &str = "session-abc";

pub fn manifest() -> CertifiedManifest {
    serde_json::from_str(include_str!(
        "../../testdata/robinhood/certified-manifest.json"
    ))
    .unwrap()
}

#[derive(Default)]
pub struct Venue {
    pub tools: Vec<Value>,
    pub orders: Vec<Value>,
    pub revoked: bool,
    pub throttle_next_read: bool,
    pub fail_next_read: bool,
    pub lose_next_write: bool,
    pub cancel_race: Option<String>,
    /// Reply to requests as an event stream instead of JSON.
    pub sse: bool,
    /// `get_account` no longer returns the scoped account.
    pub hide_scoped_account: bool,
    /// JSON-RPC methods, and "tools/call:<tool>".
    pub calls: Vec<String>,
}

impl Venue {
    pub fn order_by_client_id(&mut self, cid: &str) -> &mut Value {
        self.orders
            .iter_mut()
            .find(|o| o["client_order_id"] == cid)
            .expect("unknown order in mock")
    }

    pub fn fill(&mut self, cid: &str, qty: i64, price: &str) {
        let n: usize = self
            .orders
            .iter()
            .map(|o| o["executions"].as_array().unwrap().len())
            .sum();
        let order = self.order_by_client_id(cid);
        let total: i64 = order["quantity"].as_str().unwrap().parse().unwrap();
        let filled: i64 = order["filled_quantity"]
            .as_str()
            .unwrap()
            .parse::<i64>()
            .unwrap()
            + qty;
        order["filled_quantity"] = json!(filled.to_string());
        order["status"] = json!(if filled == total {
            "filled"
        } else {
            "partially_filled"
        });
        let side = order["side"].clone();
        order["executions"].as_array_mut().unwrap().push(json!({
            "execution_id": format!("RH-{}", n + 1), "side": side, "quantity": qty.to_string(),
            "price": price, "fee": "0.00",
            "executed_at": format!("2026-11-20T15:{:02}:00Z", 12 + n),
        }));
    }

    fn positions(&self) -> Vec<Value> {
        let held: i64 = self
            .orders
            .iter()
            .filter(|o| o["account_id"] == SCOPE)
            .map(|o| {
                let q: i64 = o["filled_quantity"].as_str().unwrap().parse().unwrap();
                if o["side"] == "buy" {
                    q
                } else {
                    -q
                }
            })
            .sum();
        // The server returns every account it can see; the adapter must strip the others.
        let mut out = vec![json!({"account_id": OTHER, "symbol": "SECRET", "quantity": "500"})];
        if held != 0 {
            out.push(json!({"account_id": SCOPE, "symbol": "KITE", "quantity": held.to_string()}));
        }
        out
    }

    fn call(&mut self, tool: &str, args: &Value) -> Value {
        assert_eq!(args["account_id"], SCOPE, "{tool} sent outside the scope");
        match tool {
            "get_account" if self.hide_scoped_account => json!({"accounts": [
                {"account_id": OTHER, "cash": "999999.00", "buying_power": "999999.00"}]}),
            "get_account" => json!({"accounts": [
                {"account_id": OTHER, "cash": "999999.00", "buying_power": "999999.00"},
                {"account_id": SCOPE, "cash": "2050.00", "buying_power": "2050.00"}]}),
            "get_positions" => json!({"positions": self.positions()}),
            "list_orders" => json!({"orders": self.orders}),
            "get_order" => {
                let found = self
                    .orders
                    .iter()
                    .find(|o| o["order_id"] == args["order_id"]);
                json!({"order": found})
            }
            "place_order" => {
                let order = json!({"account_id": SCOPE,
                    "order_id": format!("RHO-{}", self.orders.len() + 1),
                    "client_order_id": args["client_order_id"], "symbol": args["symbol"],
                    "side": args["side"], "quantity": args["quantity"], "filled_quantity": "0",
                    "status": "accepted", "executions": []});
                self.orders.push(order.clone());
                json!({"order": order})
            }
            "cancel_order" => {
                let cid = self
                    .orders
                    .iter()
                    .find(|o| o["order_id"] == args["order_id"])
                    .map(|o| o["client_order_id"].as_str().unwrap().to_string());
                let Some(cid) = cid else {
                    return json!({"error": {"code": "not_found", "message": "no such order"}});
                };
                if self.cancel_race.as_deref() == Some(cid.as_str()) {
                    self.cancel_race = None;
                    let o = self.order_by_client_id(&cid);
                    let left = o["quantity"].as_str().unwrap().parse::<i64>().unwrap()
                        - o["filled_quantity"]
                            .as_str()
                            .unwrap()
                            .parse::<i64>()
                            .unwrap();
                    self.fill(&cid, left, "50.05");
                }
                let o = self.order_by_client_id(&cid);
                if o["status"] == "filled" {
                    return json!({"error": {"code": "too_late_filled", "message": "filled"}});
                }
                o["status"] = json!("canceled");
                json!({"order": o})
            }
            other => json!({"error": {"code": "unknown_tool", "message": other}}),
        }
    }
}

struct Rpc(Arc<Mutex<Venue>>);

impl Respond for Rpc {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let mut v = self.0.lock().unwrap();
        let header = |n: &str| req.headers.get(n).and_then(|h| h.to_str().ok());
        let bearer = format!("Bearer {TOKEN}");
        if v.revoked || header("authorization") != Some(bearer.as_str()) {
            return ResponseTemplate::new(401);
        }
        assert!(header("accept").unwrap().contains("text/event-stream"));
        let body: Value = serde_json::from_slice(&req.body).unwrap();
        let method = body["method"].as_str().unwrap().to_string();
        if method != "initialize" {
            assert_eq!(header("mcp-session-id"), Some(SESSION), "{method}");
            assert_eq!(header("mcp-protocol-version"), Some("2025-06-18"));
        }
        let tool = body["params"]["name"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        v.calls.push(if method == "tools/call" {
            format!("tools/call:{tool}")
        } else {
            method.clone()
        });
        let write = matches!(tool.as_str(), "place_order" | "cancel_order");
        if method == "tools/call" && !write {
            if v.throttle_next_read {
                v.throttle_next_read = false;
                return ResponseTemplate::new(429).insert_header("Retry-After", "1");
            }
            if v.fail_next_read {
                v.fail_next_read = false;
                return ResponseTemplate::new(503);
            }
        }
        let result = match method.as_str() {
            "initialize" => {
                assert_eq!(body["params"]["protocolVersion"], "2025-06-18");
                json!({"protocolVersion": "2025-06-18", "capabilities": {"tools": {}},
                    "serverInfo": {"name": "robinhood-trading-mock", "version": "0"}})
            }
            "notifications/initialized" => return ResponseTemplate::new(202),
            // Two pages, to exercise the cursor.
            "tools/list" => {
                let half = v.tools.len().min(3);
                if body["params"]["cursor"] == "page-2" {
                    json!({"tools": v.tools[half..]})
                } else {
                    json!({"tools": v.tools[..half], "nextCursor": "page-2"})
                }
            }
            "tools/call" => {
                let payload = v.call(&tool, &body["params"]["arguments"]);
                let failed = payload.get("error").is_some();
                json!({"content": [{"type": "text", "text": payload.to_string()}],
                    "isError": failed})
            }
            _ => panic!("unexpected method {method}"),
        };
        let reply = json!({"jsonrpc": "2.0", "id": body["id"], "result": result});
        let mut response = if v.sse {
            let ping = json!({"jsonrpc": "2.0", "method": "notifications/progress", "params": {}});
            ResponseTemplate::new(200).set_body_raw(
                format!("event: message\ndata: {ping}\n\nevent: message\ndata: {reply}\n\n"),
                "text/event-stream",
            )
        } else {
            ResponseTemplate::new(200).set_body_json(reply)
        };
        if method == "initialize" {
            response = response.insert_header("Mcp-Session-Id", SESSION);
        }
        if write && v.lose_next_write {
            v.lose_next_write = false;
            response = response.set_delay(Duration::from_secs(3));
        }
        response
    }
}

pub struct MockMcp {
    pub server: MockServer,
    pub venue: Arc<Mutex<Venue>>,
}

impl MockMcp {
    pub async fn start() -> Self {
        let tools: Value =
            serde_json::from_str(include_str!("../../testdata/robinhood/tools.json")).unwrap();
        let venue = Arc::new(Mutex::new(Venue {
            tools: tools["tools"].as_array().unwrap().clone(),
            // Another account's order, visible to the token.
            orders: vec![json!({"account_id": OTHER, "order_id": "RHO-OTHER",
                "client_order_id": "foreign-order", "symbol": "SECRET", "side": "buy",
                "quantity": "500", "filled_quantity": "500", "status": "filled",
                "executions": [{"execution_id": "RH-OTHER", "side": "buy", "quantity": "500",
                    "price": "10.00", "fee": "0.00", "executed_at": "2026-11-20T15:00:00Z"}]})],
            ..Venue::default()
        }));
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(Rpc(venue.clone()))
            .mount(&server)
            .await;
        Self { server, venue }
    }

    pub fn config(&self) -> McpConfig {
        McpConfig {
            server_url: format!("{}/mcp/trading", self.server.uri()),
            manifest: manifest(),
            bearer_token: TOKEN.into(),
            account_scope: SCOPE.into(),
        }
    }

    pub async fn adapter(&self) -> RobinhoodMcpAdapter {
        RobinhoodMcpAdapter::connect(self.config()).await.unwrap()
    }

    pub fn calls(&self, name: &str) -> usize {
        let v = self.venue.lock().unwrap();
        v.calls.iter().filter(|c| *c == name).count()
    }
}

pub struct McpDriver<'a>(pub &'a MockMcp);

#[async_trait::async_trait]
impl ScenarioDriver for McpDriver<'_> {
    async fn induce_partial(&mut self, cid: &str) {
        self.0.venue.lock().unwrap().fill(cid, 16, "50.00");
    }
    async fn induce_cancel_race(&mut self, cid: &str) {
        self.0.venue.lock().unwrap().cancel_race = Some(cid.into());
    }
    async fn induce_unknown_write(&mut self) {
        self.0.venue.lock().unwrap().lose_next_write = true;
    }
    async fn venue_submissions(&mut self, cid: &str) -> usize {
        let v = self.0.venue.lock().unwrap();
        v.orders
            .iter()
            .filter(|o| o["client_order_id"] == cid)
            .count()
    }
    async fn induce_disconnect(&mut self, cid: &str) {
        let mut v = self.0.venue.lock().unwrap();
        v.fill(cid, 10, "50.01");
        v.fail_next_read = true;
    }
    async fn induce_throttle(&mut self) -> bool {
        self.0.venue.lock().unwrap().throttle_next_read = true;
        true
    }
    async fn induce_fee_correction(&mut self) -> bool {
        false
    }
    async fn inject_foreign_data(&mut self) -> Vec<String> {
        // Seeded at start; the mock serves it with every read.
        vec!["foreign-order".into(), "SECRET".into(), "RH-OTHER".into()]
    }
    async fn expire_auth(&mut self) -> bool {
        self.0.venue.lock().unwrap().revoked = true;
        true
    }
}
