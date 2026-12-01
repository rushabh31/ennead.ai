//! Fix wave USG: model budget admission under retries, revoked profiles and the per-role daily cap.
//! Everything runs through the `desk_api` role so row-level security applies.
use chrono::{DateTime, TimeZone, Utc};
use domain::enums::RoleKey;
use domain::error::{ApiError, ErrorCode};
use domain::ids::{AttemptId, ReservationId, RunId};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use storage::testkit::{role_pool, seeded, SeededTenant};
use storage::usage::{self, AttemptSettle, AttemptStart, Finality, ReserveRequest};
use storage::StorageError;

struct Desk {
    owner: PgPool,
    api: PgPool,
    t: SeededTenant,
}

impl Desk {
    async fn new(owner: PgPool) -> Self {
        let t = seeded(&owner).await;
        let api = role_pool(&owner, "desk_api").await;
        Self { owner, api, t }
    }

    async fn exec(&self, sql: &str) {
        sqlx::query(sql).execute(&self.owner).await.unwrap();
    }

    /// A run created now, pinned to the seeded `paper.coordinator@1`. `sim_day` gives it a
    /// simulated clock on that November 2026 day; `None` is a wall-clock run.
    async fn run(&self, number: u32, sim_day: Option<u32>) -> RunId {
        let id = RunId::from_uuid(
            format!("00000000-0000-4000-8000-{number:012}")
                .parse()
                .unwrap(),
        );
        let ids = &self.t.ids;
        sqlx::query(
            "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
               mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
               idempotency_key, request_hash, created_at)
             VALUES ($1,$2,$3,$4,'paper',$5,1,'full_team','earnings-session','manual',
               'Researching',
               '[{\"role\":\"coordinator\",\"profile_id\":\"paper.coordinator\",\"revision\":1}]',
               $6,'h',now())",
        )
        .bind(ids.tenant.as_uuid())
        .bind(id.as_uuid())
        .bind(format!("R-{number}"))
        .bind(ids.paper_account.as_uuid())
        .bind(ids.mandate.as_uuid())
        .bind(id.to_string())
        .execute(&self.owner)
        .await
        .unwrap();
        if let Some(day) = sim_day {
            let start: DateTime<Utc> = Utc.with_ymd_and_hms(2026, 11, day, 15, 0, 0).unwrap();
            sqlx::query(
                "INSERT INTO desk.run_clock (tenant_id, run_id, clock_kind, session_start, bar,
                   pace_mode) VALUES ($1,$2,'simulated',$3,10,'instant')",
            )
            .bind(ids.tenant.as_uuid())
            .bind(id.as_uuid())
            .bind(start)
            .execute(&self.owner)
            .await
            .unwrap();
        }
        id
    }

    /// Run and day caps of the seeded mandate.
    async fn caps(&self, per_run: &str, daily: Decimal) {
        sqlx::query(
            "UPDATE desk.mandate_version
                SET policy = jsonb_set(policy, '{per_run_model_cap}', to_jsonb($1::text)),
                    daily_model_budget_usd = $2",
        )
        .bind(per_run)
        .bind(daily)
        .execute(&self.owner)
        .await
        .unwrap();
    }

    async fn max_day(&self, usd: Decimal) {
        sqlx::query(
            "UPDATE desk.model_profile_version SET max_cost_call_usd = 0.01, max_day_usd = $1
              WHERE profile_id = 'paper.coordinator'",
        )
        .bind(usd)
        .execute(&self.owner)
        .await
        .unwrap();
    }

    async fn reserve(
        &self,
        run: RunId,
        invocation: &str,
        max: Decimal,
    ) -> Result<ReservationId, StorageError> {
        usage::reserve(
            &self.api,
            self.t.ids.tenant,
            ReserveRequest {
                run_id: run,
                role: RoleKey::Coordinator,
                logical_invocation: invocation.into(),
                max_cost: max,
            },
        )
        .await
        .map(|r| r.reservation_id)
    }

    async fn start(
        &self,
        run: RunId,
        reservation: ReservationId,
        invocation: &str,
        attempt_no: i32,
    ) -> Result<AttemptId, StorageError> {
        usage::start_attempt(
            &self.api,
            self.t.ids.tenant,
            AttemptStart {
                reservation_id: reservation,
                run_id: run,
                role: RoleKey::Coordinator,
                logical_invocation: invocation.into(),
                attempt_no,
                provider_type: "openai".into(),
                route: "primary".into(),
                requested_model: "m".into(),
                profile_id: "paper.coordinator".into(),
                profile_revision: 1,
                prompt_digest: "sha256:p".into(),
                context_digest: "sha256:c".into(),
                included_source_ids: vec![],
                excluded_source_ids: vec![],
                requested_at: Utc::now(),
                is_fixture: true,
            },
        )
        .await
    }

    async fn settle(&self, attempt: AttemptId, finality: Finality, cost: Option<Decimal>) {
        usage::settle_attempt(
            &self.api,
            self.t.ids.tenant,
            attempt,
            AttemptSettle {
                finality,
                provider_request_id: None,
                resolved_model: None,
                raw_usage: None,
                normalized: None,
                tool_charges: None,
                estimated_cost: None,
                reported_cost: cost,
                price_table_version: None,
                pricing_sku: None,
                observed_latency_ms: None,
            },
        )
        .await
        .unwrap();
    }

    /// (limit, settled, reserved)
    async fn budget(&self, scope: &str) -> (Decimal, Decimal, Decimal) {
        sqlx::query_as(
            "SELECT limit_usd, settled_usd, reserved_usd FROM desk.usage_budget WHERE scope = $1",
        )
        .bind(scope)
        .fetch_one(&self.owner)
        .await
        .unwrap()
    }
}

