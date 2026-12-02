//! Offline venue mocks. Everything binds 127.0.0.1:0.
#![allow(dead_code)]
#[cfg(feature = "testkit")]
pub mod alpaca;
pub mod mcp;

use brokers::{OrderRequest, SimOrderRole};
use execution::Side;
use rust_decimal_macros::dec;
use std::time::Duration;

pub const DEADLINE: Duration = Duration::from_millis(500);

pub fn entry(client_order_id: &str) -> OrderRequest {
    OrderRequest {
        client_order_id: client_order_id.into(),
        instrument_id: "SYN:KITE".into(),
        symbol: "KITE".into(),
        side: Side::Buy,
        qty: 40,
        order_type: "limit".into(),
        limit_price: Some(dec!(50.05)),
        stop_price: None,
        time_in_force: "day".into(),
        role: SimOrderRole::Entry,
    }
}

pub fn market_exit(client_order_id: &str, qty: i64) -> OrderRequest {
    OrderRequest {
        side: Side::Sell,
        qty,
        order_type: "market".into(),
        limit_price: None,
        role: SimOrderRole::Exit,
        ..entry(client_order_id)
    }
}

pub fn fixture() -> domain::fixture::SessionFixture {
    domain::fixture::SessionFixture::from_json_str(include_str!(
        "../../../../fixtures/earnings-session/session.json"
    ))
    .unwrap()
}

/// The next stream event, failing the test after five seconds.
pub async fn next_event(
    stream: &mut futures::stream::BoxStream<'static, brokers::BrokerEvent>,
) -> brokers::BrokerEvent {
    use futures::StreamExt;
    tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("timed out waiting for a broker event")
        .expect("event stream ended")
}
