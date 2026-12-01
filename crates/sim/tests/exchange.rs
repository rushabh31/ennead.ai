use domain::fixture::SessionFixture;
use execution::Side;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sim::{SimExchange, SimFaults, SimOrder, SimOrderKind, SimOrderRole, SimReport, SplitMix64};

const KITE: &str = "SYN:KITE";

fn fixture() -> SessionFixture {
    SessionFixture::from_json_str(include_str!(
        "../../../fixtures/earnings-session/session.json"
    ))
    .unwrap()
}

fn exchange(faults: SimFaults) -> SimExchange {
    SimExchange::new(&fixture(), 42, faults)
}

fn order(id: &str, side: Side, qty: i64, kind: SimOrderKind, role: SimOrderRole) -> SimOrder {
    SimOrder {
        client_order_id: id.into(),
        instrument_id: KITE.into(),
        side,
        qty,
        kind,
        role,
    }
}

fn entry(id: &str) -> SimOrder {
    order(
        id,
        Side::Buy,
        40,
        SimOrderKind::Limit(dec!(50.05)),
        SimOrderRole::Entry,
    )
}
fn exit(id: &str, qty: i64) -> SimOrder {
    order(
        id,
        Side::Sell,
        qty,
        SimOrderKind::Market,
        SimOrderRole::Exit,
    )
}
fn stop(id: &str, qty: i64, trigger: Decimal) -> SimOrder {
    order(
        id,
        Side::Sell,
        qty,
        SimOrderKind::Stop(trigger),
        SimOrderRole::Protective,
    )
}

/// (execution_id, qty, price, bar)
fn fills(reports: &[SimReport]) -> Vec<(String, i64, Decimal, u32)> {
    reports
        .iter()
        .filter_map(|r| match r {
            SimReport::Fill {
                execution_id,
                qty,
                price,
                bar,
                ..
            } => Some((execution_id.clone(), *qty, *price, *bar)),
            _ => None,
        })
        .collect()
}

fn f(id: &str, qty: i64, price: Decimal, bar: u32) -> (String, i64, Decimal, u32) {
    (id.into(), qty, price, bar)
}

/// Entry at bar 11, exits at 19 and 22, bars `from..=to`.
fn drive(ex: &mut SimExchange, from: u32, to: u32) -> Vec<SimReport> {
    let mut out = Vec::new();
    for bar in from..=to {
        out.extend(ex.on_bar(bar));
        if bar == 19 {
            out.extend(ex.submit(exit("x1", 25), 19));
        }
        if bar == 22 {
            out.extend(ex.submit(exit("x2", 15), 22));
        }
    }
    out
}

#[test]
fn splitmix64_matches_reference_sequence() {
    let mut r = SplitMix64::new(0);
    assert_eq!(r.next_u64(), 0xe220_a839_7b1d_cdaf);
    assert_eq!(r.next_u64(), 0x6e78_9e6a_a1b9_65f4);
    assert_eq!(r.next_u64(), 0x06c4_5d18_8009_454f);
}

#[test]
fn earnings_schedule_replay() {
    let mut ex = exchange(SimFaults::default());
    let ack = ex.submit(entry("e"), 11);
    assert_eq!(
        ack,
        vec![SimReport::Ack {
            client_order_id: "e".into(),
            sim_order_id: "SIM-1".into(),
            bar: 11
        }]
    );
    let reports = drive(&mut ex, 12, 23);
    assert_eq!(
        fills(&reports),
        vec![
            f("E1", 16, dec!(50.00), 12),
            f("E2", 24, dec!(50.05), 13),
            f("E2", 24, dec!(50.05), 13),
            f("X1", 25, dec!(50.80), 20),
            f("X2", 15, dec!(50.60), 23),
        ]
    );
    for r in &reports {
        if let SimReport::Fill { fee, .. } = r {
            assert_eq!(*fee, dec!(0.10));
        }
    }
    // The duplicate delivery is identical.
    let e2: Vec<_> = reports
        .iter()
        .filter(|r| matches!(r, SimReport::Fill { execution_id, .. } if execution_id == "E2"))
        .collect();
    assert_eq!(e2[0], e2[1]);
    // The fill log holds each execution once.
    let (log, cursor) = ex.fills_since(0);
    assert_eq!(
        fills(&log).iter().map(|x| x.0.clone()).collect::<Vec<_>>(),
        ["E1", "E2", "X1", "X2"]
    );
    assert_eq!(ex.fills_since(cursor), (vec![], cursor));
    assert_eq!(fills(&ex.fills_since(2).0).len(), 2);
    let s = ex.lookup("e").unwrap();
    assert_eq!((s.status.as_str(), s.qty, s.filled_qty), ("filled", 40, 40));
    assert_eq!(ex.position(KITE), 0);
    // 25884.60 + 2029.00 - 2001.20 - 0.40
    assert_eq!(ex.cash(), dec!(25912.00));
}

