//! Round 3, FIX-DISPATCH: wash-trade freeze (A1), a late fill behind a venue-ended order (R-D 1),
//! stale in-flight attempts (R-D 3), an unknown entry the venue never shows (R-D 4), a cancel of
//! unknown outcome (R-D 5), a refused shrink (R-A 7), foreign open orders (R-A 6) and mandate
//! re-activation (R-C 2).
#[path = "b1/support.rs"]
mod support;

use brokers::{BrokerError, BrokerFill, BrokerOrder, CommandOutcome};
use execution::Side;
use sqlx::PgPool;
use storage::dispatch::{ClaimedIntent, Resolution};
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

fn accepted(id: &str, status: &str) -> CommandOutcome {
    CommandOutcome::Accepted {
        broker_order_id: id.into(),
        native_status: status.into(),
        response_digest: "sha256:r".into(),
    }
}

fn unknown() -> CommandOutcome {
    CommandOutcome::Unknown {
        reason: "timeout".into(),
        response_digest: None,
    }
}

async fn book(w: &World, client: &str, id: &str, qty: i64, bar: u32) {
    let fill = BrokerFill {
        execution_id: id.into(),
        client_order_id: Some(client.into()),
        side: Side::Buy,
        qty,
        price: dec("50.00"),
        fee: dec("0.10"),
        venue_time: at(bar),
        raw_digest: "sha256:raw".into(),
        symbol: None,
    };
    storage::booking::book_execution(
        &w.pool,
        w.tenant(),
        w.account(),
        World::ENV,
        &fill,
        Some(bar),
    )
    .await
    .expect("book");
}

async fn lookup(w: &World, kind: &str, found: Option<BrokerOrder>, epoch: i64) -> Resolution {
    let id: uuid::Uuid = w
        .text(&format!(
            "SELECT intent_id::text FROM desk.order_intent WHERE kind = '{kind}'"
        ))
        .await
        .parse()
        .unwrap();
    storage::dispatch::apply_lookup(
        &w.pool,
        w.tenant(),
        w.account(),
        domain::ids::IntentId::from_uuid(id),
        found.as_ref(),
        false,
        epoch,
    )
    .await
    .expect("lookup")
}

fn order(client: &str, id: &str, status: &str, qty: i64, filled: i64) -> BrokerOrder {
    BrokerOrder {
        client_order_id: client.into(),
        broker_order_id: id.into(),
        status: status.into(),
        qty,
        filled_qty: filled,
        stop_price: None,
        limit_price: None,
        symbol: None,
    }
}

async fn real_venue(w: &World) {
    sqlx::query("UPDATE desk.order_intent SET gateway = 'alpaca_paper'")
        .execute(&w.owner)
        .await
        .expect("gateway");
}

const ENTRY_STATE: &str = "SELECT state FROM desk.order_intent WHERE kind = 'entry'";

/// An approved entry, claimed and acknowledged by the venue.
async fn working_entry(w: &World) -> (Run, Entry, i64) {
    let epoch = writer(w).await;
    let run = w.run(2001, 11, "approved").await;
    let entry = w.entry(&run).await;
    let c = claim(w, epoch).await.expect("entry claim");
    record(w, &c, accepted("ENTRY-1", "new")).await;
    (run, entry, epoch)
}

async fn queue_cancel(w: &World, entry: &Entry) {
    sqlx::query(
        "INSERT INTO desk.outbox (tenant_id, account_id, environment, intent_id, event_type)
         VALUES ($1,$2,'paper',$3,'cancel.requested')",
    )
    .bind(w.tenant().as_uuid())
    .bind(w.account().as_uuid())
    .bind(entry.id.as_uuid())
    .execute(&w.owner)
    .await
    .expect("cancel");
}

mod wash_trade {
    use super::*;

    /// A1: no sell goes out while the run's entry still works at a real venue, but a cancel of
    /// that entry does; once the entry is no longer working the stop is claimed.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_stop_waits_for_the_entry_but_its_cancel_does_not(owner: PgPool) {
        let w = world(owner).await;
        let (run, entry, epoch) = working_entry(&w).await;
        book(&w, &entry.client, "E1", 16, 12).await;
        storage::positions::supervise(&w.pool, w.tenant(), run.id, Some(12))
            .await
            .expect("supervise");
        real_venue(&w).await;
        assert_eq!(w.text(ENTRY_STATE).await, "partially_filled");
        assert!(claim(&w, epoch).await.is_none(), "the stop must wait");

