//! contracts/test-vectors/rust-design.json#sizing, and agreement with `size_long_capped` on
//! numeric.json#sizing and gap-stress.json#stress_cap_qty.
use risk::explain::{explain_long, SizingExplained};
use risk::sizing::{size_long_capped, Binding, SizingInput};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{json, Value};

fn load(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

fn design() -> Value {
    load(include_str!(
        "../../../contracts/test-vectors/rust-design.json"
    ))
}

fn d(v: &Value) -> Decimal {
    v.as_str().unwrap().parse().unwrap()
}

/// The base input; "same as planned_loss_binds" cases reuse it, with the one stated change.
fn base_input() -> SizingInput {
    serde_json::from_value(design()["sizing"][0]["input"].clone()).unwrap()
}

fn caps_json(e: &SizingExplained) -> Value {
    // caps_by_name is what S2 stores; its names must be the serde names of `Binding`.
    for (b, _) in &e.caps {
        assert_eq!(
            serde_json::to_value(b).unwrap(),
            json!(risk::binding_name(*b))
        );
    }
    json!(e.caps_by_name())
}

fn case(name: &str) -> (SizingInput, Option<i64>, Value) {
    let v = design();
    let c = v["sizing"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .unwrap()
        .clone();
    let mut input = base_input();
    if let Some(pl) = c["override"]["planned_loss"].as_str() {
        input.planned_loss = pl.parse().unwrap();
    }
    (input, c["stress_cap_qty"].as_i64(), c["expect"].clone())
}

fn check(name: &str) -> SizingExplained {
    let (input, stress, expect) = case(name);
    let e = explain_long(&input, stress);
    assert_eq!(e.quantity, expect["quantity"].as_i64().unwrap(), "{name}");
    assert_eq!(
        serde_json::to_value(e.binding).unwrap(),
        expect["binding"],
        "{name}"
    );
    assert_eq!(caps_json(&e), expect["caps"], "{name}");
    assert_eq!(
        e.error.map(|x| serde_json::to_value(x).unwrap()),
        expect.get("error").cloned(),
        "{name}"
    );
    e
}

#[test]
fn planned_loss_binds_at_1000_shares() {
    let e = check("planned_loss_binds");
    let (_, _, expect) = case("planned_loss_binds");
    assert_eq!(e.loss_per_share, Some(d(&expect["loss_per_share"])));
    let r = size_long_capped(&base_input(), None).unwrap();
    assert_eq!(r.cash_reservation, d(&expect["cash_reservation"]));
    assert_eq!(r.planned_loss_at_stop, d(&expect["planned_loss_at_stop"]));
    assert_eq!(r.stress_loss, d(&expect["stress_loss"]));
}

#[test]
fn stress_binds_at_400_shares() {
    assert_eq!(check("stress_binds").binding, Some(Binding::Stress));
}

#[test]
fn a_zero_size_still_returns_every_cap() {
    let e = check("zero_size_still_explains");
    assert_eq!(e.binding, Some(Binding::PlannedLoss));
    assert_eq!(e.caps.len(), 5);
}

#[test]
fn an_invalid_stop_returns_the_error_and_no_caps() {
    let mut i = base_input();
    i.stop_trigger = i.entry_limit;
    let e = explain_long(&i, None);
    assert_eq!(e.quantity, 0);
    assert_eq!(e.binding, None);
    assert!(e.caps.is_empty());
    assert_eq!(serde_json::to_value(e.error).unwrap(), "INVALID_STOP");
}

/// Agrees with `size_long_capped` on numeric.json#sizing, with no cap and with every
/// gap-stress.json#stress_cap_qty result (and one below each sized quantity).
#[test]
fn agrees_with_size_long_capped_on_every_existing_vector() {
    let numeric = load(include_str!("../../../contracts/test-vectors/numeric.json"));
    let gap = load(include_str!(
        "../../../contracts/test-vectors/gap-stress.json"
    ));
    let gap_caps: Vec<i64> = gap["stress_cap_qty"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["expect"].as_i64())
        .collect();
    let mut inputs: Vec<SizingInput> = numeric["sizing"]["cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| serde_json::from_value(c["input"].clone()).unwrap())
        .collect();
    inputs.push(base_input());
    let mut checked = 0;
    for i in &inputs {
        let mut stresses = vec![None];
        stresses.extend(gap_caps.iter().map(|q| Some(*q)));
        if let Ok(r) = size_long_capped(i, None) {
            stresses.extend([Some(r.quantity - 1), Some(r.quantity)]);
        }
        for s in stresses {
            let e = explain_long(i, s);
            match size_long_capped(i, s) {
                Ok(r) => {
                    assert_eq!(e.quantity, r.quantity, "{i:?} {s:?}");
                    assert_eq!(e.binding, Some(r.binding), "{i:?} {s:?}");
                    assert_eq!(e.loss_per_share, Some(r.loss_per_share));
                    assert_eq!(e.error, None);
                    let cap = |b| e.caps.iter().find(|(x, _)| *x == b).map(|(_, q)| *q);
                    assert_eq!(cap(Binding::Cash), Some(r.cash_max));
                    assert_eq!(cap(Binding::PlannedLoss), Some(r.loss_max));
                    assert_eq!(cap(Binding::Stress), s);
                }
                Err(err) => {
                    assert_eq!(e.quantity, 0, "{i:?} {s:?}");
                    assert_eq!(e.error, Some(err), "{i:?} {s:?}");
                }
            }
            checked += 1;
        }
    }
    assert!(checked > inputs.len());
}
