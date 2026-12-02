//! Target 2 (`final_target`) in strategy manifests: the absolute fixture form, the relative
//! market form, the ordering `stop < trail < t1 < t2`, two decimals, and the remainder rule.
//! Manifests are written to temp dirs only; no file under `strategies/` is created here.
use domain::live::RunSource;
use domain::proposal::{ExitPolicy, FinalTarget};
use rust_decimal_macros::dec;
use std::path::{Path, PathBuf};
use strategy::{
    check_final_target, load_manifests, load_manifests_for, FinalTargetError, StrategyError,
    FINAL_TARGET_NEEDS_REMAINDER,
};

fn repo(p: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(p)
}

fn read(p: &str) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(repo(p)).unwrap()).unwrap()
}

fn write_manifest(dir: &Path, sub: &str, mut v: serde_json::Value) {
    let o = v.as_object_mut().unwrap();
    o.remove("content_digest");
    o.remove("signature");
    let digest = domain::digest::canonical_digest(&v);
    let o = v.as_object_mut().unwrap();
    o.insert("content_digest".into(), digest.into());
    o.insert("signature".into(), "unsigned-local".into());
    std::fs::create_dir_all(dir.join(sub)).unwrap();
    std::fs::write(
        dir.join(sub).join("manifest.json"),
        serde_json::to_string_pretty(&v).unwrap(),
    )
    .unwrap();
}

/// A copy of fixture `@3` with a final target, as `@5` will be.
fn fixture_t2(t2: &str) -> serde_json::Value {
    let mut v = read("strategies/event-continuation/manifest.json");
    v["strategy_version_id"] = "event-continuation@5".into();
    v["version"] = 5.into();
    v["semver"] = "5.0.0".into();
    v["exit_policy"]["final_target"] = serde_json::json!({ "trigger_close_gte": t2 });
    v
}

/// A copy of market `@4` with a relative final target, as `@6` will be.
fn market_t2(bp: &str) -> serde_json::Value {
    let mut v = read("strategies/market/event-continuation/manifest.json");
    v["strategy_version_id"] = "event-continuation@6".into();
    v["version"] = 6.into();
    v["semver"] = "6.0.0".into();
    v["relative_exit"]["final_target"] = serde_json::json!({ "trigger_offset_bp": bp });
    v
}

fn load_fixture(v: serde_json::Value) -> Result<Vec<strategy::StrategyManifest>, StrategyError> {
    let tmp = tempfile::tempdir().unwrap();
    write_manifest(tmp.path(), "x", v);
    load_manifests(tmp.path())
}

fn load_market(v: serde_json::Value) -> Result<Vec<strategy::StrategyManifest>, StrategyError> {
    let tmp = tempfile::tempdir().unwrap();
    write_manifest(tmp.path(), "market/x", v);
    load_manifests_for(tmp.path(), RunSource::Market)
}

fn invalid_msg(r: Result<Vec<strategy::StrategyManifest>, StrategyError>) -> String {
    match r {
        Err(StrategyError::Invalid(m)) => m,
        other => panic!("expected Invalid, got {other:?}"),
    }
}

#[test]
fn an_absolute_final_target_parses_and_round_trips() {
    let m = load_fixture(fixture_t2("51.10")).unwrap();
    let ep = &m[0].exit_policy;
    assert_eq!(
        ep.final_target,
        Some(FinalTarget {
            trigger_close_gte: dec!(51.10)
        })
    );
    let json = serde_json::to_value(ep).unwrap();
    assert_eq!(json["final_target"]["trigger_close_gte"], "51.10");
}

#[test]
fn old_manifests_parse_unchanged_and_carry_no_final_target() {
    for (src, dir) in [
        (RunSource::Fixture, "strategies"),
        (RunSource::Market, "strategies"),
    ] {
        for m in load_manifests_for(&repo(dir), src).unwrap() {
            // A version that already ships a final target (A3's @5/@6) is not "old".
            if m.version >= 5 && m.strategy_version_id.starts_with("event-continuation") {
                continue;
            }
            // Nor is a technical-analysis library version (it ships Target 2 and a chandelier).
            if m.relative_exit
                .as_ref()
                .is_some_and(|r| r.chandelier.is_some())
            {
                continue;
            }
            assert!(
                m.exit_policy.final_target.is_none(),
                "{}",
                m.strategy_version_id
            );
            let ep = serde_json::to_value(&m.exit_policy).unwrap();
            assert!(ep.get("final_target").is_none());
            if let Some(rel) = &m.relative_exit {
                assert!(rel.final_target.is_none());
                let rv = serde_json::to_value(rel).unwrap();
                assert!(
                    rv.get("final_target").is_none(),
                    "{}",
                    m.strategy_version_id
                );
            }
        }
    }
}

#[test]
fn the_final_target_must_be_above_the_scale_out() {
    for t2 in ["50.75", "50.70"] {
        let msg = invalid_msg(load_fixture(fixture_t2(t2)));
        assert!(msg.contains("event-continuation@5"), "{msg}");
    }
}