#[test]
fn reprocessing_a_bar_does_not_fill_twice() {
    let mut ex = exchange(SimFaults::default());
    ex.submit(entry("e"), 11);
    assert_eq!(fills(&ex.on_bar(12)).len(), 1);
    assert!(ex.on_bar(12).is_empty());
}

#[test]
fn nothing_fills_on_the_acknowledgement_bar() {
    let mut ex = exchange(SimFaults::default());
    ex.submit(exit("x", 5), 11);
    assert!(ex.on_bar(11).is_empty());
    assert_eq!(fills(&ex.on_bar(12)), vec![f("X1", 5, dec!(50.00), 12)]);
}

#[test]
fn entry_limit_is_never_filled_through() {
    let mut ex = exchange(SimFaults::default());
    ex.submit(
        order(
            "e",
            Side::Buy,
            40,
            SimOrderKind::Limit(dec!(50.01)),
            SimOrderRole::Entry,
        ),
        11,
    );
    let got: Vec<_> = (12..=23).flat_map(|b| ex.on_bar(b)).collect();
    assert_eq!(fills(&got), vec![f("E1", 16, dec!(50.00), 12)]);
    assert_eq!(ex.lookup("e").unwrap().status, "partially_filled");
}

#[test]
fn smaller_entry_is_capped_at_its_quantity() {
    let mut ex = exchange(SimFaults::default());
    let mut o = entry("e");
    o.qty = 20;
    ex.submit(o, 11);
    let got: Vec<_> = (12..=14).flat_map(|b| ex.on_bar(b)).collect();
    assert_eq!(
        fills(&got),
        vec![
            f("E1", 16, dec!(50.00), 12),
            f("E2", 4, dec!(50.05), 13),
            f("E2", 4, dec!(50.05), 13)
        ]
    );
}

#[test]
fn execution_ids_stay_unique_across_entries() {
    let mut ex = exchange(SimFaults::default());
    ex.submit(entry("a"), 11);
    ex.submit(entry("b"), 11);
    let got = fills(&ex.on_bar(12));
    assert_eq!(got.len(), 2);
    assert_ne!(got[0].0, got[1].0);
}

#[test]
fn protective_stop_triggers_on_low_and_is_numbered() {
    let mut ex = exchange(SimFaults::default());
    // Bar 15 low is 50.09, the first low <= 50.10 after bar 14.
    ex.submit(stop("s", 10, dec!(50.10)), 14);
    assert_eq!(fills(&ex.on_bar(15)), vec![f("S1", 10, dec!(50.10), 15)]);
}

#[test]
fn fixture_stop_never_triggers() {
    let mut ex = exchange(SimFaults::default());
    ex.submit(stop("s", 10, dec!(49.50)), 11);
    assert!((12..=23).all(|b| ex.on_bar(b).is_empty()));
    assert_eq!(ex.open_orders().len(), 1);
}

#[test]
fn resubmitting_a_known_client_id_returns_the_existing_ack() {
    let mut ex = exchange(SimFaults::default());
    let first = ex.submit(entry("e"), 11);
    assert_eq!(ex.submit(entry("e"), 15), first);
    assert_eq!(ex.open_orders().len(), 1);
}

#[test]
fn invalid_orders_are_rejected() {
    let mut ex = exchange(SimFaults::default());
    let mut zero = entry("z");
    zero.qty = 0;
    let mut other = entry("o");
    other.instrument_id = "SYN:NOPE".into();
    for o in [zero, other] {
        let id = o.client_order_id.clone();
        assert!(matches!(
            ex.submit(o, 11).as_slice(),
            [SimReport::Rejected { .. }]
        ));
        assert_eq!(ex.lookup(&id).unwrap().status, "rejected");
    }
}

