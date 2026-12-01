//! Fix wave MND-2: loss circuit breakers (CA-08, SC-7), mandate currency (CA-10) and the pause
//! lock order (B-L8). Dates are around the fixture session; days are US Eastern.
use chrono::{DateTime, Utc};
use domain::enums::Environment;
use domain::ids::{MandateId, RunId};
use execution::Side;
use ledger::ExecutionFact;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use storage::limits::{account_loss_headroom, loss_state, LossState};
use storage::mandates::{self, MandateInput};
use storage::testkit::{role_pool, seeded, SeededTenant};
use storage::{tx, StorageError};
use uuid::Uuid;

const KITE: &str = "SYN:KITE";

fn at(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

struct World {
    owner: PgPool,
    api: PgPool,
    worker: PgPool,
    t: SeededTenant,
    session_id: String,
}

/// Seeded workspace with a daily loss limit of 100, drawdown limit 200, cooldown after 3 losses,
/// and no fixture marks: each test writes its own.
async fn world(owner: PgPool) -> World {
    let t = seeded(&owner).await;
    let session_id: String = serde_json::from_str::<serde_json::Value>(include_str!(
        "../../../fixtures/earnings-session/session.json"
    ))
    .unwrap()["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    sqlx::query("DELETE FROM desk.mark")
        .execute(&owner)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE desk.mandate_version SET daily_loss_usd = 100, planned_loss_usd = 10,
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
        session_id,
    }
}

impl World {
    fn mandate(&self) -> MandateId {
        self.t.ids.mandate
    }

    /// A run of the mandate with a simulated clock that starts 2026-11-20T15:00Z.
    async fn run(&self, bar: i32) -> RunId {
        let run = RunId::new_v4();
        sqlx::query(
            "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
               mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
               idempotency_key, request_hash, created_at)
             VALUES ($1,$2,'R-' || (2000 + (SELECT count(*) FROM desk.workflow_run))::text,$3,
               'paper',$4,1,'full_team','earnings-session','manual','Open','[]',$5,'h',
               '2026-11-20T15:00:00Z')",
        )
        .bind(self.t.ids.tenant.as_uuid())
        .bind(run.as_uuid())
        .bind(self.t.ids.paper_account.as_uuid())
        .bind(self.mandate().as_uuid())
        .bind(run.to_string())
        .execute(&self.owner)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO desk.run_clock (tenant_id, run_id, clock_kind, session_start, bar, pace_mode)
             VALUES ($1,$2,'simulated','2026-11-20T15:00:00Z',$3,'instant')",
        )
        .bind(self.t.ids.tenant.as_uuid())
        .bind(run.as_uuid())
        .bind(bar)
        .execute(&self.owner)
        .await
        .unwrap();
        run
    }

    #[allow(clippy::too_many_arguments)]
    async fn fill(
        &self,
        mandate: MandateId,
        run: RunId,
        side: Side,
        qty: i64,
        price: Decimal,
        fee: Decimal,
        when: &str,
    ) {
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
                qty,
                price,
                fee,
                at: at(when),
                mandate_id: mandate,
                run_id: Some(run),
            },
        )
        .await
        .unwrap();
        t.commit().await.unwrap();
    }

    async fn buy(&self, run: RunId, qty: i64, price: Decimal, when: &str) {
        self.fill(self.mandate(), run, Side::Buy, qty, price, dec!(0), when)
            .await;
    }

    async fn sell(&self, run: RunId, qty: i64, price: Decimal, when: &str) {
        self.fill(self.mandate(), run, Side::Sell, qty, price, dec!(0), when)
            .await;
    }

    /// A whole trade of 1 share bought at 100 and sold at `exit`, closed at `minute` past 15:00.
    async fn trade(&self, exit: Decimal, day: &str, minute: u32) {
        let run = self.run(23).await;
        self.buy(run, 1, dec!(100), &format!("{day}T15:{minute:02}:00Z"))
            .await;
        self.sell(run, 1, exit, &format!("{day}T15:{minute:02}:30Z"))
            .await;
    }

    async fn mark(&self, bar: i32, price: Decimal) {
        sqlx::query(
            "INSERT INTO desk.mark (session_id, instrument_id, bar, at, price_usd)
             VALUES ($1,$2,$3, timestamptz '2026-11-20T15:00:00Z' + make_interval(mins => $3), $4)
             ON CONFLICT (session_id, instrument_id, bar) DO UPDATE SET price_usd = $4",
        )
        .bind(&self.session_id)
        .bind(KITE)
        .bind(bar)
        .bind(price)
        .execute(&self.owner)
        .await
        .unwrap();
    }

    /// `loss_state` as the account worker, committed.
    async fn state(&self, when: &str) -> LossState {
        let mut t = tx::scoped(&self.worker, self.t.ids.tenant).await.unwrap();
        let state = loss_state(&mut t, self.mandate(), at(when)).await.unwrap();
        t.commit().await.unwrap();
        state
    }

    async fn risk_rows(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM desk.mandate_risk_state")
            .fetch_one(&self.owner)
            .await
            .unwrap()
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_unused_mandate_has_its_whole_headroom(owner: PgPool) {
    let w = world(owner).await;
    assert_eq!(
        w.state("2026-11-20T15:05:00Z").await,
        LossState {
            daily_loss_limit: dec!(100),
            daily_headroom: dec!(100),
            drawdown_limit: dec!(200),
            ..LossState::default()
        }
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_untouched_seed_mandate_is_all_clear(owner: PgPool) {
    let t = seeded(&owner).await;
    let worker = role_pool(&owner, "desk_worker").await;
    let mut tx = tx::scoped(&worker, t.ids.tenant).await.unwrap();
    let s = loss_state(&mut tx, t.ids.mandate, at("2026-11-20T15:02:00Z"))
        .await
        .unwrap();
    assert!(
        !s.latched && !s.cooldown_active && !s.drawdown_breached,
        "{s:?}"
    );
    assert_eq!(s.daily_headroom, s.daily_loss_limit);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn daily_loss_is_realized_plus_fees_plus_marked(owner: PgPool) {
    let w = world(owner).await;
    let run = w.run(10).await;
    let m = w.mandate();
    w.fill(
        m,
        run,
        Side::Buy,
        10,
        dec!(100),
        dec!(1),
        "2026-11-20T15:01:00Z",
    )
    .await;
    w.fill(
        m,
        run,
        Side::Sell,
        4,
        dec!(95),
        dec!(1),
        "2026-11-20T15:03:00Z",
    )
    .await;
    w.mark(2, dec!(99)).await;
    w.mark(4, dec!(97)).await;
    w.mark(8, dec!(50)).await; // after `at`
    let s = w.state("2026-11-20T15:05:00Z").await;
    // realized -20, fees -2, marked 6 * (97 - 100) = -18
    assert_eq!(s.daily_loss_used, dec!(40));
    assert_eq!(s.daily_headroom, dec!(60));
    assert!(!s.latched && s.latch_reason.is_none());

    // Before the sale: 1 fee and 10 shares marked at 99.
    let earlier = w.state("2026-11-20T15:02:00Z").await;
    assert_eq!(earlier.daily_loss_used, dec!(11));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn marks_never_run_ahead_of_the_run_clock(owner: PgPool) {
    let w = world(owner).await;
    let run = w.run(2).await;
    w.buy(run, 10, dec!(100), "2026-11-20T15:01:00Z").await;
    w.mark(2, dec!(98)).await;
    w.mark(5, dec!(80)).await;
    // A later time of day does not reveal bars the run has not reached.
    let s = w.state("2026-11-20T20:00:00Z").await;
    assert_eq!(s.daily_loss_used, dec!(20));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_loss_day_is_the_eastern_date(owner: PgPool) {
    let w = world(owner).await;
    w.trade(dec!(70), "2026-11-20", 1).await;
    // 03:00Z on the 21st is still the 20th in New York.
    assert_eq!(
        w.state("2026-11-21T03:00:00Z").await.daily_loss_used,
        dec!(30)
    );
    let next = w.state("2026-11-21T15:00:00Z").await;
    assert_eq!(next.daily_loss_used, dec!(0));
    // The loss still counts against the high-water mark.
    assert_eq!(next.drawdown, dec!(30));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn latch_stays_after_recovery_until_reset(owner: PgPool) {
    let w = world(owner).await;
    let run = w.run(23).await;
    w.buy(run, 10, dec!(100), "2026-11-20T15:01:00Z").await;
    w.mark(2, dec!(90)).await;
    w.mark(4, dec!(101)).await;

    let breach = w.state("2026-11-20T15:02:00Z").await;
    assert_eq!(breach.daily_loss_used, dec!(100)); // reaching the limit is a breach
    assert!(breach.latched);
    assert_eq!(
        breach.latch_reason.as_deref(),
        Some("Daily loss 100.00 reached the limit 100.00.")
    );

    let recovered = w.state("2026-11-20T15:04:00Z").await;
    assert_eq!(recovered.daily_loss_used, dec!(-10));
    assert_eq!(recovered.daily_headroom, dec!(110));
    assert!(recovered.latched);
    assert_eq!(recovered.latch_reason, breach.latch_reason);

    // An earlier day is not latched and does not erase the latch.
    assert!(!w.state("2026-11-19T15:00:00Z").await.latched);
    assert!(w.state("2026-11-21T04:59:59Z").await.latched);
    // Midnight clears nothing: only an authorised reset does.
    let next = w.state("2026-11-21T05:00:00Z").await;
    assert!(next.latched);
    assert_eq!(next.latch_reason, breach.latch_reason);
    let stored: (DateTime<Utc>, Option<DateTime<Utc>>) =
        sqlx::query_as("SELECT latched_at, reset_at FROM desk.mandate_risk_state")
            .fetch_one(&w.owner)
            .await
            .unwrap();
    assert_eq!(stored, (at("2026-11-20T15:02:00Z"), None));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn drawdown_is_measured_from_the_marked_high_water_mark(owner: PgPool) {
    let w = world(owner).await;
    let run = w.run(23).await;
    w.buy(run, 10, dec!(100), "2026-11-20T15:01:00Z").await;
    w.mark(2, dec!(115)).await;
    w.mark(4, dec!(96)).await;
    w.mark(6, dec!(95)).await;
    assert_eq!(w.state("2026-11-20T15:02:00Z").await.drawdown, dec!(0));
    let down = w.state("2026-11-20T15:04:00Z").await;
    assert_eq!(down.drawdown, dec!(190)); // 150 - (-40)
    assert!(!down.drawdown_breached);
    let breached = w.state("2026-11-20T15:06:00Z").await;
    assert_eq!(breached.drawdown, dec!(200));
    assert!(breached.drawdown_breached);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_realized_peak_counts_without_an_evaluation_at_the_time(owner: PgPool) {
    let w = world(owner).await;
    w.trade(dec!(160), "2026-11-19", 1).await; // +60
    w.trade(dec!(75), "2026-11-20", 1).await; // -25
    let s = w.state("2026-11-20T16:00:00Z").await;
    assert_eq!(s.drawdown, dec!(25));
    assert_eq!(s.daily_loss_used, dec!(25));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn consecutive_losses_start_a_cooldown_until_reset(owner: PgPool) {
    let w = world(owner).await;
    w.trade(dec!(99), "2026-11-20", 1).await;
    w.trade(dec!(99), "2026-11-20", 2).await;
    // A third position that is still open is not a closed trade.
    let open = w.run(23).await;
    w.buy(open, 2, dec!(100), "2026-11-20T15:03:00Z").await;
    w.sell(open, 1, dec!(99), "2026-11-20T15:03:30Z").await;
    let two = w.state("2026-11-20T15:04:00Z").await;
    assert_eq!((two.consecutive_losses, two.cooldown_active), (2, false));

    w.sell(open, 1, dec!(99), "2026-11-20T15:05:00Z").await;
    let three = w.state("2026-11-20T15:06:00Z").await;
    assert_eq!((three.consecutive_losses, three.cooldown_active), (3, true));

    // A winner later the same day ends the streak but not the cooldown.
    w.trade(dec!(110), "2026-11-20", 10).await;
    let won = w.state("2026-11-20T15:11:00Z").await;
    assert_eq!((won.consecutive_losses, won.cooldown_active), (0, true));
    assert!(w.state("2026-11-21T15:00:00Z").await.cooldown_active);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_latched_cooldown_outlives_its_day_and_later_losses(owner: PgPool) {
    let w = world(owner).await;
    for minute in 1..=3 {
        w.trade(dec!(99), "2026-11-19", minute).await;
    }
    assert!(w.state("2026-11-19T16:00:00Z").await.cooldown_active);
    let next = w.state("2026-11-20T15:00:00Z").await;
    assert_eq!((next.consecutive_losses, next.cooldown_active), (3, true));
    w.trade(dec!(99), "2026-11-20", 1).await;
    let again = w.state("2026-11-20T15:02:00Z").await;
    assert_eq!((again.consecutive_losses, again.cooldown_active), (4, true));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_trade_that_gains_less_than_its_fees_is_a_loss(owner: PgPool) {
    let w = world(owner).await;
    let run = w.run(23).await;
    let m = w.mandate();
    w.fill(
        m,
        run,
        Side::Buy,
        1,
        dec!(100),
        dec!(1),
        "2026-11-20T15:01:00Z",
    )
    .await;
    w.fill(
        m,
        run,
        Side::Sell,
        1,
        dec!(101),
        dec!(1),
        "2026-11-20T15:02:00Z",
    )
    .await;
    let s = w.state("2026-11-20T15:03:00Z").await;
    assert_eq!((s.consecutive_losses, s.daily_loss_used), (1, dec!(1)));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn account_headroom_sums_active_mandates_without_writing(owner: PgPool) {
    let w = world(owner).await;
    let (tenant, account) = (w.t.ids.tenant, w.t.ids.paper_account);
    let user = w.t.ids.user;
    // A second active mandate with a daily limit of 50, and a draft that must not count.
    let mut t = tx::scoped(&w.api, tenant).await.unwrap();
    let mut second = None;
    for (name, activate) in [("Second", true), ("Draft", false)] {
        let input = input(name);
        let dto = mandates::create(&mut t, tenant, user, account, &input, None)
            .await
            .unwrap();
        if activate {
            mandates::activate(
                &mut t,
                tenant,
                dto.mandate_id,
                Some(1),
                &dto.policy_digest,
                None,
            )
            .await
            .unwrap();
            second = Some(dto.mandate_id);
        }
    }
    t.commit().await.unwrap();
    let second = second.unwrap();
    w.trade(dec!(70), "2026-11-20", 1).await; // first mandate: 30 of 100
    let run = w.run(23).await;
    w.fill(
        second,
        run,
        Side::Buy,
        1,
        dec!(100),
        dec!(0),
        "2026-11-20T15:01:00Z",
    )
    .await;
    w.fill(
        second,
        run,
        Side::Sell,
        1,
        dec!(40),
        dec!(0),
        "2026-11-20T15:02:00Z",
    )
    .await; // 60 of 50

    // Readable from a read-only snapshot, and a read leaves no state behind.
    let mut t = tx::scoped_snapshot(&w.api, tenant).await.unwrap();
    let sum = account_loss_headroom(
        &mut t,
        account,
        Environment::Paper,
        at("2026-11-20T16:00:00Z"),
    )
    .await
    .unwrap()
    .unwrap();
    let single = loss_state(&mut t, second, at("2026-11-20T16:00:00Z"))
        .await
        .unwrap();
    drop(t);
    assert_eq!(sum.daily_loss_used, dec!(90));
    assert_eq!(sum.daily_loss_limit, dec!(150));
    assert_eq!(sum.daily_headroom, dec!(70)); // 70 + 0, a breach does not eat other headroom
    assert_eq!(sum.drawdown, dec!(90));
    assert_eq!(sum.drawdown_limit, dec!(400));
    assert!(sum.latched && single.latched);
    assert_eq!(sum.latch_reason, single.latch_reason);
    assert_eq!((sum.consecutive_losses, sum.cooldown_active), (1, false));
    assert_eq!(w.risk_rows().await, 0);

    let mut t = tx::scoped(&w.api, tenant).await.unwrap();
    account_loss_headroom(
        &mut t,
        account,
        Environment::Paper,
        at("2026-11-20T16:00:00Z"),
    )
    .await
    .unwrap();
    t.commit().await.unwrap();
    assert_eq!(w.risk_rows().await, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn account_headroom_is_none_without_an_active_mandate(owner: PgPool) {
    let w = world(owner).await;
    sqlx::query("UPDATE desk.mandate SET active_revision = NULL")
        .execute(&w.owner)
        .await
        .unwrap();
    let mut t = tx::scoped_read(&w.api, w.t.ids.tenant).await.unwrap();
    let got = account_loss_headroom(
        &mut t,
        w.t.ids.paper_account,
        Environment::Paper,
        at("2026-11-20T16:00:00Z"),
    )
    .await
    .unwrap();
    assert_eq!(got, None);
    assert!(matches!(
        loss_state(&mut t, MandateId::from_uuid(Uuid::new_v4()), Utc::now()).await,
        Err(StorageError::NotFound("mandate"))
    ));
}

fn input(name: &str) -> MandateInput {
    serde_json::from_value(serde_json::json!({
        "name": name, "capital": "500.00", "planned_loss": "10.00", "stress_limit": "100.00",
        "daily_loss": "50.00", "daily_model_budget": "3.00", "strategy": "Event continuation",
        "authority": "review"
    }))
    .unwrap()
}

/// CA-10. `Currency` has one variant, so the input type itself refuses anything else; the API's
/// `ApiJson` turns that rejection into 422 VALIDATION.
#[test]
fn a_non_usd_settlement_currency_is_refused() {
    let mut body = serde_json::to_value(input("Euro")).unwrap();
    let mut policy = serde_json::to_value(domain::policy::MandatePolicy::default()).unwrap();
    body["policy"] = policy.clone();
    assert!(serde_json::from_value::<MandateInput>(body.clone()).is_ok());
    policy["settlement_currency"] = "EUR".into();
    body["policy"] = policy;
    let refused = serde_json::from_value::<MandateInput>(body).unwrap_err();
    assert!(refused.to_string().contains("EUR"), "{refused}");
}

/// B-L8: T1 locks the account first. A pause waiting for the account must not already hold the
/// mandate row, or the two deadlock.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn pause_locks_the_account_before_the_mandate(owner: PgPool) {
    let w = world(owner).await;
    let (tenant, user, mandate) = (w.t.ids.tenant, w.t.ids.user, w.mandate());
    let epoch = "SELECT pause_epoch FROM desk.account WHERE account_id = $1";
    let before: i64 = sqlx::query_scalar(epoch)
        .bind(w.t.ids.paper_account.as_uuid())
        .fetch_one(&w.owner)
        .await
        .unwrap();

    let mut holder = tx::scoped_read(&w.api, tenant).await.unwrap();
    sqlx::query("SELECT 1 FROM desk.account WHERE account_id = $1 FOR UPDATE")
        .bind(w.t.ids.paper_account.as_uuid())
        .execute(&mut *holder)
        .await
        .unwrap();
    let api = w.api.clone();
    let pause = tokio::spawn(async move {
        tx::with_retry(&api, tenant, move |t| {
            Box::pin(async move {
                mandates::set_paused(t, tenant, user, mandate, true, "test pause").await
            })
        })
        .await
    });
    let mut waiting = false;
    for _ in 0..200 {
        waiting = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                             WHERE datname = current_database() AND wait_event_type = 'Lock')",
        )
        .fetch_one(&w.owner)
        .await
        .unwrap();
        if waiting {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(waiting, "the pause never waited for the account");
    let mut probe = w.owner.begin().await.unwrap();
    let free = sqlx::query("SELECT 1 FROM desk.mandate WHERE mandate_id = $1 FOR UPDATE NOWAIT")
        .bind(mandate.as_uuid())
        .execute(&mut *probe)
        .await;
    probe.rollback().await.unwrap();
    holder.rollback().await.unwrap();
    let dto = pause.await.unwrap().unwrap();
    assert!(free.is_ok(), "mandate row held while waiting: {free:?}");
    assert!(dto.paused);
    let after: i64 = sqlx::query_scalar(epoch)
        .bind(w.t.ids.paper_account.as_uuid())
        .fetch_one(&w.owner)
        .await
        .unwrap();
    assert_eq!(after, before + 1);
}
