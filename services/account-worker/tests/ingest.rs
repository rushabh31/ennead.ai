//! BE-MARKET: the ingest loop against local mock Alpaca servers and a fresh database (worker
//! role), and the worker's market-data configuration.
use account_worker::ingest;

use account_worker::ingest::{poll_once, IngestConfig, IngestError};
use brokers::alpaca_data::{AlpacaDataClient, AlpacaDataConfig, AlpacaDataVenue};
use brokers::alpaca_news::AlpacaNewsClient;
use chrono::{DateTime, Duration, Utc};
use domain::time::FixedClock;
use market::{FixtureSource, Freshness, Universe};
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use storage::market_data::{self as md, FeedKind};
use storage::testkit::{role_pool, seeded};
use storage::tx;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const NOW: &str = "2026-12-01T15:00:30Z";

fn now() -> DateTime<Utc> {
    NOW.parse().unwrap()
}

async fn mock_venue(data: &MockServer, trading: &MockServer, quotes_status: u16) {
    Mock::given(method("GET"))
        .and(path("/v2/stocks/quotes/latest"))
        .respond_with(ResponseTemplate::new(quotes_status).set_body_string(
            r#"{"quotes":{"AAPL":{"t":"2026-12-01T15:00:29Z","ap":189.37,"as":3,"bp":189.30,"bs":2}}}"#,
        ))
        .mount(data)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/stocks/trades/latest"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            r#"{"trades":{"AAPL":{"t":"2026-12-01T15:00:28Z","p":189.35,"s":100,"i":1,"x":"V"}}}"#,
        ))
        .mount(data)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/stocks/bars"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            r#"{"bars":{"AAPL":[
              {"t":"2026-12-01T14:59:00Z","o":189.1,"h":189.4,"l":189.0,"c":189.3,"v":1500,"n":20,"vw":189.2},
              {"t":"2026-12-01T15:00:00Z","o":189.3,"h":189.4,"l":189.3,"c":189.37,"v":200,"n":3,"vw":189.35}
            ]},"next_page_token":null}"#,
        ))
        .mount(data)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1beta1/news"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "news": [
                {"id": 1, "headline": "Apple beats estimates", "author": "a",
                 "created_at": "2026-12-01T14:00:00Z", "updated_at": "2026-12-01T14:00:00Z",
                 "summary": "", "content": "", "url": "https://example.com/1", "images": [],
                 "symbols": ["AAPL"], "source": "benzinga"},
                {"id": 2, "headline": "Apple Beats Estimates", "author": "b",
                 "created_at": "2026-12-01T14:02:00Z", "updated_at": "2026-12-01T14:02:00Z",
                 "summary": "", "content": "", "url": "https://example.com/2", "images": [],
                 "symbols": ["AAPL"], "source": "other-wire"}
            ],
            "next_page_token": null
        })))
        .mount(data)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/clock"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "timestamp": "2026-12-01T10:00:30-05:00", "is_open": true,
            "next_open": "2026-12-02T09:30:00-05:00", "next_close": "2026-12-01T16:00:00-05:00"
        })))
        .mount(trading)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/calendar"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"date": "2026-12-01", "open": "09:30", "close": "16:00"},
            {"date": "2026-12-02", "open": "09:30", "close": "16:00"}
        ])))
        .mount(trading)
        .await;
}

fn clients(data: &MockServer, trading: &MockServer) -> (AlpacaDataClient, AlpacaNewsClient) {
    let cfg = AlpacaDataConfig {
        data_url: data.uri(),
        trading_url: trading.uri(),
        allow_loopback_for_tests: true,
        ..AlpacaDataConfig::new(AlpacaDataVenue::Paper, "k".into(), "s".into())
    };
    let clock = Arc::new(FixedClock(now()));
    (
        AlpacaDataClient::new(cfg.clone(), clock.clone()).unwrap(),
        AlpacaNewsClient::new(cfg, clock).unwrap(),
    )
}

