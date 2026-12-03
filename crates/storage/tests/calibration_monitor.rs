//! Package G: realized-trade monitoring and automatic suspension (design 9.1, 9.2). The ledger and
//! order rows are laid down as the owner; every read runs as `desk_worker` through a scoped
//! transaction so row-level security applies.
use chrono::{DateTime, Duration, Utc};
use domain::enums::Environment;
use domain::ids::RunId;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use storage::calibration_monitor::{self, verdict, RealizedTrade};
use storage::testkit::{role_pool, seeded, SeededTenant};
use storage::tx;
use uuid::Uuid;

fn trade(n: u128, env: Environment, x: Decimal) -> RealizedTrade {
    RealizedTrade {
        run_id: RunId::from_uuid(Uuid::from_u128(n)),
        environment: env,
        closed_at: "2026-12-01T15:00:00Z".parse::<DateTime<Utc>>().unwrap()
            + Duration::minutes(n as i64),
        x,
    }
}

fn series(xs: &[Decimal]) -> Vec<RealizedTrade> {
    xs.iter()
        .enumerate()
        .map(|(i, x)| trade(i as u128 + 1, Environment::Paper, *x))
        .collect()
}

// lower_bound 5, es95 20, stdev 10 in the pure tests unless stated.
const LB: Decimal = dec!(5);
const ES: Decimal = dec!(20);
const SD: Decimal = dec!(10);

#[test]
fn verdict_none_on_empty_and_calm() {
    assert!(verdict(&[], LB, ES, SD).is_none());
    assert!(verdict(&series(&[dec!(6), dec!(-5), dec!(8)]), LB, ES, SD).is_none());
}

#[test]
fn verdict_loss_streak_needs_three_tail_losses_in_a_row() {
    let t = series(&[dec!(30), dec!(-21), dec!(-25), dec!(-20.01)]);
    let (code, detail) = verdict(&t, LB, ES, SD).unwrap();
    assert_eq!(code, "loss_streak");
    assert_eq!(detail["trades"], 4);
    // exactly -es95 is not a tail loss (strict), and an interrupted streak does not count
    assert!(verdict(
        &series(&[dec!(30), dec!(-21), dec!(-20), dec!(-25)]),
        LB,
        ES,
        SD
    )
    .is_none());
    assert!(verdict(
        &series(&[dec!(-21), dec!(-25), dec!(30), dec!(-30)]),
        LB,
        ES,
        SD
    )
    .is_none());
}

#[test]
fn verdict_below_lower_bound_needs_eight_trades_and_significance() {
    // 8 trades of -3: mean -3, gap -8, stdev 10, t = -8/(10/sqrt 8) = -2.26 (not significant)
    assert!(verdict(&series(&[dec!(-3); 8]), LB, ES, SD).is_none());
    // 8 trades of -4: gap -9, t = -2.55 (still inside), 8 of -4.1: gap -9.1, t = -2.574
    assert!(verdict(&series(&[dec!(-4); 8]), LB, ES, SD).is_none());
    // 8 trades of -4.2: gap -9.2, t = -2.602 < -2.58
    let (code, d) = verdict(&series(&[dec!(-4.2); 8]), LB, ES, SD).unwrap();
    assert_eq!(code, "below_lower_bound");
    assert_eq!(d["trades"], 8);
    // the same mean over 7 trades is not tested
    assert!(verdict(&series(&[dec!(-4.2); 7]), LB, ES, SD).is_none());
    // a zero stdev trips on any mean below the bound
    assert_eq!(
        verdict(&series(&[dec!(4); 8]), LB, ES, Decimal::ZERO)
            .unwrap()
            .0,
        "below_lower_bound"
    );
    assert!(verdict(&series(&[dec!(5); 8]), LB, ES, Decimal::ZERO).is_none());
}

