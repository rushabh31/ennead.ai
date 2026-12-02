//! Task B1: T2, T3, supervision, clock, reconciliation and the writer lease. Module names match
//! the acceptance filters.
#[path = "b1/support.rs"]
mod support;

use brokers::{BrokerFill, BrokerOrder, CommandOutcome};
use execution::Side;
use sqlx::PgPool;
use storage::StorageError;
use support::*;

fn fill(client: &str, id: &str, side: Side, qty: i64, price: &str, bar: u32) -> BrokerFill {
    BrokerFill {
        execution_id: id.into(),
        client_order_id: Some(client.into()),
        side,
        qty,
        price: dec(price),
        fee: dec("0.10"),
        venue_time: at(bar),
        raw_digest: "sha256:raw".into(),
        symbol: None,
    }
}

async fn book(w: &World, f: &BrokerFill) -> storage::booking::BookOutcome {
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

async fn writer(w: &World) -> i64 {
    storage::lease::acquire(&w.pool, w.tenant(), w.account(), World::ENV, "w1")
        .await
        .expect("lease")
}

async fn claim(w: &World, epoch: i64) -> Option<storage::dispatch::ClaimedIntent> {
    storage::dispatch::claim_next(&w.pool, w.tenant(), w.account(), "w1", epoch)
        .await
        .expect("claim")
}

async fn record(w: &World, c: &storage::dispatch::ClaimedIntent, o: CommandOutcome) {
    storage::dispatch::record_outcome(&w.pool, w.tenant(), c, &o)
        .await
        .expect("record")
}

/// A run at bar 11 whose entry is acknowledged by the venue.
async fn acknowledged(w: &World, number: u32) -> (Run, Entry, i64) {
    let epoch = writer(w).await;
    let run = w.run(number, 11, "approved").await;
    let entry = w.entry(&run).await;
    let claimed = claim(w, epoch).await.expect("entry claim");
    record(w, &claimed, accepted("SIM-1")).await;
    (run, entry, epoch)
}

async fn supervise(w: &World, run: &Run, close_of: Option<u32>) -> usize {
    storage::positions::supervise(&w.pool, w.tenant(), run.id, close_of)
        .await
        .expect("supervise")
}

/// Claims and accepts everything that may be sent, returning `(command, qty)`.
async fn send_all(w: &World, epoch: i64) -> Vec<(String, i64)> {
    let mut sent = Vec::new();
    while let Some(c) = claim(w, epoch).await {
        sent.push((c.event_type.clone(), c.request.qty));
        record(w, &c, accepted(&format!("V-{}", c.intent_id))).await;
        assert!(sent.len() < 10);
    }
    sent
}

async fn set_bar(w: &World, run: &Run, bar: i32) {
    sqlx::query("UPDATE desk.run_clock SET bar = $2 WHERE run_id = $1")
        .bind(run.id.as_uuid())
        .bind(bar)
        .execute(&w.owner)
        .await
        .expect("bar");
}

async fn client_of(w: &World, kind: &str) -> String {
    w.text(&format!(
        "SELECT client_order_id FROM desk.order_intent WHERE kind = '{kind}'
          ORDER BY created_at DESC LIMIT 1"
    ))
    .await
}

mod lease {
    use super::*;

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn acquiring_fences_the_previous_owner(owner: PgPool) {
        let w = world(owner).await;
        let first = writer(&w).await;
        let second = writer(&w).await;
        assert_eq!(second, first + 1);
        assert_eq!(w.epoch().await, second);
        storage::lease::verify(&w.pool, w.tenant(), w.account(), second)
            .await
            .expect("current");
        let stale = storage::lease::verify(&w.pool, w.tenant(), w.account(), first).await;
        assert!(matches!(stale, Err(StorageError::Fenced)), "{stale:?}");
    }
}

mod dispatch {
    use super::*;
    use storage::dispatch::{Recheck, Resolution};

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_fixture_entry_waits_for_the_resume_bar(owner: PgPool) {
        let w = world(owner).await;
        let epoch = writer(&w).await;
        let run = w.run(2001, 10, "auto_authorized").await;
        let entry = w.entry(&run).await;
        assert!(claim(&w, epoch).await.is_none());
        set_bar(&w, &run, 11).await;
        let c = claim(&w, epoch).await.expect("claimable at bar 11");
        assert_eq!(c.intent_id, entry.id);
        assert_eq!(
            (c.request.qty, c.request.limit_price),
            (40, Some(dec("50.05")))
        );
        assert_eq!(c.request.symbol, "KITE");
        assert!(claim(&w, epoch).await.is_none(), "in flight");
        record(&w, &c, accepted("SIM-1")).await;
        assert_eq!(
            w.text("SELECT state FROM desk.order_intent").await,
            "acknowledged"
        );
        assert_eq!(
            w.text("SELECT status FROM desk.workflow_run").await,
            "Accepted"
        );
        let tape = w.tape(&run).await;
        assert_eq!((tape[0].0, tape[0].2.as_str()), (11, "Entry submitted"));
        assert_eq!(
            tape[0].3,
            "Paper gateway accepted a limit order for 40 shares. Acknowledgement precedes any change in position."
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_stale_epoch_is_fenced_at_claim_recheck_and_record(owner: PgPool) {
        let w = world(owner).await;
        let old = writer(&w).await;
        let run = w.run(2001, 11, "approved").await;
        w.entry(&run).await;
        let c = claim(&w, old).await.expect("claim");
        writer(&w).await;
        let claimed =
            storage::dispatch::claim_next(&w.pool, w.tenant(), w.account(), "w1", old).await;
        assert!(matches!(claimed, Err(StorageError::Fenced)));
        let recheck = storage::dispatch::recheck(&w.pool, w.tenant(), &c).await;
        assert!(matches!(recheck, Err(StorageError::Fenced)));
        let record =
            storage::dispatch::record_outcome(&w.pool, w.tenant(), &c, &accepted("SIM-1")).await;
        assert!(matches!(record, Err(StorageError::Fenced)));
        assert_eq!(
            w.text("SELECT state FROM desk.order_intent").await,
            "submitting"
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn pause_and_egress_hold_the_entry(owner: PgPool) {
        let w = world(owner).await;
        let epoch = writer(&w).await;
        let run = w.run(2001, 11, "approved").await;
        w.entry(&run).await;
        let c = claim(&w, epoch).await.expect("claim");
        sqlx::query("UPDATE desk.account SET paused = true")
            .execute(&w.owner)
            .await
            .unwrap();
        let held = storage::dispatch::recheck(&w.pool, w.tenant(), &c)
            .await
            .unwrap();
        assert_eq!(held, Recheck::Held);
        assert!(claim(&w, epoch).await.is_none());
        assert_eq!(w.text("SELECT state FROM desk.order_intent").await, "ready");
        assert_eq!(w.cash().await.1, dec("2003.00"), "reservation kept");
        sqlx::query("UPDATE desk.account SET paused = false, egress_enabled = false")
            .execute(&w.owner)
            .await
            .unwrap();
        assert!(claim(&w, epoch).await.is_none());
        sqlx::query("UPDATE desk.account SET egress_enabled = true")
            .execute(&w.owner)
            .await
            .unwrap();
        let c = claim(&w, epoch).await.expect("resumed");
        assert_eq!(c.attempt_no, 2);
        let ok = storage::dispatch::recheck(&w.pool, w.tenant(), &c)
            .await
            .unwrap();
        assert_eq!(ok, Recheck::Proceed);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_expired_entry_releases_account_and_allocation(owner: PgPool) {
        let w = world(owner).await;
        let before = w.allocation().await;
        let epoch = writer(&w).await;
        let run = w.run(2001, 11, "approved").await;
        w.entry(&run).await;
        sqlx::query("UPDATE desk.order_intent SET expires_at = clock_timestamp() - interval '1 s'")
            .execute(&w.owner)
            .await
            .unwrap();
        let c = claim(&w, epoch).await.expect("claimed to be disposed of");
        let result = storage::dispatch::recheck(&w.pool, w.tenant(), &c)
            .await
            .unwrap();
        assert_eq!(result, Recheck::Expired);
        assert_eq!(
            w.text("SELECT state FROM desk.order_intent").await,
            "expired"
        );
        assert_eq!(
            w.text("SELECT state FROM desk.risk_reservation").await,
            "released"
        );
        assert_eq!(w.cash().await, (dec("25884.60"), dec("0")));
        assert_eq!(w.allocation().await, before);
        assert!(claim(&w, epoch).await.is_none());
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_revoked_mandate_revision_rejects_the_entry(owner: PgPool) {
        let w = world(owner).await;
        let epoch = writer(&w).await;
        let run = w.run(2001, 11, "approved").await;
        w.entry(&run).await;
        let c = claim(&w, epoch).await.expect("claim");
        sqlx::query("UPDATE desk.mandate SET active_revision = NULL")
            .execute(&w.owner)
            .await
            .unwrap();
        let result = storage::dispatch::recheck(&w.pool, w.tenant(), &c)
            .await
            .unwrap();
        assert_eq!(result, Recheck::Revoked);
        assert_eq!(
            w.text("SELECT state FROM desk.order_intent").await,
            "rejected"
        );
        assert_eq!(w.cash().await.1, dec("0"));
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_rejected_entry_releases_its_reservation(owner: PgPool) {
        let w = world(owner).await;
        let epoch = writer(&w).await;
        let run = w.run(2001, 11, "approved").await;
        w.entry(&run).await;
        let c = claim(&w, epoch).await.expect("claim");
        record(
            &w,
            &c,
            CommandOutcome::Rejected {
                error: brokers::BrokerError::Rejected {
                    code: "no_market_data".into(),
                    message: "no".into(),
                },
                response_digest: None,
            },
        )
        .await;
        assert_eq!(
            w.text("SELECT state FROM desk.order_intent").await,
            "rejected"
        );
        assert_eq!(w.cash().await, (dec("25884.60"), dec("0")));
        assert_eq!(w.events(&run, "order.rejected").await, 1);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn unknown_outcomes_hold_the_reservation_and_are_looked_up(owner: PgPool) {
        let w = world(owner).await;
        let epoch = writer(&w).await;
        let run = w.run(2001, 11, "approved").await;
        let entry = w.entry(&run).await;
        let c = claim(&w, epoch).await.expect("claim");
        let unknown = CommandOutcome::Unknown {
            reason: "timeout".into(),
            response_digest: None,
        };
        record(&w, &c, unknown.clone()).await;
        assert_eq!(
            w.text("SELECT state FROM desk.order_intent").await,
            "submission_unknown"
        );
        assert_eq!(w.cash().await.1, dec("2003.00"));
        assert_eq!(
            w.open_breaks().await,
            vec![("unknown_submission".into(), "critical".into())]
        );
        assert!(claim(&w, epoch).await.is_none(), "never resent blindly");
        let unresolved = storage::dispatch::unresolved(&w.pool, w.tenant(), w.account())
            .await
            .unwrap();
        assert_eq!(unresolved.len(), 1);
        assert_eq!(unresolved[0].client_order_id, entry.client);

        let lookup = |found: Option<BrokerOrder>, idempotent| {
            let (pool, tenant, account, id) = (w.pool.clone(), w.tenant(), w.account(), entry.id);
            async move {
                storage::dispatch::apply_lookup(
                    &pool,
                    tenant,
                    account,
                    id,
                    found.as_ref(),
                    idempotent,
                    epoch,
                )
                .await
                .expect("lookup")
            }
        };
        assert_eq!(lookup(None, false).await, Resolution::StillUnknown);
        assert!(claim(&w, epoch).await.is_none());
        assert_eq!(lookup(None, true).await, Resolution::Resend);
        let again = claim(&w, epoch).await.expect("resend");
        assert_eq!(again.request.client_order_id, entry.client);
        record(&w, &again, unknown).await;
        let order = BrokerOrder {
            client_order_id: entry.client.clone(),
            broker_order_id: "SIM-9".into(),
            status: "accepted".into(),
            qty: 40,
            filled_qty: 0,
            stop_price: None,
            limit_price: None,
            symbol: None,
        };
        assert_eq!(lookup(Some(order), true).await, Resolution::Resolved);
        assert_eq!(
            w.text("SELECT state FROM desk.order_intent").await,
            "acknowledged"
        );
        assert_eq!(
            w.text("SELECT broker_order_id FROM desk.order_intent")
                .await,
            "SIM-9"
        );
        assert!(w.open_breaks().await.is_empty());
        assert_eq!(w.events(&run, "order.acknowledged").await, 1);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn commands_left_in_flight_become_unknown(owner: PgPool) {
        let w = world(owner).await;
        let old = writer(&w).await;
        let run = w.run(2001, 11, "approved").await;
        w.entry(&run).await;
        claim(&w, old).await.expect("claim");
        let new = writer(&w).await;
        assert!(claim(&w, new).await.is_none(), "no resend without a lookup");
        let n = storage::dispatch::abandon_in_flight(&w.pool, w.tenant(), w.account(), new - 1)
            .await
            .unwrap();
        assert_eq!(n, 1);
        assert_eq!(
            w.text("SELECT state FROM desk.order_intent").await,
            "submission_unknown"
        );
        assert_eq!(
            w.text("SELECT outcome FROM desk.dispatch_attempt").await,
            "unknown"
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn cancelling_an_unsent_entry_never_reaches_the_venue(owner: PgPool) {
        let w = world(owner).await;
        let epoch = writer(&w).await;
        let run = w.run(2001, 10, "approved").await;
        let entry = w.entry(&run).await;
        sqlx::query(
            "INSERT INTO desk.outbox (tenant_id, account_id, environment, intent_id, event_type)
             SELECT tenant_id, account_id, environment, intent_id, 'cancel.requested'
               FROM desk.order_intent WHERE intent_id = $1",
        )
        .bind(entry.id.as_uuid())
        .execute(&w.owner)
        .await
        .unwrap();
        assert!(claim(&w, epoch).await.is_none());
        assert_eq!(
            w.text("SELECT state FROM desk.order_intent").await,
            "canceled"
        );
        assert_eq!(w.cash().await, (dec("25884.60"), dec("0")));
        assert_eq!(
            w.count("SELECT count(*) FROM desk.dispatch_attempt").await,
            0
        );
        assert_eq!(
            w.count("SELECT count(*) FROM desk.outbox WHERE published_at IS NULL")
                .await,
            0
        );
    }
}

mod booking {
    use super::*;
    use storage::booking::BookOutcome;

    /// accounting.json#reservation_trace, then both exits and the close.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn reservation_trace_and_close(owner: PgPool) {
        let w = world(owner).await;
        let vectors: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../contracts/test-vectors/accounting.json"
            ))
            .unwrap(),
        )
        .unwrap();
        let steps = &vectors["reservation_trace"]["steps"];
        let step = |i: usize, key: &str| dec(steps[i][key].as_str().unwrap());
        let (run, entry, epoch) = acknowledged(&w, 2001).await;
        let allocated = w.allocation().await;
        let check = |i: usize, w: &World| {
            let want = (
                step(i, "remaining"),
                step(i, "account_reserved"),
                step(i, "account_available"),
            );
            let pool = w.owner.clone();
            async move {
                let got: (
                    rust_decimal::Decimal,
                    rust_decimal::Decimal,
                    rust_decimal::Decimal,
                ) = sqlx::query_as(
                    "SELECT v.remaining_usd, a.reserved_usd, a.available_usd
                           FROM desk.risk_reservation v JOIN desk.account a
                          USING (tenant_id, account_id, environment)",
                )
                .fetch_one(&pool)
                .await
                .unwrap();
                assert_eq!(got, want, "step {i}");
            }
        };
        check(0, &w).await;
        let e1 = fill(&entry.client, "E1", Side::Buy, 16, "50.00", 12);
        assert_eq!(book(&w, &e1).await, BookOutcome::Booked);
        check(1, &w).await;
        assert_eq!(w.allocation().await.1, step(1, "account_reserved"));
        assert_eq!(
            w.text("SELECT status FROM desk.workflow_run").await,
            "Partial fill"
        );
        assert_eq!(
            w.count("SELECT count(*) FROM desk.research_job WHERE kind='run.watch'")
                .await,
            1
        );
        let e2 = fill(&entry.client, "E2", Side::Buy, 24, "50.05", 13);
        assert_eq!(book(&w, &e2).await, BookOutcome::Booked);
        // The entry is terminal with E2: the 1.60 remainder is released in the same transaction.
        check(3, &w).await;
        assert_eq!(w.allocation().await, (allocated.0 + dec("1.60"), dec("0")));
        assert_eq!(w.text("SELECT status FROM desk.workflow_run").await, "Open");

        set_bar(&w, &run, 19).await;
        supervise(&w, &run, None).await;
        assert_eq!(
            send_all(&w, epoch).await,
            vec![("protective.ready".into(), 40)]
        );
        supervise(&w, &run, Some(19)).await;
        assert_eq!(
            send_all(&w, epoch).await,
            vec![("replace.requested".into(), 15), ("exit.ready".into(), 25)]
        );
        let x1 = fill(
            &client_of(&w, "exit").await,
            "X1",
            Side::Sell,
            25,
            "50.80",
            20,
        );
        assert_eq!(book(&w, &x1).await, BookOutcome::Booked);
        assert_eq!(w.cash().await.0, step(4, "account_available"));
        assert_eq!(
            w.text("SELECT status FROM desk.workflow_run").await,
            "Exiting"
        );
        set_bar(&w, &run, 22).await;
        supervise(&w, &run, Some(22)).await;
        assert_eq!(
            send_all(&w, epoch).await,
            vec![("cancel.requested".into(), 15), ("exit.ready".into(), 15)]
        );
        set_bar(&w, &run, 23).await;
        let x2 = fill(
            &client_of(&w, "exit").await,
            "X2",
            Side::Sell,
            15,
            "50.60",
            23,
        );
        assert_eq!(book(&w, &x2).await, BookOutcome::Booked);
        assert_eq!(w.cash().await, (step(5, "account_available"), dec("0")));
        assert_eq!(w.allocation().await, (dec("2077.40"), dec("0")));
        assert_eq!(
            w.text("SELECT status FROM desk.workflow_run").await,
            "Closed"
        );
        assert_eq!(
            w.text("SELECT state FROM desk.position_episode").await,
            "closed"
        );
        assert_eq!(
            w.count("SELECT count(*) FROM desk.research_job WHERE kind='run.review'")
                .await,
            1
        );
        assert!(w.count("SELECT count(*) FROM desk.receipt_revision").await >= 1);
        assert!(
            w.open_breaks().await.is_empty(),
            "{:?}",
            w.open_breaks().await
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_duplicate_is_ignored_and_a_conflict_breaks(owner: PgPool) {
        let w = world(owner).await;
        let (run, entry, _) = acknowledged(&w, 2001).await;
        let e2 = fill(&entry.client, "E2", Side::Buy, 24, "50.05", 13);
        assert_eq!(book(&w, &e2).await, BookOutcome::Booked);
        let cash = w.cash().await;
        assert_eq!(book(&w, &e2).await, BookOutcome::Duplicate);
        assert_eq!(w.events(&run, "fill.duplicate").await, 1);
        let unseen =
            storage::booking::unseen(&w.pool, w.tenant(), w.account(), std::slice::from_ref(&e2))
                .await
                .unwrap();
        assert!(unseen.is_empty());
        let conflicting = fill(&entry.client, "E2", Side::Buy, 24, "50.10", 13);
        assert_eq!(book(&w, &conflicting).await, BookOutcome::Conflict);
        assert_eq!(book(&w, &conflicting).await, BookOutcome::Conflict);
        assert_eq!(w.cash().await, cash);
        assert_eq!(w.count("SELECT count(*) FROM desk.execution").await, 1);
        assert_eq!(
            w.open_breaks().await,
            vec![("conflicting_execution".into(), "critical".into())]
        );
        assert_eq!(w.events(&run, "fill.conflict").await, 1);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn overfills_and_unknown_orders_are_quarantined(owner: PgPool) {
        let w = world(owner).await;
        let (_, entry, _) = acknowledged(&w, 2001).await;
        let over = fill(&entry.client, "E9", Side::Buy, 41, "50.00", 12);
        assert_eq!(book(&w, &over).await, BookOutcome::Conflict);
        let external = fill("someone-else", "M1", Side::Buy, 1, "50.00", 12);
        assert_eq!(book(&w, &external).await, BookOutcome::External);
        assert_eq!(book(&w, &external).await, BookOutcome::Duplicate);
        assert_eq!(w.count("SELECT count(*) FROM desk.execution").await, 0);
        assert_eq!(
            w.open_breaks().await,
            vec![
                ("external_activity".into(), "critical".into()),
                ("position_mismatch".into(), "critical".into())
            ]
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_second_session_may_reuse_simulator_execution_ids(owner: PgPool) {
        let w = world(owner).await;
        let (_, first, epoch) = acknowledged(&w, 2001).await;
        assert_eq!(
            book(&w, &fill(&first.client, "E1", Side::Buy, 16, "50.00", 12)).await,
            BookOutcome::Booked
        );
        sqlx::query("UPDATE desk.mandate_allocation SET available_usd = 4000")
            .execute(&w.owner)
            .await
            .unwrap();
        let run = w.run(2002, 11, "approved").await;
        let second = w.entry(&run).await;
        let c = claim(&w, epoch).await.expect("claim");
        record(&w, &c, accepted("SIM-2")).await;
        assert_eq!(
            book(&w, &fill(&second.client, "E1", Side::Buy, 16, "50.00", 12)).await,
            BookOutcome::Booked
        );
        assert_eq!(w.count("SELECT count(*) FROM desk.execution").await, 2);
        assert_eq!(w.count("SELECT count(*) FROM desk.lot").await, 2);
        assert!(w.open_breaks().await.is_empty());
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_fee_correction_is_charged_once(owner: PgPool) {
        let w = world(owner).await;
        let (run, entry, _) = acknowledged(&w, 2001).await;
        book(&w, &fill(&entry.client, "E1", Side::Buy, 16, "50.00", 12)).await;
        let before = (w.cash().await.0, w.allocation().await.0);
        let correct = || {
            storage::booking::book_fee_correction(&w.pool, w.tenant(), run.id, "E1", dec("0.50"))
        };
        assert!(correct().await.unwrap());
        assert!(!correct().await.unwrap());
        assert_eq!(w.cash().await.0, before.0 - dec("0.50"));
        assert_eq!(w.allocation().await.0, before.1 - dec("0.50"));
        assert!(
            w.open_breaks().await.is_empty(),
            "{:?}",
            w.open_breaks().await
        );
    }
}

mod positions {
    use super::*;

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn coverage_counts_only_after_the_ack_and_exits_wait_for_it(owner: PgPool) {
        let w = world(owner).await;
        let (run, entry, epoch) = acknowledged(&w, 2001).await;
        book(&w, &fill(&entry.client, "E1", Side::Buy, 16, "50.00", 12)).await;
        assert_eq!(supervise(&w, &run, Some(12)).await, 1);
        let confirmed = "SELECT confirmed_protective_qty::text FROM desk.position_episode";
        assert_eq!(w.text(confirmed).await, "0");
        assert_eq!(
            supervise(&w, &run, Some(12)).await,
            0,
            "one command at a time"
        );
        let stop = claim(&w, epoch).await.expect("stop");
        assert_eq!(stop.request.order_type, "stop");
        assert_eq!(stop.request.stop_price, Some(dec("49.50")));
        record(&w, &stop, accepted("SIM-2")).await;
        assert_eq!(w.text(confirmed).await, "16");

        book(&w, &fill(&entry.client, "E2", Side::Buy, 24, "50.05", 13)).await;
        supervise(&w, &run, Some(13)).await;
        assert_eq!(
            send_all(&w, epoch).await,
            vec![("replace.requested".into(), 40)]
        );
        assert_eq!(w.text(confirmed).await, "40");

        set_bar(&w, &run, 19).await;
        supervise(&w, &run, Some(19)).await;
        // The exit stays queued until the venue confirms the smaller stop.
        let replace = claim(&w, epoch).await.expect("replace first");
        assert_eq!(replace.event_type, "replace.requested");
        assert!(claim(&w, epoch).await.is_none());
        record(&w, &replace, accepted("SIM-2")).await;
        assert_eq!(send_all(&w, epoch).await, vec![("exit.ready".into(), 25)]);
        assert_eq!(
            supervise(&w, &run, Some(19)).await,
            0,
            "the rule fires once"
        );
        let tape = w.tape(&run).await;
        let scale = tape
            .iter()
            .find(|r| r.2 == "Target 1 reached")
            .expect("tape");
        assert_eq!((scale.0, scale.1, scale.4), (19, 7, 0));
        assert_eq!(
            scale.3,
            "The close reached the $50.75 scale-out threshold. Submitted a paper sell for 25 shares."
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_rejected_exit_is_not_resubmitted_on_the_same_bar(owner: PgPool) {
        let w = world(owner).await;
        let (run, entry, epoch) = acknowledged(&w, 2001).await;
        book(&w, &fill(&entry.client, "E1", Side::Buy, 40, "50.00", 12)).await;
        set_bar(&w, &run, 19).await;
        supervise(&w, &run, Some(19)).await;
        let stop = claim(&w, epoch).await.expect("stop");
        assert_eq!(
            (stop.event_type.as_str(), stop.request.qty),
            ("protective.ready", 15)
        );
        record(&w, &stop, accepted("SIM-2")).await;
        let exit = claim(&w, epoch).await.expect("exit");
        assert_eq!(exit.event_type, "exit.ready");
        record(
            &w,
            &exit,
            CommandOutcome::Rejected {
                error: brokers::BrokerError::Rejected {
                    code: "halted".into(),
                    message: "no".into(),
                },
                response_digest: None,
            },
        )
        .await;
        supervise(&w, &run, Some(19)).await;
        assert_eq!(
            w.count("SELECT count(*) FROM desk.order_intent WHERE kind = 'exit'")
                .await,
            1
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_cancelled_partial_entry_leaves_an_open_position(owner: PgPool) {
        let w = world(owner).await;
        let (_, entry, epoch) = acknowledged(&w, 2001).await;
        book(&w, &fill(&entry.client, "E1", Side::Buy, 16, "50.00", 12)).await;
        sqlx::query(
            "INSERT INTO desk.outbox (tenant_id, account_id, environment, intent_id, event_type)
             SELECT tenant_id, account_id, environment, intent_id, 'cancel.requested'
               FROM desk.order_intent WHERE intent_id = $1",
        )
        .bind(entry.id.as_uuid())
        .execute(&w.owner)
        .await
        .unwrap();
        let cancel = claim(&w, epoch).await.expect("cancel");
        record(&w, &cancel, accepted("SIM-1")).await;
        assert_eq!(
            w.text("SELECT state FROM desk.order_intent").await,
            "canceled"
        );
        assert_eq!(w.text("SELECT status FROM desk.workflow_run").await, "Open");
        // accounting.json#reducer_sequences "cancel after partial fill".
        assert_eq!(w.cash().await, (dec("25884.60") - dec("800.10"), dec("0")));
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_rejected_stop_is_retried_once(owner: PgPool) {
        let w = world(owner).await;
        let (run, entry, epoch) = acknowledged(&w, 2001).await;
        book(&w, &fill(&entry.client, "E1", Side::Buy, 16, "50.00", 12)).await;
        let rejected = CommandOutcome::Rejected {
            error: brokers::BrokerError::Rejected {
                code: "stop_rejected".into(),
                message: "no".into(),
            },
            response_digest: None,
        };
        for _ in 0..2 {
            assert_eq!(supervise(&w, &run, Some(12)).await, 1);
            let c = claim(&w, epoch).await.expect("stop");
            record(&w, &c, rejected.clone()).await;
        }
        assert_eq!(supervise(&w, &run, Some(12)).await, 0);
        assert_eq!(w.events(&run, "protection.uncovered").await, 2);
        assert_eq!(
            w.open_breaks().await,
            vec![("uncovered_quantity".into(), "critical".into())]
        );
    }
}

mod clock {
    use super::*;
    use storage::clock::{self, Awaiting, ClockAction};

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn control_changes_only_a_live_simulated_session(owner: PgPool) {
        let w = world(owner).await;
        let run = w.run(2001, 3, "").await;
        let api = storage::testkit::role_pool(&w.owner, "desk_api").await;
        let control = |a| clock::control(&api, w.tenant(), run.id, a);
        assert!(control(ClockAction::Pause).await.unwrap().paused);
        let resumed = control(ClockAction::Resume).await.unwrap();
        assert!(!resumed.paused);
        assert_eq!(resumed.pace_mode, domain::enums::PaceMode::Stream);
        assert_eq!(control(ClockAction::Speed(4)).await.unwrap().speed, 4);
        let advanced = control(ClockAction::Advance).await.unwrap();
        assert_eq!((advanced.bar, advanced.now), (4, at(4)));
        assert_eq!(w.events(&run, "clock.changed").await, 4);
        sqlx::query("UPDATE desk.run_clock SET terminal = true")
            .execute(&w.owner)
            .await
            .unwrap();
        assert!(matches!(
            control(ClockAction::Pause).await,
            Err(StorageError::Api(_))
        ));
        sqlx::query("UPDATE desk.run_clock SET terminal = false, clock_kind = 'wall'")
            .execute(&w.owner)
            .await
            .unwrap();
        assert!(matches!(
            control(ClockAction::Pause).await,
            Err(StorageError::Api(_))
        ));
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_clock_holds_at_both_barriers(owner: PgPool) {
        let w = world(owner).await;
        let undecided = w.run(2001, 8, "").await;
        let advance =
            |run: domain::ids::RunId, from| clock::advance_if(&w.pool, w.tenant(), run, from);
        assert!(advance(undecided.id, 8).await.unwrap());
        assert!(!advance(undecided.id, 9).await.unwrap());
        clock::settle_bar(&w.pool, w.tenant(), undecided.id)
            .await
            .unwrap();
        let state = clock::run_state(&w.pool, w.tenant(), undecided.id)
            .await
            .unwrap();
        assert_eq!(
            (state.clock.bar, state.clock.awaiting),
            (9, Some(Awaiting::Decision))
        );

        let pending = w.run(2002, 9, "pending_approval").await;
        assert!(advance(pending.id, 9).await.unwrap());
        assert!(!advance(pending.id, 10).await.unwrap());
        clock::settle_bar(&w.pool, w.tenant(), pending.id)
            .await
            .unwrap();
        clock::settle_bar(&w.pool, w.tenant(), pending.id)
            .await
            .unwrap();
        let state = clock::run_state(&w.pool, w.tenant(), pending.id)
            .await
            .unwrap();
        assert_eq!(state.status, domain::enums::RunStatus::ReviewReady);
        assert_eq!(state.clock.awaiting, Some(Awaiting::Approval));
        assert_eq!(
            w.count("SELECT count(*) FROM desk.activity WHERE message = 'KITE proposal ready for review' AND kind = 'Research'").await,
            1
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn work_discovery_runs_under_the_worker_role(owner: PgPool) {
        let w = world(owner).await;
        let run = w.run(2001, 3, "").await;
        assert!(clock::tenants_with_work(&w.pool)
            .await
            .unwrap()
            .contains(&w.tenant()));
        let work = clock::account_work(&w.pool, w.tenant()).await.unwrap();
        assert_eq!(work.len(), 1);
        assert_eq!(
            (work[0].account_id, &work[0].runs),
            (w.account(), &vec![run.id])
        );
    }
}

mod reconcile {
    use super::*;
    use storage::reconcile;

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn sweep_finds_a_cash_mismatch_and_egress_stays_off(owner: PgPool) {
        let w = world(owner).await;
        let api = storage::testkit::role_pool(&w.owner, "desk_api").await;
        let clean = reconcile::sweep(&api, w.tenant(), w.account())
            .await
            .unwrap();
        assert!(clean.balanced && clean.open_breaks.is_empty());
        assert_eq!(clean.cash_ledger, dec("25884.60"));

        reconcile::set_egress(&api, w.tenant(), w.account(), false, "restore")
            .await
            .unwrap();
        sqlx::query(
            "UPDATE desk.account SET available_usd = available_usd - 1 WHERE environment = 'paper'",
        )
        .execute(&w.owner)
        .await
        .unwrap();
        let refused = reconcile::set_egress(&api, w.tenant(), w.account(), true, "ok").await;
        assert!(matches!(refused, Err(StorageError::Api(_))), "{refused:?}");
        assert_eq!(
            w.open_breaks().await,
            vec![("cash_mismatch".into(), "critical".into())]
        );
        sqlx::query("UPDATE desk.account SET available_usd = available_usd + 1, writer_epoch = writer_epoch + 1\n              WHERE environment = 'paper'")
            .execute(&w.owner)
            .await
            .unwrap();
        let enabled = reconcile::set_egress(&api, w.tenant(), w.account(), true, "ok")
            .await
            .unwrap();
        assert!(enabled.balanced && enabled.egress_enabled);
        assert!(w.open_breaks().await.is_empty());
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_venue_difference_opens_a_critical_break(owner: PgPool) {
        let w = world(owner).await;
        let (run, entry, _) = acknowledged(&w, 2001).await;
        book(&w, &fill(&entry.client, "E1", Side::Buy, 16, "50.00", 12)).await;
        let compare = |cash: &str, qty| {
            let (cash, pool, tenant, account, id) =
                (dec(cash), w.pool.clone(), w.tenant(), w.account(), run.id);
            async move {
                reconcile::compare_venue(
                    &pool,
                    tenant,
                    account,
                    id,
                    dec("1000.00"),
                    cash,
                    &[("SYN:KITE".to_string(), qty)],
                )
                .await
                .unwrap()
            }
        };
        assert!(compare("199.90", 16).await);
        assert!(!compare("199.40", 15).await);
        assert_eq!(
            w.open_breaks().await,
            vec![
                ("cash_mismatch".into(), "critical".into()),
                ("position_mismatch".into(), "critical".into())
            ]
        );
    }
}
