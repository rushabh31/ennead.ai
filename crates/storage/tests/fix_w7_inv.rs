//! Round-4 invariants review, W7-INV: the supervisor changes that reach the simulator stay a
//! function of stored rows and simulated time (M2), the age of uncovered shares runs from the
//! earliest uncovered buy on a real venue (m3), another run's working buy is matched on the venue
//! symbol and its cancel is traced on that run (m5), and a real-venue run is never supervised
//! without the caller's wall clock (m7).
#[path = "b1/support.rs"]
mod support;

use brokers::{BrokerFill, CommandOutcome};
use chrono::{DateTime, Duration, Utc};
use execution::Side;
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use storage::dispatch::ClaimedIntent;
use storage::positions;
use storage::StorageError;
use support::*;

async fn writer(w: &World) -> i64 {
    storage::lease::acquire(&w.pool, w.tenant(), w.account(), World::ENV, "w1")
        .await
        .expect("lease")
}

async fn claim(w: &World, epoch: i64) -> Option<ClaimedIntent> {
    storage::dispatch::claim_next(&w.pool, w.tenant(), w.account(), "w1", epoch)
        .await
        .expect("claim")
}

async fn record(w: &World, c: &ClaimedIntent, o: CommandOutcome) {
    storage::dispatch::record_outcome(&w.pool, w.tenant(), c, &o)
        .await
        .expect("record")
}

fn accepted(id: &str) -> CommandOutcome {
    CommandOutcome::Accepted {
        broker_order_id: id.into(),
        native_status: "new".into(),
        response_digest: "sha256:r".into(),
    }
}

/// Books a fill of `qty` at venue time `at` (bar 12 of the session for the tape).
async fn fill(w: &World, client: &str, id: &str, side: Side, qty: i64, at: DateTime<Utc>) {
    let fill = BrokerFill {
        execution_id: id.into(),
        client_order_id: Some(client.into()),
        side,
        qty,
        price: dec("50.00"),
        fee: dec("0.10"),
        venue_time: at,
        raw_digest: "sha256:raw".into(),
        symbol: None,
    };
    storage::booking::book_execution(&w.pool, w.tenant(), w.account(), World::ENV, &fill, None)
        .await
        .expect("book");
}

async fn real_venue(w: &World) {
    sqlx::query("UPDATE desk.order_intent SET gateway = 'alpaca_paper'")
        .execute(&w.owner)
        .await
        .expect("gateway");
}

/// An approved entry for 40, claimed and acknowledged by the venue.
async fn working_entry(w: &World) -> (Run, Entry, i64) {
    let epoch = writer(w).await;
    let run = w.run(2001, 11, "approved").await;
    let entry = w.entry(&run).await;
    let c = claim(w, epoch).await.expect("entry claim");
    record(w, &c, accepted("ENTRY-1")).await;
    (run, entry, epoch)
}

fn uncovered(breaks: &[(String, String)]) -> bool {
    breaks.iter().any(|(kind, _)| kind == "uncovered_quantity")
}

const ENTRY_STATE: &str = "SELECT state FROM desk.order_intent WHERE kind = 'entry'";

mod m3_uncovered_age {
    use super::*;

