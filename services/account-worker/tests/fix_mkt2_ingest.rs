//! FIX-MKT2 (R3-9, R3-10): bar grace and backfill after an outage, and one-sided quotes recorded
//! as not executable, against a local mock Alpaca data server (worker role, fresh database).
use account_worker::ingest::{bars_start, poll_once, IngestConfig};
use brokers::alpaca_data::{AlpacaDataClient, AlpacaDataConfig, AlpacaDataVenue};
use chrono::{DateTime, Duration, Utc};
use domain::time::FixedClock;
use market::Universe;
use sqlx::PgPool;
use std::sync::Arc;
use storage::market_data as md;
use storage::testkit::{role_pool, seeded};
use storage::tx;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn now() -> DateTime<Utc> {
    "2026-12-01T15:00:10Z".parse().unwrap()
}

fn cfg() -> IngestConfig {
    IngestConfig::new(
        domain::ids::TenantId::new_v4(),
        domain::ids::ConnectionId::new_v4(),
    )
}

#[test]
fn a_bar_poll_backfills_from_the_furthest_behind_symbol_within_the_cap() {
    let c = cfg();
    // Up to date: the usual lookback.
    assert_eq!(
        bars_start(&c, Some(now() - Duration::minutes(1)), now()),
        now() - c.bar_lookback
    );
    // After a 40-minute outage: from the last stored bar.
    assert_eq!(
        bars_start(&c, Some(now() - Duration::minutes(40)), now()),
        now() - Duration::minutes(40)
    );
    // Never further back than the cap; a symbol with nothing stored reaches back to it.
    assert_eq!(
        bars_start(&c, Some(now() - Duration::days(3)), now()),
        now() - c.bar_backfill
    );
    assert_eq!(bars_start(&c, None, now()), now() - c.bar_backfill);
}

async fn venue(data: &MockServer, bars_start: &str) {
    Mock::given(method("GET"))
        .and(path("/v2/stocks/quotes/latest"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            // One-sided: no bid (a halt or an empty book).
            r#"{"quotes":{"AAPL":{"t":"2026-12-01T15:00:09Z","ap":189.37,"as":3,"bp":0,"bs":0}}}"#,
        ))
        .mount(data)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/stocks/trades/latest"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"trades":{}}"#))
        .mount(data)
        .await;
    // Only answers when asked from the expected start: a poll asking from elsewhere fails.
    Mock::given(method("GET"))
        .and(path("/v2/stocks/bars"))
        .and(query_param("start", bars_start))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            r#"{"bars":{"AAPL":[
              {"t":"2026-12-01T14:20:00Z","o":189.1,"h":189.4,"l":189.0,"c":189.3,"v":1500,"n":20,"vw":189.2},
              {"t":"2026-12-01T14:58:00Z","o":189.1,"h":189.4,"l":189.0,"c":189.3,"v":1500,"n":20,"vw":189.2},
              {"t":"2026-12-01T14:59:00Z","o":189.3,"h":189.4,"l":189.3,"c":189.37,"v":200,"n":3,"vw":189.35}
            ]},"next_page_token":null}"#,
        ))
        .mount(data)
        .await;
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn ingest_backfills_holds_back_unsettled_bars_and_records_one_sided_quotes(owner: PgPool) {
    let seed = seeded(&owner).await;
    let connection = seed.ids.connections[1];
    let api = role_pool(&owner, "desk_api").await;
    let worker = role_pool(&owner, "desk_worker").await;
    let mut t = tx::scoped(&api, seed.ids.tenant).await.unwrap();
    md::set_universe(&mut t, connection, &Universe::new(["AAPL"]).unwrap(), None)
        .await
        .unwrap();
    t.commit().await.unwrap();
    // The last bar stored before an outage started at 14:19.
    let mut t = tx::scoped(&worker, seed.ids.tenant).await.unwrap();
    let start: DateTime<Utc> = "2026-12-01T14:19:00Z".parse().unwrap();
    md::record_bars(
        &mut t,
        connection,
        &[market::source::MarketBar {
            symbol: "AAPL".into(),
            start,
            open: rust_decimal_macros::dec!(189),
            high: rust_decimal_macros::dec!(189),
            low: rust_decimal_macros::dec!(189),
            close: rust_decimal_macros::dec!(189),
            volume: rust_decimal_macros::dec!(1),
            trade_count: None,
            vwap: None,
            received_at: start + Duration::minutes(1),
            feed: "iex".into(),
        }],
        now(),
    )
    .await
    .unwrap();
    t.commit().await.unwrap();

    let data = MockServer::start().await;
    venue(&data, "2026-12-01T14:19:00Z").await;
    let client = AlpacaDataClient::new(
        AlpacaDataConfig {
            data_url: data.uri(),
            trading_url: data.uri(),
            allow_loopback_for_tests: true,
            ..AlpacaDataConfig::new(AlpacaDataVenue::Paper, "k".into(), "s".into())
        },
        Arc::new(FixedClock(now())),
    )
    .unwrap();
    let cfg = IngestConfig::new(seed.ids.tenant, connection);
    let report = poll_once(&worker, &cfg, &client, None, false, now())
        .await
        .unwrap();
    assert!(report.failures.is_empty(), "{report:?}");
    // 14:20 (backfilled) and 14:58 are stored; 14:59 ended 10 s ago, inside the grace.
    assert_eq!(report.bars, 2, "{report:?}");
    // The one-sided quote is recorded and blocks entries although it is fresh.
    assert_eq!(report.quotes, 1);
    let mut t = tx::scoped_read(&worker, seed.ids.tenant).await.unwrap();
    let st = md::staleness(&mut t, seed.ids.paper_account, "AAPL", now())
        .await
        .unwrap();
    assert!(st.freshness.code() == "fresh" && !st.executable);
    assert!(st.blocks_entry());
    assert_eq!(st.code(), "quote_not_executable");
    // No mark from a quote nobody can sell into; the stored bar ended too long ago.
    assert_eq!(
        md::mark(&mut t, seed.ids.paper_account, "AAPL", now())
            .await
            .unwrap(),
        None
    );
}