        queue_cancel(&w, &entry).await;
        let cancel = claim(&w, epoch).await.expect("the cancel is never frozen");
        assert_eq!(cancel.event_type, "cancel.requested");
        // The venue confirms the cancel: the entry is over and the stop may go.
        record(&w, &cancel, accepted("ENTRY-1", "canceled")).await;
        assert_eq!(w.text(ENTRY_STATE).await, "canceled");
        let stop = claim(&w, epoch).await.expect("stop after the entry");
        assert_eq!(stop.event_type, "protective.ready");
    }

    /// The fixture simulator has no wash-trade rule: its economics must not change.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_simulator_is_not_frozen(owner: PgPool) {
        let w = world(owner).await;
        let (run, entry, epoch) = working_entry(&w).await;
        book(&w, &entry.client, "E1", 16, 12).await;
        storage::positions::supervise(&w.pool, w.tenant(), run.id, Some(12))
            .await
            .expect("supervise");
        assert_eq!(
            claim(&w, epoch).await.expect("stop").event_type,
            "protective.ready"
        );
    }
}

/// W9 (sign-off review): the wash-refusal SQL (`positions::OWN_ENTRY_WASH`) counts an entry in
/// `replace_pending` or `submission_unknown` as working; dispatch must hold a sell back in those
/// states too, or it leaves and is refused. Real venues only.
mod entry_in_flight {
    use super::*;

    const WALL: i64 = 60; // seconds after the fill: beyond the 30 s without a venue stop

    /// 16 of 40 shares bought on a real venue, the stop queued, the entry then in `state`.
    async fn part_filled(w: &World, state: &str, real: bool) -> (Run, Entry, i64) {
        let (run, entry, epoch) = working_entry(w).await;
        book(w, &entry.client, "E1", 16, 12).await;
        storage::positions::supervise(&w.pool, w.tenant(), run.id, Some(12))
            .await
            .expect("supervise");
        if real {
            real_venue(w).await;
        }
        sqlx::query("UPDATE desk.order_intent SET state = $1 WHERE kind = 'entry'")
            .bind(state)
            .execute(&w.owner)
            .await
            .expect("state");
        (run, entry, epoch)
    }

    async fn supervise_late(w: &World, run: &Run) {
        let wall = at(12) + chrono::Duration::seconds(WALL);
        storage::positions::supervise_wall(&w.pool, w.tenant(), run.id, None, wall)
            .await
            .expect("supervise");
    }

    async fn stop_waits_then_follows_the_lookup(owner: PgPool, state: &str) {
        let w = world(owner).await;
        let (_, entry, epoch) = part_filled(&w, state, true).await;
        assert!(
            claim(&w, epoch).await.is_none(),
            "the stop must wait while the entry is {state}"
        );
        // The lookup shows the venue ended the entry: nothing of the run works there, the stop goes.
        let found = order(&entry.client, "ENTRY-1", "canceled", 40, 16);
        lookup(&w, "entry", Some(found), epoch).await;
        assert_eq!(w.text(ENTRY_STATE).await, "canceled");
        let stop = claim(&w, epoch).await.expect("stop after the entry");
        assert_eq!(stop.event_type, "protective.ready");
        assert_eq!(stop.request.qty, 16);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_stop_waits_for_an_entry_of_unknown_fate(owner: PgPool) {
        stop_waits_then_follows_the_lookup(owner, "submission_unknown").await;
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_stop_waits_for_an_entry_being_replaced(owner: PgPool) {
        stop_waits_then_follows_the_lookup(owner, "replace_pending").await;
    }

    /// The fixture simulator has no wash-trade rule: its results must not change.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_simulator_is_not_frozen_by_an_entry_of_unknown_fate(owner: PgPool) {
        let w = world(owner).await;
        let (_, _, epoch) = part_filled(&w, "submission_unknown", false).await;
        assert_eq!(
            claim(&w, epoch).await.expect("stop").event_type,
            "protective.ready"
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_simulator_is_not_frozen_by_an_entry_being_replaced(owner: PgPool) {
        let w = world(owner).await;
        let (_, _, epoch) = part_filled(&w, "replace_pending", false).await;
        assert_eq!(
            claim(&w, epoch).await.expect("stop").event_type,
            "protective.ready"
        );
    }

    /// The supervisor cancels the rest of an entry that is `replace_pending` when the shares held
    /// have stayed without a venue stop: a cancel is valid for that state and is sent.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_supervisor_cancels_an_entry_being_replaced(owner: PgPool) {
        let w = world(owner).await;
        let (run, _, epoch) = part_filled(&w, "replace_pending", true).await;
        supervise_late(&w, &run).await;
        let cancel = claim(&w, epoch).await.expect("the entry's cancel");
        assert_eq!(cancel.event_type, "cancel.requested");
        assert_eq!(w.text(ENTRY_STATE).await, "cancel_pending");
        record(&w, &cancel, accepted("ENTRY-1", "canceled")).await;
        let stop = claim(&w, epoch).await.expect("stop after the entry");
        assert_eq!(stop.event_type, "protective.ready");
    }

    /// An entry of unknown fate is never cancelled blind (`claim_next`: "Cancelling an order of
    /// unknown fate would hide that fate: look it up first"): the supervisor queues no cancel for
    /// it. Once the lookup shows it working, the next pass cancels it and the stop follows.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_entry_of_unknown_fate_is_cancelled_only_after_its_lookup(owner: PgPool) {
        let w = world(owner).await;
        let (run, entry, epoch) = part_filled(&w, "submission_unknown", true).await;
        supervise_late(&w, &run).await;
        assert!(claim(&w, epoch).await.is_none(), "no blind cancel, no sell");
        assert_eq!(
            w.count("SELECT count(*) FROM desk.outbox WHERE event_type = 'cancel.requested'")
                .await,
            0
        );
        let found = order(&entry.client, "ENTRY-1", "partially_filled", 40, 16);
        lookup(&w, "entry", Some(found), epoch).await;
        assert_eq!(w.text(ENTRY_STATE).await, "partially_filled");
        supervise_late(&w, &run).await;
        let cancel = claim(&w, epoch).await.expect("the entry's cancel");
        assert_eq!(cancel.event_type, "cancel.requested");
        record(&w, &cancel, accepted("ENTRY-1", "canceled")).await;
        assert_eq!(
            claim(&w, epoch).await.expect("stop").event_type,
            "protective.ready"
        );
    }
}

/// R-A 1: a venue refuses a sell as a wash trade while ANY buy of the account works on the same
/// venue symbol, not only the run's own entry.
mod other_runs_buy {
    use super::*;

