//! Sector cap (plan 2026-12-04 §2 D10 (a), spec §7 "sector caps"). Pure: the caller reads the
//! sector from the person-kept `desk.sector_map` (an unmapped symbol is its own sector) and the
//! account's open plus pending notional in it. Only tightens: it runs after `evaluate_policy` passes.
use domain::enums::GateCode;
use rust_decimal::Decimal;

/// User decision 2026-12-03 (rebuild §2 D10, 40% confirmed by the user): one sector holds at most
/// this fraction of the mandate's capital, the same capital basis as the #10 account gross cap.
pub const SECTOR_CAP_FRACTION: Decimal = Decimal::from_parts(40, 0, 0, false, 2);

/// `SECTOR_CAP_FRACTION` of `capital`; `None` on overflow (the caller refuses).
pub fn sector_cap(capital: Decimal) -> Option<Decimal> {
    capital.checked_mul(SECTOR_CAP_FRACTION)
}

/// `EXPOSURE_LIMIT` when the sector's exposure plus the entry's notional exceeds `cap`. Equal to
/// the cap passes. Overflow refuses.
pub fn sector_check(
    sector_exposure: Decimal,
    notional: Decimal,
    cap: Decimal,
) -> Option<(GateCode, String)> {
    let within = sector_exposure
        .checked_add(notional)
        .is_some_and(|after| after <= cap);
    (!within).then(|| {
        (
            GateCode::ExposureLimit,
            GateCode::ExposureLimit.message(None, None),
        )
    })
}
