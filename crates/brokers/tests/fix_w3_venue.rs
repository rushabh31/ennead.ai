//! W3-VENUE: what the adapter reports after a restart (R-A 2), the paper account's short-sale
//! setting as it changes (R-A 10), a fee activity's own time, and quote condition codes (R-E 9).
//! All against local mocks; nothing here touches a real host.
#![cfg(feature = "testkit")]
mod support;

use brokers::alpaca::AlpacaPaperAdapter;
use brokers::alpaca_data::{AlpacaDataClient, AlpacaDataConfig, AlpacaDataVenue, DataFeed};
use brokers::BrokerAdapter;
use chrono::{DateTime, Utc};
use domain::time::FixedClock;
use serde_json::json;
use std::sync::Arc;
use support::alpaca::MockAlpaca;
use support::{entry, DEADLINE};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// R-A 2: a fresh adapter (as after a restart) knows no intent. A position in a ticker the map
/// also covers is still attributed to the mapped desk symbol, but it carries the venue's own
/// symbol, never renamed, for the comparison to use.
#[tokio::test]
async fn a_fresh_adapter_reports_a_position_under_the_venue_symbol() {
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    a.submit(&entry("e"), DEADLINE).await;
    mock.venue.lock().unwrap().fill("e", 16, "50.00");

    let mut cfg = mock.config();
    cfg.symbol_map = [("SYN:OTHER".to_string(), "KITE".to_string())].into();
    let restarted = AlpacaPaperAdapter::new(cfg).unwrap();
    let positions = restarted.list_positions().await.unwrap();
    assert_eq!(positions.len(), 1);
    assert_eq!(positions[0].venue_symbol.as_deref(), Some("KITE"));
    assert_eq!(positions[0].venue_key(), "KITE");
    assert_eq!(positions[0].qty, 16);
    // The old field keeps the map's guess for callers that still read it.
    assert_eq!(positions[0].instrument_id, "SYN:OTHER");
    let snapshot = restarted.reconcile().await.unwrap();
    assert_eq!(snapshot.positions[0].venue_key(), "KITE");
}

/// R-A 10: an account that allows shorts is asked again at every read, so the worker's warning
/// can resolve as soon as the setting is corrected.
#[tokio::test]
async fn a_paper_account_that_allows_shorts_is_read_again_until_it_refuses_them() {
    let mock = MockAlpaca::start().await;
    mock.venue.lock().unwrap().shorting_allowed = true;
    let a = mock.adapter();
    assert_eq!(a.read_account().await.unwrap().no_shorting, Some(false));
    assert_eq!(a.read_account().await.unwrap().no_shorting, Some(false));
    mock.venue.lock().unwrap().shorting_allowed = false;
    assert_eq!(a.read_account().await.unwrap().no_shorting, Some(true));
}

/// A FEE activity's own `transaction_time` is carried when the venue sends one, and absent
/// otherwise.
#[tokio::test]
async fn a_fee_activity_carries_its_transaction_time_when_the_venue_sends_one() {
    let mock = MockAlpaca::start().await;
    mock.venue.lock().unwrap().fees = vec![
        json!({"id": "20261120093000000::fee-1", "activity_type": "FEE", "date": "2026-11-20",
               "net_amount": "-0.02", "status": "executed",
               "transaction_time": "2026-11-20T14:30:07.5Z"}),
        json!({"id": "20261120093000000::fee-2", "activity_type": "FEE", "date": "2026-11-20",
               "net_amount": "-0.01", "status": "executed"}),
    ];
    let fees = mock
        .adapter()
        .list_fills(None)
        .await
        .unwrap()
        .fee_corrections;
    let at: DateTime<Utc> = "2026-11-20T14:30:07.5Z".parse().unwrap();
    assert_eq!(fees[0].transaction_time, Some(at));
    assert_eq!(fees[1].transaction_time, None);
    // Absent, it is not serialized: recorded payloads stay as they were.
    assert!(!serde_json::to_string(&fees[1])
        .unwrap()
        .contains("transaction_time"));
}

/// R-E 9: the condition codes of a quote are kept, keyed by its symbol and venue time.
#[tokio::test]
async fn quote_condition_codes_are_kept_beside_the_quote() {
    let (data, trading) = (MockServer::start().await, MockServer::start().await);
    Mock::given(method("GET"))
        .and(path("/v2/stocks/quotes/latest"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            r#"{"quotes":{
              "AAPL":{"t":"2026-12-01T14:59:58Z","ap":189.37,"as":3,"bp":189.3,"bs":1,"c":["R"]},
              "HALT":{"t":"2026-12-01T14:59:50Z","ap":10.1,"as":1,"bp":10,"bs":2,"c":["R","Z"]},
              "MSFT":{"t":"2026-12-01T14:59:51Z","ap":10.1,"as":1,"bp":10,"bs":2}}}"#,
        ))
        .mount(&data)
        .await;
    let now: DateTime<Utc> = "2026-12-01T15:00:00Z".parse().unwrap();
    let cfg = AlpacaDataConfig {
        data_url: data.uri(),
        trading_url: trading.uri(),
        allow_loopback_for_tests: true,
        feed: DataFeed::Iex,
        ..AlpacaDataConfig::new(AlpacaDataVenue::Paper, "PKDATA".into(), "datasecret".into())
    };
    let client = AlpacaDataClient::new(cfg, Arc::new(FixedClock(now))).unwrap();
    assert!(client.quote_conditions().is_empty());
    let symbols: Vec<String> = ["AAPL", "HALT", "MSFT"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let quotes = client.latest_quotes(&symbols).await.unwrap();
    assert_eq!(quotes.len(), 3);
    let conditions = client.quote_conditions();
    let of = |symbol: &str| conditions.iter().find(|c| c.symbol == symbol).unwrap();
    assert_eq!(of("HALT").codes, vec!["R".to_string(), "Z".to_string()]);
    assert_eq!(of("HALT").venue_ts, quotes[1].venue_ts);
    assert_eq!(of("AAPL").codes, vec!["R".to_string()]);
    assert!(of("MSFT").codes.is_empty());
}
