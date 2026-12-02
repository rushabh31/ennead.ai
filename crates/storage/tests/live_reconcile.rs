//! LS1: live reconcile (baseline for desk-traded instruments, baseline at a re-unlock with
//! exposure) and stop re-placement for a stop the venue no longer lists. Every handler runs as
//! `desk_api` or `desk_worker`; the owner pool only seeds and inspects. Nothing here contacts
//! Alpaca (live has never been exercised against the real service).
use chrono::{DateTime, Utc};
use domain::live::{ExpiryChoice, LiveAuthority, LiveLimits};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use storage::live_access::{self, BrokerInput, BrokerReading, LiveBroker};
use storage::live_baseline::{self, BaselinePosition};
use storage::reconcile::{self, SharedVenueReading, StopRead, VenueChecks};
use storage::testkit::{role_pool, seeded, SeededTenant};
use storage::tx;
use uuid::Uuid;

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

struct Live {
    owner: PgPool,
    api: PgPool,
    worker: PgPool,
    t: SeededTenant,
    runs: std::sync::atomic::AtomicU32,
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
        runs: std::sync::atomic::AtomicU32::new(0),
    }
}

impl Live {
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

    async fn unlocked(&self, positions: &[(&str, i64)]) {
        self.prepared().await;
        self.go_live(positions).await;
    }

    /// The first four live-access steps.
    async fn prepared(&self) {
        let (tenant, user) = (self.t.ids.tenant, self.t.ids.user);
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
        let (tn, ac, md) = (tenant, self.t.ids.paper_account, self.t.ids.mandate);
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

    /// A revoke while the desk holds shares, then the limits and the authority again (the
    /// connection stays bound: it cannot be rebound with exposure), then GO LIVE once more.
    async fn relock_and_go_live(&self, positions: &[(&str, i64)]) {
        let (tenant, user) = (self.t.ids.tenant, self.t.ids.user);
        live_access::revoke(&self.api, tenant, user, "again", true, now())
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
        self.go_live(positions).await;
    }

    /// GO LIVE against a venue that shows `positions`.
    async fn go_live(&self, positions: &[(&str, i64)]) {
        live_access::unlock(
            &self.api,
            self.t.ids.tenant,
            self.t.ids.user,
            "GO LIVE",
            reading(positions),
            true,
            now(),
        )
        .await
        .unwrap();
    }

    async fn compare(&self, reading: &SharedVenueReading) {
        reconcile::compare_shared_venue(&self.worker, self.t.ids.tenant, self.account(), reading)
            .await
            .unwrap();
    }

    /// A reading with what the worker point-read: `stops` says what the venue answered for each
    /// stop (by client order id) the listing did not show.
    async fn compare_with(&self, reading: &SharedVenueReading, checks: &VenueChecks) {
        reconcile::compare_shared_venue_checked(
            &self.worker,
            self.t.ids.tenant,
            self.account(),
            reading,
            &[],
            &Default::default(),
            checks,
        )
        .await
        .unwrap();
    }

    /// A reading whose listing was complete and whose point read found every stop the listing
    /// lacked gone (not found at the venue).
    async fn compare_gone(&self, reading: &SharedVenueReading) {
        let missing = reconcile::missing_stops(
            &self.worker,
            self.t.ids.tenant,
            self.account(),
            &reading.open_orders,
        )
        .await
        .unwrap();
        let checks = VenueChecks {
            listing_complete: true,
            stops: missing.into_iter().map(|c| (c, StopRead::Gone)).collect(),
        };
        self.compare_with(reading, &checks).await;
    }

    /// Two readings in a row: a doubt, then a break.
    async fn compare_twice(&self, reading: &SharedVenueReading) {
        self.compare(reading).await;
        self.compare(reading).await;
    }

    /// `qty` shares of `symbol` on the desk's live books (an open lot).
    async fn books(&self, symbol: &str, qty: i64) {
        sqlx::query(
            "INSERT INTO desk.lot (tenant_id, lot_id, account_id, environment, mandate_id,
               instrument_id, open_execution_id, opened_at, quantity_initial, quantity_open,
               unit_cost_usd)
             VALUES ($1, gen_random_uuid(), $2, 'live', $3, $4, $5, now(), $6, $6, 100)",
        )
        .bind(self.t.ids.tenant.as_uuid())
        .bind(self.account().as_uuid())
        .bind(self.t.ids.mandate.as_uuid())
        .bind(symbol)
        .bind(format!("E-{}", Uuid::new_v4()))
        .bind(qty)
        .execute(&self.owner)
        .await
        .unwrap();
    }

