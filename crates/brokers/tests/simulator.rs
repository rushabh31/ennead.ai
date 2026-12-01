mod support;

use brokers::simulator::SimulatorAdapter;
use brokers::{
    capabilities_for, BrokerAdapter, BrokerError, BrokerEvent, CancelRequest, CommandOutcome,
    OrderLookup, SimFaults,
};
use domain::enums::{Environment, GatewayKind};
use futures::StreamExt;
use rust_decimal_macros::dec;
use support::{entry, fixture, market_exit, next_event, DEADLINE};

fn open(dir: &tempfile::TempDir, faults: SimFaults) -> SimulatorAdapter {
    SimulatorAdapter::open(dir.path().join("run.json"), fixture(), 42, faults).unwrap()
}

fn fill_ids(events: &[BrokerEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            BrokerEvent::Fill(f) => Some(f.execution_id.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn earnings_session_through_the_adapter() {
    let dir = tempfile::tempdir().unwrap();
    let sim = open(&dir, SimFaults::default());
    let mut stream = sim.subscribe_events(None).await.unwrap();
    sim.advance_to(11).await;
    let outcome = sim.submit(&entry("e"), DEADLINE).await;
    assert!(
        matches!(&outcome, CommandOutcome::Accepted { broker_order_id, native_status, response_digest }
            if broker_order_id == "SIM-1" && native_status == "accepted"
                && response_digest.starts_with("sha256:")),
        "{outcome:?}"
    );
    assert_eq!(
        next_event(&mut stream).await,
        BrokerEvent::Ack {
            client_order_id: "e".into(),
            broker_order_id: "SIM-1".into()
        }
    );
    let mut all = Vec::new();
    for bar in 12..=23 {
        let events = sim.advance_to(bar).await;
        for expected in &events {
            assert_eq!(&next_event(&mut stream).await, expected);
        }
        all.extend(events);
        if bar == 19 {
            sim.submit(&market_exit("x1", 25), DEADLINE).await;
            next_event(&mut stream).await;
        }
        if bar == 22 {
            sim.submit(&market_exit("x2", 15), DEADLINE).await;
            next_event(&mut stream).await;
        }
    }
    assert_eq!(fill_ids(&all), ["E1", "E2", "E2", "X1", "X2"]);
    let (BrokerEvent::Fill(first), BrokerEvent::Fill(second)) = (&all[1], &all[2]) else {
        panic!("expected the duplicate E2: {all:?}");
    };
    assert_eq!(first, second);
    assert_eq!(first.venue_time.to_rfc3339(), "2026-11-20T15:13:00+00:00");

    let page = sim.list_fills(None).await.unwrap();
    assert_eq!(page.fills.len(), 4);
    // The backfilled execution is byte-for-byte the streamed one (booking dedupes on the digest).
    assert_eq!(&page.fills[1], first);
    let cursor = page.next_cursor.unwrap();
    let rest = sim.list_fills(Some(cursor)).await.unwrap();
    assert!(rest.fills.is_empty() && rest.next_cursor.is_none());

    let snapshot = sim.reconcile().await.unwrap();
    assert_eq!(snapshot.account.cash, dec!(25912.00));
    assert!(snapshot.positions.is_empty() && snapshot.open_orders.is_empty());
    assert_eq!(snapshot.fills.len(), 4);
}

#[tokio::test]
async fn state_survives_a_restart_and_resubmit_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    {
        let sim = open(
            &dir,
            SimFaults {
                drop_ack_once: true,
                ..Default::default()
            },
        );
        sim.advance_to(11).await;
        let lost = sim.submit(&entry("e"), DEADLINE).await;
        assert!(matches!(lost, CommandOutcome::Unknown { .. }), "{lost:?}");
        sim.advance_to(12).await;
    }
    let sim = open(&dir, SimFaults::default());
    let found = sim
        .get_order(&OrderLookup::ByClientId("e".into()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (found.broker_order_id.as_str(), found.filled_qty),
        ("SIM-1", 16)
    );
    let by_broker = sim
        .get_order(&OrderLookup::ByBrokerId("SIM-1".into()))
        .await
        .unwrap();
    assert_eq!(by_broker, Some(found));
    assert!(
        sim.advance_to(12).await.is_empty(),
        "a bar is processed once"
    );
    let again = sim.submit(&entry("e"), DEADLINE).await;
    assert!(
        matches!(&again, CommandOutcome::Accepted { broker_order_id, .. } if broker_order_id == "SIM-1")
    );
    assert_eq!(sim.list_open_orders().await.unwrap().len(), 1);
    let positions = sim.list_positions().await.unwrap();
    assert_eq!(
        (
            positions[0].instrument_id.as_str(),
            positions[0].symbol.as_str(),
            positions[0].qty
        ),
        ("SYN:KITE", "KITE", 16)
    );
}

#[tokio::test]
async fn racing_fill_is_streamed_and_returned_by_the_next_advance() {
    let dir = tempfile::tempdir().unwrap();
    let sim = open(
        &dir,
        SimFaults {
            fill_after_cancel: true,
            ..Default::default()
        },
    );
    sim.advance_to(11).await;
    sim.submit(&entry("e"), DEADLINE).await;
    sim.advance_to(12).await;
    let mut stream = sim.subscribe_events(None).await.unwrap();
    let cancel = CancelRequest {
        client_order_id: "e".into(),
        broker_order_id: None,
    };
    let outcome = sim.cancel(&cancel, DEADLINE).await;
    assert!(
        matches!(&outcome, CommandOutcome::Rejected { error: BrokerError::Rejected { code, .. }, .. }
            if code == "too_late_filled"),
        "{outcome:?}"
    );
    assert_eq!(fill_ids(&[next_event(&mut stream).await]), ["E2"]);
    assert_eq!(fill_ids(&sim.advance_to(13).await), ["E2", "E2"]);
    assert!(sim.advance_to(14).await.is_empty());
}

#[tokio::test]
async fn disconnect_then_reconnect() {
    let dir = tempfile::tempdir().unwrap();
    let sim = open(
        &dir,
        SimFaults {
            disconnect_at_bar: Some(13),
            ..Default::default()
        },
    );
    sim.advance_to(11).await;
    sim.submit(&entry("e"), DEADLINE).await;
    sim.advance_to(12).await;
    assert_eq!(sim.advance_to(13).await, [BrokerEvent::Disconnected]);
    assert_eq!(sim.advance_to(14).await, [BrokerEvent::Reconnected]);
    assert_eq!(sim.list_fills(None).await.unwrap().fills.len(), 2);
}

#[tokio::test]
async fn subscribing_from_a_cursor_backfills() {
    let dir = tempfile::tempdir().unwrap();
    let sim = open(&dir, SimFaults::default());
    sim.advance_to(11).await;
    sim.submit(&entry("e"), DEADLINE).await;
    sim.advance_to(13).await;
    let stream = sim.subscribe_events(Some("1".into())).await.unwrap();
    let got: Vec<_> = stream.take(1).collect().await;
    assert_eq!(fill_ids(&got), ["E2"]);
    assert!(sim.subscribe_events(Some("nope".into())).await.is_err());
}

#[tokio::test]
async fn unsupported_order_type_is_a_typed_rejection() {
    let dir = tempfile::tempdir().unwrap();
    let sim = open(&dir, SimFaults::default());
    let mut order = entry("e");
    order.order_type = "stop_limit".into();
    assert!(matches!(
        sim.submit(&order, DEADLINE).await,
        CommandOutcome::Rejected {
            error: BrokerError::Unsupported(_),
            ..
        }
    ));
    let preview = sim.preview(&entry("p")).await.unwrap();
    assert_eq!(preview.estimated_cost, dec!(2002.10));
}

#[test]
fn static_capabilities_serialize_to_the_contract() {
    let schema: serde_json::Value = serde_json::from_str(include_str!(
        "../../../contracts/schemas/broker-capabilities.v1.json"
    ))
    .unwrap();
    let required: Vec<&str> = schema["required"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    for kind in GatewayKind::ALL {
        for env in Environment::ALL {
            let caps = capabilities_for(kind, env);
            let json = serde_json::to_value(&caps).unwrap();
            let object = json.as_object().unwrap();
            assert!(required.iter().all(|k| object.contains_key(*k)), "{kind}");
            assert!(object.keys().all(|k| schema["properties"].get(k).is_some()));
            for (field, values) in object {
                let allowed = &schema["properties"][field];
                if let Some(allowed) = allowed["enum"].as_array() {
                    assert!(allowed.contains(values), "{field}={values}");
                }
                if let Some(allowed) = allowed["items"]["enum"].as_array() {
                    assert!(values
                        .as_array()
                        .unwrap()
                        .iter()
                        .all(|v| allowed.contains(v)));
                }
            }
            if env == Environment::Live {
                // Alpaca live is gated by the live gate, not by its capabilities; every other
                // live entry stays disabled. None is certified.
                let disabled = caps.degraded_flags.iter().any(|f| f == "live_disabled");
                assert_eq!(disabled, kind != GatewayKind::AlpacaLive, "{kind}");
                assert_ne!(caps.support_status, "live_certified");
            }
        }
    }
    let sim = capabilities_for(GatewayKind::Simulator, Environment::Paper);
    assert!(sim.idempotent_client_order_id && sim.native_stop && sim.replace && !sim.brackets_oco);
    let alpaca = capabilities_for(GatewayKind::AlpacaPaper, Environment::Paper);
    assert_eq!(alpaca.broker, "alpaca");
    // A duplicate client order id is answered with a lookup (R2-3).
    assert!(alpaca.idempotent_client_order_id);
    let live = capabilities_for(GatewayKind::AlpacaLive, Environment::Live);
    assert_eq!(
        (live.broker.as_str(), live.support_status.as_str()),
        ("alpaca", "proposed")
    );
    assert!(live.native_stop);
    assert!(live
        .degraded_flags
        .contains(&"never_exercised_against_real_service".to_string()));
    let crossed = capabilities_for(GatewayKind::AlpacaLive, Environment::Paper);
    assert!(crossed
        .degraded_flags
        .contains(&"venue_environment_mismatch".to_string()));
    let mcp = capabilities_for(GatewayKind::RobinhoodMcp, Environment::Paper);
    assert_eq!(mcp.support_status, "proposed");
    assert!(mcp
        .degraded_flags
        .contains(&"paper_simulated_by_internal_simulator".to_string()));
}

/// (correction ids on the feed, corrections listed, corrections in the reconcile snapshot)
async fn late_fees() -> [Vec<Option<String>>; 3] {
    let faults = SimFaults {
        late_fee_after_close: Some(dec!(0.05)),
        ..Default::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let sim = open(&dir, faults.clone());
    sim.advance_to(11).await;
    sim.submit(&entry("e"), DEADLINE).await;
    let mut events = Vec::new();
    for bar in 12..=23 {
        events.extend(sim.advance_to(bar).await);
        if bar == 19 {
            sim.submit(&market_exit("x1", 25), DEADLINE).await;
        }
        if bar == 22 {
            sim.submit(&market_exit("x2", 15), DEADLINE).await;
        }
    }
    sim.set_faults(faults);
    events.extend(sim.advance_to(24).await);
    let streamed = events
        .into_iter()
        .filter_map(|e| match e {
            BrokerEvent::FeeCorrection { correction_id, .. } => Some(correction_id),
            _ => None,
        })
        .collect();
    let ids =
        |c: Vec<brokers::BrokerFeeCorrection>| c.into_iter().map(|c| c.correction_id).collect();
    let listed = ids(sim.list_fills(None).await.unwrap().fee_corrections);
    let snapshot = ids(sim.reconcile().await.unwrap().fee_corrections);
    [streamed, listed, snapshot]
}

#[tokio::test]
async fn fee_corrections_carry_distinct_deterministic_ids_everywhere() {
    let expected = vec![Some("X2:fee:1".to_string()), Some("X2:fee:2".to_string())];
    let first = late_fees().await;
    assert_eq!(first, [expected.clone(), expected.clone(), expected]);
    assert_eq!(late_fees().await, first);
}
