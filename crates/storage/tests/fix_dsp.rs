//! Fix wave DSP: dispatch outcome classes (SC-1), claim give-back and late unknown outcomes.
#[path = "b1/support.rs"]
mod support;

use brokers::{BrokerError, BrokerFill, CommandOutcome};
use execution::Side;
use sqlx::PgPool;
use storage::dispatch::{ClaimedIntent, Recheck};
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
        native_status: "accepted".into(),
        response_digest: "sha256:r".into(),
    }
}

fn rejected(error: BrokerError) -> CommandOutcome {
    CommandOutcome::Rejected {
        error,
        response_digest: None,
    }
}

fn throttled() -> CommandOutcome {
    rejected(BrokerError::Throttled { retry_after_ms: 1 })
}

fn unknown() -> CommandOutcome {
    CommandOutcome::Unknown {
        reason: "timeout".into(),
        response_digest: None,
    }
}

/// An approved entry at bar 11, claimed.
async fn claimed_entry(w: &World) -> (Run, Entry, i64, ClaimedIntent) {
    let epoch = writer(w).await;
    let run = w.run(2001, 11, "approved").await;
    let entry = w.entry(&run).await;
    let c = claim(w, epoch).await.expect("entry claim");
    (run, entry, epoch, c)
}

async fn book(w: &World, client: &str, qty: i64) {
    let fill = BrokerFill {
        execution_id: "E1".into(),
        client_order_id: Some(client.into()),
        side: Side::Buy,
        qty,
        price: dec("50.00"),
        fee: dec("0.10"),
        venue_time: at(12),
        raw_digest: "sha256:raw".into(),
        symbol: None,
    };
    storage::booking::book_execution(
        &w.pool,
        w.tenant(),
        w.account(),
        World::ENV,
        &fill,
        Some(12),
    )
    .await
    .expect("book");
}

/// A part-filled entry whose protective stop is queued.
async fn stop_queued(w: &World) -> i64 {
    let (run, entry, epoch, c) = claimed_entry(w).await;
    record(w, &c, accepted("SIM-1")).await;
    book(w, &entry.client, 16).await;
    storage::positions::supervise(&w.pool, w.tenant(), run.id, Some(12))
        .await
        .expect("supervise");
    epoch
}

/// Seconds of backoff left on the only unpublished command of `kind`.
async fn backoff(w: &World, command: &str) -> f64 {
    sqlx::query_scalar(
        "SELECT extract(epoch FROM lease_expires_at - clock_timestamp())::float8
           FROM desk.outbox WHERE event_type = $1 AND published_at IS NULL
            AND lease_owner IS NULL",
    )
    .bind(command)
    .fetch_one(&w.owner)
    .await
    .expect("backoff")
}

/// Lets the backoff elapse without sleeping.
async fn elapse(w: &World) {
    sqlx::query(
        "UPDATE desk.outbox SET lease_expires_at = clock_timestamp() - interval '1 ms'
          WHERE published_at IS NULL AND lease_expires_at IS NOT NULL",
    )
    .execute(&w.owner)
    .await
    .expect("elapse");
}

async fn attempts(w: &World, command: &str) -> Vec<(String, Option<String>)> {
    sqlx::query_as(
        "SELECT outcome, native_status FROM desk.dispatch_attempt WHERE event_type = $1
          ORDER BY attempt_no",
    )
    .bind(command)
    .fetch_all(&w.owner)
    .await
    .expect("attempts")
}

fn row(outcome: &str, status: &str) -> (String, Option<String>) {
    (outcome.into(), Some(status.into()))
}

