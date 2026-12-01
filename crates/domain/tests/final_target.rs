//! Ennead_8 area A step 1: the optional final-target exit (A-data-contracts.md §4.1, §5.2) and the
//! fixed fixture→market strategy pairing (§4.1). Golden digests come from
//! `contracts/test-vectors/numeric.json`; they are asserted, never re-derived.
use domain::digest::canonical_digest;
use domain::policy::{
    display_label_for_id, fixture_strategies_for, market_strategies_for,
    market_strategy_id_for_label, strategy_label_for_id,
};
use domain::proposal::{ExitPolicy, FinalTarget, Proposal};
use rust_decimal::Decimal;
use serde_json::{json, Value};
use std::path::PathBuf;

fn numeric() -> Value {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let s = std::fs::read_to_string(root.join("contracts/test-vectors/numeric.json")).unwrap();
    serde_json::from_str(&s).unwrap()
}

fn proposal_case() -> (Value, String) {
    let pc = numeric()["canonical_digest"]["proposal_case"].clone();
    (
        pc["input"].clone(),
        pc["digest"].as_str().unwrap().to_string(),
    )
}

#[test]
fn a_proposal_without_final_target_keeps_its_canonical_digest() {
    let (input, digest) = proposal_case();
    let proposal: Proposal = serde_json::from_value(input.clone()).unwrap();
    assert_eq!(proposal.exit_policy.final_target, None);
    let out = serde_json::to_value(&proposal).unwrap();
    assert!(
        out["exit_policy"].get("final_target").is_none(),
        "an absent final_target must not serialize (not even as null)"
    );
    assert_eq!(out, input);
    assert_eq!(canonical_digest(&proposal), digest);
}

#[test]
fn final_target_round_trips_and_changes_the_digest() {
    let (mut input, digest) = proposal_case();
    input["exit_policy"]["final_target"] = json!({ "trigger_close_gte": "51.10" });
    let proposal: Proposal = serde_json::from_value(input.clone()).unwrap();
    assert_eq!(
        proposal.exit_policy.final_target,
        Some(FinalTarget {
            trigger_close_gte: Decimal::new(5110, 2)
        })
    );
    assert_eq!(serde_json::to_value(&proposal).unwrap(), input);
    assert_ne!(
        canonical_digest(&proposal),
        digest,
        "final_target is digest-bound"
    );
}

#[test]
fn final_target_serializes_two_decimals() {
    let (input, _) = proposal_case();
    let mut policy: ExitPolicy = serde_json::from_value(input["exit_policy"].clone()).unwrap();
    policy.final_target = Some(FinalTarget {
        trigger_close_gte: Decimal::new(511, 1),
    });
    assert_eq!(
        serde_json::to_value(&policy).unwrap()["final_target"],
        json!({ "trigger_close_gte": "51.10" })
    );
}

#[test]
fn final_target_rejects_unknown_fields_and_missing_trigger() {
    let (input, _) = proposal_case();
    let mut extra = input["exit_policy"].clone();
    extra["final_target"] = json!({ "trigger_close_gte": "51.10", "quantity": 15 });
    assert!(serde_json::from_value::<ExitPolicy>(extra).is_err());
    let mut empty = input["exit_policy"].clone();
    empty["final_target"] = json!({});
    assert!(serde_json::from_value::<ExitPolicy>(empty).is_err());
}

#[test]
fn market_pairing_is_fixed_per_fixture_version() {
    // A mandate pinned to @3 (live ones included) keeps market @4 and no Target 2.
    assert_eq!(
        market_strategies_for(&["event-continuation@3".to_string()]),
        vec!["event-continuation@3", "event-continuation@4"]
    );
    // A mandate pinned to @5 gets market @6.
    assert_eq!(
        market_strategies_for(&["event-continuation@5".to_string()]),
        vec!["event-continuation@5", "event-continuation@6"]
    );
    assert_eq!(
        market_strategies_for(&["range-breakout@2".to_string()]),
        vec!["range-breakout@2", "range-breakout@3"]
    );
    assert_eq!(
        market_strategies_for(&["trend-following@4".to_string()]),
        vec!["trend-following@4", "trend-following@5"]
    );
    // A pinned market id stays alone; an unknown id passes through.
    assert_eq!(
        market_strategies_for(&["event-continuation@4".to_string()]),
        vec!["event-continuation@4"]
    );
    assert_eq!(
        market_strategies_for(&["unknown@1".to_string()]),
        vec!["unknown@1"]
    );
}