#[test]
fn verdict_drawdown_at_three_es95_and_order_of_tests() {
    // sum -60 = -3 * es95 trips; -59.99 does not
    assert_eq!(
        verdict(
            &series(&[
                dec!(-15),
                dec!(10),
                dec!(-15),
                dec!(-15),
                dec!(-25),
                dec!(0)
            ]),
            LB,
            ES,
            SD
        )
        .unwrap()
        .0,
        "drawdown"
    );
    assert!(verdict(
        &series(&[
            dec!(-15),
            dec!(10),
            dec!(-15),
            dec!(-15),
            dec!(-25),
            dec!(0.01)
        ]),
        LB,
        ES,
        SD
    )
    .is_none());
    // a series that trips all three reports the first in table order
    assert_eq!(
        verdict(
            &series(&[
                dec!(-25),
                dec!(-25),
                dec!(-25),
                dec!(-25),
                dec!(-25),
                dec!(-25),
                dec!(-25),
                dec!(-25)
            ]),
            LB,
            ES,
            SD
        )
        .unwrap()
        .0,
        "loss_streak"
    );
}

#[test]
fn verdict_detail_separates_paper_and_live() {
    let t = vec![
        trade(1, Environment::Paper, dec!(-25)),
        trade(2, Environment::Live, dec!(-25)),
        trade(3, Environment::Live, dec!(-25)),
    ];
    let (_, d) = verdict(&t, LB, ES, SD).unwrap();
    assert_eq!(d["paper_trades"], 1);
    assert_eq!(d["live_trades"], 2);
}

// ---- database ----

struct Desk {
    owner: PgPool,
    worker: PgPool,
    t: SeededTenant,
    calibration: Uuid,
    version: String,
    seq: u128,
    lane: &'static str,
}

async fn desk(owner: PgPool) -> Desk {
    desk_on(
        owner,
        "SELECT strategy_version_id FROM desk.strategy_version ORDER BY 1 LIMIT 1",
    )
    .await
}

