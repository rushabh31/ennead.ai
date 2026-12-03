//! Live-readiness package P2: `venue_health`, `alert_outbox`, the GO LIVE `live_baseline`, the
//! reconcile breaks (`unprotected_position`, `live_baseline_drift`, `foreign_holding`,
//! `live_exposure_flag_off`), the lease-remaining read and the per-stream lag.
//!
//! Every handler runs as `desk_api` or `desk_worker`; the owner pool only seeds and inspects, so
//! row-level security and the grants are real. Each guard has a test that an ENTRY is refused
//! `LIVE_DISABLED` and one that an EXIT still routes. Nothing here contacts Alpaca (live has
//! never been exercised against the real service).
#[path = "b1/live_entry.rs"]
mod live_entry;

use chrono::{DateTime, Utc};
use domain::enums::{Environment, GatewayKind};
use domain::error::{ApiError, ErrorCode};
use domain::ids::{IntentId, UserId};
use domain::live::{
    ExpiryChoice, LiveAction, LiveAuthority, LiveLimits, OutgoingCommand, RunSource,
};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use storage::alerts::{self, AlertSeverity, NewAlert};
use storage::live_access::{self, BrokerInput, BrokerReading, LiveBroker};
use storage::live_baseline::{self, BaselinePosition};
use storage::reconcile::{self, SharedVenueReading};
use storage::testkit::{role_pool, second_tenant, seeded, SeededTenant};
use storage::{lease, tx, venue_health, StorageError};

struct Live {
    owner: PgPool,
    api: PgPool,
    worker: PgPool,
    t: SeededTenant,
}

/// Years ahead of the database clock, as in `live_access.rs`.
fn now() -> DateTime<Utc> {
    "2036-12-01T15:00:00Z".parse().unwrap()
}

fn limits() -> LiveLimits {
    LiveLimits {
        capital: dec!(2050),
        planned_loss: dec!(25),
        stress_limit: dec!(55),
        daily_loss: dec!(100),
    }
}

fn reading(positions: &[(&str, i64)]) -> BrokerReading {
    BrokerReading {
        broker_account_ref: "PA-LIVE-0001".into(),
        cash: dec!(5000.00),
        positions: positions
            .iter()
            .map(|(symbol, qty)| BaselinePosition {
                symbol: (*symbol).into(),
                qty: Decimal::from(*qty),
            })
            .collect(),
    }
}

fn venue(positions: &[(&str, i64)], open_orders: &[&str]) -> SharedVenueReading {
    SharedVenueReading {
        cash: dec!(5000.00),
        positions: positions.iter().map(|(s, q)| ((*s).into(), *q)).collect(),
        open_orders: open_orders.iter().map(|o| (*o).into()).collect(),
    }
}

fn refused(result: Result<(), StorageError>) -> ApiError {
    match result {
        Err(e) => e.into(),
        Ok(()) => panic!("expected a refusal"),
    }
}

fn live_disabled(e: ApiError, message: &str) {
    assert_eq!(e.code, ErrorCode::LiveDisabled, "{}", e.message);
    assert_eq!(e.message, message);
}

async fn live(owner: PgPool) -> Live {
    let t = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let worker = role_pool(&owner, "desk_worker").await;
    Live {
        owner,
        api,
        worker,
        t,
    }
}

impl Live {
    fn user(&self) -> UserId {
        self.t.ids.user
    }

    fn account(&self) -> domain::ids::AccountId {
        self.t.ids.live_account
    }

    async fn sql(&self, sql: &str) {
        sqlx::raw_sql(sql).execute(&self.owner).await.unwrap();
    }

