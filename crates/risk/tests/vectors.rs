use domain::enums::{Authority, Environment, GateCode};
use proptest::prelude::*;
use risk::{evaluate_gates, size_long, GateContext, GateMandate, RiskError, SizingInput};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::Value;

fn vectors() -> Value {
    serde_json::from_str(include_str!("../../../contracts/test-vectors/numeric.json")).unwrap()
}

fn d(v: &Value) -> Decimal {
    v.as_str().unwrap().parse().unwrap()
}

#[test]
fn every_sizing_vector() {
    for case in vectors()["sizing"]["cases"].as_array().unwrap() {
        let input: SizingInput = serde_json::from_value(case["input"].clone()).unwrap();
        let expect = &case["expect"];
        match size_long(&input) {
            Err(e) => assert_eq!(serde_json::to_value(e).unwrap(), expect["error"], "{case}"),
            Ok(r) => {
                assert_eq!(r.quantity, expect["quantity"].as_i64().unwrap());
                assert_eq!(r.cash_max, expect["cash_max"].as_i64().unwrap());
                assert_eq!(r.loss_max, expect["loss_max"].as_i64().unwrap());
                assert_eq!(serde_json::to_value(r.binding).unwrap(), expect["binding"]);
                assert_eq!(r.loss_per_share, d(&expect["loss_per_share"]));
                assert_eq!(r.cash_reservation, d(&expect["cash_reservation"]));
                assert_eq!(r.planned_loss_at_stop, d(&expect["planned_loss_at_stop"]));
                assert_eq!(r.stress_loss, d(&expect["stress_loss"]));
            }
        }
    }
}

fn context(case: &Value) -> GateContext {
    let v = vectors();
    let p = &v["gates"]["proposal_context"];
    let m = &case["mandate"];
    GateContext {
        mandate: GateMandate {
            paused: m["paused"].as_bool().unwrap(),
            authority: m["authority"].as_str().unwrap().parse().unwrap(),
            strategies: serde_json::from_value(m["strategies"].clone()).unwrap(),
            capital: d(&m["capital"]),
            planned_loss: d(&m["planned_loss"]),
            stress_limit: d(&m["stress_limit"]),
            daily_loss: d(&m["daily_loss"]),
            daily_model_budget: d(&m["daily_model_budget"]),
        },
        account_available: d(&case["account_available"]),
        account_paused: false,
        environment: Environment::Paper,
        live_ready: false,
        outstanding_order: case["outstanding"].as_bool().unwrap(),
        strategy: p["strategy"].as_str().unwrap().into(),
        cash_reservation: d(&p["cash_reservation"]),
        planned_loss_at_stop: d(&p["planned_loss_at_stop"]),
        stress_loss: d(&p["stress_loss"]),
        expected_model_cost: d(&p["expected_model_cost"]),
    }
}

#[test]
fn every_gate_vector() {
    for case in vectors()["gates"]["cases"].as_array().unwrap() {
        let got = evaluate_gates(&context(case)).map(|(_, m)| m);
        assert_eq!(got.as_deref(), case["expect"].as_str(), "{case}");
    }
}

#[test]
fn a_live_ready_account_falls_through_to_the_other_gates() {
    let mut c = context(&vectors()["gates"]["cases"][1]);
    c.account_paused = true;
    c.environment = Environment::Live;
    c.live_ready = true;
    assert_eq!(evaluate_gates(&c).unwrap().0, GateCode::AccountPaused);
    c.account_paused = false;
    let paper = {
        let mut p = c.clone();
        p.environment = Environment::Paper;
        evaluate_gates(&p)
    };
    assert_eq!(evaluate_gates(&c), paper);
    // `live_ready` means nothing on paper, and defaults to false when absent.
    let mut json = serde_json::to_value(&c).unwrap();
    json.as_object_mut().unwrap().remove("live_ready");
    let back: GateContext = serde_json::from_value(json).unwrap();
    assert!(!back.live_ready);
    assert_eq!(evaluate_gates(&back).unwrap().0, GateCode::LiveDisabled);
}