    const STOP_STATE: &str = "SELECT state FROM desk.order_intent WHERE kind = 'protective'";

    /// Run A holds 40 shares (its entry is filled) and its stop is queued, not sent.
    async fn holding(w: &World) -> (Run, i64) {
        let (run, entry, epoch) = working_entry(w).await;
        book(w, &entry.client, "E1", 40, 12).await;
        storage::positions::supervise(&w.pool, w.tenant(), run.id, None)
            .await
            .expect("supervise");
        assert_eq!(w.text(STOP_STATE).await, "ready");
        (run, epoch)
    }

    /// Another run's buy for `instrument` that the venue works (`state`).
    async fn other_buy(w: &World, instrument: &str, state: &str) -> uuid::Uuid {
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
                    1.00, expires_at, $5, 10, 'ENTRY-2', gateway
               FROM desk.order_intent WHERE kind = 'entry'",
        )
        .bind(id)
        .bind(other.id.as_uuid())
        .bind(other.decision)
        .bind(instrument)
        .bind(state)
        .execute(&w.owner)
        .await
        .expect("other buy");
        // The venue accepted it, so a cancel has to go to the venue.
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
        id
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_sell_waits_for_another_runs_working_buy_on_the_symbol(owner: PgPool) {
        let w = world(owner).await;
        let (_, epoch) = holding(&w).await;
        // The same venue symbol under another instrument id.
        let buy = other_buy(&w, "KITE", "acknowledged").await;
        real_venue(&w).await;
        assert!(claim(&w, epoch).await.is_none(), "the stop must wait");
        // The venue reports that buy ended: nothing of it works any more.
        sqlx::query("UPDATE desk.order_intent SET native_status = 'canceled' WHERE intent_id = $1")
            .bind(buy)
            .execute(&w.owner)
            .await
            .unwrap();
        let stop = claim(&w, epoch).await.expect("stop once the buy is over");
        assert_eq!(stop.event_type, "protective.ready");
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_buy_of_another_symbol_or_one_not_at_the_venue_freezes_nothing(owner: PgPool) {
        let w = world(owner).await;
        let (_, epoch) = holding(&w).await;
        other_buy(&w, "SYN:KITES", "acknowledged").await;
        real_venue(&w).await;
        sqlx::query(
            "UPDATE desk.order_intent SET instrument_id = 'SYN:KITE', state = 'ready'
              WHERE client_order_id = 'desk-other-buy'",
        )
        .execute(&w.owner)
        .await
        .unwrap();
        // Queued only, never sent: the venue knows nothing of it.
        let stop = claim(&w, epoch).await.expect("stop");
        assert_eq!(stop.event_type, "protective.ready");
    }

    /// The fixture simulator has no wash-trade rule: its economics must not change.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_simulator_is_not_frozen_by_another_runs_buy(owner: PgPool) {
        let w = world(owner).await;
        let (_, epoch) = holding(&w).await;
        other_buy(&w, "SYN:KITE", "acknowledged").await;
        assert_eq!(
            claim(&w, epoch).await.expect("stop").event_type,
            "protective.ready"
        );
    }