    async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(&self.owner)
            .await
            .unwrap()
    }

    async fn open_breaks(&self, kind: &str) -> i64 {
        self.count(&format!(
            "SELECT count(*) FROM desk.reconciliation_break
              WHERE kind = '{kind}' AND status = 'open'"
        ))
        .await
    }

    async fn steps_1_to_4(&self) {
        let (tenant, user) = (self.t.ids.tenant, self.user());
        live_access::save_broker(
            &self.api,
            tenant,
            user,
            BrokerInput {
                broker: LiveBroker::Alpaca,
                alias: "Main".into(),
                credential_ref: "vault:alpaca-live".into(),
            },
            true,
            now(),
        )
        .await
        .unwrap();
        let (tn, ac, md) = (
            self.t.ids.tenant,
            self.t.ids.paper_account,
            self.t.ids.mandate,
        );
        self.sql(&format!(
            "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
               mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
               idempotency_key, request_hash, created_at)
             VALUES ('{tn}', '00000000-0000-4000-8000-0000000000a1', 'R-3001', '{ac}',
               'paper', '{md}', 1, 'full_team', 'earnings-session', 'test', 'Closed', '[]',
               'proof-run', 'h', now());
             INSERT INTO desk.receipt_revision (tenant_id, run_id, revision, trade_id, status, body,
               journal_watermark, usage_watermark)
             VALUES ('{tn}', '00000000-0000-4000-8000-0000000000a1', 1, gen_random_uuid(),
               'final', '{{\"net_contribution\":\"26.40\",\"open_quantity\":0,
                          \"reconciled_at\":\"2026-11-20T16:00:00Z\"}}', 'j', 'u');"
        ))
        .await;
        live_access::save_limits(&self.api, tenant, user, limits(), true, now())
            .await
            .unwrap();
        live_access::save_authority(
            &self.api,
            tenant,
            user,
            LiveAuthority::Review,
            ExpiryChoice::Session,
            true,
            now(),
        )
        .await
        .unwrap();
    }

    async fn unlock(
        &self,
        positions: &[(&str, i64)],
    ) -> Result<live_access::LiveAccessView, StorageError> {
        live_access::unlock(
            &self.api,
            self.t.ids.tenant,
            self.user(),
            "GO LIVE",
            reading(positions),
            true,
            now(),
        )
        .await
    }

    async fn unlocked(&self, positions: &[(&str, i64)]) {
        self.steps_1_to_4().await;
        self.unlock(positions).await.unwrap();
    }

    /// The admission gate for a market entry by a person (as `desk_api`).
    async fn entry(&self) -> Result<(), StorageError> {
        let mut t = tx::scoped(&self.api, self.t.ids.tenant).await.unwrap();
        let out = live_access::check_entry(
            &mut t,
            self.account(),
            true,
            now(),
            RunSource::Market,
            false,
        )
        .await;
        t.rollback().await.unwrap();
        out
    }

    /// The worker's send check of one claimed order (as `desk_worker`).
    async fn send(&self, intent: IntentId, action: LiveAction) -> Result<(), StorageError> {
        live_access::check_send_command(
            &self.worker,
            self.t.ids.tenant,
            self.account(),
            intent,
            true,
            now(),
            action,
            Some(OutgoingCommand {
                cancel: false,
                sell: matches!(action, LiveAction::Exit),
                qty: 1,
            }),
        )
        .await
    }

    async fn exit(&self) -> Result<(), StorageError> {
        let mut t = tx::scoped(&self.worker, self.t.ids.tenant).await.unwrap();
        let out = live_access::check_exit(&mut t, self.account(), true, now()).await;
        t.rollback().await.unwrap();
        out
    }

    async fn approved_entry(&self) -> IntentId {
        let intent = live_entry::approved_live_entry(
            &self.owner,
            self.t.ids.tenant,
            self.user(),
            self.t.ids.paper_account,
            self.t.ids.mandate,
            self.account(),
            now(),
        )
        .await;
        // A Market entry's send also reads its pinned calibration (LS2-4).
        pin_approved_calibration(&self.owner, self.t.ids.tenant, self.user(), intent).await;
        intent
    }

    async fn compare(&self, reading: &SharedVenueReading) -> bool {
        reconcile::compare_shared_venue(&self.worker, self.t.ids.tenant, self.account(), reading)
            .await
            .unwrap()
    }

    /// An open live position of `held` shares (as the superuser).
    async fn position(&self, symbol: &str, held: i64) -> uuid::Uuid {
        let run = uuid::Uuid::new_v4();
        sqlx::query(
            "INSERT INTO desk.position_episode (tenant_id, episode_id, account_id, environment,
               mandate_id, run_id, instrument_id, strategy_version_id, exit_policy, held_qty,
               desired_protective_qty, confirmed_protective_qty, state, opened_at)
             VALUES ($1, gen_random_uuid(), $2, 'live', $3, $4, $5,
               'event-continuation@6', '{}', $6, $6, 0, 'open', now())",
        )
        .bind(self.t.ids.tenant.as_uuid())
        .bind(self.account().as_uuid())
        .bind(self.t.ids.mandate.as_uuid())
        .bind(run)
        .bind(symbol)
        .bind(held)
        .execute(&self.owner)
        .await
        .unwrap();
        run
    }

    /// A live protective stop of the run in `state`; returns its client order id.
    async fn stop(&self, run: uuid::Uuid, symbol: &str, qty: i64, state: &str) -> String {
        let intent = uuid::Uuid::new_v4();
        let client = format!("desk-{}", intent.simple());
        sqlx::query(
            "INSERT INTO desk.order_intent (tenant_id, account_id, environment, intent_id,
               client_order_id, kind, side, order_type, decision_digest, strategy_digest,
               instrument_id, quantity, stop_usd, fee_cap_usd, expires_at, state, leaves_qty,
               gateway, run_id)
             VALUES ($1, $2, 'live', $3, $4, 'protective', 'sell', 'stop', 'sha256:d', 'sha256:s',
               $5, $6, 180.00, 1, now() + interval '1 day', $7, $6, 'alpaca_live', $8)",
        )
        .bind(self.t.ids.tenant.as_uuid())
        .bind(self.account().as_uuid())
        .bind(intent)
        .bind(&client)
        .bind(symbol)
        .bind(qty)
        .bind(state)
        .bind(run)
        .execute(&self.owner)
        .await
        .unwrap();
        client
    }
}

/// Golden messages and cases of `contracts/test-vectors/live-access.json#readiness`.
fn vector() -> serde_json::Value {
    let raw = include_str!("../../../contracts/test-vectors/live-access.json");
    serde_json::from_str::<serde_json::Value>(raw).unwrap()["readiness"].clone()
}

fn message(key: &str) -> String {
    vector()["messages"][key].as_str().unwrap().to_owned()
}

/// The source constants are the vector's messages.
#[test]
fn the_guard_messages_are_the_vectors() {
    use live_access::guard_message as m;
    assert_eq!(m::VENUE_UNREADABLE, message("venue_unreadable"));
    assert_eq!(m::UNPROTECTED_POSITION, message("unprotected_position"));
    assert_eq!(m::LIVE_BASELINE_DRIFT, message("live_baseline_drift"));
    // Each guard of the vector's case table that this crate owns has an entry and an exit row.
    let cases = vector()["cases"].as_array().unwrap().clone();
    for guard in [
        "venue_unreadable",
        "unprotected_position",
        "live_baseline_drift",
    ] {
        let rows: Vec<&serde_json::Value> = cases.iter().filter(|c| c[0] == guard).collect();
        assert_eq!(rows.len(), 2, "{guard}");
        assert_eq!(
            rows[0][2], guard,
            "an entry is refused with the guard's message"
        );
        assert!(rows[1][2].is_null(), "an exit is never refused by {guard}");
    }
}

