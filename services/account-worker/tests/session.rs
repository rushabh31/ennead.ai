//! Task B1: the session driver end to end against the real simulator, and the failure drills.
#[path = "../../../crates/storage/tests/b1/support.rs"]
mod support;

use account_worker::driver::run_fixture_session;
use account_worker::{WorkerConfig, WorkerCtx};
use brokers::simulator::SimulatorAdapter;
use domain::enums::GatewayKind;
use domain::fixture::SessionFixture;
use sim::SimFaults;
use sqlx::PgPool;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use storage::decisions::PrincipalCtx;
use storage::StorageError;
use support::*;
use tokio_util::sync::CancellationToken;

fn repo(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(name)
}

fn config(state: &Path, faults: SimFaults) -> WorkerConfig {
    WorkerConfig {
        database_url: String::new(),
        worker_id: "test-worker".into(),
        gateway: GatewayKind::Simulator,
        sim_state_dir: state.to_path_buf(),
        fixtures_dir: repo("fixtures"),
        strategies_dir: repo("strategies"),
        alpaca: None,
        reconcile_interval: Duration::from_secs(30),
        sim_faults: faults,
        decision_deadline: Duration::from_secs(345),
        live_trading: false,
    }
}

fn session_file() -> String {
    std::fs::read_to_string(repo("fixtures/earnings-session/session.json")).expect("fixture")
}

fn context(w: &World, cfg: WorkerConfig) -> WorkerCtx {
    let fx = SessionFixture::from_json_str(&session_file()).expect("fixture");
    // The shared adapter is unused with the simulator gateway.
    let unused = SimulatorAdapter::open(
        cfg.sim_state_dir.join("unused.json"),
        fx,
        1,
        SimFaults::default(),
    )
    .expect("sim");
    WorkerCtx {
        pool: w.pool.clone(),
        cfg: Arc::new(cfg),
        clock: Arc::new(domain::time::SystemClock),
        adapter: Arc::new(unused),
        sims: Arc::default(),
        epochs: Arc::default(),
        shutdown: CancellationToken::new(),
    }
}

/// A run approved by a human: T1 left it `Accepted` at bar 11 with a reserved entry.
async fn approved(w: &World) -> (Run, Entry) {
    let run = w.run(2001, 11, "approved").await;
    let entry = w.entry(&run).await;
    sqlx::query("UPDATE desk.workflow_run SET status = 'Accepted'")
        .execute(&w.owner)
        .await
        .expect("accepted");
    (run, entry)
}

async fn drive(w: &World, ctx: &WorkerCtx, run: &Run) {
    tokio::time::timeout(
        Duration::from_secs(60),
        run_fixture_session(ctx, w.tenant(), run.id),
    )
    .await
    .expect("session finishes")
    .expect("session");
}

/// Drives a session that is expected to stay held, then stops looking.
async fn drive_held(w: &World, ctx: &WorkerCtx, run: &Run) {
    let held = tokio::time::timeout(
        Duration::from_millis(1500),
        run_fixture_session(ctx, w.tenant(), run.id),
    )
    .await;
    if let Ok(result) = held {
        result.expect("session");
    }
}

async fn set_paused(w: &World, paused: bool) {
    sqlx::query("UPDATE desk.run_clock SET paused = $1")
        .bind(paused)
        .execute(&w.owner)
        .await
        .expect("pause");
}

async fn status(w: &World) -> String {
    w.text("SELECT status FROM desk.workflow_run").await
}

async fn assert_flat_and_balanced(w: &World, cash: &str) {
    assert_eq!(status(w).await, "Closed");
    assert_eq!(w.cash().await, (dec(cash), dec("0")));
    assert_eq!(
        w.count(
            "SELECT count(*) FROM desk.position_episode WHERE state = 'closed' AND held_qty = 0"
        )
        .await,
        1
    );
    assert_eq!(
        w.count("SELECT count(*) FROM desk.order_intent WHERE state NOT IN ('filled','canceled','rejected','expired')")
            .await,
        0
    );
    let report = account_worker::reconcile::sweep(&w.pool, w.tenant(), w.account())
        .await
        .expect("sweep");
    assert!(report.balanced, "{report:?}");
}

