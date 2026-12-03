use domain::digest::{canonical_digest, canonical_json};
use domain::enums::*;
use domain::error::{ApiError, ErrorCode};
use domain::events::{EventEnvelope, EventType};
use domain::fixture::SessionFixture;
use domain::money::*;
use domain::policy::{strategy_id_for_label, strategy_label_for_id, MandatePolicy};
use domain::proposal::Proposal;
use domain::time::bar_label_et;
use proptest::prelude::*;
use serde_json::Value;
use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}
fn json(path: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(root().join(path)).unwrap()).unwrap()
}
fn numeric() -> Value {
    json("contracts/test-vectors/numeric.json")
}

#[test]
fn decimal_parsing_vectors() {
    let v = numeric();
    let p = &v["decimal_parsing"];
    for case in p["accept"].as_array().unwrap() {
        let input = case[0].as_str().unwrap();
        let d = parse_decimal(input).unwrap_or_else(|e| panic!("{input}: {e}"));
        assert_eq!(d.to_string(), case[1].as_str().unwrap());
    }
    for case in p["reject"].as_array().unwrap() {
        let input = case.as_str().unwrap();
        assert!(parse_decimal(input).is_err(), "must reject {input:?}");
    }
    for case in p["currency_reject"].as_array().unwrap() {
        assert!(case.as_str().unwrap().parse::<Currency>().is_err());
    }
    assert_eq!("USD".parse::<Currency>().unwrap(), Currency::Usd);
}

#[test]
fn canonical_digest_vectors() {
    let v = numeric();
    let c = &v["canonical_digest"];
    for case in c["cases"].as_array().unwrap() {
        assert_eq!(
            canonical_json(&case["input"]),
            case["canonical"].as_str().unwrap()
        );
        assert_eq!(
            canonical_digest(&case["input"]),
            case["digest"].as_str().unwrap()
        );
    }
    let pc = &c["proposal_case"];
    assert_eq!(
        canonical_digest(&pc["input"]),
        pc["digest"].as_str().unwrap()
    );
    // Typed round trip keeps every field and therefore the digest.
    let proposal: Proposal = serde_json::from_value(pc["input"].clone()).unwrap();
    assert_eq!(serde_json::to_value(&proposal).unwrap(), pc["input"]);
    assert_eq!(canonical_digest(&proposal), pc["digest"].as_str().unwrap());
}

#[test]
fn proposal_rejects_unknown_fields() {
    let mut input = numeric()["canonical_digest"]["proposal_case"]["input"].clone();
    input["extra"] = Value::Bool(true);
    assert!(serde_json::from_value::<Proposal>(input).is_err());
}

#[test]
fn gate_messages() {
    let messages = numeric()["gates"]["messages"].clone();
    let map = messages.as_object().unwrap();
    assert_eq!(map.len(), 26);
    for (code, text) in map {
        let gate: GateCode = serde_json::from_value(Value::String(code.clone())).unwrap();
        let expected = text.as_str().unwrap().replace("{reservation}", "$2,003");
        let got = gate.message(Some(parse_decimal("2003.00").unwrap()), None);
        assert_eq!(got, expected, "{code}");
    }
    assert_eq!(
        GateCode::SpreadLimit.message(None, Some(parse_decimal("20").unwrap())),
        "Spread exceeds the 20 bp ceiling."
    );
}

#[test]
fn money_formatting() {
    let d = |s: &str| parse_decimal(s).unwrap();
    assert_eq!(fmt2(d("2003")), "2003.00");
    assert_eq!(fmt2(d("-2")), "-2.00");
    assert_eq!(fmt2(d("0.125")), "0.12");
    assert_eq!(fmt2(d("0.135")), "0.14");
    assert_eq!(fmt2(d("-0.001")), "0.00");
    assert_eq!(fmt_dp(d("0.0157"), 4), "0.0157");
    assert_eq!(usd(d("50")), "$50.00");
    assert_eq!(usd(d("2001.2")), "$2,001.20");
    assert_eq!(usd(d("-46.6")), "-$46.60");
    assert_eq!(usd(d("1234567.89")), "$1,234,567.89");
    assert_eq!(usd_whole(d("2003")), "$2,003");
    assert_eq!(usd_whole(d("2002.5")), "$2,003");
}

#[test]
fn money_price_quantity_invariants() {
    let d = |s: &str| parse_decimal(s).unwrap();
    let a = Money::new(d("1.50"));
    assert_eq!(a.checked_add(a).unwrap().amount, d("3.00"));
    assert_eq!(a.checked_sub(a).unwrap().amount, d("0.00"));
    assert!(Money::new(rust_decimal::Decimal::MAX)
        .checked_add(Money::new(rust_decimal::Decimal::MAX))
        .is_err());
    assert!(Price::new(d("0")).is_err());
    assert!(Price::new(d("-1")).is_err());
    assert!(Price::new(rust_decimal::Decimal::new(1, 9)).is_err());
    assert!(Price::new(d("50.05000000")).unwrap().is_on_tick(d("0.01")));
    assert!(!Price::new(d("50.055")).unwrap().is_on_tick(d("0.01")));
    assert!(Quantity::new(0).is_err());
    assert_eq!(Quantity::new(40).unwrap().get(), 40);
}