    /// Growing a working stop is a new sell at the venue: it waits as well.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn growing_a_stop_waits_for_another_runs_working_buy(owner: PgPool) {
        let w = world(owner).await;
        let (run, entry, epoch) = working_entry(&w).await;
        book(&w, &entry.client, "E1", 16, 12).await;
        storage::positions::supervise(&w.pool, w.tenant(), run.id, None)
            .await
            .expect("supervise");
        let stop = claim(&w, epoch).await.expect("stop");
        record(&w, &stop, accepted("STOP-1", "new")).await;
        // The entry fills its other 24 and is over; the stop has to grow from 16 to 40.
        book(&w, &entry.client, "E2", 24, 13).await;
        storage::positions::supervise(&w.pool, w.tenant(), run.id, None)
            .await
            .expect("supervise");
        assert_eq!(w.text(STOP_STATE).await, "replace_pending");
        let buy = other_buy(&w, "SYN:KITE", "partially_filled").await;
        real_venue(&w).await;
        assert!(claim(&w, epoch).await.is_none(), "the growth must wait");
        sqlx::query("UPDATE desk.order_intent SET state = 'canceled' WHERE intent_id = $1")
            .bind(buy)
            .execute(&w.owner)
            .await
            .unwrap();
        let grow = claim(&w, epoch).await.expect("growth once the buy is over");
        assert_eq!(
            (grow.event_type.as_str(), grow.request.qty),
            ("replace.requested", 40)
        );
    }

    /// The 30 s rule: shares that stay without a venue stop behind another run's buy are paged,
    /// and that buy is cancelled so that the stop can rest.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_buy_that_keeps_a_stop_waiting_is_cancelled_after_thirty_seconds(owner: PgPool) {
        let w = world(owner).await;
        let (run, epoch) = holding(&w).await;
        let buy = other_buy(&w, "SYN:KITE", "acknowledged").await;
        real_venue(&w).await;
        let state = || async {
            sqlx::query_scalar::<_, String>(
                "SELECT state FROM desk.order_intent WHERE client_order_id = 'desk-other-buy'",
            )
            .fetch_one(&w.owner)
            .await
            .unwrap()
        };
        let pass = |secs: i64| {
            storage::positions::supervise_fenced_at(
                &w.pool,
                w.tenant(),
                run.id,
                None,
                epoch,
                at(12) + chrono::Duration::seconds(secs),
            )
        };
        // Within 30 s of the fill nothing is paged and the buy is left alone.
        pass(20).await.expect("supervise");
        assert_eq!(state().await, "acknowledged");
        assert!(w.open_breaks().await.is_empty());
        pass(31).await.expect("supervise");
        assert_eq!(state().await, "cancel_pending");
        assert_eq!(
            w.open_breaks().await,
            vec![("uncovered_quantity".into(), "critical".into())]
        );
        // The cancel is never frozen; once the venue confirms it the stop goes out.
        let cancel = claim(&w, epoch).await.expect("cancel");
        assert_eq!(
            (cancel.intent_id.as_uuid(), cancel.event_type.as_str()),
            (buy, "cancel.requested")
        );
        record(&w, &cancel, accepted("ENTRY-2", "canceled")).await;
        assert_eq!(state().await, "canceled");
        let stop = claim(&w, epoch).await.expect("stop");
        assert_eq!(stop.event_type, "protective.ready");
    }

    /// W10-1: another run's buy of unknown fate (`submission_unknown`) or with a command in flight
    /// (`replace_pending`) may work at the venue just like the run's own entry in those states:
    /// the stop waits. No cancel is queued for it, even when shares have stayed without a venue
    /// stop beyond 30 s (a blind cancel would hide its fate); once it is over the stop goes out.
    async fn stop_waits_without_a_cancel(owner: PgPool, state: &str) {
        let w = world(owner).await;
        let (run, epoch) = holding(&w).await;
        let buy = other_buy(&w, "KITE", state).await;
        real_venue(&w).await;
        assert!(claim(&w, epoch).await.is_none(), "the stop must wait");
        storage::positions::supervise_fenced_at(
            &w.pool,
            w.tenant(),
            run.id,
            None,
            epoch,
            at(12) + chrono::Duration::seconds(31),
        )
        .await
        .expect("supervise");
        let (now, cancels): (String, i64) = sqlx::query_as(
            "SELECT i.state, (SELECT count(*) FROM desk.outbox o
                               WHERE o.intent_id = i.intent_id
                                 AND o.event_type = 'cancel.requested')
               FROM desk.order_intent i WHERE i.intent_id = $1",
        )
        .bind(buy)
        .fetch_one(&w.owner)
        .await
        .unwrap();
        assert_eq!((now.as_str(), cancels), (state, 0), "no blind cancel");
        assert!(claim(&w, epoch).await.is_none(), "the stop still waits");
        sqlx::query("UPDATE desk.order_intent SET state = 'canceled' WHERE intent_id = $1")
            .bind(buy)
            .execute(&w.owner)
            .await
            .unwrap();
        let stop = claim(&w, epoch).await.expect("stop once the buy is over");
        assert_eq!(stop.event_type, "protective.ready");
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_sell_waits_for_another_runs_buy_of_unknown_fate(owner: PgPool) {
        stop_waits_without_a_cancel(owner, "submission_unknown").await;
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_sell_waits_for_another_runs_buy_with_a_replace_in_flight(owner: PgPool) {
        stop_waits_without_a_cancel(owner, "replace_pending").await;
    }
}

