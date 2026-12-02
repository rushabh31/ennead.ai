//! Mock Alpaca paper: wiremock REST plus a tokio-tungstenite trade_updates server, both built
//! from the hand-authored recordings in testdata/alpaca.
//!
//! It follows Alpaca's documented behaviour where the desk's safety depends on it (all of it
//! checked against mocks only, never against the real service):
//! - DELETE answers 204 and the order goes to `pending_cancel`; it is `canceled` only later,
//!   with a `canceled` trade update (after `cancel_settle`, or never while `hold_cancels`).
//!   A fill can still arrive in between (`fill_after_cancel`).
//! - PATCH creates a new order with a new id (`replaces` / `replaced_by`) and answers with it;
//!   the old order reports `replaced` on the stream. While `hold_replaces`, the old order stays
//!   `pending_replace` until `settle_replace` or `reject_replace` (`order_replace_rejected`).
//! - PATCH and DELETE of an order that is no longer open answer 422.
//! - A sell for more shares than are held and not already held by open sell orders answers
//!   403 "insufficient qty available".
//! - A second POST under a client order id the venue holds answers 422 "must be unique".
//! - FILL activity ids are not the stream's `execution_id`; both carry the order's cumulative
//!   filled quantity (`cum_qty`, `order.filled_qty`).
//! - 429 carries `X-RateLimit-Reset` (and `Retry-After` on reads).
//! - `GET /v2/clock` answers with an Eastern offset (`-05:00`), as the real endpoint does.
use crate::alpaca::{
    AlpacaConfig, AlpacaCredentials, AlpacaLiveConfig, AlpacaPaperAdapter, AlpacaVenue,
};
use crate::conformance::ScenarioDriver;
use chrono::Utc;
use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::Message;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

pub const KEY: &str = "PKTESTKEY";
pub const SECRET: &str = "test-secret";

fn recording(text: &str) -> Value {
    serde_json::from_str::<Value>(text).unwrap()["body"].clone()
}
macro_rules! rec {
    ($name:literal) => {
        recording(include_str!(concat!("../../testdata/alpaca/", $name)))
    };
}

/// Statuses of an order the venue still works.
pub const OPEN: &[&str] = &[
    "new",
    "accepted",
    "pending_new",
    "partially_filled",
    "held",
    "pending_cancel",
    "pending_replace",
];

#[derive(Default)]
pub struct Venue {
    /// When set, `GET /v2/account` reports cash that follows the fills (a buy lowers it, a sell
    /// raises it by quantity x price), as a real venue's does. Default off: the recorded cash.
    pub track_cash: bool,
    /// The cash the fills have moved so far (read only when `track_cash` is set).
    pub cash_delta: rust_decimal::Decimal,
    pub orders: Vec<Value>,
    /// Orders of another API key. Never served to KEY.
    pub foreign: Vec<Value>,
    pub activities: Vec<Value>,
    /// Non-trade FEE activities.
    pub fees: Vec<Value>,
    pub auth_expired: bool,
    pub throttle_next_read: bool,
    /// The next write answers 429 with only `X-RateLimit-Reset` (epoch seconds) set.
    pub throttle_next_write: Option<i64>,
    /// The next `n` writes (POST, PATCH, DELETE) answer 429 with `X-RateLimit-Reset` one second
    /// ahead of the venue clock, then writes succeed again.
    pub throttle_writes: u32,
    pub lose_next_write: bool,
    /// Lookups by client order id answer "not found", as a venue that is behind would.
    pub hide_lookups: bool,
    pub cancel_race: Option<String>,
    /// The next POST is refused with this `(status, code, message)`.
    pub refuse_next_post: Option<(u16, u64, String)>,
    /// The next PATCH is refused with this `(status, code, message)`.
    pub refuse_next_patch: Option<(u16, u64, String)>,
    /// Canceled orders stay `pending_cancel` until [`Venue::settle_cancel`].
    pub hold_cancels: bool,
    /// How long a cancel takes to settle when not held.
    pub cancel_settle: Duration,
    /// After the next DELETE of this client order id answers 204, the rest of the order fills
    /// after the delay, at the price, and the order ends `filled` (never `canceled`).
    pub fill_after_cancel: Option<(String, Duration, String)>,
    /// Replaced orders stay `pending_replace` until [`Venue::settle_replace`].
    pub hold_replaces: bool,
    /// Sells for more than the available shares are allowed (default: refused with 403).
    pub allow_oversell: bool,
    /// An order may trade against an open opposite-side order of the same symbol (default:
    /// refused with 403 "potential wash trade detected", as the real venue does).
    pub allow_wash_trades: bool,
    /// The account allows short sales (configurations report `no_shorting: false`).
    pub shorting_allowed: bool,
    /// Stream fill events carry the order's cumulative quantity and average price in `qty` and
    /// `price`, not the execution's own.
    pub cumulative_stream_fields: bool,
    /// The venue rounds an order's `filled_avg_price` to this many decimals (the real one does).
    pub average_dp: Option<u32>,
    /// The raw `GET /v2/positions` body, whatever its shape (default: the held shares of the
    /// recorded position, if any). For fractional, short and unmapped-symbol positions, and for
    /// malformed bodies.
    pub positions_body: Option<Value>,
    /// The symbols `GET /v2/positions` reports for the held shares (each with the held quantity).
    /// Default `None`: the one recorded `KITE` position, as before (LS2-11).
    pub held_symbols: Option<Vec<String>>,
    /// The venue is closed: `GET /v2/clock` answers `is_open: false` (default open).
    pub market_closed: bool,
    /// The raw `GET /v2/clock` body (default: Eastern-offset times, as the real endpoint sends).
    pub clock_body: Option<Value>,
    pub posts: Vec<Value>,
    /// Bodies of every PATCH, by venue order id.
    pub patches: Vec<(String, Value)>,
    /// "METHOD /path?query" of every request.
    pub requests: Vec<String>,
    pub next_id: u32,
    push: Option<broadcast::Sender<Push>>,
}