#[test]
fn event_envelope_example_round_trips() {
    let schema = json("contracts/schemas/event-envelope.v1.json");
    let example = &schema["examples"][0];
    let env: EventEnvelope = serde_json::from_value(example.clone()).unwrap();
    assert_eq!(env.event_type, EventType::StrategySelected);
    let back = serde_json::to_value(&env).unwrap();
    assert_eq!(
        serde_json::from_value::<EventEnvelope>(back.clone()).unwrap(),
        env
    );
    for key in example.as_object().unwrap().keys() {
        assert!(back.get(key).is_some(), "lost {key}");
    }
    // Every schema event type exists, with the same wire name, and there are no extras.
    let names: Vec<&str> = schema["properties"]["type"]["enum"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(names.len(), EventType::ALL.len());
    for (name, ty) in names.iter().zip(EventType::ALL) {
        assert_eq!(ty.as_str(), *name);
        assert_eq!(serde_json::to_value(ty).unwrap(), *name);
        assert_eq!(name.parse::<EventType>().unwrap(), ty);
    }
}

/// Each enum must serialize to exactly the values listed in defs.v1.json.
#[test]
fn enum_wire_names_match_defs() {
    let defs = json("contracts/schemas/defs.v1.json")["$defs"].clone();
    fn check<T: serde::Serialize>(defs: &Value, name: &str, all: &[T]) {
        let got: Vec<Value> = all
            .iter()
            .map(|v| serde_json::to_value(v).unwrap())
            .collect();
        assert_eq!(Value::Array(got), defs[name]["enum"], "{name}");
    }
    check(&defs, "Environment", &Environment::ALL);
    check(&defs, "RoleKey", &RoleKey::ALL);
    check(&defs, "TapeKind", &TapeKind::ALL);
    check(&defs, "RunStatus", &RunStatus::ALL);
    check(&defs, "RunVariant", &RunVariant::ALL);
    check(&defs, "FixtureId", &FixtureId::ALL);
    check(&defs, "Authority", &Authority::ALL);
    check(&defs, "OrderState", &OrderState::ALL);
    check(&defs, "GateCode", &GateCode::ALL);
    check(&defs, "ErrorCode", &ErrorCode::ALL);
    check(&defs, "Currency", &[Currency::Usd]);
    assert_eq!(
        serde_json::to_value(RunStatus::ReviewReady).unwrap(),
        "Review ready"
    );
    assert_eq!(
        serde_json::to_value(RunStatus::PartialFill).unwrap(),
        "Partial fill"
    );
    assert_eq!(RunStatus::PartialFill.as_str(), "Partial fill");
    assert_eq!(
        "Review ready".parse::<RunStatus>().unwrap(),
        RunStatus::ReviewReady
    );
    assert_eq!(
        "alpaca_paper".parse::<GatewayKind>().unwrap(),
        GatewayKind::AlpacaPaper
    );
    assert_eq!(serde_json::to_value(PaceMode::Seed).unwrap(), "seed");
    assert_eq!(
        serde_json::to_value(RejectionCode::LowerBoundNotPositive).unwrap(),
        "LOWER_BOUND_NOT_POSITIVE"
    );
    assert!(
        RunStatus::Closed.is_terminal()
            && RunStatus::Declined.is_terminal()
            && RunStatus::Abstained.is_terminal()
    );
    assert!(!RunStatus::ReviewReady.is_terminal());
    assert!(RunStatus::Exiting.is_active_order() && !RunStatus::Closed.is_active_order());
}

#[test]
fn roles_match_fixture_roster() {
    let session = json("contracts/test-vectors/earnings-session.json");
    for (i, r) in session["roles"].as_array().unwrap().iter().enumerate() {
        let role = RoleKey::from_index(i as i16).unwrap();
        assert_eq!(role.index(), i as i16);
        assert_eq!(role.key(), r["key"]);
        assert_eq!(role.display_name(), r["name"]);
        assert_eq!(role.duty(), r["duty"]);
        assert_eq!(
            serde_json::to_value(role.allowed_tools()).unwrap(),
            r["tools"]
        );
    }
    assert!(RoleKey::from_index(-1).is_none() && RoleKey::from_index(9).is_none());
    assert_eq!(
        RoleKey::NewsAnalyst.event_type(),
        EventType::EvidenceVerified
    );
    assert_eq!(
        RoleKey::OutcomeReviewer.event_type(),
        EventType::ReceiptPublished
    );
}

#[test]
fn labels() {
    assert_eq!(bar_label_et(2), "10:02");
    assert_eq!(bar_label_et(23), "10:23");
    assert_eq!(Authority::Review.ui_label(), "Review every proposal");
    assert_eq!(Authority::AutoPaper.ui_label(), "Automatic paper execution");
    assert_eq!(Authority::ResearchOnly.ui_label(), "Research only");
    assert_eq!(
        FixtureId::WideSpreadSession.dataset_label(),
        "Wide-spread session"
    );
    assert_eq!(
        strategy_id_for_label("Event continuation"),
        Some("event-continuation@5")
    );
    // Ennead_8: an existing @3 pin still reads "Event continuation" (LEGACY_IDS).
    assert_eq!(
        strategy_label_for_id("event-continuation@3"),
        Some("Event continuation")
    );
    assert_eq!(
        strategy_id_for_label("Range breakout"),
        Some("range-breakout@2")
    );
    assert_eq!(
        strategy_id_for_label("Trend following"),
        Some("trend-following@4")
    );
    assert_eq!(strategy_id_for_label("nope"), None);
    assert_eq!(
        strategy_label_for_id("trend-following@4"),
        Some("Trend following")
    );
}

#[test]
fn mandate_policy_defaults() {
    let p = serde_json::to_value(MandatePolicy::default()).unwrap();
    assert_eq!(p["fee_buffer"], "1.00");
    assert_eq!(p["max_spread_bp"], "15");
    assert_eq!(
        p["allowed_symbols"],
        serde_json::json!(["KITE", "ORLN", "VLTA", "MRDN"])
    );
    assert_eq!(
        p["trading_window"],
        serde_json::json!({"start_et":"09:35","end_et":"15:45"})
    );
    assert_eq!(p["authority_expires_at"], Value::Null);
    assert_eq!(p.as_object().unwrap().len(), 25);
    // Omitted fields take defaults; unknown fields are rejected.
    let partial: MandatePolicy =
        serde_json::from_value(serde_json::json!({"max_spread_bp":"20"})).unwrap();
    assert_eq!(partial.max_spread_bp.to_string(), "20");
    assert_eq!(partial.per_run_model_cap.to_string(), "1.00");
    assert!(serde_json::from_value::<MandatePolicy>(serde_json::json!({"x":1})).is_err());
}

#[test]
fn api_error_statuses() {
    use ErrorCode::*;
    for (code, status) in [
        (Validation, 422),
        (Unauthenticated, 401),
        (Forbidden, 403),
        (LiveDisabled, 403),
        (NotFound, 404),
        (Conflict, 409),
        (IdempotencyConflict, 409),
        (RequoteRequired, 409),
        (BudgetExhausted, 409),
        (Fenced, 409),
        (Paused, 409),
        (PreconditionFailed, 412),
        (Expired, 410),
        (PolicyRejected, 422),
        (UnsupportedCapability, 422),
        (RateLimited, 429),
        (Unavailable, 503),
        (Internal, 500),
    ] {
        assert_eq!(ApiError::new(code, "x").http_status(), status, "{code:?}");
    }
    assert_eq!(ApiError::not_implemented().http_status(), 501);
    let e = ApiError::policy(GateCode::MandatePaused, "Mandate is paused.".into());
    assert_eq!(e.code, ErrorCode::PolicyRejected);
    assert_eq!(e.gate, Some(GateCode::MandatePaused));
}

#[test]
fn session_fixtures_load() {
    for path in [
        "contracts/test-vectors/earnings-session.json",
        "fixtures/earnings-session/session.json",
        "fixtures/wide-spread-session/session.json",
    ] {
        let s = std::fs::read_to_string(root().join(path)).unwrap();
        let fx = SessionFixture::from_json_str(&s).unwrap_or_else(|e| panic!("{path}: {e}"));
        assert_eq!(fx.bar_count(), 24);
        assert_eq!(fx.decided_at().to_rfc3339(), "2026-11-20T15:10:00+00:00");
        assert_eq!(fx.expires_at().to_rfc3339(), "2026-11-20T15:11:00+00:00");
        assert_eq!(fx.candidate_copy_entries().count(), 4);
        assert!(fx
            .candidate_copy_entries()
            .all(|(k, _)| !k.starts_with('$')));
        assert_eq!(fx.gateway_templates().count(), 9);
        assert!(fx.provider_output("coordinator").is_some());
        assert_eq!(fx.roles.len(), 9);
    }
}

proptest! {
    #[test]
    fn fmt2_is_stable(units in -1_000_000_000_000i64..1_000_000_000_000, scale in 0u32..=8) {
        let x = rust_decimal::Decimal::new(units, scale);
        let once = fmt2(x);
        prop_assert_eq!(fmt2(parse_decimal(&once).unwrap()), once);
    }
}