mod late_fill {
    use super::*;

    /// R-D 1: the venue says canceled with 16 filled while 0 are booked: the order is not ended
    /// and the reservation stays; once the fill is booked the lookup ends it.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_order_is_not_ended_over_unbooked_shares(owner: PgPool) {
        let w = world(owner).await;
        let (_, entry, epoch) = working_entry(&w).await;
        let reserved = w.cash().await.1;
        let ended = order(&entry.client, "ENTRY-1", "canceled", 40, 16);
        assert_eq!(
            lookup(&w, "entry", Some(ended.clone()), epoch).await,
            Resolution::StillUnknown
        );
        assert_eq!(w.text(ENTRY_STATE).await, "acknowledged");
        assert_eq!(w.cash().await.1, reserved, "reservation kept");

        book(&w, &entry.client, "E1", 16, 12).await;
        assert_eq!(
            lookup(&w, "entry", Some(ended), epoch).await,
            Resolution::Resolved
        );
        assert_eq!(w.text(ENTRY_STATE).await, "canceled");
        assert_eq!(w.cash().await.1, dec("0"));
    }

    /// Fix2: the venue ended the entry (canceled) with 16 shares filled that can never be booked
    /// (here: not booked at all). The entry stays open until they are, but it no longer works at
    /// the venue: the run's stop is not frozen behind it for good.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_venue_ended_entry_does_not_freeze_the_runs_sells(owner: PgPool) {
        let w = world(owner).await;
        let (run, entry, epoch) = working_entry(&w).await;
        book(&w, &entry.client, "E1", 10, 12).await;
        storage::positions::supervise(&w.pool, w.tenant(), run.id, Some(12))
            .await
            .expect("supervise");
        real_venue(&w).await;
        assert!(
            claim(&w, epoch).await.is_none(),
            "frozen while the entry works"
        );
        // The venue now says canceled with 16 filled; 6 more shares than booked.
        let ended = order(&entry.client, "ENTRY-1", "canceled", 40, 16);
        assert_eq!(
            lookup(&w, "entry", Some(ended), epoch).await,
            Resolution::StillUnknown
        );
        assert_eq!(
            w.text(ENTRY_STATE).await,
            "partially_filled",
            "kept for the late fill"
        );
        assert_eq!(
            w.text("SELECT native_status FROM desk.order_intent WHERE kind = 'entry'")
                .await,
            "canceled"
        );
        let stop = claim(&w, epoch)
            .await
            .expect("the stop is no longer frozen");
        assert_eq!(stop.event_type, "protective.ready");
    }
}

mod late_buy_on_terminal_run {
    use super::*;

    /// R-D 1 remainder: a buy fill booked after the run ended (clock terminal, run abstained)
    /// must not leave an unsupervised position: supervision is reopened so the supervisor steps
    /// the run and places protection.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_buy_fill_on_a_terminal_run_reopens_supervision(owner: PgPool) {
        let w = world(owner).await;
        let (run, entry, _epoch) = working_entry(&w).await;
        sqlx::query("UPDATE desk.workflow_run SET status = 'Abstained'")
            .execute(&w.owner)
            .await
            .expect("status");
        sqlx::query("UPDATE desk.run_clock SET terminal = true, awaiting = NULL")
            .execute(&w.owner)
            .await
            .expect("clock");
        book(&w, &entry.client, "E1", 16, 12).await;
        let clock = "SELECT terminal::text FROM desk.run_clock WHERE run_id = ";
        assert_eq!(
            w.text(&format!("{clock}'{}'", run.id.as_uuid())).await,
            "false",
            "the clock steps again"
        );
        assert_eq!(
            w.text("SELECT status FROM desk.workflow_run").await,
            "Partial fill"
        );
        let work = storage::clock::account_work(&w.pool, w.tenant())
            .await
            .expect("work");
        assert!(
            work.iter().any(|a| a.runs.contains(&run.id)),
            "the supervisor sees the run"
        );
    }
}

mod fenced_clock {
    use super::*;
    use storage::StorageError;

    /// R-D 11: the clock and abstain functions check the writer epoch inside their own
    /// transaction, so a writer fenced after `lease::verify` cannot move the clock or abstain.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_fenced_writer_cannot_move_the_clock_or_abstain(owner: PgPool) {
        let w = world(owner).await;
        let stale = writer(&w).await;
        let current = writer(&w).await;
        let run = w.run(2001, 11, "approved").await;
        let (t, a) = (w.tenant(), w.account());