async fn executions(w: &World) -> Vec<(String, String, i64, rust_decimal::Decimal, i32)> {
    sqlx::query_as(
        "SELECT broker_execution_id, side, quantity, price_usd,
                (EXTRACT(EPOCH FROM venue_time - '2026-11-20T15:00:00Z'::timestamptz) / 60)::int
           FROM desk.execution ORDER BY venue_time, broker_execution_id",
    )
    .fetch_all(&w.owner)
    .await
    .expect("executions")
}

fn expected_executions() -> Vec<(String, String, i64, rust_decimal::Decimal, i32)> {
    [
        ("E1", "buy", 16, "50.00", 12),
        ("E2", "buy", 24, "50.05", 13),
        ("X1", "sell", 25, "50.80", 20),
        ("X2", "sell", 15, "50.60", 23),
    ]
    .into_iter()
    .map(|(id, side, qty, price, bar)| (id.into(), side.into(), qty, dec(price), bar))
    .collect()
}

mod driver {
    use super::*;

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn full_session_matches_the_expected_bars_and_tape(owner: PgPool) {
        let w = world(owner).await;
        let dir = tempfile::tempdir().expect("dir");
        let ctx = context(&w, config(dir.path(), SimFaults::default()));
        let (run, _) = approved(&w).await;
        drive(&w, &ctx, &run).await;

        assert_flat_and_balanced(&w, "25912.00").await;
        assert_eq!(w.allocation().await, (dec("2077.40"), dec("0")));
        assert_eq!(executions(&w).await, expected_executions());
        assert_eq!(w.events(&run, "fill.duplicate").await, 1);
        let covered: Vec<String> = sqlx::query_scalar(
            "SELECT payload->>'confirmed_qty' FROM desk.trace_event
              WHERE event_type = 'protection.updated' ORDER BY seq",
        )
        .fetch_all(&w.owner)
        .await
        .unwrap();
        let mut changes = covered.clone();
        changes.dedup();
        assert_eq!(changes, ["16", "40", "15", "0"], "{covered:?}");

        // Every tape row the account service owns (gateway and exit triggers), verbatim.
        let fx: serde_json::Value = serde_json::from_str(&session_file()).unwrap();
        let expected: Vec<_> = fx["expected_tape"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| [11, 12, 13, 19, 20, 22].contains(&r[0].as_i64().unwrap()) || r[1] == -1)
            .map(|r| {
                (
                    r[0].as_i64().unwrap() as i32,
                    r[1].as_i64().unwrap() as i16,
                    r[3].as_str().unwrap().to_string(),
                    r[4].as_str().unwrap().to_string(),
                    r[5].as_i64().unwrap() as i32,
                    dec(r[6].as_str().unwrap()),
                )
            })
            .collect();
        assert_eq!(expected.len(), 7);
        assert_eq!(w.tape(&run).await, expected);
        assert_eq!(
            w.count(
                "SELECT count(*) FROM desk.research_job WHERE kind IN ('run.watch','run.review')"
            )
            .await,
            2
        );
        assert!(
            w.open_breaks().await.is_empty(),
            "{:?}",
            w.open_breaks().await
        );
        assert_eq!(
            w.count("SELECT count(*) FROM desk.run_clock WHERE terminal AND bar = 23")
                .await,
            1
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn mandate_authority_shows_review_ready_then_accepted(owner: PgPool) {
        let w = world(owner).await;
        let dir = tempfile::tempdir().expect("dir");
        let ctx = context(&w, config(dir.path(), SimFaults::default()));
        let run = w.run(2001, 0, "auto_authorized").await;
        w.entry(&run).await;
        drive(&w, &ctx, &run).await;
        assert_flat_and_balanced(&w, "25912.00").await;
        assert_eq!(executions(&w).await, expected_executions());
        assert_eq!(
            w.count("SELECT count(*) FROM desk.activity WHERE message = 'KITE proposal ready for review'")
                .await,
            1
        );
        assert_eq!(
            w.count("SELECT count(*) FROM desk.activity WHERE kind = 'Paper trace' AND message LIKE 'R-2001 · 10:%'")
                .await,
            7
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn restart_resolves_a_lost_ack_without_a_second_submit(owner: PgPool) {
        let w = world(owner).await;
        let dir = tempfile::tempdir().expect("dir");
        let faults = SimFaults {
            drop_ack_once: true,
            ..SimFaults::default()
        };
        let (run, _) = approved(&w).await;
        set_paused(&w, true).await;
        let first = context(&w, config(dir.path(), faults.clone()));
        drive_held(&w, &first, &run).await;
        assert_eq!(
            w.text("SELECT state FROM desk.order_intent").await,
            "submission_unknown"
        );
        assert_eq!(w.cash().await.1, dec("2003.00"));
        assert_eq!(
            w.open_breaks().await,
            vec![("unknown_submission".into(), "critical".into())]
        );
        drop(first);

        set_paused(&w, false).await;
        let second = context(&w, config(dir.path(), faults));
        drive(&w, &second, &run).await;
        assert_eq!(
            w.count("SELECT count(*) FROM desk.dispatch_attempt WHERE event_type = 'entry.ready'")
                .await,
            1
        );
        assert_eq!(executions(&w).await, expected_executions());
        assert!(
            w.open_breaks().await.is_empty(),
            "{:?}",
            w.open_breaks().await
        );
        assert_flat_and_balanced(&w, "25912.00").await;
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_fenced_worker_stops(owner: PgPool) {
        let w = world(owner).await;
        let dir = tempfile::tempdir().expect("dir");
        let ctx = context(&w, config(dir.path(), SimFaults::default()));
        let (run, _) = approved(&w).await;
        let stale =
            account_worker::lease::acquire(&w.pool, w.tenant(), w.account(), World::ENV, "old")
                .await
                .unwrap();
        ctx.epochs.lock().await.insert(w.account(), stale);
        // The old writer stalls past its lease, so the new one may take over.
        sqlx::query(
            "UPDATE desk.account_writer_lease SET lease_expires_at = now() - interval '1 h'",
        )
        .execute(&w.owner)
        .await
        .unwrap();
        account_worker::lease::acquire(&w.pool, w.tenant(), w.account(), World::ENV, "new")
            .await
            .unwrap();
        let error = run_fixture_session(&ctx, w.tenant(), run.id)
            .await
            .expect_err("fenced");
        assert!(
            matches!(error.downcast_ref(), Some(StorageError::Fenced)),
            "{error:?}"
        );
        assert_eq!(
            w.count("SELECT count(*) FROM desk.dispatch_attempt").await,
            0
        );
    }

    /// Spec ch.17 test 3.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_fill_racing_a_cancel_is_booked(owner: PgPool) {
        let w = world(owner).await;
        let dir = tempfile::tempdir().expect("dir");
        let faults = SimFaults {
            fill_after_cancel: true,
            ..SimFaults::default()
        };
        let ctx = context(&w, config(dir.path(), faults));
        let (run, entry) = approved(&w).await;
        set_paused(&w, true).await;
        drive_held(&w, &ctx, &run).await;
        let api = storage::testkit::role_pool(&w.owner, "desk_api").await;
        let principal = PrincipalCtx {
            tenant: w.tenant(),
            user: Some(w.seed.ids.user),
        };
        storage::orders::request_cancel(&api, &principal, entry.id, "cancel-key-0001")
            .await
            .expect("cancel");
        drive_held(&w, &ctx, &run).await;
        let filled = w
            .count("SELECT filled_qty FROM desk.order_intent WHERE kind = 'entry'")
            .await;
        assert!(filled > 0, "the racing fill is booked");
        assert_eq!(
            w.count("SELECT count(*) FROM desk.risk_reservation WHERE state = 'released' AND remaining_usd = 0")
                .await,
            1
        );
        assert_eq!(w.cash().await.1, dec("0"));
        assert!(
            w.open_breaks().await.is_empty(),
            "{:?}",
            w.open_breaks().await
        );
        set_paused(&w, false).await;
        drive(&w, &ctx, &run).await;
        assert_eq!(
            w.count("SELECT (SUM(CASE side WHEN 'buy' THEN quantity ELSE -quantity END))::bigint FROM desk.execution")
                .await,
            0
        );
        assert_eq!(status(&w).await, "Closed");
        assert!(
            w.open_breaks().await.is_empty(),
            "{:?}",
            w.open_breaks().await
        );
    }

    /// Spec ch.17 test 7.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_native_stop_rejected_after_a_partial_fill(owner: PgPool) {
        let w = world(owner).await;
        let dir = tempfile::tempdir().expect("dir");
        let faults = SimFaults {
            reject_stop_after_partial: true,
            ..SimFaults::default()
        };
        let ctx = context(&w, config(dir.path(), faults));
        let (run, _) = approved(&w).await;
        drive(&w, &ctx, &run).await;
        assert_eq!(
            w.count("SELECT count(*) FROM desk.dispatch_attempt a JOIN desk.order_intent i USING (tenant_id, intent_id) WHERE i.kind = 'protective'")
                .await,
            2,
            "M2 (round-4 invariants review): on the simulator the stop's refusal budget is a \
             plain count of 2, as before round 3. The fresh budget per buy fill (R-C 2) compares \
             the database's wall-clock stamps of the attempt and the fill, so it is a real-venue \
             rule only (storage `fix_pos::wash`)"
        );
        // One uncovered event per refused stop command.
        assert_eq!(w.events(&run, "protection.uncovered").await, 2);
        // R-C 2: the page is over once the position is flat (the session ends flat): the critical
        // break was opened by the refusals and is resolved, not left open for shares long gone.
        assert!(
            w.open_breaks().await.is_empty(),
            "{:?}",
            w.open_breaks().await
        );
        let resolved: Vec<(String, String, Option<String>)> = sqlx::query_as(
            "SELECT kind, severity, disposition FROM desk.reconciliation_break
              WHERE kind = 'uncovered_quantity' AND status = 'resolved'",
        )
        .fetch_all(&w.owner)
        .await
        .unwrap();
        assert_eq!(
            resolved,
            vec![(
                "uncovered_quantity".to_string(),
                "critical".to_string(),
                Some("the position is flat".to_string())
            )]
        );
        assert_flat_and_balanced(&w, "25912.00").await;
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_late_fee_after_close_revises_the_receipt(owner: PgPool) {
        let w = world(owner).await;
        let dir = tempfile::tempdir().expect("dir");
        let faults = SimFaults {
            late_fee_after_close: Some(dec("0.50")),
            ..SimFaults::default()
        };
        let ctx = context(&w, config(dir.path(), faults));
        let (run, _) = approved(&w).await;
        drive(&w, &ctx, &run).await;
        assert_flat_and_balanced(&w, "25911.50").await;
        assert!(w.count("SELECT count(*) FROM desk.receipt_revision").await >= 2);
        assert!(
            w.open_breaks().await.is_empty(),
            "{:?}",
            w.open_breaks().await
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn fills_lost_in_a_disconnect_are_recovered(owner: PgPool) {
        let w = world(owner).await;
        let dir = tempfile::tempdir().expect("dir");
        let faults = SimFaults {
            disconnect_at_bar: Some(20),
            ..SimFaults::default()
        };
        let ctx = context(&w, config(dir.path(), faults));
        let (run, _) = approved(&w).await;
        drive(&w, &ctx, &run).await;
        assert_eq!(executions(&w).await, expected_executions());
        assert_flat_and_balanced(&w, "25912.00").await;
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_conflicting_duplicate_opens_a_break(owner: PgPool) {
        let w = world(owner).await;
        let dir = tempfile::tempdir().expect("dir");
        let faults = SimFaults {
            conflicting_duplicate: true,
            ..SimFaults::default()
        };
        let ctx = context(&w, config(dir.path(), faults));
        let (run, _) = approved(&w).await;
        drive(&w, &ctx, &run).await;
        assert_eq!(w.events(&run, "fill.conflict").await, 1);
        assert_eq!(
            w.open_breaks().await,
            vec![("conflicting_execution".into(), "critical".into())]
        );
        assert_flat_and_balanced(&w, "25912.00").await;
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn flatten_replaces_protection_and_closes_the_position(owner: PgPool) {
        let w = world(owner).await;
        let dir = tempfile::tempdir().expect("dir");
        let ctx = context(&w, config(dir.path(), SimFaults::default()));
        let (run, _) = approved(&w).await;
        // Hold the session once the position is complete.
        sqlx::raw_sql(
            "CREATE FUNCTION desk.test_hold() RETURNS trigger LANGUAGE plpgsql AS
               $$ BEGIN IF NEW.bar = 13 AND OLD.bar = 12 THEN NEW.paused := true; END IF;
                  RETURN NEW; END $$;
             CREATE TRIGGER test_hold BEFORE UPDATE ON desk.run_clock
               FOR EACH ROW EXECUTE FUNCTION desk.test_hold();",
        )
        .execute(&w.owner)
        .await
        .unwrap();
        drive_held(&w, &ctx, &run).await;
        let api = storage::testkit::role_pool(&w.owner, "desk_api").await;
        let principal = PrincipalCtx {
            tenant: w.tenant(),
            user: Some(w.seed.ids.user),
        };
        let plan = storage::orders::preview_flatten(&api, w.tenant(), w.account(), None)
            .await
            .expect("preview");
        storage::orders::execute_flatten(
            &api,
            &principal,
            w.account(),
            &plan.plan_digest,
            "drill",
            "flatten-key-0001",
        )
        .await
        .expect("flatten");
        set_paused(&w, false).await;
        drive(&w, &ctx, &run).await;
        // 40 shares leave at the bar 14 close.
        assert_eq!(
            w.count("SELECT count(*) FROM desk.execution WHERE side = 'sell' AND quantity = 40")
                .await,
            1
        );
        assert_eq!(status(&w).await, "Closed");
        assert!(
            w.open_breaks().await.is_empty(),
            "{:?}",
            w.open_breaks().await
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_expired_entry_abstains_the_run(owner: PgPool) {
        let w = world(owner).await;
        let dir = tempfile::tempdir().expect("dir");
        let ctx = context(&w, config(dir.path(), SimFaults::default()));
        let (run, _) = approved(&w).await;
        sqlx::query("UPDATE desk.order_intent SET expires_at = clock_timestamp() - interval '1 s'")
            .execute(&w.owner)
            .await
            .unwrap();
        drive(&w, &ctx, &run).await;
        assert_eq!(status(&w).await, "Abstained");
        assert_eq!(
            w.text("SELECT reason FROM desk.workflow_run").await,
            "Entry expired before dispatch."
        );
        assert_eq!(w.cash().await, (dec("25884.60"), dec("0")));
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_decision_deadline_abstains_a_stuck_run(owner: PgPool) {
        let w = world(owner).await;
        let dir = tempfile::tempdir().expect("dir");
        let mut cfg = config(dir.path(), SimFaults::default());
        cfg.decision_deadline = Duration::from_millis(300);
        let ctx = context(&w, cfg);
        let run = w.run(2001, 0, "").await;
        sqlx::query(
            "INSERT INTO desk.trace_event (tenant_id, run_id, seq, event_id, event_type, account_id,
                environment, correlation_id, producer, producer_key, occurred_at, summary, payload, tape)
             SELECT tenant_id, run_id, 1, gen_random_uuid(), 'run.created', account_id, environment,
                run_id, 'api', 'run.created', created_at, 'created', '{}', false
               FROM desk.workflow_run WHERE run_id = $1",
        )
        .bind(run.id.as_uuid())
        .execute(&w.owner)
        .await
        .unwrap();
        sqlx::query("UPDATE desk.workflow_run SET last_seq = 1")
            .execute(&w.owner)
            .await
            .unwrap();
        drive(&w, &ctx, &run).await;
        assert_eq!(status(&w).await, "Abstained");
        assert_eq!(
            w.text("SELECT reason FROM desk.workflow_run").await,
            "Research deadline reached."
        );
        assert_eq!(w.count("SELECT bar::bigint FROM desk.run_clock").await, 9);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_worker_process_discovers_and_finishes_runs(owner: PgPool) {
        let w = world(owner).await;
        let dir = tempfile::tempdir().expect("dir");
        let (_, _) = approved(&w).await;
        let mut cfg = config(dir.path(), SimFaults::default());
        let database = w.owner.connect_options();
        // Reconcile continuously: a healthy session must never open a break.
        cfg.reconcile_interval = Duration::from_millis(1);
        cfg.database_url = format!(
            "postgres://desk_worker:dev@localhost:5432/{}",
            database.get_database().expect("database")
        );
        let shutdown = CancellationToken::new();
        let worker = tokio::spawn(account_worker::run(cfg, shutdown.clone()));
        tokio::time::timeout(Duration::from_secs(60), async {
            while status(&w).await != "Closed" {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("closed");
        shutdown.cancel();
        worker.await.expect("join").expect("clean shutdown");
        assert_flat_and_balanced(&w, "25912.00").await;
        assert!(
            w.open_breaks().await.is_empty(),
            "{:?}",
            w.open_breaks().await
        );
    }
}

/// M2 (round-4 invariants review): a fault session is a function of the fixture, the seed and
/// the faults alone. The supervisor changes of round 3 that reach the simulator read stored rows
/// and simulated time only; the rules that compare wall-clock stamps are real-venue rules.
mod determinism {
    use super::*;
    use sqlx::postgres::PgPoolOptions;

    /// A new, empty, migrated database beside the test's own, for the second replay.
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

    /// What T1 does for the money, for `quantity` shares (`World::entry` reserves 40).
    async fn approved_for(w: &World, quantity: i64) -> Run {
        let run = w.run(2001, 11, "approved").await;
        // Room for more than the seeded mandate's 40 shares.
        sqlx::query("UPDATE desk.mandate_allocation SET available_usd = 5000")
            .execute(&w.owner)
            .await
            .expect("allocation");
        let id = uuid::Uuid::new_v4();
        let epoch = w.epoch().await;
        let mut tx = storage::tx::scoped(&w.pool, w.tenant()).await.expect("tx");
        sqlx::query(
            "SELECT desk.reserve_entry($1,$2,'paper',$3,$4,$5,'sha256:d','sha256:s','SYN:KITE',$9,
                50.05, 1.00, clock_timestamp() + interval '24 hours', $6,$7,$8,'simulator')",
        )
        .bind(w.tenant().as_uuid())
        .bind(w.account().as_uuid())
        .bind(epoch)
        .bind(id)
        .bind(format!("desk-{}", id.simple()))
        .bind(w.seed.ids.mandate.as_uuid())
        .bind(run.id.as_uuid())
        .bind(run.decision)
        .bind(quantity)
        .execute(&mut *tx)
        .await
        .expect("reserve_entry");
        tx.commit().await.expect("commit");
        sqlx::query("UPDATE desk.workflow_run SET status = 'Accepted'")
            .execute(&w.owner)
            .await
            .expect("accepted");
        run
    }

    /// One seed-42 session of `earnings-session` with `reject_stop_after_partial`, for an entry
    /// of `quantity` shares: its economic events (trace events with their tape rows, quantities
    /// and prices, executions, journals and orders), sorted.
    async fn fault_session(owner: PgPool, quantity: i64) -> Vec<String> {
        let w = world(owner).await;
        let dir = tempfile::tempdir().expect("dir");
        let faults = SimFaults {
            reject_stop_after_partial: true,
            ..SimFaults::default()
        };
        let ctx = context(&w, config(dir.path(), faults));
        let run = approved_for(&w, quantity).await;
        drive(&w, &ctx, &run).await;
        let mut facts: Vec<String> = Vec::new();
        for sql in [
            "SELECT concat_ws(' | ', 'event', occurred_at, producer, event_type, display_bar,
                    display_role, display_title, display_detail, display_qty, display_price,
                    payload->>'rule', payload->>'quantity', payload->>'side', payload->>'price',
                    payload->>'held_qty', payload->>'leaves_qty', payload->>'confirmed_qty',
                    payload->>'reason')
               FROM desk.trace_event",
            "SELECT concat_ws(' | ', 'execution', broker_execution_id, side, quantity, price_usd,
                    fee_usd, venue_time)
               FROM desk.execution",
            "SELECT concat_ws(' | ', 'journal', j.kind,
                    CASE WHEN j.kind = 'opening' THEN NULL ELSE j.occurred_at END,
                    string_agg(p.ledger_account || ' ' || p.amount::text || ' ' ||
                               COALESCE(p.instrument_id, ''), '; ' ORDER BY p.line))
               FROM desk.journal_transaction j JOIN desk.posting p USING (tenant_id, journal_id)
              GROUP BY j.journal_id, j.kind, j.occurred_at",
            "SELECT concat_ws(' | ', 'order', kind, side, order_type, quantity, filled_qty, state)
               FROM desk.order_intent",
            "SELECT concat_ws(' | ', 'break', kind, severity, status, disposition)
               FROM desk.reconciliation_break",
            "SELECT concat_ws(' | ', 'cash', available_usd, reserved_usd) FROM desk.account
              WHERE environment = 'paper'",
        ] {
            let rows: Vec<String> = sqlx::query_scalar(sql)
                .fetch_all(&w.owner)
                .await
                .expect("facts");
            facts.extend(rows);
        }
        facts.sort();
        w.pool.close().await;
        facts
    }

    async fn replayed_twice(owner: PgPool, quantity: i64) -> Vec<String> {
        let (second, name) = second_database(&owner).await;
        let first = fault_session(owner.clone(), quantity).await;
        let again = fault_session(second.clone(), quantity).await;
        second.close().await;
        sqlx::query(&format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"))
            .execute(&owner)
            .await
            .expect("drop database");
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
        first
    }

    /// The fixture's own entry: 40 shares, bought as 16 (partial) and 24.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn two_replays_of_a_rejected_stop_session_are_identical(owner: PgPool) {
        let facts = replayed_twice(owner, 40).await;
        assert!(facts.len() > 20, "{facts:#?}");
        let executions = facts.iter().filter(|f| f.starts_with("execution")).count();
        assert_eq!(executions, 4, "{facts:#?}");
    }

    /// An entry for 50: both scheduled fills (16 and 24) are partial fills and 10 shares keep
    /// working while every stop is refused.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn two_replays_with_more_than_one_partial_fill_are_identical(owner: PgPool) {
        let facts = replayed_twice(owner, 50).await;
        let partial = facts
            .iter()
            .filter(|f| f.starts_with("event") && f.contains("Entry partially filled"))
            .count();
        assert_eq!(partial, 2, "{facts:#?}");
    }
}