/// R-E 6: a listed symbol with no stored bar at all (quiet on IEX) must not make every poll
/// re-fetch the full eight-hour backfill for the whole universe.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_symbol_without_bars_does_not_repeat_the_full_backfill_every_poll(owner: PgPool) {
    let seed = seeded(&owner).await;
    let connection = seed.ids.connections[1];
    let api = role_pool(&owner, "desk_api").await;
    let worker = role_pool(&owner, "desk_worker").await;
    let mut t = tx::scoped(&api, seed.ids.tenant).await.unwrap();
    md::set_universe(
        &mut t,
        connection,
        &Universe::new(["AAPL", "QUIET"]).unwrap(),
        None,
    )
    .await
    .unwrap();
    t.commit().await.unwrap();

    let data = MockServer::start().await;
    for (route, body) in [
        ("/v2/stocks/quotes/latest", r#"{"quotes":{}}"#),
        ("/v2/stocks/trades/latest", r#"{"trades":{}}"#),
        ("/v2/stocks/bars", r#"{"bars":{},"next_page_token":null}"#),
    ] {
        Mock::given(method("GET"))
            .and(path(route))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .mount(&data)
            .await;
    }
    let client = AlpacaDataClient::new(
        AlpacaDataConfig {
            data_url: data.uri(),
            trading_url: data.uri(),
            allow_loopback_for_tests: true,
            ..AlpacaDataConfig::new(AlpacaDataVenue::Paper, "k".into(), "s".into())
        },
        Arc::new(FixedClock(now())),
    )
    .unwrap();
    let cfg = IngestConfig::new(seed.ids.tenant, connection);
    let first = now();
    let second = now() + Duration::minutes(1);
    for at in [first, second] {
        let report = poll_once(&worker, &cfg, &client, None, false, at)
            .await
            .unwrap();
        assert!(report.failures.is_empty(), "{report:?}");
    }
    let starts: Vec<DateTime<Utc>> = data
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == "/v2/stocks/bars")
        .map(|r| {
            r.url
                .query_pairs()
                .find(|(k, _)| k == "start")
                .expect("start")
                .1
                .parse()
                .expect("time")
        })
        .collect();
    assert_eq!(
        starts,
        [first - cfg.bar_backfill, second - cfg.bar_lookback,],
        "the second poll reaches back only the usual lookback"
    );
}