        let advance = storage::clock::advance_if_fenced(&w.pool, t, a, stale, run.id, 0).await;
        assert!(matches!(advance, Err(StorageError::Fenced)), "{advance:?}");
        let settle = storage::clock::settle_bar_fenced(&w.pool, t, a, stale, run.id).await;
        assert!(matches!(settle, Err(StorageError::Fenced)), "{settle:?}");
        let tick = storage::clock::market_tick_fenced(&w.pool, t, a, stale, run.id, at(0)).await;
        assert!(matches!(tick, Err(StorageError::Fenced)), "{tick:?}");
        let abstained =
            storage::decisions::abstain_fenced(&w.pool, t, a, stale, run.id, "DEADLINE", "m", 6, 2)
                .await;
        assert!(
            matches!(abstained, Err(StorageError::Fenced)),
            "{abstained:?}"
        );
        assert_eq!(
            w.text("SELECT status FROM desk.workflow_run").await,
            "Researching",
            "nothing moved"
        );

        // The holder of the current epoch still works.
        storage::clock::settle_bar_fenced(&w.pool, t, a, current, run.id)
            .await
            .expect("settle");
        storage::decisions::abstain_fenced(&w.pool, t, a, current, run.id, "DEADLINE", "m", 6, 2)
            .await
            .expect("abstain");
        assert_eq!(
            w.text("SELECT status FROM desk.workflow_run").await,
            "Abstained"
        );
    }
}

mod stale_attempts {
    use super::*;
    use std::time::Duration;

    /// R-D 3: an attempt left in flight is marked unknown by the sweep; a young one is not.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_stale_in_flight_attempt_becomes_unknown(owner: PgPool) {
        let w = world(owner).await;
        let epoch = writer(&w).await;
        let run = w.run(2001, 11, "approved").await;
        w.entry(&run).await;
        claim(&w, epoch).await.expect("entry claim");
        assert_eq!(w.text(ENTRY_STATE).await, "submitting");
        let swept = storage::dispatch::abandon_stale_in_flight(
            &w.pool,
            w.tenant(),
            w.account(),
            epoch,
            Duration::from_secs(3600),
        )
        .await
        .expect("sweep");
        assert_eq!(swept, 0, "not stale yet");
        let swept = storage::dispatch::abandon_stale_in_flight(
            &w.pool,
            w.tenant(),
            w.account(),
            epoch,
            Duration::ZERO,
        )
        .await
        .expect("sweep");
        assert_eq!(swept, 1);
        assert_eq!(w.text(ENTRY_STATE).await, "submission_unknown");
        assert_eq!(
            w.text("SELECT outcome FROM desk.dispatch_attempt").await,
            "unknown"
        );
        assert_eq!(
            w.open_breaks().await,
            vec![("unknown_submission".into(), "critical".into())]
        );
    }
}

mod unknown_entry {
    use super::*;

    async fn unknown_entry(w: &World) -> (Entry, i64) {
        let epoch = writer(w).await;
        let run = w.run(2001, 11, "approved").await;
        let entry = w.entry(&run).await;
        let c = claim(w, epoch).await.expect("entry claim");
        record(w, &c, unknown()).await;
        assert_eq!(w.text(ENTRY_STATE).await, "submission_unknown");
        (entry, epoch)
    }

    /// R-D 4: not found, and past the intent's expiry plus the grace: ended as not sent.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_lapsed_entry_the_venue_never_shows_is_ended(owner: PgPool) {
        let w = world(owner).await;
        let (_entry, epoch) = unknown_entry(&w).await;
        real_venue(&w).await;
        // Expired a minute ago: still inside the grace.
        sqlx::query(
            "UPDATE desk.order_intent SET expires_at = clock_timestamp() - interval '1 minute'",
        )
        .execute(&w.owner)
        .await
        .expect("expiry");
        assert_eq!(
            lookup(&w, "entry", None, epoch).await,
            Resolution::StillUnknown
        );
        assert_eq!(w.text(ENTRY_STATE).await, "submission_unknown");

        sqlx::query(
            "UPDATE desk.order_intent SET expires_at = clock_timestamp() - interval '1 hour'",
        )
        .execute(&w.owner)
        .await
        .expect("expiry");
        // Fix2 (R-D 4): the first lookup past the grace queues one cancel by client order id and
        // ends nothing; only a later lookup that still finds nothing ends the entry.
        assert_eq!(
            lookup(&w, "entry", None, epoch).await,
            Resolution::StillUnknown
        );
        assert_eq!(w.text(ENTRY_STATE).await, "submission_unknown");
        let cancel = claim(&w, epoch).await.expect("the one cancel goes out");
        assert_eq!(cancel.event_type, "cancel.requested");
        assert_eq!(cancel.request.client_order_id, _entry.client);
        assert_eq!(
            w.text(ENTRY_STATE).await,
            "submission_unknown",
            "fate stays unknown"
        );
        // Not answered yet: nothing is ended and no second cancel is queued.
        assert_eq!(
            lookup(&w, "entry", None, epoch).await,
            Resolution::StillUnknown
        );
        record(
            &w,
            &cancel,
            CommandOutcome::Rejected {
                error: BrokerError::Rejected {
                    code: "not_found".into(),
                    message: "no such order".into(),
                },
                response_digest: None,
            },
        )
        .await;
        assert_eq!(w.text(ENTRY_STATE).await, "submission_unknown");
        assert_eq!(lookup(&w, "entry", None, epoch).await, Resolution::Resolved);
        assert_eq!(w.text(ENTRY_STATE).await, "expired");
        assert_eq!(w.cash().await.1, dec("0"), "reservation released");
        assert!(w.open_breaks().await.is_empty());
    }
}