    /// An entry that fills in a trickle, one fill every 20 s: the latest fill is never 30 s old,
    /// the first one is. The shares are paged and the entry's remainder is cancelled.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_trickling_entry_is_aged_from_its_first_uncovered_fill(owner: PgPool) {
        let w = world(owner).await;
        let (run, entry, epoch) = working_entry(&w).await;
        real_venue(&w).await;
        let t0 = at(12);
        for (n, id) in ["E1", "E2", "E3"].into_iter().enumerate() {
            let when = t0 + Duration::seconds(20 * n as i64);
            fill(&w, &entry.client, id, Side::Buy, 10, when).await;
        }
        // 45 s after the first fill, 5 s after the latest.
        let wall = t0 + Duration::seconds(45);
        positions::supervise_fenced_at(&w.pool, w.tenant(), run.id, None, epoch, wall)
            .await
            .expect("supervise");
        assert!(
            uncovered(&w.open_breaks().await),
            "30 shares have been without a stop for 45 s: {:?}",
            w.open_breaks().await
        );
        assert_eq!(
            w.text(ENTRY_STATE).await,
            "cancel_pending",
            "the remainder of the entry is cancelled so that the stop can rest"
        );
    }

    /// Shares a venue stop covers are not counted: the age starts at the first fill after
    /// coverage was last complete, not at the first fill of the position.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn covered_shares_do_not_age_the_new_ones(owner: PgPool) {
        let w = world(owner).await;
        let (run, entry, epoch) = working_entry(&w).await;
        real_venue(&w).await;
        fill(&w, &entry.client, "E1", Side::Buy, 10, at(12)).await;
        // The venue works a stop for the first 10.
        sqlx::query("UPDATE desk.position_episode SET confirmed_protective_qty = 10")
            .execute(&w.owner)
            .await
            .unwrap();
        // Ten minutes later two more fills, 20 s apart.
        let t1 = at(22);
        fill(&w, &entry.client, "E2", Side::Buy, 5, t1).await;
        fill(
            &w,
            &entry.client,
            "E3",
            Side::Buy,
            5,
            t1 + Duration::seconds(20),
        )
        .await;
        let at_secs = |secs: i64| {
            positions::supervise_fenced_at(
                &w.pool,
                w.tenant(),
                run.id,
                None,
                epoch,
                t1 + Duration::seconds(secs),
            )
        };
        at_secs(25).await.expect("supervise");
        assert!(
            !uncovered(&w.open_breaks().await),
            "the uncovered shares are 25 s old; the covered ones do not count: {:?}",
            w.open_breaks().await
        );
        at_secs(35).await.expect("supervise");
        assert!(uncovered(&w.open_breaks().await), "35 s: paged");
    }
}

mod m7_wall_clock {
    use super::*;

    /// A run on a real venue is refused by the entry points that carry no wall clock; storage
    /// never reads one itself. The walled entry points supervise it.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_real_venue_run_needs_the_callers_wall_clock(owner: PgPool) {
        let w = world(owner).await;
        let (run, entry, epoch) = working_entry(&w).await;
        fill(&w, &entry.client, "E1", Side::Buy, 40, at(12)).await;
        // On the simulator both run on the run's own clock.
        positions::supervise(&w.pool, w.tenant(), run.id, None)
            .await
            .expect("simulator");
        real_venue(&w).await;
        let refused = |r: Result<usize, StorageError>| match r {
            Err(StorageError::Conflict(message)) => {
                assert!(message.contains("wall clock"), "{message}")
            }
            other => panic!("expected a conflict, got {other:?}"),
        };
        refused(positions::supervise(&w.pool, w.tenant(), run.id, None).await);
        refused(positions::supervise_fenced(&w.pool, w.tenant(), run.id, None, epoch).await);
        let wall = at(12) + Duration::seconds(5);
        positions::supervise_at(&w.pool, w.tenant(), run.id, None, wall)
            .await
            .expect("supervise_at");
        positions::supervise_fenced_at(&w.pool, w.tenant(), run.id, None, epoch, wall)
            .await
            .expect("supervise_fenced_at");
    }
}

mod m5_other_runs_buy {
    use super::*;

    const STOP_STATE: &str = "SELECT state FROM desk.order_intent WHERE kind = 'protective'";

    /// Run A holds 40 `SYN:KITE` (its entry is filled) and its stop is queued, not sent.
    async fn holding(w: &World) -> (Run, i64) {
        let (run, entry, epoch) = working_entry(w).await;
        fill(w, &entry.client, "E1", Side::Buy, 40, at(12)).await;
        positions::supervise(&w.pool, w.tenant(), run.id, None)
            .await
            .expect("supervise");
        assert_eq!(w.text(STOP_STATE).await, "ready");
        (run, epoch)
    }

