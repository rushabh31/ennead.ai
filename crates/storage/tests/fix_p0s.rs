//! Fix wave P0-S: migration 0008 (grants, RLS, Alpaca binding lookup) and gateway selection.
//! Every assertion about access runs as an app role, never the superuser.
use domain::enums::{Environment, GatewayKind};
use domain::error::ErrorCode;
use sqlx::PgPool;
use storage::connections::gateway_for_account;
use storage::testkit::{role_pool, second_tenant, seeded, SeededTenant};
use storage::{tx, StorageError};
use uuid::Uuid;

const DENIED: &str = "42501";

/// SQLSTATE of a statement run in a tenant-scoped transaction that is always rolled back.
async fn sqlstate(pool: &PgPool, t: &SeededTenant, sql: &str) -> Option<String> {
    let mut tx = tx::scoped(pool, t.ids.tenant).await.unwrap();
    match sqlx::query(sql).execute(&mut *tx).await {
        Ok(_) => None,
        Err(sqlx::Error::Database(e)) => e.code().map(|c| c.into_owned()),
        Err(e) => panic!("{sql}: {e}"),
    }
}

async fn visible(pool: &PgPool, t: &SeededTenant, table: &str) -> i64 {
    let mut tx = tx::scoped(pool, t.ids.tenant).await.unwrap();
    sqlx::query_scalar(&format!("SELECT count(*) FROM desk.{table}"))
        .fetch_one(&mut *tx)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn new_tables_are_tenant_isolated(owner: PgPool) {
    let a = seeded(&owner).await;
    let b = second_tenant(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let worker = role_pool(&owner, "desk_worker").await;

    let check = format!(
        "INSERT INTO desk.model_check (tenant_id, check_id, kind, provider_id)
         VALUES ('{}', '{}', 'provider_probe', '{}')",
        a.ids.tenant,
        Uuid::new_v4(),
        a.ids.providers[0]
    );
    let risk = format!(
        "INSERT INTO desk.mandate_risk_state (tenant_id, mandate_id) VALUES ('{}', '{}')",
        a.ids.tenant, a.ids.mandate
    );
    let mut t = tx::scoped(&api, a.ids.tenant).await.unwrap();
    for sql in [&check, &risk] {
        sqlx::query(sql).execute(&mut *t).await.unwrap();
    }
    t.commit().await.unwrap();

    assert_eq!(visible(&api, &a, "model_check").await, 1);
    assert_eq!(visible(&api, &a, "mandate_risk_state").await, 1);
    assert_eq!(visible(&api, &b, "model_check").await, 0);
    assert_eq!(visible(&api, &b, "mandate_risk_state").await, 0);
    assert_eq!(visible(&worker, &a, "mandate_risk_state").await, 1);
    assert_eq!(visible(&worker, &b, "mandate_risk_state").await, 0);
    // Tenant B cannot write a row for tenant A.
    for sql in [&check, &risk] {
        assert_eq!(sqlstate(&api, &b, sql).await.as_deref(), Some(DENIED));
    }
    // State, not a log: both writers may update it; nobody may delete.
    let update = "UPDATE desk.mandate_risk_state SET consecutive_losses = 1";
    assert_eq!(sqlstate(&api, &a, update).await, None);
    assert_eq!(sqlstate(&worker, &a, update).await, None);
    assert_eq!(
        sqlstate(&api, &a, "UPDATE desk.model_check SET status = 'passed'").await,
        None
    );
    for sql in [
        "DELETE FROM desk.model_check",
        "DELETE FROM desk.mandate_risk_state",
    ] {
        assert_eq!(sqlstate(&api, &a, sql).await.as_deref(), Some(DENIED));
    }
    // The account worker has no access to model checks.
    assert_eq!(
        sqlstate(&worker, &a, "SELECT 1 FROM desk.model_check")
            .await
            .as_deref(),
        Some(DENIED)
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn app_roles_cannot_rewrite_market_or_tenant_rows(owner: PgPool) {
    let a = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let worker = role_pool(&owner, "desk_worker").await;
    let insert_tenant = "INSERT INTO desk.tenant (tenant_id, name) VALUES (gen_random_uuid(), 'x')";

    for pool in [&api, &worker] {
        for sql in [
            "UPDATE desk.snapshot SET digest = digest",
            "UPDATE desk.feature_window SET feature_version = feature_version",
            "UPDATE desk.tenant SET name = name",
            "UPDATE desk.research_job SET status = status",
            "UPDATE desk.research_job SET payload = payload",
        ] {
            assert_eq!(
                sqlstate(pool, &a, sql).await.as_deref(),
                Some(DENIED),
                "{sql}"
            );
        }
        // The one column the workers' watch scheduling writes.
        let schedule = "UPDATE desk.research_job SET next_attempt_at = now()";
        assert_eq!(sqlstate(pool, &a, schedule).await, None);
    }
    for sql in [
        insert_tenant,
        "INSERT INTO desk.feature_window SELECT * FROM desk.feature_window",
    ] {
        assert_eq!(
            sqlstate(&api, &a, sql).await.as_deref(),
            Some(DENIED),
            "{sql}"
        );
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn model_check_jobs_can_be_queued(owner: PgPool) {
    let a = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let sql = format!(
        "INSERT INTO desk.research_job (tenant_id, run_id, kind, dedupe_key)
         VALUES ('{}', gen_random_uuid(), 'model.check', 'check')",
        a.ids.tenant
    );
    assert_eq!(sqlstate(&api, &a, &sql).await, None);
}

async fn bindings(pool: &PgPool) -> Vec<(Uuid, Uuid, String)> {
    sqlx::query_as(
        "SELECT tenant_id, account_id, external_account_ref
           FROM desk.alpaca_paper_bindings() ORDER BY tenant_id",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn alpaca_paper_bindings_span_tenants_for_the_worker_only(owner: PgPool) {
    let a = seeded(&owner).await;
    let b = second_tenant(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let worker = role_pool(&owner, "desk_worker").await;

    // Seeded placeholders (`local:`) are not broker accounts and bind nothing (FIX-EXEC2).
    assert!(bindings(&worker).await.is_empty());
    // Each tenant routes to its own real broker account.
    sqlx::raw_sql(
        "UPDATE desk.broker_connection SET external_account_ref = 'PA-' || tenant_id::text
          WHERE broker = 'alpaca' AND environment = 'paper';
         UPDATE desk.broker_connection SET support_status = 'withdrawn' WHERE broker = 'simulator'",
    )
    .execute(&owner)
    .await
    .unwrap();

    // No tenant is set on the connection: the definer function is the only cross-tenant path.
    let rows = bindings(&worker).await;
    let mut expected = [&a, &b].map(|t| {
        (
            t.ids.tenant.as_uuid(),
            t.ids.paper_account.as_uuid(),
            format!("PA-{}", t.ids.tenant),
        )
    });
    expected.sort();
    assert_eq!(rows, expected);

    assert_eq!(
        sqlstate(&api, &a, "SELECT * FROM desk.alpaca_paper_bindings()")
            .await
            .as_deref(),
        Some(DENIED)
    );

    sqlx::query(
        "UPDATE desk.broker_connection SET support_status = 'withdrawn'
          WHERE tenant_id = $1 AND broker = 'alpaca'",
    )
    .bind(b.ids.tenant.as_uuid())
    .execute(&owner)
    .await
    .unwrap();
    let rows = bindings(&worker).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, a.ids.tenant.as_uuid());
}

async fn gateway(
    pool: &PgPool,
    t: &SeededTenant,
    account: domain::ids::AccountId,
    env: Environment,
) -> Result<GatewayKind, StorageError> {
    let mut tx = tx::scoped(pool, t.ids.tenant).await.unwrap();
    gateway_for_account(&mut tx, account, env).await
}

async fn withdraw(owner: &PgPool, t: &SeededTenant, broker: &str) {
    sqlx::query(
        "UPDATE desk.broker_connection SET support_status = 'withdrawn'
          WHERE tenant_id = $1 AND broker = $2",
    )
    .bind(t.ids.tenant.as_uuid())
    .bind(broker)
    .execute(owner)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn gateway_follows_the_account_connections(owner: PgPool) {
    let a = seeded(&owner).await;
    let b = second_tenant(&owner).await;
    let paper = a.ids.paper_account;
    for role in ["desk_api", "desk_worker"] {
        let pool = role_pool(&owner, role).await;
        // Seeded paper account: simulator plus an Alpaca placeholder. The simulator wins.
        let got = gateway(&pool, &a, paper, Environment::Paper).await;
        assert_eq!(got.unwrap(), GatewayKind::Simulator, "{role}");
    }
    let pool = role_pool(&owner, "desk_api").await;
    withdraw(&owner, &a, "simulator").await;
    let got = gateway(&pool, &a, paper, Environment::Paper).await;
    assert_eq!(got.unwrap(), GatewayKind::AlpacaPaper);
    // Another tenant's connections are invisible, so its view of this account is "no row".
    let got = gateway(&pool, &b, paper, Environment::Paper).await;
    assert_eq!(got.unwrap(), GatewayKind::Simulator);

    withdraw(&owner, &a, "alpaca").await;
    let got = gateway(&pool, &a, paper, Environment::Paper).await;
    assert_eq!(got.unwrap(), GatewayKind::Simulator);

    match gateway(&pool, &a, a.ids.live_account, Environment::Live).await {
        Err(StorageError::Api(e)) => assert_eq!(e.code, ErrorCode::LiveDisabled),
        other => panic!("live must be refused, got {other:?}"),
    }
}
