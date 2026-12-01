//! BE-MARKET: features from ingested bars use the fixture formulas and never emit event_surprise.
use chrono::Duration;
use features::{compute, compute_from_bars};
use std::path::Path;

fn fixture() -> market::SessionFixture {
    market::load_session(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/earnings-session"),
    )
    .unwrap()
}

#[test]
fn the_same_bars_give_the_same_price_features_without_event_surprise() {
    let fx = fixture();
    let instrument = fx.bars.instrument_id.clone();
    let end_bar = 10;
    let fixture_set = compute(&fx, "s", &instrument, end_bar).unwrap();
    // The fixture's bars as if ingested; the window end is the start of bar 10 plus a minute
    // (bar 10 closed), the fixture's convention for "window_end_bar = 10".
    let bars = market::bars(&fx);
    let window_end = domain::time::bar_time(fx.session_start, end_bar) + Duration::minutes(1);
    let quote = market::quote_at_decision(&fx, &instrument);
    let market_set =
        compute_from_bars("s", &instrument, &bars, quote.as_ref(), window_end).unwrap();
    for name in ["dollar_volume", "atr", "volatility", "trend_slope"] {
        let a = fixture_set
            .values
            .iter()
            .find(|v| v.name == name)
            .map(|v| v.value);
        let b = market_set
            .values
            .iter()
            .find(|v| v.name == name)
            .map(|v| v.value);
        assert_eq!(a, b, "{name}");
        assert!(a.is_some(), "{name}");
    }
    assert!(fixture_set
        .values
        .iter()
        .any(|v| v.name == "event_surprise"));
    assert!(market_set.values.iter().all(|v| v.name != "event_surprise"));
    assert!(market_set.warmup_ok);
}

#[test]
fn open_bars_are_not_used_and_no_data_is_flagged() {
    let fx = fixture();
    let instrument = fx.bars.instrument_id.clone();
    let bars = market::bars(&fx);
    let at = fx.session_start + Duration::seconds(90); // bar 0 closed, bar 1 open
    let set = compute_from_bars("s", &instrument, &bars, None, at).unwrap();
    assert_eq!(set.lookback_bars, 1);
    assert!(!set.warmup_ok);
    assert!(set.quality_flags.contains(&"no_quote".to_string()));
    let empty = compute_from_bars("s", "AAPL", &[], None, at).unwrap();
    assert!(empty.quality_flags.contains(&"no_bars".to_string()));
    assert!(empty.values.is_empty());
}