impl Venue {
    fn id(&mut self) -> String {
        self.next_id += 1;
        format!("00000000-0000-4000-8000-{:012}", self.next_id)
    }

    fn push(&self, message: &Value) {
        if let Some(push) = &self.push {
            let _ = push.send(Push::Message(message.to_string()));
        }
    }

    /// The first order submitted under this client order id (the root of its chain).
    pub fn order_by_client_id(&mut self, cid: &str) -> &mut Value {
        self.orders
            .iter_mut()
            .find(|o| o["client_order_id"] == cid)
            .expect("unknown order in mock")
    }

    fn index_by_id(&self, id: &str) -> Option<usize> {
        self.orders.iter().position(|o| o["id"] == id)
    }

    /// The newest order of the chain that started with this client order id.
    pub fn current_index(&self, cid: &str) -> usize {
        let mut i = self
            .orders
            .iter()
            .position(|o| o["client_order_id"] == cid)
            .expect("unknown order in mock");
        while let Some(next) = self.orders[i]["replaced_by"].as_str() {
            i = self.index_by_id(next).expect("replacement in mock");
        }
        i
    }

    /// The newest order of the chain that started with this client order id.
    pub fn current(&mut self, cid: &str) -> &mut Value {
        let i = self.current_index(cid);
        &mut self.orders[i]
    }

    /// Venue order ids that are still open.
    pub fn open_orders(&self) -> Vec<Value> {
        self.orders
            .iter()
            .filter(|o| OPEN.contains(&o["status"].as_str().unwrap_or_default()))
            .cloned()
            .collect()
    }

    /// Shares held, from the executions.
    pub fn held(&self) -> i64 {
        self.activities
            .iter()
            .map(|a| {
                let q: i64 = a["qty"].as_str().unwrap().parse().unwrap_or(0);
                if a["side"] == "buy" {
                    q
                } else {
                    -q
                }
            })
            .sum()
    }

    /// Shares still to sell on open sell orders.
    fn held_for_sells(&self) -> i64 {
        self.open_orders()
            .iter()
            .filter(|o| o["side"] == "sell")
            .map(|o| qty(&o["qty"]) - qty(&o["filled_qty"]))
            .sum()
    }

