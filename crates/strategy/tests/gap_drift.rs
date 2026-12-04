//! gap-drift@1 (finding-edge 5.3, D-P, daily form) on fixture daily bars, and its volatility stop
//! (firm review #9).
use chrono::{DateTime, Duration, Utc};
use domain::live::RunSource;
use market::Bar;
use rust_decimal::Decimal;
use std::path::PathBuf;
use strategy::market_run::MarketSignalAbstain;
use strategy::signals::{gap_drift, SignalSide};
use strategy::{load_manifests_for, market_signal, StrategyManifest};

fn manifest() -> StrategyManifest {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../strategies");
    load_manifests_for(&root, RunSource::Market)
        .unwrap()
        .into_iter()
        .find(|m| m.strategy_version_id == "gap-drift@1")
        .unwrap()
}

fn t0() -> DateTime<Utc> {
    "2026-01-05T14:30:00Z".parse().unwrap()
}

fn bar(i: usize, open: i64, high: i64, low: i64, close: i64, volume: i64) -> Bar {
    Bar {
        bar: i as u32,
        start: t0() + Duration::days(i as i64),
        open: Decimal::from(open),
        high: Decimal::from(high),
        low: Decimal::from(low),
        close: Decimal::from(close),
        volume,
    }
}

/// 21 quiet days (range 2, close 100, volume 1000: ATR(20) = 2) then the signal day.
fn days(open: i64, close: i64, volume: i64) -> Vec<Bar> {
    let mut v: Vec<Bar> = (0..21).map(|i| bar(i, 100, 101, 99, 100, 1000)).collect();
    v.push(bar(
        21,
        open,
        open.max(close) + 1,
        open.min(close) - 1,
        close,
        volume,
    ));
    v
}

fn fs(atr_stop: Option<Decimal>) -> features::FeatureSet {
    features::FeatureSet {
        snapshot_id: "t".into(),
        instrument_id: "T".into(),
        window_end: t0(),
        lookback_bars: 22,
        warmup_ok: true,
        quality_flags: Vec::new(),
        values: atr_stop
            .map(|v| features::FeatureValue {
                computation_id: "t".into(),
                name: strategy::manifest::ATR_STOP_FEATURE.into(),
                value: v,
                unit: "bp".into(),
            })
            .into_iter()
            .collect(),
    }
}

fn reason(m: &StrategyManifest, bars: &[Bar]) -> String {
    let s = gap_drift::signal(m, bars, &fs(None)).unwrap();
    if s.side == SignalSide::EnterLong {
        "enter".into()
    } else {
        s.reason_codes[0].clone()
    }
}

#[test]
fn a_held_gap_on_volume_enters() {
    let m = manifest();
    // gap 3 / ATR 2 = 1.5 >= 1; close >= open; volume 3x
    assert_eq!(
        gap_drift::gap_strength(&days(103, 104, 3000), 20),
        Some(Decimal::new(15, 1))
    );
    assert_eq!(reason(&m, &days(103, 104, 3000)), "enter");
    // boundaries: exactly 1 ATR, close == open, exactly 2x volume
    assert_eq!(reason(&m, &days(102, 102, 2000)), "enter");
}

#[test]
fn each_rule_holds_in_order() {
    let m = manifest();
    assert_eq!(reason(&m, &days(101, 104, 3000)), "gap_too_small");
    assert_eq!(reason(&m, &days(103, 102, 3000)), "gap_not_held");
    assert_eq!(reason(&m, &days(103, 104, 1999)), "low_volume");
    assert_eq!(
        reason(&m, &days(103, 104, 3000)[2..]),
        "insufficient_history"
    );
    let minutes: Vec<Bar> = days(103, 104, 3000)
        .into_iter()
        .enumerate()
        .map(|(i, mut b)| {
            b.start = t0() + Duration::minutes(i as i64);
            b
        })
        .collect();
    assert_eq!(reason(&m, &minutes), "not_daily_bars");
}

#[test]
fn a_missing_parameter_is_unsupported_never_a_default() {
    for p in [
        "lookback_sessions",
        "min_gap_strength",
        "min_relative_volume",
    ] {
        let mut m = manifest();
        m.parameters.remove(p);
        assert!(matches!(
            gap_drift::signal(&m, &days(103, 104, 3000), &fs(None)),
            Err(MarketSignalAbstain::UnsupportedImplementation(_))
        ));
    }
}

#[test]
fn a_path_without_the_atr_stop_abstains() {
    let m = manifest();
    let bars = days(103, 104, 3000);
    assert_eq!(
        market_signal(&m, &bars, &fs(None)).unwrap_err(),
        MarketSignalAbstain::FeatureUnavailable("atr_stop_bp".into())
    );
    let stop = strategy::manifest::atr_stop_offset_bp(&m, &bars).unwrap();
    assert!(stop < Decimal::ZERO);
    assert!(market_signal(&m, &bars, &fs(Some(stop))).is_ok());
}

#[test]
fn the_stop_is_at_least_one_and_a_half_atr() {
    let m = manifest();
    let (period, k) = m.atr_stop().unwrap();
    assert_eq!(period, 14);
    assert!(k >= strategy::manifest::MIN_STOP_ATR_MULT);
}
