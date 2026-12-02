//! FIX-EXEC1, dispatch side: a replace makes a new venue order id (R2-1); a cancel or replace
//! the venue took is pending until the venue confirms it (R2-2, R2-10); an unknown stop not found
//! at a venue that deduplicates client ids is sent again (R2-3); a stop rejected after acceptance
//! counts as a rejection and leaves the position uncovered (R2-14); whether an entry was
//! authorised automatically is read from the persisted approval (R1-4c).
#[path = "b1/support.rs"]
mod support;

use brokers::{BrokerFill, BrokerOrder, CommandOutcome};
use execution::Side;
use sqlx::PgPool;
use storage::booking::BookOutcome;
use storage::dispatch::{ClaimedIntent, Resolution};
use support::*;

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

async fn book(w: &World, f: &BrokerFill) -> BookOutcome {
    storage::booking::book_execution(&w.pool, w.tenant(), w.account(), World::ENV, f, None)
        .await
        .expect("book")
}

fn accepted(id: &str, status: &str) -> CommandOutcome {
    CommandOutcome::Accepted {
        broker_order_id: id.into(),
        native_status: status.into(),
        response_digest: "sha256:r".into(),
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

async fn lookup(
    w: &World,
    intent: &str,
    found: Option<BrokerOrder>,
    idempotent: bool,
    epoch: i64,
) -> Resolution {
    let id: uuid::Uuid = w
        .text(&format!(
            "SELECT intent_id::text FROM desk.order_intent WHERE kind = '{intent}'"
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
        idempotent,
        epoch,
    )
    .await
    .expect("lookup")
}

fn order(client: &str, id: &str, status: &str, qty: i64) -> BrokerOrder {
    BrokerOrder {
        client_order_id: client.into(),
        broker_order_id: id.into(),
        status: status.into(),
        qty,
        filled_qty: 0,
        stop_price: None,
        limit_price: None,
        symbol: None,
    }
}

async fn supervise(w: &World, run: &Run, close_of: Option<u32>) -> usize {
    storage::positions::supervise(&w.pool, w.tenant(), run.id, close_of)
        .await
        .expect("supervise")
}

/// `(state, quantity, leaves, broker_order_id)` of the protective order.
async fn stop_row(w: &World) -> (String, i64, i64, Option<String>) {
    sqlx::query_as(
        "SELECT state, quantity, leaves_qty, broker_order_id FROM desk.order_intent
          WHERE kind = 'protective'",
    )
    .fetch_one(&w.owner)
    .await
    .expect("stop")
}

async fn stop_client(w: &World) -> String {
    w.text("SELECT client_order_id FROM desk.order_intent WHERE kind = 'protective'")
        .await
}

async fn confirmed(w: &World) -> i64 {
    w.count("SELECT confirmed_protective_qty FROM desk.position_episode")
        .await
}

/// A run at bar 11 whose entry for 40 is acknowledged and has bought `qty`, with its stop
/// acknowledged at the venue as `STOP-1`.
async fn protected(w: &World, qty: i64) -> (Run, Entry, i64) {
    let epoch = writer(w).await;
    let run = w.run(2001, 11, "approved").await;
    let entry = w.entry(&run).await;
    let c = claim(w, epoch).await.expect("entry claim");
    record(w, &c, accepted("ENTRY-1", "new")).await;
    assert_eq!(
        book(w, &fill(&entry.client, "E1", qty, 12)).await,
        BookOutcome::Booked
    );
    supervise(w, &run, None).await;
    let stop = claim(w, epoch).await.expect("stop");
    assert_eq!(stop.request.qty, qty);
    record(w, &stop, accepted("STOP-1", "new")).await;
    (run, entry, epoch)
}

/// `protected` for 40, then the scale-out's replace (to 15) claimed.
async fn shrink_claimed(w: &World) -> (Run, i64, ClaimedIntent) {
    let (run, _, epoch) = protected(w, 40).await;
    sqlx::query("UPDATE desk.run_clock SET bar = 19")
        .execute(&w.owner)
        .await
        .expect("bar");
    supervise(w, &run, Some(19)).await;
    let c = claim(w, epoch).await.expect("replace claim");
    assert_eq!(c.event_type, "replace.requested");
    assert_eq!(c.request.qty, 15);
    (run, epoch, c)
}

mod replace {
    use super::*;

    /// R2-1 / R2-10: the venue answered the replace with a new order id but has not confirmed
    /// it: later commands go to the new id; coverage keeps its confirmed size; the stop stays
    /// `replace_pending` (exits stay frozen) until the venue confirms.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_unconfirmed_replace_stays_pending_under_the_new_id(owner: PgPool) {
        let w = world(owner).await;
        let (_, epoch, c) = shrink_claimed(&w).await;
        record(&w, &c, accepted("STOP-2", "pending_replace")).await;
        assert_eq!(
            stop_row(&w).await,
            ("replace_pending".into(), 40, 40, Some("STOP-2".into()))
        );
        assert_eq!(confirmed(&w).await, 40);

        // A lookup while the venue still has the old order pending_replace changes nothing.
        let client = stop_client(&w).await;
        let pending = order(&client, "STOP-1", "pending_replace", 40);
        lookup(&w, "protective", Some(pending), true, epoch).await;
        assert_eq!(stop_row(&w).await.0, "replace_pending");
        assert_eq!(confirmed(&w).await, 40);

        // The venue confirms: the new order works 15 under its own id.
        let done = order(&client, "STOP-2", "new", 15);
        lookup(&w, "protective", Some(done), true, epoch).await;
        assert_eq!(
            stop_row(&w).await,
            ("acknowledged".into(), 15, 15, Some("STOP-2".into()))
        );
        assert_eq!(confirmed(&w).await, 15);
    }

    /// The simulator finishes a replace at once (`replaced`): confirmed on the answer, and the
    /// stored id follows the venue's.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_finished_replace_is_confirmed_on_the_answer(owner: PgPool) {
        let w = world(owner).await;
        let (_, _, c) = shrink_claimed(&w).await;
        record(&w, &c, accepted("STOP-2", "replaced")).await;
        assert_eq!(
            stop_row(&w).await,
            ("acknowledged".into(), 15, 15, Some("STOP-2".into()))
        );
        assert_eq!(confirmed(&w).await, 15);
    }

    /// R2-10: a replace that was to grow the stop and that the venue refused after taking it
    /// leaves the venue's quantity in force and the position uncovered.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_refused_growth_found_by_lookup_is_uncovered(owner: PgPool) {
        let w = world(owner).await;
        let (run, entry, epoch) = protected(&w, 16).await;
        assert_eq!(
            book(&w, &fill(&entry.client, "E2", 24, 13)).await,
            BookOutcome::Booked
        );
        supervise(&w, &run, None).await;
        let c = claim(&w, epoch).await.expect("grow claim");
        assert_eq!(
            (c.event_type.as_str(), c.request.qty),
            ("replace.requested", 40)
        );
        record(&w, &c, accepted("STOP-2", "pending_replace")).await;
        assert_eq!(confirmed(&w).await, 16);

        // order_replace_rejected: the old order works on at 16.
        let client = stop_client(&w).await;
        lookup(
            &w,
            "protective",
            Some(order(&client, "STOP-1", "new", 16)),
            true,
            epoch,
        )
        .await;
        assert_eq!(
            stop_row(&w).await,
            ("acknowledged".into(), 16, 16, Some("STOP-1".into()))
        );
        assert_eq!(confirmed(&w).await, 16);
        assert!(w
            .open_breaks()
            .await
            .iter()
            .any(|(kind, _)| kind == "uncovered_quantity"));
    }
}

