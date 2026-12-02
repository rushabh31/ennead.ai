//! One scenario suite, three adapters.
mod support;

use async_trait::async_trait;
use brokers::conformance::{run, Report, ScenarioDriver};
use brokers::simulator::SimulatorAdapter;
use brokers::{BrokerAdapter, OrderLookup, SimFaults};
use std::sync::Arc;
#[cfg(feature = "testkit")]
use support::alpaca::{AlpacaDriver, MockAlpaca};
use support::mcp::{McpDriver, MockMcp};

struct SimDriver {
    sim: Arc<SimulatorAdapter>,
    other: Arc<SimulatorAdapter>,
    bar: u32,
}

impl SimDriver {
    async fn step(&mut self) {
        self.bar += 1;
        self.sim.advance_to(self.bar).await;
    }
}

#[async_trait]
impl ScenarioDriver for SimDriver {
    async fn induce_partial(&mut self, _cid: &str) {
        self.step().await;
    }
    async fn induce_cancel_race(&mut self, _cid: &str) {
        self.sim.set_faults(SimFaults {
            fill_after_cancel: true,
            ..Default::default()
        });
    }
    async fn induce_unknown_write(&mut self) {
        self.sim.set_faults(SimFaults {
            drop_ack_once: true,
            ..Default::default()
        });
    }
    async fn venue_submissions(&mut self, cid: &str) -> usize {
        let open = self.sim.list_open_orders().await.unwrap();
        open.iter().filter(|o| o.client_order_id == cid).count()
    }
    async fn induce_disconnect(&mut self, _cid: &str) {
        // The next bar (the second scheduled fill) is lost; the one after reconnects.
        self.sim.set_faults(SimFaults {
            disconnect_at_bar: Some(self.bar + 1),
            ..Default::default()
        });
        self.step().await;
        self.step().await;
    }
    async fn induce_throttle(&mut self) -> bool {
        false
    }
    async fn induce_fee_correction(&mut self) -> bool {
        self.sim.set_faults(SimFaults {
            late_fee_after_close: Some(rust_decimal_macros::dec!(0.05)),
            ..Default::default()
        });
        let held: i64 = self
            .sim
            .list_positions()
            .await
            .unwrap()
            .iter()
            .map(|p| p.qty)
            .sum();
        assert!(held > 0, "earlier scenarios leave a position to close");
        self.sim
            .submit(&support::market_exit("conf-close", held), support::DEADLINE)
            .await;
        self.step().await;
        true
    }
    async fn inject_foreign_data(&mut self) -> Vec<String> {
        self.other
            .submit(&support::entry("foreign-order"), support::DEADLINE)
            .await;
        let there = self
            .other
            .get_order(&OrderLookup::ByClientId("foreign-order".into()))
            .await;
        assert!(there.unwrap().is_some());
        vec!["foreign-order".into()]
    }
    async fn expire_auth(&mut self) -> bool {
        false
    }
}

fn check(report: Report, expected: &[&str]) {
    assert!(report.failed.is_empty(), "failed: {:#?}", report.failed);
    assert_eq!(report.passed, expected);
}

#[tokio::test]
async fn simulator_conforms() {
    let dir = tempfile::tempdir().unwrap();
    let open = |name: &str| {
        Arc::new(
            SimulatorAdapter::open(
                dir.path().join(name),
                support::fixture(),
                42,
                SimFaults::default(),
            )
            .unwrap(),
        )
    };
    let mut driver = SimDriver {
        sim: open("a.json"),
        other: open("b.json"),
        bar: 0,
    };
    let sim = driver.sim.clone();
    let report = run(sim.as_ref(), &mut driver).await;
    check(
        report,
        &[
            "endpoint_discovery",
            "account_reads",
            "submit_and_lookup",
            "partial_fills",
            "cancel_fill_race",
            "unknown_write",
            "reconnect",
            "fee_correction",
            "tenant_isolation",
            "unsupported_operations",
        ],
    );
}

#[cfg(feature = "testkit")]
#[tokio::test]
async fn alpaca_paper_conforms() {
    let mock = MockAlpaca::start().await;
    let adapter = mock.adapter();
    let report = run(&adapter, &mut AlpacaDriver(&mock)).await;
    check(
        report,
        &[
            "endpoint_discovery",
            "account_reads",
            "submit_and_lookup",
            "partial_fills",
            "cancel_fill_race",
            "unknown_write",
            "reconnect",
            "throttling",
            "tenant_isolation",
            "unsupported_operations",
            "expired_auth",
        ],
    );
}

/// The live arm (against the loopback mock, never the real service) passes the same scenarios as
/// the paper arm.
#[cfg(feature = "testkit")]
#[tokio::test]
async fn alpaca_live_conforms() {
    let mock = MockAlpaca::start().await;
    let adapter = mock.live_adapter();
    let report = run(&adapter, &mut AlpacaDriver(&mock)).await;
    check(
        report,
        &[
            "endpoint_discovery",
            "account_reads",
            "submit_and_lookup",
            "partial_fills",
            "cancel_fill_race",
            "unknown_write",
            "reconnect",
            "throttling",
            "tenant_isolation",
            "unsupported_operations",
            "expired_auth",
        ],
    );
}

#[tokio::test]
async fn robinhood_mcp_conforms() {
    let mock = MockMcp::start().await;
    let adapter = mock.adapter().await;
    let report = run(&adapter, &mut McpDriver(&mock)).await;
    check(
        report,
        &[
            "endpoint_discovery",
            "account_reads",
            "submit_and_lookup",
            "partial_fills",
            "cancel_fill_race",
            "unknown_write",
            "reconnect",
            "throttling",
            "tenant_isolation",
            "unsupported_operations",
            "expired_auth",
        ],
    );
}

/// The harness must be able to fail: a venue that never fills breaks the fill scenarios.
#[tokio::test]
async fn harness_reports_failures() {
    struct Inert(MockMcpRef);
    type MockMcpRef = Arc<MockMcp>;
    #[async_trait]
    impl ScenarioDriver for Inert {
        async fn induce_partial(&mut self, _cid: &str) {}
        async fn induce_cancel_race(&mut self, _cid: &str) {}
        async fn induce_unknown_write(&mut self) {}
        async fn venue_submissions(&mut self, cid: &str) -> usize {
            McpDriver(&self.0).venue_submissions(cid).await
        }
        async fn induce_disconnect(&mut self, _cid: &str) {}
        async fn induce_throttle(&mut self) -> bool {
            true
        }
        async fn induce_fee_correction(&mut self) -> bool {
            false
        }
        async fn inject_foreign_data(&mut self) -> Vec<String> {
            vec!["KITE".into(), "conf-lookup".into()]
        }
        async fn expire_auth(&mut self) -> bool {
            true
        }
    }
    let mock = Arc::new(MockMcp::start().await);
    let adapter = mock.adapter().await;
    let report = run(&adapter, &mut Inert(mock.clone())).await;
    let failed: Vec<_> = report.failed.iter().map(|f| f.0.as_str()).collect();
    for name in [
        "partial_fills",
        "cancel_fill_race",
        "unknown_write",
        "reconnect",
        "throttling",
        "tenant_isolation",
        "expired_auth",
    ] {
        assert!(failed.contains(&name), "{name} should fail: {failed:?}");
    }
}
