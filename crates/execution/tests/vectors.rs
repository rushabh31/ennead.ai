//! accounting.json#reducer_sequences and #protection_vectors, plus reducer invariants.
use chrono::{DateTime, Utc};
use domain::enums::OrderState;
use domain::ids::{IntentId, MandateId};
use execution::*;
use proptest::prelude::*;
use rust_decimal::Decimal;
use serde_json::Value;

fn vectors() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../contracts/test-vectors/accounting.json"
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn dec(v: &Value) -> Decimal {
    v.as_str().unwrap().parse().unwrap()
}

fn at() -> DateTime<Utc> {
    "2026-11-20T15:12:00Z".parse().unwrap()
}

fn fact(id: &str, qty: i64, price: Decimal) -> ExecFact {
    ExecFact {
        execution_id: id.into(),
        qty,
        price,
        fee: Decimal::new(10, 2),
        at: at(),
    }
}

fn event(e: &Value) -> OrderEvent {
    let s = |i: usize| e[i].as_str().unwrap().to_string();
    match s(0).as_str() {
        "submitted" => OrderEvent::Submitted,
        "send_timed_out" => OrderEvent::SendTimedOut,
        "acknowledged" => OrderEvent::Acknowledged {
            broker_order_id: s(1),
        },
        "fill" => OrderEvent::Fill(ExecFact {
            execution_id: s(1),
            qty: e[2].as_i64().unwrap(),
            price: dec(&e[3]),
            fee: dec(&e[4]),
            at: at(),
        }),
        "cancel_requested" => OrderEvent::CancelRequested,
        "canceled" => OrderEvent::Canceled,
        "cancel_rejected" => OrderEvent::CancelRejected { reason: s(1) },
        "lookup_found" => OrderEvent::LookupFound {
            broker_order_id: s(1),
            status: s(2),
        },
        "lookup_not_found" => OrderEvent::LookupNotFound,
        other => panic!("unknown vector event {other}"),
    }
}

/// Reservation left for a buy limit 50.05 with fee reserve 1.00 (2003.00 for 40 shares).
fn remaining(view: &OrderView) -> Decimal {
    view.executions
        .iter()
        .fold(Decimal::new(200300, 2), |r, e| {
            r - Decimal::from(e.qty) * e.price - e.fee
        })
}

#[test]
fn reducer_sequences() {
    let all = vectors();
    let cases = all["reducer_sequences"].as_array().unwrap();
    assert!(cases.len() >= 7);
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let qty = case["order"]["quantity"].as_i64().unwrap();
        let mut view = new_order(IntentId::new_v4(), Side::Buy, qty);
        let mut released = None;
        let mut last_effects = Vec::new();
        let mut break_kind = None;
        for (i, raw) in case["events"].as_array().unwrap().iter().enumerate() {
            let result = apply(&view, &event(raw));
            let label = match &result {
                ApplyResult::Applied { .. } => "Applied",
                ApplyResult::Duplicate => "Duplicate",
                ApplyResult::Conflict { .. } => "Conflict",
            };
            assert_eq!(label, case["expect_results"][i], "{name} event {i}");
            match result {
                ApplyResult::Applied { view: v, effects } => {
                    if effects.contains(&Effect::ReleaseReservation) {
                        released = Some(remaining(&v));
                    }
                    last_effects = effects;
                    view = v;
                }
                ApplyResult::Conflict { kind } => break_kind = Some(kind),
                ApplyResult::Duplicate => {}
            }
        }
        let want = &case["expect_final"];
        assert_eq!(view.state.as_str(), want["state"], "{name}");
        assert_eq!(view.filled_qty, want["filled_qty"], "{name}");
        assert_eq!(view.leaves_qty, want["leaves_qty"], "{name}");
        if let Some(ids) = want["executions"].as_array() {
            let got: Vec<_> = view
                .executions
                .iter()
                .map(|e| e.execution_id.clone())
                .collect();
            assert_eq!(
                &serde_json::json!(got),
                &Value::Array(ids.clone()),
                "{name}"
            );
        }
        if let Some(d) = want["cancel_disposition"].as_str() {
            assert_eq!(view.cancel_disposition.as_deref(), Some(d), "{name}");
        }
        if let Some(id) = want["broker_order_id"].as_str() {
            assert_eq!(view.broker_order_id.as_deref(), Some(id), "{name}");
        }
        if let Some(kind) = case["expect_break"].as_str() {
            let got = match break_kind.expect(name) {
                BreakKind::ConflictingExecution => "conflicting_execution",
                BreakKind::PositionMismatch => "position_mismatch",
                BreakKind::UnknownSubmission => "unknown_submission",
            };
            assert_eq!(got, kind, "{name}");
        }
        if case.get("expect_reservation_released").is_some() {
            assert_eq!(
                released,
                Some(dec(&case["expect_reservation_released"])),
                "{name}"
            );
        }
        if let Some(effects) = case["expect_effects_last"].as_array() {
            let got: Vec<_> = last_effects.iter().map(|e| format!("{e:?}")).collect();
            assert_eq!(
                &serde_json::json!(got),
                &Value::Array(effects.clone()),
                "{name}"
            );
        }
        if let Some(r) = case["expect_resend_allowed"].as_object() {
            assert_eq!(
                resend_allowed(&view, false),
                r["idempotent_client_order_id=false"]
            );
            assert_eq!(
                resend_allowed(&view, true),
                r["idempotent_client_order_id=true"]
            );
        }
    }
}

