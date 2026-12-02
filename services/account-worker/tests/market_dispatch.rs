//! BE-MARKET: a Market run's entry is held at send time without fresh market data (wall clock),
//! and goes out once a fresh quote is stored. Fixture runs are not affected.
//!
//! Since 0015 a Market run has no fixture and needs a wall clock, so a fixture world run can no
//! longer be relabelled; the Market-entry hold is covered by the end-to-end Market proof.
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

fn ctx(w: &World, state: &Path) -> WorkerCtx {
    let text =
        std::fs::read_to_string(repo("fixtures/earnings-session/session.json")).expect("fixture");
    let sim = SimulatorAdapter::open(
        state.join("sim.json"),
        SessionFixture::from_json_str(&text).expect("fixture"),
        1,
        SimFaults::default(),
    )
    .expect("sim");
    WorkerCtx {
        pool: w.pool.clone(),
        cfg: Arc::new(WorkerConfig {
            database_url: String::new(),
            worker_id: "test-worker".into(),
            gateway: GatewayKind::Simulator,
            sim_state_dir: state.to_path_buf(),
            fixtures_dir: repo("fixtures"),
            strategies_dir: repo("strategies"),
            alpaca: None,
            reconcile_interval: Duration::from_secs(30),
            sim_faults: SimFaults::default(),
            decision_deadline: Duration::from_secs(345),
            live_trading: false,
        }),
        clock: Arc::new(domain::time::SystemClock),
        adapter: Arc::new(sim),
        sims: Arc::default(),
        epochs: Arc::default(),
        shutdown: CancellationToken::new(),
    }
}

async fn accepted_entry(w: &World, number: u32) -> Run {
    let run = w.run(number, 11, "approved").await;
    w.entry(&run).await;
    sqlx::query("UPDATE desk.workflow_run SET status = 'Accepted' WHERE run_id = $1")
        .bind(run.id.as_uuid())
        .execute(&w.owner)
        .await
        .expect("setup");
    run
}

async fn drive(c: &WorkerCtx, w: &World, run: &Run) {
    let held = tokio::time::timeout(
        Duration::from_millis(1500),
        run_fixture_session(c, w.tenant(), run.id),
    )
    .await;
    if let Ok(result) = held {
        result.expect("session");
    }
}

async fn attempts(w: &World) -> Vec<String> {
    sqlx::query_scalar("SELECT native_status FROM desk.dispatch_attempt ORDER BY attempt_no")
        .fetch_all(&w.owner)
        .await
        .expect("attempts")
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_fixture_entry_is_not_checked_for_market_data(owner: PgPool) {
    let w = world(owner).await;
    let run = accepted_entry(&w, 2103).await;
    let state = tempfile::tempdir().expect("tempdir");
    drive(&ctx(&w, state.path()), &w, &run).await;
    assert!(!attempts(&w)
        .await
        .iter()
        .any(|s| s == "local:stale_market_data"));
}