    /// Fills `qty` shares of the current order of the chain started by `cid`; records the
    /// activity and returns the matching stream message. The activity's id is not the stream's
    /// execution id, as nothing documents that they match.
    pub fn fill(&mut self, cid: &str, qty_now: i64, price: &str) -> Value {
        let n = self.activities.len() + 1;
        let exec = format!("00000000-0000-4000-8000-{:012}", 900 + n);
        let order = self.current(cid);
        let side = order["side"].clone();
        let total = qty(&order["qty"]);
        let filled = qty(&order["filled_qty"]) + qty_now;
        let order_id = order["id"].clone();
        let status = if filled == total {
            "filled"
        } else {
            "partially_filled"
        };
        // Volume-weighted average of this fill and the earlier ones, as the venue reports it.
        let dec = |v: &Value| {
            v.as_str()
                .unwrap()
                .parse::<rust_decimal::Decimal>()
                .unwrap()
        };
        let mut shares = rust_decimal::Decimal::from(qty_now);
        let mut notional = dec(&json!(price)) * shares;
        for a in self.activities.iter().filter(|a| a["order_id"] == order_id) {
            notional += dec(&a["qty"]) * dec(&a["price"]);
            shares += dec(&a["qty"]);
        }
        let mut avg = notional / shares;
        if let Some(dp) = self.average_dp {
            avg = avg.round_dp(dp);
        }
        let avg = avg.normalize().to_string();
        let moved = dec(&json!(price)) * rust_decimal::Decimal::from(qty_now);
        if side == "buy" {
            self.cash_delta -= moved;
        } else {
            self.cash_delta += moved;
        }
        let order = self.current(cid);
        order["filled_avg_price"] = json!(avg);
        order["filled_qty"] = json!(filled.to_string());
        if !matches!(
            order["status"].as_str(),
            Some("pending_cancel" | "pending_replace" | "canceled")
        ) || status == "filled"
        {
            order["status"] = json!(status);
        }
        let order = order.clone();

        let mut activity = rec!("activity_fill.json");
        activity["id"] = json!(format!(
            "2026112010{n:07}::00000000-0000-4000-9000-{:012}",
            n
        ));
        activity["order_id"] = order["id"].clone();
        activity["qty"] = json!(qty_now.to_string());
        activity["cum_qty"] = json!(filled.to_string());
        activity["leaves_qty"] = json!((total - filled).to_string());
        activity["price"] = json!(price);
        activity["side"] = order["side"].clone();
        activity["symbol"] = order["symbol"].clone();
        activity["order_status"] = json!(status);
        activity["type"] = json!(if status == "filled" {
            "fill"
        } else {
            "partial_fill"
        });
        self.activities.push(activity);

        let mut update = rec!("trade_update.json");
        update["data"]["event"] = json!(if status == "filled" {
            "fill"
        } else {
            "partial_fill"
        });
        update["data"]["execution_id"] = json!(exec);
        if self.cumulative_stream_fields {
            update["data"]["qty"] = json!(filled.to_string());
            update["data"]["price"] = order["filled_avg_price"].clone();
        } else {
            update["data"]["qty"] = json!(qty_now.to_string());
            update["data"]["price"] = json!(price);
        }
        update["data"]["order"] = order;
        update
    }

    /// A fractional trade of an order the desk never sent (bought in another app).
    pub fn foreign_fractional_fill(&mut self, symbol: &str, qty: &str) {
        let n = self.activities.len() + 1;
        let mut activity = rec!("activity_fill.json");
        activity["id"] = json!(format!("2026112010{n:07}::fractional-{n}"));
        activity["order_id"] = json!(format!("00000000-0000-4000-7000-{n:012}"));
        activity["qty"] = json!(qty);
        activity["cum_qty"] = json!(qty);
        activity["leaves_qty"] = json!("0");
        activity["symbol"] = json!(symbol);
        activity["order_status"] = json!("filled");
        activity["type"] = json!("fill");
        self.activities.push(activity);
    }

    /// A FEE activity charging `amount` on `date` (YYYY-MM-DD): a regulatory fee naming the sold
    /// symbol and no execution, as Alpaca's SEC/TAF fees do. Returns its activity id.
    pub fn charge_fee(&mut self, date: &str, symbol: &str, amount: &str) -> String {
        let n = self.fees.len() + 1;
        let id = format!("{}000000000::fee-{n}", date.replace('-', ""));
        self.fees
            .push(json!({"id": id, "activity_type": "FEE", "date": date,
            "net_amount": format!("-{amount}"), "symbol": symbol, "description": "TAF fee",
            "status": "executed"}));
        id
    }

    /// The venue cancels a fee activity it charged.
    pub fn cancel_fee(&mut self, id: &str) {
        let fee = self.fees.iter_mut().find(|f| f["id"] == id).expect("fee");
        fee["status"] = json!("canceled");
    }

