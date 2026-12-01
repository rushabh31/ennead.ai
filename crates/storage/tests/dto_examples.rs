//! The hand-written DTOs accept and reproduce the contract examples exactly.
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use storage::clock::ClockAction;

fn contract(path: &str) -> Value {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path);
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

/// Replaces the example placeholders with concrete values.
fn concrete(v: &mut Value) {
    if v.get("data_age_ms").is_some() {
        v["data_age_ms"] = json!(0);
        v["watermark"] = json!(0);
    }
    match v {
        Value::String(s) if s.starts_with('<') => {
            *s = match s.as_str() {
                "<uuid>" => "00000000-0000-4000-8000-00000000abcd".into(),
                "<timestamp>" => "2026-11-20T15:10:00Z".into(),
                "<digest>" => format!("sha256:{}", "0".repeat(64)),
                other => panic!("unhandled placeholder {other}"),
            }
        }
        Value::String(_) => {}
        Value::Array(a) => a.iter_mut().for_each(concrete),
        Value::Object(o) => o.values_mut().for_each(concrete),
        _ => {}
    }
}

fn round_trip<T: Serialize + DeserializeOwned>(v: &Value) {
    let parsed: T = serde_json::from_value(v.clone())
        .unwrap_or_else(|e| panic!("{}: {e}", std::any::type_name::<T>()));
    assert_eq!(
        &serde_json::to_value(parsed).unwrap(),
        v,
        "{}",
        std::any::type_name::<T>()
    );
}

#[test]
fn fresh_install_examples_round_trip() {
    let mut ex = contract("contracts/examples/fresh-install.json");
    let proposal = contract("contracts/test-vectors/numeric.json")["canonical_digest"]
        ["proposal_case"]["input"]
        .clone();
    ex["getDecision"]["proposal"] = proposal;
    let take = |ex: &mut Value, k: &str| {
        let mut v = ex[k].take();
        concrete(&mut v);
        v
    };
    round_trip::<storage::summary::AccountSummaryDto>(&take(&mut ex, "getAccountSummary"));
    round_trip::<storage::summary::PerformanceDto>(&take(&mut ex, "getPerformance"));
    round_trip::<storage::decisions::DecisionDto>(&take(&mut ex, "getDecision"));
    round_trip::<storage::orders::OrderJournalDto>(&take(&mut ex, "listOrders"));
    let opportunities = take(&mut ex, "getLatestOpportunities");
    let items = opportunities["items"].as_array().unwrap();
    assert_eq!(items.len(), 4);
    items
        .iter()
        .for_each(round_trip::<storage::research::CandidateRow>);
}

/// The fix-wave examples that already have a Rust type (the other new schemas get their DTOs in
/// the batches that implement them; validate_contracts.py checks every instance meanwhile).
#[test]
fn fix_wave_examples_parse() {
    let doc = contract("contracts/examples/fix-wave.json");
    let instance = |name: &str| {
        doc["examples"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["name"] == name)
            .unwrap_or_else(|| panic!("no example {name}"))["instance"]
            .clone()
    };
    for name in [
        "error PROFILE_REVOKED",
        "error NO_CREDENTIAL",
        "error with a new gate",
    ] {
        let body = instance(name);
        let mut back = serde_json::to_value(
            serde_json::from_value::<domain::error::ApiError>(body.clone()).unwrap(),
        )
        .unwrap();
        // The HTTP layer adds the correlation id.
        back["correlation_id"] = body["correlation_id"].clone();
        assert_eq!(back, body, "{name}");
    }
    let event: domain::events::EventEnvelope =
        serde_json::from_value(instance("break.dispositioned event")).unwrap();
    assert_eq!(
        event.event_type,
        domain::events::EventType::BreakDispositioned
    );
}

#[test]
fn clock_action_wire_form() {
    let parse = |v: Value| serde_json::from_value::<ClockAction>(v);
    assert_eq!(
        parse(json!({"action":"pause"})).unwrap(),
        ClockAction::Pause
    );
    assert_eq!(
        parse(json!({"action":"resume"})).unwrap(),
        ClockAction::Resume
    );
    assert_eq!(
        parse(json!({"action":"advance","bars":2})).unwrap(),
        ClockAction::Advance
    );
    assert_eq!(
        parse(json!({"action":"speed","speed":4})).unwrap(),
        ClockAction::Speed(4)
    );
    assert!(parse(json!({"action":"speed","speed":3})).is_err());
    assert!(parse(json!({"action":"jump"})).is_err());
    assert_eq!(
        serde_json::to_value(ClockAction::Speed(2)).unwrap(),
        json!({"action":"speed","speed":2})
    );
}

/// The Ennead wave's examples (contracts/examples/fix-wave.json) round-trip through their DTOs.
#[test]
fn ennead_examples_round_trip() {
    let doc = contract("contracts/examples/fix-wave.json");
    let instance = |name: &str| {
        doc["examples"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["name"] == name)
            .unwrap_or_else(|| panic!("no example {name}"))["instance"]
            .clone()
    };
    round_trip::<storage::live_access::LiveAccessView>(&instance(
        "unlockLiveAccess 200: unlocked and ready (Ennead B2)",
    ));
    round_trip::<storage::guards::Guards>(&instance("guards (Ennead B3)"));
    round_trip::<storage::orders_bulk::CancelWorkingDto>(&instance(
        "cancel working orders (Ennead B3)",
    ));
    round_trip::<storage::model_routing::RoutingSummaryDto>(&instance(
        "routing summary (Ennead B4)",
    ));
    round_trip::<storage::profiles::BulkPublishDto>(&instance(
        "routing publish, all or none (Ennead B4)",
    ));
    round_trip::<storage::summary::EquityHistoryDto>(&instance(
        "equity history with anchor (Ennead B5)",
    ));
}