#[test]
fn every_known_version_keeps_its_label() {
    // A pinned fixture id keeps its label (LEGACY_IDS covers @3 once the label moves to @5).
    assert_eq!(
        strategy_label_for_id("event-continuation@3"),
        Some("Event continuation")
    );
    assert_eq!(
        strategy_label_for_id("range-breakout@2"),
        Some("Range breakout")
    );
    assert_eq!(
        strategy_label_for_id("trend-following@4"),
        Some("Trend following")
    );
    assert_eq!(strategy_label_for_id("nope@1"), None);
    assert_eq!(
        market_strategy_id_for_label("Range breakout"),
        Some("range-breakout@3")
    );
}

fn ids(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

const EARNINGS: [&str; 3] = [
    "event-continuation@3",
    "range-breakout@2",
    "trend-following@4",
];
const EARNINGS_T2: [&str; 3] = [
    "event-continuation@5",
    "range-breakout@2",
    "trend-following@4",
];

#[test]
fn a_newer_fixture_mandate_may_run_an_older_fixture_version() {
    // A @5 mandate can run earnings-session, which names @3.
    assert_eq!(
        fixture_strategies_for(&ids(&["event-continuation@5"]), EARNINGS),
        ids(&["event-continuation@5", "event-continuation@3"])
    );
    // ... and t2, which names @5 itself.
    assert_eq!(
        fixture_strategies_for(&ids(&["event-continuation@5"]), EARNINGS_T2),
        ids(&["event-continuation@5"])
    );
}

#[test]
fn an_older_fixture_mandate_never_gains_a_newer_version() {
    // A @3 mandate on t2 gets only @3, so the gate refuses @5 (STRATEGY_NOT_APPROVED).
    assert_eq!(
        fixture_strategies_for(&ids(&["event-continuation@3"]), EARNINGS_T2),
        ids(&["event-continuation@3"])
    );
    assert_eq!(
        fixture_strategies_for(&ids(&["event-continuation@3"]), EARNINGS),
        ids(&["event-continuation@3"])
    );
    // Other strategies are untouched.
    assert_eq!(
        fixture_strategies_for(&ids(&["range-breakout@2"]), EARNINGS_T2),
        ids(&["range-breakout@2"])
    );
}

#[test]
fn fixture_widening_never_reaches_market_or_live_versions() {
    // Market ids are never added, even when "older" by number and present in the list.
    let with_market = [
        "event-continuation@3",
        "event-continuation@4",
        "range-breakout@2",
    ];
    assert_eq!(
        fixture_strategies_for(&ids(&["event-continuation@5"]), with_market),
        ids(&["event-continuation@5", "event-continuation@3"])
    );
    // A pinned market id (Market or live mandate input) is never widened.
    assert_eq!(
        fixture_strategies_for(&ids(&["event-continuation@6"]), with_market),
        ids(&["event-continuation@6"])
    );
    // Market runs use the fixed pairing only: a @5 mandate never gets @3 or @4 there, so the
    // fixture widening cannot leak into Market (and therefore live) runs.
    let market = market_strategies_for(&ids(&["event-continuation@5"]));
    assert_eq!(
        market,
        ids(&["event-continuation@5", "event-continuation@6"])
    );
    assert!(!market
        .iter()
        .any(|m| m == "event-continuation@3" || m == "event-continuation@4"));
}

#[test]
fn market_ids_display_their_label_but_strategy_label_stays_fixture_only() {
    assert_eq!(
        display_label_for_id("event-continuation@4"),
        Some("Event continuation")
    );
    assert_eq!(
        display_label_for_id("range-breakout@3"),
        Some("Range breakout")
    );
    assert_eq!(
        display_label_for_id("event-continuation@3"),
        Some("Event continuation")
    );
    assert_eq!(display_label_for_id("nope@1"), None);
    // Receipts use strategy_label_for_id and keep printing the raw market id (rulings §12).
    assert_eq!(strategy_label_for_id("event-continuation@4"), None);
}

#[test]
fn the_target2_fixture_id_round_trips() {
    use domain::enums::FixtureId;
    let id: FixtureId = serde_json::from_value(json!("earnings-session-t2")).unwrap();
    assert_eq!(id, FixtureId::EarningsSessionT2);
    assert_eq!(id.as_str(), "earnings-session-t2");
    assert_ne!(
        id.dataset_label(),
        FixtureId::EarningsSession.dataset_label()
    );
}
