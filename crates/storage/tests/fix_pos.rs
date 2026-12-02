//! Round 3 FIX-POS: a `wash_trade` refusal is not a verdict on the stop (A1), the
//! `uncovered_quantity` break ends with the position (R-A 7), a refused shrink pages nothing, and
//! protection that never reaches the venue pages after 30 s (R-D 8).
#[path = "b1/support.rs"]
mod support;

use brokers::{BrokerError, BrokerFill, CommandOutcome};
use execution::Side;
use sqlx::PgPool;
use storage::dispatch::ClaimedIntent;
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

async fn set_bar(w: &World, run: &Run, bar: i32) {
    sqlx::query("UPDATE desk.run_clock SET bar = $2 WHERE run_id = $1")
        .bind(run.id.as_uuid())
        .bind(bar)
        .execute(&w.owner)
        .await
        .expect("bar");
}

/// A run at bar 11 whose entry for 40 is acknowledged and has bought `qty`.
async fn bought(w: &World, qty: i64) -> (Run, Entry, i64) {
    let epoch = writer(w).await;
    let run = w.run(2001, 11, "approved").await;
    let entry = w.entry(&run).await;
    let claimed = claim(w, epoch).await.expect("entry claim");
    record(w, &claimed, accepted("SIM-1")).await;
    book(w, &fill(&entry.client, "E1", Side::Buy, qty, 12)).await;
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

const CRITICAL: &str = "uncovered_quantity";

mod wash {
    use super::*;

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn wash_trade_refusals_never_use_the_budget_and_protection_follows_the_entry(
        owner: PgPool,
    ) {
        let w = world(owner).await;
        let (run, entry, _) = bought(&w, 10).await;
        assert_eq!(supervise(&w, &run).await, 1);
        reject_stop(&w).await;
        on_real_venue(&w).await;
        attempts(
            &w,
            &["rejected:wash_trade", "wash_trade", "rejected:wash_trade"],
        )
        .await;
        // The entry is still working (10 of 40): nothing is sent that would be refused again.
        assert_eq!(supervise_real(&w, &run).await, 0);
        // The entry ends: the stop is placed at once, whatever the refusals were.
        // The entry ends after the refusals (a real transition stamps `updated_at`).
        sqlx::query(
            "UPDATE desk.order_intent SET state = 'canceled', updated_at = clock_timestamp()
              WHERE kind = 'entry'",
        )
        .execute(&w.owner)
        .await
        .unwrap();
        let _ = entry;
        assert_eq!(supervise_real(&w, &run).await, 1);
        assert_eq!(
            w.text(
                "SELECT state FROM desk.order_intent WHERE kind = 'protective'
                  ORDER BY created_at DESC LIMIT 1"
            )
            .await,
            "ready"
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn real_refusals_still_stop_the_retries_until_new_shares_arrive(owner: PgPool) {
        let w = world(owner).await;
        let (run, entry, _) = bought(&w, 10).await;
        supervise(&w, &run).await;
        reject_stop(&w).await;
        on_real_venue(&w).await;
        attempts(&w, &["rejected:stop_not_allowed", "rejected:margin"]).await;
        assert_eq!(supervise_real(&w, &run).await, 0);
        // Ten more shares are held that no stop covers: the budget starts again.
        book(&w, &fill(&entry.client, "E2", Side::Buy, 10, 13)).await;
        assert_eq!(supervise_real(&w, &run).await, 1);
    }
}

mod flat {
    use super::*;

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_uncovered_break_resolves_when_the_position_is_flat(owner: PgPool) {
        let w = world(owner).await;
        let (run, _, epoch) = bought(&w, 10).await;
        supervise(&w, &run).await;
        let stop = claim(&w, epoch).await.expect("stop");
        record(&w, &stop, refused("stop_rejected")).await;
        assert_eq!(
            w.open_breaks().await,
            vec![(CRITICAL.into(), "critical".into())]
        );
        // Flatten: the entry is cancelled and the held shares are sold.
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
        while let Some(c) = claim(&w, epoch).await {
            record(&w, &c, accepted(&format!("V-{}", c.intent_id))).await;
        }
        let sell = w
            .text("SELECT client_order_id FROM desk.order_intent WHERE kind = 'flatten'")
            .await;
        book(&w, &fill(&sell, "S1", Side::Sell, 10, 14)).await;
        assert_eq!(
            w.count("SELECT held_qty FROM desk.position_episode").await,
            0
        );
        assert!(w.open_breaks().await.is_empty());
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_refused_shrink_of_a_covering_stop_opens_no_break(owner: PgPool) {
        let w = world(owner).await;
        let (run, _, epoch) = bought(&w, 10).await;
        supervise(&w, &run).await;
        let stop = claim(&w, epoch).await.expect("stop");
        record(&w, &stop, accepted("SIM-2")).await;
        // The position fell to 6 shares while the venue's stop still works 10.
        sqlx::query(
            "UPDATE desk.position_episode SET held_qty = 6, confirmed_protective_qty = 6,
                    desired_protective_qty = 6",
        )
        .execute(&w.owner)
        .await
        .unwrap();
        assert_eq!(supervise(&w, &run).await, 1);
        let replace = claim(&w, epoch).await.expect("replace");
        assert_eq!(replace.event_type, "replace.requested");
        record(&w, &replace, refused("stop_rejected")).await;
        assert!(w.open_breaks().await.is_empty());
    }
}

/// R-A 1, refused scale-out: a scale-out exit the venue refuses with nothing filled becomes due
/// again at a later bar close, a bounded number of times, and the stop covers every share
/// meanwhile.
mod scale_out {
    use super::*;

    const SCALE_OUTS: &str = "SELECT count(*) FROM desk.trace_event
          WHERE event_type = 'exit.triggered' AND payload->>'rule' = 'scale_out'";
    const STOP_LEAVES: &str = "SELECT COALESCE(sum(leaves_qty), 0)::bigint FROM desk.order_intent
          WHERE kind = 'protective' AND state = 'acknowledged'";

    /// The supervisor at the close of `bar`.
    async fn close(w: &World, run: &Run, bar: u32) -> usize {
        set_bar(w, run, bar as i32).await;
        storage::positions::supervise(&w.pool, w.tenant(), run.id, Some(bar))
            .await
            .expect("supervise")
    }

    /// Sends everything queued: the venue accepts stops and their replaces and answers an exit
    /// with `exit` (accepted when `None`). Returns the exits sent.
    async fn send(w: &World, epoch: i64, exit: Option<&str>) -> usize {
        let mut exits = 0;
        while let Some(c) = claim(w, epoch).await {
            let outcome = match exit {
                Some(code) if c.event_type == "exit.ready" => refused(code),
                _ => accepted(&format!("V-{}-{}", c.intent_id, c.attempt_no)),
            };
            exits += usize::from(c.event_type == "exit.ready");
            record(w, &c, outcome).await;
        }
        exits
    }

    /// 40 shares held behind a stop the venue works; the scale-out is due from bar 19.
    async fn held(w: &World) -> (Run, i64) {
        let (run, _, epoch) = bought(w, 40).await;
        assert_eq!(supervise(w, &run).await, 1);
        send(w, epoch, None).await;
        assert_eq!(w.count(STOP_LEAVES).await, 40);
        (run, epoch)
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_refused_scale_out_is_due_again_and_the_stop_covers_everything_meanwhile(
        owner: PgPool,
    ) {
        let w = world(owner).await;
        let (run, epoch) = held(&w).await;
        // Bar 19 closes at 50.76: the scale-out sells 25 and the stop shrinks to 15.
        close(&w, &run, 19).await;
        assert_eq!(send(&w, epoch, Some("wash_trade")).await, 1);
        assert_eq!(
            w.text("SELECT state FROM desk.order_intent WHERE kind = 'exit'")
                .await,
            "rejected"
        );
        // The refused shares are protected again: the stop grows back to all 40.
        supervise(&w, &run).await;
        send(&w, epoch, None).await;
        assert_eq!(w.count(STOP_LEAVES).await, 40);
        assert_eq!(
            w.count("SELECT confirmed_protective_qty FROM desk.position_episode")
                .await,
            40
        );
        assert!(w.open_breaks().await.is_empty());
        // Not twice at the same bar close.
        close(&w, &run, 19).await;
        assert_eq!(w.count(SCALE_OUTS).await, 1);
        // Bar 20 closes at 50.80: the scale-out is due again.
        close(&w, &run, 20).await;
        assert_eq!(w.count(SCALE_OUTS).await, 2);
        assert_eq!(send(&w, epoch, None).await, 1);
        assert_eq!(
            w.count("SELECT quantity FROM desk.order_intent WHERE kind = 'exit' AND state = 'acknowledged'")
                .await,
            25
        );
        assert_eq!(w.count(STOP_LEAVES).await, 15);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_scale_out_that_is_always_refused_is_given_up_and_never_holds_back_the_trailing_exit(
        owner: PgPool,
    ) {
        let w = world(owner).await;
        let (run, epoch) = held(&w).await;
        // Every close from bar 19 on is above this scale-out level.
        sqlx::query(
            "UPDATE desk.position_episode SET exit_policy = jsonb_set(exit_policy,
                    '{scale_out,trigger_close_gte}', to_jsonb('50.00'::text))",
        )
        .execute(&w.owner)
        .await
        .unwrap();
        for (bar, asked) in [(19, 1), (20, 2), (21, 3)] {
            close(&w, &run, bar).await;
            assert_eq!(w.count(SCALE_OUTS).await, asked, "bar {bar}");
            assert_eq!(send(&w, epoch, Some("rejected")).await, 1, "bar {bar}");
            supervise(&w, &run).await;
            send(&w, epoch, None).await;
            assert_eq!(w.count(STOP_LEAVES).await, 40, "bar {bar}");
        }
        // Three refusals: the scale-out is given up. Bar 22 closes at 50.59, at or below the
        // trailing level: everything held is sold, as after any refused scale-out before.
        close(&w, &run, 22).await;
        assert_eq!(w.count(SCALE_OUTS).await, 3);
        assert_eq!(
            w.text(
                "SELECT payload->>'rule' || ':' || (payload->>'quantity') FROM desk.trace_event
                  WHERE event_type = 'exit.triggered' ORDER BY seq DESC LIMIT 1"
            )
            .await,
            "trailing:40"
        );
    }

    /// The trailing exit does not wait for a retry of the scale-out.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_trailing_exit_fires_while_a_refused_scale_out_is_still_due(owner: PgPool) {
        let w = world(owner).await;
        let (run, epoch) = held(&w).await;
        close(&w, &run, 19).await;
        assert_eq!(send(&w, epoch, Some("wash_trade")).await, 1);
        supervise(&w, &run).await;
        send(&w, epoch, None).await;
        // Bar 21 closes at 50.72, below the scale-out level: nothing. Bar 22 closes at 50.59.
        close(&w, &run, 21).await;
        assert_eq!(w.count(SCALE_OUTS).await, 1);
        close(&w, &run, 22).await;
        assert_eq!(
            w.count(
                "SELECT count(*) FROM desk.trace_event
                  WHERE event_type = 'exit.triggered' AND payload->>'rule' = 'trailing'"
            )
            .await,
            1
        );
    }

    /// With a refused scale-out still due, the policy value at `path` is set to `value` and bar 20
    /// closes at 50.80, above the scale-out level: `rule` fires, not the retry.
    async fn other_rule_first(owner: PgPool, path: &str, value: &str, rule: &str) {
        let w = world(owner).await;
        let (run, epoch) = held(&w).await;
        close(&w, &run, 19).await;
        assert_eq!(send(&w, epoch, Some("wash_trade")).await, 1);
        supervise(&w, &run).await;
        send(&w, epoch, None).await;
        sqlx::query(
            "UPDATE desk.position_episode
                SET exit_policy = jsonb_set(exit_policy, $1::text[], $2::jsonb)",
        )
        .bind(path)
        .bind(value)
        .execute(&w.owner)
        .await
        .unwrap();
        // The session with the same bars whose tape also has a Target 2 line.
        sqlx::query("UPDATE desk.workflow_run SET fixture = 'earnings-session-t2'")
            .execute(&w.owner)
            .await
            .unwrap();
        close(&w, &run, 20).await;
        assert_eq!(w.count(SCALE_OUTS).await, 1);
        assert_eq!(
            w.text(
                "SELECT payload->>'rule' || ':' || (payload->>'quantity') FROM desk.trace_event
                  WHERE event_type = 'exit.triggered' ORDER BY seq DESC LIMIT 1"
            )
            .await,
            rule
        );
    }

    /// The retry only fills a close at which nothing else is due: the time stop and Target 2 sell
    /// everything held, as after any refused scale-out before (A §5.2).
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_retry_never_displaces_the_time_stop(owner: PgPool) {
        other_rule_first(owner, "{time_stop_bar}", "20", "time_stop:40").await;
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_retry_never_displaces_target_2(owner: PgPool) {
        let t2 = r#"{"trigger_close_gte": "50.78"}"#;
        other_rule_first(owner, "{final_target}", t2, "final_target:40").await;
    }

    /// A scale-out that filled, even in part, is done.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_scale_out_that_filled_is_not_asked_again(owner: PgPool) {
        let w = world(owner).await;
        let (run, epoch) = held(&w).await;
        close(&w, &run, 19).await;
        assert_eq!(send(&w, epoch, None).await, 1);
        let sell = w
            .text("SELECT client_order_id FROM desk.order_intent WHERE kind = 'exit'")
            .await;
        book(&w, &fill(&sell, "S1", Side::Sell, 25, 19)).await;
        close(&w, &run, 20).await;
        assert_eq!(w.count(SCALE_OUTS).await, 1);
    }
}

/// R-A 7: a refused growth of a part-filled stop.
mod growth {
    use super::*;

    const STOP: &str = "SELECT state || ':' || leaves_qty || ':' || filled_qty
           FROM desk.order_intent WHERE kind = 'protective'";
    const CONFIRMED: &str = "SELECT confirmed_protective_qty FROM desk.position_episode";

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_refused_growth_of_a_part_filled_stop_leaves_the_old_stop_resting(owner: PgPool) {
        let w = world(owner).await;
        // 20 of 40 bought, and a stop for 20 that the venue works.
        let (run, entry, epoch) = bought(&w, 20).await;
        assert_eq!(supervise(&w, &run).await, 1);
        let stop = claim(&w, epoch).await.expect("stop");
        record(&w, &stop, accepted("STOP-1")).await;
        // The stop sells 5 (15 held, 15 resting), then the entry buys its other 20 (35 held).
        book(
            &w,
            &fill(&stop.request.client_order_id, "S1", Side::Sell, 5, 13),
        )
        .await;
        assert_eq!(w.text(STOP).await, "partially_filled:15:5");
        book(&w, &fill(&entry.client, "E2", Side::Buy, 20, 13)).await;
        assert_eq!(supervise(&w, &run).await, 1);
        let grow = claim(&w, epoch).await.expect("replace");
        assert_eq!(
            (grow.intent_id, grow.event_type.as_str(), grow.request.qty),
            (stop.intent_id, "replace.requested", 40),
            "5 sold + 35 to cover"
        );
        record(&w, &grow, refused("stop_rejected")).await;
        // The venue still works the old stop: the same order, its 15 shares, nothing cancelled.
        assert_eq!(w.text(STOP).await, "partially_filled:15:5");
        assert_eq!(
            w.count("SELECT count(*) FROM desk.order_intent WHERE kind = 'protective'")
                .await,
            1
        );
        assert_eq!(w.count(CONFIRMED).await, 15, "the old stop still counts");
        // The 20 shares it does not reach are paged, not hidden.
        assert_eq!(
            w.open_breaks().await,
            vec![(CRITICAL.into(), "critical".into())]
        );
        // The growth is asked again; once the venue takes it every share is covered.
        assert_eq!(supervise(&w, &run).await, 1);
        let again = claim(&w, epoch).await.expect("replace again");
        assert_eq!(again.intent_id, stop.intent_id);
        record(&w, &again, accepted("STOP-2")).await;
        assert_eq!(w.text(STOP).await, "partially_filled:35:5");
        assert_eq!(w.count(CONFIRMED).await, 35);
        assert!(w.open_breaks().await.is_empty());
    }
}

mod stale {
    use super::*;

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn protection_that_never_reaches_the_venue_pages_after_thirty_seconds(owner: PgPool) {
        let w = world(owner).await;
        let (run, _, _) = bought(&w, 10).await;
        supervise(&w, &run).await;
        attempts(&w, &["local:preflight", "transient:throttled"]).await;
        // The fill was at bar 12; at bar 12 nothing has lasted 30 s.
        set_bar(&w, &run, 12).await;
        supervise(&w, &run).await;
        assert!(w.open_breaks().await.is_empty());
        set_bar(&w, &run, 13).await;
        supervise(&w, &run).await;
        assert_eq!(
            w.open_breaks().await,
            vec![(CRITICAL.into(), "critical".into())]
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_slow_start_without_a_refusal_pages_nothing(owner: PgPool) {
        let w = world(owner).await;
        let (run, _, _) = bought(&w, 10).await;
        supervise(&w, &run).await;
        set_bar(&w, &run, 20).await;
        supervise(&w, &run).await;
        assert!(w.open_breaks().await.is_empty());
    }
}
