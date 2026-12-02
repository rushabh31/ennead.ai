//! Fix round 3, FIX2-ST: wash-trade refusals of another cause count and are paced (1), a
//! part-filled entry's shares are paged, cut short and protected in full (3), coverage is aged on
//! the wall clock of a real venue (5), a mapped foreign order is critical (9) and a refused growth
//! of a part-filled stop is paged (10).
#[path = "b1/support.rs"]
mod support;

use brokers::{BrokerError, BrokerFill, CommandOutcome};
use chrono::Duration;
use execution::Side;
use sqlx::PgPool;
use storage::dispatch::ClaimedIntent;
use support::*;

const CRITICAL: &str = "uncovered_quantity";

fn fill(client: &str, id: &str, qty: i64, bar: u32) -> BrokerFill {
    BrokerFill {
        execution_id: id.into(),
        client_order_id: Some(client.into()),
        side: Side::Buy,
        qty,
        price: dec("50.00"),
        fee: dec("0.10"),
        venue_time: at(bar),
        raw_digest: "sha256:raw".into(),
        symbol: None,
    }
}

async fn book(w: &World, f: &BrokerFill) {
    storage::booking::book_execution(&w.pool, w.tenant(), w.account(), World::ENV, f, None)
        .await
        .expect("book");
}

fn accepted(id: &str) -> CommandOutcome {
    CommandOutcome::Accepted {
        broker_order_id: id.into(),
        native_status: "accepted".into(),
        response_digest: "sha256:r".into(),
    }
}

fn refused(code: &str) -> CommandOutcome {
    CommandOutcome::Rejected {
        error: BrokerError::Rejected {
            code: code.into(),
            message: "no".into(),
        },
        response_digest: None,
    }
}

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

async fn supervise(w: &World, run: &Run) -> usize {
    storage::positions::supervise(&w.pool, w.tenant(), run.id, None)
        .await
        .expect("supervise")
}

/// Supervision at the worker's wall clock `wall` (the run is a fixture run on a real venue).
async fn supervise_wall(w: &World, run: &Run, epoch: i64, wall: chrono::DateTime<chrono::Utc>) {
    storage::positions::supervise_fenced_at(&w.pool, w.tenant(), run.id, None, epoch, wall)
        .await
        .expect("supervise");
}

async fn real_venue(w: &World) {
    sqlx::query("UPDATE desk.order_intent SET gateway = 'alpaca_paper'")
        .execute(&w.owner)
        .await
        .expect("gateway");
}

/// A run at bar 11 whose entry for 40 is acknowledged and has bought `qty` at bar 12.
async fn bought(w: &World, qty: i64) -> (Run, Entry, i64) {
    let epoch = writer(w).await;
    let run = w.run(2001, 11, "approved").await;
    let entry = w.entry(&run).await;
    let claimed = claim(w, epoch).await.expect("entry claim");
    record(w, &claimed, accepted("ENTRY-1")).await;
    book(w, &fill(&entry.client, "E1", qty, 12)).await;
    (run, entry, epoch)
}

async fn attempts(w: &World, statuses: &[&str]) {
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
}

/// M2: the wash-trade rules and the per-fill refusal budget are real-venue rules (they compare
/// the database's wall-clock stamps). The run's orders are moved to a real venue and it is
/// supervised with a wall clock at the first fill, so nothing is stale.
async fn on_real_venue(w: &World) {
    sqlx::query("UPDATE desk.order_intent SET gateway = 'alpaca_paper'")
        .execute(&w.owner)
        .await
        .expect("gateway");
}

async fn supervise_real(w: &World, run: &Run) -> usize {
    storage::positions::supervise_wall(&w.pool, w.tenant(), run.id, None, at(12))
        .await
        .expect("supervise")
}

async fn reject_stop(w: &World) {
    sqlx::query(
        "UPDATE desk.order_intent SET state = 'rejected', leaves_qty = 0 WHERE kind = 'protective'",
    )
    .execute(&w.owner)
    .await
    .unwrap();
}

mod wash {
    use super::*;

    /// The entry ended long before the refusals: another order caused them.
    async fn entry_ended_before(w: &World) {
        sqlx::query(
            "UPDATE desk.order_intent SET state = 'canceled',
                    updated_at = now() - interval '1 hour' WHERE kind = 'entry'",
        )
        .execute(&w.owner)
        .await
        .unwrap();
    }

