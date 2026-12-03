//! Finding-edge N: news backfill against a local mock Alpaca news server and a fresh database
//! (worker role). Alpaca news history has never been exercised against the real service.
use account_worker::news_backfill::{backfill, BackfillReport};
use brokers::alpaca_data::{AlpacaDataConfig, AlpacaDataVenue};
use brokers::alpaca_news::AlpacaNewsClient;
use chrono::{DateTime, Duration, Utc};
use domain::time::FixedClock;
use market::Universe;
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use storage::market_data as md;
use storage::testkit::{role_pool, seeded};
use storage::tx;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

fn t(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

fn now() -> DateTime<Utc> {
    t("2026-12-01T15:00:30Z")
}

fn query(req: &Request, key: &str) -> String {
    req.url
        .query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default()
}

/// AAPL's first week is busier than one call can page through; with `day_overflows`, so is each
/// of its days. Every other window returns one item published an hour after its start.
struct Venue {
    day_overflows: bool,
}

impl Respond for Venue {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let symbol = query(req, "symbols");
        let (start, end) = (t(&query(req, "start")), t(&query(req, "end")));
        let busy = symbol == "AAPL"
            && start < t("2026-11-08T00:00:00Z")
            && (end - start > Duration::days(1) || self.day_overflows);
        let id = if busy {
            1
        } else {
            // A distinct id per symbol and window.
            let n = (start - t("2026-11-01T00:00:00Z")).num_hours();
            if symbol == "AAPL" {
                1_000 + n
            } else {
                2_000 + n
            }
        };
        let at = (start + Duration::hours(1)).to_rfc3339();
        ResponseTemplate::new(200).set_body_json(json!({
            "news": [{"id": id, "headline": format!("{symbol} story {id}"), "author": "a",
                      "created_at": at, "updated_at": at, "summary": "", "content": "",
                      "url": "https://example.com/n", "images": [], "symbols": [symbol],
                      "source": "benzinga"}],
            "next_page_token": if busy { json!("more") } else { json!(null) }
        }))
    }
}

async fn setup(
    owner: &PgPool,
    day_overflows: bool,
) -> (
    PgPool,
    storage::testkit::SeededTenant,
    MockServer,
    AlpacaNewsClient,
) {
    let seed = seeded(owner).await;
    let connection = seed.ids.connections[1];
    let api = role_pool(owner, "desk_api").await;
    let mut tx = tx::scoped(&api, seed.ids.tenant).await.unwrap();
    md::set_universe(
        &mut tx,
        connection,
        &Universe::new(["AAPL", "MSFT"]).unwrap(),
        None,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1beta1/news"))
        .respond_with(Venue { day_overflows })
        .mount(&server)
        .await;
    let cfg = AlpacaDataConfig {
        data_url: server.uri(),
        trading_url: server.uri(),
        allow_loopback_for_tests: true,
        ..AlpacaDataConfig::new(AlpacaDataVenue::Paper, "k".into(), "s".into())
    };
    let client = AlpacaNewsClient::new(cfg, Arc::new(FixedClock(now()))).unwrap();
    (role_pool(owner, "desk_worker").await, seed, server, client)
}

fn symbols() -> Vec<String> {
    vec!["AAPL".into(), "MSFT".into()]
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn one_symbol_and_one_week_per_call_a_full_week_splits_into_days_and_a_rerun_stores_nothing(
    owner: PgPool,
) {
    let (worker, seed, server, client) = setup(&owner, false).await;
    let (tenant, connection) = (seed.ids.tenant, seed.ids.connections[1]);
    let (from, to) = (t("2026-11-01T00:00:00Z"), t("2026-11-15T00:00:00Z"));

    let first = backfill(&worker, tenant, connection, &client, &symbols(), from, to)
        .await
        .unwrap();
    // AAPL: 2 weeks + 7 days of its overflowing first week; MSFT: 2 weeks. Items: AAPL 7 days +
    // week 2, MSFT 2 weeks. The overflowing week's pages are never stored.
    assert_eq!(
        first,
        BackfillReport {
            calls: 11,
            read: 10,
            stored: 10
        }
    );

    for req in server.received_requests().await.unwrap() {
        assert_eq!(req.method.as_str(), "GET");
        let symbol = query(&req, "symbols");
        assert!(!symbol.contains(','), "one symbol per call: {symbol}");
        let span = t(&query(&req, "end")) - t(&query(&req, "start"));
        assert!(span <= Duration::days(7), "one week at most: {span}");
    }

    let mut tx = tx::scoped(&worker, tenant).await.unwrap();
    let (rows, overflow, early): (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE venue_id = '1'),
                count(*) FILTER (WHERE received_at < $1)
           FROM desk.news_item",
    )
    .bind(now())
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!((rows, overflow), (10, 0));
    // No look-ahead: a backfilled row was received when it was read, not when it was published.
    assert_eq!(early, 0);

    let again = backfill(&worker, tenant, connection, &client, &symbols(), from, to)
        .await
        .unwrap();
    assert_eq!(again.stored, 0);
    assert_eq!(again.read, 10);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_day_past_the_page_cap_is_an_error_not_a_truncated_history(owner: PgPool) {
    let (worker, seed, _server, client) = setup(&owner, true).await;
    let err = backfill(
        &worker,
        seed.ids.tenant,
        seed.ids.connections[1],
        &client,
        &["AAPL".into()],
        t("2026-11-01T00:00:00Z"),
        t("2026-11-08T00:00:00Z"),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("page cap"), "{err}");
}