mod cancel {
    use super::*;

    /// R-D 5: a cancel of unknown outcome, then a lookup that finds the order still open: the
    /// cancel is queued again.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_unknown_cancel_is_sent_again(owner: PgPool) {
        let w = world(owner).await;
        let (_, entry, epoch) = working_entry(&w).await;
        queue_cancel(&w, &entry).await;
        let c = claim(&w, epoch).await.expect("cancel claim");
        assert_eq!(c.event_type, "cancel.requested");
        record(&w, &c, unknown()).await;
        assert_eq!(w.text(ENTRY_STATE).await, "cancel_pending");
        assert!(
            claim(&w, epoch).await.is_none(),
            "unresolved: nothing goes out"
        );

        let open = order(&entry.client, "ENTRY-1", "new", 40, 0);
        lookup(&w, "entry", Some(open), epoch).await;
        assert_eq!(w.text(ENTRY_STATE).await, "cancel_pending");
        let again = claim(&w, epoch).await.expect("the cancel is queued again");
        assert_eq!(
            (again.event_type.as_str(), again.attempt_no),
            ("cancel.requested", 2)
        );
        record(&w, &again, accepted("ENTRY-1", "canceled")).await;
        assert_eq!(w.text(ENTRY_STATE).await, "canceled");
    }
}

mod shrink {
    use super::*;

    /// R-A 7: a refused shrink of a stop leaves it covering more than needed: no uncovered break.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_refused_shrink_opens_no_uncovered_break(owner: PgPool) {
        let w = world(owner).await;
        let (run, entry, epoch) = working_entry(&w).await;
        book(&w, &entry.client, "E1", 40, 12).await;
        storage::positions::supervise(&w.pool, w.tenant(), run.id, None)
            .await
            .expect("supervise");
        let stop = claim(&w, epoch).await.expect("stop");
        record(&w, &stop, accepted("STOP-1", "new")).await;
        sqlx::query("UPDATE desk.run_clock SET bar = 19")
            .execute(&w.owner)
            .await
            .expect("bar");
        storage::positions::supervise(&w.pool, w.tenant(), run.id, Some(19))
            .await
            .expect("supervise");
        let c = claim(&w, epoch).await.expect("replace claim");
        assert_eq!(
            (c.event_type.as_str(), c.request.qty),
            ("replace.requested", 15)
        );
        record(
            &w,
            &c,
            CommandOutcome::Rejected {
                error: BrokerError::Rejected {
                    code: "422".into(),
                    message: "no".into(),
                },
                response_digest: None,
            },
        )
        .await;
        assert!(
            w.open_breaks()
                .await
                .iter()
                .all(|(k, _)| k != "uncovered_quantity"),
            "{:?}",
            w.open_breaks().await
        );
    }
}

mod foreign_orders {
    use super::*;
    use storage::reconcile::{compare_shared_venue_with, SharedVenueReading};

    async fn compare(w: &World, orders: &[&str], symbols: &[(&str, &str)]) {
        let reading = SharedVenueReading {
            cash: dec("100000.00"),
            positions: vec![],
            open_orders: orders.iter().map(|s| s.to_string()).collect(),
        };
        let symbols: Vec<(String, String)> = symbols
            .iter()
            .map(|(c, s)| (c.to_string(), s.to_string()))
            .collect();
        // Two readings: a break opens only when the previous comparison saw the order too.
        for _ in 0..2 {
            compare_shared_venue_with(&w.pool, w.tenant(), w.account(), &reading, &symbols)
                .await
                .expect("compare");
        }
    }

