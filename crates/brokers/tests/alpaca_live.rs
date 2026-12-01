//! Task BE-LIVE: Alpaca paper and live are separate venues with separate hosts and separate,
//! venue-tagged credentials. A paper adapter never gets the live host or live keys and a live
//! adapter never gets the paper host or paper keys. Only loopback mocks are contacted here: Alpaca
//! live has never been exercised against the real service.
#![allow(dead_code)]
mod support;

use brokers::alpaca::{
    read_live_account, AlpacaConfig, AlpacaCredentials, AlpacaLiveConfig, AlpacaPaperAdapter,
    AlpacaVenue,
};
use brokers::{BrokerAdapter, BrokerError};
use domain::enums::GatewayKind;
use rust_decimal_macros::dec;
use support::alpaca::{MockAlpaca, KEY, SECRET};

fn live_keys() -> AlpacaCredentials {
    AlpacaCredentials::new(AlpacaVenue::Live, KEY.into(), SECRET.into())
}

fn paper_keys() -> AlpacaCredentials {
    AlpacaCredentials::new(AlpacaVenue::Paper, KEY.into(), SECRET.into())
}

fn live_config(base: &str, stream: &str, loopback: bool) -> AlpacaLiveConfig {
    AlpacaLiveConfig {
        base_url: base.into(),
        stream_url: stream.into(),
        allow_loopback_for_tests: loopback,
        ..AlpacaLiveConfig::new(live_keys(), Default::default())
    }
}

fn scope_refused(result: Result<AlpacaPaperAdapter, BrokerError>) -> bool {
    matches!(result, Err(BrokerError::Scope(_)))
}

#[test]
fn each_venue_has_its_own_fixed_hosts() {
    assert_eq!(
        AlpacaVenue::Paper.base_url(),
        "https://paper-api.alpaca.markets"
    );
    assert_eq!(AlpacaVenue::Live.base_url(), "https://api.alpaca.markets");
    assert_eq!(
        AlpacaVenue::Paper.stream_url(),
        "wss://paper-api.alpaca.markets/stream"
    );
    assert_eq!(
        AlpacaVenue::Live.stream_url(),
        "wss://api.alpaca.markets/stream"
    );
    assert_eq!(AlpacaVenue::Paper.gateway(), GatewayKind::AlpacaPaper);
    assert_eq!(AlpacaVenue::Live.gateway(), GatewayKind::AlpacaLive);
    let live = AlpacaLiveConfig::new(live_keys(), Default::default());
    assert_eq!(live.base_url, "https://api.alpaca.markets");
    assert!(!live.allow_loopback_for_tests);
    let paper = AlpacaConfig::paper(paper_keys(), Default::default()).unwrap();
    assert_eq!(paper.base_url, "https://paper-api.alpaca.markets");
    assert!(!paper.allow_non_paper_host_for_tests);
}

#[test]
fn credentials_never_cross_venues() {
    // Live keys for a paper configuration, paper keys for a live adapter.
    assert!(matches!(
        AlpacaConfig::paper(live_keys(), Default::default()),
        Err(BrokerError::Scope(_))
    ));
    let cfg = AlpacaLiveConfig {
        credentials: paper_keys(),
        ..AlpacaLiveConfig::new(live_keys(), Default::default())
    };
    assert!(scope_refused(AlpacaPaperAdapter::new_live(cfg)));
    // Keys never print.
    let shown = format!("{:?}", live_keys());
    assert!(!shown.contains(KEY) && !shown.contains(SECRET), "{shown}");
    assert!(live_keys().same_key(&paper_keys()));
}

#[test]
fn the_live_adapter_takes_only_the_live_host() {
    let ok = AlpacaPaperAdapter::new_live(AlpacaLiveConfig::new(live_keys(), Default::default()))
        .expect("the fixed live hosts are accepted (nothing is contacted)");
    assert_eq!(ok.kind(), GatewayKind::AlpacaLive);
    assert_eq!(ok.venue(), AlpacaVenue::Live);
    for loopback in [false, true] {
        for (base, stream) in [
            // The paper host is never live, in tests or not.
            (
                "https://paper-api.alpaca.markets",
                "wss://api.alpaca.markets/stream",
            ),
            (
                "https://PAPER-API.alpaca.markets.",
                "wss://api.alpaca.markets/stream",
            ),
            (
                "https://api.alpaca.markets",
                "wss://paper-api.alpaca.markets/stream",
            ),
            // No TLS, a port, another host, credentials in the url.
            (
                "http://api.alpaca.markets",
                "wss://api.alpaca.markets/stream",
            ),
            (
                "https://api.alpaca.markets:8443",
                "wss://api.alpaca.markets/stream",
            ),
            ("https://example.com", "wss://api.alpaca.markets/stream"),
            (
                "https://api.alpaca.markets.evil.test",
                "wss://api.alpaca.markets/stream",
            ),
            (
                "https://u:p@api.alpaca.markets",
                "wss://api.alpaca.markets/stream",
            ),
            ("not a url", "wss://api.alpaca.markets/stream"),
        ] {
            assert!(
                scope_refused(AlpacaPaperAdapter::new_live(live_config(
                    base, stream, loopback
                ))),
                "{base} {stream} {loopback}"
            );
        }
    }
    // A loopback mock only with the test switch.
    assert!(scope_refused(AlpacaPaperAdapter::new_live(live_config(
        "http://127.0.0.1:9",
        "ws://127.0.0.1:9/stream",
        false
    ))));
    assert!(AlpacaPaperAdapter::new_live(live_config(
        "http://127.0.0.1:9",
        "ws://127.0.0.1:9/stream",
        true
    ))
    .is_ok());
}

#[test]
fn the_paper_adapter_never_takes_the_live_host() {
    for allow in [false, true] {
        let cfg = AlpacaConfig {
            base_url: AlpacaVenue::Live.base_url().into(),
            stream_url: AlpacaVenue::Paper.stream_url().into(),
            key_id: KEY.into(),
            secret: SECRET.into(),
            allow_non_paper_host_for_tests: allow,
            symbol_map: Default::default(),
        };
        assert!(scope_refused(AlpacaPaperAdapter::new(cfg)), "{allow}");
    }
    let paper =
        AlpacaPaperAdapter::new(AlpacaConfig::paper(paper_keys(), Default::default()).unwrap())
            .unwrap();
    assert_eq!(paper.kind(), GatewayKind::AlpacaPaper);
    assert_eq!(paper.venue(), AlpacaVenue::Paper);
}

#[tokio::test]
async fn the_live_adapter_reads_a_loopback_mock_with_live_keys() {
    let mock = MockAlpaca::start().await;
    let cfg = live_config(&mock.rest.uri(), &mock.stream_url, true);
    let adapter = AlpacaPaperAdapter::new_live(cfg.clone()).unwrap();
    assert_eq!(adapter.kind(), GatewayKind::AlpacaLive);
    let snapshot = adapter.read_account().await.unwrap();
    assert_eq!(snapshot.cash, dec!(25884.60));
    // The unlock's read: account id and cash, as Decimal.
    let account = read_live_account(&cfg).await.unwrap();
    assert_eq!(account.account_id, "00000000-0000-4000-8000-0000000000a1");
    assert_eq!(account.cash, dec!(25884.60));
    // Wrong keys are refused by the venue (the mock checks the headers).
    let wrong = AlpacaLiveConfig {
        credentials: AlpacaCredentials::new(AlpacaVenue::Live, "other".into(), "x".into()),
        ..cfg
    };
    assert!(read_live_account(&wrong).await.is_err());
}
