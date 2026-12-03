//! T2-07: direct coverage of the strategy-version tables in `domain::policy`. The tables are
//! private consts, so each is exercised through its public lookups.
use domain::policy::{
    display_label_for_id, market_strategies_for, market_strategy_id_for_label,
    strategy_id_for_label, strategy_label_for_id,
};

const LABELS: [&str; 3] = ["Event continuation", "Range breakout", "Trend following"];

fn ids(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn strategies_pin_event_continuation_5_for_new_fixture_mandates() {
    assert_eq!(
        strategy_id_for_label("Event continuation"),
        Some("event-continuation@5")
    );
    assert_eq!(
        strategy_id_for_label("Range breakout"),
        Some("range-breakout@2")
    );
    assert_eq!(
        strategy_id_for_label("Trend following"),
        Some("trend-following@4")
    );
    assert_eq!(strategy_id_for_label("event continuation"), None);
    // New mandates never pin the legacy @3.
    assert!(LABELS
        .iter()
        .all(|l| strategy_id_for_label(l) != Some("event-continuation@3")));
}

#[test]
fn market_strategies_select_event_continuation_6() {
    assert_eq!(
        market_strategy_id_for_label("Event continuation"),
        Some("event-continuation@6")
    );
    assert_eq!(
        market_strategy_id_for_label("Range breakout"),
        Some("range-breakout@3")
    );
    assert_eq!(
        market_strategy_id_for_label("Trend following"),
        Some("trend-following@5")
    );
}

#[test]
fn market_sibling_pairs_5_with_6_and_3_with_4() {
    assert_eq!(
        market_strategies_for(&ids(&["event-continuation@5"])),
        ids(&["event-continuation@5", "event-continuation@6"])
    );
    assert_eq!(
        market_strategies_for(&ids(&["event-continuation@3"])),
        ids(&["event-continuation@3", "event-continuation@4"])
    );
    // The reverse direction is not paired: a market id adds nothing.
    assert_eq!(
        market_strategies_for(&ids(&["event-continuation@6"])),
        ids(&["event-continuation@6"])
    );
}

#[test]
fn legacy_3_and_market_4_still_resolve_for_pinned_existing_mandates() {
    // LEGACY_IDS: @3 keeps its label through the fixture-only lookup.
    assert_eq!(
        strategy_label_for_id("event-continuation@3"),
        Some("Event continuation")
    );
    assert_eq!(
        strategy_label_for_id("event-continuation@5"),
        Some("Event continuation")
    );
    // strategy_label_for_id stays fixture-only; market @4 and @6 resolve via display_label_for_id.
    assert_eq!(strategy_label_for_id("event-continuation@4"), None);
    assert_eq!(strategy_label_for_id("event-continuation@6"), None);
    assert_eq!(
        display_label_for_id("event-continuation@4"),
        Some("Event continuation")
    );
    assert_eq!(
        display_label_for_id("event-continuation@6"),
        Some("Event continuation")
    );
    // A @3 mandate still reaches market @4, never @6.
    let m = market_strategies_for(&ids(&["event-continuation@3"]));
    assert!(m.contains(&"event-continuation@4".to_string()));
    assert!(!m.contains(&"event-continuation@6".to_string()));
}

#[test]
fn fixture_5_is_never_in_any_market_or_live_selection() {
    // Domain's only market-facing table is MARKET_STRATEGIES (what a Market/live run selects);
    // the live allowlist itself lives in storage `check_strategy`, outside this crate.
    for l in LABELS {
        let m = market_strategy_id_for_label(l).unwrap();
        assert_ne!(m, "event-continuation@5", "{l}");
        assert!(!m.ends_with("@5") || m == "trend-following@5", "{l}: {m}");
    }
    assert_ne!(
        market_strategy_id_for_label("Event continuation"),
        Some("event-continuation@5")
    );
}
