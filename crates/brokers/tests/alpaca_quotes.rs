//! Finding edge slice B: the historical quote sampler against a local mock server and recorded
//! JSON shaped from Alpaca's published docs. They prove the parsing matches our reading of the
//! docs, not that the endpoint behaves so: Alpaca historical quotes have never been called
//! against the real service.
use brokers::alpaca_data::{AlpacaDataClient, AlpacaDataConfig, AlpacaDataVenue, DataFeed};
use brokers::alpaca_quotes::{QuoteHistory, QuoteSample};
use brokers::BrokerError;
use chrono::{DateTime, Utc};
use domain::time::FixedClock;
use rust_decimal_macros::dec;
use serde_json::json;
use std::sync::Arc;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn body(name: &str) -> ResponseTemplate {
    let raw = std::fs::read_to_string(format!(
        "{}/tests/data/quotes/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    ResponseTemplate::new(200).set_body_raw(raw, "application/json")
}

fn config(data_url: String, trading_url: String) -> AlpacaDataConfig {
    AlpacaDataConfig {
        data_url,
        trading_url,
        allow_loopback_for_tests: true,
        feed: DataFeed::Iex,
        ..AlpacaDataConfig::new(AlpacaDataVenue::Paper, "PKDATA".into(), "secret".into())
    }
}

fn client(data: &MockServer) -> AlpacaDataClient {
    AlpacaDataClient::new(
        config(data.uri(), data.uri()),
        Arc::new(FixedClock("2026-12-01T15:00:00Z".parse().unwrap())),
    )
    .unwrap()
}

/// 09:35 New York on 2026-11-20 (EST).
fn at() -> DateTime<Utc> {
    "2026-11-20T14:35:00Z".parse().unwrap()
}

#[tokio::test]
async fn median_of_valid_quotes_in_the_minute_with_exact_get_params() {
    let data = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/stocks/AAPL/quotes"))
        .and(query_param("start", "2026-11-20T14:35:00Z"))
        .and(query_param("end", "2026-11-20T14:36:00Z"))
        .and(query_param("limit", "100"))
        .and(query_param("feed", "sip"))
        .respond_with(body("mixed"))
        .expect(1)
        .mount(&data)
        .await;
    let got = client(&data).sample("AAPL", at(), "sip").await.unwrap();
    // Valid: 1, 2, 3, 4 bp. Dropped: crossed, locked, zero bid, halted ("D"), and the quote at
    // exactly start + 60 s (the window is half open).
    assert_eq!(
        got,
        Some(QuoteSample {
            symbol: "AAPL".into(),
            at: at(),
            half_spread_bp: Some(dec!(2.5)),
            quotes: 4,
        })
    );
}

#[tokio::test]
async fn only_invalid_quotes_is_no_sample() {
    let data = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(body("invalid_only"))
        .mount(&data)
        .await;
    let got = client(&data).sample("AAPL", at(), "iex").await.unwrap();
    assert_eq!(got.unwrap().half_spread_bp, None);
}

#[tokio::test]
async fn empty_window_is_no_sample() {
    let data = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(body("empty"))
        .mount(&data)
        .await;
    let got = client(&data)
        .sample("AAPL", at(), "iex")
        .await
        .unwrap()
        .unwrap();
    assert_eq!((got.half_spread_bp, got.quotes), (None, 0));
}

#[tokio::test]
async fn a_403_for_an_uncovered_feed_is_not_served() {
    let data = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({
            "code": 40310000, "message": "subscription does not permit querying recent SIP data"
        })))
        .mount(&data)
        .await;
    assert_eq!(
        client(&data).sample("AAPL", at(), "sip").await.unwrap(),
        None
    );
}

#[tokio::test]
async fn a_403_for_bad_credentials_stays_an_error() {
    let data = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({"message": "forbidden."})))
        .mount(&data)
        .await;
    assert!(matches!(
        client(&data).sample("AAPL", at(), "iex").await,
        Err(BrokerError::AuthExpired)
    ));
}

#[tokio::test]
async fn unknown_feed_or_symbol_is_refused_before_any_request() {
    let data = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(body("mixed"))
        .expect(0)
        .mount(&data)
        .await;
    let c = client(&data);
    assert!(matches!(
        c.sample("AAPL", at(), "otc").await,
        Err(BrokerError::Scope(_))
    ));
    assert!(matches!(
        c.sample("../v2/account", at(), "iex").await,
        Err(BrokerError::Scope(_))
    ));
}

#[test]
fn host_policy_refuses_a_non_alpaca_data_host() {
    let made = AlpacaDataClient::new(
        config("https://example.com".into(), "http://127.0.0.1:1".into()),
        Arc::new(FixedClock("2026-12-01T15:00:00Z".parse().unwrap())),
    );
    assert!(matches!(made, Err(BrokerError::Scope(_))));
}