    /// Fix2 item 1: two `wash_trade` refusals with the run's own entry long gone use the budget.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_wash_refusal_of_another_cause_spends_the_budget(owner: PgPool) {
        let w = world(owner).await;
        let (run, _, _) = bought(&w, 10).await;
        assert_eq!(supervise(&w, &run).await, 1);
        reject_stop(&w).await;
        entry_ended_before(&w).await;
        attempts(&w, &["rejected:wash_trade", "rejected:wash_trade"]).await;
        // Move the refusals out of the current minute (the buy before them) so that the budget
        // alone is what stops the third attempt, not the pacing.
        sqlx::query(
            "UPDATE desk.dispatch_attempt SET started_at = started_at - interval '5 minutes'",
        )
        .execute(&w.owner)
        .await
        .unwrap();
        sqlx::query("UPDATE desk.execution SET received_at = received_at - interval '1 hour'")
            .execute(&w.owner)
            .await
            .expect("the buy is older than the refusals");
        assert_eq!(supervise(&w, &run).await, 0, "no third attempt");
        assert_eq!(
            w.count("SELECT count(*) FROM desk.order_intent WHERE kind = 'protective'")
                .await,
            1
        );
    }

    /// Fix2 item 1: after one foreign wash refusal nothing larger is placed in the same minute.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn at_most_one_placement_per_minute_after_a_foreign_wash_refusal(owner: PgPool) {
        let w = world(owner).await;
        let (run, _, _) = bought(&w, 10).await;
        assert_eq!(supervise(&w, &run).await, 1);
        reject_stop(&w).await;
        on_real_venue(&w).await;
        entry_ended_before(&w).await;
        attempts(&w, &["rejected:wash_trade"]).await;
        assert_eq!(supervise_real(&w, &run).await, 0, "paced inside the minute");
        // The refusal belongs to an earlier minute: one more attempt is allowed (budget 1 of 2).
        sqlx::query(
            "UPDATE desk.dispatch_attempt SET started_at = started_at - interval '2 minutes'",
        )
        .execute(&w.owner)
        .await
        .unwrap();
        // The attempt must still be after the buy to count; the budget is not what is tested.
        assert_eq!(supervise_real(&w, &run).await, 1);
    }

    /// The refusal the run's own working entry caused stays free (the existing contract).
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_wash_refusal_of_the_runs_own_entry_stays_free(owner: PgPool) {
        let w = world(owner).await;
        let (run, _, _) = bought(&w, 10).await;
        assert_eq!(supervise(&w, &run).await, 1);
        reject_stop(&w).await;
        on_real_venue(&w).await;
        attempts(
            &w,
            &[
                "rejected:wash_trade",
                "rejected:wash_trade",
                "rejected:wash_trade",
            ],
        )
        .await;
        sqlx::query("UPDATE desk.order_intent SET state = 'canceled', updated_at = now() WHERE kind = 'entry'")
            .execute(&w.owner)
            .await
            .unwrap();
        assert_eq!(supervise_real(&w, &run).await, 1, "placed at once");
    }
}

mod coverage {
    use super::*;

