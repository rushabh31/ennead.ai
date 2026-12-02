//! Fix wave PRT: a pending stop replace keeps booking fills at the size the venue still works,
//! and protective orders follow the mandate's stop policy (CA-09).
#[path = "b1/support.rs"]
mod support;

use brokers::{BrokerError, BrokerFill, BrokerOrder, CommandOutcome};
use execution::Side;
use sqlx::PgPool;
use storage::booking::BookOutcome;
use storage::dispatch::ClaimedIntent;
use storage::testkit::role_pool;
use support::*;

fn fill(client: &str, id: &str, side: Side, qty: i64, bar: u32) -> BrokerFill {
    BrokerFill {
        execution_id: id.into(),
        client_order_id: Some(client.into()),
        side,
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

fn accepted(id: &str) -> CommandOutcome {
    CommandOutcome::Accepted {
        broker_order_id: id.into(),
        native_status: "accepted".into(),
        response_digest: "sha256:r".into(),
    }
}

fn rejected() -> CommandOutcome {
    CommandOutcome::Rejected {
        error: BrokerError::Rejected {
            code: "rejected:not_replaceable".into(),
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

async fn supervise(w: &World, run: &Run, close_of: Option<u32>) -> usize {
    storage::positions::supervise_wall(&w.pool, w.tenant(), run.id, close_of, chrono::Utc::now())
        .await
        .expect("supervise")
}

/// `(state, quantity, filled, leaves)` of the protective order.
async fn stop_row(w: &World) -> (String, i64, i64, i64) {
    sqlx::query_as(
        "SELECT state, quantity, filled_qty, leaves_qty FROM desk.order_intent
          WHERE kind = 'protective'",
    )
    .fetch_one(&w.owner)
    .await
    .expect("stop")
}

fn row(state: &str, quantity: i64, filled: i64, leaves: i64) -> (String, i64, i64, i64) {
    (state.into(), quantity, filled, leaves)
}

async fn stop_client(w: &World) -> String {
    w.text("SELECT client_order_id FROM desk.order_intent WHERE kind = 'protective'")
        .await
}

async fn held(w: &World) -> i64 {
    w.count("SELECT held_qty FROM desk.position_episode").await
}

/// A run at bar 11 whose entry for 40 is acknowledged and has bought `qty`.
async fn bought(w: &World, qty: i64) -> (Run, Entry, i64) {
    let epoch = writer(w).await;
    let run = w.run(2001, 11, "approved").await;
    let entry = w.entry(&run).await;
    let claimed = claim(w, epoch).await.expect("entry claim");
    record(w, &claimed, accepted("SIM-1")).await;
    let e1 = fill(&entry.client, "E1", Side::Buy, qty, 12);
    assert_eq!(book(w, &e1).await, BookOutcome::Booked);
    (run, entry, epoch)
}

/// `bought`, plus the protective stop working at the venue.
async fn protected(w: &World, qty: i64) -> (Run, Entry, i64) {
    let (run, entry, epoch) = bought(w, qty).await;
    supervise(w, &run, None).await;
    let stop = claim(w, epoch).await.expect("stop");
    assert_eq!(stop.request.qty, qty);
    record(w, &stop, accepted("SIM-2")).await;
    (run, entry, epoch)
}

/// A 40-share stop with the scale-out's replace (to 15) queued behind it.
async fn shrinking(w: &World) -> (Run, i64) {
    let (run, _, epoch) = protected(w, 40).await;
    sqlx::query("UPDATE desk.run_clock SET bar = 19")
        .execute(&w.owner)
        .await
        .expect("bar");
    supervise(w, &run, Some(19)).await;
    (run, epoch)
}

mod pending_replace {
    use super::*;

    async fn no_mismatch(w: &World) {
        assert_eq!(
            w.count(
                "SELECT count(*) FROM desk.reconciliation_break WHERE kind = 'position_mismatch'"
            )
            .await,
            0
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_fill_at_the_old_size_is_booked_while_the_replace_is_in_flight(owner: PgPool) {
        let w = world(owner).await;
        let (run, epoch) = shrinking(&w).await;
        let replace = claim(&w, epoch).await.expect("replace");
        assert_eq!(replace.event_type, "replace.requested");
        assert_eq!(replace.request.qty, 15);
        let s1 = fill(&stop_client(&w).await, "S1", Side::Sell, 40, 20);
        assert_eq!(book(&w, &s1).await, BookOutcome::Booked);
        no_mismatch(&w).await;
        assert_eq!(held(&w).await, 0);
        record(&w, &replace, rejected()).await;
        assert_eq!(stop_row(&w).await, row("filled", 40, 40, 0));
        supervise(&w, &run, None).await;
        // The queued exit has nothing left to sell.
        while let Some(c) = claim(&w, epoch).await {
            assert_eq!(c.event_type, "cancel.requested");
            record(&w, &c, accepted("SIM-3")).await;
        }
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_fill_at_the_old_size_is_booked_before_the_replace_is_sent(owner: PgPool) {
        let w = world(owner).await;
        shrinking(&w).await;
        assert_eq!(stop_row(&w).await, row("replace_pending", 40, 0, 40));
        let s1 = fill(&stop_client(&w).await, "S1", Side::Sell, 40, 20);
        assert_eq!(book(&w, &s1).await, BookOutcome::Booked);
        no_mismatch(&w).await;
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_stop_shrinks_only_when_the_replace_is_acknowledged(owner: PgPool) {
        let w = world(owner).await;
        let (_, epoch) = shrinking(&w).await;
        let replace = claim(&w, epoch).await.expect("replace");
        let s1 = fill(&stop_client(&w).await, "S1", Side::Sell, 10, 20);
        assert_eq!(book(&w, &s1).await, BookOutcome::Booked);
        assert_eq!(stop_row(&w).await, row("replace_pending", 40, 10, 30));
        record(&w, &replace, accepted("SIM-2")).await;
        assert_eq!(stop_row(&w).await, row("partially_filled", 15, 10, 5));
        assert_eq!(
            w.text("SELECT confirmed_protective_qty::text FROM desk.position_episode")
                .await,
            "5"
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_ack_after_a_larger_fill_closes_the_stop_at_what_it_filled(owner: PgPool) {
        let w = world(owner).await;
        let (_, epoch) = shrinking(&w).await;
        let replace = claim(&w, epoch).await.expect("replace");
        let s1 = fill(&stop_client(&w).await, "S1", Side::Sell, 20, 20);
        assert_eq!(book(&w, &s1).await, BookOutcome::Booked);
        record(&w, &replace, accepted("SIM-2")).await;
        assert_eq!(stop_row(&w).await, row("filled", 20, 20, 0));
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_rejected_shrink_leaves_the_stop_as_the_venue_works_it(owner: PgPool) {
        let w = world(owner).await;
        let (_, epoch) = shrinking(&w).await;
        let replace = claim(&w, epoch).await.expect("replace");
        record(&w, &replace, rejected()).await;
        assert_eq!(stop_row(&w).await, row("acknowledged", 40, 0, 40));
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_replace_nothing_wants_any_more_is_not_sent(owner: PgPool) {
        let w = world(owner).await;
        let (run, epoch) = shrinking(&w).await;
        // The old stop sells 15: the queued exit of 25 now covers everything still held.
        let s1 = fill(&stop_client(&w).await, "S1", Side::Sell, 15, 20);
        assert_eq!(book(&w, &s1).await, BookOutcome::Booked);
        assert!(claim(&w, epoch).await.is_none());
        assert_eq!(stop_row(&w).await, row("partially_filled", 40, 15, 25));
        supervise(&w, &run, None).await;
        let next = claim(&w, epoch).await.expect("cancel");
        assert_eq!(next.event_type, "cancel.requested");
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_lookup_takes_the_venue_quantity(owner: PgPool) {
        let w = world(owner).await;
        let (_, epoch) = shrinking(&w).await;
        let replace = claim(&w, epoch).await.expect("replace");
        let found = BrokerOrder {
            client_order_id: replace.request.client_order_id.clone(),
            broker_order_id: "SIM-2".into(),
            status: "accepted".into(),
            qty: 15,
            filled_qty: 0,
            stop_price: None,
            limit_price: None,
            symbol: None,
        };
        storage::dispatch::apply_lookup(
            &w.pool,
            w.tenant(),
            w.account(),
            replace.intent_id,
            Some(&found),
            true,
            epoch,
        )
        .await
        .expect("lookup");
        assert_eq!(stop_row(&w).await, row("acknowledged", 15, 0, 15));
    }

    /// A 16-share stop with the replace to 40 claimed.
    async fn growing(w: &World) -> ClaimedIntent {
        let (run, entry, epoch) = protected(w, 16).await;
        let e2 = fill(&entry.client, "E2", Side::Buy, 24, 13);
        assert_eq!(book(w, &e2).await, BookOutcome::Booked);
        supervise(w, &run, None).await;
        assert_eq!(stop_row(w).await, row("replace_pending", 16, 0, 16));
        let replace = claim(w, epoch).await.expect("replace");
        assert_eq!(replace.request.qty, 40);
        replace
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_fill_at_the_new_larger_size_is_booked_before_the_ack(owner: PgPool) {
        let w = world(owner).await;
        growing(&w).await;
        let s1 = fill(&stop_client(&w).await, "S1", Side::Sell, 40, 14);
        assert_eq!(book(&w, &s1).await, BookOutcome::Booked);
        no_mismatch(&w).await;
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_rejected_growth_returns_to_the_confirmed_quantity(owner: PgPool) {
        let w = world(owner).await;
        let replace = growing(&w).await;
        record(&w, &replace, rejected()).await;
        assert_eq!(stop_row(&w).await, row("acknowledged", 16, 0, 16));
    }
}

mod stop_policy {
    use super::*;

    /// The protective request for 40 shares under a mandate with `field` set, on `gateway`.
    async fn placed(owner: PgPool, field: Option<(&str, &str)>, gateway: &str) -> ClaimedIntent {
        let w = world(owner).await;
        if let Some((name, value)) = field {
            sqlx::query(
                "UPDATE desk.mandate_version
                    SET policy = jsonb_set(policy, ARRAY[$1], to_jsonb($2::text))",
            )
            .bind(name)
            .bind(value)
            .execute(&w.owner)
            .await
            .expect("policy");
        }
        let (run, _, epoch) = bought(&w, 40).await;
        sqlx::query("UPDATE desk.order_intent SET gateway = $1")
            .bind(gateway)
            .execute(&w.owner)
            .await
            .expect("gateway");
        supervise(&w, &run, None).await;
        claim(&w, epoch).await.expect("stop")
    }

    fn assert_plain_stop(stop: &ClaimedIntent) {
        assert_eq!(stop.request.order_type, "stop");
        assert_eq!(stop.request.stop_price, Some(dec("49.50")));
        assert_eq!(stop.request.limit_price, None);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_default_policy_places_the_native_stop(owner: PgPool) {
        assert_plain_stop(&placed(owner, None, "simulator").await);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_limit_offset_places_a_stop_limit_where_the_venue_has_one(owner: PgPool) {
        let offset = Some(("protective_limit_offset", "0.10"));
        let stop = placed(owner, offset, "alpaca_paper").await;
        assert_eq!(stop.request.order_type, "stop_limit");
        assert_eq!(stop.request.stop_price, Some(dec("49.50")));
        assert_eq!(stop.request.limit_price, Some(dec("49.40")));
    }

    // The simulator claims no stop-limit, bracket, trailing or bid trigger. An entry that got
    // through admission anyway is still protected, by the plain native stop.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_simulator_has_no_stop_limit(owner: PgPool) {
        let offset = Some(("protective_limit_offset", "0.10"));
        assert_plain_stop(&placed(owner, offset, "simulator").await);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_simulator_has_no_bracket(owner: PgPool) {
        let bracket = Some(("stop_type", "native_bracket"));
        assert_plain_stop(&placed(owner, bracket, "simulator").await);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_simulator_has_no_trailing_stop(owner: PgPool) {
        let trailing = Some(("trailing_distance", "0.25"));
        assert_plain_stop(&placed(owner, trailing, "simulator").await);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_simulator_has_no_bid_trigger(owner: PgPool) {
        let bid = Some(("trigger_reference", "bid"));
        assert_plain_stop(&placed(owner, bid, "simulator").await);
    }
}

/// Spec ch.8: new exposure resumes only after the books balance.
mod resume {
    use super::*;
    use domain::error::ErrorCode;
    use storage::decisions::PrincipalCtx;
    use storage::StorageError;

    async fn set(w: &World, pool: &PgPool, pause: bool, key: &str) -> Result<(), StorageError> {
        let who = PrincipalCtx {
            tenant: w.tenant(),
            user: Some(w.seed.ids.user),
        };
        storage::orders::pause_account(pool, &who, w.account(), "check", key, pause)
            .await
            .map(|_| ())
    }

    async fn add_cash(w: &World, amount: &str) {
        sqlx::query(
            "UPDATE desk.account SET available_usd = available_usd + $2::numeric
                      WHERE account_id = $1",
        )
        .bind(w.account().as_uuid())
        .bind(amount)
        .execute(&w.owner)
        .await
        .expect("cash");
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn is_refused_while_the_books_do_not_balance_even_with_no_break_open(owner: PgPool) {
        let w = world(owner).await;
        let api = role_pool(&w.owner, "desk_api").await;
        set(&w, &api, true, "pause-0001").await.expect("pause");
        // As after a write-off: the difference remains, its break is resolved.
        add_cash(&w, "1.00").await;
        assert!(w.open_breaks().await.is_empty());

        let refused = set(&w, &api, false, "resume-0001").await;
        let Err(StorageError::Api(error)) = refused else {
            panic!("resumed on unbalanced books: {refused:?}");
        };
        assert_eq!(error.code, ErrorCode::Paused);
        assert_eq!(
            w.open_breaks().await,
            vec![("cash_mismatch".into(), "critical".into())]
        );
        assert_eq!(
            w.text("SELECT paused::text FROM desk.account WHERE paused")
                .await,
            "true"
        );

        add_cash(&w, "-1.00").await;
        // The sweep of the next attempt settles its own break.
        set(&w, &api, false, "resume-0002").await.expect("resume");
        assert!(w.open_breaks().await.is_empty());
    }
}
