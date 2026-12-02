//! Fix wave batch VEN, worker side: venue ownership, lease contention and the fee sync.
#[path = "../../../crates/storage/tests/b1/support.rs"]
mod support;

use account_worker::driver::run_fixture_session;
use account_worker::{WorkerConfig, WorkerCtx};
use async_trait::async_trait;
use brokers::alpaca::AlpacaConfig;
use brokers::simulator::SimulatorAdapter;
use brokers::*;
use domain::enums::GatewayKind;
use domain::fixture::SessionFixture;
use futures::stream::BoxStream;
use sim::SimFaults;
use sqlx::PgPool;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use storage::testkit::second_tenant;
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

/// A configuration for a whole worker process against this test database.
fn process(w: &World, state: &Path, worker: &str) -> WorkerConfig {
    let mut cfg = config(state, SimFaults::default());
    cfg.worker_id = worker.into();
    cfg.database_url = format!(
        "postgres://desk_worker:dev@localhost:5432/{}",
        w.owner.connect_options().get_database().expect("database")
    );
    cfg
}

fn context(w: &World, cfg: WorkerConfig, adapter: Option<Arc<dyn BrokerAdapter>>) -> WorkerCtx {
    let text = std::fs::read_to_string(repo("fixtures/earnings-session/session.json")).unwrap();
    let unused = SimulatorAdapter::open(
        cfg.sim_state_dir.join("unused.json"),
        SessionFixture::from_json_str(&text).expect("fixture"),
        1,
        SimFaults::default(),
    )
    .expect("sim");
    WorkerCtx {
        pool: w.pool.clone(),
        cfg: Arc::new(cfg),
        clock: Arc::new(domain::time::SystemClock),
        adapter: adapter.unwrap_or_else(|| Arc::new(unused)),
        sims: Arc::default(),
        epochs: Arc::default(),
        shutdown: CancellationToken::new(),
    }
}

async fn approved(w: &World, number: u32) -> Run {
    let run = w.run(number, 11, "approved").await;
    w.entry(&run).await;
    sqlx::query("UPDATE desk.workflow_run SET status = 'Accepted' WHERE run_id = $1")
        .bind(run.id.as_uuid())
        .execute(&w.owner)
        .await
        .expect("accepted");
    run
}

/// Drives a session for a while; it may well stay held.
async fn drive_briefly(w: &World, ctx: &WorkerCtx, run: &Run) {
    let held = tokio::time::timeout(
        Duration::from_millis(1500),
        run_fixture_session(ctx, w.tenant(), run.id),
    )
    .await;
    if let Ok(result) = held {
        result.expect("session");
    }
}

async fn sql(w: &World, text: &str) {
    sqlx::query(text).execute(&w.owner).await.expect("sql");
}

async fn eventually(w: &World, what: &str, query: &str, want: i64) {
    let mut last = -1;
    for _ in 0..200 {
        last = w.count(query).await;
        if last == want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{what}: wanted {want}, still {last}");
}

/// A shared venue listing one execution of an order the desk never sent.
struct OneFill;

#[async_trait]
impl BrokerAdapter for OneFill {
    fn kind(&self) -> GatewayKind {
        GatewayKind::AlpacaPaper
    }
    async fn capabilities(&self, q: &CapabilityQuery) -> Result<Capabilities, BrokerError> {
        Ok(capabilities_for(GatewayKind::AlpacaPaper, q.environment))
    }
    async fn read_account(&self) -> Result<AccountSnapshot, BrokerError> {
        Err(BrokerError::Unsupported("test".into()))
    }
    async fn list_positions(&self) -> Result<Vec<BrokerPosition>, BrokerError> {
        Ok(Vec::new())
    }
    async fn list_open_orders(&self) -> Result<Vec<BrokerOrder>, BrokerError> {
        Ok(Vec::new())
    }
    async fn get_order(&self, _l: &OrderLookup) -> Result<Option<BrokerOrder>, BrokerError> {
        Ok(None)
    }
    async fn list_fills(&self, _cursor: Option<String>) -> Result<FillPage, BrokerError> {
        Ok(FillPage {
            fills: vec![BrokerFill {
                execution_id: "M1".into(),
                client_order_id: Some("manual".into()),
                side: execution::Side::Buy,
                qty: 3,
                price: dec("40.00"),
                fee: dec("0"),
                venue_time: at(12),
                raw_digest: "sha256:r".into(),
                symbol: Some("KITE".into()),
            }],
            next_cursor: None,
            // Not tied to an execution, as most Alpaca FEE activities.
            fee_corrections: vec![BrokerFeeCorrection {
                execution_id: String::new(),
                fee: dec("0.02"),
                correction_id: Some("FEE-1".into()),
                ..BrokerFeeCorrection::default()
            }],
            unreadable: Vec::new(),
        })
    }
    async fn preview(&self, _r: &OrderRequest) -> Result<OrderPreview, BrokerError> {
        Err(BrokerError::Unsupported("test".into()))
    }
    async fn submit(&self, _r: &OrderRequest, _d: Duration) -> CommandOutcome {
        refuse()
    }
    async fn cancel(&self, _r: &CancelRequest, _d: Duration) -> CommandOutcome {
        refuse()
    }
    async fn replace(&self, _r: &ReplaceRequest, _d: Duration) -> CommandOutcome {
        refuse()
    }
    async fn subscribe_events(
        &self,
        _from: Option<String>,
    ) -> Result<BoxStream<'static, BrokerEvent>, BrokerError> {
        Err(BrokerError::Unsupported("test".into()))
    }
    async fn reconcile(&self) -> Result<ReconcileSnapshot, BrokerError> {
        Err(BrokerError::Unsupported("test".into()))
    }
}