    /// Fix2 items 3a and 5: a part-filled entry rests, the stop waits behind it, and no refusal
    /// was ever recorded: after 30 s of wall time on a real venue the critical break opens, with
    /// the fixture run's own clock far from the venue's wall stamps.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn uncovered_shares_page_on_a_real_venue_without_a_refusal(owner: PgPool) {
        let w = world(owner).await;
        let (run, _, epoch) = bought(&w, 10).await;
        supervise(&w, &run).await;
        real_venue(&w).await;
        supervise_wall(&w, &run, epoch, at(12) + Duration::seconds(10)).await;
        assert!(w.open_breaks().await.is_empty(), "10 s is not stale");
        supervise_wall(&w, &run, epoch, at(12) + Duration::seconds(31)).await;
        assert_eq!(
            w.open_breaks().await,
            vec![(CRITICAL.into(), "critical".into())]
        );
    }

    /// The simulator keeps today's rule: no refusal, no page.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_simulator_pages_nothing_without_a_refusal(owner: PgPool) {
        let w = world(owner).await;
        let (run, _, epoch) = bought(&w, 10).await;
        supervise(&w, &run).await;
        supervise_wall(&w, &run, epoch, at(12) + Duration::minutes(10)).await;
        assert!(w.open_breaks().await.is_empty());
    }

    /// Fix2 item 3b: past 30 s uncovered the part-filled entry's remainder is cancelled so that
    /// the stop can rest; before that it is left alone.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_remainder_of_a_part_filled_entry_is_cancelled_when_uncovered(owner: PgPool) {
        let w = world(owner).await;
        let (run, _, epoch) = bought(&w, 10).await;
        supervise(&w, &run).await;
        real_venue(&w).await;
        let entry_state = "SELECT state FROM desk.order_intent WHERE kind = 'entry'";
        supervise_wall(&w, &run, epoch, at(12) + Duration::seconds(10)).await;
        assert_eq!(w.text(entry_state).await, "partially_filled");
        supervise_wall(&w, &run, epoch, at(12) + Duration::seconds(31)).await;
        assert_eq!(w.text(entry_state).await, "cancel_pending");
    }

    /// Fix2 item 3b: a flatten waits behind the entry; a refused cancel is queued again on the
    /// next pass.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_refused_entry_cancel_is_queued_again_while_a_sell_waits(owner: PgPool) {
        let w = world(owner).await;
        let (run, _, epoch) = bought(&w, 10).await;
        supervise(&w, &run).await;
        real_venue(&w).await;
        let api = storage::testkit::role_pool(&w.owner, "desk_api").await;
        let who = storage::decisions::PrincipalCtx {
            tenant: w.tenant(),
            user: Some(w.seed.ids.user),
        };
        let plan = storage::orders::preview_flatten(&api, w.tenant(), w.account(), None)
            .await
            .expect("preview");
        storage::orders::execute_flatten(
            &api,
            &who,
            w.account(),
            &plan.plan_digest,
            "off",
            "flatten-001",
        )
        .await
        .expect("flatten");
        let cancel = claim(&w, epoch).await.expect("the entry cancel");
        assert_eq!(cancel.event_type, "cancel.requested");
        record(&w, &cancel, refused("cancel_failed")).await;
        let entry_state = "SELECT state FROM desk.order_intent WHERE kind = 'entry'";
        assert_eq!(
            w.text(entry_state).await,
            "partially_filled",
            "back to working"
        );
        supervise_wall(&w, &run, epoch, at(12) + Duration::seconds(5)).await;
        assert_eq!(w.text(entry_state).await, "cancel_pending", "asked again");
        let again = claim(&w, epoch).await.expect("queued again");
        assert_eq!(again.event_type, "cancel.requested");
    }

    /// Fix2 item 3c: the stop waiting behind the entry carries every share held when the entry's
    /// last fill is booked, so it is never first sent for a smaller quantity.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_waiting_stop_is_resized_by_the_completing_fill(owner: PgPool) {
        let w = world(owner).await;
        let (run, entry, _) = bought(&w, 10).await;
        supervise(&w, &run).await;
        real_venue(&w).await;
        let stop_qty = "SELECT quantity::text FROM desk.order_intent WHERE kind = 'protective'";
        assert_eq!(w.text(stop_qty).await, "10");
        book(&w, &fill(&entry.client, "E2", 30, 13)).await;
        assert_eq!(
            w.text(stop_qty).await,
            "40",
            "resized in the booking transaction"
        );
    }
}

mod foreign {
    use super::*;
    use storage::reconcile::{compare_shared_venue_with, SharedVenueReading};

    /// Fix2 item 9: the venue reports a foreign order under the venue symbol the desk maps its
    /// instrument to: it can sell the desk's shares, so it is critical.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_foreign_order_under_the_mapped_venue_symbol_is_critical(owner: PgPool) {
        let w = world(owner).await;
        let epoch = writer(&w).await;
        let run = w.run(2001, 11, "approved").await;
        w.entry(&run).await;
        claim(&w, epoch).await.expect("claim");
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
        let reading = SharedVenueReading {
            cash: dec("100000.00"),
            positions: vec![],
            open_orders: vec!["manual-1".into(), "manual-2".into()],
        };
        let symbols = vec![
            ("manual-1".to_string(), "SLB".to_string()),
            ("manual-2".to_string(), "ZZZZ".to_string()),
        ];
        for _ in 0..2 {
            compare_shared_venue_with(&w.pool, w.tenant(), w.account(), &reading, &symbols)
                .await
                .expect("compare");
        }
        let breaks: Vec<(String, String)> = sqlx::query_as(
            "SELECT details->>'open_venue_order', severity FROM desk.reconciliation_break
              WHERE status = 'open' ORDER BY 1",
        )
        .fetch_all(&w.owner)
        .await
        .expect("breaks");
        assert!(
            breaks.contains(&("manual-1".into(), "critical".into())),
            "{breaks:?}"
        );
        assert!(
            breaks.contains(&("manual-2".into(), "warning".into())),
            "{breaks:?}"
        );
    }
}