/// An intraday version: an overnight one is never approved for live.
const INTRADAY: &str = "SELECT strategy_version_id FROM desk.strategy_version s
  WHERE NOT (COALESCE(s.manifest#>'{session_rules,hold_overnight}', 'false'::jsonb) <> 'false'::jsonb
         OR s.manifest#>'{relative_exit,time_stop_after_entry_sessions}' IS NOT NULL)
  ORDER BY 1 LIMIT 1";

async fn desk_on(owner: PgPool, version_sql: &str) -> Desk {
    let t = seeded(&owner).await;
    let worker = role_pool(&owner, "desk_worker").await;
    let (version,): (String,) = sqlx::query_as(version_sql).fetch_one(&owner).await.unwrap();
    let calibration = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO desk.calibration (tenant_id, calibration_id, digest, label, connection_id,
           symbol, strategy_version_id, manifest_digest, method_version, params, cost_model, seed,
           feed, universe_size, data_from, data_to, selection_from, selection_to, evaluation_from,
           evaluation_to, data_digest, family_size, signals, unfilled, selection_trades,
           sample_size, trade_sessions, ev_net, lower_bound, es95, stdev, stress_ratio,
           model_support, capacity_ok, lambda, reserved_capital, valid_until)
         VALUES ($1, $2, $3, 'cal-test0001', $4, 'AAPL', $5, (SELECT content_digest FROM desk.strategy_version WHERE strategy_version_id = $5), 'calib@2', '{}',
           '{\"fee_per_execution\":\"0.50\"}', 42, 'iex', 1, '2026-06-01', '2026-11-28',
           '2026-06-01', '2026-07-10', '2026-07-11', '2026-11-28', 'sha256:d', 1, 90, 5, 30, 60,
           40, 12, 5, 20, 10, 2, true, true, 0.10, 2000, now() + interval '7 days')",
    )
    .bind(t.ids.tenant.as_uuid())
    .bind(calibration)
    .bind(format!("sha256:{}", calibration.simple()))
    .bind(t.ids.connections[0].as_uuid())
    .bind(&version)
    .execute(&owner)
    .await
    .unwrap();
    Desk {
        owner,
        worker,
        t,
        calibration,
        version,
        seq: 0,
        lane: "standard",
    }
}

impl Desk {
    /// A closed run that used the calibration. `entry` is (quantity, price), `exits` the count of
    /// exit executions, `gross` the realized P&L before fees (None: no ledger rows).
    async fn run(
        &mut self,
        env: &str,
        status: &str,
        entry: Option<(i64, Decimal)>,
        exits: i64,
        gross: Decimal,
    ) -> Uuid {
        self.seq += 1;
        let n = self.seq;
        let run = Uuid::new_v4();
        let ids = &self.t.ids;
        // A "live" trade is recorded in calibration_use only: the run itself stays on the paper
        // account because the database refuses live entry intents without an unlocked live access.
        let account = ids.paper_account.as_uuid();
        let tenant = ids.tenant.as_uuid();
        let gateway = "alpaca_paper";
        sqlx::query(
            "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
               mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
               idempotency_key, request_hash, created_at, lane)
             VALUES ($1, $2, $3, $4, $5::desk.environment, $6, 1, 'full_team', 'earnings-session',
               'test', $7, '[]', $8, 'h', now(), $9)",
        )
        .bind(tenant)
        .bind(run)
        .bind(format!("R-{}", 9000 + n))
        .bind(account)
        .bind("paper")
        .bind(ids.mandate.as_uuid())
        .bind(status)
        .bind(format!("k-{run}"))
        .bind(self.lane)
        .execute(&self.owner)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO desk.calibration_use (tenant_id, run_id, calibration_id, calibration_digest,
               symbol, strategy_version_id, environment, used_at)
             VALUES ($1, $2, $3, 'sha256:x', 'AAPL', $4, $5::desk.environment, now())",
        )
        .bind(tenant)
        .bind(run)
        .bind(self.calibration)
        .bind(&self.version)
        .bind(env)
        .execute(&self.owner)
        .await
        .unwrap();
        let mut exec_no = 0;
        if let Some((qty, price)) = entry {
            exec_no += 1;
            self.fill(
                env, account, run, "entry", "buy", qty, price, gateway, exec_no,
            )
            .await;
        }
        for _ in 0..exits {
            exec_no += 1;
            self.fill(
                env,
                account,
                run,
                "exit",
                "sell",
                1,
                dec!(101),
                gateway,
                exec_no,
            )
            .await;
        }
        if !gross.is_zero() {
            let journal = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO desk.journal_transaction (tenant_id, journal_id, account_id, environment,
                   source_key, kind, run_id, occurred_at)
                 VALUES ($1, $2, $3, $4::desk.environment, $5, 'exit_fill', $6, now())",
            )
            .bind(tenant)
            .bind(journal)
            .bind(account)
            .bind("paper")
            .bind(format!("test:{journal}"))
            .bind(run)
            .execute(&self.owner)
            .await
            .unwrap();
            // Income is a credit (negative amount); the cash debit balances it. One statement, so
            // the deferred balance trigger sees both lines together.
            sqlx::query(
                "INSERT INTO desk.posting (tenant_id, journal_id, line, ledger_account, amount)
                 VALUES ($1, $2, 1, $3, $5), ($1, $2, 2, $4, -$5)",
            )
            .bind(tenant)
            .bind(journal)
            .bind(ledger::REALIZED_PNL)
            .bind(ledger::CASH_TRADE_DATE)
            .bind(-gross)
            .execute(&self.owner)
            .await
            .unwrap();
        }
        run
    }

    #[allow(clippy::too_many_arguments)]
    async fn fill(
        &self,
        _env: &str,
        account: Uuid,
        run: Uuid,
        kind: &str,
        side: &str,
        qty: i64,
        price: Decimal,
        gateway: &str,
        no: i32,
    ) {
        let tenant = self.t.ids.tenant.as_uuid();
        let intent = Uuid::new_v4();
        let (otype, limit) = if kind == "entry" {
            ("limit", Some(price))
        } else {
            ("market", None)
        };
        sqlx::query(
            "INSERT INTO desk.order_intent (tenant_id, account_id, environment, intent_id,
               client_order_id, kind, side, order_type, run_id, decision_digest, strategy_digest,
               instrument_id, quantity, limit_usd, fee_cap_usd, expires_at, state, filled_qty,
               leaves_qty, gateway)
             VALUES ($1, $2, $3::desk.environment, $4, $5, $6, $7, $8, $9, 'sha256:d', 'sha256:s',
               'AAPL', $10, $11, 1, now() + interval '1 day', 'filled', $10, 0, $12)",
        )
        .bind(tenant)
        .bind(account)
        .bind("paper")
        .bind(intent)
        .bind(format!("desk-{}", intent.simple()))
        .bind(kind)
        .bind(side)
        .bind(otype)
        .bind(run)
        .bind(qty)
        .bind(limit)
        .bind(gateway)
        .execute(&self.owner)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO desk.execution (tenant_id, account_id, environment, broker_execution_id,
               intent_id, side, instrument_id, quantity, price_usd, venue_time, source, payload_digest)
             VALUES ($1, $2, $3::desk.environment, $4, $5, $6, 'AAPL', $7, $8, now(),
               'alpaca_paper', 'sha256:p')",
        )
        .bind(tenant)
        .bind(account)
        .bind("paper")
        .bind(format!("E-{}-{no}", intent.simple()))
        .bind(intent)
        .bind(side)
        .bind(qty)
        .bind(price)
        .execute(&self.owner)
        .await
        .unwrap();
    }

    async fn realized(&self) -> Vec<RealizedTrade> {
        let mut t = tx::scoped(&self.worker, self.t.ids.tenant).await.unwrap();
        let v = calibration_monitor::realized(&mut t, self.calibration)
            .await
            .unwrap();
        t.rollback().await.unwrap();
        v
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn realized_normalises_as_in_design_4_4(owner: PgPool) {
    let mut d = desk(owner).await;
    // gross 10 on 10 shares at 100 -> 10 * 2000 / 1000 = 20; two executions at 0.50 -> 19
    let run = d
        .run("paper", "Closed", Some((10, dec!(100))), 1, dec!(10))
        .await;
    // a run whose entry never filled is not a trade
    d.run("paper", "Closed", None, 0, Decimal::ZERO).await;
    // a run still open is not a trade yet
    d.run("paper", "Open", Some((10, dec!(100))), 0, Decimal::ZERO)
        .await;
    let got = d.realized().await;
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].run_id, RunId::from_uuid(run));
    assert_eq!(got[0].environment, Environment::Paper);
    assert_eq!(got[0].x, dec!(19));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn paper_record_counts_only_paper_trades(owner: PgPool) {
    let mut d = desk(owner).await;
    d.run("paper", "Closed", Some((10, dec!(100))), 1, dec!(10))
        .await;
    d.run("paper", "Closed", Some((10, dec!(100))), 1, dec!(-4))
        .await;
    d.run("live", "Closed", Some((10, dec!(100))), 1, dec!(10))
        .await;
    assert_eq!(d.realized().await.len(), 3);
    let mut t = tx::scoped(&d.worker, d.t.ids.tenant).await.unwrap();
    let paper = calibration_monitor::paper_record(&mut t, d.calibration)
        .await
        .unwrap();
    t.rollback().await.unwrap();
    assert_eq!(paper.len(), 2);
    assert!(paper.iter().all(|p| p.environment == Environment::Paper));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn lineage_suspended_since_reads_events_of_the_lineage(owner: PgPool) {
    let d = desk(owner).await;
    let mut t = tx::scoped(&d.worker, d.t.ids.tenant).await.unwrap();
    let past: DateTime<Utc> = "2020-01-01T00:00:00Z".parse().unwrap();
    assert!(
        !calibration_monitor::lineage_suspended_since(&mut t, "AAPL", &d.version, past)
            .await
            .unwrap()
    );
    t.rollback().await.unwrap();
    sqlx::query(
        "INSERT INTO desk.calibration_event (tenant_id, calibration_id, action, reason_code)
         VALUES ($1, $2, 'suspend', 'drawdown')",
    )
    .bind(d.t.ids.tenant.as_uuid())
    .bind(d.calibration)
    .execute(&d.owner)
    .await
    .unwrap();
    let mut t = tx::scoped(&d.worker, d.t.ids.tenant).await.unwrap();
    assert!(
        calibration_monitor::lineage_suspended_since(&mut t, "AAPL", &d.version, past)
            .await
            .unwrap()
    );
    let future = Utc::now() + Duration::days(1);
    assert!(
        !calibration_monitor::lineage_suspended_since(&mut t, "AAPL", &d.version, future)
            .await
            .unwrap()
    );
    // another symbol or version is another lineage
    assert!(
        !calibration_monitor::lineage_suspended_since(&mut t, "MSFT", &d.version, past)
            .await
            .unwrap()
    );
    t.rollback().await.unwrap();
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn check_suspends_on_a_trip_once_and_never_before(owner: PgPool) {
    let mut d = desk(owner).await;
    // es95 = 20 (fixture row): a gross loss of 13 on 1000 notional is -26 - 1 = -27 < -20
    for _ in 0..2 {
        d.run("paper", "Closed", Some((10, dec!(100))), 1, dec!(-13))
            .await;
    }
    let mut t = tx::scoped(&d.worker, d.t.ids.tenant).await.unwrap();
    assert_eq!(
        calibration_monitor::check(&mut t, d.calibration)
            .await
            .unwrap(),
        None
    );
    t.commit().await.unwrap();
    d.run("paper", "Closed", Some((10, dec!(100))), 1, dec!(-13))
        .await;
    let mut t = tx::scoped(&d.worker, d.t.ids.tenant).await.unwrap();
    assert_eq!(
        calibration_monitor::check(&mut t, d.calibration)
            .await
            .unwrap(),
        Some("loss_streak")
    );
    t.commit().await.unwrap();
    let (n, reason, actor): (i64, Option<String>, Option<bool>) = sqlx::query_as(
        "SELECT count(*), max(reason_code), bool_and(actor_user_id IS NULL) FROM desk.calibration_event
          WHERE calibration_id = $1 AND action = 'suspend'",
    )
    .bind(d.calibration)
    .fetch_one(&d.owner)
    .await
    .unwrap();
    assert_eq!(
        (n, reason.as_deref(), actor),
        (1, Some("loss_streak"), Some(true))
    );
    // design 9.1: one Activity entry and one warning in the alert outbox, on the run's account
    let (activity,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM desk.activity WHERE message LIKE 'Calibration cal-test0001 suspended:%'",
    )
    .fetch_one(&d.owner)
    .await
    .unwrap();
    assert_eq!(activity, 1);
    let alerts: Vec<(String, String, uuid::Uuid, serde_json::Value)> =
        sqlx::query_as("SELECT kind, severity, account_id, payload FROM desk.alert_outbox")
            .fetch_all(&d.owner)
            .await
            .unwrap();
    assert_eq!(alerts.len(), 1, "{alerts:?}");
    assert_eq!(
        (alerts[0].0.as_str(), alerts[0].1.as_str(), alerts[0].2),
        (
            "calibration_suspended",
            "warning",
            d.t.ids.paper_account.as_uuid()
        )
    );
    assert_eq!(alerts[0].3["reason_code"], "loss_streak");
    assert_eq!(alerts[0].3["label"], "cal-test0001");
    assert_eq!(alerts[0].3["calibration_id"], d.calibration.to_string());
    // a suspension is final: a second check reports nothing new and adds no event
    let mut t = tx::scoped(&d.worker, d.t.ids.tenant).await.unwrap();
    assert_eq!(
        calibration_monitor::check(&mut t, d.calibration)
            .await
            .unwrap(),
        None
    );
    t.commit().await.unwrap();
    let (n,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM desk.calibration_event WHERE calibration_id = $1")
            .bind(d.calibration)
            .fetch_one(&d.owner)
            .await
            .unwrap();
    assert_eq!(n, 1);
    let (alerts,): (i64,) = sqlx::query_as("SELECT count(*) FROM desk.alert_outbox")
        .fetch_one(&d.owner)
        .await
        .unwrap();
    assert_eq!(alerts, 1, "a second check raises no second alert");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn cs2_a_failing_alert_row_does_not_roll_back_the_suspension(owner: PgPool) {
    let mut d = desk(owner).await;
    for _ in 0..3 {
        d.run("paper", "Closed", Some((10, dec!(100))), 1, dec!(-13))
            .await;
    }
    // the worker cannot write the alert row at all
    sqlx::query("REVOKE INSERT ON desk.alert_outbox FROM desk_worker")
        .execute(&d.owner)
        .await
        .unwrap();
    let mut t = tx::scoped(&d.worker, d.t.ids.tenant).await.unwrap();
    assert_eq!(
        calibration_monitor::check(&mut t, d.calibration)
            .await
            .unwrap(),
        Some("loss_streak")
    );
    t.commit().await.unwrap();
    let (events,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM desk.calibration_event WHERE calibration_id = $1 AND action = 'suspend'",
    )
    .bind(d.calibration)
    .fetch_one(&d.owner)
    .await
    .unwrap();
    assert_eq!(events, 1, "the suspension stands");
    let (alerts,): (i64,) = sqlx::query_as("SELECT count(*) FROM desk.alert_outbox")
        .fetch_one(&d.owner)
        .await
        .unwrap();
    assert_eq!(alerts, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn cs2_in_use_skips_expired_calibrations_not_used_recently(owner: PgPool) {
    let mut d = desk(owner).await;
    d.run("paper", "Closed", Some((10, dec!(100))), 1, dec!(5))
        .await;
    let account = d.t.ids.paper_account.as_uuid();
    let ids = |at: DateTime<Utc>| {
        let (pool, tenant) = (d.worker.clone(), d.t.ids.tenant);
        async move {
            let mut t = tx::scoped(&pool, tenant).await.unwrap();
            let v = calibration_monitor::in_use(&mut t, account, at)
                .await
                .unwrap();
            t.rollback().await.unwrap();
            v
        }
    };
    // unexpired: watched
    assert_eq!(ids(Utc::now()).await, vec![d.calibration]);
    // expired a day ago but used within 30 days: still watched
    assert_eq!(
        ids(Utc::now() + Duration::days(8)).await,
        vec![d.calibration]
    );
    // expired and last used long ago: dropped
    assert!(ids(Utc::now() + Duration::days(60)).await.is_empty());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn cs2_a_monitor_failure_alert_is_recorded_best_effort(owner: PgPool) {
    let d = desk(owner).await;
    let alert = |calibration: Uuid| {
        calibration_monitor::alert_monitor_failed(
            &d.worker,
            d.t.ids.tenant,
            d.t.ids.paper_account,
            calibration,
            "boom",
        )
    };
    assert!(alert(d.calibration).await.unwrap());
    let (kind, sev): (String, String) =
        sqlx::query_as("SELECT kind, severity FROM desk.alert_outbox")
            .fetch_one(&d.owner)
            .await
            .unwrap();
    assert_eq!(
        (kind.as_str(), sev.as_str()),
        ("calibration_monitor_failed", "warning")
    );
    // R4-B: a monitor that keeps failing (every booking pass) alerts once per calibration per day.
    for _ in 0..3 {
        assert!(!alert(d.calibration).await.unwrap());
    }
    let count = |id: Uuid| {
        let owner = d.owner.clone();
        async move {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM desk.alert_outbox
                  WHERE kind = 'calibration_monitor_failed' AND payload->>'calibration_id' = $1",
            )
            .bind(id.to_string())
            .fetch_one(&owner)
            .await
            .unwrap()
        }
    };
    assert_eq!(count(d.calibration).await, 1);
    // Another calibration still alerts, and a new day alerts again.
    let other = Uuid::new_v4();
    assert!(alert(other).await.unwrap());
    sqlx::query(
        "UPDATE desk.alert_outbox SET created_at = created_at - interval '2 days'
          WHERE payload->>'calibration_id' = $1",
    )
    .bind(d.calibration.to_string())
    .execute(&d.owner)
    .await
    .unwrap();
    assert!(alert(d.calibration).await.unwrap());
    assert_eq!(count(d.calibration).await, 2);
}

// ---- Review #6: a paper record with statistical power before approval ----------------------

/// Deterministic LCG draws, roughly N(mu, sigma) by Irwin-Hall (twelve uniforms), as Decimal.
struct Lcg(u64);
impl Lcg {
    fn uniform(&mut self) -> i64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % 1_000_000) as i64
    }
    fn normal(&mut self, mu: Decimal, sigma: Decimal) -> Decimal {
        let s: i64 = (0..12).map(|_| self.uniform()).sum::<i64>() - 6_000_000;
        mu + sigma * Decimal::new(s, 6)
    }
}

fn pairs(xs: &[Decimal]) -> Vec<(Decimal, Decimal)> {
    xs.iter().map(|x| (*x, *x)).collect()
}

/// mean `mu`, deviation 10: alternating mu-10, mu+10.
fn alternating(mu: Decimal, n: usize) -> Vec<Decimal> {
    (0..n)
        .map(|i| {
            if i % 2 == 0 {
                mu - dec!(10)
            } else {
                mu + dec!(10)
            }
        })
        .collect()
}

#[test]
fn power_zero_edge_records_are_refused_at_least_90_percent_even_when_retried_after_every_trade() {
    let mut rng = Lcg(42);
    let (records, len) = (400, 200);
    let mut approved = 0;
    for _ in 0..records {
        // x pinned at ev_net so only the above-zero test decides; net is zero-edge noise
        let p: Vec<(Decimal, Decimal)> = (0..len)
            .map(|_| (dec!(0), rng.normal(dec!(0), dec!(10))))
            .collect();
        // a person may try again after every new trade: any pass is a false approval
        if (calibration_monitor::MIN_POWER_TRADES..=len)
            .any(|n| calibration_monitor::paper_power(&p[..n], dec!(0)).is_ok())
        {
            approved += 1;
        }
    }
    assert!(
        approved * 10 <= records,
        "{approved} of {records} zero-edge records approved"
    );
}

#[test]
fn power_a_clear_edge_passes_at_forty() {
    let xs = alternating(dec!(5), 40);
    assert_eq!(
        calibration_monitor::paper_power(&pairs(&xs), dec!(5)),
        Ok(())
    );
    let mut rng = Lcg(7);
    let xs: Vec<Decimal> = (0..40).map(|_| rng.normal(dec!(8), dec!(10))).collect();
    assert_eq!(
        calibration_monitor::paper_power(&pairs(&xs), dec!(8)),
        Ok(())
    );
}

#[test]
fn power_thirty_nine_trades_are_refused_with_the_count() {
    let xs = alternating(dec!(5), 39);
    let e = calibration_monitor::paper_power(&pairs(&xs), dec!(5)).unwrap_err();
    assert!(e.contains("39") && e.contains("40"), "{e}");
}

#[test]
fn power_refuses_a_mean_not_above_zero_and_names_the_numbers() {
    let xs = alternating(dec!(1), 40);
    let e = calibration_monitor::paper_power(&pairs(&xs), dec!(1)).unwrap_err();
    assert!(
        e.contains("n 40") && e.contains("mean 1.00") && e.contains("lower bound"),
        "{e}"
    );
}

#[test]
fn power_counts_model_and_allocated_cost_in_the_net() {
    // x clears the bar; after 6.00 of model cost per trade the net mean is -1.00
    let p: Vec<(Decimal, Decimal)> = alternating(dec!(5), 40)
        .into_iter()
        .map(|x| (x, x - dec!(6)))
        .collect();
    let e = calibration_monitor::paper_power(&p, dec!(5)).unwrap_err();
    assert!(e.contains("mean -1.00"), "{e}");
}

#[test]
fn power_refuses_a_mean_outside_two_standard_errors_of_ev_net() {
    // mean 25, standard error ~1.60: ev_net 5 is far outside; ev_net 23 is within
    let xs = alternating(dec!(25), 40);
    let e = calibration_monitor::paper_power(&pairs(&xs), dec!(5)).unwrap_err();
    assert!(e.contains("ev_net 5") && e.contains("mean 25.00"), "{e}");
    assert_eq!(
        calibration_monitor::paper_power(&pairs(&xs), dec!(23)),
        Ok(())
    );
}

#[test]
fn power_uses_the_oldest_trades_of_the_last_checkpoint() {
    // 40 clear trades then 39 losses: between checkpoints the verdict is the one at 40
    let mut xs = alternating(dec!(5), 40);
    xs.extend(std::iter::repeat_n(dec!(-50), 39));
    assert_eq!(
        calibration_monitor::paper_power(&pairs(&xs), dec!(5)),
        Ok(())
    );
    xs.push(dec!(-50)); // 80: the next look sees them
    assert!(calibration_monitor::paper_power(&pairs(&xs), dec!(5)).is_err());
}

#[test]
fn receipt_overhead_reads_model_and_allocated_cost() {
    use serde_json::json;
    let f = calibration_monitor::receipt_overhead;
    assert_eq!(
        f(&json!({"llm_total": "0.40", "other_allocated": "0.10"})),
        Some(dec!(0.50))
    );
    assert_eq!(
        f(&json!({"llm_total": "0.40", "allocation_note": "x"})),
        Some(dec!(0.40))
    );
    assert_eq!(f(&json!({"net_contribution": "1.00"})), None);
    assert_eq!(f(&json!({"llm_total": "x"})), None);
    assert_eq!(f(&json!({"llm_total": "-0.40"})), None);
}

impl Desk {
    async fn receipt(&self, run: Uuid, llm_total: &str) {
        sqlx::query(
            "INSERT INTO desk.receipt_revision (tenant_id, run_id, revision, trade_id, status,
               body, journal_watermark, usage_watermark)
             VALUES ($1, $2, 1, gen_random_uuid(), 'final', $3, 'w', 'w')",
        )
        .bind(self.t.ids.tenant.as_uuid())
        .bind(run)
        .bind(serde_json::json!({ "llm_total": llm_total, "receipt_kind": "trade" }))
        .execute(&self.owner)
        .await
        .unwrap();
    }

    /// A closed paper trade with gross `g` (x = 2g - 1 here) and a receipt.
    async fn paper_trade(&mut self, g: Decimal) -> Uuid {
        let run = self
            .run("paper", "Closed", Some((10, dec!(100))), 1, g)
            .await;
        self.receipt(run, "0.50").await;
        run
    }

    async fn try_approve(&self, min: u32) -> Result<(), String> {
        let api = role_pool(&self.owner, "desk_api").await;
        let view = storage::calibration::get(&api, self.t.ids.tenant, self.calibration, Utc::now())
            .await
            .unwrap();
        storage::calibration::approve(
            &api,
            self.t.ids.tenant,
            self.t.ids.user,
            self.calibration,
            storage::calibration::ApproveCalibrationInput {
                confirm: format!("{}{}", storage::calibration::APPROVE_PREFIX, view.row.label),
                digest: view.row.digest.clone(),
                note: None,
            },
            min,
            Utc::now(),
        )
        .await
        .map(|_| ())
        .map_err(|e| match e {
            storage::StorageError::Api(a) => a.message,
            other => panic!("{other:?}"),
        })
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn approval_needs_forty_powered_paper_trades_with_receipts(owner: PgPool) {
    let mut d = desk_on(owner, INTRADAY).await;
    // ev_net 12 in the fixture: gross 5 / 8 give x 9 / 15, mean 12
    for i in 0..39 {
        d.paper_trade(if i % 2 == 0 { dec!(5) } else { dec!(8) })
            .await;
    }
    let e = d.try_approve(10).await.unwrap_err();
    assert!(e.contains("39") && e.contains("40"), "{e}");
    // an exploration-lane trade is never evidence
    d.lane = "exploration";
    d.paper_trade(dec!(8)).await;
    d.lane = "standard";
    let e = d.try_approve(10).await.unwrap_err();
    assert!(e.contains("39"), "{e}");
    // a trade without a receipt has unknown costs: refused
    let bare = d
        .run("paper", "Closed", Some((10, dec!(100))), 1, dec!(8))
        .await;
    let e = d.try_approve(10).await.unwrap_err();
    assert!(e.contains("receipt"), "{e}");
    d.receipt(bare, "0.50").await;
    d.try_approve(10).await.unwrap();
}