    /// Ends a pending cancel: the order is `canceled` and the stream says so.
    pub fn settle_cancel(&mut self, cid: &str) {
        let i = self.current_index(cid);
        if self.orders[i]["status"] != "pending_cancel" {
            return;
        }
        self.orders[i]["status"] = json!("canceled");
        let message = update("canceled", &self.orders[i]);
        self.push(&message);
    }

    /// Ends a pending replace: the old order is `replaced` and the new one `new`.
    pub fn settle_replace(&mut self, cid: &str) {
        let Some(old) = self.pending_replace(cid) else {
            return;
        };
        let new_id = self.orders[old]["pending_replacement"]
            .as_str()
            .unwrap()
            .to_string();
        let new = self.index_by_id(&new_id).unwrap();
        self.orders[new]["status"] = json!("new");
        self.orders[old]["status"] = json!("replaced");
        self.orders[old]["replaced_by"] = json!(new_id);
        self.orders[old]["pending_replacement"] = Value::Null;
        let message = update("replaced", &self.orders[old]);
        self.push(&message);
    }

    /// Refuses a pending replace: the old order works on, the new one never existed for trading.
    pub fn reject_replace(&mut self, cid: &str) {
        let Some(old) = self.pending_replace(cid) else {
            return;
        };
        let new_id = self.orders[old]["pending_replacement"]
            .as_str()
            .unwrap()
            .to_string();
        let new = self.index_by_id(&new_id).unwrap();
        self.orders[new]["status"] = json!("rejected");
        let filled = qty(&self.orders[old]["filled_qty"]);
        self.orders[old]["status"] = json!(if filled > 0 {
            "partially_filled"
        } else {
            "new"
        });
        self.orders[old]["pending_replacement"] = Value::Null;
        let message = update("order_replace_rejected", &self.orders[old]);
        self.push(&message);
    }

    fn pending_replace(&self, cid: &str) -> Option<usize> {
        let i = self.current_index(cid);
        (self.orders[i]["status"] == "pending_replace").then_some(i)
    }
}

fn qty(v: &Value) -> i64 {
    v.as_str().and_then(|s| s.parse().ok()).unwrap_or(0)
}

pub fn update(event: &str, order: &Value) -> Value {
    json!({"stream": "trade_updates", "data": {"event": event, "order": order,
        "timestamp": "2026-11-20T15:12:00Z"}})
}

#[derive(Clone)]
pub enum Push {
    Message(String),
    Drop,
}

struct Rest(Arc<Mutex<Venue>>);

fn error(status: u16, code: u64, message: &str) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_json(json!({"code": code, "message": message}))
}

/// Runs `f` on the venue after `delay`, off the responder (as the venue's own clock would).
fn later(venue: &Arc<Mutex<Venue>>, delay: Duration, f: impl FnOnce(&mut Venue) + Send + 'static) {
    let venue = venue.clone();
    std::thread::spawn(move || {
        std::thread::sleep(delay);
        f(&mut venue.lock().unwrap());
    });
}

