//! FIX-MKT2 (R3-5): a Market run evaluates each eligible version's warmup, feature dependencies
//! and own signal on the run's session bars before any score is asked.
use chrono::{DateTime, Duration, Utc};
use domain::live::RunSource;
use market::Bar;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use std::path::PathBuf;
use strategy::{market_signal, MarketSignalAbstain, StrategyManifest};

fn manifests() -> Vec<StrategyManifest> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../strategies");
    strategy::load_manifests_for(&dir, RunSource::Market).unwrap()
}

fn version(id: &str) -> StrategyManifest {
    manifests()
        .into_iter()
        .find(|m| m.strategy_version_id == id)
        .unwrap()
}

fn open() -> DateTime<Utc> {
    "2026-12-01T14:30:00Z".parse().unwrap()
}

/// `n` closed bars, closes from `closes` (flat high/low around the close).
fn bars(closes: &[Decimal]) -> Vec<Bar> {
    closes
        .iter()
        .enumerate()
        .map(|(i, c)| Bar {
            bar: i as u32,
            start: open() + Duration::minutes(i as i64),
            open: *c,
            high: *c + dec!(0.05),
            low: *c - dec!(0.05),
            close: *c,
            volume: 1000,
        })
        .collect()
}

fn features(b: &[Bar]) -> features::FeatureSet {
    let end = b.last().map_or(open(), |l| l.start + Duration::minutes(1));
    let q = market::Quote {
        instrument_id: "AAPL".into(),
        bid: dec!(189.30),
        ask: dec!(189.37),
        bid_size: 1,
        ask_size: 1,
        observed_at: end,
        age_ms: 0,
    };
    features::compute_from_bars("market:test", "AAPL", b, Some(&q), end).unwrap()
}

#[test]
fn range_breakout_enters_only_on_a_breakout_after_warmup() {
    let m = version("range-breakout@3");
    // Too few bars: warmup.
    let few = bars(&[dec!(189.0), dec!(189.1), dec!(189.2)]);
    assert!(matches!(
        market_signal(&m, &few, &features(&few)),
        Err(MarketSignalAbstain::Warmup { have: 3, need: 5 })
    ));
    // Flat: no breakout, no entry.
    let flat = bars(&[dec!(189.0); 12]);
    let e = market_signal(&m, &flat, &features(&flat)).unwrap_err();
    assert_eq!(e.code(), "no_signal");
    // The last close clears the previous five highs: enter.
    let mut up = vec![dec!(189.0); 11];
    up.push(dec!(189.50));
    let up = bars(&up);
    let s = market_signal(&m, &up, &features(&up)).unwrap();
    assert_eq!(s.side, strategy::signals::SignalSide::EnterLong);
}

#[test]
fn a_missing_feature_dependency_never_enters() {
    let m = version("event-continuation@4");
    let mut up = vec![dec!(189.0); 11];
    up.push(dec!(189.50));
    let up = bars(&up);
    assert_eq!(
        market_signal(&m, &up, &features(&up)).unwrap_err().code(),
        "feature_unavailable:event_surprise"
    );
}

#[test]
fn an_implementation_without_a_market_rule_never_enters() {
    let mut m = version("range-breakout@3");
    m.implementation = "something_else".into();
    let mut up = vec![dec!(189.0); 11];
    up.push(dec!(189.50));
    let up = bars(&up);
    assert_eq!(
        market_signal(&m, &up, &features(&up)).unwrap_err().code(),
        "unsupported_implementation:something_else"
    );
}
