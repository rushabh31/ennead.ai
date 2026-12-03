//! Finding edge SW1: adjusted daily bars against a local mock server, shaped from Alpaca's published
//! bars response. Proves our parsing and request, not the real endpoint: Alpaca daily history has
//! never been called against the real service.
use brokers::alpaca_daily::daily_bars;
use brokers::alpaca_data::{AlpacaDataClient, AlpacaDataConfig, AlpacaDataVenue, DataFeed};
use chrono::NaiveDate;
use domain::time::FixedClock;
use rust_decimal_macros::dec;
use serde_json::json;
use std::sync::Arc;
use wiremock::matchers::{method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn client(data: &MockServer) -> AlpacaDataClient {
    AlpacaDataClient::new(
        AlpacaDataConfig {
            data_url: data.uri(),
            trading_url: data.uri(),
            allow_loopback_for_tests: true,
            // A SIP-configured client still reads daily bars from IEX (Q4).
            feed: DataFeed::Sip,
            ..AlpacaDataConfig::new(AlpacaDataVenue::Paper, "PKDATA".into(), "secret".into())
        },
        Arc::new(FixedClock("2026-12-03T15:00:00Z".parse().unwrap())),
    )
    .unwrap()
}

fn d(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

#[tokio::test]
async fn two_pages_of_adjusted_iex_daily_bars() {
    let data = MockServer::start().await;
    let page = |bars: serde_json::Value, token: Option<&str>| {
        ResponseTemplate::new(200).set_body_json(json!({ "bars": bars, "next_page_token": token }))
    };
    Mock::given(method("GET"))
        .and(path("/v2/stocks/bars"))
        .and(query_param("symbols", "SPY,XLK"))
        .and(query_param("timeframe", "1Day"))
        .and(query_param("start", "2021-12-01T00:00:00Z"))
        .and(query_param("end", "2026-12-03T00:00:00Z"))
        .and(query_param("adjustment", "all"))
        .and(query_param("feed", "iex"))
        .and(query_param_is_missing("page_token"))
        .respond_with(page(
            json!({
                "SPY": [{"t": "2026-11-30T05:00:00Z", "o": 600.1, "h": 602.5, "l": 598.25, "c": 601.75, "v": 51234567, "n": 1, "vw": 600.0}],
                "QQQ": [{"t": "2026-11-30T05:00:00Z", "o": 1, "h": 1, "l": 1, "c": 1, "v": 1}]
            }),
            Some("p2"),
        ))
        .expect(1)
        .mount(&data)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/stocks/bars"))
        .and(query_param("page_token", "p2"))
        .respond_with(page(
            json!({"XLK": [{"t": "2026-12-01T05:00:00Z", "o": 240, "h": 241, "l": 239.5, "c": 240.5, "v": 9000000}]}),
            None,
        ))
        .expect(1)
        .mount(&data)
        .await;

    let bars = daily_bars(
        &client(&data),
        &["XLK".into(), "SPY".into()],
        d("2021-12-01"),
        d("2026-12-02"),
    )
    .await
    .unwrap();
    assert_eq!(bars.len(), 2, "QQQ was not asked for");
    let spy = &bars[0];
    assert_eq!(
        (
            spy.symbol.as_str(),
            spy.start.date_naive(),
            spy.feed.as_str()
        ),
        ("SPY", d("2026-11-30"), "iex")
    );
    assert_eq!(
        (spy.open, spy.high, spy.low, spy.close, spy.volume),
        (
            dec!(600.1),
            dec!(602.5),
            dec!(598.25),
            dec!(601.75),
            dec!(51234567)
        )
    );
    assert_eq!(bars[1].symbol, "XLK");
}

#[tokio::test]
async fn a_refused_feed_is_an_error_and_bad_symbols_never_leave() {
    let data = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/stocks/bars"))
        .respond_with(
            ResponseTemplate::new(403)
                .set_body_json(json!({"message": "subscription does not permit querying"})),
        )
        .mount(&data)
        .await;
    let c = client(&data);
    let err = daily_bars(&c, &["SPY".into()], d("2026-01-01"), d("2026-02-01"))
        .await
        .unwrap_err();
    assert!(format!("{err:?}").contains("feed_not_covered"), "{err:?}");
    assert!(daily_bars(
        &c,
        &["not a symbol".into()],
        d("2026-01-01"),
        d("2026-02-01")
    )
    .await
    .is_err());
}
