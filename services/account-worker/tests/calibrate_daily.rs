//! The daily calibration job (finding-edge SW1, `calib-d@1`): stored as the worker role, idempotent,
//! and refuses intraday versions. (A `calib-d@1` row scores only an overnight version on paper:
//! `storage::calibration::derive_status_for`.)
use account_worker::calibrate_daily::{run, CalibrateDailyArgs};
use chrono::{DateTime, Duration, Utc};
use market::{Bar, Universe};
use rust_decimal::Decimal;
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use storage::market_data as md;
use storage::testkit::{role_pool, seeded};
use storage::tx;

fn strategies() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../strategies")
}

/// 300 weekdays (60 ISO weeks) of a gently rising series from Monday 2025-01-06.
fn spy() -> Vec<Bar> {
    let t0: DateTime<Utc> = "2025-01-06T14:30:00Z".parse().unwrap();
    (0..420)
        .map(|i| t0 + Duration::days(i))
        .filter(|t| chrono::Datelike::weekday(t).num_days_from_monday() < 5)
        .take(300)
        .enumerate()
        .map(|(i, start)| {
            let c = Decimal::from(100 + (i as i64 % 7)) + Decimal::from(i as i64) / Decimal::TEN;
            Bar {
                bar: i as u32,
                start,
                open: c,
                high: c,
                low: c,
                close: c,
                volume: 1_000_000,
            }
        })
        .collect()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn daily_calibrations_are_stored_once_and_idempotent(owner: PgPool) {
    let seed = seeded(&owner).await;
    let connection = seed.ids.connections[1];
    let api = role_pool(&owner, "desk_api").await;
    let mut t = tx::scoped(&api, seed.ids.tenant).await.unwrap();
    md::set_universe(&mut t, connection, &Universe::new(["SPY"]).unwrap(), None)
        .await
        .unwrap();
    t.commit().await.unwrap();
    let worker = role_pool(&owner, "desk_worker").await;
    let args = CalibrateDailyArgs {
        tenant: seed.ids.tenant,
        connection,
        versions: vec![],
        seed: 42,
        valid_days: 28,
        dry_run: false,
        fills: None,
    };
    let days = BTreeMap::from([("SPY".to_string(), spy())]);

    let first = run(&worker, &strategies(), args.clone(), &days)
        .await
        .unwrap();
    let mut ids: Vec<_> = first
        .pairs
        .iter()
        .map(|p| p.strategy_version_id.as_str())
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, ["daily-reversal@1", "relative-strength@1"]);
    assert!(first.pairs.iter().all(|p| p.created && !p.model_support));
    // SPY is not in the sector peer group: relative-strength never enters on it.
    let rs = first
        .pairs
        .iter()
        .find(|p| p.strategy_version_id == "relative-strength@1")
        .unwrap();
    assert_eq!(rs.trades, 0);

    let again = run(&worker, &strategies(), args.clone(), &days)
        .await
        .unwrap();
    assert!(again.pairs.iter().all(|p| !p.created));
    let methods: Vec<String> =
        sqlx::query_scalar("SELECT DISTINCT method_version FROM desk.calibration")
            .fetch_all(&owner)
            .await
            .unwrap();
    assert_eq!(methods, ["calib-d@1"]);

    // An intraday version is refused by name.
    let bad = CalibrateDailyArgs {
        versions: vec!["ema-crossover@1".into()],
        ..args
    };
    assert!(run(&worker, &strategies(), bad, &days).await.is_err());
}

/// D-P: gap-drift@1 is calibrated once over the job's symbol group, stored apart in
/// `desk.pooled_calibration` (never in `desk.calibration`), and idempotent per digest.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn gap_drift_is_calibrated_once_over_the_group_and_stored_apart(owner: PgPool) {
    let seed = seeded(&owner).await;
    let worker = role_pool(&owner, "desk_worker").await;
    let args = CalibrateDailyArgs {
        tenant: seed.ids.tenant,
        connection: seed.ids.connections[1],
        versions: vec!["gap-drift@1".into()],
        seed: 42,
        valid_days: 28,
        dry_run: false,
        fills: None,
    };
    let days = BTreeMap::from([("QQQ".to_string(), spy()), ("SPY".to_string(), spy())]);
    let first = run(&worker, &strategies(), args.clone(), &days)
        .await
        .unwrap();
    assert_eq!(first.pairs.len(), 1, "{:?}", first.pairs);
    let p = &first.pairs[0];
    assert_eq!(
        (p.symbol.as_str(), p.strategy_version_id.as_str(), p.created),
        ("QQQ+SPY", "gap-drift@1", true)
    );
    let again = run(&worker, &strategies(), args.clone(), &days)
        .await
        .unwrap();
    assert!(!again.pairs[0].created, "same inputs, same digest");
    let rows: Vec<(Vec<String>, String)> =
        sqlx::query_as("SELECT symbols, method_version FROM desk.pooled_calibration")
            .fetch_all(&owner)
            .await
            .unwrap();
    assert_eq!(
        rows,
        [(
            vec!["QQQ".to_string(), "SPY".to_string()],
            "calib-pd@1".to_string()
        )]
    );
    let single: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.calibration")
        .fetch_one(&owner)
        .await
        .unwrap();
    assert_eq!(
        single, 0,
        "a pooled calibration never lands where live approval reads"
    );
    // Fresh, so the discovery scan does not recalibrate it until it nears expiry.
    let until: DateTime<Utc> =
        sqlx::query_scalar("SELECT valid_until FROM desk.pooled_calibration")
            .fetch_one(&owner)
            .await
            .unwrap();
    let mut t = tx::scoped_read(&worker, seed.ids.tenant).await.unwrap();
    assert!(
        storage::pooled_calibration::fresh(&mut t, "gap-drift@1", until - Duration::days(1))
            .await
            .unwrap()
    );
    assert!(
        !storage::pooled_calibration::fresh(&mut t, "gap-drift@1", until)
            .await
            .unwrap()
    );
    t.commit().await.unwrap();
    // One symbol cannot be pooled: refused, not silently empty.
    let one = BTreeMap::from([("SPY".to_string(), spy())]);
    assert!(run(&worker, &strategies(), args, &one).await.is_err());
}