#[test]
fn protection_vectors() {
    for case in vectors()["protection_vectors"]["cases"].as_array().unwrap() {
        let n = |k: &str| case[k].as_i64().unwrap();
        let plan = plan_protection(n("held"), n("confirmed"), n("pending_exit"));
        assert_eq!(plan.desired, case["expect"]["desired"], "{case}");
        let got = plan.command.map(|c| match c {
            ProtectionCommand::Place { qty } => format!("place_stop {qty}"),
            ProtectionCommand::Replace { qty } => format!("replace_stop {qty}"),
            ProtectionCommand::Cancel => "cancel_stop".to_string(),
        });
        assert_eq!(serde_json::json!(got), case["expect"]["command"], "{case}");
    }
}

#[test]
fn late_events_never_rewind_a_terminal_order() {
    let mut view = new_order(IntentId::new_v4(), Side::Buy, 10);
    for ev in [OrderEvent::Submitted, OrderEvent::Canceled] {
        let ApplyResult::Applied { view: v, .. } = apply(&view, &ev) else {
            panic!("applied")
        };
        view = v;
    }
    for ev in [
        OrderEvent::SendTimedOut,
        OrderEvent::LookupNotFound,
        OrderEvent::CancelRequested,
        OrderEvent::Expired,
        OrderEvent::Rejected { reason: "x".into() },
        OrderEvent::Acknowledged {
            broker_order_id: "S".into(),
        },
    ] {
        let ApplyResult::Applied { view: v, .. } = apply(&view, &ev) else {
            panic!("applied")
        };
        assert_eq!(v.state, OrderState::Canceled, "{ev:?}");
    }
    // A fill that crossed the cancel is still booked; nothing is left working.
    let ApplyResult::Applied { view: v, effects } =
        apply(&view, &OrderEvent::Fill(fact("L1", 4, Decimal::ONE)))
    else {
        panic!("applied")
    };
    assert_eq!(
        (v.state, v.filled_qty, v.leaves_qty),
        (OrderState::Canceled, 4, 0)
    );
    assert!(effects.iter().any(|e| matches!(e, Effect::BookFill(_))));
}

#[test]
fn flatten_plan_is_deterministic_and_blocks_on_unknown() {
    let mandate = MandateId::new_v4();
    let pos = |i: &str, q| PositionView {
        instrument_id: i.into(),
        mandate_id: mandate,
        held_qty: q,
    };
    let mut working = new_order(IntentId::new_v4(), Side::Sell, 40);
    working.state = OrderState::Acknowledged;
    let mut done = new_order(IntentId::new_v4(), Side::Buy, 40);
    done.state = OrderState::Filled;
    let a = plan_flatten(
        &[pos("B", 5), pos("A", 40), pos("C", 0)],
        &[working.clone(), done.clone()],
        true,
    );
    let b = plan_flatten(
        &[pos("A", 40), pos("C", 0), pos("B", 5)],
        &[done, working.clone()],
        true,
    );
    assert_eq!(a, b);
    assert!(a.digest.starts_with("sha256:"));
    let lines: Vec<_> = a
        .lines
        .iter()
        .map(|l| (l.instrument_id.as_str(), l.sell_qty, l.held_qty))
        .collect();
    assert_eq!(lines, vec![("A", 40, 40), ("B", 5, 5)]);
    assert_eq!(a.cancels, vec![working.intent_id]);
    assert!(a.blocked_reasons.is_empty());

    let closed = plan_flatten(&[pos("A", 40)], &[], false);
    assert_eq!(closed.blocked_reasons.len(), 1);
    assert_ne!(closed.digest, a.digest);

    working.state = OrderState::SubmissionUnknown;
    let unknown = plan_flatten(&[pos("A", 40)], &[working], true);
    assert_eq!(unknown.blocked_reasons.len(), 1);
    assert!(unknown.cancels.is_empty());
}

fn any_event() -> impl Strategy<Value = OrderEvent> {
    prop_oneof![
        Just(OrderEvent::Submitted),
        Just(OrderEvent::SendTimedOut),
        Just(OrderEvent::Acknowledged {
            broker_order_id: "S1".into()
        }),
        Just(OrderEvent::Rejected { reason: "r".into() }),
        (0u8..6, -2i64..25, 1i64..3).prop_map(|(id, qty, price)| OrderEvent::Fill(fact(
            &format!("E{id}"),
            qty,
            Decimal::from(price)
        ))),
        Just(OrderEvent::CancelRequested),
        Just(OrderEvent::Canceled),
        Just(OrderEvent::CancelRejected {
            reason: "late".into()
        }),
        Just(OrderEvent::Expired),
        prop_oneof![
            Just("accepted"),
            Just("canceled"),
            Just("filled"),
            Just("rejected")
        ]
        .prop_map(|s| OrderEvent::LookupFound {
            broker_order_id: "S1".into(),
            status: s.into()
        }),
        Just(OrderEvent::LookupNotFound),
    ]
}

proptest! {
    #[test]
    fn filled_is_monotonic_and_bounded(events in prop::collection::vec(any_event(), 0..40)) {
        let mut view = new_order(IntentId::new_v4(), Side::Buy, 40);
        for ev in &events {
            if let ApplyResult::Applied { view: v, .. } = apply(&view, ev) {
                prop_assert!(v.filled_qty >= view.filled_qty);
                prop_assert!(v.filled_qty + v.leaves_qty <= v.quantity);
                prop_assert!(v.leaves_qty >= 0);
                prop_assert_eq!(v.filled_qty, v.executions.iter().map(|e| e.qty).sum::<i64>());
                view = v;
            }
        }
    }
}
