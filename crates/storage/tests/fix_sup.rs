//! Fix wave SUP: reducing orders follow the position, the protection retry budget, supervisor
//! fencing, the flatten gateway, the `uncovered_quantity` break and the operator page.
#[path = "b1/support.rs"]
mod support;

use brokers::{BrokerError, BrokerFill, CommandOutcome};
use domain::ids::UserId;
use execution::Side;
use sqlx::PgPool;
use std::sync::{Arc, Mutex};
use storage::decisions::PrincipalCtx;
use storage::dispatch::ClaimedIntent;
use storage::testkit::role_pool;
use storage::StorageError;
use support::*;

const LIVE_SELLS: &str = "SELECT count(*) FROM desk.order_intent WHERE side = 'sell'
    AND state NOT IN ('filled','canceled','rejected','expired')";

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
    let outcome =
        storage::booking::book_execution(&w.pool, w.tenant(), w.account(), World::ENV, f, None)
            .await
            .expect("book");
    assert_eq!(outcome, storage::booking::BookOutcome::Booked);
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
            code: "rejected:stop_not_allowed".into(),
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

async fn accept(w: &World, c: &ClaimedIntent) {
    record(w, c, accepted(&format!("V-{}", c.intent_id))).await;
}

async fn send_all(w: &World, epoch: i64) -> Vec<(String, i64)> {
    let mut sent = Vec::new();
    while let Some(c) = claim(w, epoch).await {
        sent.push((c.event_type.clone(), c.request.qty));
        accept(w, &c).await;
        assert!(sent.len() < 10);
    }
    sent
}

async fn supervise(w: &World, run: &Run, close_of: Option<u32>) -> usize {
    storage::positions::supervise(&w.pool, w.tenant(), run.id, close_of)
        .await
        .expect("supervise")
}

async fn client_of(w: &World, kind: &str) -> String {
    w.text(&format!(
        "SELECT client_order_id FROM desk.order_intent WHERE kind = '{kind}'
          ORDER BY created_at DESC LIMIT 1"
    ))
    .await
}

async fn leaves(w: &World, kind: &str) -> i64 {
    w.count(&format!(
        "SELECT leaves_qty FROM desk.order_intent WHERE kind = '{kind}'
          ORDER BY created_at DESC LIMIT 1"
    ))
    .await
}

async fn state(w: &World, kind: &str) -> String {
    w.text(&format!(
        "SELECT state FROM desk.order_intent WHERE kind = '{kind}'
          ORDER BY created_at DESC LIMIT 1"
    ))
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
    book(w, &fill(&entry.client, "E1", Side::Buy, qty, 12)).await;
    (run, entry, epoch)
}

/// `bought`, plus the protective stop working at the venue.
async fn protected(w: &World, qty: i64) -> (Run, Entry, i64) {
    let (run, entry, epoch) = bought(w, qty).await;
    supervise(w, &run, None).await;
    assert_eq!(
        send_all(w, epoch).await,
        vec![("protective.ready".into(), qty)]
    );
    (run, entry, epoch)
}

async fn flatten(w: &World, key: &str) {
    let api = role_pool(&w.owner, "desk_api").await;
    let who = PrincipalCtx {
        tenant: w.tenant(),
        user: Some::<UserId>(w.seed.ids.user),
    };
    let plan = storage::orders::preview_flatten(&api, w.tenant(), w.account(), None)
        .await
        .expect("preview");
    storage::orders::execute_flatten(&api, &who, w.account(), &plan.plan_digest, "risk off", key)
        .await
        .expect("flatten");
}

