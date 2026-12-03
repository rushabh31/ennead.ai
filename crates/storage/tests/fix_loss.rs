//! Loss circuit breakers latch until an authorised reset (spec chapter 7, "Loss circuit
//! breakers"). Dates are around the fixture session; days are US Eastern.
//! Harness trimmed from `fix_mnd2.rs`.
use chrono::{DateTime, Utc};
use domain::enums::Environment;
use domain::error::{ApiError, ErrorCode};
use domain::ids::{ConnectionId, RunId};
use execution::Side;
use ledger::ExecutionFact;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use storage::connections::{switch_routing, SwitchInput};
use storage::limits::{loss_state, Breaker, LossState};
use storage::mandates::{self, LossResetDto, LossResetInput};
use storage::testkit::{role_pool, seeded, SeededTenant};
use storage::{tx, StorageError};
use uuid::Uuid;

use Breaker::{ConsecutiveLosses, DailyLoss, Drawdown};

const KITE: &str = "SYN:KITE";

fn at(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

struct World {
    owner: PgPool,
    api: PgPool,
    worker: PgPool,
    t: SeededTenant,
}

/// Daily loss limit 100, drawdown limit 200, cooldown after 3 losses, no fixture marks.
async fn world(owner: PgPool) -> World {
    let t = seeded(&owner).await;
    sqlx::raw_sql(
        "DELETE FROM desk.mark;
         UPDATE desk.mandate_version SET daily_loss_usd = 100, planned_loss_usd = 10,
           policy = policy || '{\"drawdown_limit\":\"200.00\",\"consecutive_loss_cooldown\":3}'",
    )
    .execute(&owner)
    .await
    .unwrap();
    World {
        api: role_pool(&owner, "desk_api").await,
        worker: role_pool(&owner, "desk_worker").await,
        owner,
        t,
    }
}

impl World {
    /// A run of the seeded mandate; `created` orders it among the mandate's runs.
    async fn run(&self, clock: &str, bar: i32, created: &str) -> RunId {
        let run = RunId::new_v4();
        sqlx::query(
            "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
               mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
               idempotency_key, request_hash, created_at)
             VALUES ($1,$2,'R-' || (2000 + (SELECT count(*) FROM desk.workflow_run))::text,$3,
               'paper',$4,1,'full_team','earnings-session','manual','Open','[]',$5,'h',$6)",
        )
        .bind(self.t.ids.tenant.as_uuid())
        .bind(run.as_uuid())
        .bind(self.t.ids.paper_account.as_uuid())
        .bind(self.t.ids.mandate.as_uuid())
        .bind(run.to_string())
        .bind(at(created))
        .execute(&self.owner)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO desk.run_clock (tenant_id, run_id, clock_kind, session_start, bar, pace_mode)
             VALUES ($1,$2,$3,'2026-11-20T15:00:00Z',$4,'instant')",
        )
        .bind(self.t.ids.tenant.as_uuid())
        .bind(run.as_uuid())
        .bind(clock)
        .bind(bar)
        .execute(&self.owner)
        .await
        .unwrap();
        run
    }

    async fn fill(&self, run: RunId, side: Side, price: Decimal, when: &str) {
        let mut t = tx::scoped(&self.worker, self.t.ids.tenant).await.unwrap();
        storage::ledger::post_execution(
            &mut t,
            self.t.ids.tenant,
            self.t.ids.paper_account,
            Environment::Paper,
            &ExecutionFact {
                execution_id: Uuid::new_v4().to_string(),
                instrument_id: KITE.into(),
                side,
                qty: 1,
                price,
                fee: dec!(0),
                at: at(when),
                mandate_id: self.t.ids.mandate,
                run_id: Some(run),
            },
        )
        .await
        .unwrap();
        t.commit().await.unwrap();
    }

    /// One share bought at 500 and sold at `exit` at `when`.
    async fn trade(&self, exit: Decimal, when: &str) {
        let run = self.run("simulated", 23, "2026-11-19T00:00:00Z").await;
        self.fill(run, Side::Buy, dec!(500), when).await;
        self.fill(run, Side::Sell, exit, when).await;
    }

    /// `loss_state` as the account worker on a new connection pool, committed.
    async fn state(&self, when: &str) -> LossState {
        let pool = role_pool(&self.owner, "desk_worker").await;
        let mut t = tx::scoped(&pool, self.t.ids.tenant).await.unwrap();
        let state = loss_state(&mut t, self.t.ids.mandate, at(when))
            .await
            .unwrap();
        t.commit().await.unwrap();
        state
    }

    async fn reset(
        &self,
        breakers: &[Breaker],
        now: &str,
        key: &str,
    ) -> Result<LossResetDto, StorageError> {
        let (tenant, user, mandate) = (self.t.ids.tenant, self.t.ids.user, self.t.ids.mandate);
        let input = LossResetInput {
            breakers: breakers.to_vec(),
            reason: "Reviewed the losses".into(),
        };
        let mut t = tx::scoped(&self.api, tenant).await.unwrap();
        let dto = mandates::reset_loss_limits(&mut t, tenant, user, mandate, &input, at(now), key)
            .await?;
        t.commit().await.unwrap();
        Ok(dto)
    }

    async fn sql(&self, sql: &str) {
        sqlx::raw_sql(sql).execute(&self.owner).await.unwrap();
    }

    async fn latched_at(&self, column: &str) -> Option<DateTime<Utc>> {
        sqlx::query_scalar(&format!("SELECT {column} FROM desk.mandate_risk_state"))
            .fetch_one(&self.owner)
            .await
            .unwrap()
    }

    async fn resets_logged(&self) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT message FROM desk.activity WHERE message ILIKE '%loss limits reset%'
              ORDER BY activity_id",
        )
        .fetch_all(&self.owner)
        .await
        .unwrap()
    }
}