// ---------------------------------------------------------------------------------------------
// venue_health
// ---------------------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn three_failed_venue_reads_open_a_critical_break_refuse_entries_and_let_exits_route(
    owner: PgPool,
) {
    let l = live(owner).await;
    l.unlocked(&[]).await;
    let intent = l.approved_entry().await;
    let (tenant, account) = (l.t.ids.tenant, l.account());
    let entry = LiveAction::Entry {
        run_source: RunSource::Market,
        automatic: false,
    };
    l.entry().await.unwrap();
    l.send(intent, entry).await.unwrap();
    for n in 1..=2 {
        let h = venue_health::record_failure(&l.worker, tenant, account, now(), "timeout")
            .await
            .unwrap();
        assert_eq!((h.consecutive_failures, h.unreadable()), (n, false));
        assert_eq!(l.open_breaks("venue_unreadable").await, 0);
        l.entry().await.unwrap();
    }
    let h = venue_health::record_failure(&l.worker, tenant, account, now(), "timeout\nagain")
        .await
        .unwrap();
    assert!(h.unreadable());
    assert_eq!(h.last_error.as_deref(), Some("timeout again"));
    assert_eq!(l.open_breaks("venue_unreadable").await, 1);
    assert_eq!(
        l.count("SELECT count(*) FROM desk.reconciliation_break WHERE kind = 'venue_unreadable' AND severity = 'critical'")
            .await,
        1
    );
    // A fourth failure opens no second break.
    venue_health::record_failure(&l.worker, tenant, account, now(), "timeout")
        .await
        .unwrap();
    assert_eq!(l.open_breaks("venue_unreadable").await, 1);
    // The entry is refused LIVE_DISABLED, at admission and at send; an exit still routes.
    live_disabled(refused(l.entry().await), &message("venue_unreadable"));
    live_disabled(
        refused(l.send(intent, entry).await),
        &message("venue_unreadable"),
    );
    l.exit().await.unwrap();
    l.send(IntentId::new_v4(), LiveAction::Exit).await.unwrap();
    // One alert for the break.
    let mut t = tx::scoped_read(&l.api, tenant).await.unwrap();
    let rows = alerts::recent(&mut t, Some(account), 10).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind, alerts::kind::VENUE_UNREADABLE);
    drop(t);
    // The next good read resolves the break and entries pass again.
    venue_health::record_ok(&l.worker, tenant, account, now())
        .await
        .unwrap();
    assert_eq!(l.open_breaks("venue_unreadable").await, 0);
    let h = venue_health::state(&l.api, tenant, account)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((h.consecutive_failures, h.last_ok_at), (0, Some(now())));
    l.entry().await.unwrap();
    l.send(intent, entry).await.unwrap();
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn venue_health_is_tenant_scoped_and_only_the_worker_writes_it(owner: PgPool) {
    let l = live(owner).await;
    let (tenant, account) = (l.t.ids.tenant, l.account());
    assert!(venue_health::state(&l.api, tenant, account)
        .await
        .unwrap()
        .is_none());
    venue_health::record_failure(&l.worker, tenant, account, now(), "x")
        .await
        .unwrap();
    let other = second_tenant(&l.owner).await;
    // Another tenant sees no row (RLS), whichever account it asks for.
    assert!(venue_health::state(&l.api, other.ids.tenant, account)
        .await
        .unwrap()
        .is_none());
    let mut t = tx::scoped_read(&l.api, other.ids.tenant).await.unwrap();
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.venue_health")
        .fetch_one(&mut *t)
        .await
        .unwrap();
    assert_eq!(rows, 0);
    drop(t);
    // desk_api reads, never writes.
    let mut t = tx::scoped(&l.api, tenant).await.unwrap();
    let write = sqlx::query("UPDATE desk.venue_health SET consecutive_failures = 0")
        .execute(&mut *t)
        .await;
    assert!(write.is_err(), "desk_api must not write venue_health");
    drop(t);
    // An over-long reason is clipped to the column limit, never refused.
    let h = venue_health::record_failure(&l.worker, tenant, account, now(), &"e".repeat(900))
        .await
        .unwrap();
    assert_eq!(h.last_error.unwrap().len(), venue_health::MAX_ERROR_LEN);
}

// ---------------------------------------------------------------------------------------------
// alert_outbox
// ---------------------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_alert_outbox_is_append_only_and_tenant_scoped(owner: PgPool) {
    let l = live(owner).await;
    let (tenant, account) = (l.t.ids.tenant, l.account());
    let alert = NewAlert {
        account_id: account,
        kind: alerts::kind::WORKER_STOPPING_WITH_EXPOSURE,
        severity: AlertSeverity::Warning,
        payload: serde_json::json!({ "shares": 3 }),
    };
    let id = alerts::append(&l.worker, tenant, &alert).await.unwrap();
    // A payload that is not an object is refused before the insert.
    let bad = NewAlert {
        payload: serde_json::json!([1]),
        ..alert.clone()
    };
    assert!(alerts::append(&l.worker, tenant, &bad).await.is_err());
    // desk_api may append and read too.
    alerts::append(&l.api, tenant, &alert).await.unwrap();
    let mut t = tx::scoped_read(&l.api, tenant).await.unwrap();
    let rows = alerts::recent(&mut t, None, 10).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().any(|a| a.alert_id == id));
    assert_eq!(rows[0].severity, AlertSeverity::Warning);
    drop(t);
    // Append-only: neither app role updates or deletes, not even its own rows.
    for pool in [&l.worker, &l.api] {
        for sql in [
            "UPDATE desk.alert_outbox SET kind = 'other'",
            "DELETE FROM desk.alert_outbox",
        ] {
            let mut t = tx::scoped(pool, tenant).await.unwrap();
            assert!(sqlx::query(sql).execute(&mut *t).await.is_err(), "{sql}");
            drop(t);
        }
    }
    // RLS: another tenant sees none.
    let other = second_tenant(&l.owner).await;
    let mut t = tx::scoped_read(&l.api, other.ids.tenant).await.unwrap();
    assert!(alerts::recent(&mut t, None, 10).await.unwrap().is_empty());
    // The column CHECK refuses a kind that is not snake_case.
    let mut t = tx::scoped(&l.worker, tenant).await.unwrap();
    let odd = NewAlert {
        kind: "Not Snake",
        ..alert
    };
    assert!(alerts::append_tx(&mut t, &odd).await.is_err());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_unknown_live_entry_escalates_once_after_its_ttl(owner: PgPool) {
    let l = live(owner).await;
    l.unlocked(&[]).await; // a live entry intent needs an unlocked live access
    let (tenant, account) = (l.t.ids.tenant, l.account());
    let run = l.position("AAPL", 0).await;
    let client = l.stop(run, "AAPL", 5, "submission_unknown").await;
    // Not an entry yet: only a live entry escalates.
    assert_eq!(
        alerts::escalate_unknown_entries(&l.worker, tenant, account, 0)
            .await
            .unwrap(),
        0
    );
    l.sql(&format!(
        "UPDATE desk.order_intent SET kind = 'entry', side = 'buy', order_type = 'limit',
            limit_usd = 189.40, stop_usd = NULL, updated_at = now() - interval '2 minutes'
          WHERE client_order_id = '{client}'"
    ))
    .await;
    // Younger than the TTL: nothing.
    assert_eq!(
        alerts::escalate_unknown_entries(&l.worker, tenant, account, 600)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        alerts::escalate_unknown_entries(&l.worker, tenant, account, 60)
            .await
            .unwrap(),
        1
    );
    // Once only.
    assert_eq!(
        alerts::escalate_unknown_entries(&l.worker, tenant, account, 60)
            .await
            .unwrap(),
        0
    );
    let kind: String = sqlx::query_scalar("SELECT kind FROM desk.alert_outbox")
        .fetch_one(&l.owner)
        .await
        .unwrap();
    assert_eq!(kind, "unknown_submission");
}