mod raised_stop {
    use super::*;
    use brokers::BrokerError;

    async fn stop_prices(w: &World) -> (rust_decimal::Decimal, Option<rust_decimal::Decimal>) {
        sqlx::query_as(
            "SELECT stop_usd, limit_usd FROM desk.order_intent WHERE kind = 'protective'",
        )
        .fetch_one(&w.owner)
        .await
        .expect("prices")
    }

    /// A raised trigger written to the row goes out with the replace (R2-12); when the venue
    /// refuses the replace, the row takes back the trigger the venue still works, so the books
    /// never show a stop the broker does not hold.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_refused_raise_puts_back_the_trigger_the_venue_works(owner: PgPool) {
        let w = world(owner).await;
        let (run, _, epoch) = protected(&w, 40).await;
        let (working, _) = stop_prices(&w).await;
        // What the supervisor does to raise the stop: the new trigger on the row, then a replace.
        sqlx::query("UPDATE desk.order_intent SET stop_usd = 49.80 WHERE kind = 'protective'")
            .execute(&w.owner)
            .await
            .expect("raise");
        sqlx::query("UPDATE desk.run_clock SET bar = 19")
            .execute(&w.owner)
            .await
            .expect("bar");
        supervise(&w, &run, Some(19)).await;
        let c = claim(&w, epoch).await.expect("replace claim");
        assert_eq!(c.event_type, "replace.requested");
        assert_eq!(c.request.stop_price, Some(dec("49.80")));