    /// An open live position (episode) of `held` shares under a real run row.
    async fn position(&self, symbol: &str, held: i64) -> Uuid {
        let run = Uuid::new_v4();
        let (tn, ac, md) = (self.t.ids.tenant, self.account(), self.t.ids.mandate);
        self.sql(&format!(
            "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
               mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
               idempotency_key, request_hash, created_at)
             VALUES ('{tn}', '{run}', 'R-{}', '{ac}', 'live', '{md}', 1, 'full_team',
               'earnings-session', 'test', 'Researching', '[]', 'k-{run}', 'h', now())",
            4000 + self.runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ))
        .await;
        sqlx::query(
            "INSERT INTO desk.position_episode (tenant_id, episode_id, account_id, environment,
               mandate_id, run_id, instrument_id, strategy_version_id, exit_policy, held_qty,
               desired_protective_qty, confirmed_protective_qty, state, opened_at)
             VALUES ($1, gen_random_uuid(), $2, 'live', $3, $4, $5,
               'event-continuation@6', '{}', $6, $6, $6, 'open', now())",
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

    /// A live protective stop of the run in `state`; returns `(intent, client order id)`.
    async fn stop(&self, run: Uuid, symbol: &str, qty: i64, state: &str) -> (Uuid, String) {
        let intent = Uuid::new_v4();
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
        (intent, client)
    }

    async fn state_of(&self, intent: Uuid) -> (String, Option<String>) {
        sqlx::query_as("SELECT state, native_status FROM desk.order_intent WHERE intent_id = $1")
            .bind(intent)
            .fetch_one(&self.owner)
            .await
            .unwrap()
    }

    async fn baseline_positions(&self) -> Vec<(String, Decimal)> {
        let mut t = tx::scoped(&self.api, self.t.ids.tenant).await.unwrap();
        let latest = live_baseline::latest(&mut t, self.account())
            .await
            .unwrap()
            .expect("a baseline");
        t.rollback().await.unwrap();
        latest
            .positions
            .into_iter()
            .map(|p| (p.symbol, p.qty))
            .collect()
    }
}

