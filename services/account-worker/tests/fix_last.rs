//! Final review, major 1: an Alpaca paper worker never starts on an account whose orders go to
//! another venue.
#[path = "../../../crates/storage/tests/b1/support.rs"]
mod support;

use account_worker::WorkerConfig;
use brokers::alpaca::AlpacaConfig;
use domain::enums::GatewayKind;
use sqlx::PgPool;
use std::time::Duration;
use support::*;
use tokio_util::sync::CancellationToken;

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_alpaca_worker_refuses_to_start_on_an_account_routed_to_the_simulator(owner: PgPool) {
    // A fresh install: the proposed Alpaca row is the only binding, the simulator wins routing.
    let w = world(owner).await;
    let state = tempfile::tempdir().expect("state");
    let cfg = WorkerConfig {
        database_url: format!(
            "postgres://desk_worker:dev@localhost:5432/{}",
            w.owner.connect_options().get_database().expect("database")
        ),
        worker_id: "alpaca-worker".into(),
        gateway: GatewayKind::AlpacaPaper,
        sim_state_dir: state.path().to_path_buf(),
        fixtures_dir: state.path().to_path_buf(),
        strategies_dir: state.path().to_path_buf(),
        // A closed local port: no venue is ever reached.
        alpaca: Some(AlpacaConfig {
            base_url: "http://127.0.0.1:9".into(),
            stream_url: "ws://127.0.0.1:9/stream".into(),
            key_id: "k".into(),
            secret: "s".into(),
            allow_non_paper_host_for_tests: true,
            symbol_map: Default::default(),
        }),
        reconcile_interval: Duration::from_secs(30),
        sim_faults: sim::SimFaults::default(),
        decision_deadline: Duration::from_secs(345),
        live_trading: false,
    };
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        account_worker::run(cfg, CancellationToken::new()),
    )
    .await
    .expect("refuses instead of running");
    let error = format!("{:#}", result.expect_err("refused"));
    assert!(error.contains("routes to simulator"), "{error}");
    assert_eq!(
        w.count("SELECT count(*) FROM desk.account_writer_lease")
            .await,
        0
    );
}