// ---------------------------------------------------------------------------------------------
// live_baseline
// ---------------------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn go_live_writes_exactly_one_baseline_and_a_replay_writes_none(owner: PgPool) {
    let l = live(owner).await;
    let (tenant, account) = (l.t.ids.tenant, l.account());
    l.steps_1_to_4().await;
    assert_eq!(l.count("SELECT count(*) FROM desk.live_baseline").await, 0);
    let view = l.unlock(&[("AAPL", 10), ("XYZ", -3)]).await.unwrap();
    assert!(view.unlocked);
    assert_eq!(l.count("SELECT count(*) FROM desk.live_baseline").await, 1);
    let summary = view.baseline.expect("the view carries the baseline");
    assert_eq!(summary.cash, "5000.00");
    assert_eq!(summary.position_count, 2);
    // Stored as decimal strings, never numbers.
    let stored: serde_json::Value = sqlx::query_scalar("SELECT positions FROM desk.live_baseline")
        .fetch_one(&l.owner)
        .await
        .unwrap();
    assert_eq!(
        stored[1],
        serde_json::json!({ "symbol": "XYZ", "qty": "-3" })
    );
    // The same unlock again (an unlocked account) changes nothing and writes none.
    l.unlock(&[("AAPL", 99)]).await.unwrap();
    assert_eq!(l.count("SELECT count(*) FROM desk.live_baseline").await, 1);
    let mut t = tx::scoped_read(&l.api, tenant).await.unwrap();
    let latest = live_baseline::latest(&mut t, account)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(latest.cash, dec!(5000.00));
    assert_eq!(latest.positions[0].qty, dec!(10));
    drop(t);
    // The read path of the live access view shows it too.
    let again = live_access::get_live_access(&l.api, tenant, true, now())
        .await
        .unwrap();
    assert_eq!(again.baseline, Some(summary));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_refused_unlock_writes_no_baseline(owner: PgPool) {
    let l = live(owner).await;
    // Steps missing: the unlock is refused and the transaction leaves nothing behind.
    assert!(l.unlock(&[("AAPL", 1)]).await.is_err());
    assert_eq!(l.count("SELECT count(*) FROM desk.live_baseline").await, 0);
    // A reading that repeats a symbol is refused as a whole.
    l.steps_1_to_4().await;
    assert!(l.unlock(&[("AAPL", 1), ("AAPL", 2)]).await.is_err());
    assert_eq!(l.count("SELECT count(*) FROM desk.live_baseline").await, 0);
    assert!(!l.get_unlocked().await);
}

