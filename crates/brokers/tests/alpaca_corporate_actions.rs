//! Overnight paper N-C: corporate-action announcements against a local mock server (wiremock on
//! 127.0.0.1:0) serving recorded JSON shaped from Alpaca's public `GET /v1/corporate-actions`
//! docs. Proves our request and parsing, not the real endpoint: the Alpaca corporate-actions path
//! has never been exercised against the real service.
use brokers::alpaca_corporate_actions::{corporate_actions, CorporateAction};
use brokers::alpaca_data::{AlpacaDataClient, AlpacaDataConfig, AlpacaDataVenue};
use chrono::NaiveDate;
use domain::enums::CorporateActionKind as K;
use domain::time::FixedClock;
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
            ..AlpacaDataConfig::new(AlpacaDataVenue::Paper, "PKDATA".into(), "secret".into())
        },
        Arc::new(FixedClock("2026-12-03T15:00:00Z".parse().unwrap())),
    )
    .unwrap()
}

fn d(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

fn recorded(name: &str) -> serde_json::Value {
    let path = format!(
        "{}/tests/data/corporate_actions/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn symbols(s: &[&str]) -> Vec<String> {
    s.iter().map(|s| s.to_string()).collect()
}

fn action(symbol: &str, kind: K, ex: &str) -> CorporateAction {
    CorporateAction {
        symbol: symbol.into(),
        kind,
        ex_date: d(ex),
    }
}

#[tokio::test]
async fn two_recorded_pages_map_to_the_five_kinds_for_asked_symbols_only() {
    let data = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/corporate-actions"))
        .and(query_param("symbols", "AAPL,MMM,NVDA,XLK"))
        .and(query_param(
            "types",
            "forward_split,reverse_split,stock_dividend,cash_dividend,spin_off,cash_merger,stock_merger,stock_and_cash_merger",
        ))
        .and(query_param("start", "2026-12-03"))
        .and(query_param("end", "2026-12-21"))
        .and(query_param("limit", "1000"))
        .and(query_param_is_missing("page_token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(recorded("page1")))
        .expect(1)
        .mount(&data)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/corporate-actions"))
        .and(query_param("page_token", "p2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(recorded("page2")))
        .expect(1)
        .mount(&data)
        .await;

    let got = corporate_actions(
        &client(&data),
        &symbols(&["XLK", "NVDA", "AAPL", "MMM", "AAPL"]),
        d("2026-12-03"),
        d("2026-12-21"),
    )
    .await
    .unwrap();
    // QQQ was not asked for; the merger acquirer (MSFT) and name changes are not held exposure.
    assert_eq!(
        got,
        vec![
            action("AAPL", K::Merger, "2026-12-17"),
            action("AAPL", K::CashDividend, "2026-12-10"),
            action("MMM", K::SpinOff, "2026-12-09"),
            action("NVDA", K::Split, "2026-12-08"),
            action("NVDA", K::Split, "2026-12-12"),
            action("XLK", K::ReverseSplit, "2026-12-11"),
        ]
    );
}

#[tokio::test]
async fn an_empty_answer_is_a_clean_read() {
    let data = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/corporate-actions"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"corporate_actions": {}, "next_page_token": null})),
        )
        .mount(&data)
        .await;
    let got = corporate_actions(
        &client(&data),
        &symbols(&["SPY"]),
        d("2026-12-03"),
        d("2026-12-10"),
    )
    .await
    .unwrap();
    assert!(got.is_empty());
}

#[tokio::test]
async fn refused_or_malformed_answers_are_errors_never_an_empty_list() {
    for (status, body) in [
        (403, json!({"message": "forbidden"})),
        (500, json!({"message": "boom"})),
        // No `corporate_actions` object: not a read the venue answered.
        (200, json!({"next_page_token": null})),
        // A row for an asked symbol without its date.
        (
            200,
            json!({"corporate_actions": {"cash_dividends": [{"symbol": "SPY", "rate": 1.2}]}}),
        ),
    ] {
        let data = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/corporate-actions"))
            .respond_with(ResponseTemplate::new(status).set_body_json(body.clone()))
            .mount(&data)
            .await;
        let got = corporate_actions(
            &client(&data),
            &symbols(&["SPY"]),
            d("2026-12-03"),
            d("2026-12-10"),
        )
        .await;
        assert!(got.is_err(), "{status} {body}: {got:?}");
    }
}

#[tokio::test]
async fn only_get_is_sent_and_bad_symbols_never_leave() {
    let data = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/corporate-actions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"corporate_actions": {}})))
        .mount(&data)
        .await;
    let c = client(&data);
    assert!(corporate_actions(
        &c,
        &symbols(&["not a symbol"]),
        d("2026-12-03"),
        d("2026-12-10")
    )
    .await
    .is_err());
    assert!(corporate_actions(&c, &[], d("2026-12-03"), d("2026-12-10"))
        .await
        .unwrap()
        .is_empty());
    corporate_actions(&c, &symbols(&["SPY"]), d("2026-12-03"), d("2026-12-10"))
        .await
        .unwrap();
    let sent = data.received_requests().await.unwrap();
    assert_eq!(
        sent.len(),
        1,
        "the bad symbol and the empty list sent nothing"
    );
    assert!(sent.iter().all(|r| r.method == wiremock::http::Method::GET));
}
