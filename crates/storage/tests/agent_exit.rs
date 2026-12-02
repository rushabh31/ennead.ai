//! The team in the trade: `requestRunExit` queues the supervisor's own exit order (same kind,
//! command and protection clamp), once per run, paper only. Run as `desk_api`; the worker pool
//! dispatches and books.
#[path = "b1/support.rs"]
mod support;

use brokers::CommandOutcome;
use execution::Side;
use sqlx::PgPool;
use storage::agent_exit;
use storage::testkit::role_pool;
use storage::StorageError;
use support::*;

fn fill(client: &str, id: &str, qty: i64, bar: u32) -> brokers::BrokerFill {
    brokers::BrokerFill {
        execution_id: id.into(),
        client_order_id: Some(client.into()),
        side: if id.starts_with('E') {
            Side::Buy
        } else {
            Side::Sell
        },
        qty,
        price: dec("50.00"),
        fee: dec("0.10"),
        venue_time: at(bar),
        raw_digest: "sha256:raw".into(),
        symbol: None,
    }
}

fn accepted(id: &str) -> CommandOutcome {
    CommandOutcome::Accepted {
        broker_order_id: id.into(),
        native_status: "accepted".into(),
        response_digest: "sha256:r".into(),
    }
}

async fn book(w: &World, f: &brokers::BrokerFill) {
    storage::booking::book_execution(&w.pool, w.tenant(), w.account(), World::ENV, f, None)
        .await
        .expect("book");
}

async fn send_all(w: &World, epoch: i64) -> Vec<(String, i64)> {
    let mut sent = Vec::new();
    while let Some(c) = storage::dispatch::claim_next(&w.pool, w.tenant(), w.account(), "w1", epoch)
        .await
        .expect("claim")
    {
        sent.push((c.event_type.clone(), c.request.qty));
        storage::dispatch::record_outcome(
            &w.pool,
            w.tenant(),
            &c,
            &accepted(&format!("V-{}", c.intent_id)),
        )
        .await
        .expect("record");
        assert!(sent.len() < 10);
    }
    sent
}

async fn supervise(w: &World, run: &Run) {
    storage::positions::supervise(&w.pool, w.tenant(), run.id, None)
        .await
        .expect("supervise");
}

/// Sets the authority of the seeded mandate's active revision. The seed is `review`; an agent
/// exit is accepted only on `auto_paper` ("Automatic execution").
async fn authority(w: &World, authority: &str) {
    let changed = sqlx::query(
        "UPDATE desk.mandate_version v SET authority = $2
           FROM desk.mandate m
          WHERE m.mandate_id = $1 AND v.tenant_id = m.tenant_id AND v.mandate_id = m.mandate_id
            AND v.revision = m.active_revision",
    )
    .bind(w.seed.ids.mandate.as_uuid())
    .bind(authority)
    .execute(&w.owner)
    .await
    .expect("authority")
    .rows_affected();
    assert_eq!(changed, 1);
}

/// A run holding `qty` shares with its protective stop working at the venue, on a mandate with
/// Automatic execution (these tests are about the exit's mechanics).
async fn protected(w: &World, qty: i64) -> (Run, i64) {
    authority(w, "auto_paper").await;
    let epoch = storage::lease::acquire(&w.pool, w.tenant(), w.account(), World::ENV, "w1")
        .await
        .expect("lease");
    let run = w.run(2001, 11, "approved").await;
    let entry = w.entry(&run).await;
    let c = storage::dispatch::claim_next(&w.pool, w.tenant(), w.account(), "w1", epoch)
        .await
        .unwrap()
        .expect("entry");
    storage::dispatch::record_outcome(&w.pool, w.tenant(), &c, &accepted("SIM-1"))
        .await
        .unwrap();
    book(w, &fill(&entry.client, "E1", qty, 12)).await;
    supervise(w, &run).await;
    assert_eq!(
        send_all(w, epoch).await,
        vec![("protective.ready".into(), qty)]
    );
    (run, epoch)
}