    /// Another run's buy for `instrument` that the venue works.
    async fn other_buy(w: &World, instrument: &str) -> (Run, uuid::Uuid) {
        let other = w.run(2002, 11, "approved").await;
        let id = uuid::Uuid::new_v4();
        sqlx::query(
            "INSERT INTO desk.order_intent
               (tenant_id, account_id, environment, intent_id, client_order_id, kind, side,
                order_type, mandate_id, run_id, decision_id, decision_digest, strategy_digest,
                instrument_id, quantity, limit_usd, fee_cap_usd, expires_at, state, leaves_qty,
                broker_order_id, gateway)
             SELECT tenant_id, account_id, environment, $1, 'desk-other-buy', 'entry', 'buy',
                    'limit', mandate_id, $2, $3, decision_digest, strategy_digest, $4, 10, 50.05,
                    1.00, expires_at, 'acknowledged', 10, 'ENTRY-2', gateway
               FROM desk.order_intent WHERE kind = 'entry'",
        )
        .bind(id)
        .bind(other.id.as_uuid())
        .bind(other.decision)
        .bind(instrument)
        .execute(&w.owner)
        .await
        .expect("other buy");
        sqlx::query(
            "INSERT INTO desk.dispatch_attempt
               (tenant_id, account_id, environment, intent_id, event_type, attempt_no,
                worker_id, writer_epoch, client_order_id, outcome, native_status)
             SELECT tenant_id, account_id, environment, intent_id, 'entry.ready', 1,
                    'w1', 1, client_order_id, 'accepted', 'new'
               FROM desk.order_intent WHERE intent_id = $1",
        )
        .bind(id)
        .execute(&w.owner)
        .await
        .expect("attempt");
        (other, id)
    }

    /// The connection sends `SYN:KITE` to the venue as `SLB`.
    async fn map_kite_to_slb(w: &World) {
        let mapped = sqlx::query(
            "UPDATE desk.broker_connection
                SET config = '{\"symbol_map\": {\"SYN:KITE\": \"SLB\"}}'::jsonb
              WHERE account_id = $1 AND environment = 'paper' AND broker = 'alpaca'",
        )
        .bind(w.account().as_uuid())
        .execute(&w.owner)
        .await
        .expect("connection")
        .rows_affected();
        assert!(mapped >= 1, "the seed has an Alpaca paper connection");
    }

    const WHY: &str = "SELECT count(*) FROM desk.trace_event
          WHERE event_type = 'order.cancel_requested' AND producer = 'account.supervisor'
            AND payload->>'reason' = 'other_run_sell'";

