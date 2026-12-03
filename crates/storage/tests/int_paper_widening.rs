//! SW2 slice INT (owner decision 2026-12-03): a paper Market run may use every Market strategy
//! version (overnight ones only with `overnight_exposure`); live keeps the pinned twins. A daily
//! calibration (`calib-d@1`) scores only an overnight version, `calib@2` only an intraday one.
//! Every request runs as `desk_api` / `desk_worker`.
use calibration::{CalibrationBody, CostModel, MethodParams};
use chrono::{DateTime, NaiveDate, Utc};
use domain::enums::Environment;
use domain::ids::{IntentId, MandateId};
use domain::live::RunSource;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use std::path::Path;
use storage::testkit::{role_pool, seeded, SeededTenant};
use storage::{tx, StorageError};

const OVERNIGHT: [&str; 3] = ["daily-reversal@1", "gap-drift@1", "relative-strength@1"];

fn now() -> DateTime<Utc> {
    "2026-12-01T15:00:00Z".parse().unwrap()
}

fn market_versions(overnight: bool) -> Vec<String> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../strategies");
    strategy::load_manifests_for(&dir, RunSource::Market)
        .unwrap()
        .into_iter()
        .map(|m| m.strategy_version_id)
        .filter(|v| overnight || !OVERNIGHT.contains(&v.as_str()))
        .collect()
}

async fn strategies(api: &PgPool, t: &SeededTenant, mandate: MandateId) -> Vec<String> {
    let mut tr = tx::scoped(api, t.ids.tenant).await.unwrap();
    storage::research::mandate_state(&mut tr, mandate, None, None)
        .await
        .unwrap()
        .strategies
}

async fn set_overnight(owner: &PgPool, mandate: MandateId) {
    sqlx::query(
        "UPDATE desk.mandate_version
            SET policy = jsonb_set(policy, '{overnight_exposure}', 'true'::jsonb)
          WHERE mandate_id = $1",
    )
    .bind(mandate.as_uuid())
    .execute(owner)
    .await
    .unwrap();
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_paper_market_run_may_use_every_market_version(owner: PgPool) {
    let t = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let got = strategies(&api, &t, t.ids.mandate).await;
    // The pinned twins first (as before), then every other Market version; no overnight one.
    assert_eq!(&got[..2], ["event-continuation@3", "event-continuation@4"]);
    let mut want = market_versions(false);
    want.push("event-continuation@3".into());
    assert_eq!(sorted(got), sorted(want));

    set_overnight(&owner, t.ids.mandate).await;
    let got = strategies(&api, &t, t.ids.mandate).await;
    let mut want = market_versions(true);
    want.push("event-continuation@3".into());
    assert_eq!(sorted(got), sorted(want));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_live_market_run_keeps_the_pinned_twins(owner: PgPool) {
    let t = seeded(&owner).await;
    let id = uuid::Uuid::new_v4();
    sqlx::query(
        "INSERT INTO desk.mandate (tenant_id, mandate_id, account_id, environment,
           current_revision, active_revision, paused)
         SELECT tenant_id, $2, $3, 'live', current_revision, active_revision, paused
           FROM desk.mandate WHERE mandate_id = $1",
    )
    .bind(t.ids.mandate.as_uuid())
    .bind(id)
    .bind(t.ids.live_account.as_uuid())
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO desk.mandate_version
         SELECT (jsonb_populate_record(NULL::desk.mandate_version,
                   to_jsonb(v) || jsonb_build_object('mandate_id', $2::uuid))).*
           FROM desk.mandate_version v WHERE v.mandate_id = $1",
    )
    .bind(t.ids.mandate.as_uuid())
    .bind(id)
    .execute(&owner)
    .await
    .unwrap();
    let live = MandateId::from_uuid(id);
    let api = role_pool(&owner, "desk_api").await;
    let want = domain::policy::market_strategies_for(&["event-continuation@3".to_string()]);
    assert_eq!(strategies(&api, &t, live).await, want);
    // Not even a (database-refused) overnight flag widens live.
    set_overnight(&owner, live).await;
    assert_eq!(strategies(&api, &t, live).await, want);
}

