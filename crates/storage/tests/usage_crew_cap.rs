//! M1 (user, 2026-12-03, D7 b): every model call on a Market run also spends from a tenant-wide
//! per-UTC-day cap of $5.00, on top of the run and mandate-day budgets. Runs as `desk_api`.
use chrono::{DateTime, TimeZone, Utc};
use domain::enums::{Environment, RoleKey};
use domain::error::ErrorCode;
use domain::ids::{MandateId, RunId};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use storage::testkit::{role_pool, second_tenant, seeded, SeededTenant};
use storage::usage::{self, ReserveRequest, MARKET_DAY_MODEL_CAP_USD};
use storage::StorageError;
use uuid::Uuid;

fn day(d: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, d, 16, 0, 0).unwrap()
}

/// Lifts the run and mandate-day budgets of every mandate so only the market cap can bind.
async fn loose_caps(owner: &PgPool) {
    sqlx::query(
        "UPDATE desk.mandate_version
            SET policy = jsonb_set(policy, '{per_run_model_cap}', to_jsonb('100'::text)),
                daily_model_budget_usd = 100",
    )
    .execute(owner)
    .await
    .unwrap();
}

/// A copy of the tenant's seeded mandate under a new id.
async fn second_mandate(owner: &PgPool, t: &SeededTenant) -> MandateId {
    let id = MandateId::from_uuid(Uuid::new_v4());
    for table in ["mandate", "mandate_version"] {
        sqlx::query(&format!(
            "INSERT INTO desk.{table} SELECT (jsonb_populate_record(NULL::desk.{table},
                 to_jsonb(m) || jsonb_build_object('mandate_id', $2::uuid))).*
               FROM desk.{table} m WHERE m.tenant_id = $1 AND m.mandate_id = $3"
        ))
        .bind(t.ids.tenant.as_uuid())
        .bind(id.as_uuid())
        .bind(t.ids.mandate.as_uuid())
        .execute(owner)
        .await
        .unwrap();
    }
    id
}

/// A run created at `at`: a Market run (wall clock, real symbol) or a fixture run.
async fn run(
    owner: &PgPool,
    t: &SeededTenant,
    mandate: MandateId,
    at: DateTime<Utc>,
    market: bool,
) -> RunId {
    let id = RunId::new_v4();
    let mut tx = owner.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
           mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
           idempotency_key, request_hash, created_at, run_source, market_symbol,
           market_connection_id)
         VALUES ($1,$2,$3,$4,'paper',$5,1,'full_team',
           CASE WHEN $7 THEN NULL ELSE 'earnings-session' END,'manual','Researching','[]',
           $6,'h',$8, CASE WHEN $7 THEN 'market' ELSE 'fixture' END,
           CASE WHEN $7 THEN 'AAPL' END, CASE WHEN $7 THEN $9::uuid END)",
    )
    .bind(t.ids.tenant.as_uuid())
    .bind(id.as_uuid())
    .bind(format!("R-{}", id.as_uuid().as_u128() % 1_000_000))
    .bind(t.ids.paper_account.as_uuid())
    .bind(mandate.as_uuid())
    .bind(id.to_string())
    .bind(market)
    .bind(at)
    .bind(t.ids.connections[1].as_uuid())
    .execute(&mut *tx)
    .await
    .unwrap();
    if market {
        sqlx::query(
            "INSERT INTO desk.run_clock (tenant_id, run_id, clock_kind, session_start, bar,
               pace_mode) VALUES ($1,$2,'wall',$3,30,'instant')",
        )
        .bind(t.ids.tenant.as_uuid())
        .bind(id.as_uuid())
        .bind(at)
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    id
}

async fn reserve(
    api: &PgPool,
    t: &SeededTenant,
    run: RunId,
    inv: &str,
    usd: Decimal,
) -> Result<(), StorageError> {
    usage::reserve(
        api,
        t.ids.tenant,
        ReserveRequest {
            run_id: run,
            role: RoleKey::NewsAnalyst,
            logical_invocation: inv.into(),
            max_cost: usd,
        },
    )
    .await
    .map(|_| ())
}

fn exhausted(r: Result<(), StorageError>) {
    match r {
        Err(StorageError::Api(e)) => assert_eq!(e.code, ErrorCode::BudgetExhausted, "{e:?}"),
        other => panic!("expected BUDGET_EXHAUSTED, got {other:?}"),
    }
}

#[test]
fn usage_market_cap_is_five_dollars() {
    assert_eq!(MARKET_DAY_MODEL_CAP_USD, dec!(5.00));
}

#[test]
fn usage_market_roles_widen_only_on_paper() {
    assert_eq!(
        usage::market_roles(Environment::Live),
        &[RoleKey::NewsAnalyst]
    );
    let paper = usage::market_roles(Environment::Paper);
    assert!(paper.contains(&RoleKey::NewsAnalyst) && paper.len() > 1);
    // P1b: the paper position agent picks a registered exit policy id (Rust computes the levels)
    assert!(paper.contains(&RoleKey::PositionMonitor));
    // the crew never plans, sizes, selects or reviews a Market run
    for r in [
        RoleKey::Coordinator,
        RoleKey::StrategySelector,
        RoleKey::PortfolioPlanner,
        RoleKey::OutcomeReviewer,
    ] {
        assert!(!paper.contains(&r), "{r:?}");
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn usage_market_cap_spans_mandates_per_utc_day_and_tenant(owner: PgPool) {
    let a = seeded(&owner).await;
    let b = second_tenant(&owner).await;
    loose_caps(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let m2 = second_mandate(&owner, &a).await;

    let r1 = run(&owner, &a, a.ids.mandate, day(20), true).await;
    let r2 = run(&owner, &a, m2, day(20), true).await;
    reserve(&api, &a, r1, "news_analyst:collect:1", dec!(3.00))
        .await
        .unwrap();
    reserve(&api, &a, r2, "news_analyst:collect:1", dec!(2.00))
        .await
        .unwrap();
    // $5.00 summed across two mandates on one UTC day: one cent more is refused
    exhausted(reserve(&api, &a, r2, "technical_analyst:collect:1", dec!(0.01)).await);

    // the next UTC day is fresh
    let r3 = run(&owner, &a, a.ids.mandate, day(21), true).await;
    reserve(&api, &a, r3, "news_analyst:collect:1", dec!(5.00))
        .await
        .unwrap();

    // another tenant is unaffected
    let rb = run(&owner, &b, b.ids.mandate, day(20), true).await;
    reserve(&api, &b, rb, "news_analyst:collect:1", dec!(5.00))
        .await
        .unwrap();

    // a fixture run does not spend from the Market cap
    let rf = run(&owner, &a, a.ids.mandate, day(20), false).await;
    reserve(&api, &a, rf, "news_analyst:collect:1", dec!(3.00))
        .await
        .unwrap();
}
