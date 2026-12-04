//! Sector cap (plan 2026-12-04 §2 D10 (a)): the account's open plus pending notional in one sector
//! stays within `SECTOR_CAP_FRACTION` of the mandate's capital after the entry.
use domain::enums::GateCode;
use risk::sector::{sector_cap, sector_check, SECTOR_CAP_FRACTION};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

#[test]
fn sector_cap_is_forty_percent_of_capital() {
    assert_eq!(SECTOR_CAP_FRACTION, dec!(0.40));
    assert_eq!(sector_cap(dec!(2050)), Some(dec!(820.00)));
}

#[test]
fn sector_check_equal_to_cap_passes() {
    assert_eq!(sector_check(dec!(300), dec!(520), dec!(820)), None);
    assert_eq!(sector_check(Decimal::ZERO, dec!(820), dec!(820)), None);
}

#[test]
fn sector_check_one_cent_over_refuses() {
    let refused = sector_check(dec!(300), dec!(520.01), dec!(820));
    assert_eq!(
        refused,
        Some((
            GateCode::ExposureLimit,
            GateCode::ExposureLimit.message(None, None)
        ))
    );
}

#[test]
fn sector_check_overflow_refuses() {
    assert!(sector_check(Decimal::MAX, dec!(1), Decimal::MAX).is_some());
}