impl Live {
    async fn get_unlocked(&self) -> bool {
        live_access::get_live_access(&self.api, self.t.ids.tenant, true, now())
            .await
            .unwrap()
            .unlocked
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_baseline_is_append_only_tenant_scoped_and_worker_read_only(owner: PgPool) {
    let l = live(owner).await;
    let tenant = l.t.ids.tenant;
    l.unlocked(&[("AAPL", 10)]).await;
    for sql in [
        "UPDATE desk.live_baseline SET cash = 1",
        "DELETE FROM desk.live_baseline",
    ] {
        let mut t = tx::scoped(&l.api, tenant).await.unwrap();
        assert!(sqlx::query(sql).execute(&mut *t).await.is_err(), "{sql}");
        drop(t);
    }
    // The worker reads it, never writes it.
    let mut t = tx::scoped(&l.worker, tenant).await.unwrap();
    assert!(live_baseline::latest(&mut t, l.account())
        .await
        .unwrap()
        .is_some());
    drop(t);
    let mut t = tx::scoped(&l.worker, tenant).await.unwrap();
    let insert = sqlx::query(
        "INSERT INTO desk.live_baseline (tenant_id, account_id, captured_at, cash)
         VALUES (desk.current_tenant(), $1, now(), 1)",
    )
    .bind(l.account().as_uuid())
    .execute(&mut *t)
    .await;
    assert!(insert.is_err());
    drop(t);
    // RLS: another tenant sees none.
    let other = second_tenant(&l.owner).await;
    let mut t = tx::scoped_read(&l.api, other.ids.tenant).await.unwrap();
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.live_baseline")
        .fetch_one(&mut *t)
        .await
        .unwrap();
    assert_eq!(rows, 0);
}

// ---------------------------------------------------------------------------------------------
// reconcile against the baseline
// ---------------------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_venue_that_moved_from_its_baseline_opens_a_critical_drift_break(owner: PgPool) {
    let l = live(owner).await;
    l.unlocked(&[("AAPL", 10)]).await;
    let intent = l.approved_entry().await;
    let entry = LiveAction::Entry {
        run_source: RunSource::Market,
        automatic: false,
    };
    // As baselined: clean, and only a warning for the holding outside the desk's instruments.
    assert!(l.compare(&venue(&[("AAPL", 10)], &[])).await);
    assert!(l.compare(&venue(&[("AAPL", 10)], &[])).await);
    assert_eq!(l.open_breaks("live_baseline_drift").await, 0);
    assert_eq!(l.open_breaks("foreign_holding").await, 1);
    l.entry().await.unwrap(); // a warning blocks nothing
                              // Someone sold part of it by hand: one reading is a doubt, the second a break.
    l.compare(&venue(&[("AAPL", 4)], &[])).await;
    assert_eq!(l.open_breaks("live_baseline_drift").await, 0);
    l.compare(&venue(&[("AAPL", 4)], &[])).await;
    assert_eq!(l.open_breaks("live_baseline_drift").await, 1);
    assert_eq!(
        l.count("SELECT count(*) FROM desk.reconciliation_break WHERE kind = 'live_baseline_drift' AND severity = 'critical'")
            .await,
        1
    );
    live_disabled(refused(l.entry().await), &message("live_baseline_drift"));
    live_disabled(
        refused(l.send(intent, entry).await),
        &message("live_baseline_drift"),
    );
    l.exit().await.unwrap();
    l.send(IntentId::new_v4(), LiveAction::Exit).await.unwrap();
    // Back to the baseline: it resolves by itself.
    l.compare(&venue(&[("AAPL", 10)], &[])).await;
    assert_eq!(l.open_breaks("live_baseline_drift").await, 0);
    l.entry().await.unwrap();
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_unknown_holding_or_moved_cash_is_drift_and_a_person_can_accept_it(owner: PgPool) {
    let l = live(owner).await;
    l.unlocked(&[]).await;
    let stranger = venue(&[("TSLA", 5)], &[]);
    l.compare(&stranger).await;
    l.compare(&stranger).await;
    assert_eq!(l.open_breaks("live_baseline_drift").await, 1);
    live_disabled(refused(l.entry().await), &message("live_baseline_drift"));
    // A person of the tenant writes it off (a disposition): the same difference never reopens.
    sqlx::query(
        "UPDATE desk.reconciliation_break SET status = 'resolved', disposition = 'accepted',
                resolved_by = $1, resolved_at = clock_timestamp()
          WHERE kind = 'live_baseline_drift' AND status = 'open'",
    )
    .bind(l.user().as_uuid())
    .execute(&l.owner)
    .await
    .unwrap();
    l.compare(&stranger).await;
    l.compare(&stranger).await;
    assert_eq!(l.open_breaks("live_baseline_drift").await, 0);
    l.entry().await.unwrap();
    // Cash moved without an execution booked since GO LIVE (a deposit or a manual trade).
    let mut richer = venue(&[("TSLA", 5)], &[]);
    richer.cash = dec!(9000.00);
    l.compare(&richer).await;
    l.compare(&richer).await;
    assert_eq!(l.open_breaks("live_baseline_drift").await, 1);
    live_disabled(refused(l.entry().await), &message("live_baseline_drift"));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_holding_outside_the_desk_is_a_warning_that_resolves_when_it_is_gone(owner: PgPool) {
    let l = live(owner).await;
    l.unlocked(&[("MSFT", 7)]).await;
    l.compare(&venue(&[("MSFT", 7)], &[])).await;
    assert_eq!(l.open_breaks("foreign_holding").await, 1);
    let severity: String = sqlx::query_scalar(
        "SELECT severity FROM desk.reconciliation_break WHERE kind = 'foreign_holding'",
    )
    .fetch_one(&l.owner)
    .await
    .unwrap();
    assert_eq!(severity, "warning");
    // A warning refuses nothing.
    l.entry().await.unwrap();
    l.exit().await.unwrap();
    l.compare(&venue(&[], &[])).await;
    assert_eq!(l.open_breaks("foreign_holding").await, 0);
}

// ---------------------------------------------------------------------------------------------
// unprotected_position
// ---------------------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_live_position_without_a_resting_stop_opens_a_critical_break_on_the_second_reading(
    owner: PgPool,
) {
    let l = live(owner).await;
    l.unlocked(&[]).await;
    let intent = l.approved_entry().await;
    let entry = LiveAction::Entry {
        run_source: RunSource::Market,
        automatic: false,
    };
    let run = l.position("AAPL", 100).await;
    // The desk's books hold those shares (an instrument the baseline does not list is compared
    // with the books, LS1-1).
    l.sql(&format!(
        "INSERT INTO desk.lot (tenant_id, lot_id, account_id, environment, mandate_id,
           instrument_id, open_execution_id, opened_at, quantity_initial, quantity_open,
           unit_cost_usd)
         VALUES ('{}', gen_random_uuid(), '{}', 'live', '{}', 'AAPL', 'E-1', now(), 100, 100, 100)",
        l.t.ids.tenant,
        l.account(),
        l.t.ids.mandate
    ))
    .await;
    let held = venue(&[("AAPL", 100)], &[]);
    // First reading: a stop is legitimately absent between a fill and its placement.
    l.compare(&held).await;
    assert_eq!(l.open_breaks("unprotected_position").await, 0);
    l.entry().await.unwrap();
    // Second reading: still none at the venue.
    l.compare(&held).await;
    assert_eq!(l.open_breaks("unprotected_position").await, 1);
    assert_eq!(
        l.count("SELECT count(*) FROM desk.reconciliation_break WHERE kind = 'unprotected_position' AND severity = 'critical'")
            .await,
        1
    );
    live_disabled(refused(l.entry().await), &message("unprotected_position"));
    live_disabled(
        refused(l.send(intent, entry).await),
        &message("unprotected_position"),
    );
    // Stops and exits still route.
    l.exit().await.unwrap();
    l.send(IntentId::new_v4(), LiveAction::Exit).await.unwrap();
    // One alert, "unprotected shares".
    let alert_kind: String = sqlx::query_scalar("SELECT kind FROM desk.alert_outbox")
        .fetch_one(&l.owner)
        .await
        .unwrap();
    assert_eq!(alert_kind, alerts::kind::UNPROTECTED_SHARES);
    // A stop the venue lists as open covering all shares resolves it.
    let client = l.stop(run, "AAPL", 100, "acknowledged").await;
    l.compare(&venue(&[("AAPL", 100)], &[client.as_str()]))
        .await;
    assert_eq!(l.open_breaks("unprotected_position").await, 0);
    l.entry().await.unwrap();
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_stop_the_venue_does_not_list_or_covers_too_few_shares_still_counts_as_unprotected(
    owner: PgPool,
) {
    let l = live(owner).await;
    l.unlocked(&[]).await;
    let run = l.position("AAPL", 100).await;
    // The books say acknowledged, the venue does not list it.
    let client = l.stop(run, "AAPL", 100, "acknowledged").await;
    let gone = venue(&[("AAPL", 100)], &[]);
    l.compare(&gone).await;
    l.compare(&gone).await;
    assert_eq!(l.open_breaks("unprotected_position").await, 1);
    // The second reading wrote the unlisted stop off (LS1-3); the venue lists it after all, for
    // fewer shares than held.
    l.sql(&format!(
        "UPDATE desk.order_intent SET leaves_qty = 60, state = 'acknowledged', native_status = NULL
          WHERE client_order_id = '{client}'"
    ))
    .await;
    let partial = venue(&[("AAPL", 100)], &[client.as_str()]);
    l.compare(&partial).await;
    assert_eq!(l.open_breaks("unprotected_position").await, 1);
    // An exit already working for the rest covers the difference.
    let exit = uuid::Uuid::new_v4();
    sqlx::query(
        "INSERT INTO desk.order_intent (tenant_id, account_id, environment, intent_id,
           client_order_id, kind, side, order_type, decision_digest, strategy_digest,
           instrument_id, quantity, fee_cap_usd, expires_at, state, leaves_qty, gateway, run_id)
         VALUES ($1, $2, 'live', $3, $4, 'exit', 'sell', 'market', 'sha256:d', 'sha256:s',
           'AAPL', 40, 1, now() + interval '1 day', 'acknowledged', 40, 'alpaca_live', $5)",
    )
    .bind(l.t.ids.tenant.as_uuid())
    .bind(l.account().as_uuid())
    .bind(exit)
    .bind(format!("desk-{}", exit.simple()))
    .bind(run)
    .execute(&l.owner)
    .await
    .unwrap();
    l.compare(&partial).await;
    assert_eq!(l.open_breaks("unprotected_position").await, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_paper_account_never_gets_the_live_breaks(owner: PgPool) {
    let t = seeded(&owner).await;
    let worker = role_pool(&owner, "desk_worker").await;
    sqlx::query(
        "INSERT INTO desk.position_episode (tenant_id, episode_id, account_id, environment,
           mandate_id, run_id, instrument_id, strategy_version_id, exit_policy, held_qty,
           desired_protective_qty, confirmed_protective_qty, state, opened_at)
         VALUES ($1, gen_random_uuid(), $2, 'paper', $3, gen_random_uuid(), 'AAPL',
           'event-continuation@6', '{}', 50, 50, 0, 'open', now())",
    )
    .bind(t.ids.tenant.as_uuid())
    .bind(t.ids.paper_account.as_uuid())
    .bind(t.ids.mandate.as_uuid())
    .execute(&owner)
    .await
    .unwrap();
    let reading = venue(&[("AAPL", 50)], &[]);
    for _ in 0..3 {
        reconcile::compare_shared_venue(&worker, t.ids.tenant, t.ids.paper_account, &reading)
            .await
            .unwrap();
    }
    let breaks: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM desk.reconciliation_break
          WHERE kind IN ('unprotected_position','live_baseline_drift','foreign_holding')",
    )
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(breaks, 0);
}

// ---------------------------------------------------------------------------------------------
// live_exposure_flag_off
// ---------------------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_flag_off_warning_follows_live_exposure_and_blocks_nothing(owner: PgPool) {
    let l = live(owner).await;
    let (tenant, account) = (l.t.ids.tenant, l.account());
    // Flag off, nothing held: no warning.
    assert!(
        !live_access::note_exposure_flag_off(&l.worker, tenant, account, false)
            .await
            .unwrap()
    );
    l.position("AAPL", 5).await;
    // Flag on with exposure: no warning either.
    assert!(
        !live_access::note_exposure_flag_off(&l.worker, tenant, account, true)
            .await
            .unwrap()
    );
    assert_eq!(l.open_breaks("live_exposure_flag_off").await, 0);
    // Flag off with exposure: one warning, however often it is noted.
    for _ in 0..2 {
        assert!(
            live_access::note_exposure_flag_off(&l.worker, tenant, account, false)
                .await
                .unwrap()
        );
    }
    assert_eq!(l.open_breaks("live_exposure_flag_off").await, 1);
    let severity: String = sqlx::query_scalar(
        "SELECT severity FROM desk.reconciliation_break WHERE kind = 'live_exposure_flag_off'",
    )
    .fetch_one(&l.owner)
    .await
    .unwrap();
    assert_eq!(severity, "warning");
    // The exits-only mode is exactly what it was: exits route, an entry never does.
    l.exit_flag_off().await.unwrap();
    // The flag back on resolves it.
    live_access::note_exposure_flag_off(&l.worker, tenant, account, true)
        .await
        .unwrap();
    assert_eq!(l.open_breaks("live_exposure_flag_off").await, 0);
}