fn code(e: StorageError) -> ErrorCode {
    ApiError::from(e).code
}

const INV: &str = "coordinator:1";

// ---- B-M1 -------------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_retry_under_a_pending_reservation_must_be_admitted(pool: PgPool) {
    let desk = Desk::new(pool).await;
    desk.caps("0.50", dec!(5.00)).await;
    let run = desk.run(1, None).await;
    let r = desk.reserve(run, INV, dec!(0.40)).await.unwrap();
    let first = desk.start(run, r, INV, 1).await.unwrap();
    desk.settle(first, Finality::Pending, None).await;

    let err = desk.start(run, r, INV, 2).await.unwrap_err();
    assert_eq!(code(err), ErrorCode::BudgetExhausted);
    assert_eq!(desk.budget("run").await, (dec!(0.50), dec!(0), dec!(0.40)));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_retry_beside_an_in_flight_attempt_must_be_admitted(pool: PgPool) {
    let desk = Desk::new(pool).await;
    desk.caps("0.50", dec!(5.00)).await;
    let run = desk.run(1, None).await;
    let r = desk.reserve(run, INV, dec!(0.40)).await.unwrap();
    desk.start(run, r, INV, 1).await.unwrap();

    let err = desk.start(run, r, INV, 2).await.unwrap_err();
    assert_eq!(code(err), ErrorCode::BudgetExhausted);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn each_outstanding_retry_holds_its_own_worst_case_until_it_settles(pool: PgPool) {
    let desk = Desk::new(pool).await;
    desk.caps("1.00", dec!(5.00)).await;
    let run = desk.run(1, None).await;
    let r = desk.reserve(run, INV, dec!(0.30)).await.unwrap();
    let first = desk.start(run, r, INV, 1).await.unwrap();
    assert_eq!(desk.budget("run").await.2, dec!(0.30));
    desk.settle(first, Finality::Pending, None).await;
    let second = desk.start(run, r, INV, 2).await.unwrap();
    assert_eq!(desk.budget("run").await.2, dec!(0.60));
    assert_eq!(desk.budget("day").await.2, dec!(0.60));
    // A replayed start reserves nothing more.
    assert_eq!(desk.start(run, r, INV, 2).await.unwrap(), second);
    assert_eq!(desk.budget("run").await.2, dec!(0.60));

    desk.settle(second, Finality::Final, Some(dec!(0.20))).await;
    assert_eq!(
        desk.budget("run").await,
        (dec!(1.00), dec!(0.20), dec!(0.30))
    );
    // A retry after a billed attempt, while the first is still unknown, is admitted again.
    let third = desk.start(run, r, INV, 3).await.unwrap();
    assert_eq!(desk.budget("run").await.2, dec!(0.60));
    desk.settle(first, Finality::Final, Some(dec!(0.25))).await;
    desk.settle(third, Finality::FailedUnbilled, None).await;
    assert_eq!(desk.budget("run").await, (dec!(1.00), dec!(0.45), dec!(0)));
    assert_eq!(desk.budget("day").await, (dec!(5.00), dec!(0.45), dec!(0)));
}

// ---- CA-25 ------------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_revoked_pinned_profile_cannot_reserve_or_retry(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let run = desk.run(1, None).await;
    let r = desk.reserve(run, INV, dec!(0.05)).await.unwrap();
    desk.exec(
        "UPDATE desk.model_profile_version SET status = 'revoked'
          WHERE profile_id = 'paper.coordinator'",
    )
    .await;
    let err = desk.reserve(run, INV, dec!(0.05)).await.unwrap_err();
    assert_eq!(code(err), ErrorCode::ProfileRevoked);
    let err = desk.start(run, r, INV, 1).await.unwrap_err();
    assert_eq!(code(err), ErrorCode::ProfileRevoked);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_disabled_provider_of_the_pinned_profile_cannot_reserve(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let run = desk.run(1, None).await;
    desk.exec(
        "UPDATE desk.model_provider p SET disabled_at = now(), disabled_reason = 'incident'
           FROM desk.model_profile_version v
          WHERE v.provider_id = p.provider_id AND v.profile_id = 'paper.coordinator'",
    )
    .await;
    let err = desk.reserve(run, INV, dec!(0.05)).await.unwrap_err();
    assert_eq!(code(err), ErrorCode::ProfileRevoked);
}

// ---- CA-26 ------------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_role_daily_cap_counts_settled_and_reserved_across_runs(pool: PgPool) {
    let desk = Desk::new(pool).await;
    desk.max_day(dec!(0.50)).await;
    let (a, b) = (desk.run(1, None).await, desk.run(2, None).await);
    let r = desk.reserve(a, INV, dec!(0.30)).await.unwrap();
    // Held.
    let err = desk.reserve(b, INV, dec!(0.21)).await.unwrap_err();
    assert_eq!(code(err), ErrorCode::BudgetExhausted);
    // Settled.
    let attempt = desk.start(a, r, INV, 1).await.unwrap();
    desk.settle(attempt, Finality::Final, Some(dec!(0.25)))
        .await;
    let err = desk.reserve(b, INV, dec!(0.26)).await.unwrap_err();
    assert_eq!(code(err), ErrorCode::BudgetExhausted);
    desk.reserve(b, INV, dec!(0.25)).await.unwrap();
    // A retry of the settled invocation no longer fits.
    let err = desk.start(a, r, INV, 2).await.unwrap_err();
    assert_eq!(code(err), ErrorCode::BudgetExhausted);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_role_daily_cap_counts_every_outstanding_retry(pool: PgPool) {
    let desk = Desk::new(pool).await;
    desk.max_day(dec!(0.50)).await;
    let (a, b) = (desk.run(1, None).await, desk.run(2, None).await);
    let r = desk.reserve(a, INV, dec!(0.20)).await.unwrap();
    desk.start(a, r, INV, 1).await.unwrap();
    desk.start(a, r, INV, 2).await.unwrap();
    let err = desk.reserve(b, INV, dec!(0.11)).await.unwrap_err();
    assert_eq!(code(err), ErrorCode::BudgetExhausted);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_role_daily_cap_of_a_simulated_run_uses_the_run_clock_date(pool: PgPool) {
    let desk = Desk::new(pool).await;
    desk.max_day(dec!(0.50)).await;
    let first = desk.run(1, Some(20)).await;
    let same_day = desk.run(2, Some(20)).await;
    let next_day = desk.run(3, Some(23)).await;
    desk.reserve(first, INV, dec!(0.40)).await.unwrap();
    let err = desk.reserve(same_day, INV, dec!(0.20)).await.unwrap_err();
    assert_eq!(code(err), ErrorCode::BudgetExhausted);
    desk.reserve(next_day, INV, dec!(0.40)).await.unwrap();
    // Wall-clock spend is a separate day.
    let wall = desk.run(4, None).await;
    desk.reserve(wall, INV, dec!(0.40)).await.unwrap();
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_role_daily_cap_of_a_wall_run_ignores_earlier_days(pool: PgPool) {
    let desk = Desk::new(pool).await;
    desk.max_day(dec!(0.50)).await;
    let (a, b) = (desk.run(1, None).await, desk.run(2, None).await);
    desk.reserve(a, INV, dec!(0.40)).await.unwrap();
    desk.exec("UPDATE desk.usage_reservation SET created_at = now() - interval '3 days'")
        .await;
    desk.reserve(b, INV, dec!(0.40)).await.unwrap();
}

// ---- CA-27 ------------------------------------------------------------------------------------

fn billed(cost: Decimal) -> usage::Reconcile {
    usage::Reconcile {
        finality: usage::ReconcileFinality::Final,
        cost_usd: cost,
        provider_request_id: Some("req-9".into()),
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn reconciling_releases_only_that_attempts_hold(pool: PgPool) {
    let desk = Desk::new(pool).await;
    desk.caps("1.00", dec!(5.00)).await;
    let run = desk.run(1, None).await;
    let r = desk.reserve(run, INV, dec!(0.30)).await.unwrap();
    let first = desk.start(run, r, INV, 1).await.unwrap();
    desk.settle(first, Finality::Pending, None).await;
    let second = desk.start(run, r, INV, 2).await.unwrap();
    desk.settle(second, Finality::Pending, None).await;

    let tenant = desk.t.ids.tenant;
    let pending = usage::list_pending(&desk.api, tenant).await.unwrap();
    assert_eq!(
        pending.iter().map(|p| p.attempt_id).collect::<Vec<_>>(),
        [first, second]
    );
    assert_eq!(pending[0].reserved_usd, "0.30");

    let out = usage::reconcile_attempt(&desk.api, tenant, first, billed(dec!(0.10)))
        .await
        .unwrap();
    assert_eq!(out.cost.as_deref(), Some("0.10"));
    assert_eq!(
        desk.budget("run").await,
        (dec!(1.00), dec!(0.10), dec!(0.30))
    );
    let err = usage::reconcile_attempt(&desk.api, tenant, first, billed(dec!(0.10)))
        .await
        .unwrap_err();
    assert_eq!(code(err), ErrorCode::Conflict);
    usage::reconcile_attempt(&desk.api, tenant, second, billed(dec!(0.20)))
        .await
        .unwrap();
    assert_eq!(desk.budget("run").await, (dec!(1.00), dec!(0.30), dec!(0)));
    assert_eq!(desk.budget("day").await, (dec!(5.00), dec!(0.30), dec!(0)));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_attempt_still_in_flight_cannot_be_reconciled(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let run = desk.run(1, None).await;
    let r = desk.reserve(run, INV, dec!(0.05)).await.unwrap();
    let attempt = desk.start(run, r, INV, 1).await.unwrap();
    let err = usage::reconcile_attempt(&desk.api, desk.t.ids.tenant, attempt, billed(dec!(0.01)))
        .await
        .unwrap_err();
    assert_eq!(code(err), ErrorCode::Conflict);
}
