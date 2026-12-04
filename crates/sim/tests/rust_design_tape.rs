//! SIM1: the simulator plays the Rust design spec's tape (§16), with the spec's own prices
//! (`contracts/test-vectors/rust-design.json#scenarios`). The earnings fixture is reshaped in
//! memory only; the fixture file stays frozen.
use domain::fixture::{BarRow, ScheduledFill, SessionFixture};
use execution::Side;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sim::{SimExchange, SimFaults, SimOrder, SimOrderKind, SimOrderRole, SimReport};

const KITE: &str = "SYN:KITE";

fn slot(bar_offset: u32, id: &str, quantity: i64, price: Decimal) -> ScheduledFill {
    ScheduledFill {
        bar_offset,
        execution_id: id.into(),
        quantity,
        price,
        deliveries: 1,
    }
}

fn fixture() -> SessionFixture {
    SessionFixture::from_json_str(include_str!(
        "../../../fixtures/earnings-session/session.json"
    ))
    .unwrap()
}

/// The spec's range: high 50.00, a gap-down bar (open 49.30) at bar 5.
fn tape(entry: Vec<ScheduledFill>, faults: SimFaults) -> SimExchange {
    let mut fx = fixture();
    let row = |i, o, h, l, c| BarRow(i, o, h, l, c, 10_000);
    fx.bars.rows = vec![
        row(0, dec!(49.90), dec!(50.00), dec!(49.85), dec!(49.98)),
        row(1, dec!(49.98), dec!(50.02), dec!(49.97), dec!(50.00)),
        row(2, dec!(50.00), dec!(50.04), dec!(49.99), dec!(50.02)),
        row(3, dec!(50.02), dec!(50.05), dec!(49.90), dec!(49.95)),
        row(4, dec!(49.95), dec!(49.96), dec!(49.70), dec!(49.75)),
        row(5, dec!(49.30), dec!(49.40), dec!(49.20), dec!(49.35)),
    ];
    fx.fill_schedule.entry = entry;
    fx.fill_schedule.fee_per_execution = Decimal::ZERO;
    fx.fill_schedule.ack_bar_offset = 0;
    SimExchange::new(&fx, 42, faults)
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

/// (qty, price)
fn fills(reports: &[SimReport]) -> Vec<(i64, Decimal)> {
    reports
        .iter()
        .filter_map(|r| match r {
            SimReport::Fill { qty, price, .. } => Some((*qty, *price)),
            _ => None,
        })
        .collect()
}

fn spec_entry() -> Vec<ScheduledFill> {
    vec![
        slot(1, "E1", 500, dec!(50.00)),
        slot(2, "E2", 500, dec!(50.02)),
    ]
}

fn entry(qty: i64) -> SimOrder {
    order(
        "entry",
        Side::Buy,
        qty,
        SimOrderKind::Limit(dec!(50.02)),
        SimOrderRole::Entry,
    )
}

#[test]
fn entry_fills_500_at_50_00_then_500_at_50_02() {
    let mut ex = tape(spec_entry(), SimFaults::default());
    ex.submit(entry(1000), 0);
    assert_eq!(fills(&ex.on_bar(1)), vec![(500, dec!(50.00))]);
    assert_eq!(fills(&ex.on_bar(2)), vec![(500, dec!(50.02))]);
    assert_eq!(ex.position(KITE), 1000);
    assert_eq!(ex.lookup("entry").unwrap().status, "filled");
    // Scenario 01: cash paid 50010.00, average entry 50.01.
    let opening = SimExchange::new(&fixture(), 42, SimFaults::default()).cash();
    assert_eq!(opening - ex.cash(), dec!(50010.00));
}

#[test]
fn stop_at_49_62_gaps_and_fills_at_49_30() {
    let mut ex = tape(spec_entry(), SimFaults::default());
    ex.submit(entry(1000), 0);
    ex.on_bar(1);
    ex.on_bar(2);
    let stop = order(
        "stop",
        Side::Sell,
        1000,
        SimOrderKind::Stop(dec!(49.62)),
        SimOrderRole::Protective,
    );
    ex.submit(stop, 2);
    // Bar 4's low 49.70 stays above the trigger.
    assert!(fills(&ex.on_bar(3)).is_empty());
    assert!(fills(&ex.on_bar(4)).is_empty());
    // Bar 5 opens at 49.30, below the 49.62 trigger: the stop fills at the open, not the trigger.
    assert_eq!(fills(&ex.on_bar(5)), vec![(1000, dec!(49.30))]);
    assert_eq!(ex.position(KITE), 0);
}

#[test]
fn cancel_crosses_a_100_share_fill() {
    // Scenario 17: 400 held, the entry still working; CloseAll's cancel meets a late 100-share fill.
    let schedule = vec![
        slot(1, "E1", 400, dec!(50.01)),
        slot(2, "E2", 100, dec!(50.01)),
    ];
    let mut ex = tape(
        schedule,
        SimFaults {
            fill_after_cancel: true,
            ..Default::default()
        },
    );
    ex.submit(entry(500), 0);
    assert_eq!(fills(&ex.on_bar(1)), vec![(400, dec!(50.01))]);
    let got = ex.cancel("entry", 1);
    assert_eq!(fills(&got), vec![(100, dec!(50.01))]);
    assert_eq!(
        got.last().unwrap(),
        &SimReport::CancelRejected {
            client_order_id: "entry".into(),
            reason: "too_late_filled".into()
        }
    );
    assert_eq!(ex.position(KITE), 500);
    assert!(fills(&ex.on_bar(2)).is_empty());
    // CloseAll sells all 500 and the book is flat.
    let close = order(
        "close",
        Side::Sell,
        500,
        SimOrderKind::Market,
        SimOrderRole::Exit,
    );
    ex.submit(close, 2);
    assert_eq!(fills(&ex.on_bar(3)), vec![(500, dec!(49.95))]);
    assert_eq!(ex.position(KITE), 0);
}