impl Respond for Rest {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let mut v = self.0.lock().unwrap();
        let method = req.method.as_str().to_string();
        let path = req.url.path().to_string();
        v.requests.push(match req.url.query() {
            Some(q) => format!("{method} {path}?{q}"),
            None => format!("{method} {path}"),
        });
        let header = |n: &str| req.headers.get(n).and_then(|h| h.to_str().ok());
        if v.auth_expired
            || header("APCA-API-KEY-ID") != Some(KEY)
            || header("APCA-API-SECRET-KEY") != Some(SECRET)
        {
            return error(401, 40110000, "request is not authorized");
        }
        if method == "GET" && v.throttle_next_read {
            v.throttle_next_read = false;
            return error(429, 42910000, "too many requests").insert_header("Retry-After", "2");
        }
        if method != "GET" && v.throttle_writes > 0 {
            v.throttle_writes -= 1;
            let reset = Utc::now().timestamp() + 1;
            return error(429, 42910000, "rate limit exceeded")
                .insert_header("X-RateLimit-Limit", "200")
                .insert_header("X-RateLimit-Remaining", "0")
                .insert_header("X-RateLimit-Reset", reset.to_string().as_str());
        }
        if method != "GET" {
            if let Some(reset) = v.throttle_next_write.take() {
                return error(429, 42910000, "rate limit exceeded")
                    .insert_header("X-RateLimit-Limit", "200")
                    .insert_header("X-RateLimit-Remaining", "0")
                    .insert_header("X-RateLimit-Reset", reset.to_string().as_str());
            }
        }
        let query = |k: &str| {
            req.url
                .query_pairs()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.into_owned())
        };
        let ok = |body: Value| ResponseTemplate::new(200).set_body_json(body);
        let order_id = path.strip_prefix("/v2/orders/").map(str::to_string);
        match (method.as_str(), path.as_str()) {
            ("GET", "/v2/account") => {
                let mut account = rec!("account.json");
                if v.track_cash {
                    let base: rust_decimal::Decimal = account["cash"]
                        .as_str()
                        .and_then(|c| c.parse().ok())
                        .unwrap_or_default();
                    account["cash"] = json!((base + v.cash_delta).to_string());
                }
                ok(account)
            }
            ("GET", "/v2/account/configurations") => ok(json!({"dtbp_check": "entry",
                "trade_confirm_email": "all", "suspend_trade": false, "no_shorting": !v.shorting_allowed,
                "fractional_trading": true, "max_margin_multiplier": "1",
                "pdt_check": "entry"})),
            ("GET", "/v2/clock") => match v.clock_body.clone() {
                Some(body) => ok(body),
                None if v.market_closed => ok(json!({
                    "timestamp": "2026-12-01T17:30:00-05:00", "is_open": false,
                    "next_open": "2026-12-02T09:30:00-05:00",
                    "next_close": "2026-12-02T16:00:00-05:00"})),
                None => ok(json!({
                    "timestamp": "2026-12-01T11:00:00-05:00", "is_open": true,
                    "next_open": "2026-12-02T09:30:00-05:00",
                    "next_close": "2026-12-01T16:00:00-05:00"})),
            },
            ("GET", "/v2/positions") if v.positions_body.is_some() => {
                ok(v.positions_body.clone().unwrap_or_default())
            }
            ("GET", "/v2/positions") => {
                let held = v.held();
                if held == 0 {
                    ok(json!([]))
                } else {
                    let one = |symbol: Option<&String>| {
                        let mut p = rec!("position.json");
                        p["qty"] = json!(held.to_string());
                        if let Some(symbol) = symbol {
                            p["symbol"] = json!(symbol);
                        }
                        p
                    };
                    match &v.held_symbols {
                        None => ok(json!([one(None)])),
                        Some(symbols) => {
                            ok(Value::Array(symbols.iter().map(|s| one(Some(s))).collect()))
                        }
                    }
                }
            }
            ("GET", "/v2/orders") => ok(json!(v.open_orders())),
            ("GET", "/v2/orders:by_client_order_id") => {
                let cid = query("client_order_id").unwrap_or_default();
                match v
                    .orders
                    .iter()
                    .find(|o| !v.hide_lookups && o["client_order_id"] == cid.as_str())
                {
                    Some(o) => ok(o.clone()),
                    None => error(404, 40410000, "order not found"),
                }
            }
            ("GET", "/v2/account/activities/FILL") => {
                let size: usize = query("page_size")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(100);
                let start = match query("page_token") {
                    Some(t) => v
                        .activities
                        .iter()
                        .position(|a| a["id"] == t.as_str())
                        .map_or(v.activities.len(), |i| i + 1),
                    None => 0,
                };
                let page: Vec<_> = v
                    .activities
                    .iter()
                    .skip(start)
                    .take(size)
                    .cloned()
                    .collect();
                ok(json!(page))
            }
            ("GET", "/v2/account/activities/FEE") => {
                let size: usize = query("page_size")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(100);
                let start = match query("page_token") {
                    Some(t) => v
                        .fees
                        .iter()
                        .position(|a| a["id"] == t.as_str())
                        .map_or(v.fees.len(), |i| i + 1),
                    None => 0,
                };
                let page: Vec<_> = v.fees.iter().skip(start).take(size).cloned().collect();
                ok(json!(page))
            }
            ("POST", "/v2/orders") => {
                let body: Value = serde_json::from_slice(&req.body).unwrap();
                v.posts.push(body.clone());
                if let Some((status, code, message)) = v.refuse_next_post.take() {
                    return error(status, code, &message);
                }
                if v.orders
                    .iter()
                    .any(|o| o["client_order_id"] == body["client_order_id"])
                {
                    return error(422, 40010001, "client_order_id must be unique");
                }
                // Observed on the real paper run (2026-12-01): a sell stop while the same
                // symbol's buy limit was still partly filled and working was refused.
                if !v.allow_wash_trades
                    && v.orders.iter().any(|o| {
                        OPEN.contains(&o["status"].as_str().unwrap_or_default())
                            && o["symbol"] == body["symbol"]
                            && o["side"] != body["side"]
                    })
                {
                    return error(
                        403,
                        40310000,
                        "potential wash trade detected. use complex orders",
                    );
                }
                if body["side"] == "sell" && !v.allow_oversell {
                    let wanted = qty(&body["qty"]);
                    let available = v.held() - v.held_for_sells();
                    if wanted > available {
                        return error(
                            403,
                            40310000,
                            &format!(
                                "insufficient qty available for order (requested: {wanted}, available: {available})"
                            ),
                        );
                    }
                }
                let mut order = rec!("order.json");
                for (k, val) in body.as_object().unwrap() {
                    order[k.as_str()] = val.clone();
                }
                order["id"] = json!(v.id());
                v.orders.push(order.clone());
                if v.lose_next_write {
                    v.lose_next_write = false;
                    return ok(order).set_delay(Duration::from_secs(3));
                }
                ok(order)
            }
            ("GET", _) if order_id.is_some() => {
                let id = order_id.unwrap();
                match v.orders.iter().find(|o| o["id"] == id.as_str()) {
                    Some(o) => ok(o.clone()),
                    None => error(404, 40410000, "order not found"),
                }
            }
            ("DELETE", _) if order_id.is_some() => {
                let id = order_id.unwrap();
                let Some(i) = v.index_by_id(&id) else {
                    return error(404, 40410000, "order not found");
                };
                let cid = v.orders[i]["client_order_id"].as_str().unwrap().to_string();
                if v.cancel_race.as_deref() == Some(cid.as_str()) {
                    v.cancel_race = None;
                    let total = qty(&v.orders[i]["qty"]);
                    let done = qty(&v.orders[i]["filled_qty"]);
                    v.fill(&cid, total - done, "50.05");
                }
                let status = v.orders[i]["status"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                if status == "pending_cancel" {
                    return ResponseTemplate::new(204);
                }
                if !OPEN.contains(&status.as_str()) {
                    return error(422, 42210000, "order is not cancelable");
                }
                v.orders[i]["status"] = json!("pending_cancel");
                if let Some((race, delay, price)) = v.fill_after_cancel.clone() {
                    if race == cid {
                        v.fill_after_cancel = None;
                        let venue = self.0.clone();
                        later(&venue, delay, move |v| {
                            let i = v.current_index(&cid);
                            let rest = qty(&v.orders[i]["qty"]) - qty(&v.orders[i]["filled_qty"]);
                            let message = v.fill(&cid, rest, &price);
                            v.push(&message);
                        });
                        return ResponseTemplate::new(204);
                    }
                }
                if !v.hold_cancels {
                    let delay = v.cancel_settle;
                    later(&self.0, delay, move |v| v.settle_cancel(&cid));
                }
                ResponseTemplate::new(204)
            }
            ("PATCH", _) if order_id.is_some() => {
                let id = order_id.unwrap();
                let body: Value = serde_json::from_slice(&req.body).unwrap();
                v.patches.push((id.clone(), body.clone()));
                let Some(i) = v.index_by_id(&id) else {
                    return error(404, 40410000, "order not found");
                };
                if let Some((status, code, message)) = v.refuse_next_patch.take() {
                    return error(status, code, &message);
                }
                let status = v.orders[i]["status"].as_str().unwrap_or_default();
                if !["new", "accepted", "partially_filled", "held"].contains(&status) {
                    return error(422, 42210000, "order is not open");
                }
                let mut new = v.orders[i].clone();
                let new_id = v.id();
                new["id"] = json!(new_id);
                new["client_order_id"] = json!(format!("venue-generated-{new_id}"));
                for field in ["qty", "stop_price", "limit_price"] {
                    if !body[field].is_null() {
                        new[field] = body[field].clone();
                    }
                }
                new["replaces"] = json!(id);
                new["replaced_by"] = Value::Null;
                if v.hold_replaces {
                    new["status"] = json!("pending_new");
                    v.orders[i]["status"] = json!("pending_replace");
                    v.orders[i]["pending_replacement"] = json!(new_id);
                    v.orders.push(new.clone());
                    return ok(new);
                }
                new["status"] = json!("new");
                v.orders[i]["status"] = json!("replaced");
                v.orders[i]["replaced_by"] = json!(new_id);
                v.orders.push(new.clone());
                let message = update("replaced", &v.orders[i]);
                v.push(&message);
                ok(new)
            }
            _ => error(404, 40410000, "no such endpoint"),
        }
    }
}