#[test]
fn live_then_account_pause_precede_mandate_gates() {
    let mut c = context(&vectors()["gates"]["cases"][1]);
    c.account_paused = true;
    c.environment = Environment::Live;
    assert_eq!(evaluate_gates(&c).unwrap().0, GateCode::LiveDisabled);
    c.environment = Environment::Paper;
    let (code, msg) = evaluate_gates(&c).unwrap();
    assert_eq!(code, GateCode::AccountPaused);
    assert_eq!(msg, "Account is paused. New exposure is blocked.");
}

#[test]
fn account_available_and_daily_loss_are_checked() {
    let mut c = context(&vectors()["gates"]["cases"][0]);
    assert_eq!(c.mandate.authority, Authority::Review);
    c.account_available = dec!(2002.99);
    assert_eq!(evaluate_gates(&c).unwrap().0, GateCode::InsufficientCapital);
    c.account_available = dec!(2003);
    c.mandate.daily_loss = dec!(24.79);
    assert_eq!(evaluate_gates(&c).unwrap().0, GateCode::LossLimit);
}

fn worked() -> SizingInput {
    serde_json::from_value(vectors()["sizing"]["cases"][0]["input"].clone()).unwrap()
}

#[test]
fn degenerate_inputs_are_rejected_without_panicking() {
    let mut i = worked();
    i.lot_size = 0;
    assert_eq!(size_long(&i), Err(RiskError::ZeroSize));
    let mut i = worked();
    i.entry_limit = Decimal::ZERO;
    i.stop_trigger = dec!(-1);
    assert!(size_long(&i).is_err());
    let mut i = worked();
    i.fee_reserve = dec!(1000000);
    assert_eq!(size_long(&i), Err(RiskError::ZeroSize));
}

#[test]
fn quantity_rounds_down_to_the_lot() {
    let mut i = worked();
    i.lot_size = 25;
    assert_eq!(size_long(&i).unwrap().quantity, 25);
}

#[test]
fn sizing_and_gates_p99_under_10ms() {
    let input = worked();
    let ctx = context(&vectors()["gates"]["cases"][0]);
    let mut times: Vec<_> = (0..10_000)
        .map(|_| {
            let t = std::time::Instant::now();
            std::hint::black_box(size_long(std::hint::black_box(&input))).unwrap();
            std::hint::black_box(evaluate_gates(std::hint::black_box(&ctx)));
            t.elapsed()
        })
        .collect();
    times.sort();
    assert!(times[9_899] < std::time::Duration::from_millis(10));
}

proptest! {
    #[test]
    fn quantity_never_exceeds_a_cap(
        alloc in 0i64..10_000_000, reserve in 0i64..1_000, limit in 100i64..100_000,
        gap in 1i64..5_000, planned in 0i64..1_000_000,
        liq in 0i64..10_000, exp in 0i64..10_000, ceil in 0i64..10_000, lot in 1i64..200,
    ) {
        let cents = |v: i64| Decimal::new(v, 2);
        let mut i = worked();
        i.allocation_available = cents(alloc);
        i.fee_reserve = cents(reserve);
        i.entry_limit = cents(limit);
        i.stop_trigger = cents(limit - gap);
        i.planned_loss = cents(planned);
        i.liquidity_cap_qty = liq;
        i.exposure_cap_qty = exp;
        i.sizing_ceiling_qty = ceil;
        i.lot_size = lot;
        if let Ok(r) = size_long(&i) {
            prop_assert!(r.quantity > 0 && r.quantity % lot == 0);
            for cap in [r.cash_max, r.loss_max, liq, exp, ceil] {
                prop_assert!(r.quantity <= cap);
            }
            prop_assert!(r.cash_reservation <= i.allocation_available);
            prop_assert!(r.planned_loss_at_stop <= i.planned_loss);
        }
    }
}