fn flags(s: &LossState) -> (bool, bool, bool) {
    (s.latched, s.drawdown_breached, s.cooldown_active)
}

// ---- latching -----------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_daily_loss_latch_does_not_clear_at_midnight(owner: PgPool) {
    let w = world(owner).await;
    w.trade(dec!(400), "2026-11-20T15:01:00Z").await;
    assert!(w.state("2026-11-20T15:02:00Z").await.latched);
    let later = w.state("2026-11-25T15:00:00Z").await;
    assert_eq!(later.daily_loss_used, dec!(0));
    assert!(later.latched);
    assert_eq!(
        later.latch_reason.as_deref(),
        Some("Daily loss 100.00 reached the limit 100.00.")
    );
    // A point before the breach day was never latched.
    assert!(!w.state("2026-11-19T15:00:00Z").await.latched);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_unbreached_day_rolls_over(owner: PgPool) {
    let w = world(owner).await;
    w.trade(dec!(440), "2026-11-20T15:01:00Z").await; // 60 of 100
    assert_eq!(
        w.state("2026-11-20T16:00:00Z").await.daily_headroom,
        dec!(40)
    );
    let next = w.state("2026-11-21T15:00:00Z").await;
    assert_eq!(next.daily_headroom, dec!(100));
    assert_eq!(flags(&next), (false, false, false));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_drawdown_latch_outlives_the_recovery(owner: PgPool) {
    let w = world(owner).await;
    w.sql("UPDATE desk.mandate_version SET daily_loss_usd = 1000")
        .await;
    w.trade(dec!(300), "2026-11-20T15:01:00Z").await; // -200
    assert_eq!(
        flags(&w.state("2026-11-20T15:02:00Z").await),
        (false, true, false)
    );
    w.trade(dec!(900), "2026-11-20T15:03:00Z").await; // +400
    let up = w.state("2026-11-23T15:00:00Z").await;
    assert_eq!(up.drawdown, dec!(0));
    assert!(up.drawdown_breached);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_cooldown_latch_outlives_its_session(owner: PgPool) {
    let w = world(owner).await;
    for minute in 1..=3 {
        w.trade(dec!(499), &format!("2026-11-20T15:0{minute}:00Z"))
            .await;
    }
    assert!(w.state("2026-11-20T15:04:00Z").await.cooldown_active);
    assert!(w.state("2026-11-24T15:00:00Z").await.cooldown_active);
}

// ---- reset --------------------------------------------------------------------------------------

/// Breaches all three on 2026-11-20: three losses totalling 210.
async fn all_latched(w: &World) {
    for minute in 1..=3 {
        w.trade(dec!(430), &format!("2026-11-20T15:0{minute}:00Z"))
            .await;
    }
    assert_eq!(
        flags(&w.state("2026-11-20T15:04:00Z").await),
        (true, true, true)
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_reset_clears_only_what_it_names(owner: PgPool) {
    let w = world(owner).await;
    all_latched(&w).await;
    w.run("wall", 0, "2026-11-23T00:00:00Z").await;
    let dto = w
        .reset(&[DailyLoss], "2026-11-23T15:00:00Z", "reset-0001")
        .await
        .unwrap();
    assert_eq!(dto.breakers, vec![DailyLoss]);
    assert_eq!(dto.latched, vec![Drawdown, ConsecutiveLosses]);
    assert_eq!(dto.reset_at, at("2026-11-23T15:00:00Z"));
    assert_eq!(dto.reset_by, w.t.ids.user);
    assert_eq!(
        flags(&w.state("2026-11-23T15:01:00Z").await),
        (false, true, true)
    );
    let stored: (DateTime<Utc>, Uuid) =
        sqlx::query_as("SELECT reset_at, reset_by FROM desk.mandate_risk_state")
            .fetch_one(&w.owner)
            .await
            .unwrap();
    assert_eq!(stored, (dto.reset_at, w.t.ids.user.as_uuid()));
    let logged = w.resets_logged().await;
    assert_eq!(logged.len(), 1);
    assert!(
        logged[0].contains("daily loss") && logged[0].contains("Reviewed the losses"),
        "{logged:?}"
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_reset_relatches_a_breach_that_still_holds(owner: PgPool) {
    let w = world(owner).await;
    all_latched(&w).await;
    let first = w.latched_at("latched_at").await;
    // The runs are simulated: the wall time of the reset does not move their loss day on.
    let dto = w
        .reset(
            &[DailyLoss, Drawdown, ConsecutiveLosses],
            "2026-11-30T15:00:00Z",
            "reset-0001",
        )
        .await
        .unwrap();
    assert_eq!(dto.latched, vec![DailyLoss, Drawdown, ConsecutiveLosses]);
    assert_eq!(w.latched_at("latched_at").await, first);
    assert_eq!(
        flags(&w.state("2026-11-20T15:30:00Z").await),
        (true, true, true)
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_cooldown_reset_after_its_session_does_not_relatch(owner: PgPool) {
    let w = world(owner).await;
    all_latched(&w).await;
    w.run("wall", 0, "2026-11-23T00:00:00Z").await;
    let dto = w
        .reset(
            &[DailyLoss, ConsecutiveLosses],
            "2026-11-23T15:00:00Z",
            "reset-0001",
        )
        .await
        .unwrap();
    assert_eq!(dto.latched, vec![Drawdown]);
    // The streak is unchanged; only a new loss starts another cooldown.
    let s = w.state("2026-11-23T15:01:00Z").await;
    assert_eq!((s.consecutive_losses, s.cooldown_active), (3, false));
    w.trade(dec!(499), "2026-11-23T15:02:00Z").await;
    assert!(w.state("2026-11-23T15:03:00Z").await.cooldown_active);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_drawdown_reset_clears_once_the_limit_is_no_longer_reached(owner: PgPool) {
    let w = world(owner).await;
    all_latched(&w).await;
    w.sql("UPDATE desk.mandate_version SET policy = policy || '{\"drawdown_limit\":\"500.00\"}'")
        .await;
    // The latch holds until it is reset, even under the wider limit.
    assert!(w.state("2026-11-20T15:05:00Z").await.drawdown_breached);
    let dto = w
        .reset(&[Drawdown], "2026-11-30T15:00:00Z", "reset-0001")
        .await
        .unwrap();
    assert_eq!(dto.latched, vec![DailyLoss, ConsecutiveLosses]);
    let s = w.state("2026-11-20T15:30:00Z").await;
    assert_eq!(s.drawdown, dec!(210)); // the high-water mark is not rebased
    assert!(!s.drawdown_breached);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_repeated_reset_changes_nothing(owner: PgPool) {
    let w = world(owner).await;
    all_latched(&w).await;
    w.run("wall", 0, "2026-11-23T00:00:00Z").await;
    let first = w
        .reset(&[DailyLoss], "2026-11-23T15:00:00Z", "reset-0001")
        .await
        .unwrap();
    w.trade(dec!(300), "2026-11-23T15:02:00Z").await;
    assert!(w.state("2026-11-23T15:03:00Z").await.latched);
    // The same key answers with the first response and leaves the new latch alone.
    let again = w
        .reset(&[DailyLoss], "2026-11-23T16:00:00Z", "reset-0001")
        .await
        .unwrap();
    assert_eq!(again, first);
    assert!(w.latched_at("latched_at").await.is_some());
    assert_eq!(w.resets_logged().await.len(), 1);
    let other: ApiError = w
        .reset(&[Drawdown], "2026-11-23T16:00:00Z", "reset-0001")
        .await
        .unwrap_err()
        .into();
    assert_eq!(other.code, ErrorCode::IdempotencyConflict);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_reset_must_name_a_breaker(owner: PgPool) {
    let w = world(owner).await;
    let e: ApiError = w
        .reset(&[], "2026-11-23T16:00:00Z", "reset-0001")
        .await
        .unwrap_err()
        .into();
    assert_eq!(e.code, ErrorCode::Validation);
    assert!(w.resets_logged().await.is_empty());
}

// ---- a shared paper venue (wall time) -----------------------------------------------------------

const TO_ALPACA: &str =
    "UPDATE desk.broker_connection SET support_status = 'withdrawn' WHERE broker = 'simulator'";

/// Alpaca dates fills in wall time while runs keep a session clock: a reset on a later day must
/// not be held to the day of the loss.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_reset_on_a_later_day_clears_a_latch_from_a_shared_venue(owner: PgPool) {
    let w = world(owner).await;
    w.sql(TO_ALPACA).await;
    let day = (Utc::now() - chrono::Duration::days(2)).to_rfc3339();
    w.trade(dec!(300), &day).await;
    assert!(w.state(&day).await.latched);
    let now = Utc::now().to_rfc3339();
    let dto = w.reset(&[DailyLoss], &now, "reset-shared").await.unwrap();
    assert!(!dto.latched.contains(&DailyLoss), "{:?}", dto.latched);
}

/// Wall-dated books would hide later session-clock losses from the breakers, so an account that
/// has filled on a shared venue stays there.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_account_with_shared_venue_fills_cannot_return_to_the_simulator(owner: PgPool) {
    let w = world(owner).await;
    w.sql(TO_ALPACA).await;
    w.sql(
        "INSERT INTO desk.execution (tenant_id, account_id, environment, broker_execution_id, side,
           instrument_id, quantity, price_usd, venue_time, source, payload_digest)
         SELECT tenant_id, account_id, environment, 'A-1', 'buy', 'SYN:KITE', 1, 50, now(),
                'alpaca_paper', 'sha256:x'
           FROM desk.broker_connection WHERE broker = 'simulator'",
    )
    .await;
    let simulator: Uuid = sqlx::query_scalar(
        "SELECT connection_id FROM desk.broker_connection WHERE broker = 'simulator'",
    )
    .fetch_one(&w.owner)
    .await
    .unwrap();
    let refused = switch_routing(
        &w.api,
        w.t.ids.tenant,
        SwitchInput {
            connection: ConnectionId::from_uuid(simulator),
            reason: "Back to the simulator".into(),
            user: w.t.ids.user,
            idempotency_key: "switch-back".into(),
            request_hash: "h".into(),
            fresh_read: true,
        },
    )
    .await;
    assert!(
        matches!(&refused, Err(StorageError::Api(e)) if e.code == ErrorCode::Conflict),
        "{refused:?}"
    );
}
