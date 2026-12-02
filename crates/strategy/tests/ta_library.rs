//! The technical-analysis strategy library on Market runs: every library version loads, is wired
//! to its own rule in `market_signal` (never `unsupported_implementation`), holds through its
//! warmup, and enters on the setup its rule describes.
use chrono::{DateTime, Duration, Utc};
use domain::live::RunSource;
use market::Bar;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use std::path::PathBuf;
use strategy::signals::SignalSide;
use strategy::{market_signal, MarketSignalAbstain, StrategyManifest};

const LIBRARY: [&str; 7] = [
    "ema-crossover@1",
    "opening-range-breakout@1",
    "macd-adx-trend@1",
    "rsi-bollinger-reversion@1",
    "vwap-reversion@1",
    "zscore-reversion@1",
    "squeeze-breakout@1",
];

fn manifests() -> Vec<StrategyManifest> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../strategies");
    strategy::load_manifests_for(&dir, RunSource::Market).unwrap()
}

fn version(id: &str) -> StrategyManifest {
    manifests()
        .into_iter()
        .find(|m| m.strategy_version_id == id)
        .unwrap_or_else(|| panic!("{id} is not a Market version"))
}

fn open() -> DateTime<Utc> {
    "2026-12-01T14:30:00Z".parse().unwrap()
}

fn bar(i: usize, close: Decimal, spread: Decimal, volume: i64) -> Bar {
    Bar {
        bar: i as u32,
        start: open() + Duration::minutes(i as i64),
        open: close,
        high: close + spread,
        low: close - spread,
        close,
        volume,
    }
}

fn bars(closes: &[Decimal]) -> Vec<Bar> {
    closes
        .iter()
        .enumerate()
        .map(|(i, c)| bar(i, *c, dec!(0.05), 1000))
        .collect()
}

fn features(b: &[Bar]) -> features::FeatureSet {
    let end = b.last().map_or(open(), |l| l.start + Duration::minutes(1));
    let q = market::Quote {
        instrument_id: "AAPL".into(),
        bid: dec!(100.00),
        ask: dec!(100.02),
        bid_size: 1,
        ask_size: 1,
        observed_at: end,
        age_ms: 0,
    };
    features::compute_from_bars("market:test", "AAPL", b, Some(&q), end).unwrap()
}

fn side(id: &str, b: &[Bar]) -> Result<SignalSide, String> {
    market_signal(&version(id), b, &features(b))
        .map(|s| s.side)
        .map_err(|e| e.code())
}

#[test]
fn every_library_version_is_a_draft_market_version_with_a_chandelier_exit() {
    for id in LIBRARY {
        let m = version(id);
        assert!(m.runs_on(RunSource::Market), "{id}");
        assert!(
            !m.runs_on(RunSource::Fixture),
            "{id}: never a fixture version"
        );
        assert_eq!(m.status, "draft", "{id}: unvalidated");
        assert_eq!(m.reviewer, "unreviewed", "{id}");
        let rel = m.relative_exit.as_ref().unwrap();
        let ch = rel
            .chandelier
            .as_ref()
            .unwrap_or_else(|| panic!("{id}: chandelier"));
        assert!(ch.atr_period >= 2 && ch.atr_mult > Decimal::ZERO, "{id}");
        assert!(
            !rel.trailing_exit.after_scale_out,
            "{id}: the trail protects from entry"
        );
        assert!(rel.final_target.is_some(), "{id}: Target 2");
    }
}

#[test]
fn every_library_version_has_a_market_rule_and_holds_on_a_flat_tape() {
    let flat = bars(&[dec!(100.00); 60]);
    for id in LIBRARY {
        match side(id, &flat) {
            Err(code) => assert_eq!(code, "no_signal", "{id}"),
            Ok(s) => panic!("{id} entered on a flat tape: {s:?}"),
        }
    }
}

#[test]
fn every_library_version_waits_for_its_warmup() {
    for id in LIBRARY {
        let m = version(id);
        let few = bars(&vec![dec!(100.00); (m.warmup_bars - 1) as usize]);
        assert!(
            matches!(
                market_signal(&m, &few, &features(&few)),
                Err(MarketSignalAbstain::Warmup { .. })
            ),
            "{id}"
        );
    }
}

#[test]
fn ema_crossover_enters_on_the_bar_the_fast_average_crosses_up() {
    // A long decline, then a sharp turn: the fast EMA crosses above the slow one on some bar.
    let mut closes: Vec<Decimal> = (0..40)
        .map(|i| dec!(110.00) - Decimal::from(i) * dec!(0.20))
        .collect();
    let mut crossed = None;
    for i in 0..30 {
        closes.push(dec!(102.20) + Decimal::from(i) * dec!(0.40));
        if side("ema-crossover@1", &bars(&closes)) == Ok(SignalSide::EnterLong) {
            crossed = Some(closes.len());
            break;
        }
    }
    let at = crossed.expect("the fast EMA never crossed up");
    // Edge-triggered: one bar later the gap persists and the rule holds.
    closes.push(closes[at - 1] + dec!(0.40));
    assert_eq!(
        side("ema-crossover@1", &bars(&closes)),
        Err("no_signal".into())
    );
}

#[test]
fn opening_range_breakout_enters_above_the_range_on_heavy_volume() {
    let m = version("opening-range-breakout@1");
    let range = m.parameters["range_bars"]
        .value
        .to_string()
        .parse::<usize>()
        .unwrap();
    let mut b: Vec<Bar> = (0..range)
        .map(|i| bar(i, dec!(100.00), dec!(0.10), 1000))
        .collect();
    b.extend((range..range + 5).map(|i| bar(i, dec!(100.02), dec!(0.05), 1000)));
    // A quiet poke above the range high: not enough volume.
    let mut quiet = b.clone();
    quiet.push(bar(quiet.len(), dec!(100.30), dec!(0.05), 1000));
    assert_eq!(
        side("opening-range-breakout@1", &quiet),
        Err("no_signal".into())
    );
    // The same breakout on three times the volume: enter.
    b.push(bar(b.len(), dec!(100.30), dec!(0.05), 3000));
    assert_eq!(
        side("opening-range-breakout@1", &b),
        Ok(SignalSide::EnterLong)
    );
}

#[test]
fn rsi_bollinger_reversion_enters_on_an_oversold_flush_below_the_lower_band() {
    let mut closes = vec![dec!(100.00); 30];
    closes.extend([dec!(99.60), dec!(99.20), dec!(98.80), dec!(98.20)]);
    assert_eq!(
        side("rsi-bollinger-reversion@1", &bars(&closes)),
        Ok(SignalSide::EnterLong)
    );
}

#[test]
fn macd_adx_trend_enters_a_strong_steady_uptrend() {
    // Flat, then an accelerating climb: the MACD histogram turns and stays positive while ADX
    // builds on every bar's higher high.
    let mut closes = vec![dec!(100.00); 20];
    closes.extend((1..=40).map(|i: i64| dec!(100.00) + Decimal::from(i * i) * dec!(0.005)));
    assert_eq!(
        side("macd-adx-trend@1", &bars(&closes)),
        Ok(SignalSide::EnterLong)
    );
}