async fn request(w: &World, run: &Run, qty: i64) -> Result<agent_exit::ExitDto, StorageError> {
    let api = role_pool(&w.owner, "desk_api").await;
    agent_exit::request(
        &api,
        w.tenant(),
        run.id,
        qty,
        "monitor saw a failed breakout",
        at(13),
    )
    .await
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_full_agent_exit_flattens_and_books_once(owner: PgPool) {
    let w = world(owner).await;
    let (run, epoch) = protected(&w, 40).await;
    let got = request(&w, &run, 40).await.expect("exit");
    assert_eq!((got.queued, got.quantity), (true, 40));
    // One exit order: a market sell for 40, exactly what the supervisor inserts.
    assert_eq!(
        w.text("SELECT kind||'/'||side||'/'||order_type||'/'||quantity||'/'||state FROM desk.order_intent WHERE kind='exit'").await,
        "exit/sell/market/40/ready"
    );
    let sent = send_all(&w, epoch).await;
    assert!(sent.contains(&("exit.ready".into(), 40)), "{sent:?}");
    let exit = w
        .text("SELECT client_order_id FROM desk.order_intent WHERE kind='exit'")
        .await;
    book(&w, &fill(&exit, "X1", 40, 14)).await;
    // The same fill replayed is not booked twice.
    book(&w, &fill(&exit, "X1", 40, 14)).await;
    supervise(&w, &run).await;
    send_all(&w, epoch).await;
    assert_eq!(
        w.count("SELECT held_qty FROM desk.position_episode").await,
        0
    );
    assert_eq!(
        w.count("SELECT count(*) FROM desk.journal_transaction WHERE source_key LIKE '%X1%' AND source_key NOT LIKE 'fee:%'").await,
        1
    );
    let api = role_pool(&w.owner, "desk_api").await;
    let sweep = storage::reconcile::sweep(&api, w.tenant(), w.account())
        .await
        .unwrap();
    assert!(sweep.balanced, "ledger must balance");
    assert_eq!(
        w.count("SELECT count(*) FROM desk.trace_event WHERE producer_key = 'agent_exit'")
            .await,
        1
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_repeat_returns_the_stored_result_and_queues_nothing(owner: PgPool) {
    let w = world(owner).await;
    let (run, _) = protected(&w, 40).await;
    let first = request(&w, &run, 15).await.expect("exit");
    assert_eq!(first.quantity, 15);
    let again = request(&w, &run, 40).await.expect("repeat");
    assert_eq!(again, first);
    assert_eq!(
        w.count("SELECT count(*) FROM desk.order_intent WHERE kind='exit'")
            .await,
        1
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn refusals(owner: PgPool) {
    let w = world(owner).await;
    authority(&w, "auto_paper").await;
    // No shares held: 409.
    let flat = w.run(2002, 11, "approved").await;
    let none = request(&w, &flat, 1).await.unwrap_err();
    assert!(matches!(none, StorageError::Conflict(_)), "{none:?}");
    let (run, _) = protected(&w, 40).await;
    assert!(
        matches!(request(&w, &run, 41).await, Err(StorageError::Api(e)) if e.code == domain::error::ErrorCode::Validation)
    );
    assert!(matches!(
        request(&w, &run, 0).await,
        Err(StorageError::Api(_))
    ));
    // An unknown run is 404.
    let api = role_pool(&w.owner, "desk_api").await;
    let gone = agent_exit::request(
        &api,
        w.tenant(),
        domain::ids::RunId::new_v4(),
        1,
        "x",
        at(13),
    )
    .await;
    assert!(matches!(gone, Err(StorageError::NotFound(_))));
}

/// W9 (sign-off review): the mandate's authority decides. On `review` ("Review every proposal")
/// or `research_only` a person approves every order, so the monitor's exit is refused with a
/// trace line and nothing is queued; the position keeps its stop. A later exit on Automatic
/// execution is not blocked by the refusal on record.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_mandate_that_is_not_on_automatic_execution_refuses_the_exit(owner: PgPool) {
    let w = world(owner).await;
    let (run, _) = protected(&w, 40).await;
    const ORDERS: &str =
        "SELECT string_agg(kind||'/'||state||'/'||quantity, ',' ORDER BY kind) FROM desk.order_intent";
    const OUTBOX: &str = "SELECT count(*) FROM desk.outbox WHERE published_at IS NULL";
    const REFUSED: &str =
        "SELECT count(*) FROM desk.trace_event WHERE producer_key = 'agent_exit_refused'";
    let before = (w.text(ORDERS).await, w.count(OUTBOX).await);
    for held_back in ["review", "research_only"] {
        authority(&w, held_back).await;
        // twice: a repeat is refused again and adds no second line
        for _ in 0..2 {
            let err = request(&w, &run, 40).await.unwrap_err();
            assert!(
                matches!(&err, StorageError::Conflict(m) if m.starts_with("REVIEW_REQUIRED")),
                "{held_back}: {err:?}"
            );
        }
        assert_eq!((w.text(ORDERS).await, w.count(OUTBOX).await), before);
        assert_eq!(w.count(REFUSED).await, 1);
    }
    assert_eq!(
        w.count("SELECT count(*) FROM desk.trace_event WHERE producer_key = 'agent_exit'")
            .await,
        0
    );
    assert_eq!(
        w.text(
            "SELECT event_type||'|'||(payload->>'authority')||'|'||(payload->>'requested')
               FROM desk.trace_event WHERE producer_key = 'agent_exit_refused'"
        )
        .await,
        "position.reviewed|review|40"
    );
    // The owner switches the mandate to Automatic execution: the exit is taken.
    authority(&w, "auto_paper").await;
    let got = request(&w, &run, 40).await.expect("exit");
    assert_eq!((got.queued, got.quantity), (true, 40));
    assert_eq!(
        w.count("SELECT count(*) FROM desk.order_intent WHERE kind='exit'")
            .await,
        1
    );
}

/// The pinned exit policy of the run's episode, adjusted so that only the wanted rule can fire
/// at bar 13: `time_stop` (due from bar 13, no price rule can fire) or `trailing` (close at or
/// below 9999) or `scale_out` (close at or above 0.01, 25 shares).
async fn arm(w: &World, rule: &str) {
    let (scale, trail, stop) = match rule {
        "time_stop" => ("9999", "0.01", 13),
        "trailing" => ("9999", "9999", 99),
        "scale_out" => ("0.01", "0.01", 99),
        other => panic!("{other}"),
    };
    sqlx::query(
        "UPDATE desk.position_episode SET exit_policy = jsonb_set(jsonb_set(jsonb_set(
           jsonb_set(exit_policy #- '{final_target}', '{scale_out,trigger_close_gte}', to_jsonb($1::text)),
           '{trailing_exit,trigger_close_lte}', to_jsonb($2::text)),
           '{trailing_exit,after_scale_out}', 'false'::jsonb), '{time_stop_bar}', to_jsonb($3::int))",
    )
    .bind(scale)
    .bind(trail)
    .bind(stop)
    .execute(&w.owner)
    .await
    .expect("arm");
}

async fn exit_clients(w: &World) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT client_order_id FROM desk.order_intent WHERE kind = 'exit' ORDER BY created_at, intent_id",
    )
    .fetch_all(&w.owner)
    .await
    .unwrap()
}