        record(
            &w,
            &c,
            CommandOutcome::Rejected {
                error: BrokerError::Rejected {
                    code: "42210000".into(),
                    message: "stop price would trigger immediately".into(),
                },
                response_digest: None,
            },
        )
        .await;
        // The worker looks the order up after a refused replace.
        let client = stop_client(&w).await;
        let venue = BrokerOrder {
            stop_price: Some(working),
            ..order(&client, "STOP-1", "new", 40)
        };
        lookup(&w, "protective", Some(venue), true, epoch).await;
        assert_eq!(stop_prices(&w).await, (working, None));
        assert_eq!(stop_row(&w).await.0, "acknowledged");
    }
}

mod cancel {
    use super::*;

    const ENTRY_STATE: &str = "SELECT state FROM desk.order_intent WHERE kind = 'entry'";
    const RESERVATION: &str =
        "SELECT r.state FROM desk.risk_reservation r JOIN desk.order_intent i USING (intent_id)
          WHERE i.kind = 'entry'";

    async fn cancel_claimed(w: &World) -> (i64, ClaimedIntent, Entry) {
        let epoch = writer(w).await;
        let run = w.run(2001, 11, "approved").await;
        let entry = w.entry(&run).await;
        let c = claim(w, epoch).await.expect("entry claim");
        record(w, &c, accepted("ENTRY-1", "new")).await;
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
        let c = claim(w, epoch).await.expect("cancel claim");
        (epoch, c, entry)
    }

    /// R2-2: Alpaca's 204 is a request. The entry stays `cancel_pending` with its reservation
    /// held; a fill that arrives afterwards books against it; only the venue's `canceled` ends it.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_cancel_the_venue_took_is_pending_until_confirmed(owner: PgPool) {
        let w = world(owner).await;
        let (epoch, c, entry) = cancel_claimed(&w).await;
        record(&w, &c, accepted("ENTRY-1", "pending_cancel")).await;
        assert_eq!(w.text(ENTRY_STATE).await, "cancel_pending");
        assert_eq!(w.text(RESERVATION).await, "held");

        // The venue still reports pending_cancel: nothing changes.
        let pending = order(&entry.client, "ENTRY-1", "pending_cancel", 40);
        lookup(&w, "entry", Some(pending), true, epoch).await;
        assert_eq!(w.text(ENTRY_STATE).await, "cancel_pending");

        // A fill 200 ms after the 204 is booked and keeps the order.
        assert_eq!(
            book(&w, &fill(&entry.client, "E1", 10, 12)).await,
            BookOutcome::Booked
        );
        assert_eq!(w.text(ENTRY_STATE).await, "cancel_pending");

        // The venue reports it canceled: the rest is released.
        let done = BrokerOrder {
            filled_qty: 10,
            ..order(&entry.client, "ENTRY-1", "canceled", 40)
        };
        lookup(&w, "entry", Some(done), true, epoch).await;
        assert_eq!(w.text(ENTRY_STATE).await, "canceled");
        assert_eq!(w.text(RESERVATION).await, "released");
    }

    /// The simulator cancels at once (`canceled`): ended on the answer, as before.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_finished_cancel_ends_the_order_on_the_answer(owner: PgPool) {
        let w = world(owner).await;
        let (_, c, _) = cancel_claimed(&w).await;
        record(&w, &c, accepted("ENTRY-1", "canceled")).await;
        assert_eq!(w.text(ENTRY_STATE).await, "canceled");
        assert_eq!(w.text(RESERVATION).await, "released");
    }
}

mod unknown {
    use super::*;

    /// R2-3: a stop whose submission is unknown and that the venue does not know is sent again
    /// under the same client id when the venue deduplicates client ids (Alpaca now does), instead
    /// of freezing every sell of the run for good.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_unknown_stop_not_found_is_resent_at_a_deduplicating_venue(owner: PgPool) {
        let w = world(owner).await;
        let epoch = writer(&w).await;
        let run = w.run(2001, 11, "approved").await;
        let entry = w.entry(&run).await;
        let c = claim(&w, epoch).await.expect("entry claim");
        record(&w, &c, accepted("ENTRY-1", "new")).await;
        book(&w, &fill(&entry.client, "E1", 40, 12)).await;
        supervise(&w, &run, None).await;
        let stop = claim(&w, epoch).await.expect("stop");
        record(
            &w,
            &stop,
            CommandOutcome::Unknown {
                reason: "connection reset".into(),
                response_digest: None,
            },
        )
        .await;
        assert_eq!(stop_row(&w).await.0, "submission_unknown");
        let alpaca = brokers::capabilities_for(
            domain::enums::GatewayKind::AlpacaPaper,
            domain::enums::Environment::Paper,
        );
        assert!(alpaca.idempotent_client_order_id);
        assert_eq!(
            lookup(
                &w,
                "protective",
                None,
                alpaca.idempotent_client_order_id,
                epoch
            )
            .await,
            Resolution::Resend
        );
        let again = claim(&w, epoch).await.expect("stop sent again");
        assert_eq!(again.event_type, "protective.ready");
        assert_eq!(again.request.client_order_id, stop.request.client_order_id);
    }
    /// An entry at a real venue is not resent on "not found": the venue may be behind, and its
    /// capital stays held until a lookup finds the order.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_unknown_alpaca_entry_is_never_resent(owner: PgPool) {
        let w = world(owner).await;
        let epoch = writer(&w).await;
        let run = w.run(2001, 11, "approved").await;
        w.entry(&run).await;
        sqlx::query("UPDATE desk.order_intent SET gateway = 'alpaca_paper'")
            .execute(&w.owner)
            .await
            .expect("gateway");
        let c = claim(&w, epoch).await.expect("entry claim");
        record(
            &w,
            &c,
            CommandOutcome::Unknown {
                reason: "timeout".into(),
                response_digest: None,
            },
        )
        .await;
        assert_eq!(
            lookup(&w, "entry", None, true, epoch).await,
            Resolution::StillUnknown
        );
        assert!(claim(&w, epoch).await.is_none());
    }
}

