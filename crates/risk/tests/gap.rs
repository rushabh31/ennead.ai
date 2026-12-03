//! Slice N-B: gap stress and the stress size cap, asserted against
//! contracts/test-vectors/gap-stress.json (decimals compared by value).
use risk::gap::{gap_fraction, gap_stress_exit, stress_cap_qty, GapDay, GapError, GAP_FLOOR};
use risk::sizing::{size_long, size_long_capped};
use risk::{Binding, RiskError, SizingInput};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::Value;

fn vectors() -> Value {
    serde_json::from_str(include_str!(
        "../../../contracts/test-vectors/gap-stress.json"
    ))
    .unwrap()
}

fn d(v: &Value) -> Decimal {
    v.as_str().unwrap().parse().unwrap()
}

fn code(e: GapError) -> &'static str {
    match e {
        GapError::TooFewSessions => "too_few_sessions",
        GapError::InvalidPrice => "invalid_price",
        GapError::InvalidStress => "invalid_stress",
        GapError::InvalidLot => "invalid_lot",
        GapError::Overflow => "overflow",
        GapError::NotBuilt => "not_built",
    }
}

/// gap-stress.json#days_rule
fn days(spec: &Value) -> Vec<GapDay> {
    let price = d(&spec["price"]);
    let mut out = vec![
        GapDay {
            open: price,
            close: price
        };
        spec["count"].as_u64().unwrap() as usize
    ];
    for o in spec["overrides"].as_array().unwrap() {
        let bar = &mut out[o["index"].as_u64().unwrap() as usize];
        if let Some(v) = o.get("open") {
            bar.open = d(v);
        }
        if let Some(v) = o.get("close") {
            bar.close = d(v);
        }
    }
    out
}

#[test]
fn every_gap_fraction_vector() {
    for case in vectors()["gap_fraction"].as_array().unwrap() {
        let got = gap_fraction(&days(&case["days"]));
        let expect = &case["expect"];
        match expect.get("error") {
            Some(e) => assert_eq!(code(got.unwrap_err()), e.as_str().unwrap(), "{case}"),
            None => assert_eq!(got.unwrap(), d(&expect["gap"]), "{case}"),
        }
    }
}

#[test]
fn every_gap_stress_exit_vector() {
    for case in vectors()["gap_stress_exit"].as_array().unwrap() {
        let gap = match case.get("gap") {
            Some(g) => d(g),
            None => {
                let f = &case["gap_from"];
                let (prior, open) = (d(&f["prior_close"]), d(&f["open"]));
                (prior - open) / prior
            }
        };
        let got = gap_stress_exit(d(&case["today_stress_exit"]), d(&case["entry_limit"]), gap);
        assert_eq!(got.unwrap(), d(&case["expect"]), "{case}");
    }
}

#[test]
fn every_stress_cap_qty_vector() {
    for case in vectors()["stress_cap_qty"].as_array().unwrap() {
        let got = stress_cap_qty(
            d(&case["stress_limit"]),
            d(&case["expected_entry"]),
            d(&case["stress_exit"]),
            case["lot_size"].as_i64().unwrap(),
        );
        let expect = &case["expect"];
        match expect.get("error") {
            Some(e) => assert_eq!(code(got.unwrap_err()), e.as_str().unwrap(), "{case}"),
            None => assert_eq!(got.unwrap(), expect.as_i64().unwrap(), "{case}"),
        }
    }
}

#[test]
fn degenerate_inputs_are_refused_without_panicking() {
    let flat = vec![
        GapDay {
            open: dec!(100),
            close: dec!(100)
        };
        250
    ];
    let mut bad = flat.clone();
    bad[7].close = Decimal::ZERO;
    assert_eq!(gap_fraction(&bad), Err(GapError::InvalidPrice));
    assert_eq!(gap_fraction(&[]), Err(GapError::TooFewSessions));
    assert_eq!(
        gap_stress_exit(dec!(48.90), Decimal::ZERO, GAP_FLOOR),
        Err(GapError::InvalidPrice)
    );
    assert_eq!(
        gap_stress_exit(dec!(48.90), dec!(50), dec!(-0.01)),
        Err(GapError::InvalidStress)
    );
    // A gap of the whole price still leaves the 0.01 floor, never zero or negative.
    assert_eq!(
        gap_stress_exit(dec!(48.90), dec!(50), dec!(1)),
        Ok(dec!(0.01))
    );
    assert_eq!(
        stress_cap_qty(dec!(100), dec!(50), dec!(45), 0),
        Err(GapError::InvalidLot)
    );
    assert_eq!(stress_cap_qty(dec!(-5), dec!(50), dec!(45), 1), Ok(0));
    assert_eq!(
        stress_cap_qty(Decimal::MAX, dec!(50), dec!(49.99), 1),
        Err(GapError::Overflow)
    );
}

fn worked() -> SizingInput {
    let v: Value =
        serde_json::from_str(include_str!("../../../contracts/test-vectors/numeric.json")).unwrap();
    serde_json::from_value(v["sizing"]["cases"][0]["input"].clone()).unwrap()
}

#[test]
fn the_intraday_size_is_unchanged_without_a_cap() {
    let i = worked();
    assert_eq!(size_long_capped(&i, None), size_long(&i));
}

#[test]
fn the_stress_cap_binds_and_rounds_to_the_lot() {
    let i = worked();
    let base = size_long(&i).unwrap();
    let mut capped = size_long_capped(&i, Some(base.quantity - 1)).unwrap();
    assert_eq!(capped.binding, Binding::Stress);
    assert_eq!(capped.quantity, base.quantity - 1);
    assert_eq!(serde_json::to_value(capped.binding).unwrap(), "stress");
    // Equal to another cap: the earlier binding keeps precedence.
    capped = size_long_capped(&i, Some(base.quantity)).unwrap();
    assert_eq!(capped, base);
    // A larger cap changes nothing.
    assert_eq!(size_long_capped(&i, Some(i64::MAX)).unwrap(), base);
    // A cap below one lot refuses the entry.
    let mut lots = i.clone();
    lots.lot_size = 5;
    assert_eq!(size_long_capped(&lots, Some(4)), Err(RiskError::ZeroSize));
    assert_eq!(size_long_capped(&lots, Some(7)).unwrap().quantity, 5);
}