async fn serve_stream(
    listener: tokio::net::TcpListener,
    venue: Arc<Mutex<Venue>>,
    push: broadcast::Sender<Push>,
) {
    while let Ok((tcp, _)) = listener.accept().await {
        let venue = venue.clone();
        let mut rx = push.subscribe();
        tokio::spawn(async move {
            let Ok(mut ws) = tokio_tungstenite::accept_async(tcp).await else {
                return;
            };
            let Some(Ok(Message::Text(auth))) = ws.next().await else {
                return;
            };
            let auth: Value = serde_json::from_str(auth.as_str()).unwrap();
            let good = auth["action"] == "auth"
                && auth["key"] == KEY
                && auth["secret"] == SECRET
                && !venue.lock().unwrap().auth_expired;
            let status = if good { "authorized" } else { "unauthorized" };
            let reply = json!({"stream": "authorization",
                "data": {"status": status, "action": "authenticate"}});
            // Paper trade_updates arrive as binary frames.
            let binary = |v: &Value| Message::Binary(v.to_string().into_bytes().into());
            if ws.send(binary(&reply)).await.is_err() || !good {
                return;
            }
            let Some(Ok(Message::Text(listen))) = ws.next().await else {
                return;
            };
            let listen: Value = serde_json::from_str(listen.as_str()).unwrap();
            assert_eq!(listen["action"], "listen");
            assert_eq!(listen["data"]["streams"], json!(["trade_updates"]));
            let ack = json!({"stream": "listening", "data": {"streams": ["trade_updates"]}});
            if ws.send(binary(&ack)).await.is_err() {
                return;
            }
            loop {
                tokio::select! {
                    pushed = rx.recv() => match pushed {
                        Ok(Push::Message(m)) => {
                            let frame = Message::Binary(m.into_bytes().into());
                            if ws.send(frame).await.is_err() { return; }
                        }
                        // Drop the TCP connection without a close handshake.
                        _ => return,
                    },
                    incoming = ws.next() => if !matches!(incoming, Some(Ok(_))) { return; },
                }
            }
        });
    }
}