async fn calibrate(owner: &PgPool, t: &SeededTenant, symbol: &str, version: &str, method: &str) {
    let digest: String = sqlx::query_scalar(
        "SELECT content_digest FROM desk.strategy_version WHERE strategy_version_id = $1",
    )
    .bind(version)
    .fetch_one(owner)
    .await
    .unwrap();
    let to: NaiveDate = "2026-11-27".parse().unwrap();
    let days = chrono::Duration::days;
    let body = CalibrationBody {
        symbol: symbol.into(),
        strategy_version_id: version.into(),
        manifest_digest: digest,
        method_version: method.into(),
        params: MethodParams::default(),
        cost_model: CostModel {
            half_spread_bp: dec!(3),
            slippage_bp: dec!(1),
            stop_slippage_bp: dec!(2),
            fee_per_execution: dec!(0),
            half_spread_source: "floor".into(),
            half_spread_samples: 0,
            half_spread_sessions: 0,
            half_spread_percentile: rust_decimal::Decimal::ZERO,
        },
        seed: 42,
        feed: "iex".into(),
        universe_size: 3,
        data_from: to - days(120),
        data_to: to,
        selection_from: to - days(120),
        selection_to: to - days(90),
        evaluation_from: to - days(89),
        evaluation_to: to,
        data_digest: "sha256:aa".into(),
        family_size: 10,
        signals: 120,
        unfilled: 4,
        selection_trades: 20,
        sample_size: 84,
        trade_sessions: 31,
        ev_net: Some(dec!(4.50)),
        lower_bound: Some(dec!(1.20)),
        es95: Some(dec!(18.00)),
        stdev: Some(dec!(9.00)),
        stress_ratio: Some(dec!(2.5)),
        model_support: true,
        support_reasons: vec![],
        capacity_ok: true,
        lambda: dec!(0.10),
        reserved_capital: dec!(2000.00),
        valid_until: "2026-12-20T21:00:00Z".parse().unwrap(),
    };
    let worker = role_pool(owner, "desk_worker").await;
    let mut tr = tx::scoped(&worker, t.ids.tenant).await.unwrap();
    storage::calibration::insert(&mut tr, t.ids.connections[1], &body)
        .await
        .unwrap();
    tr.commit().await.unwrap();
}

async fn usable(api: &PgPool, t: &SeededTenant, symbol: &str, version: &str) -> bool {
    let mut tr = tx::scoped(api, t.ids.tenant).await.unwrap();
    storage::calibration::load_for_run(
        &mut tr,
        Environment::Paper,
        symbol,
        &[version.to_string()],
        dec!(25),
        dec!(100),
        now(),
    )
    .await
    .unwrap()
    .is_some()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_daily_calibration_scores_only_an_overnight_version(owner: PgPool) {
    let t = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let (daily, intraday) = (
        calibration::daily::METHOD_VERSION,
        calibration::types::METHOD_VERSION,
    );
    calibrate(&owner, &t, "AAA", "daily-reversal@1", daily).await;
    calibrate(&owner, &t, "BBB", "daily-reversal@1", intraday).await;
    calibrate(&owner, &t, "AAA", "ema-crossover@1", daily).await;
    calibrate(&owner, &t, "BBB", "ema-crossover@1", intraday).await;
    assert!(usable(&api, &t, "AAA", "daily-reversal@1").await);
    assert!(!usable(&api, &t, "BBB", "daily-reversal@1").await);
    assert!(!usable(&api, &t, "AAA", "ema-crossover@1").await);
    assert!(usable(&api, &t, "BBB", "ema-crossover@1").await);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_daily_calibration_is_never_approved_for_live(owner: PgPool) {
    let t = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    calibrate(
        &owner,
        &t,
        "AAA",
        "daily-reversal@1",
        calibration::daily::METHOD_VERSION,
    )
    .await;
    let id: uuid::Uuid = sqlx::query_scalar("SELECT calibration_id FROM desk.calibration")
        .fetch_one(&owner)
        .await
        .unwrap();
    let view = storage::calibration::get(&api, t.ids.tenant, id, now())
        .await
        .unwrap();
    let err = storage::calibration::approve(
        &api,
        t.ids.tenant,
        t.ids.user,
        id,
        storage::calibration::ApproveCalibrationInput {
            confirm: format!("{}{}", storage::calibration::APPROVE_PREFIX, view.row.label),
            digest: view.row.digest.clone(),
            note: None,
        },
        0,
        now(),
    )
    .await
    .unwrap_err();
    match err {
        StorageError::Api(e) => {
            assert_eq!(e.gate, Some(domain::enums::GateCode::OvernightNotPaper))
        }
        e => panic!("{e}"),
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_unknown_intent_reads_as_overnight(owner: PgPool) {
    let t = seeded(&owner).await;
    let worker = role_pool(&owner, "desk_worker").await;
    let unknown = IntentId::from_uuid(uuid::Uuid::new_v4());
    assert!(storage::admission::exploration::intent_holds_overnight(
        &worker,
        t.ids.tenant,
        unknown
    )
    .await
    .unwrap());
}