mod async_rejection {
    use super::*;

    /// R2-14: a stop the venue rejects after accepting it counts as a protection rejection and
    /// opens the uncovered path, as a synchronous rejection does.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_stop_rejected_after_acceptance_is_uncovered_and_counted(owner: PgPool) {
        let w = world(owner).await;
        let (_, _, epoch) = protected(&w, 40).await;
        let client = stop_client(&w).await;
        lookup(
            &w,
            "protective",
            Some(order(&client, "STOP-1", "rejected", 40)),
            true,
            epoch,
        )
        .await;
        assert_eq!(stop_row(&w).await.0, "rejected");
        assert!(w
            .open_breaks()
            .await
            .iter()
            .any(|(kind, _)| kind == "uncovered_quantity"));
        assert_eq!(
            w.count(
                "SELECT count(*) FROM desk.dispatch_attempt
                  WHERE event_type = 'protective.ready' AND outcome = 'rejected'
                    AND native_status = 'venue_rejected:rejected'"
            )
            .await,
            1
        );
    }
}

mod authority {
    use super::*;

    async fn automatic(w: &World, entry: &Entry) -> bool {
        storage::dispatch::entry_is_automatic(&w.pool, w.tenant(), entry.id)
            .await
            .expect("read")
    }

    async fn approve(w: &World, run: &Run, actor: Option<uuid::Uuid>, disposition: &str) {
        sqlx::query(
            "INSERT INTO desk.approval (tenant_id, approval_id, decision_id, account_id,
                environment, actor_user_id, proposal_digest, expires_at, disposition)
             VALUES ($1, gen_random_uuid(), $2, $3, 'paper', $4, 'sha256:x', now(), $5)",
        )
        .bind(w.tenant().as_uuid())
        .bind(run.decision)
        .bind(w.account().as_uuid())
        .bind(actor)
        .bind(disposition)
        .execute(&w.owner)
        .await
        .expect("approval");
    }

    /// R1-4c: an entry authorised by mandate authority stays automatic at send time; only a
    /// human approval makes it a reviewed entry.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_entry_is_automatic_unless_a_human_approved_it(owner: PgPool) {
        let w = world(owner).await;
        let run = w.run(2001, 11, "auto_authorized").await;
        let entry = w.entry(&run).await;
        assert!(
            automatic(&w, &entry).await,
            "no approval reads as automatic"
        );
        approve(&w, &run, None, "mandate_authorized").await;
        assert!(automatic(&w, &entry).await);

        // A human approved it (an approval with an actor).
        sqlx::query(
            "UPDATE desk.approval SET disposition = 'approved', actor_user_id = gen_random_uuid()",
        )
        .execute(&w.owner)
        .await
        .expect("approve");
        assert!(!automatic(&w, &entry).await);
    }
}

mod market_entry_quote {
    use super::*;

    /// R3-4, fail closed: with no fresh quote for the entry's symbol the send is refused.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_entry_without_a_fresh_quote_is_refused(owner: PgPool) {
        let w = world(owner).await;
        let epoch = writer(&w).await;
        let run = w.run(2001, 11, "approved").await;
        w.entry(&run).await;
        let c = claim(&w, epoch).await.expect("entry claim");
        let refusal =
            storage::dispatch::market_entry_refusal(&w.pool, w.tenant(), &c, chrono::Utc::now())
                .await
                .expect("read");
        assert_eq!(refusal, Some("local:stale_market_data"));
    }
}
