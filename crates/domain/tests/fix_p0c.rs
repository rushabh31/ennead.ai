//! Fix wave P0-C (plan SC-6): new gate and error codes. Golden strings come from the plan.
use domain::enums::GateCode;
use domain::error::{ApiError, ErrorCode};
use serde_json::{json, Value};

const NEW_GATES: [(&str, &str); 13] = [
    ("AUTHORITY_EXPIRED", "Mandate authority has expired."),
    ("TRADING_WINDOW", "Outside the mandate trading window."),
    ("QUOTE_STALE", "Quote is older than the mandate allows."),
    (
        "ORDER_TYPE_NOT_ALLOWED",
        "Order type is not allowed by the mandate.",
    ),
    (
        "DAILY_LOSS_LATCHED",
        "Daily loss limit reached. New entries are blocked until reset.",
    ),
    (
        "DRAWDOWN_LIMIT",
        "Drawdown limit reached. New entries are blocked.",
    ),
    ("LOSS_COOLDOWN", "Cooling down after consecutive losses."),
    ("MAX_ACTIVE_POSITIONS", "Maximum active positions reached."),
    ("MAX_ORDERS_PER_DAY", "Daily order limit reached."),
    (
        "EXPOSURE_LIMIT",
        "Proposed exposure exceeds a portfolio limit.",
    ),
    ("OVERNIGHT_EXPOSURE", "Position would be held overnight."),
    (
        "SLIPPAGE_LIMIT",
        "Expected slippage exceeds the mandate limit.",
    ),
    (
        "PARTICIPATION_LIMIT",
        "Order size exceeds the participation limit.",
    ),
];

#[test]
fn new_gate_codes_round_trip_with_exact_messages() {
    for (code, message) in NEW_GATES {
        let gate: GateCode = code.parse().unwrap_or_else(|e| panic!("{code}: {e}"));
        assert_eq!(gate.as_str(), code);
        assert_eq!(serde_json::to_value(gate).unwrap(), json!(code));
        assert_eq!(
            serde_json::from_value::<GateCode>(Value::String(code.into())).unwrap(),
            gate
        );
        assert_eq!(gate.message(None, None), message, "{code}");
    }
}

#[test]
fn new_gate_codes_are_appended_in_evaluation_order() {
    // Finding edge 7 (0037) appends EXPLORATION_NOT_PAPER after this wave.
    let tail: Vec<&str> = GateCode::ALL
        .iter()
        .skip(10)
        .take(NEW_GATES.len())
        .map(|g| g.as_str())
        .collect();
    assert_eq!(tail, NEW_GATES.map(|(code, _)| code));
}

#[test]
fn new_error_codes_round_trip_as_conflicts() {
    for code in ["PROFILE_REVOKED", "NO_CREDENTIAL"] {
        let parsed: ErrorCode = code.parse().unwrap_or_else(|e| panic!("{code}: {e}"));
        assert_eq!(serde_json::to_value(parsed).unwrap(), json!(code));
        assert_eq!(ApiError::new(parsed, "x").http_status(), 409, "{code}");
    }
    assert_eq!(
        ErrorCode::ALL.map(|c| c.as_str())[18..],
        ["PROFILE_REVOKED", "NO_CREDENTIAL"]
    );
}
