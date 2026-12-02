//! Task BE-LIVE: Alpaca paper and live are separate venues with separate hosts and separate,
//! venue-tagged credentials. A paper adapter never gets the live host or live keys and a live
//! adapter never gets the paper host or paper keys. Only loopback mocks are contacted here: Alpaca
//! live has never been exercised against the real service.
#![allow(dead_code)]
mod support;

use brokers::alpaca::{
    AlpacaConfig, AlpacaCredentials, AlpacaLiveConfig, AlpacaPaperAdapter, AlpacaVenue,
};
use brokers::{BrokerAdapter, BrokerError};
use domain::enums::GatewayKind;

const KEY: &str = "PKTESTKEY";
const SECRET: &str = "test-secret";

fn live_keys() -> AlpacaCredentials {
    AlpacaCredentials::new(AlpacaVenue::Live, KEY.into(), SECRET.into())
}

fn paper_keys() -> AlpacaCredentials {
    AlpacaCredentials::new(AlpacaVenue::Paper, KEY.into(), SECRET.into())
}

fn live_config(base: &str, stream: &str) -> AlpacaLiveConfig {
    AlpacaLiveConfig {
        base_url: base.into(),
        stream_url: stream.into(),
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

/// Urls no build of the live arm may take: the paper host, TLS and port rules, other hosts,
/// userinfo, a name that merely contains `localhost` or the live host.
const NEVER: &[(&str, &str)] = &[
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
    ("http://localhost:4010", "ws://localhost:4011/stream"),
    (
        "http://localhost.evil.test:4010",
        "ws://127.0.0.1:4011/stream",
    ),
    ("http://10.0.0.1:4010", "ws://10.0.0.1:4011/stream"),
    ("http://u:p@127.0.0.1:4010", "ws://127.0.0.1:4011/stream"),
];

#[test]
fn no_build_of_the_live_adapter_takes_a_foreign_host() {
    for (base, stream) in NEVER {
        assert!(
            scope_refused(AlpacaPaperAdapter::new_live(live_config(base, stream))),
            "{base} {stream}"
        );
    }
}

/// A release build (no `testkit` feature): the fixed live hosts, and no loopback at all. Nothing
/// is contacted (the adapter is only constructed).
#[cfg(not(feature = "testkit"))]
#[test]
fn a_release_build_takes_the_live_host_and_refuses_every_loopback() {
    let ok = AlpacaPaperAdapter::new_live(AlpacaLiveConfig::new(live_keys(), Default::default()))
        .expect("the fixed live hosts are accepted (nothing is contacted)");
    assert_eq!(ok.kind(), GatewayKind::AlpacaLive);
    assert_eq!(ok.venue(), AlpacaVenue::Live);
    for (base, stream) in [
        ("http://127.0.0.1:9", "ws://127.0.0.1:9/stream"),
        ("https://127.0.0.1:9", "wss://127.0.0.1:9/stream"),
        ("http://[::1]:9", "ws://[::1]:9/stream"),
    ] {
        assert!(
            scope_refused(AlpacaPaperAdapter::new_live(live_config(base, stream))),
            "{base}"
        );
    }
}

/// A testkit build refuses the real live host, so that a stub build can never send a real order
/// (nothing is contacted: the adapter is only constructed), and takes only loopback IP literals.
#[cfg(feature = "testkit")]
#[test]
fn a_testkit_build_refuses_the_real_live_host_and_takes_loopback_literals() {
    assert!(scope_refused(AlpacaPaperAdapter::new_live(
        AlpacaLiveConfig::new(live_keys(), Default::default())
    )));
    assert!(scope_refused(AlpacaPaperAdapter::new_live(live_config(
        "https://api.alpaca.markets",
        "ws://127.0.0.1:9/stream"
    ))));
    assert!(scope_refused(AlpacaPaperAdapter::new_live(live_config(
        "http://127.0.0.1:9",
        "wss://api.alpaca.markets/stream"
    ))));
    for (base, stream) in [
        ("http://127.0.0.1:9", "ws://127.0.0.1:9/stream"),
        ("http://[::1]:9", "ws://[::1]:9/stream"),
    ] {
        let ok = AlpacaPaperAdapter::new_live(live_config(base, stream))
            .unwrap_or_else(|e| panic!("{base}: {e}"));
        assert_eq!(ok.kind(), GatewayKind::AlpacaLive);
    }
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

#[cfg(feature = "testkit")]
mod on_the_mock {
    use super::*;
    use brokers::alpaca::read_live_account;
    use rust_decimal_macros::dec;
    use support::alpaca::MockAlpaca;

    #[tokio::test]
    async fn the_live_adapter_reads_a_loopback_mock_with_live_keys() {
        let mock = MockAlpaca::start().await;
        let cfg = live_config(&mock.rest.uri(), &mock.stream_url);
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
}