/// Alpaca's bars response for `symbols`: weekday daily bars stamped at New York midnight, each
/// symbol trending by its own step so the peer group has a strict ranking.
fn venue_body(symbols: &[&str]) -> serde_json::Value {
    let mut bars = serde_json::Map::new();
    for (k, s) in symbols.iter().enumerate() {
        let rows: Vec<serde_json::Value> = spy()
            .iter()
            .map(|b| {
                let c =
                    b.close + Decimal::from(k as i64) * Decimal::from(b.bar) / Decimal::from(50);
                let t = b.start.date_naive().and_hms_opt(5, 0, 0).unwrap().and_utc();
                serde_json::json!({"t": t.to_rfc3339(), "o": c.to_string(), "h": c.to_string(),
                    "l": c.to_string(), "c": c.to_string(), "v": 2_000_000})
            })
            .collect();
        bars.insert(s.to_string(), rows.into());
    }
    serde_json::json!({ "bars": bars, "next_page_token": null })
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn backfill_then_calibrate_end_to_end_against_a_mock_venue(owner: PgPool) {
    use account_worker::calibrate_daily::{backfill, job_symbols, load};
    use brokers::alpaca_data::{AlpacaDataClient, AlpacaDataConfig, AlpacaDataVenue};
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let seed = seeded(&owner).await;
    let connection = seed.ids.connections[1];
    let worker = role_pool(&owner, "desk_worker").await;
    let symbols = job_symbols(&["spy".into()], &[]);
    assert_eq!(symbols.len(), 12, "SPY plus the 11 sector funds");
    let names: Vec<&str> = symbols.iter().map(String::as_str).collect();

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/stocks/bars"))
        .and(query_param("timeframe", "1Day"))
        .and(query_param("adjustment", "all"))
        .and(query_param("feed", "iex"))
        .respond_with(ResponseTemplate::new(200).set_body_json(venue_body(&names)))
        .mount(&server)
        .await;
    let data = AlpacaDataClient::new(
        AlpacaDataConfig {
            data_url: server.uri(),
            trading_url: server.uri(),
            allow_loopback_for_tests: true,
            ..AlpacaDataConfig::new(AlpacaDataVenue::Paper, "k".into(), "s".into())
        },
        std::sync::Arc::new(domain::time::SystemClock),
    )
    .unwrap();
    let (from, to) = ("2025-01-01".parse().unwrap(), "2026-06-30".parse().unwrap());
    let tenant = seed.ids.tenant;
    let first = backfill(&worker, &data, tenant, connection, &symbols, from, to)
        .await
        .unwrap();
    assert_eq!(first, 12 * 300);
    // One request per symbol; the second run stores nothing.
    let again = backfill(&worker, &data, tenant, connection, &symbols, from, to)
        .await
        .unwrap();
    assert_eq!(again, 0);

    let days = load(&worker, tenant, connection, &symbols, from, to)
        .await
        .unwrap();
    assert_eq!(days.len(), 12);
    let args = CalibrateDailyArgs {
        tenant,
        connection,
        versions: vec!["relative-strength@1".into()],
        seed: 42,
        valid_days: 7,
        dry_run: true,
        fills: None,
    };
    let report = run(&worker, &strategies(), args, &days).await.unwrap();
    assert_eq!(report.pairs.len(), 12);
    let trades = |s: &str| report.pairs.iter().find(|p| p.symbol == s).unwrap().trades;
    // The three steepest funds (the last three in PEER_GROUP order) rank top 3 every week and trade;
    // the bottom of the group and SPY (not in the group) never do.
    assert!(trades("XLY") > 0 && trades("XLV") > 0 && trades("XLU") > 0);
    assert_eq!((trades("XLB"), trades("SPY")), (0, 0));
}
