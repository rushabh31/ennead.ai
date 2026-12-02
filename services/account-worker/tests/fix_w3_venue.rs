//! W3-VENUE (R-E 9): a two-sided quote the venue marks halted is ingested as not executable,
//! against a local mock Alpaca data server (worker role, fresh database).
use account_worker::ingest::{poll_once, IngestConfig, QuoteConditionSource};
use brokers::alpaca_data::{AlpacaDataClient, AlpacaDataConfig, AlpacaDataVenue};
use chrono::{DateTime, Utc};
use domain::time::FixedClock;
use market::Universe;
use sqlx::PgPool;
use std::sync::Arc;
use storage::market_data as md;
use storage::testkit::{role_pool, seeded};
use storage::tx;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn now() -> DateTime<Utc> {
    "2026-12-01T15:00:10Z".parse().unwrap()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_quote_the_venue_marks_halted_is_ingested_as_not_executable(owner: PgPool) {
    let seed = seeded(&owner).await;
    let connection = seed.ids.connections[1];
    let api = role_pool(&owner, "desk_api").await;
    let worker = role_pool(&owner, "desk_worker").await;
    let mut t = tx::scoped(&api, seed.ids.tenant).await.unwrap();
    let listed = Universe::new(["AAPL", "MSFT"]).unwrap();
    md::set_universe(&mut t, connection, &listed, None)
        .await
        .unwrap();
    t.commit().await.unwrap();

    let data = MockServer::start().await;
    // Both two-sided and uncrossed; AAPL carries a halt condition beside the regular one.
    Mock::given(method("GET"))
        .and(path("/v2/stocks/quotes/latest"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            r#"{"quotes":{
              "AAPL":{"t":"2026-12-01T15:00:09Z","ap":189.37,"as":3,"bp":189.3,"bs":1,"c":["R","Z"]},
              "MSFT":{"t":"2026-12-01T15:00:09Z","ap":410.1,"as":3,"bp":410,"bs":1,"c":["R"]}}}"#,
        ))
        .mount(&data)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/stocks/trades/latest"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"trades":{}}"#))
        .mount(&data)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/stocks/bars"))
        .respond_with(
            ResponseTemplate::new(200).set_body_string(r#"{"bars":{},"next_page_token":null}"#),
        )
        .mount(&data)
        .await;
    let client = Arc::new(
        AlpacaDataClient::new(
            AlpacaDataConfig {
                data_url: data.uri(),
                trading_url: data.uri(),
                allow_loopback_for_tests: true,
                ..AlpacaDataConfig::new(AlpacaDataVenue::Paper, "k".into(), "s".into())
            },
            Arc::new(FixedClock(now())),
        )
        .unwrap(),
    );
    let mut cfg = IngestConfig::new(seed.ids.tenant, connection);
    cfg.quote_conditions = QuoteConditionSource::alpaca(client.clone());
    let report = poll_once(&worker, &cfg, client.as_ref(), None, false, now())
        .await
        .unwrap();
    assert_eq!(report.quotes, 2, "{report:?}");
    let mut t = tx::scoped_read(&worker, seed.ids.tenant).await.unwrap();
    let halted = md::staleness(&mut t, seed.ids.paper_account, "AAPL", now())
        .await
        .unwrap();
    assert!(halted.freshness.code() == "fresh" && !halted.executable);
    assert!(halted.blocks_entry());
    assert_eq!(halted.code(), "quote_not_executable");
    let open = md::staleness(&mut t, seed.ids.paper_account, "MSFT", now())
        .await
        .unwrap();
    assert!(open.executable && !open.blocks_entry());
}