impl Live {
    async fn exit_flag_off(&self) -> Result<(), StorageError> {
        let mut t = tx::scoped(&self.worker, self.t.ids.tenant).await.unwrap();
        let out = live_access::check_exit(&mut t, self.account(), false, now()).await;
        t.rollback().await.unwrap();
        out
    }
}

// ---------------------------------------------------------------------------------------------
// lease remaining, stream lag
// ---------------------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_lease_remaining_is_read_against_the_database_clock_and_fences(owner: PgPool) {
    let l = live(owner).await;
    let (tenant, account) = (l.t.ids.tenant, l.account());
    let env = Environment::Live;
    // No lease at all: fenced (fail closed).
    assert!(matches!(
        lease::remaining(&l.worker, tenant, account, env, 1, "w1").await,
        Err(StorageError::Fenced)
    ));
    let epoch = lease::acquire(&l.worker, tenant, account, env, "w1")
        .await
        .unwrap();
    let left = lease::remaining(&l.worker, tenant, account, env, epoch, "w1")
        .await
        .unwrap();
    assert!(
        left.as_secs() >= 28 && left.as_secs() <= 30,
        "a fresh lease is about 30 s: {left:?}"
    );
    assert!(lease::long_enough(left, std::time::Duration::from_secs(10)));
    assert!(!lease::long_enough(
        left,
        std::time::Duration::from_secs(26)
    ));
    // The wrong epoch or owner is fenced.
    for (e, w) in [(epoch + 1, "w1"), (epoch, "w2")] {
        assert!(matches!(
            lease::remaining(&l.worker, tenant, account, env, e, w).await,
            Err(StorageError::Fenced)
        ));
    }
    // A renew restores it; an expired lease of the right owner has nothing left.
    l.sql("UPDATE desk.account_writer_lease SET lease_expires_at = clock_timestamp() + interval '3 seconds'")
        .await;
    let short = lease::remaining(&l.worker, tenant, account, env, epoch, "w1")
        .await
        .unwrap();
    assert!(short.as_secs() <= 3);
    assert!(!lease::long_enough(
        short,
        std::time::Duration::from_secs(1)
    ));
    lease::renew(&l.worker, tenant, account, env, epoch, "w1")
        .await
        .unwrap();
    assert!(
        lease::remaining(&l.worker, tenant, account, env, epoch, "w1")
            .await
            .unwrap()
            .as_secs()
            >= 28
    );
    l.sql("UPDATE desk.account_writer_lease SET lease_expires_at = clock_timestamp() - interval '1 minute'")
        .await;
    assert_eq!(
        lease::remaining(&l.worker, tenant, account, env, epoch, "w1")
            .await
            .unwrap(),
        std::time::Duration::ZERO
    );
    // A successor with a new epoch fences the old owner.
    let next = lease::acquire(&l.worker, tenant, account, env, "w2")
        .await
        .unwrap();
    assert!(matches!(
        lease::remaining(&l.worker, tenant, account, env, epoch, "w1").await,
        Err(StorageError::Fenced)
    ));
    assert!(
        lease::remaining(&l.worker, tenant, account, env, next, "w2")
            .await
            .is_ok()
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_dead_stream_reports_its_lag_despite_a_fresh_reconcile(owner: PgPool) {
    let l = live(owner).await;
    l.unlocked(&[]).await;
    let (tenant, account) = (l.t.ids.tenant, l.account());
    reconcile::record_stream_event(
        &l.worker,
        tenant,
        account,
        GatewayKind::AlpacaLive,
        reconcile::TRADE_UPDATES_STREAM,
    )
    .await
    .unwrap();
    reconcile::record_broker_read(&l.worker, tenant, account, GatewayKind::AlpacaLive)
        .await
        .unwrap();
    // The stream went quiet five minutes ago; the reconcile keeps reading.
    l.sql("UPDATE desk.broker_cursor SET updated_at = now() - interval '5 minutes' WHERE stream = 'trade_updates'")
        .await;
    reconcile::record_broker_read(&l.worker, tenant, account, GatewayKind::AlpacaLive)
        .await
        .unwrap();
    let mut t = tx::scoped_read(&l.api, tenant).await.unwrap();
    let lags = reconcile::stream_lags(&mut t, account).await.unwrap();
    let by = |name: &str| lags.iter().find(|s| s.stream == name).map(|s| s.lag_ms);
    assert!(by("trade_updates").unwrap() >= 299_000, "{lags:?}");
    assert!(by("reconcile").unwrap() < 60_000, "{lags:?}");
    // The health report's lag is the stream's, not the reconcile's.
    let status = reconcile::worker_status(&mut t).await.unwrap();
    assert!(status.stream_lag_ms.unwrap() >= 299_000, "{status:?}");
    drop(t);
    // The stream speaks again: the lag follows it.
    reconcile::record_stream_event(
        &l.worker,
        tenant,
        account,
        GatewayKind::AlpacaLive,
        reconcile::TRADE_UPDATES_STREAM,
    )
    .await
    .unwrap();
    let mut t = tx::scoped_read(&l.api, tenant).await.unwrap();
    let status = reconcile::worker_status(&mut t).await.unwrap();
    assert!(status.stream_lag_ms.unwrap() < 60_000, "{status:?}");
}

/// Vector cases `live_exposure_flag_off`: an entry is refused as exits-only, an exit routes.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn with_the_flag_off_and_exposure_an_entry_is_refused_exits_only_and_an_exit_routes(
    owner: PgPool,
) {
    let l = live(owner).await;
    l.unlocked(&[]).await;
    let intent = l.approved_entry().await;
    l.position("AAPL", 5).await;
    let send = |action: LiveAction| {
        let worker = l.worker.clone();
        let (tenant, account) = (l.t.ids.tenant, l.account());
        async move {
            live_access::check_send_command(
                &worker,
                tenant,
                account,
                intent,
                false,
                now(),
                action,
                Some(OutgoingCommand {
                    cancel: false,
                    sell: matches!(action, LiveAction::Exit),
                    qty: 1,
                }),
            )
            .await
        }
    };
    let entry = LiveAction::Entry {
        run_source: RunSource::Market,
        automatic: false,
    };
    // An entry labelled as such: the gate's own refusal for a flag that is off (unchanged).
    let e: ApiError = send(entry).await.unwrap_err().into();
    assert_eq!(e.code, ErrorCode::LiveDisabled);
    assert_eq!(
        e.message,
        domain::live::LiveRefusal::OperatorDisabled.message()
    );
    // A buy sent under an exit's label: refused as exits-only (the vector's `exits_only_entry`).
    let buy = live_access::check_send_command(
        &l.worker,
        l.t.ids.tenant,
        l.account(),
        intent,
        false,
        now(),
        LiveAction::Exit,
        Some(OutgoingCommand {
            cancel: false,
            sell: false,
            qty: 1,
        }),
    )
    .await;
    let e: ApiError = buy.unwrap_err().into();
    assert_eq!(e.code, ErrorCode::LiveDisabled);
    assert_eq!(
        e.message,
        domain::live::LiveRefusal::ExitsOnlyEntry.message()
    );
    send(LiveAction::Exit).await.unwrap();
}