pub struct MockAlpaca {
    pub rest: MockServer,
    pub stream_url: String,
    pub venue: Arc<Mutex<Venue>>,
    pub push: broadcast::Sender<Push>,
}

impl MockAlpaca {
    pub async fn start() -> Self {
        let (push, _) = broadcast::channel(256);
        let venue = Arc::new(Mutex::new(Venue {
            cancel_settle: Duration::from_millis(20),
            push: Some(push.clone()),
            ..Venue::default()
        }));
        let rest = MockServer::start().await;
        Mock::given(any())
            .respond_with(Rest(venue.clone()))
            .mount(&rest)
            .await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let stream_url = format!("ws://{}/stream", listener.local_addr().unwrap());
        tokio::spawn(serve_stream(listener, venue.clone(), push.clone()));
        Self {
            rest,
            stream_url,
            venue,
            push,
        }
    }

    pub fn config(&self) -> AlpacaConfig {
        AlpacaConfig {
            base_url: self.rest.uri(),
            stream_url: self.stream_url.clone(),
            key_id: KEY.into(),
            secret: SECRET.into(),
            allow_non_paper_host_for_tests: true,
            // The scenarios trade the fixture instrument under its own ticker.
            symbol_map: [("KITE".to_string(), "KITE".to_string())].into(),
        }
    }

    pub fn adapter(&self) -> AlpacaPaperAdapter {
        AlpacaPaperAdapter::new(self.config()).unwrap()
    }

