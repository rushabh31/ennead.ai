//! Overnight-paper design 10 (slice N-G): the worker's lock points. The gateway refusal of an
//! overnight command is tested next to the private drain (`dispatch::tests`); here, the scan never
//! starts an overnight run for a live account. Database calls run as `desk_worker`.
use account_worker::market_scan::{live_overnight_refused, ScanPort, StoragePort};
use chrono::{DateTime, Utc};
use domain::enums::Environment;
use domain::ids::MandateId;
use sqlx::PgPool;
use std::path::PathBuf;
use storage::testkit::{role_pool, seeded};

fn strategies() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../strategies")
}

fn manifests() -> Vec<strategy::StrategyManifest> {
    let mut all = strategy::load_manifests(&strategies()).expect("fixture manifests");
    all.extend(
        strategy::manifest::load_manifests_for(&strategies(), domain::live::RunSource::Market)
            .expect("market manifests"),
    );
    all
}

fn ids(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn a_live_mandate_that_allows_an_overnight_version_is_never_scanned() {
    let all = manifests();
    let m = Some(all.as_slice());
    let overnight = ids(&["range-breakout@2", "daily-reversal@1"]);
    let intraday = ids(&["range-breakout@2", "event-continuation@6"]);
    assert!(live_overnight_refused(Environment::Live, &overnight, m));
    assert!(!live_overnight_refused(Environment::Live, &intraday, m));
    // Paper overnight is the point of the design.
    assert!(!live_overnight_refused(Environment::Paper, &overnight, m));
    // Fail closed: an unknown version or unreadable manifests count as overnight on live.
    assert!(live_overnight_refused(
        Environment::Live,
        &ids(&["nope@1"]),
        m
    ));
    assert!(live_overnight_refused(Environment::Live, &intraday, None));
}

/// The production port asks before any Market read: a live mandate that pins an overnight
/// version never qualifies, with the operator flag on.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_scan_port_never_qualifies_a_live_overnight_mandate(owner: PgPool) {
    let t = seeded(&owner).await;
    let live = MandateId::new_v4();
    sqlx::query(
        "INSERT INTO desk.mandate (tenant_id, mandate_id, account_id, environment,
                                   current_revision, active_revision)
         VALUES ($1, $2, $3, 'live', 1, 1)",
    )
    .bind(t.ids.tenant.as_uuid())
    .bind(live.as_uuid())
    .bind(t.ids.live_account.as_uuid())
    .execute(&owner)
    .await
    .expect("live mandate");
    sqlx::raw_sql(&format!(
        "CREATE TEMP TABLE v AS SELECT * FROM desk.mandate_version
           WHERE mandate_id = '{seeded}' ORDER BY revision LIMIT 1;
         UPDATE v SET mandate_id = '{live}', revision = 1, status = 'active',
                      strategy_version_ids = ARRAY['range-breakout@2','daily-reversal@1'];
         INSERT INTO desk.mandate_version SELECT * FROM v;",
        seeded = t.ids.mandate,
    ))
    .execute(&owner)
    .await
    .expect("live revision");
    let worker = role_pool(&owner, "desk_worker").await;
    let port = StoragePort::new(worker, strategies(), true);
    let now: DateTime<Utc> = "2026-12-01T15:00:00Z".parse().unwrap();

    let qualifies = port
        .would_qualify(t.ids.tenant, live, "AAPL", now)
        .await
        .expect("asked");

    assert!(!qualifies);
}

