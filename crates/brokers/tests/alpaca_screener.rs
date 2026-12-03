//! Real desk package B: the discovery sources against local mock servers and hand-written
//! samples shaped from Alpaca's published OpenAPI. They prove the parsing matches our reading of
//! the docs, not that the endpoints behave so: they have never been called against real Alpaca.
use brokers::alpaca_data::{AlpacaDataClient, AlpacaDataConfig, AlpacaDataVenue, DataFeed};
use brokers::alpaca_screener::{CandidateSource, SnapshotRow, SCREENER_TOP_CAP};
use brokers::BrokerError;
use domain::time::FixedClock;
use rust_decimal_macros::dec;
use serde_json::json;
use std::sync::Arc;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn sample(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/data/screener/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn body(name: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(sample(name), "application/json")
}

fn client(data: &MockServer, trading: &MockServer, feed: DataFeed) -> AlpacaDataClient {
    let cfg = AlpacaDataConfig {
        data_url: data.uri(),
        trading_url: trading.uri(),
        allow_loopback_for_tests: true,
        feed,
        ..AlpacaDataConfig::new(AlpacaDataVenue::Paper, "PKDATA".into(), "secret".into())
    };
    AlpacaDataClient::new(
        cfg,
        Arc::new(FixedClock("2026-12-01T15:00:00Z".parse().unwrap())),
    )
    .unwrap()
}

async fn servers() -> (MockServer, MockServer) {
    (MockServer::start().await, MockServer::start().await)
}

fn syms(s: &[&str]) -> Vec<String> {
    s.iter().map(|x| x.to_string()).collect()
}

#[tokio::test]
async fn most_actives_parse_drop_non_venue_symbols_and_clamp_top() {
    let (data, trading) = servers().await;
    Mock::given(method("GET"))
        .and(path("/v1beta1/screener/stocks/most-actives"))
        .and(query_param("by", "volume"))
        .and(query_param("top", SCREENER_TOP_CAP.to_string()))
        .respond_with(body("most_actives"))
        .expect(1)
        .mount(&data)
        .await;
    let c = client(&data, &trading, DataFeed::Iex);
    let rows = c.most_actives(500).await.unwrap();
    let got: Vec<_> = rows.iter().map(|r| r.symbol.as_str()).collect();
    assert_eq!(got, ["NVDA", "TSLA", "BRK.B", "SPY"]);
    assert_eq!(rows[0].volume, dec!(312450012));
    assert_eq!(rows[0].trade_count, 1_203_345);
}

#[tokio::test]
async fn top_zero_is_raised_to_one() {
    let (data, trading) = servers().await;
    Mock::given(method("GET"))
        .and(query_param("top", "1"))
        .respond_with(body("most_actives"))
        .expect(1)
        .mount(&data)
        .await;
    let rows = client(&data, &trading, DataFeed::Iex)
        .most_actives(0)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
}

#[tokio::test]
async fn assets_come_from_the_trading_host_and_keep_venue_symbols_only() {
    let (data, trading) = servers().await;
    Mock::given(method("GET"))
        .and(path("/v2/assets"))
        .and(query_param("status", "active"))
        .and(query_param("asset_class", "us_equity"))
        .respond_with(body("assets"))
        .expect(1)
        .mount(&trading)
        .await;
    let rows = client(&data, &trading, DataFeed::Iex)
        .assets()
        .await
        .unwrap();
    let got: Vec<_> = rows.iter().map(|r| r.symbol.as_str()).collect();
    assert_eq!(got, ["AAPL", "BRK.B", "ABCDW", "OLDCO"]);
    assert_eq!(rows[0].name, "Apple Inc. Common Stock");
    assert!(rows[0].tradable && rows[0].active);
    assert_eq!(rows[0].exchange, "NASDAQ");
    assert!(!rows[2].tradable);
    assert!(!rows[3].active && rows[3].name.is_empty());
    assert!(data.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn snapshots_carry_the_feed_and_return_a_row_per_symbol_asked() {
    let (data, trading) = servers().await;
    Mock::given(method("GET"))
        .and(path("/v2/stocks/snapshots"))
        .and(query_param("feed", "sip"))
        .and(query_param("symbols", "AAPL,GONE,MISS,ONESD,XLOCK"))
        .respond_with(body("snapshots"))
        .expect(1)
        .mount(&data)
        .await;
    let c = client(&data, &trading, DataFeed::Sip);
    let rows = c
        .snapshots(&syms(&[
            "XLOCK", "AAPL", "ONESD", "GONE", "MISS", "AAPL", "bad sym",
        ]))
        .await
        .unwrap();
    let none = |s: &str| SnapshotRow {
        symbol: s.into(),
        last_price: None,
        prev_close: None,
        prev_volume: None,
        bid: None,
        ask: None,
    };
    assert_eq!(
        rows,
        vec![
            SnapshotRow {
                symbol: "AAPL".into(),
                last_price: Some(dec!(172.65)),
                prev_close: Some(dec!(172.10)),
                prev_volume: Some(dec!(61234567)),
                bid: Some(dec!(172.60)),
                ask: Some(dec!(172.70)),
            },
            none("GONE"),
            none("MISS"),
            // One-sided quote (ask 0): neither side; last price falls back to the daily bar.
            SnapshotRow {
                last_price: Some(dec!(25.12)),
                ..none("ONESD")
            },
            // Crossed quote: neither side.
            SnapshotRow {
                last_price: Some(dec!(10.02)),
                prev_close: Some(dec!(9.98)),
                prev_volume: Some(dec!(2500000)),
                ..none("XLOCK")
            },
            none("bad sym"),
        ]
    );
}

#[tokio::test]
async fn snapshots_batch_at_most_100_symbols_per_call() {
    let (data, trading) = servers().await;
    Mock::given(method("GET"))
        .and(path("/v2/stocks/snapshots"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(3)
        .mount(&data)
        .await;
    // 250 distinct venue symbols: AAA..AJP style, uppercase letters only.
    let symbols: Vec<String> = (0..250u32)
        .map(|i| {
            let l = |n: u32| char::from(b'A' + (n % 26) as u8);
            format!("{}{}{}", l(i / 676), l(i / 26), l(i))
        })
        .collect();
    let rows = client(&data, &trading, DataFeed::Iex)
        .snapshots(&symbols)
        .await
        .unwrap();
    assert_eq!(rows.len(), 250);
    for r in data.received_requests().await.unwrap() {
        let q: Vec<_> = r.url.query_pairs().collect();
        let n = q
            .iter()
            .find(|(k, _)| k == "symbols")
            .unwrap()
            .1
            .split(',')
            .count();
        assert!(n <= 100, "{n}");
    }
}

#[tokio::test]
async fn no_symbols_means_no_request() {
    let (data, trading) = servers().await;
    let rows = client(&data, &trading, DataFeed::Iex)
        .snapshots(&syms(&["not-a-symbol"]))
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert!(data.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_429_honours_the_retry_after_header() {
    let (data, trading) = servers().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "3"))
        .mount(&data)
        .await;
    let e = client(&data, &trading, DataFeed::Iex)
        .most_actives(10)
        .await
        .unwrap_err();
    assert_eq!(
        e,
        BrokerError::Throttled {
            retry_after_ms: 3_000
        }
    );
}

#[tokio::test]
async fn a_403_for_an_uncovered_subscription_is_the_not_covered_refusal() {
    let (data, trading) = servers().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({
            "code": 40310000, "message": "subscription does not permit querying recent SIP data"
        })))
        .mount(&data)
        .await;
    let e = client(&data, &trading, DataFeed::Iex)
        .most_actives(10)
        .await
        .unwrap_err();
    assert!(
        matches!(&e, BrokerError::Rejected { code, .. } if code == "feed_not_covered"),
        "{e:?}"
    );
}

#[tokio::test]
async fn a_404_or_a_bad_body_is_an_error_not_a_panic() {
    let (data, trading) = servers().await;
    Mock::given(method("GET"))
        .and(path("/v1beta1/screener/stocks/most-actives"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&data)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/stocks/snapshots"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&data)
        .await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string("{}"))
        .mount(&trading)
        .await;
    let c = client(&data, &trading, DataFeed::Iex);
    assert!(matches!(
        c.most_actives(10).await,
        Err(BrokerError::Rejected { ref code, .. }) if code == "404"
    ));
    assert!(matches!(
        c.snapshots(&syms(&["AAPL"])).await,
        Err(BrokerError::SchemaDrift(_))
    ));
    assert!(matches!(c.assets().await, Err(BrokerError::SchemaDrift(_))));
}

#[test]
fn a_paper_client_never_takes_the_live_trading_host() {
    for allow in [false, true] {
        let cfg = AlpacaDataConfig {
            trading_url: "https://api.alpaca.markets".into(),
            allow_loopback_for_tests: allow,
            ..AlpacaDataConfig::new(AlpacaDataVenue::Paper, "PKDATA".into(), "secret".into())
        };
        let made = AlpacaDataClient::new(
            cfg,
            Arc::new(FixedClock("2026-12-01T15:00:00Z".parse().unwrap())),
        );
        assert!(matches!(made, Err(BrokerError::Scope(_))));
    }
}