// ---------------------------------------------------------------------------------------------
// LS1-1: a desk-traded instrument the baseline does not list
// ---------------------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_venue_above_the_books_for_an_instrument_missing_from_the_baseline_is_drift(
    owner: PgPool,
) {
    let l = live(owner).await;
    l.unlocked(&[]).await; // GO LIVE with no AAPL
    l.books("AAPL", 5).await;
    // The very first reading already shows 7 against 5 booked: a doubt, then a break.
    let seven = venue(&[("AAPL", 7)], &[]);
    l.compare(&seven).await;
    assert_eq!(l.open_breaks("live_baseline_drift").await, 0);
    l.compare(&seven).await;
    assert_eq!(l.open_breaks("live_baseline_drift").await, 1);
    // The generic comparison absorbed the difference into its own first-sight offset: it is
    // the live comparison that holds the line.
    assert_eq!(l.open_breaks("position_mismatch").await, 0);
    // Back to the books: it resolves by itself.
    l.compare(&venue(&[("AAPL", 5)], &[])).await;
    assert_eq!(l.open_breaks("live_baseline_drift").await, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_venue_below_the_books_for_an_instrument_missing_from_the_baseline_is_drift(
    owner: PgPool,
) {
    let l = live(owner).await;
    l.unlocked(&[]).await;
    l.books("AAPL", 5).await;
    l.compare_twice(&venue(&[("AAPL", 5)], &[])).await;
    assert_eq!(l.open_breaks("live_baseline_drift").await, 0);
    l.compare_twice(&venue(&[("AAPL", 3)], &[])).await;
    assert_eq!(l.open_breaks("live_baseline_drift").await, 1);
    l.compare(&venue(&[("AAPL", 5)], &[])).await;
    assert_eq!(l.open_breaks("live_baseline_drift").await, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_flat_desk_instrument_missing_from_the_baseline_is_clean_at_zero(owner: PgPool) {
    let l = live(owner).await;
    l.unlocked(&[]).await;
    let run = l.position("AAPL", 0).await;
    let _ = run;
    l.compare_twice(&venue(&[], &[])).await;
    assert_eq!(l.open_breaks("live_baseline_drift").await, 0);
}

// ---------------------------------------------------------------------------------------------
// LS1-2: a re-unlock with an open desk position
// ---------------------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_re_unlock_with_an_open_desk_position_does_not_count_the_books_twice(owner: PgPool) {
    let l = live(owner).await;
    // The desk holds 5 AAPL when GO LIVE is typed; the venue shows those 5 and 3 MSFT of the
    // user's own.
    l.unlocked(&[]).await;
    l.books("AAPL", 5).await;
    l.relock_and_go_live(&[("AAPL", 5), ("MSFT", 3)]).await;
    let stored = l.baseline_positions().await;
    assert_eq!(stored, vec![("MSFT".to_owned(), dec!(3))]);
    // Exactly as unlocked: no drift, however long it is read.
    let same = venue(&[("AAPL", 5), ("MSFT", 3)], &[]);
    l.compare_twice(&same).await;
    l.compare_twice(&same).await;
    assert_eq!(l.open_breaks("live_baseline_drift").await, 0);
    // The venue moving off the books is still caught.
    l.compare_twice(&venue(&[("AAPL", 6), ("MSFT", 3)], &[]))
        .await;
    assert_eq!(l.open_breaks("live_baseline_drift").await, 1);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_user_holding_of_the_same_symbol_stays_in_the_baseline_net_of_the_books(owner: PgPool) {
    let l = live(owner).await;
    l.unlocked(&[]).await;
    l.books("AAPL", 5).await;
    l.relock_and_go_live(&[("AAPL", 15)]).await; // 5 are the desk's, 10 the user's
    assert_eq!(
        l.baseline_positions().await,
        vec![("AAPL".to_owned(), dec!(10))]
    );
    l.compare_twice(&venue(&[("AAPL", 15)], &[])).await;
    assert_eq!(l.open_breaks("live_baseline_drift").await, 0);
    l.compare_twice(&venue(&[("AAPL", 12)], &[])).await;
    assert_eq!(l.open_breaks("live_baseline_drift").await, 1);
}

// ---------------------------------------------------------------------------------------------
// LS1-3: a stop the venue no longer lists is written off and re-placed
// ---------------------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_lost_stop_is_written_off_on_the_second_reading_and_the_break_stays_open(owner: PgPool) {
    let l = live(owner).await;
    l.unlocked(&[]).await;
    let run = l.position("AAPL", 100).await;
    let (intent, client) = l.stop(run, "AAPL", 100, "acknowledged").await;
    let gone = venue(&[("AAPL", 100)], &[]);
    // First reading: nothing yet (a stop can be between acknowledgement and the venue's list).
    l.compare_gone(&gone).await;
    assert_eq!(l.state_of(intent).await.0, "acknowledged");
    assert_eq!(l.open_breaks("unprotected_position").await, 0);
    // Second reading: the break opens and the stop is written off, so protection is placed anew.
    l.compare_gone(&gone).await;
    assert_eq!(l.open_breaks("unprotected_position").await, 1);
    assert_eq!(
        l.state_of(intent).await,
        ("canceled".to_owned(), Some("lost_at_venue".to_owned()))
    );
    assert_eq!(
        l.count(&format!(
            "SELECT confirmed_protective_qty FROM desk.position_episode WHERE run_id = '{run}'"
        ))
        .await,
        0
    );
    // Recorded in the trace, append-only.
    assert_eq!(
        l.count(&format!(
            "SELECT count(*) FROM desk.trace_event WHERE run_id = '{run}'
               AND event_type = 'protection.updated' AND producer_key = 'protection.lost:{intent}'"
        ))
        .await,
        1
    );
    // Further readings do not write it off again, and the break stays open until covered.
    l.compare_gone(&gone).await;
    assert_eq!(l.open_breaks("unprotected_position").await, 1);
    assert_eq!(
        l.count("SELECT count(*) FROM desk.order_intent WHERE native_status = 'lost_at_venue'")
            .await,
        1
    );
    // The supervisor's fresh stop, listed by the venue for all shares, ends the break.
    let (_, fresh) = l.stop(run, "AAPL", 100, "acknowledged").await;
    assert_ne!(fresh, client);
    l.compare(&venue(&[("AAPL", 100)], &[fresh.as_str()])).await;
    assert_eq!(l.open_breaks("unprotected_position").await, 0);
}

// ---------------------------------------------------------------------------------------------
// R4-B: a stop is written off only when the venue itself says it is gone, twice in a row
// ---------------------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_stop_the_listing_lacks_is_never_written_off_without_a_point_read(owner: PgPool) {
    let l = live(owner).await;
    l.unlocked(&[]).await;
    let run = l.position("AAPL", 100).await;
    let (intent, _) = l.stop(run, "AAPL", 100, "acknowledged").await;
    // The plain listing comparison, any number of times: no point read, no write-off.
    let gone = venue(&[("AAPL", 100)], &[]);
    for _ in 0..4 {
        l.compare(&gone).await;
    }
    assert_eq!(l.open_breaks("unprotected_position").await, 1);
    assert_eq!(l.state_of(intent).await.0, "acknowledged");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_stop_omitted_once_is_not_written_off(owner: PgPool) {
    let l = live(owner).await;
    l.unlocked(&[]).await;
    let run = l.position("AAPL", 100).await;
    let (intent, client) = l.stop(run, "AAPL", 100, "acknowledged").await;
    let gone = venue(&[("AAPL", 100)], &[]);
    // Gone on one reading, then the venue lists it again, then gone once more: never twice in a
    // row, so never written off.
    l.compare_gone(&gone).await;
    l.compare(&venue(&[("AAPL", 100)], &[client.as_str()]))
        .await;
    l.compare_gone(&gone).await;
    l.compare(&venue(&[("AAPL", 100)], &[client.as_str()]))
        .await;
    l.compare_gone(&gone).await;
    assert_eq!(l.state_of(intent).await.0, "acknowledged");
    // The point read lost on the second reading (no entry for the stop) resets the count too.
    let blind = VenueChecks {
        listing_complete: true,
        stops: Default::default(),
    };
    l.compare_with(&gone, &blind).await;
    l.compare_gone(&gone).await;
    assert_eq!(l.state_of(intent).await.0, "acknowledged");
    // Twice in a row it is.
    l.compare_gone(&gone).await;
    assert_eq!(l.state_of(intent).await.0, "canceled");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_stop_the_point_read_still_finds_working_is_never_written_off(owner: PgPool) {
    let l = live(owner).await;
    l.unlocked(&[]).await;
    let run = l.position("AAPL", 100).await;
    let (intent, client) = l.stop(run, "AAPL", 100, "acknowledged").await;
    let gone = venue(&[("AAPL", 100)], &[]);
    let working = VenueChecks {
        listing_complete: true,
        stops: [(client, StopRead::Working)].into(),
    };
    for _ in 0..5 {
        l.compare_with(&gone, &working).await;
    }
    assert_eq!(l.state_of(intent).await.0, "acknowledged");
    assert_eq!(
        l.count("SELECT count(*) FROM desk.order_intent WHERE native_status = 'lost_at_venue'")
            .await,
        0
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_listing_that_left_an_order_out_never_writes_a_stop_off(owner: PgPool) {
    let l = live(owner).await;
    l.unlocked(&[]).await;
    let run = l.position("AAPL", 100).await;
    let (intent, client) = l.stop(run, "AAPL", 100, "acknowledged").await;
    let gone = venue(&[("AAPL", 100)], &[]);
    // The point read says gone, but the listing was not complete (a schema-drift omission).
    let drifted = VenueChecks {
        listing_complete: false,
        stops: [(client, StopRead::Gone)].into(),
    };
    for _ in 0..4 {
        l.compare_with(&gone, &drifted).await;
    }
    assert_eq!(l.state_of(intent).await.0, "acknowledged");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_stop_the_venue_lists_is_never_written_off(owner: PgPool) {
    let l = live(owner).await;
    l.unlocked(&[]).await;
    let run = l.position("AAPL", 100).await;
    // Covers only 60 of 100 shares, but the venue lists it: partly covered, not lost.
    let (intent, client) = l.stop(run, "AAPL", 60, "acknowledged").await;
    l.compare_twice(&venue(&[("AAPL", 100)], &[client.as_str()]))
        .await;
    assert_eq!(l.open_breaks("unprotected_position").await, 1);
    assert_eq!(l.state_of(intent).await.0, "acknowledged");
    // A stop that is still going out (ready) or being replaced is not written off either.
    let (ready, _) = l.stop(run, "AAPL", 40, "ready").await;
    let (replacing, _) = l.stop(run, "AAPL", 40, "replace_pending").await;
    l.compare(&venue(&[("AAPL", 100)], &[client.as_str()]))
        .await;
    assert_eq!(l.state_of(ready).await.0, "ready");
    assert_eq!(l.state_of(replacing).await.0, "replace_pending");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_rearm_is_capped_and_a_refused_replacement_writes_one_alert(owner: PgPool) {
    let l = live(owner).await;
    l.unlocked(&[]).await;
    let run = l.position("AAPL", 100).await;
    let gone = venue(&[("AAPL", 100)], &[]);
    // The venue keeps losing the stops the desk places: three are written off, the fourth is not.
    let mut intents = Vec::new();
    for _ in 0..4 {
        intents.push(l.stop(run, "AAPL", 100, "acknowledged").await.0);
        l.compare_gone(&gone).await;
        l.compare_gone(&gone).await;
    }
    let mut states = Vec::new();
    for i in &intents {
        states.push(l.state_of(*i).await.0);
    }
    assert_eq!(states, ["canceled", "canceled", "canceled", "acknowledged"]);
    assert_eq!(l.open_breaks("unprotected_position").await, 1);
    let alerts: i64 = l
        .count(&format!(
            "SELECT count(*) FROM desk.alert_outbox WHERE kind = '{}'",
            reconcile::REARM_REFUSED_ALERT
        ))
        .await;
    assert_eq!(alerts, 1, "one alert for an exhausted budget");
    // A replacement the venue refused for want of shares (it still holds the old stop): one
    // alert, never a loop.
    let (refused, _) = l.stop(run, "AAPL", 100, "rejected").await;
    l.sql(&format!(
        "UPDATE desk.order_intent SET native_status = 'insufficient_qty' WHERE intent_id = '{refused}'"
    ))
    .await;
    l.compare_gone(&gone).await;
    l.compare_gone(&gone).await;
    let alerts: i64 = l
        .count(&format!(
            "SELECT count(*) FROM desk.alert_outbox WHERE kind = '{}'",
            reconcile::REARM_REFUSED_ALERT
        ))
        .await;
    assert_eq!(alerts, 2);
    assert_eq!(l.open_breaks("unprotected_position").await, 1);
}

/// The other half of LS1-3: once the lost stop is written off, the supervisor's own protect path
/// (unchanged) places a fresh stop for every held share, and nothing in the way refuses it.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn after_the_write_off_the_supervisor_places_a_fresh_stop_for_the_full_quantity(
    owner: PgPool,
) {
    let l = live(owner).await;
    l.unlocked(&[]).await;
    let run = l.position("AAPL", 100).await;
    l.sql(&format!(
        "UPDATE desk.position_episode SET exit_policy = '{}' WHERE run_id = '{run}';
         INSERT INTO desk.run_clock (tenant_id, run_id, clock_kind, session_start, bar, pace_mode)
           VALUES ('{}', '{run}', 'simulated', '2026-11-20T15:00:00Z', 0, 'instant');",
        serde_json::json!({
            "protective_stop": {"trigger": "180.00", "order_type": "stop", "native_required": true},
            "scale_out": {"trigger_close_gte": "9999.00", "quantity": 1},
            "trailing_exit": {"after_scale_out": true, "trigger_close_lte": "0.01"},
            "review_after_entry_bars": 999,
            "time_stop_bar": 999
        }),
        l.t.ids.tenant
    ))
    .await;
    // The run's filled entry (the stop is a child of it) and the stop the venue lost.
    let entry = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO desk.order_intent (tenant_id, account_id, environment, intent_id,
           client_order_id, kind, side, order_type, decision_digest, strategy_digest,
           instrument_id, quantity, limit_usd, fee_cap_usd, expires_at, state, leaves_qty,
           filled_qty, gateway, run_id)
         VALUES ($1, $2, 'live', $3, $4, 'entry', 'buy', 'limit', 'sha256:d', 'sha256:s',
           'AAPL', 100, 190.00, 1, now() + interval '1 day', 'filled', 0, 100, 'alpaca_live', $5)",
    )
    .bind(l.t.ids.tenant.as_uuid())
    .bind(l.account().as_uuid())
    .bind(entry)
    .bind(format!("desk-{}", entry.simple()))
    .bind(run)
    .execute(&l.owner)
    .await
    .unwrap();
    let (lost, _) = l.stop(run, "AAPL", 100, "acknowledged").await;
    let gone = venue(&[("AAPL", 100)], &[]);
    l.compare_gone(&gone).await;
    l.compare_gone(&gone).await;
    assert_eq!(l.state_of(lost).await.0, "canceled");
    let queued = storage::positions::supervise_wall(
        &l.worker,
        l.t.ids.tenant,
        domain::ids::RunId::from_uuid(run),
        None,
        now(),
    )
    .await
    .unwrap();
    assert_eq!(queued, 1, "one new protective command");
    let fresh: Vec<(String, i64)> = sqlx::query_as(
        "SELECT state, quantity FROM desk.order_intent
          WHERE run_id = $1 AND kind = 'protective' AND intent_id <> $2",
    )
    .bind(run)
    .bind(lost)
    .fetch_all(&l.owner)
    .await
    .unwrap();
    assert_eq!(fresh, vec![("ready".to_owned(), 100)]);
    // The break stays open until a reading shows the position covered.
    assert_eq!(l.open_breaks("unprotected_position").await, 1);
}