/// Pins `ids` on every revision of the seeded paper mandate.
async fn pin_paper(owner: &PgPool, mandate: MandateId, ids: &[&str]) {
    sqlx::query("UPDATE desk.mandate_version SET strategy_version_ids = $2 WHERE mandate_id = $1")
        .bind(mandate.as_uuid())
        .bind(ids.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        .execute(owner)
        .await
        .expect("pin");
}

fn data_client(
    server: &wiremock::MockServer,
) -> std::sync::Arc<brokers::alpaca_data::AlpacaDataClient> {
    use brokers::alpaca_data::{AlpacaDataClient, AlpacaDataConfig, AlpacaDataVenue};
    std::sync::Arc::new(
        AlpacaDataClient::new(
            AlpacaDataConfig {
                data_url: server.uri(),
                trading_url: server.uri(),
                allow_loopback_for_tests: true,
                ..AlpacaDataConfig::new(AlpacaDataVenue::Paper, "PK".into(), "s".into())
            },
            std::sync::Arc::new(domain::time::FixedClock(
                "2026-12-01T15:00:00Z".parse().unwrap(),
            )),
        )
        .unwrap(),
    )
}

fn start_input(mandate: MandateId) -> storage::market_runs::StartMarketRunInput {
    storage::market_runs::StartMarketRunInput {
        mandate_id: mandate,
        symbol: "AAPL".into(),
        trigger: "scan".into(),
        idempotency_key: "scan:overnight:AAPL".into(),
    }
}

async fn count(owner: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar(sql)
        .fetch_one(owner)
        .await
        .expect("count")
}

/// Lead follow-up to N-C: before the scan starts a paper run whose mandate pins an overnight
/// version, it reads that symbol's corporate actions through today + 16 days. A failed read, or
/// no data client, starts nothing.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_overnight_paper_start_reads_corporate_actions_first(owner: PgPool) {
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let t = seeded(&owner).await;
    let mandate = t.ids.mandate;
    pin_paper(&owner, mandate, &["range-breakout@2", "daily-reversal@1"]).await;
    let worker = role_pool(&owner, "desk_worker").await;
    let now: DateTime<Utc> = "2026-12-01T15:00:00Z".parse().unwrap();
    let connection = t.ids.connections[1];

    // No data client: refused before any start.
    let port = StoragePort::new(worker.clone(), strategies(), false);
    let err = port
        .start(t.ids.tenant, start_input(mandate), now)
        .await
        .expect_err("no client");
    assert!(err.to_string().contains("orporate"), "{err}");

    // The venue refuses: nothing stored, nothing started.
    let refused = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/corporate-actions"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&refused)
        .await;
    let mut port = StoragePort::new(worker.clone(), strategies(), false);
    port.corporate_actions = Some((connection, data_client(&refused)));
    assert!(port
        .start(t.ids.tenant, start_input(mandate), now)
        .await
        .is_err());
    assert_eq!(
        count(&owner, "SELECT count(*) FROM desk.corporate_action_read").await,
        0
    );
    assert_eq!(
        count(
            &owner,
            "SELECT count(*) FROM desk.workflow_run WHERE trigger = 'scan'"
        )
        .await,
        0
    );

    // A clean read through 2026-12-17 is stored before the start.
    let ok = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/corporate-actions"))
        .and(query_param("end", "2026-12-17"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "corporate_actions": {}, "next_page_token": null
        })))
        .expect(1)
        .mount(&ok)
        .await;
    port.corporate_actions = Some((connection, data_client(&ok)));
    let _ = port.start(t.ids.tenant, start_input(mandate), now).await;
    assert_eq!(
        count(
            &owner,
            "SELECT count(*) FROM desk.corporate_action_read WHERE symbol = 'AAPL'"
        )
        .await,
        1
    );
}

/// A paper mandate without an overnight version reads nothing (no client needed).
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_intraday_start_reads_no_corporate_actions(owner: PgPool) {
    let t = seeded(&owner).await;
    let worker = role_pool(&owner, "desk_worker").await;
    let now: DateTime<Utc> = "2026-12-01T15:00:00Z".parse().unwrap();
    let port = StoragePort::new(worker, strategies(), false);
    if let Err(err) = port
        .start(t.ids.tenant, start_input(t.ids.mandate), now)
        .await
    {
        assert!(!err.to_string().contains("orporate"), "{err}");
    }
}
