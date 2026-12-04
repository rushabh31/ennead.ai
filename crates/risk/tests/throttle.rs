//! #10: the graded drawdown throttle halves the planned loss used for sizing from half the
//! drawdown limit on; the latch at the full limit is the policy gate's, unchanged.
use proptest::prelude::*;
use risk::sizing::throttled_planned_loss;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

#[test]
fn halves_from_half_the_drawdown_limit() {
    assert_eq!(
        throttled_planned_loss(dec!(25), dec!(0), dec!(100)),
        dec!(25)
    );
    assert_eq!(
        throttled_planned_loss(dec!(25), dec!(49.99), dec!(100)),
        dec!(25)
    );
    assert_eq!(
        throttled_planned_loss(dec!(25), dec!(50), dec!(100)),
        dec!(12.5)
    );
    assert_eq!(
        throttled_planned_loss(dec!(25), dec!(120), dec!(100)),
        dec!(12.5)
    );
}

#[test]
fn no_drawdown_is_never_throttled() {
    // A zero limit allows no drawdown, but no drawdown is not a breach (limits.rs).
    assert_eq!(throttled_planned_loss(dec!(25), dec!(0), dec!(0)), dec!(25));
    assert_eq!(
        throttled_planned_loss(dec!(25), dec!(0.01), dec!(0)),
        dec!(12.5)
    );
}

proptest! {
    #[test]
    fn throttle_only_tightens(loss in 0i64..100_000, dd in 0i64..100_000, limit in 0i64..100_000) {
        let (loss, dd, limit) = (Decimal::new(loss, 2), Decimal::new(dd, 2), Decimal::new(limit, 2));
        let got = throttled_planned_loss(loss, dd, limit);
        let halved = dd > Decimal::ZERO && dd * Decimal::TWO >= limit;
        prop_assert_eq!(got, if halved { loss / Decimal::TWO } else { loss });
        prop_assert!(got <= loss);
    }
}