const STOP_STATE: &str = "SELECT state FROM desk.order_intent WHERE kind = 'protective'";
const ENTRY_STATE: &str = "SELECT state FROM desk.order_intent WHERE kind = 'entry'";

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_throttled_stop_is_placed_on_the_third_claim_after_the_backoff(owner: PgPool) {
    let w = world(owner).await;
    let epoch = stop_queued(&w).await;
    for (attempt, seconds) in [(1, 2.0), (2, 4.0)] {
        let c = claim(&w, epoch).await.expect("stop");
        assert_eq!(
            (c.event_type.as_str(), c.attempt_no),
            ("protective.ready", attempt)
        );
        record(&w, &c, throttled()).await;
        assert_eq!(w.text(STOP_STATE).await, "ready");
        let left = backoff(&w, "protective.ready").await;
        assert!(left > seconds - 1.0 && left <= seconds, "{left}");
        assert!(claim(&w, epoch).await.is_none(), "backing off");
        elapse(&w).await;
    }
    let c = claim(&w, epoch).await.expect("third claim");
    assert_eq!(c.attempt_no, 3);
    record(&w, &c, accepted("SIM-2")).await;
    assert_eq!(w.text(STOP_STATE).await, "acknowledged");
    assert_eq!(
        attempts(&w, "protective.ready").await,
        vec![
            row("rejected", "transient:throttled"),
            row("rejected", "transient:throttled"),
            row("accepted", "accepted"),
        ]
    );
    assert!(w.open_breaks().await.is_empty());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn protective_commands_retry_without_limit_and_the_backoff_is_capped(owner: PgPool) {
    let w = world(owner).await;
    let epoch = stop_queued(&w).await;
    for _ in 0..8 {
        let c = claim(&w, epoch).await.expect("stop");
        record(&w, &c, rejected(BrokerError::AuthExpired)).await;
        assert!(backoff(&w, "protective.ready").await <= 60.0);
        elapse(&w).await;
    }
    let c = claim(&w, epoch).await.expect("still retried");
    record(&w, &c, rejected(BrokerError::RetryableRead("x".into()))).await;
    let rows = attempts(&w, "protective.ready").await;
    assert_eq!(rows[0], row("rejected", "transient:auth_expired"));
    assert_eq!(rows[8], row("rejected", "transient:retryable"));
    assert!(backoff(&w, "protective.ready").await > 55.0);
    assert_eq!(w.text(STOP_STATE).await, "ready");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_entry_ends_after_five_transient_rejections(owner: PgPool) {
    let w = world(owner).await;
    let (run, _, epoch, mut c) = claimed_entry(&w).await;
    for _ in 0..4 {
        record(&w, &c, throttled()).await;
        assert_eq!(w.text(ENTRY_STATE).await, "ready");
        assert_eq!(w.cash().await.1, dec("2003.00"), "reservation kept");
        elapse(&w).await;
        c = claim(&w, epoch).await.expect("retry");
    }
    record(&w, &c, throttled()).await;
    assert_eq!(w.text(ENTRY_STATE).await, "rejected");
    assert_eq!(
        w.text("SELECT native_status FROM desk.order_intent").await,
        "transient:exhausted"
    );
    assert_eq!(
        attempts(&w, "entry.ready").await[4],
        row("rejected", "transient:exhausted")
    );
    assert_eq!(w.cash().await, (dec("25884.60"), dec("0")));
    assert_eq!(w.events(&run, "order.rejected").await, 1);
    elapse(&w).await;
    assert!(claim(&w, epoch).await.is_none());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_transient_cancel_stays_pending_while_it_backs_off(owner: PgPool) {
    let w = world(owner).await;
    let (_, entry, epoch, c) = claimed_entry(&w).await;
    record(&w, &c, accepted("SIM-1")).await;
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
    let c = claim(&w, epoch).await.expect("cancel claim");
    record(&w, &c, throttled()).await;
    assert_eq!(w.text(ENTRY_STATE).await, "cancel_pending");
    assert!(claim(&w, epoch).await.is_none(), "backing off");
    elapse(&w).await;
    assert_eq!(claim(&w, epoch).await.expect("retry").attempt_no, 2);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_local_refusal_gives_the_claim_back(owner: PgPool) {
    let w = world(owner).await;
    let (run, _, epoch, c) = claimed_entry(&w).await;
    storage::dispatch::refuse_locally(&w.pool, w.tenant(), &c, "local:preflight")
        .await
        .expect("refuse");
    assert_eq!(w.text(ENTRY_STATE).await, "ready");
    assert_eq!(
        attempts(&w, "entry.ready").await,
        vec![row("rejected", "local:preflight")]
    );
    assert_eq!(w.cash().await.1, dec("2003.00"), "reservation kept");
    assert_eq!(w.events(&run, "order.rejected").await, 0);
    assert!(w.open_breaks().await.is_empty());
    let skip = [(c.intent_id, c.event_type.clone())];
    let skipped = storage::dispatch::claim_next_skipping(
        &w.pool,
        w.tenant(),
        w.account(),
        "w1",
        epoch,
        &skip,
    )
    .await
    .expect("claim");
    assert!(skipped.is_none());
    assert_eq!(
        claim(&w, epoch).await.expect("claimable again").attempt_no,
        2
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_stale_writer_cannot_give_a_claim_back(owner: PgPool) {
    let w = world(owner).await;
    let (_, _, _, c) = claimed_entry(&w).await;
    writer(&w).await;
    let result =
        storage::dispatch::refuse_locally(&w.pool, w.tenant(), &c, "local:preflight").await;
    assert!(matches!(result, Err(storage::StorageError::Fenced)));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_held_recheck_is_a_local_refusal(owner: PgPool) {
    let w = world(owner).await;
    let (_, _, _, c) = claimed_entry(&w).await;
    sqlx::query("UPDATE desk.account SET paused = true")
        .execute(&w.owner)
        .await
        .expect("pause");
    let held = storage::dispatch::recheck(&w.pool, w.tenant(), &c)
        .await
        .expect("recheck");
    assert_eq!(held, Recheck::Held);
    assert_eq!(w.text(ENTRY_STATE).await, "ready");
    assert_eq!(
        attempts(&w, "entry.ready").await,
        vec![row("rejected", "local:held")]
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_unknown_answer_after_a_fill_opens_no_break(owner: PgPool) {
    let w = world(owner).await;
    let (run, entry, _, c) = claimed_entry(&w).await;
    book(&w, &entry.client, 16).await;
    record(&w, &c, unknown()).await;
    assert!(w.open_breaks().await.is_empty());
    assert_eq!(w.events(&run, "order.unknown").await, 0);
    assert_eq!(w.text(ENTRY_STATE).await, "partially_filled");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_unknown_answer_for_an_order_with_a_venue_id_opens_no_break(owner: PgPool) {
    let w = world(owner).await;
    let (run, _, _, c) = claimed_entry(&w).await;
    sqlx::query("UPDATE desk.order_intent SET state = 'acknowledged', broker_order_id = 'SIM-1'")
        .execute(&w.owner)
        .await
        .expect("acknowledged");
    record(&w, &c, unknown()).await;
    assert!(w.open_breaks().await.is_empty());
    assert_eq!(w.events(&run, "order.unknown").await, 0);
}