#[test]
fn the_whole_ladder_must_be_ordered_when_a_final_target_is_present() {
    // trailing at or below the stop
    let mut v = fixture_t2("51.10");
    v["exit_policy"]["trailing_exit"]["trigger_close_lte"] = "49.50".into();
    invalid_msg(load_fixture(v));
    // trailing at or above the scale-out
    let mut v = fixture_t2("51.10");
    v["exit_policy"]["trailing_exit"]["trigger_close_lte"] = "50.75".into();
    invalid_msg(load_fixture(v));
}

#[test]
fn final_target_prices_have_two_decimals() {
    invalid_msg(load_fixture(fixture_t2("51.105")));
    // the other levels are held to two decimals too once a final target is present
    let mut v = fixture_t2("51.10");
    v["exit_policy"]["scale_out"]["trigger_close_gte"] = "50.755".into();
    invalid_msg(load_fixture(v));
}

#[test]
fn a_final_target_needs_shares_left_after_the_scale_out() {
    let mut v = fixture_t2("51.10");
    let ceiling = v["sizing"]["sizing_ceiling_qty"].as_i64().unwrap();
    v["exit_policy"]["scale_out"]["quantity"] = ceiling.into();
    let msg = invalid_msg(load_fixture(v));
    assert!(msg.contains(FINAL_TARGET_NEEDS_REMAINDER), "{msg}");
}

#[test]
fn final_target_keys_are_closed_and_decimal_strings_only() {
    let mut v = fixture_t2("51.10");
    v["exit_policy"]["final_target"]["quantity"] = 15.into();
    assert!(matches!(load_fixture(v), Err(StrategyError::Json(_))));
    let mut v = fixture_t2("51.10");
    v["exit_policy"]["final_target"]["trigger_close_gte"] = serde_json::json!(51.1);
    assert!(load_fixture(v).is_err());
}

fn policy(t2: Option<&str>) -> ExitPolicy {
    let mut v = read("strategies/event-continuation/manifest.json")["exit_policy"].clone();
    if let Some(t2) = t2 {
        v["final_target"] = serde_json::json!({ "trigger_close_gte": t2 });
    }
    serde_json::from_value(v).unwrap()
}

#[test]
fn proposal_level_check_uses_the_proposal_quantity() {
    // scale-out 25: a 40-share proposal leaves 15 for T2
    assert_eq!(check_final_target(&policy(Some("51.10")), 40), Ok(()));
    let err = check_final_target(&policy(Some("51.10")), 25).unwrap_err();
    assert_eq!(err, FinalTargetError::NoRemainder);
    assert_eq!(
        err.to_string(),
        "A final target needs shares left after the scale-out."
    );
    assert_eq!(FINAL_TARGET_NEEDS_REMAINDER, err.to_string());
    assert_eq!(
        check_final_target(&policy(Some("50.75")), 40),
        Err(FinalTargetError::Ordering)
    );
    assert_eq!(
        check_final_target(&policy(Some("51.101")), 40),
        Err(FinalTargetError::NotTwoDecimals)
    );
    // without a final target nothing new is required (old proposals are unchanged)
    assert_eq!(check_final_target(&policy(None), 25), Ok(()));
    assert_eq!(check_final_target(&policy(None), 1), Ok(()));
}

#[test]
fn a_relative_final_target_parses_and_round_trips() {
    let m = load_market(market_t2("213.87")).unwrap();
    let rel = m[0].relative_exit.as_ref().unwrap();
    assert_eq!(
        rel.final_target.as_ref().map(|f| f.trigger_offset_bp),
        Some(dec!(213.87))
    );
    let rv = serde_json::to_value(rel).unwrap();
    assert_eq!(rv["final_target"]["trigger_offset_bp"], "213.87");
}

#[test]
fn a_relative_final_target_must_be_beyond_the_scale_out_offset() {
    // market @4 scale-out offset is 143.91 bp
    for bp in ["143.91", "120.00"] {
        let msg = invalid_msg(load_market(market_t2(bp)));
        assert!(msg.contains("event-continuation@6"), "{msg}");
    }
    // the relative ladder is ordered too: trailing above the scale-out is refused
    let mut v = market_t2("213.87");
    v["relative_exit"]["trailing_exit"]["trigger_offset_bp"] = "150.00".into();
    invalid_msg(load_market(v));
}

#[test]
fn a_relative_final_target_needs_a_remainder_and_two_decimals() {
    let mut v = market_t2("213.87");
    v["relative_exit"]["scale_out"]["fraction_of_filled"] = "1".into();
    let msg = invalid_msg(load_market(v));
    assert!(msg.contains(FINAL_TARGET_NEEDS_REMAINDER), "{msg}");
    invalid_msg(load_market(market_t2("213.875")));
}

#[test]
fn a_relative_final_target_is_a_closed_decimal_string() {
    let mut v = market_t2("213.87");
    v["relative_exit"]["final_target"]["trigger_offset_bp"] = serde_json::json!(213.87);
    assert!(load_market(v).is_err());
    let mut v = market_t2("213.87");
    v["relative_exit"]["final_target"]["x"] = 1.into();
    assert!(matches!(load_market(v), Err(StrategyError::Json(_))));
}
