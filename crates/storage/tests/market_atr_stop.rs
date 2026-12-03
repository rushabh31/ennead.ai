//! Firm review #9: a volatility-stop Market version (gap-drift@1) sizes from the ATR stop fixed in
//! the run's terms, and refuses to price without one; a fixed-stop version ignores it.
use domain::live::RunSource;
use rust_decimal_macros::dec;
use std::path::PathBuf;
use storage::market_proposal::resolved_exit;

fn manifest(id: &str) -> strategy::StrategyManifest {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../strategies");
    strategy::manifest::load_manifests_for(&dir, RunSource::Market)
        .unwrap()
        .into_iter()
        .find(|m| m.strategy_version_id == id)
        .unwrap()
}

#[test]
fn gap_drift_sizes_from_its_atr_stop_and_refuses_without_one() {
    let m = manifest("gap-drift@1");
    let p = resolved_exit(&m, dec!(100.00), 10, 30, 389, Some(dec!(-300.00))).unwrap();
    // 300 bp under the 100.00 anchor, not the -800 bp cap.
    assert_eq!(p.protective_stop.trigger, dec!(97.00));
    let e = resolved_exit(&m, dec!(100.00), 10, 30, 389, None).unwrap_err();
    assert_eq!(e.code, "ATR_STOP_UNAVAILABLE");
}

#[test]
fn a_fixed_stop_version_ignores_the_atr_term() {
    let m = manifest("event-continuation@6");
    let fixed = resolved_exit(&m, dec!(100.00), 10, 30, 389, None).unwrap();
    let with = resolved_exit(&m, dec!(100.00), 10, 30, 389, Some(dec!(-300.00))).unwrap();
    assert_eq!(fixed, with);
}