    /// R-A 6: a foreign order on an instrument the desk neither holds nor works is a warning; one
    /// on the desk's instrument, or with the desk's prefix, or of unknown symbol, is critical.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn only_orders_near_the_desk_are_critical(owner: PgPool) {
        let w = world(owner).await;
        let epoch = writer(&w).await;
        let run = w.run(2001, 11, "approved").await;
        w.entry(&run).await;
        claim(&w, epoch).await.expect("claim");
        compare(
            &w,
            &["manual-1", "manual-2", "manual-3", "desk-x"],
            &[
                ("manual-1", "ZZZZ"),
                ("manual-2", "KITE"),
                ("desk-x", "ZZZZ"),
            ],
        )
        .await;
        let breaks: Vec<(String, String)> = sqlx::query_as(
            "SELECT details->>'open_venue_order', severity FROM desk.reconciliation_break
              WHERE status = 'open' ORDER BY 1",
        )
        .fetch_all(&w.owner)
        .await
        .expect("breaks");
        assert!(
            breaks.contains(&("manual-2".into(), "critical".into())),
            "{breaks:?}"
        );
        assert!(
            breaks.contains(&("manual-3".into(), "critical".into())),
            "{breaks:?}"
        );
        assert!(
            breaks.contains(&("desk-x".into(), "critical".into())),
            "{breaks:?}"
        );
    }
}

mod escalation {
    use super::*;
    use storage::reconcile::{compare_shared_venue_with, SharedVenueReading};

    /// A warning becomes critical once the desk holds or works the order's instrument.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_warning_escalates_when_the_desk_works_the_instrument(owner: PgPool) {
        let w = world(owner).await;
        let reading = SharedVenueReading {
            cash: dec("100000.00"),
            positions: vec![],
            open_orders: vec!["manual-1".into()],
        };
        let symbols = vec![("manual-1".to_string(), "KITE".to_string())];
        let compare =
            || compare_shared_venue_with(&w.pool, w.tenant(), w.account(), &reading, &symbols);
        // The desk works nothing yet: a warning.
        compare().await.expect("first");
        compare().await.expect("second");
        assert_eq!(
            w.open_breaks().await,
            vec![("external_activity".into(), "warning".into())]
        );
        let epoch = writer(&w).await;
        let run = w.run(2001, 11, "approved").await;
        w.entry(&run).await;
        claim(&w, epoch).await.expect("claim");
        compare().await.expect("third");
        assert_eq!(
            w.open_breaks().await,
            vec![("external_activity".into(), "critical".into())]
        );
    }
}

mod mandate_capital {
    use storage::mandates::{self, MandateInput};
    use storage::testkit::{role_pool, seeded};
    use storage::tx;

    fn input(capital: &str) -> MandateInput {
        serde_json::from_value(serde_json::json!({
            "name": "Event-driven equities", "capital": capital, "planned_loss": "25.00",
            "stress_limit": "55.00", "daily_loss": "100.00", "daily_model_budget": "3.00",
            "strategy": "Event continuation", "authority": "review"
        }))
        .unwrap()
    }

    async fn reactivate(owner: &sqlx::PgPool, capital: &str) -> Result<(), storage::StorageError> {
        let t = seeded(owner).await;
        let api = role_pool(owner, "desk_api").await;
        // The books spent 1050 of the allocation on open lots.
        sqlx::query("UPDATE desk.mandate_allocation SET available_usd = 1000.00")
            .execute(owner)
            .await
            .expect("spent");
        let mut tr = tx::scoped(&api, t.ids.tenant).await.unwrap();
        let current = mandates::get(&mut tr, t.ids.mandate).await.unwrap();
        let saved = mandates::patch(
            &mut tr,
            t.ids.tenant,
            t.ids.user,
            t.ids.mandate,
            Some(current.revision),
            &input(capital),
        )
        .await
        .unwrap();
        let out = mandates::activate(
            &mut tr,
            t.ids.tenant,
            t.ids.mandate,
            Some(saved.revision),
            &saved.policy_digest,
            None,
        )
        .await
        .map(|_| ());
        if out.is_ok() {
            tr.commit().await.unwrap();
        }
        out
    }

    fn assert_conflict(result: Result<(), storage::StorageError>) {
        match result {
            Err(storage::StorageError::Api(e)) => {
                assert_eq!(e.code, domain::error::ErrorCode::Conflict, "{e:?}")
            }
            other => panic!("expected a conflict, got {other:?}"),
        }
    }

    /// R-C 2: re-activation moves the allocation by the change in capital.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn reactivation_carries_the_capital_delta(owner: sqlx::PgPool) {
        reactivate(&owner, "2060.00").await.expect("activate");
        let (available, reserved): (rust_decimal::Decimal, rust_decimal::Decimal) =
            sqlx::query_as("SELECT available_usd, reserved_usd FROM desk.mandate_allocation")
                .fetch_one(&owner)
                .await
                .unwrap();
        assert_eq!(available, "1010.00".parse().unwrap());
        assert_eq!(reserved, rust_decimal::Decimal::ZERO);
    }

    /// Capital cannot fall below what the books have already committed, nor grow past the cash.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn capital_below_the_commitment_or_above_the_cash_is_refused(owner: sqlx::PgPool) {
        assert_conflict(reactivate(&owner, "900.00").await);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn capital_above_the_account_cash_is_refused(owner: sqlx::PgPool) {
        assert_conflict(reactivate(&owner, "900000.00").await);
    }
}
