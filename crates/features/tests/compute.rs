use domain::enums::FixtureId;
use features::{compute, FeatureError, FeatureSet, FEATURE_VERSION};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use std::path::PathBuf;

fn fx() -> market::SessionFixture {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    market::load_by_id(&dir, FixtureId::EarningsSession).unwrap()
}

fn value(s: &FeatureSet, name: &str) -> Option<Decimal> {
    s.values.iter().find(|v| v.name == name).map(|v| v.value)
}

#[test]
fn kite_at_the_decision_bar() {
    let fx = fx();
    let s = compute(&fx, "snap", "SYN:KITE", 10).unwrap();
    assert_eq!(value(&s, "spread_bp"), Some(dec!(8.00)));
    assert!(s.warmup_ok);
    assert_eq!(s.lookback_bars, 11);
    assert_eq!(s.window_end, fx.decision_cutoff);
    for name in [
        "dollar_volume",
        "atr",
        "volatility",
        "trend_slope",
        "event_surprise",
    ] {
        assert!(value(&s, name).is_some(), "{name}");
    }
    let ids: Vec<_> = s.values.iter().map(|v| v.computation_id.as_str()).collect();
    assert!(ids.contains(&"features:SYN:KITE:spread_bp"));
    assert!(ids.contains(&"features:SYN:KITE:dollar_volume"));
    // (0.84 - 0.71) / 0.71
    assert_eq!(value(&s, "event_surprise"), Some(dec!(0.183099)));
    assert_eq!(compute(&fx, "snap", "SYN:KITE", 10).unwrap(), s);
    assert_eq!(FEATURE_VERSION, "features@1");
}

#[test]
fn nothing_from_the_future_enters_a_window() {
    let fx = fx();
    let early = compute(&fx, "snap", "SYN:KITE", 4).unwrap();
    assert!(!early.warmup_ok);
    assert!(early.quality_flags.contains(&"warmup".to_string()));
    assert_eq!(value(&early, "spread_bp"), None);
    assert_eq!(value(&early, "event_surprise"), None);
    assert!(compute(&fx, "snap", "SYN:KITE", 5).unwrap().warmup_ok);
    let mut changed = fx.clone();
    changed.bars.rows[11].4 = dec!(99);
    assert_eq!(
        compute(&changed, "snap", "SYN:KITE", 10).unwrap(),
        compute(&fx, "snap", "SYN:KITE", 10).unwrap()
    );
}

#[test]
fn instrument_without_bars_reports_quote_features_only() {
    let s = compute(&fx(), "snap", "SYN:ORLN", 10).unwrap();
    assert_eq!(value(&s, "spread_bp"), Some(dec!(10.00)));
    assert_eq!(value(&s, "dollar_volume"), Some(dec!(980000.00)));
    assert_eq!(value(&s, "atr"), None);
    assert!(s.quality_flags.contains(&"no_bars".to_string()));
}

#[test]
fn bad_requests_fail() {
    let fx = fx();
    assert!(matches!(
        compute(&fx, "s", "SYN:X", 10),
        Err(FeatureError::UnknownInstrument(_))
    ));
    assert!(matches!(
        compute(&fx, "s", "SYN:KITE", 24),
        Err(FeatureError::Invalid(_))
    ));
}