mod resize {
    use super::*;

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_stop_fill_racing_a_flatten_resizes_the_sell(owner: PgPool) {
        let w = world(owner).await;
        let (run, _, epoch) = protected(&w, 10).await;
        flatten(&w, "flatten-001").await;
        let entry_cancel = claim(&w, epoch).await.expect("entry cancel");
        accept(&w, &entry_cancel).await;
        let stop_cancel = claim(&w, epoch).await.expect("stop cancel");
        assert_eq!(stop_cancel.event_type, "cancel.requested");
        // fill_after_cancel: the stop triggers for 4 before the cancel takes.
        let stop = client_of(&w, "protective").await;
        book(&w, &fill(&stop, "S1", Side::Sell, 4, 13)).await;
        accept(&w, &stop_cancel).await;
        assert_eq!(held(&w).await, 6);

        supervise(&w, &run, None).await;
        assert_eq!(send_all(&w, epoch).await, vec![("flatten.ready".into(), 6)]);
        let sell = client_of(&w, "flatten").await;
        book(&w, &fill(&sell, "F1", Side::Sell, 6, 14)).await;
        supervise(&w, &run, None).await;
        send_all(&w, epoch).await;
        assert_eq!(held(&w).await, 0);
        assert_eq!(w.count(LIVE_SELLS).await, 0);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_queued_exit_is_clamped_when_the_stop_fills_before_it_is_canceled(owner: PgPool) {
        let w = world(owner).await;
        let (run, _, epoch) = protected(&w, 40).await;
        sqlx::query("UPDATE desk.position_episode SET scale_out_done = true")
            .execute(&w.owner)
            .await
            .unwrap();
        sqlx::query("UPDATE desk.run_clock SET bar = 23")
            .execute(&w.owner)
            .await
            .unwrap();
        supervise(&w, &run, Some(23)).await;
        assert_eq!(leaves(&w, "exit").await, 40);
        let cancel = claim(&w, epoch).await.expect("stop cancel");
        assert_eq!(cancel.event_type, "cancel.requested");
        let stop = client_of(&w, "protective").await;
        book(&w, &fill(&stop, "S1", Side::Sell, 20, 23)).await;
        accept(&w, &cancel).await;
        assert_eq!(held(&w).await, 20);

        supervise(&w, &run, None).await;
        assert_eq!(leaves(&w, "exit").await, 20);
        assert_eq!(send_all(&w, epoch).await, vec![("exit.ready".into(), 20)]);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_working_sell_larger_than_the_position_is_canceled_once(owner: PgPool) {
        let w = world(owner).await;
        let (run, _, epoch) = protected(&w, 10).await;
        flatten(&w, "flatten-001").await;
        send_all(&w, epoch).await;
        assert_eq!(state(&w, "flatten").await, "acknowledged");
        sqlx::query("UPDATE desk.position_episode SET held_qty = 6")
            .execute(&w.owner)
            .await
            .unwrap();
        assert_eq!(supervise(&w, &run, None).await, 1);
        assert_eq!(state(&w, "flatten").await, "cancel_pending");
        // Still able to fill: no stop may overlap it, and nothing is queued twice.
        assert_eq!(supervise(&w, &run, None).await, 0);
        assert_eq!(
            send_all(&w, epoch).await,
            vec![("cancel.requested".into(), 10)]
        );
        supervise(&w, &run, None).await;
        assert_eq!(
            send_all(&w, epoch).await,
            vec![("protective.ready".into(), 6)]
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn closing_a_flat_position_cancels_every_remaining_sell(owner: PgPool) {
        let w = world(owner).await;
        let (_, _, epoch) = protected(&w, 10).await;
        flatten(&w, "flatten-001").await;
        let entry_cancel = claim(&w, epoch).await.expect("entry cancel");
        accept(&w, &entry_cancel).await;
        let stop = client_of(&w, "protective").await;
        book(&w, &fill(&stop, "S1", Side::Sell, 10, 13)).await;
        assert_eq!(held(&w).await, 0);
        assert_eq!(state(&w, "flatten").await, "cancel_pending");
        send_all(&w, epoch).await;
        assert_eq!(w.count(LIVE_SELLS).await, 0);
        assert_eq!(
            w.count(
                "SELECT count(*) FROM desk.outbox
                  WHERE published_at IS NULL AND event_type LIKE '%.ready'"
            )
            .await,
            0
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_flatten_waits_for_a_submitting_entry_and_is_planned_again(owner: PgPool) {
        let w = world(owner).await;
        let epoch = writer(&w).await;
        let run = w.run(2001, 11, "approved").await;
        let entry = w.entry(&run).await;
        let submit = claim(&w, epoch).await.expect("entry claim");
        flatten(&w, "flatten-001").await;
        assert_eq!(state(&w, "entry").await, "submitting");
        assert!(claim(&w, epoch).await.is_none(), "the cancel must wait");
        record(&w, &submit, accepted("SIM-1")).await;
        book(&w, &fill(&entry.client, "E1", Side::Buy, 4, 12)).await;
        // While the entry can still fill, nothing is sold on top of the stop.
        supervise(&w, &run, None).await;
        let flattens = "SELECT count(*) FROM desk.order_intent WHERE kind = 'flatten'";
        assert_eq!(w.count(flattens).await, 0);
        let sent = send_all(&w, epoch).await;
        assert!(
            sent.iter()
                .any(|(command, _)| command == "cancel.requested"),
            "{sent:?}"
        );
        assert_eq!(state(&w, "entry").await, "canceled");

        supervise(&w, &run, None).await;
        let sent = send_all(&w, epoch).await;
        assert!(sent.contains(&("flatten.ready".into(), 4)), "{sent:?}");
        supervise(&w, &run, None).await;
        assert_eq!(w.count(flattens).await, 1);
    }
}

mod budget {
    use super::*;

    async fn attempts(w: &World, statuses: &[&str]) {
        // A rejected stop of this run, with one stored attempt per status.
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

    /// A position whose first stop ended unsent, so the supervisor wants a new one.
    async fn stopless(w: &World) -> Run {
        let (run, _, _) = bought(w, 10).await;
        supervise(w, &run, None).await;
        sqlx::query(
            "UPDATE desk.order_intent SET state = 'rejected', leaves_qty = 0
              WHERE kind = 'protective'",
        )
        .execute(&w.owner)
        .await
        .unwrap();
        run
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn local_and_transient_refusals_do_not_use_the_retry_budget(owner: PgPool) {
        let w = world(owner).await;
        let run = stopless(&w).await;
        attempts(
            &w,
            &[
                "local:held",
                "local:no_session",
                "transient:throttled",
                "transient:auth_expired",
            ],
        )
        .await;
        assert_eq!(supervise(&w, &run, None).await, 1);
        assert_eq!(state(&w, "protective").await, "ready");
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn two_business_rejections_still_block_the_stop(owner: PgPool) {
        let w = world(owner).await;
        let run = stopless(&w).await;
        attempts(&w, &["rejected:stop_not_allowed", "rejected:margin"]).await;
        assert_eq!(supervise(&w, &run, None).await, 0);
    }
}

mod fencing {
    use super::*;

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_stale_writer_queues_nothing(owner: PgPool) {
        let w = world(owner).await;
        let (run, _, stale) = bought(&w, 10).await;
        let current = writer(&w).await;
        let refused =
            storage::positions::supervise_fenced(&w.pool, w.tenant(), run.id, None, stale).await;
        assert!(matches!(refused, Err(StorageError::Fenced)), "{refused:?}");
        let stops = "SELECT count(*) FROM desk.order_intent WHERE kind = 'protective'";
        assert_eq!(w.count(stops).await, 0);
        let queued =
            storage::positions::supervise_fenced(&w.pool, w.tenant(), run.id, None, current)
                .await
                .expect("current writer");
        assert_eq!(queued, 1);
    }
}

mod gateway {
    use super::*;

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_flatten_stays_at_the_venue_holding_the_position(owner: PgPool) {
        let w = world(owner).await;
        bought(&w, 10).await;
        // The position was bought on the simulator; switching the account's routing afterwards
        // must not send the sell to a venue that holds nothing (final invariants review, MAJOR-3).
        sqlx::query(
            "UPDATE desk.broker_connection SET support_status = 'withdrawn'
              WHERE broker = 'simulator'",
        )
        .execute(&w.owner)
        .await
        .unwrap();
        flatten(&w, "flatten-001").await;
        assert_eq!(
            w.text("SELECT gateway FROM desk.order_intent WHERE kind = 'flatten'")
                .await,
            "simulator"
        );
    }
}

/// Collects the fields of every ERROR event that carries `page`.
#[derive(Clone, Default)]
struct Pages(Arc<Mutex<Vec<String>>>);

#[derive(Default)]
struct Fields(String);

impl tracing::field::Visit for Fields {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!("{}={value:?};", field.name()));
    }
}

impl tracing::Subscriber for Pages {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        if *event.metadata().level() != tracing::Level::ERROR {
            return;
        }
        let mut fields = Fields::default();
        event.record(&mut fields);
        if fields.0.contains("page=") {
            self.0.lock().expect("pages").push(fields.0);
        }
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

mod uncovered {
    use super::*;

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_critical_break_pages_the_operator_and_resolves_once_covered(owner: PgPool) {
        let w = world(owner).await;
        let (run, _, epoch) = bought(&w, 10).await;
        supervise(&w, &run, None).await;
        let stop = claim(&w, epoch).await.expect("stop");
        let pages = Pages::default();
        {
            let _guard = tracing::subscriber::set_default(pages.clone());
            record(&w, &stop, rejected()).await;
        }
        assert_eq!(
            w.open_breaks().await,
            vec![("uncovered_quantity".into(), "critical".into())]
        );
        let id = w
            .text("SELECT break_id::text FROM desk.reconciliation_break")
            .await;
        let seen = pages.0.lock().unwrap().clone();
        assert!(
            seen.iter().any(|p| p.contains("page=\"operator\"")
                && p.contains("kind=\"uncovered_quantity\"")
                && p.contains(&format!("account={}", w.account()))
                && p.contains(&format!("break_id={id}"))),
            "{seen:?}"
        );

        // The single retry is accepted: the position is covered again.
        supervise(&w, &run, None).await;
        assert_eq!(
            send_all(&w, epoch).await,
            vec![("protective.ready".into(), 10)]
        );
        assert!(w.open_breaks().await.is_empty());
    }
}
