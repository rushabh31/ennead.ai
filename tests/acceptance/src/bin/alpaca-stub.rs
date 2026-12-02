//! Test-only Alpaca stub: a standalone process that plays the Alpaca LIVE (or paper) trading API on
//! loopback, for a browser or stack journey (P7b) that cannot take an in-code mock. Built only with
//! `--features stub` (the `brokers/testkit` feature is then on); never part of a release image
//! (`scripts/check-release-features.sh`).
//!
//! It serves the brokers crate's mock Alpaca: `/v2/account`, `/v2/account/configurations`,
//! `/v2/positions`, `/v2/clock`, orders, the activities, and the `trade_updates` WebSocket. A small
//! control API on its own loopback port steers it:
//!
//! - `POST /__stub/fill`  `{"client_order_id": "...", "qty": 5, "price": "189.37", "symbol": "AAPL"}`
//!   fills `qty` shares of the order chain of that client order id and pushes the stream message;
//! - `POST /__stub/drop`  drops every connected stream (the worker must reconnect);
//! - `POST /__stub/set`   `{"market_closed": true, "auth_expired": false, ...}` sets a knob;
//! - `GET  /__stub/log`   `{"requests": [...], "posts": [...]}`: every request the stub received
//!   (`"METHOD /path?query"`) and every order body it was sent.
//!
//! Everything binds `127.0.0.1:0`. The URLs are written to the port file as JSON:
//! `{"base_url", "stream_url", "control_url"}`, the three values a testkit build of the worker and
//! the API read from `DESK_ALPACA_LIVE_BASE_URL` / `DESK_ALPACA_LIVE_STREAM_URL`.
//!
//! Usage: `alpaca-stub --port-file <path>`.
use brokers::testkit::alpaca::MockAlpaca;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let mut port_file: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port-file" => port_file = args.next().map(PathBuf::from),
            other => {
                eprintln!("alpaca-stub: unknown argument {other}");
                std::process::exit(2);
            }
        }
    }
    let Some(port_file) = port_file else {
        eprintln!("usage: alpaca-stub --port-file <path>");
        std::process::exit(2);
    };

    let stub = Arc::new(MockAlpaca::start().await);
    let control = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind the control port");
    let control_url = format!("http://{}", control.local_addr().expect("control address"));
    let info = json!({
        "base_url": stub.rest.uri(),
        "stream_url": stub.stream_url,
        "control_url": control_url,
    });
    // Written last and atomically, so a reader that sees the file sees every URL.
    let tmp = port_file.with_extension("tmp");
    std::fs::write(&tmp, info.to_string()).expect("write the port file");
    std::fs::rename(&tmp, &port_file).expect("publish the port file");
    eprintln!("alpaca-stub: LIVE STUB listening, {info}");

    loop {
        let Ok((socket, _)) = control.accept().await else {
            continue;
        };
        let stub = stub.clone();
        tokio::spawn(async move {
            let _ = serve(socket, &stub).await;
        });
    }
}

/// One HTTP/1.1 request, one JSON response, then the connection closes.
async fn serve(mut socket: TcpStream, stub: &MockAlpaca) -> std::io::Result<()> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let n = socket.read(&mut chunk).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        if buf.len() > 64 * 1024 {
            return Ok(());
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let (method, path) = (
        parts.next().unwrap_or_default().to_owned(),
        parts.next().unwrap_or_default().to_owned(),
    );
    let length = lines
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.trim().parse::<usize>().ok())
        .unwrap_or(0);
    while buf.len() < header_end + length {
        let n = socket.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body: Value = serde_json::from_slice(&buf[header_end..]).unwrap_or(Value::Null);
    let (status, out) = control(stub, &method, &path, &body);
    let payload = out.to_string();
    let reply = format!(
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{payload}",
        payload.len()
    );
    socket.write_all(reply.as_bytes()).await?;
    socket.shutdown().await
}

fn control(stub: &MockAlpaca, method: &str, path: &str, body: &Value) -> (&'static str, Value) {
    match (method, path) {
        ("GET", "/__stub/log") => {
            let v = stub.venue.lock().unwrap();
            ("200 OK", json!({"requests": v.requests, "posts": v.posts}))
        }
        ("POST", "/__stub/drop") => {
            stub.drop_streams();
            ("200 OK", json!({"dropped": true}))
        }
        ("POST", "/__stub/fill") => {
            let (Some(client), Some(qty), Some(price)) = (
                body["client_order_id"].as_str(),
                body["qty"].as_i64(),
                body["price"].as_str(),
            ) else {
                return (
                    "422 Unprocessable Entity",
                    json!({"error": "client_order_id, qty and price are required"}),
                );
            };
            let symbol = body["symbol"].as_str().unwrap_or("AAPL");
            let now = chrono_now();
            let mut v = stub.venue.lock().unwrap();
            if !v.orders.iter().any(|o| o["client_order_id"] == client) {
                return ("404 Not Found", json!({"error": "no such order"}));
            }
            let mut message = v.fill(client, qty, price);
            message["data"]["timestamp"] = json!(now);
            if let Some(a) = v.activities.last_mut() {
                a["transaction_time"] = json!(now);
            }
            let held = v.held();
            v.positions_body = Some(if held == 0 {
                json!([])
            } else {
                json!([{"asset_id": "904837e3-3b76-47ec-b432-046db621571b", "symbol": symbol,
                        "exchange": "NASDAQ", "asset_class": "us_equity", "side": "long",
                        "avg_entry_price": price, "qty": held.to_string(),
                        "qty_available": held.to_string(), "market_value": "0",
                        "cost_basis": "0", "unrealized_pl": "0", "unrealized_plpc": "0",
                        "current_price": price, "lastday_price": price, "change_today": "0"}])
            });
            drop(v);
            stub.send(&message);
            ("200 OK", json!({"filled": qty}))
        }
        ("POST", "/__stub/set") => {
            let mut v = stub.venue.lock().unwrap();
            if let Some(b) = body["market_closed"].as_bool() {
                v.market_closed = b;
            }
            if let Some(b) = body["auth_expired"].as_bool() {
                v.auth_expired = b;
            }
            if let Some(b) = body["shorting_allowed"].as_bool() {
                v.shorting_allowed = b;
            }
            if let Some(n) = body["throttle_writes"].as_u64() {
                v.throttle_writes = n as u32;
            }
            ("200 OK", json!({"ok": true}))
        }
        _ => ("404 Not Found", json!({"error": "unknown control path"})),
    }
}

/// The wall clock as RFC 3339 (the stub stamps its fills with real time, like a venue).
fn chrono_now() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs() as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let (mut y, doy) = (yoe + era * 400, doe - (365 * yoe + yoe / 4 - yoe / 100));
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    if m <= 2 {
        y += 1;
    }
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        now.subsec_millis()
    )
}