    /// `SYN:KITE` is sent as `SLB`: a plain `SLB` buy of another run works on the same venue
    /// symbol. The stop waits for it, the supervisor cancels it, and that run's trace says why.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_mapped_instrument_meets_a_plain_buy_on_its_venue_symbol(owner: PgPool) {
        let w = world(owner).await;
        let (run, epoch) = holding(&w).await;
        let (other, buy) = other_buy(&w, "SLB").await;
        map_kite_to_slb(&w).await;
        real_venue(&w).await;
        assert!(
            claim(&w, epoch).await.is_none(),
            "the stop waits: SLB is the venue symbol of SYN:KITE"
        );
        // The 40 shares have had no venue stop for a minute: the other run's buy is cancelled.
        let wall = at(12) + Duration::seconds(60);
        for _ in 0..2 {
            positions::supervise_fenced_at(&w.pool, w.tenant(), run.id, None, epoch, wall)
                .await
                .expect("supervise");
        }
        let state: String =
            sqlx::query_scalar("SELECT state FROM desk.order_intent WHERE intent_id = $1")
                .bind(buy)
                .fetch_one(&w.owner)
                .await
                .unwrap();
        assert_eq!(state, "cancel_pending");
        // One event, on the run that owns the cancelled entry, naming the selling run.
        assert_eq!(w.count(WHY).await, 1);
        let (traced, seller, tape): (uuid::Uuid, String, bool) = sqlx::query_as(
            "SELECT run_id, payload->>'selling_run_id', tape FROM desk.trace_event
              WHERE event_type = 'order.cancel_requested' AND producer = 'account.supervisor'",
        )
        .fetch_one(&w.owner)
        .await
        .unwrap();
        assert_eq!(traced, other.id.as_uuid());
        assert_eq!(seller, run.id.to_string());
        assert!(!tape, "no tape row: the stored tape kinds stay the seven");
    }

    /// Two instruments that only share a ticker suffix are different venue symbols once the map
    /// sends one of them elsewhere: nothing waits and nothing is cancelled.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_shared_suffix_is_not_the_same_venue_symbol(owner: PgPool) {
        let w = world(owner).await;
        let (run, epoch) = holding(&w).await;
        let (_, buy) = other_buy(&w, "XNAS:KITE").await;
        map_kite_to_slb(&w).await;
        real_venue(&w).await;
        let wall = at(12) + Duration::seconds(60);
        positions::supervise_fenced_at(&w.pool, w.tenant(), run.id, None, epoch, wall)
            .await
            .expect("supervise");
        let state: String =
            sqlx::query_scalar("SELECT state FROM desk.order_intent WHERE intent_id = $1")
                .bind(buy)
                .fetch_one(&w.owner)
                .await
                .unwrap();
        assert_eq!(state, "acknowledged", "KITE is not SLB");
        assert_eq!(w.count(WHY).await, 0);
        let stop = claim(&w, epoch).await.expect("the stop is not held back");
        assert_eq!(stop.event_type, "protective.ready");
    }

    /// Without a map both are the bare ticker, as before.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn without_a_map_the_bare_ticker_is_the_venue_symbol(owner: PgPool) {
        let w = world(owner).await;
        let (_, epoch) = holding(&w).await;
        other_buy(&w, "KITE").await;
        real_venue(&w).await;
        assert!(claim(&w, epoch).await.is_none(), "the stop must wait");
    }
}

mod m2_simulator {
    use super::*;

    async fn refused_attempts(w: &World, statuses: &[&str]) {
        for (n, status) in statuses.iter().enumerate() {
            sqlx::query(
                "INSERT INTO desk.dispatch_attempt
                   (tenant_id, account_id, environment, intent_id, event_type, attempt_no,
                    worker_id, writer_epoch, client_order_id, outcome, native_status)
                 SELECT tenant_id, account_id, environment, intent_id, 'protective.ready', $1,
                        'w1', 1, client_order_id, 'rejected', $2
                   FROM desk.order_intent WHERE kind = 'protective'",
            )
            .bind(10 + n as i32)
            .bind(status)
            .execute(&w.owner)
            .await
            .expect("attempt");
        }
        sqlx::query(
            "UPDATE desk.order_intent SET state = 'rejected', leaves_qty = 0
              WHERE kind = 'protective'",
        )
        .execute(&w.owner)
        .await
        .unwrap();
    }

    /// On the simulator the refusal budget of a run's stop is a plain count of stored refusals:
    /// it is not restarted by a later buy fill, because "later" would compare the database's
    /// wall-clock stamps of the attempt and of the fill. (On a real venue it is restarted:
    /// `fix_pos::wash::real_refusals_still_stop_the_retries_until_new_shares_arrive`.)
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_refusal_budget_is_a_count_and_never_reads_the_wall_clock(owner: PgPool) {
        let w = world(owner).await;
        let (run, entry, _) = working_entry(&w).await;
        fill(&w, &entry.client, "E1", Side::Buy, 10, at(12)).await;
        let supervise = || positions::supervise(&w.pool, w.tenant(), run.id, None);
        assert_eq!(supervise().await.unwrap(), 1);
        refused_attempts(&w, &["rejected:stop_not_allowed", "rejected:margin"]).await;
        assert_eq!(supervise().await.unwrap(), 0);
        fill(&w, &entry.client, "E2", Side::Buy, 10, at(13)).await;
        assert_eq!(supervise().await.unwrap(), 0, "as before round 3");
        // A `wash_trade` refusal is a refusal like any other on the simulator: the
        // own-entry exemption and the one-per-minute limit compare wall-clock stamps too.
        assert_eq!(
            w.count("SELECT count(*) FROM desk.order_intent WHERE kind = 'protective'")
                .await,
            1
        );
    }