#[test]
fn cancel_and_replace() {
    let mut ex = exchange(SimFaults::default());
    ex.submit(entry("e"), 11);
    ex.on_bar(12);
    assert_eq!(
        ex.cancel("e", 12),
        vec![SimReport::Canceled {
            client_order_id: "e".into(),
            bar: 12
        }]
    );
    assert!(ex.on_bar(13).is_empty());
    let s = ex.lookup("e").unwrap();
    assert_eq!((s.status.as_str(), s.filled_qty), ("canceled", 16));

    ex.submit(stop("s", 16, dec!(49.50)), 13);
    assert_eq!(
        ex.replace("s", 15, 14),
        vec![SimReport::Replaced {
            client_order_id: "s".into(),
            qty: 15
        }]
    );
    assert_eq!(ex.lookup("s").unwrap().qty, 15);
    assert!(matches!(
        ex.replace("s", 0, 14).as_slice(),
        [SimReport::Rejected { .. }]
    ));
    assert!(matches!(
        ex.replace("e", 50, 14).as_slice(),
        [SimReport::Rejected { .. }]
    ));
    assert!(matches!(
        ex.cancel("missing", 14).as_slice(),
        [SimReport::CancelRejected { .. }]
    ));
}

#[test]
fn save_load_round_trip_mid_session() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested/run.json");
    let fx = fixture();
    let mut a = SimExchange::load_or_new(&path, &fx, 42, SimFaults::default()).unwrap();
    a.submit(entry("e"), 11);
    drive(&mut a, 12, 19);
    a.save(&path).unwrap();
    let mut b = SimExchange::load_or_new(&path, &fx, 42, SimFaults::default()).unwrap();
    assert_eq!(drive(&mut a, 20, 23), drive(&mut b, 20, 23));
    assert_eq!(a.fills_since(0), b.fills_since(0));
}

#[test]
fn corrupt_state_is_an_error_not_a_fresh_book() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("run.json");
    std::fs::write(&path, "{not json").unwrap();
    let err = SimExchange::load_or_new(&path, &fixture(), 42, SimFaults::default()).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
}

#[test]
fn same_seed_gives_identical_outputs() {
    let run = || {
        let mut ex = exchange(SimFaults::default());
        let mut out = ex.submit(entry("e"), 11);
        out.extend(drive(&mut ex, 12, 23));
        (out, serde_json::to_string(&ex).unwrap())
    };
    assert_eq!(run(), run());
}

#[test]
fn fault_drop_ack_once() {
    let mut ex = exchange(SimFaults {
        drop_ack_once: true,
        ..Default::default()
    });
    assert!(ex.submit(entry("e"), 11).is_empty());
    assert_eq!(ex.lookup("e").unwrap().status, "accepted");
    assert_eq!(
        ex.submit(stop("s", 1, dec!(49.50)), 11).len(),
        1,
        "only once"
    );
    assert_eq!(fills(&ex.on_bar(12)).len(), 1);
}

#[test]
fn fault_reject_stop_after_partial() {
    let mut ex = exchange(SimFaults {
        reject_stop_after_partial: true,
        ..Default::default()
    });
    ex.submit(entry("e"), 11);
    assert!(matches!(
        ex.submit(stop("s0", 1, dec!(49.50)), 11).as_slice(),
        [SimReport::Ack { .. }]
    ));
    ex.on_bar(12);
    for id in ["s1", "s2"] {
        assert!(matches!(
            ex.submit(stop(id, 16, dec!(49.50)), 12).as_slice(),
            [SimReport::Rejected { .. }]
        ));
    }
    assert!(matches!(
        ex.replace("s0", 16, 12).as_slice(),
        [SimReport::Rejected { .. }]
    ));
    assert_eq!(ex.lookup("s0").unwrap().qty, 1);
    assert!(matches!(
        ex.submit(exit("x", 16), 12).as_slice(),
        [SimReport::Ack { .. }]
    ));
}