    /// The live arm pointed at this mock (loopback, live-venue credentials). The symbol map is
    /// the identity map of the fixture instrument, as in [`MockAlpaca::config`].
    pub fn live_config(&self) -> AlpacaLiveConfig {
        self.live_config_with_map([("KITE".to_string(), "KITE".to_string())].into())
    }

    /// [`MockAlpaca::live_config`] with another symbol map.
    pub fn live_config_with_map(
        &self,
        symbol_map: std::collections::BTreeMap<String, String>,
    ) -> AlpacaLiveConfig {
        AlpacaLiveConfig {
            base_url: self.rest.uri(),
            stream_url: self.stream_url.clone(),
            ..AlpacaLiveConfig::new(
                AlpacaCredentials::new(AlpacaVenue::Live, KEY.into(), SECRET.into()),
                symbol_map,
            )
        }
    }

    pub fn live_adapter(&self) -> AlpacaPaperAdapter {
        AlpacaPaperAdapter::new_live(self.live_config()).unwrap()
    }

    pub fn send(&self, message: &Value) {
        let _ = self.push.send(Push::Message(message.to_string()));
    }

    pub fn drop_streams(&self) {
        let _ = self.push.send(Push::Drop);
    }

    /// Orders the venue still works (for "nothing left open" checks at the end of a proof).
    pub fn open_orders(&self) -> Vec<Value> {
        self.venue.lock().unwrap().open_orders()
    }
}

pub struct AlpacaDriver<'a>(pub &'a MockAlpaca);

#[async_trait::async_trait]
impl ScenarioDriver for AlpacaDriver<'_> {
    async fn induce_partial(&mut self, cid: &str) {
        let message = self.0.venue.lock().unwrap().fill(cid, 16, "50.00");
        self.0.send(&message);
    }
    async fn induce_cancel_race(&mut self, cid: &str) {
        self.0.venue.lock().unwrap().cancel_race = Some(cid.into());
    }
    async fn induce_unknown_write(&mut self) {
        self.0.venue.lock().unwrap().lose_next_write = true;
    }
    /// Orders the venue holds under this client order id (a refused duplicate is not one).
    async fn venue_submissions(&mut self, cid: &str) -> usize {
        let v = self.0.venue.lock().unwrap();
        v.orders
            .iter()
            .filter(|o| o["client_order_id"] == cid)
            .count()
    }
    async fn induce_disconnect(&mut self, cid: &str) {
        self.0.drop_streams();
        // Filled while the stream is down: only the activities endpoint knows.
        self.0.venue.lock().unwrap().fill(cid, 10, "50.01");
    }
    async fn induce_throttle(&mut self) -> bool {
        self.0.venue.lock().unwrap().throttle_next_read = true;
        true
    }
    async fn induce_fee_correction(&mut self) -> bool {
        false
    }
    async fn inject_foreign_data(&mut self) -> Vec<String> {
        // Alpaca scopes by API key: another key's order is simply not visible.
        let mut order = rec!("order.json");
        order["client_order_id"] = json!("foreign-order");
        self.0.venue.lock().unwrap().foreign.push(order);
        vec!["foreign-order".into()]
    }
    async fn expire_auth(&mut self) -> bool {
        self.0.venue.lock().unwrap().auth_expired = true;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alpaca::read_live_positions;

    /// LS2-11: the held symbols are the test's choice; the default is still `KITE`.
    #[tokio::test]
    async fn held_symbols_are_set_by_the_test_and_default_to_kite() {
        let mock = MockAlpaca::start().await;
        let cfg = mock.live_config();
        mock.venue
            .lock()
            .unwrap()
            .activities
            .push(json!({"qty": "3", "side": "buy"}));
        let symbols = |positions: Vec<crate::alpaca::AlpacaLivePosition>| -> Vec<(String, String)> {
            positions
                .into_iter()
                .map(|p| (p.symbol, p.qty.to_string()))
                .collect()
        };
        let got = symbols(read_live_positions(&cfg).await.unwrap());
        assert_eq!(got, vec![("KITE".to_string(), "3".to_string())]);
        mock.venue.lock().unwrap().held_symbols = Some(vec!["AAPL".into(), "MSFT".into()]);
        let got = symbols(read_live_positions(&cfg).await.unwrap());
        assert_eq!(
            got,
            vec![
                ("AAPL".to_string(), "3".to_string()),
                ("MSFT".to_string(), "3".to_string())
            ]
        );
    }
}
