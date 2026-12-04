//! Rust-design rebuild W0 (migrations 0043-0046): every new table is tenant-scoped under RLS and
//! append-only for the app roles, and an operator command can only ever name a paper episode.
//! Rows of both tenants are seeded as the owner; every assertion runs as `desk_api`.
use domain::enums::{FixtureId, PaceMode, RunVariant};
use domain::time::SystemClock;
use sqlx::PgPool;
use std::path::PathBuf;
use storage::research::{self, StartRunInput};
use storage::testkit::{role_pool, second_tenant, seeded, SeededTenant};
use storage::tx;
use uuid::Uuid;

fn repo(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}

async fn run(api: &PgPool, t: &SeededTenant) -> Uuid {
    research::start_run(
        api,
        t.ids.tenant,
        &repo("fixtures"),
        &repo("strategies"),
        StartRunInput {
            mandate_id: t.ids.mandate,
            fixture: FixtureId::EarningsSession,
            variant: RunVariant::FullTeam,
            pace_mode: PaceMode::Seed,
            trigger: "test".into(),
            seed: 42,
            idempotency_key: format!("rust-design-ddl-{}", t.ids.tenant),
            request_hash: "h".into(),
            evaluation: None,
        },
        &SystemClock,
    )
    .await
    .unwrap()
    .run_id
    .as_uuid()
}

/// One row of each new table for tenant `t`, inserted as the owner. Returns the command id.
async fn seed_rows(
    owner: &PgPool,
    t: &SeededTenant,
    run: Uuid,
    env: &str,
) -> Result<Uuid, sqlx::Error> {
    let (tenant, account, mandate) = (
        t.ids.tenant.as_uuid(),
        t.ids.paper_account.as_uuid(),
        t.ids.mandate.as_uuid(),
    );
    sqlx::query(
        "INSERT INTO desk.selection_funnel (tenant_id, mandate_id, account_id, environment, symbol,
            session_date, bar, scan_key, qualified, reason_code, pairs, inputs, codes_digest, as_of)
         VALUES ($1, $2, $3, 'paper', 'KITE', '2026-11-20', 30, 'scan:day', false,
            'SCORE_NOT_POSITIVE', '[]', '{}', 'sha256:' || repeat('a', 64), now())",
    )
    .bind(tenant)
    .bind(mandate)
    .bind(account)
    .execute(owner)
    .await?;
    sqlx::query(
        "INSERT INTO desk.risk_decision (tenant_id, run_id, authorized, quantity, binding, caps,
            inputs, policy_digest, as_of)
         VALUES ($1, $2, true, 400, 'stress', '{\"cash\":1999,\"stress\":400}', '{}',
            'sha256:' || repeat('b', 64), now())",
    )
    .bind(tenant)
    .bind(run)
    .execute(owner)
    .await?;
    sqlx::query(
        "INSERT INTO desk.missed_opportunity (tenant_id, intent_id, run_id, decision_id, account_id,
            environment, symbol, code, entry_cap, max_slippage_bp, bid, ask, quote_at, refusals, at)
         VALUES ($1, gen_random_uuid(), $2, gen_random_uuid(), $3, 'paper', 'KITE', 'SKIPPED_PRICE',
            50.02, 10.00, 50.08, 50.10, now(), 3, now())",
    )
    .bind(tenant)
    .bind(run)
    .bind(account)
    .execute(owner)
    .await?;
    let episode = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO desk.position_episode (tenant_id, episode_id, account_id, environment,
            mandate_id, run_id, instrument_id, strategy_version_id, exit_policy, held_qty,
            desired_protective_qty, confirmed_protective_qty, state, opened_at)
         VALUES ($1, $2, $3, 'paper', $4, $5, 'KITE', 'event-continuation@3', '{}', 1000, 1000,
            1000, 'open', now())",
    )
    .bind(tenant)
    .bind(episode)
    .bind(account)
    .bind(mandate)
    .bind(run)
    .execute(owner)
    .await?;
    let command = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO desk.position_command (tenant_id, command_id, episode_id, account_id,
            environment, action, requested_percent_bp, accepted_start_qty, desired_residual_qty,
            remainder_owner, actor_user_id, clicked_at, accepted_at, request_hash,
            idempotency_key, controller_epoch)
         VALUES ($1, $2, $3, $4, $5::desk.environment, 'TakeProfitPercent', 2500, 1000, 750,
            'agent', $6, now(), now(), 'h', $7, 0)",
    )
    .bind(tenant)
    .bind(command)
    .bind(episode)
    .bind(account)
    .bind(env)
    .bind(t.ids.user.as_uuid())
    .bind(format!("key-{command}"))
    .execute(owner)
    .await?;
    sqlx::query(
        "INSERT INTO desk.position_command_event (tenant_id, command_id, seq, status, at)
         VALUES ($1, $2, 1, 'Accepted', now())",
    )
    .bind(tenant)
    .bind(command)
    .execute(owner)
    .await?;
    Ok(command)
}