#[test]
fn fault_fill_after_cancel() {
    let mut ex = exchange(SimFaults {
        fill_after_cancel: true,
        ..Default::default()
    });
    ex.submit(entry("e"), 11);
    ex.on_bar(12);
    let got = ex.cancel("e", 12);
    assert_eq!(fills(&got)[0], f("E2", 24, dec!(50.05), 12));
    assert_eq!(
        got.last().unwrap(),
        &SimReport::CancelRejected {
            client_order_id: "e".into(),
            reason: "too_late_filled".into()
        }
    );
    assert!(ex.on_bar(13).is_empty());
    assert_eq!(ex.position(KITE), 40);
}

#[test]
fn fault_fill_after_cancel_with_remainder_cancels_it() {
    let mut ex = exchange(SimFaults {
        fill_after_cancel: true,
        ..Default::default()
    });
    ex.submit(entry("e"), 11);
    let got = ex.cancel("e", 11);
    assert_eq!(fills(&got), vec![f("E1", 16, dec!(50.00), 11)]);
    assert!(matches!(got.last(), Some(SimReport::Canceled { .. })));
    assert_eq!(ex.lookup("e").unwrap().filled_qty, 16);
}

#[test]
fn fault_conflicting_duplicate() {
    let mut ex = exchange(SimFaults {
        conflicting_duplicate: true,
        ..Default::default()
    });
    ex.submit(entry("e"), 11);
    ex.on_bar(12);
    let got = fills(&ex.on_bar(13));
    assert_eq!(
        got,
        vec![f("E2", 24, dec!(50.05), 13), f("E2", 24, dec!(50.10), 13)]
    );
    assert_eq!(ex.position(KITE), 40);
}

#[test]
fn fault_late_fee_after_close() {
    let mut ex = exchange(SimFaults {
        late_fee_after_close: Some(dec!(0.05)),
        ..Default::default()
    });
    ex.submit(entry("e"), 11);
    let got = drive(&mut ex, 12, 23);
    assert_eq!(
        got.last().unwrap(),
        &SimReport::FeeCorrection {
            execution_id: "X2".into(),
            fee: dec!(0.05),
            ordinal: 1,
        }
    );
    assert_eq!(
        got.iter()
            .filter(|r| matches!(r, SimReport::FeeCorrection { .. }))
            .count(),
        1
    );
    assert_eq!(ex.fills_since(0).0.last(), got.last());
    assert_eq!(ex.cash(), dec!(25911.95));
}

/// Two same-amount corrections of one execution, the second after the drill is re-armed.
fn two_corrections() -> Vec<SimReport> {
    let faults = SimFaults {
        late_fee_after_close: Some(dec!(0.05)),
        ..Default::default()
    };
    let mut ex = exchange(faults.clone());
    ex.submit(entry("e"), 11);
    drive(&mut ex, 12, 23);
    ex.set_faults(faults);
    ex.on_bar(24);
    ex.fills_since(0)
        .0
        .into_iter()
        .filter(|r| matches!(r, SimReport::FeeCorrection { .. }))
        .collect()
}

#[test]
fn fee_corrections_are_numbered_per_execution_and_deterministic() {
    let correction = |ordinal| SimReport::FeeCorrection {
        execution_id: "X2".into(),
        fee: dec!(0.05),
        ordinal,
    };
    assert_eq!(two_corrections(), vec![correction(1), correction(2)]);
    assert_eq!(two_corrections(), two_corrections());
}

#[test]
fn fee_correction_saved_without_an_ordinal_still_loads() {
    let old = r#"{"FeeCorrection":{"execution_id":"X2","fee":"0.05"}}"#;
    assert!(matches!(
        serde_json::from_str::<SimReport>(old).unwrap(),
        SimReport::FeeCorrection { ordinal: 0, .. }
    ));
}

#[test]
fn fault_disconnect_at_bar_loses_the_delivery_but_not_the_fill() {
    let mut ex = exchange(SimFaults {
        disconnect_at_bar: Some(13),
        ..Default::default()
    });
    ex.submit(entry("e"), 11);
    ex.on_bar(12);
    assert!(ex.on_bar(13).is_empty());
    assert_eq!(ex.lookup("e").unwrap().filled_qty, 40);
    assert_eq!(
        fills(&ex.fills_since(1).0),
        vec![f("E2", 24, dec!(50.05), 13)]
    );
}

#[test]
fn faults_default_to_off_when_deserialized() {
    let f: SimFaults = serde_json::from_str("{}").unwrap();
    assert_eq!(f, SimFaults::default());
}
