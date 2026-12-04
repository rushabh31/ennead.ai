//! C1: report-only win-rate statistics (Rust design §17). Golden values come from
//! contracts/test-vectors/rust-design.json#win_rate. Nothing here is a gate (D9 (a)).
use calibration::win_rate::*;
use rust_decimal::{Decimal, RoundingStrategy};
use serde_json::Value;
use std::str::FromStr;

fn vector() -> Value {
    let p = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../contracts/test-vectors/rust-design.json"
    );
    let v: Value =
        serde_json::from_str(&std::fs::read_to_string(p).expect("vector file")).expect("json");
    v["win_rate"].clone()
}
fn dec(v: &Value) -> Decimal {
    Decimal::from_str(v.as_str().expect("string")).expect("decimal")
}
fn n(v: &Value) -> u32 {
    v.as_u64().expect("count") as u32
}

#[test]
fn sixty_of_a_hundred_has_the_golden_wilson_bound() {
    let c = &vector()[0];
    // The golden bound (0.517810) needs the full-precision z: a 6 dp z gives
    // 0.5178094877, which rounds to 0.517809. So z is the existing norm_inv(0.95), checked to 8 dp (its approximation differs from the true quantile at the 9th).
    let z = calibration::stats::bonferroni_z(Decimal::new(5, 2), 1).expect("z");
    assert_eq!(
        z.round_dp_with_strategy(8, RoundingStrategy::MidpointNearestEven),
        dec(&c["z_one_sided_95"])
    );
    let (wins, closed) = (n(&c["wins"]), n(&c["closed"]));
    let lb = wilson_lower_bound(wins, closed, z).expect("bound");
    assert_eq!(
        lb.round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven),
        dec(&c["expect"]["wilson_lower_bound_6dp"])
    );

    // The same numbers through per-position nets: 60 winners, 40 losers.
    let nets: Vec<Decimal> = (0..closed)
        .map(|i| {
            if i < wins {
                Decimal::ONE
            } else {
                -Decimal::ONE
            }
        })
        .collect();
    let r = win_rate(&nets, z);
    assert_eq!((r.wins, r.closed), (wins, closed));
    assert_eq!(r.rate, Some(dec(&c["expect"]["rate"])));
    assert_eq!(r.lower_bound, Some(lb));
    assert_eq!(
        r.above_half,
        Some(c["expect"]["above_half"].as_bool().unwrap())
    );
}

#[test]
fn a_high_win_rate_can_still_lose_money() {
    let c = &vector()[1];
    let z = dec(&vector()[0]["z_one_sided_95"]);
    let mut nets = vec![Decimal::from_str("1.00").unwrap(); 9];
    nets.push(Decimal::from_str("-15.00").unwrap());
    let r = win_rate(&nets, z);
    assert_eq!((r.wins, r.closed), (n(&c["wins"]), n(&c["closed"])));
    assert_eq!(r.rate, Some(dec(&c["expect"]["rate"])));
    assert_eq!(r.net, dec(&c["expect"]["net"]));
}

#[test]
fn breakevens_stay_in_the_denominator() {
    let z = Decimal::from_str("1.644854").unwrap();
    let r = win_rate(
        &[Decimal::ONE, Decimal::ZERO, Decimal::ZERO, -Decimal::ONE],
        z,
    );
    assert_eq!((r.wins, r.closed), (1, 4));
    assert_eq!(r.rate, Some(Decimal::from_str("0.25").unwrap()));
}

#[test]
fn no_closed_position_reports_nulls_not_zero_division() {
    let r = win_rate(&[], Decimal::from_str("1.644854").unwrap());
    assert_eq!((r.wins, r.closed, r.net), (0, 0, Decimal::ZERO));
    assert_eq!((r.rate, r.lower_bound, r.above_half), (None, None, None));
    assert_eq!(wilson_lower_bound(0, 0, Decimal::ONE), None);
    assert_eq!(wilson_lower_bound(2, 1, Decimal::ONE), None);
}

#[test]
fn coverage_reports_fill_and_abstention_rates_per_eligible_opportunity() {
    let c = coverage(8, 2, 5, Decimal::from_str("-6.00").unwrap()).expect("coverage");
    assert_eq!(c.fill_rate, Some(Decimal::from_str("0.25").unwrap()));
    assert_eq!(c.abstention_rate, Some(Decimal::from_str("0.625").unwrap()));
    assert_eq!(
        c.net_per_opportunity,
        Some(Decimal::from_str("-0.75").unwrap())
    );

    let empty = coverage(0, 0, 0, Decimal::ZERO).expect("empty is valid");
    assert_eq!(
        (
            empty.fill_rate,
            empty.abstention_rate,
            empty.net_per_opportunity
        ),
        (None, None, None)
    );
    // More filled plus abstained than eligible is inconsistent input.
    assert!(coverage(3, 2, 2, Decimal::ZERO).is_none());
}