fn refuse() -> CommandOutcome {
    CommandOutcome::Rejected {
        error: BrokerError::Unsupported("test".into()),
        response_digest: None,
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_shared_execution_is_booked_only_in_the_bound_tenant(owner: PgPool) {
    let a = world(owner).await;
    let b = World {
        owner: a.owner.clone(),
        pool: a.pool.clone(),
        seed: second_tenant(&a.owner).await,
    };
    sql(
        &a,
        "UPDATE desk.account SET created_at = '2026-11-01T00:00:00Z'",
    )
    .await;
    sqlx::query(
        "UPDATE desk.broker_connection SET support_status = 'withdrawn'
          WHERE tenant_id = $1 AND broker = 'alpaca'",
    )
    .bind(b.tenant().as_uuid())
    .execute(&a.owner)
    .await
    .unwrap();
    let runs = [
        (&b, b.run(2001, 0, "").await),
        (&a, a.run(2002, 0, "").await),
    ];
    sql(&a, "UPDATE desk.run_clock SET paused = true").await;
    // Tenant a's orders go to Alpaca: the worker serves no account routed elsewhere. Its
    // connection names a real broker account (a seeded `local:` placeholder binds nothing).
    sqlx::query(
        "UPDATE desk.broker_connection SET support_status = 'withdrawn'
          WHERE tenant_id = $1 AND broker = 'simulator'",
    )
    .bind(a.tenant().as_uuid())
    .execute(&a.owner)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE desk.broker_connection SET external_account_ref = 'PA-1'
          WHERE tenant_id = $1 AND broker = 'alpaca' AND environment = 'paper'",
    )
    .bind(a.tenant().as_uuid())
    .execute(&a.owner)
    .await
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path(), SimFaults::default());
    cfg.gateway = GatewayKind::AlpacaPaper;
    let ctx = context(&a, cfg, Some(Arc::new(OneFill)));
    for (w, run) in &runs {
        drive_briefly(w, &ctx, run).await;
    }
    let journals: Vec<(uuid::Uuid,)> = sqlx::query_as(
        "SELECT tenant_id FROM desk.journal_transaction WHERE kind = 'external_activity'",
    )
    .fetch_all(&a.owner)
    .await
    .unwrap();
    assert_eq!(journals, vec![(a.tenant().as_uuid(),)]);
    let breaks: Vec<(uuid::Uuid, String)> = sqlx::query_as(
        "SELECT tenant_id, severity FROM desk.reconciliation_break
          WHERE kind = 'external_activity' ORDER BY severity",
    )
    .fetch_all(&a.owner)
    .await
    .unwrap();
    // W10-2: this venue's account cannot be read (`OneFill::read_account`), so nothing was
    // compared: the sweep failed and holds `venue:sweep_failed` (critical) in the bound tenant
    // too, next to the breaks of the foreign execution.
    assert_eq!(
        breaks,
        vec![
            (a.tenant().as_uuid(), "critical".into()),
            (a.tenant().as_uuid(), "critical".into()),
            (a.tenant().as_uuid(), "warning".into()),
        ]
    );
    let sweep: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM desk.reconciliation_break
          WHERE status = 'open' AND details->>'ref' = 'venue:sweep_failed'",
    )
    .fetch_one(&a.owner)
    .await
    .unwrap();
    assert_eq!(sweep, 1);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_alpaca_paper_worker_without_a_real_binding_serves_nothing(owner: PgPool) {
    // Two seeded tenants: their `local:` placeholders are not broker accounts (FIX-EXEC2), so the
    // worker starts, binds nothing and takes no lease.
    let w = world(owner).await;
    second_tenant(&w.owner).await;
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = process(&w, dir.path(), "alpaca-worker");
    cfg.gateway = GatewayKind::AlpacaPaper;
    // A closed local port: no venue is ever reached.
    cfg.alpaca = Some(AlpacaConfig {
        base_url: "http://127.0.0.1:9".into(),
        stream_url: "ws://127.0.0.1:9/stream".into(),
        key_id: "k".into(),
        secret: "s".into(),
        allow_non_paper_host_for_tests: true,
        symbol_map: Default::default(),
    });
    let shutdown = CancellationToken::new();
    let worker = tokio::spawn(account_worker::run(cfg, shutdown.clone()));
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(!worker.is_finished(), "it runs instead of refusing");
    shutdown.cancel();
    worker.await.unwrap().expect("a clean stop");
    assert_eq!(
        w.count("SELECT count(*) FROM desk.account_writer_lease")
            .await,
        0
    );
    assert_eq!(
        w.count(
            "SELECT count(*) FROM desk.broker_connection
              WHERE broker = 'alpaca' AND external_account_ref NOT LIKE 'local:%'"
        )
        .await,
        0,
        "nothing named"
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_second_worker_waits_for_an_unexpired_lease(owner: PgPool) {
    let w = world(owner).await;
    let dir = tempfile::tempdir().unwrap();
    let run = approved(&w, 2001).await;
    let held = account_worker::lease::acquire(&w.pool, w.tenant(), w.account(), World::ENV, "a")
        .await
        .unwrap();
    let ctx = context(&w, config(dir.path(), SimFaults::default()), None);
    drive_briefly(&w, &ctx, &run).await;
    assert_eq!(w.epoch().await, held);
    assert!(ctx.epochs.lock().await.is_empty());
    assert_eq!(
        w.count("SELECT count(*) FROM desk.dispatch_attempt").await,
        0
    );
    assert!(!dir.path().join(format!("{}.json", run.id)).exists());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_fenced_worker_process_skips_the_account_and_keeps_running(owner: PgPool) {
    let w = world(owner).await;
    let dir = tempfile::tempdir().unwrap();
    approved(&w, 2001).await;
    sql(&w, "UPDATE desk.run_clock SET paused = true").await;
    let shutdown = CancellationToken::new();
    let worker = tokio::spawn(account_worker::run(
        process(&w, dir.path(), "first"),
        shutdown.clone(),
    ));
    eventually(
        &w,
        "lease taken with the worker's gateway",
        "SELECT count(*) FROM desk.account_writer_lease
          WHERE owner_id = 'first' AND gateway = 'simulator'",
        1,
    )
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    // Another writer takes the account over.
    sql(
        &w,
        "UPDATE desk.account SET writer_epoch = writer_epoch + 1",
    )
    .await;
    sql(
        &w,
        "UPDATE desk.account_writer_lease SET owner_id = 'second',
            writer_epoch = writer_epoch + 1, lease_expires_at = now() + interval '1 h'",
    )
    .await;
    let stolen = w.epoch().await;
    eventually(
        &w,
        "conflict recorded",
        "SELECT count(*) FROM desk.reconciliation_break WHERE kind = 'writer_conflict'",
        1,
    )
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!worker.is_finished(), "the process stays up");
    assert_eq!(w.epoch().await, stolen, "and does not steal the lease back");
    shutdown.cancel();
    worker.await.unwrap().unwrap();
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_fee_correction_missed_by_the_stream_is_booked_by_the_sync(owner: PgPool) {
    let w = world(owner).await;
    let dir = tempfile::tempdir().unwrap();
    // The closing fill and its late fee are both lost at the last bar: nothing follows them.
    let faults = SimFaults {
        late_fee_after_close: Some(dec("0.50")),
        disconnect_at_bar: Some(23),
        ..SimFaults::default()
    };
    let run = approved(&w, 2001).await;
    let first = context(&w, config(dir.path(), faults.clone()), None);
    drive_briefly(&w, &first, &run).await;
    let mut done = false;
    // Wait until the session reaches the dropped bar.
    for _ in 0..20 {
        if w.count("SELECT bar::bigint FROM desk.run_clock").await == 23 {
            done = true;
            break;
        }
        drive_briefly(&w, &first, &run).await;
    }
    assert!(done, "the session reached bar 23");
    assert_eq!(w.count("SELECT count(*) FROM desk.execution").await, 3);

    // A restarted worker sweeps the venue.
    let second = context(&w, config(dir.path(), faults), None);
    drive_briefly(&w, &second, &run).await;
    assert_eq!(w.count("SELECT count(*) FROM desk.execution").await, 4);
    assert_eq!(w.cash().await, (dec("25911.50"), dec("0")));
    assert!(
        w.open_breaks().await.is_empty(),
        "{:?}",
        w.open_breaks().await
    );
}