/// A relock and a second GO LIVE on a clock that does not move still records a new baseline, the
/// newest of which is the latest GO LIVE.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_second_go_live_on_the_same_clock_is_a_new_newest_baseline(owner: PgPool) {
    let l = live(owner).await;
    l.unlocked(&[("AAPL", 1)]).await;
    live_access::revoke(&l.api, l.t.ids.tenant, l.user(), "again", true, now())
        .await
        .unwrap();
    l.steps_1_to_4_again().await;
    l.unlock(&[("MSFT", 2)]).await.unwrap();
    assert_eq!(l.count("SELECT count(*) FROM desk.live_baseline").await, 2);
    let mut t = tx::scoped_read(&l.api, l.t.ids.tenant).await.unwrap();
    let latest = live_baseline::latest(&mut t, l.account())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(latest.positions[0].symbol, "MSFT");
}

impl Live {
    /// Steps 3 and 4 again after a revoke.
    async fn steps_1_to_4_again(&self) {
        let (tenant, user) = (self.t.ids.tenant, self.user());
        live_access::save_broker(
            &self.api,
            tenant,
            user,
            BrokerInput {
                broker: LiveBroker::Alpaca,
                alias: "Main".into(),
                credential_ref: "vault:alpaca-live".into(),
            },
            true,
            now(),
        )
        .await
        .unwrap();
        live_access::save_limits(&self.api, tenant, user, limits(), true, now())
            .await
            .unwrap();
        live_access::save_authority(
            &self.api,
            tenant,
            user,
            LiveAuthority::Review,
            ExpiryChoice::Session,
            true,
            now(),
        )
        .await
        .unwrap();
    }
}

/// LS2-4: pins an approved live calibration to the run of `intent` (as the superuser), so that
/// the send-time `check_pinned` of a Market entry passes. Returns the calibration id.
async fn pin_approved_calibration(
    owner: &sqlx::PgPool,
    tenant: domain::ids::TenantId,
    user: domain::ids::UserId,
    intent: domain::ids::IntentId,
) -> uuid::Uuid {
    let (run, connection, version, manifest): (uuid::Uuid, uuid::Uuid, String, String) =
        sqlx::query_as(
            "SELECT d.run_id,
                    (SELECT connection_id FROM desk.broker_connection
                      WHERE tenant_id = i.tenant_id ORDER BY connection_id LIMIT 1),
                    d.proposal->>'strategy_version',
                    (SELECT content_digest FROM desk.strategy_version
                      WHERE strategy_version_id = d.proposal->>'strategy_version')
               FROM desk.order_intent i
               JOIN desk.decision d ON d.tenant_id = i.tenant_id AND d.decision_id = i.decision_id
              WHERE i.intent_id = $1",
        )
        .bind(intent.as_uuid())
        .fetch_one(owner)
        .await
        .unwrap();
    let id = uuid::Uuid::new_v4();
    let digest = format!("sha256:{}", id.simple());
    sqlx::query(
        "INSERT INTO desk.calibration (tenant_id, calibration_id, digest, label, connection_id,
           symbol, strategy_version_id, manifest_digest, method_version, params, cost_model, seed,
           feed, universe_size, data_from, data_to, selection_from, selection_to, evaluation_from,
           evaluation_to, data_digest, family_size, signals, unfilled, selection_trades,
           sample_size, trade_sessions, ev_net, lower_bound, es95, stdev, stress_ratio,
           model_support, capacity_ok, lambda, reserved_capital, valid_until)
         VALUES ($1, $2, $3, 'cal-test', $4, 'AAPL', $5, $6, 'calib@2', '{}', '{}', 42, 'iex', 3,
           current_date - 120, current_date, current_date - 120, current_date - 90,
           current_date - 89, current_date, 'sha256:aa', 1, 120, 4, 20, 84, 31, 4.5, 1.2, 18, 9,
           2.5, true, true, 0.1, 2000, timestamptz '2100-01-01')",
    )
    .bind(tenant.as_uuid())
    .bind(id)
    .bind(&digest)
    .bind(connection)
    .bind(&version)
    .bind(&manifest)
    .execute(owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO desk.calibration_event (tenant_id, calibration_id, action, actor_user_id)
         VALUES ($1, $2, 'approve_live', $3)",
    )
    .bind(tenant.as_uuid())
    .bind(id)
    .bind(user.as_uuid())
    .execute(owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO desk.calibration_use (tenant_id, run_id, calibration_id, calibration_digest,
           symbol, strategy_version_id, environment, used_at)
         VALUES ($1, $2, $3, $4, 'AAPL', $5, 'live', now())",
    )
    .bind(tenant.as_uuid())
    .bind(run)
    .bind(id)
    .bind(&digest)
    .bind(&version)
    .execute(owner)
    .await
    .unwrap();
    id
}