const TABLES: [&str; 5] = [
    "selection_funnel",
    "risk_decision",
    "missed_opportunity",
    "position_command",
    "position_command_event",
];

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn rust_design_ddl_tables_are_tenant_scoped_and_append_only(owner: PgPool) {
    let a = seeded(&owner).await;
    let b = second_tenant(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let (run_a, run_b) = (run(&api, &a).await, run(&api, &b).await);
    seed_rows(&owner, &a, run_a, "paper").await.unwrap();
    seed_rows(&owner, &b, run_b, "paper").await.unwrap();

    for table in TABLES {
        // Owner sees both tenants; desk_api in tenant A sees only A's row.
        let all: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM desk.{table}"))
            .fetch_one(&owner)
            .await
            .unwrap();
        assert_eq!(all, 2, "{table}: seeded rows");
        let mut t = tx::scoped(&api, a.ids.tenant).await.unwrap();
        let tenants: Vec<Uuid> =
            sqlx::query_scalar(&format!("SELECT DISTINCT tenant_id FROM desk.{table}"))
                .fetch_all(&mut *t)
                .await
                .unwrap();
        assert_eq!(tenants, vec![a.ids.tenant.as_uuid()], "{table}: RLS");

        // Append-only: no UPDATE or DELETE for the app role.
        for sql in [
            format!("UPDATE desk.{table} SET tenant_id = tenant_id"),
            format!("DELETE FROM desk.{table}"),
        ] {
            let mut t = tx::scoped(&api, a.ids.tenant).await.unwrap();
            let err = sqlx::query(&sql).execute(&mut *t).await.unwrap_err();
            assert_eq!(
                err.as_database_error().and_then(|d| d.code()).as_deref(),
                Some("42501"),
                "{sql}: {err}"
            );
        }
    }

    // A row naming another tenant is refused by the RLS WITH CHECK.
    let mut t = tx::scoped(&api, a.ids.tenant).await.unwrap();
    let err = sqlx::query(
        "INSERT INTO desk.risk_decision (tenant_id, run_id, authorized, quantity, caps, inputs,
            policy_digest, as_of)
         VALUES ($1, $2, false, 0, '{}', '{}', 'sha256:' || repeat('c', 64), now())",
    )
    .bind(b.ids.tenant.as_uuid())
    .bind(run_b)
    .execute(&mut *t)
    .await
    .unwrap_err();
    assert_eq!(
        err.as_database_error().and_then(|d| d.code()).as_deref(),
        Some("42501"),
        "{err}"
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn rust_design_ddl_operator_commands_are_paper_only(owner: PgPool) {
    let a = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let run = run(&api, &a).await;
    let err = seed_rows(&owner, &a, run, "live").await.unwrap_err();
    assert_eq!(
        err.as_database_error().and_then(|d| d.code()).as_deref(),
        Some("23514"),
        "{err}"
    );

    // A paper-environment command naming a live episode fails the episode foreign key.
    let live_episode = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO desk.position_episode (tenant_id, episode_id, account_id, environment,
            mandate_id, run_id, instrument_id, strategy_version_id, exit_policy, held_qty,
            desired_protective_qty, confirmed_protective_qty, state, opened_at)
         VALUES ($1, $2, $3, 'live', $4, gen_random_uuid(), 'KITE', 'event-continuation@3', '{}',
            100, 100, 100, 'open', now())",
    )
    .bind(a.ids.tenant.as_uuid())
    .bind(live_episode)
    .bind(a.ids.live_account.as_uuid())
    .bind(a.ids.mandate.as_uuid())
    .execute(&owner)
    .await
    .unwrap();
    for account in [a.ids.paper_account, a.ids.live_account] {
        let err = sqlx::query(
            "INSERT INTO desk.position_command (tenant_id, command_id, episode_id, account_id,
                environment, action, remainder_owner, actor_user_id, clicked_at, request_hash,
                idempotency_key, controller_epoch)
             VALUES ($1, gen_random_uuid(), $2, $3, 'paper', 'CloseAll', 'agent', $4, now(), 'h',
                gen_random_uuid()::text, 0)",
        )
        .bind(a.ids.tenant.as_uuid())
        .bind(live_episode)
        .bind(account.as_uuid())
        .bind(a.ids.user.as_uuid())
        .execute(&owner)
        .await
        .unwrap_err();
        assert_eq!(
            err.as_database_error().and_then(|d| d.code()).as_deref(),
            Some("23503"),
            "{err}"
        );
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn rust_design_ddl_episode_controller_defaults_to_agent(owner: PgPool) {
    let a = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let run = run(&api, &a).await;
    seed_rows(&owner, &a, run, "paper").await.unwrap();
    let (controller, epoch): (String, i32) =
        sqlx::query_as("SELECT controller, controller_epoch FROM desk.position_episode")
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!((controller.as_str(), epoch), ("agent", 0));
    let err = sqlx::query("UPDATE desk.position_episode SET controller = 'robot'")
        .execute(&owner)
        .await
        .unwrap_err();
    assert_eq!(
        err.as_database_error().and_then(|d| d.code()).as_deref(),
        Some("23514"),
        "{err}"
    );
}
