//! B1 (spec §3A, 3C): the feed in use must be the feed configured. A data reply that names a feed
//! other than the one requested is `BrokerError::Scope`, never data. Local mock server only: never
//! verified against the real Alpaca data API.
use brokers::alpaca_data::{AlpacaDataClient, AlpacaDataConfig, AlpacaDataVenue, DataFeed};
use brokers::alpaca_quotes::QuoteHistory;
use brokers::BrokerError;
use domain::time::FixedClock;
use std::sync::Arc;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const QUOTE: &str = r#""AAPL":{"t":"2026-12-01T14:59:58Z","ap":189.37,"as":3,"bp":189.3,"bs":1}"#;

fn client(data: &MockServer) -> AlpacaDataClient {
    AlpacaDataClient::new(
        AlpacaDataConfig {
            data_url: data.uri(),
            trading_url: data.uri(),
            allow_loopback_for_tests: true,
            feed: DataFeed::Iex,
            ..AlpacaDataConfig::new(AlpacaDataVenue::Paper, "PKDATA".into(), "secret".into())
        },
        Arc::new(FixedClock("2026-12-01T15:00:00Z".parse().unwrap())),
    )
    .unwrap()
}

async fn latest_quotes_with(reply: String) -> Result<usize, BrokerError> {
    let data = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/stocks/quotes/latest"))
        .and(query_param("feed", "iex"))
        .respond_with(ResponseTemplate::new(200).set_body_string(reply))
        .expect(1)
        .mount(&data)
        .await;
    client(&data)
        .latest_quotes(&["AAPL".into()])
        .await
        .map(|q| q.len())
}

#[tokio::test]
async fn feed_identity_reply_for_another_feed_is_scope_error() {
    let got = latest_quotes_with(format!(r#"{{"feed":"sip","quotes":{{{QUOTE}}}}}"#)).await;
    assert!(
        matches!(&got, Err(BrokerError::Scope(m)) if m.contains("sip") && m.contains("iex")),
        "{got:?}"
    );
}

#[tokio::test]
async fn feed_identity_reply_naming_the_requested_feed_is_data() {
    let got = latest_quotes_with(format!(r#"{{"feed":"iex","quotes":{{{QUOTE}}}}}"#)).await;
    assert_eq!(got.unwrap(), 1);
}

#[tokio::test]
async fn feed_identity_reply_naming_no_feed_is_data() {
    let got = latest_quotes_with(format!(r#"{{"quotes":{{{QUOTE}}}}}"#)).await;
    assert_eq!(got.unwrap(), 1);
}

#[tokio::test]
async fn feed_identity_quote_history_for_another_feed_is_scope_not_a_refusal() {
    let data = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/stocks/AAPL/quotes"))
        .and(query_param("feed", "sip"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(r#"{"feed":"iex","symbol":"AAPL","quotes":[]}"#),
        )
        .expect(1)
        .mount(&data)
        .await;
    let got = client(&data)
        .sample("AAPL", "2026-11-20T14:35:00Z".parse().unwrap(), "sip")
        .await;
    assert!(matches!(got, Err(BrokerError::Scope(_))), "{got:?}");
}