async fn listed(owner: &PgPool) -> (PgPool, storage::testkit::SeededTenant, IngestConfig) {
    let seed = seeded(owner).await;
    let connection = seed.ids.connections[1];
    let api = role_pool(owner, "desk_api").await;
    let mut t = tx::scoped(&api, seed.ids.tenant).await.unwrap();
    md::set_universe(&mut t, connection, &Universe::new(["AAPL"]).unwrap(), None)
        .await
        .unwrap();
    t.commit().await.unwrap();
    let cfg = IngestConfig::new(seed.ids.tenant, connection);
    (role_pool(owner, "desk_worker").await, seed, cfg)
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_poll_ingests_everything_once(owner: PgPool) {
    let (worker, seed, cfg) = listed(&owner).await;
    let (data, trading) = (MockServer::start().await, MockServer::start().await);
    mock_venue(&data, &trading, 200).await;
    let (d, n) = clients(&data, &trading);
    let first = poll_once(&worker, &cfg, &d, Some(&n), true, now())
        .await
        .unwrap();
    assert_eq!(
        (
            first.quotes,
            first.trades,
            first.bars,
            first.sessions,
            first.news
        ),
        (1, 1, 1, 2, 2),
        "the 15:00 bar is still open at 15:00:30; {first:?}"
    );
    assert!(first.failures.is_empty());
    // R-E 4: a newly inserted quote is not "confirmed": its own venue time (15:00:29) is the basis.
    let mut t = tx::scoped_read(&worker, seed.ids.tenant).await.unwrap();
    let st = md::staleness(&mut t, seed.ids.paper_account, "AAPL", now())
        .await
        .unwrap();
    assert_eq!(st.freshness, Freshness::Fresh { age_ms: 1_000 });
    drop(t);
    let again = poll_once(&worker, &cfg, &d, Some(&n), false, now())
        .await
        .unwrap();
    assert_eq!(
        (again.quotes, again.trades, again.bars, again.news),
        (0, 0, 0, 0)
    );

    let mut t = tx::scoped_read(&worker, seed.ids.tenant).await.unwrap();
    let st = md::staleness(&mut t, seed.ids.paper_account, "AAPL", now())
        .await
        .unwrap();
    // The second poll returned the same quote again (nothing new inserted), which confirms it at
    // the poll's time (15:00:30): age measured from the confirmation is 0 (R-E 4, migration 0029).
    assert_eq!(st.freshness, Freshness::Fresh { age_ms: 0 });
    assert!(matches!(
        md::session_state(&mut t, seed.ids.paper_account, "AAPL", now())
            .await
            .unwrap(),
        market::SessionState::Open { .. }
    ));
    // The two syndicated headlines are stored as two items and count as one event.
    let items = md::news_between(
        &mut t,
        cfg.connection,
        now() - Duration::hours(4),
        now(),
        now(),
    )
    .await
    .unwrap();
    assert_eq!(items.len(), 2);
    let universe = md::universe(&mut t, cfg.connection).await.unwrap();
    let clusters = market::news::cluster_news(&items, &universe, now(), Default::default());
    let events = market::news::resolve_news(&clusters);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].item_count, 2);
    assert_eq!(events[0].verification, market::Verification::VendorReported);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_failing_feed_is_recorded_and_the_others_carry_on(owner: PgPool) {
    let (worker, seed, cfg) = listed(&owner).await;
    let (data, trading) = (MockServer::start().await, MockServer::start().await);
    mock_venue(&data, &trading, 503).await;
    let (d, n) = clients(&data, &trading);
    let report = poll_once(&worker, &cfg, &d, Some(&n), true, now())
        .await
        .unwrap();
    assert_eq!(report.quotes, 0);
    assert_eq!(report.bars, 1);
    assert_eq!(report.failures.len(), 1);
    assert_eq!(report.failures[0].0, FeedKind::Quotes);
    let mut t = tx::scoped_read(&worker, seed.ids.tenant).await.unwrap();
    let status = md::feed_status(&mut t, cfg.connection).await.unwrap();
    let quotes = status.iter().find(|s| s.feed == "quotes").unwrap();
    assert_eq!(quotes.consecutive_failures, 1);
    assert_eq!(quotes.last_success_at, None);
    // No quote ever arrived: entries stay blocked.
    let st = md::staleness(&mut t, seed.ids.paper_account, "AAPL", now())
        .await
        .unwrap();
    assert_eq!(st.freshness, Freshness::NoData);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn fixture_data_never_enters_the_market_tables(owner: PgPool) {
    let (worker, _seed, cfg) = listed(&owner).await;
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/earnings-session");
    let fx = market::load_session(&dir).unwrap();
    let start = fx.session_start;
    let source = FixtureSource::new(fx, start);
    assert!(matches!(
        poll_once(&worker, &cfg, &source, None, true, now()).await,
        Err(IngestError::NotMarket(market::RunSource::Fixture))
    ));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_loop_polls_until_cancelled(owner: PgPool) {
    let (worker, seed, mut cfg) = listed(&owner).await;
    cfg.poll_every = std::time::Duration::from_millis(10);
    cfg.calendar_every = Duration::hours(1);
    let (data, trading) = (MockServer::start().await, MockServer::start().await);
    mock_venue(&data, &trading, 200).await;
    let (d, n) = clients(&data, &trading);
    let cancel = tokio_util::sync::CancellationToken::new();
    cancel.cancel();
    ingest::run(
        worker.clone(),
        cfg.clone(),
        Arc::new(d),
        Some(Arc::new(n)),
        Arc::new(FixedClock(now())),
        cancel,
    )
    .await
    .unwrap();
    let mut t = tx::scoped_read(&worker, seed.ids.tenant).await.unwrap();
    let sessions = md::sessions_between(
        &mut t,
        cfg.connection,
        "2026-12-01".parse().unwrap(),
        "2026-12-02".parse().unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(sessions.len(), 2, "one poll ran before the cancel was seen");
}

mod market_ingest_config {
    use account_worker::market_ingest_plan;
    use brokers::alpaca_data::{AlpacaDataVenue, DataFeed};
    use domain::enums::GatewayKind;

    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn off_unless_configured() {
        for gateway in [GatewayKind::AlpacaPaper, GatewayKind::AlpacaLive] {
            assert_eq!(market_ingest_plan(env(&[]), gateway, true).unwrap(), None);
        }
    }

    #[test]
    fn live_data_needs_the_live_trading_flag() {
        let live = env(&[("DESK_MARKET_DATA", "live")]);
        assert!(market_ingest_plan(&live, GatewayKind::AlpacaLive, false).is_err());
        let plan = market_ingest_plan(&live, GatewayKind::AlpacaLive, true)
            .unwrap()
            .unwrap();
        assert_eq!(plan.venue, AlpacaDataVenue::Live);
    }

    #[test]
    fn the_venue_must_match_the_worker() {
        let paper = env(&[("DESK_MARKET_DATA", "paper"), ("DESK_MARKET_FEED", "sip")]);
        let plan = market_ingest_plan(&paper, GatewayKind::AlpacaPaper, false)
            .unwrap()
            .unwrap();
        assert_eq!(
            (plan.venue, plan.feed),
            (AlpacaDataVenue::Paper, DataFeed::Sip)
        );
        assert!(market_ingest_plan(&paper, GatewayKind::AlpacaLive, true).is_err());
        let live = env(&[("DESK_MARKET_DATA", "live")]);
        assert!(market_ingest_plan(&live, GatewayKind::AlpacaPaper, true).is_err());
        let bad = env(&[("DESK_MARKET_DATA", "both")]);
        assert!(market_ingest_plan(&bad, GatewayKind::AlpacaPaper, true).is_err());
        let slow = env(&[
            ("DESK_MARKET_DATA", "paper"),
            ("DESK_MARKET_POLL_SECS", "0"),
        ]);
        assert!(market_ingest_plan(&slow, GatewayKind::AlpacaPaper, false).is_err());
    }
}
