//! Fix wave DSP: the worker never sends an order to a gateway it was not stamped for.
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
use support::*;
use tokio_util::sync::CancellationToken;

fn repo(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(name)
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_gateway_mismatch_is_refused_locally_and_the_entry_stays_queued(owner: PgPool) {
    let w = world(owner).await;
    let run = w.run(2001, 11, "approved").await;
    w.entry(&run).await;
    sqlx::query("UPDATE desk.workflow_run SET status = 'Accepted'")
        .execute(&w.owner)
        .await
        .expect("accepted");
    sqlx::query("UPDATE desk.order_intent SET gateway = 'alpaca_paper'")
        .execute(&w.owner)
        .await
        .expect("gateway");
    let state = tempfile::tempdir().expect("tempdir");
    let text =
        std::fs::read_to_string(repo("fixtures/earnings-session/session.json")).expect("fixture");
    let unused = SimulatorAdapter::open(
        state.path().join("unused.json"),
        SessionFixture::from_json_str(&text).expect("fixture"),
        1,
        SimFaults::default(),
    )
    .expect("sim");
    let ctx = WorkerCtx {
        pool: w.pool.clone(),
        cfg: Arc::new(WorkerConfig {
            database_url: String::new(),
            worker_id: "test-worker".into(),
            gateway: GatewayKind::Simulator,
            sim_state_dir: state.path().to_path_buf(),
            fixtures_dir: repo("fixtures"),
            strategies_dir: repo("strategies"),
            alpaca: None,
            reconcile_interval: Duration::from_secs(30),
            sim_faults: SimFaults::default(),
            decision_deadline: Duration::from_secs(345),
            live_trading: false,
        }),
        clock: Arc::new(domain::time::SystemClock),
        adapter: Arc::new(unused),
        sims: Arc::default(),
        epochs: Arc::default(),
        shutdown: CancellationToken::new(),
    };

    let held = tokio::time::timeout(
        Duration::from_millis(1500),
        run_fixture_session(&ctx, w.tenant(), run.id),
    )
    .await;
    if let Ok(result) = held {
        result.expect("session");
    }

    assert_eq!(w.text("SELECT state FROM desk.order_intent").await, "ready");
    assert_eq!(
        w.text("SELECT DISTINCT native_status FROM desk.dispatch_attempt")
            .await,
        "local:gateway_unavailable"
    );
    assert_eq!(
        w.count("SELECT count(*) FROM desk.dispatch_attempt").await,
        1,
        "not retried in a tight loop"
    );
    assert_eq!(w.cash().await.1, dec("2003.00"), "reservation kept");
    assert!(w.open_breaks().await.is_empty());
}