/// B1: the agent's request must not stop the supervisor's own rule from firing on the same bar.
/// A partial agent exit (15 of 40) at bar 13, then the supervise pass for that bar close: the
/// due rule still sells the other 25, and the account ends flat with one booking per fill.
async fn partial_exit_then_rule(w: &World, rule: &str) {
    let (run, epoch) = protected(w, 40).await;
    arm(w, rule).await;
    // The run clock stands on the bar the rule is due at: the request lands on that bar's time.
    sqlx::query("UPDATE desk.run_clock SET bar = 13")
        .execute(&w.owner)
        .await
        .unwrap();
    let got = request(w, &run, 15).await.expect("exit");
    assert_eq!(got.quantity, 15);
    // The protective stop now covers only what the exit does not sell.
    assert_eq!(
        w.count("SELECT desired_protective_qty FROM desk.position_episode")
            .await,
        25
    );
    let queued = storage::positions::supervise(&w.pool, w.tenant(), run.id, Some(13))
        .await
        .expect("supervise");
    assert!(
        queued >= 1,
        "the {rule} rule must fire after a partial agent exit"
    );
    assert_eq!(
        w.text("SELECT string_agg(quantity::text, ',' ORDER BY created_at, intent_id) FROM desk.order_intent WHERE kind='exit'")
            .await,
        "15,25"
    );
    assert_eq!(
        w.count(&format!("SELECT count(*) FROM desk.trace_event WHERE event_type = 'exit.triggered' AND payload->>'rule' = '{rule}'")).await,
        1
    );
    // The stop shrinks to nothing first (the replace is dropped, the supervisor cancels the stop),
    // then both exits go out: the worker alternates dispatch and supervise.
    let mut sent = send_all(w, epoch).await;
    for _ in 0..3 {
        supervise(w, &run).await;
        sent.extend(send_all(w, epoch).await);
    }
    assert_eq!(
        sent.iter().filter(|(k, _)| k == "exit.ready").count(),
        2,
        "{sent:?}"
    );
    for (n, (client, qty)) in exit_clients(w).await.iter().zip([15, 25]).enumerate() {
        book(w, &fill(client, &format!("X{n}"), qty, 14)).await;
    }
    supervise(w, &run).await;
    send_all(w, epoch).await;
    assert_eq!(
        w.count("SELECT held_qty FROM desk.position_episode").await,
        0
    );
    assert_eq!(
        w.count("SELECT count(*) FROM desk.journal_transaction WHERE source_key LIKE '%X0%' AND source_key NOT LIKE 'fee:%'").await,
        1
    );
    assert_eq!(
        w.count("SELECT count(*) FROM desk.journal_transaction WHERE source_key LIKE '%X1%' AND source_key NOT LIKE 'fee:%'").await,
        1
    );
    let api = role_pool(&w.owner, "desk_api").await;
    assert!(
        storage::reconcile::sweep(&api, w.tenant(), w.account())
            .await
            .unwrap()
            .balanced
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_partial_agent_exit_does_not_stop_the_time_stop(owner: PgPool) {
    partial_exit_then_rule(&world(owner).await, "time_stop").await;
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_partial_agent_exit_does_not_stop_the_trailing_exit(owner: PgPool) {
    partial_exit_then_rule(&world(owner).await, "trailing").await;
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_agent_exit_after_a_pending_scale_out_is_clamped_to_the_free_shares(owner: PgPool) {
    let w = world(owner).await;
    let (run, _) = protected(&w, 40).await;
    arm(&w, "scale_out").await;
    storage::positions::supervise(&w.pool, w.tenant(), run.id, Some(13))
        .await
        .expect("supervise");
    assert_eq!(
        w.text("SELECT quantity::text FROM desk.order_intent WHERE kind='exit'")
            .await,
        "25"
    );
    let got = request(&w, &run, 40).await.expect("exit");
    assert_eq!(got.quantity, 15, "40 held, 25 already selling");
    assert_eq!(
        w.text("SELECT string_agg(quantity::text, ',' ORDER BY created_at, intent_id) FROM desk.order_intent WHERE kind='exit'")
            .await,
        "25,15"
    );
    assert_eq!(
        w.count("SELECT desired_protective_qty FROM desk.position_episode")
            .await,
        0
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_agent_exit_after_a_pending_full_exit_is_a_conflict(owner: PgPool) {
    let w = world(owner).await;
    let (run, _) = protected(&w, 40).await;
    arm(&w, "time_stop").await;
    storage::positions::supervise(&w.pool, w.tenant(), run.id, Some(13))
        .await
        .expect("supervise");
    assert_eq!(
        w.text("SELECT quantity::text FROM desk.order_intent WHERE kind='exit'")
            .await,
        "40"
    );
    let err = request(&w, &run, 10).await.unwrap_err();
    assert!(matches!(err, StorageError::Conflict(_)), "{err:?}");
    assert_eq!(
        w.count("SELECT count(*) FROM desk.order_intent WHERE kind='exit'")
            .await,
        1
    );
    assert_eq!(
        w.count("SELECT count(*) FROM desk.trace_event WHERE producer_key = 'agent_exit'")
            .await,
        0
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_repeat_after_the_position_closed_returns_the_stored_result(owner: PgPool) {
    let w = world(owner).await;
    let (run, epoch) = protected(&w, 40).await;
    let first = request(&w, &run, 40).await.expect("exit");
    send_all(&w, epoch).await;
    let exit = exit_clients(&w).await.remove(0);
    book(&w, &fill(&exit, "X1", 40, 14)).await;
    supervise(&w, &run).await;
    assert_eq!(
        w.count("SELECT held_qty FROM desk.position_episode").await,
        0
    );
    let again = request(&w, &run, 5).await.expect("repeat after close");
    assert_eq!(again, first);
    assert!(again.quantity >= 1);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_unreadable_stored_record_is_a_conflict_never_quantity_zero(owner: PgPool) {
    let w = world(owner).await;
    let (run, _) = protected(&w, 40).await;
    request(&w, &run, 15).await.expect("exit");
    sqlx::query("UPDATE desk.trace_event SET payload = '{}' WHERE producer_key = 'agent_exit'")
        .execute(&w.owner)
        .await
        .ok();
    // The trace is append-only: if the row could be altered, the repeat must still never say 0.
    match request(&w, &run, 5).await {
        Ok(got) => assert!(got.quantity >= 1, "{got:?}"),
        Err(e) => assert!(matches!(e, StorageError::Conflict(_)), "{e:?}"),
    }
}

/// A run of the LIVE account (seeded, locked): the exit is refused before anything is written.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_live_run_is_live_disabled_and_queues_nothing(owner: PgPool) {
    let w = world(owner).await;
    let live = w.seed.ids.live_account;
    let run = domain::ids::RunId::new_v4();
    sqlx::query(
        "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
            mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
            idempotency_key, request_hash, created_at)
         VALUES ($1,$2,'R-9001',$3,'live',$4,1,'full_team','earnings-session','test','Researching',
            '[]','live-exit-key','h',$5)",
    )
    .bind(w.tenant().as_uuid())
    .bind(run.as_uuid())
    .bind(live.as_uuid())
    .bind(w.seed.ids.mandate.as_uuid())
    .bind(at(0))
    .execute(&w.owner)
    .await
    .expect("live run");
    sqlx::query(
        "INSERT INTO desk.run_clock (tenant_id, run_id, clock_kind, session_start, bar, pace_mode)
         VALUES ($1,$2,'simulated',$3,13,'instant')",
    )
    .bind(w.tenant().as_uuid())
    .bind(run.as_uuid())
    .bind(at(0))
    .execute(&w.owner)
    .await
    .expect("clock");
    let api = role_pool(&w.owner, "desk_api").await;
    let err = agent_exit::request(&api, w.tenant(), run, 10, "x", at(13))
        .await
        .unwrap_err();
    assert!(
        matches!(&err, StorageError::Api(e) if e.code == domain::error::ErrorCode::LiveDisabled),
        "{err:?}"
    );
    assert_eq!(
        w.count("SELECT count(*) FROM desk.order_intent WHERE kind='exit'")
            .await,
        0
    );
    assert_eq!(
        w.count("SELECT count(*) FROM desk.trace_event WHERE producer_key = 'agent_exit'")
            .await,
        0
    );
}