/// LS2-4: revokes the calibration (as the superuser): a Market entry that pinned it is refused at
/// its send.
async fn revoke_calibration(
    owner: &sqlx::PgPool,
    tenant: domain::ids::TenantId,
    user: domain::ids::UserId,
    id: uuid::Uuid,
) {
    sqlx::query(
        "INSERT INTO desk.calibration_event (tenant_id, calibration_id, action, actor_user_id)
         VALUES ($1, $2, 'revoke', $3)",
    )
    .bind(tenant.as_uuid())
    .bind(id)
    .bind(user.as_uuid())
    .execute(owner)
    .await
    .unwrap();
}

// ---------------------------------------------------------------------------------------------
// LS2: freshness, send-time calibration, vector row, lease reads
// ---------------------------------------------------------------------------------------------

/// LS2-10: the vector's `live_exposure_flag_off` entry row is the gate's `OperatorDisabled`.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_flag_off_entry_row_is_the_operator_disabled_refusal(owner: PgPool) {
    let row = vector()["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c[0] == "live_exposure_flag_off" && c[1] == "entry")
        .cloned()
        .expect("the row");
    assert_eq!(row[2], "operator_disabled");
    let l = live(owner).await;
    l.unlocked(&[]).await;
    let intent = l.approved_entry().await;
    l.position("AAPL", 5).await;
    let entry = LiveAction::Entry {
        run_source: RunSource::Market,
        automatic: false,
    };
    let refused = live_access::check_send_command(
        &l.worker,
        l.t.ids.tenant,
        l.account(),
        intent,
        false,
        now(),
        entry,
        None,
    )
    .await;
    let e: ApiError = refused.unwrap_err().into();
    assert_eq!(
        e.message,
        domain::live::LiveRefusal::OperatorDisabled.message()
    );
}

/// LS2-2: an entry needs a venue read within the bound; exits never read it.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_entry_needs_a_venue_read_within_the_bound_and_an_exit_does_not(owner: PgPool) {
    let l = live(owner).await;
    l.unlocked(&[]).await;
    let intent = l.approved_entry().await;
    let (tenant, account) = (l.t.ids.tenant, l.account());
    let bound = std::time::Duration::from_secs(60);
    let fresh = |at: DateTime<Utc>| live_access::VenueFreshness {
        now: at,
        max_age: bound,
    };
    let entry = LiveAction::Entry {
        run_source: RunSource::Market,
        automatic: false,
    };
    let send = |action: LiveAction, at: DateTime<Utc>| {
        let worker = l.worker.clone();
        async move {
            live_access::check_send_command_fresh(
                &worker,
                tenant,
                account,
                intent,
                true,
                now(),
                action,
                Some(OutgoingCommand {
                    cancel: false,
                    sell: matches!(action, LiveAction::Exit),
                    qty: 1,
                }),
                Some(fresh(at)),
            )
            .await
        }
    };
    // Never read: an entry is refused, an exit goes.
    live_disabled(
        refused(send(entry, now()).await),
        &message("venue_unreadable"),
    );
    send(LiveAction::Exit, now()).await.unwrap();
    venue_health::record_ok(&l.worker, tenant, account, now())
        .await
        .unwrap();
    send(entry, now() + chrono::Duration::seconds(60))
        .await
        .unwrap();
    // 61 s after the last good read: refused; the exit still goes.
    live_disabled(
        refused(send(entry, now() + chrono::Duration::seconds(61)).await),
        &message("venue_unreadable"),
    );
    send(LiveAction::Exit, now() + chrono::Duration::seconds(61))
        .await
        .unwrap();
    // The unbounded check keeps its old behaviour (a read is not required to be recent).
    live_access::check_send_command(
        &l.worker,
        tenant,
        account,
        intent,
        true,
        now(),
        entry,
        Some(OutgoingCommand {
            cancel: false,
            sell: false,
            qty: 1,
        }),
    )
    .await
    .unwrap();
}

/// LS2-4: a calibration revoked between T1 and send refuses the Market entry at send; an exit
/// never reads it.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_revoked_calibration_refuses_the_market_entry_at_send_and_not_the_exit(owner: PgPool) {
    let l = live(owner).await;
    l.unlocked(&[]).await;
    let intent = l.approved_entry().await;
    let entry = LiveAction::Entry {
        run_source: RunSource::Market,
        automatic: false,
    };
    l.send(intent, entry).await.unwrap();
    let cal: uuid::Uuid = sqlx::query_scalar("SELECT calibration_id FROM desk.calibration_use")
        .fetch_one(&l.owner)
        .await
        .unwrap();
    revoke_calibration(&l.owner, l.t.ids.tenant, l.user(), cal).await;
    let e: ApiError = refused(l.send(intent, entry).await);
    assert_eq!(e.code, ErrorCode::LiveDisabled);
    assert!(e.message.contains("no longer usable"), "{}", e.message);
    l.send(IntentId::new_v4(), LiveAction::Exit).await.unwrap();
    // A fixture entry is not a Market entry: the calibration is not read for it.
}

/// LS2-5 / LS2-3: the live lease reads and the need to be served.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_live_lease_reads_and_the_need_to_be_served(owner: PgPool) {
    let l = live(owner).await;
    let (tenant, account) = (l.t.ids.tenant, l.account());
    assert!(!live_access::needs_service(&l.worker, tenant, account)
        .await
        .unwrap());
    assert!(lease::live_leases(&l.worker, tenant)
        .await
        .unwrap()
        .is_empty());
    let mut t = tx::scoped_read(&l.worker, tenant).await.unwrap();
    assert_eq!(lease::live_expiry(&mut t, account).await.unwrap(), None);
    drop(t);
    l.unlocked(&[]).await;
    assert!(live_access::needs_service(&l.worker, tenant, account)
        .await
        .unwrap());
    lease::acquire(&l.worker, tenant, account, Environment::Live, "w1")
        .await
        .unwrap();
    let leases = lease::live_leases(&l.worker, tenant).await.unwrap();
    assert_eq!(leases.len(), 1);
    assert_eq!(
        (leases[0].owner.as_str(), leases[0].held, leases[0].exposed),
        ("w1", true, false)
    );
    l.position("AAPL", 5).await;
    assert!(lease::live_leases(&l.worker, tenant).await.unwrap()[0].exposed);
    let mut t = tx::scoped_read(&l.worker, tenant).await.unwrap();
    assert!(lease::live_expiry(&mut t, account).await.unwrap().is_some());
}