    /// A new, empty, migrated database beside the test's own, for a second replay.
    async fn second_database(owner: &PgPool) -> (PgPool, String) {
        let name = format!("desk_it_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE DATABASE {name}"))
            .execute(owner)
            .await
            .expect("create database");
        let options = (*owner.connect_options()).clone().database(&name);
        let pool = PgPoolOptions::new()
            .max_connections(5)
            .connect_with(options)
            .await
            .expect("connect");
        storage::MIGRATOR.run(&pool).await.expect("migrate");
        (pool, name)
    }

    async fn send_all(w: &World, epoch: i64) {
        while let Some(c) = claim(w, epoch).await {
            let id = format!("V-{}-{}", c.event_type, c.attempt_no);
            record(w, &c, accepted(&id)).await;
        }
    }

    async fn close(w: &World, run: &Run, bar: u32) {
        sqlx::query("UPDATE desk.run_clock SET bar = $2 WHERE run_id = $1")
            .bind(run.id.as_uuid())
            .bind(bar as i32)
            .execute(&w.owner)
            .await
            .expect("bar");
        positions::supervise(&w.pool, w.tenant(), run.id, Some(bar))
            .await
            .expect("supervise");
    }

    /// One simulator session, scripted: 40 bought in two partial fills, the scale-out of bar 19
    /// is cancelled with nothing sold, is due again at bar 20 and fills, and the trailing exit
    /// of bar 22 sells the rest. Returns every economic fact of the run in order: trace events
    /// (time, producer, type, tape row, quantities and prices), executions and journals.
    async fn cancelled_scale_out_session(owner: PgPool) -> Vec<String> {
        let w = world(owner).await;
        let (run, entry, epoch) = working_entry(&w).await;
        fill(&w, &entry.client, "E1", Side::Buy, 16, at(12)).await;
        positions::supervise(&w.pool, w.tenant(), run.id, None)
            .await
            .expect("supervise");
        send_all(&w, epoch).await;
        fill(&w, &entry.client, "E2", Side::Buy, 24, at(13)).await;
        positions::supervise(&w.pool, w.tenant(), run.id, None)
            .await
            .expect("supervise");
        send_all(&w, epoch).await;
        // Bar 19 closes above the scale-out level: 25 are offered; the order is acknowledged.
        close(&w, &run, 19).await;
        send_all(&w, epoch).await;
        let cancelled = sqlx::query(
            "UPDATE desk.order_intent SET state = 'canceled', leaves_qty = 0
              WHERE kind = 'exit' AND state = 'acknowledged' AND filled_qty = 0",
        )
        .execute(&w.owner)
        .await
        .unwrap()
        .rows_affected();
        assert_eq!(cancelled, 1, "the scale-out was working");
        positions::supervise(&w.pool, w.tenant(), run.id, None)
            .await
            .expect("supervise");
        send_all(&w, epoch).await;
        // Bar 20: due again.
        close(&w, &run, 20).await;
        send_all(&w, epoch).await;
        let again = w
            .text(
                "SELECT client_order_id FROM desk.order_intent
                  WHERE kind = 'exit' AND state = 'acknowledged'",
            )
            .await;
        fill(&w, &again, "X1", Side::Sell, 25, at(21)).await;
        positions::supervise(&w.pool, w.tenant(), run.id, None)
            .await
            .expect("supervise");
        send_all(&w, epoch).await;
        // Bar 22 closes at the trailing level: the rest is sold.
        close(&w, &run, 22).await;
        send_all(&w, epoch).await;
        let rest = w
            .text(
                "SELECT client_order_id FROM desk.order_intent
                  WHERE kind = 'exit' AND state = 'acknowledged'",
            )
            .await;
        fill(&w, &rest, "X2", Side::Sell, 15, at(23)).await;
        assert_eq!(
            w.count("SELECT held_qty FROM desk.position_episode").await,
            0
        );
        assert_eq!(
            w.count(
                "SELECT count(*) FROM desk.trace_event
                  WHERE event_type = 'exit.triggered' AND payload->>'rule' = 'scale_out'"
            )
            .await,
            2,
            "the cancelled scale-out was offered once more"
        );
        let mut facts: Vec<String> = sqlx::query_scalar(
            "SELECT concat_ws(' | ', 'event', seq, occurred_at, producer, event_type,
                    display_bar, display_role, display_title, display_detail, display_qty,
                    display_price, payload->>'rule', payload->>'quantity', payload->>'side',
                    payload->>'price', payload->>'held_qty', payload->>'leaves_qty',
                    payload->>'confirmed_qty', payload->>'reason')
               FROM desk.trace_event WHERE run_id = $1 ORDER BY seq",
        )
        .bind(run.id.as_uuid())
        .fetch_all(&w.owner)
        .await
        .unwrap();
        let executions: Vec<String> = sqlx::query_scalar(
            "SELECT concat_ws(' | ', 'execution', broker_execution_id, side, quantity, price_usd,
                    fee_usd, venue_time)
               FROM desk.execution ORDER BY venue_time, broker_execution_id",
        )
        .fetch_all(&w.owner)
        .await
        .unwrap();
        let journals: Vec<String> = sqlx::query_scalar(
            "SELECT concat_ws(' | ', 'journal', j.kind,
                    CASE WHEN j.kind = 'opening' THEN NULL ELSE j.occurred_at END,
                    string_agg(p.ledger_account || ' ' || p.amount::text || ' ' ||
                               COALESCE(p.instrument_id, ''), '; ' ORDER BY p.line))
               FROM desk.journal_transaction j JOIN desk.posting p USING (tenant_id, journal_id)
              GROUP BY j.journal_id, j.kind, j.occurred_at ORDER BY 1",
        )
        .fetch_all(&w.owner)
        .await
        .unwrap();
        let orders: Vec<String> = sqlx::query_scalar(
            "SELECT concat_ws(' | ', 'order', kind, side, order_type, quantity, filled_qty, state)
               FROM desk.order_intent ORDER BY created_at, intent_id",
        )
        .fetch_all(&w.owner)
        .await
        .unwrap();
        facts.extend(executions);
        facts.extend(journals);
        facts.extend(orders);
        w.pool.close().await;
        facts
    }

    /// M2: the scale-out retry is a function of stored order states and trace links, and the
    /// rest of the supervisor on the simulator of stored rows and simulated time. Two replays of
    /// the same session in two databases agree on every economic fact, in order.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn two_replays_of_a_cancelled_scale_out_are_identical(owner: PgPool) {
        let (second, name) = second_database(&owner).await;
        let first = cancelled_scale_out_session(owner.clone()).await;
        let again = cancelled_scale_out_session(second.clone()).await;
        second.close().await;
        sqlx::query(&format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"))
            .execute(&owner)
            .await
            .expect("drop database");
        assert!(first.len() > 20, "{first:#?}");
        let only = |a: &[String], b: &[String]| -> Vec<String> {
            a.iter().filter(|x| !b.contains(x)).cloned().collect()
        };
        assert_eq!(
            first,
            again,
            "replays differ\nonly first: {:#?}\nonly second: {:#?}",
            only(&first, &again),
            only(&again, &first)
        );
    }
}
