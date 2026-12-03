//! Overnight-paper design 5 (slice N-A): exits counted in sessions.
//! Vectors: contracts/test-vectors/overnight-exits.json (asserted, never re-derived).
use chrono::NaiveDate;
use domain::proposal::ExitPolicy;
use execution::overnight::{flattens_at_close, sessions_held, time_stop_due, OvernightError};
use execution::{resolve_exit_policy, EntryFill, RelativeExitPolicy};
use rust_decimal_macros::dec;
use serde_json::Value;
use std::path::PathBuf;

fn repo(p: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(p)
}

fn vectors() -> Value {
    let text =
        std::fs::read_to_string(repo("contracts/test-vectors/overnight-exits.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn date(v: &Value) -> NaiveDate {
    v.as_str().unwrap().parse().unwrap()
}

fn calendar(v: &Value) -> Vec<NaiveDate> {
    v["calendar"]["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(date)
        .collect()
}

fn fixture_exit_policy() -> ExitPolicy {
    let text = std::fs::read_to_string(repo("fixtures/earnings-session/session.json")).unwrap();
    let v: Value = serde_json::from_str(&text).unwrap();
    serde_json::from_value(v["exit_policy"].clone()).unwrap()
}

fn policy(time_stop_session: Option<u32>) -> ExitPolicy {
    let mut p = fixture_exit_policy();
    p.time_stop_session = time_stop_session;
    p
}

fn error_name(e: OvernightError) -> &'static str {
    match e {
        OvernightError::Unordered => "unordered",
        OvernightError::EntryNotASession => "entry_not_a_session",
        OvernightError::BeforeEntry => "before_entry",
        OvernightError::NotCovered => "not_covered",
        OvernightError::NotBuilt => "not_built",
    }
}

#[test]
fn every_vector_case_matches() {
    let v = vectors();
    let cal = calendar(&v);
    let cases = v["cases"].as_array().unwrap();
    assert!(cases.len() >= 14);
    for c in cases {
        let name = c["name"].as_str().unwrap();
        let got = sessions_held(&cal, date(&c["entry"]), date(&c["today"]));
        let expect = &c["expect"];
        if let Some(err) = expect.get("error") {
            assert_eq!(
                got.map_err(error_name),
                Err(err.as_str().unwrap()),
                "{name}"
            );
            continue;
        }
        let held = got.unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(
            u64::from(held),
            expect["sessions_held"].as_u64().unwrap(),
            "{name}"
        );
        let n = c["time_stop_session"].as_u64().map(|n| n as u32);
        assert_eq!(
            time_stop_due(&policy(n), held),
            expect["time_stop_due"].as_bool().unwrap(),
            "{name}"
        );
    }
}

#[test]
fn a_calendar_out_of_order_is_refused() {
    let d = |s: &str| s.parse::<NaiveDate>().unwrap();
    let cal = [d("2026-11-20"), d("2026-11-19"), d("2026-11-23")];
    assert_eq!(
        sessions_held(&cal, d("2026-11-19"), d("2026-11-23")),
        Err(OvernightError::Unordered)
    );
    let dup = [d("2026-11-20"), d("2026-11-20")];
    assert_eq!(
        sessions_held(&dup, d("2026-11-20"), d("2026-11-20")),
        Err(OvernightError::Unordered)
    );
}

#[test]
fn only_an_intraday_policy_flattens_at_the_close() {
    assert!(flattens_at_close(&policy(None)));
    assert!(!flattens_at_close(&policy(Some(5))));
}

fn overnight_geometry() -> RelativeExitPolicy {
    serde_json::from_value(serde_json::json!({
        "protective_stop": {"offset_bp": "-105.94", "order_type": "stop", "native_required": true},
        "scale_out": {"trigger_offset_bp": "143.91", "fraction_of_filled": "0.625"},
        "trailing_exit": {"after_scale_out": true, "trigger_offset_bp": "113.93"},
        "review_after_entry_bars": 2,
        "time_stop_after_entry_minutes": 0,
        "time_stop_after_entry_sessions": 5
    }))
    .unwrap()
}

#[test]
fn an_overnight_geometry_resolves_the_session_time_stop_and_the_entry_close_bar() {
    let fills = [EntryFill {
        quantity: 40,
        price: dec!(50.03),
    }];
    let p = resolve_exit_policy(&overnight_geometry(), &fills, dec!(0.01), 1, 12, 389).unwrap();
    assert_eq!(p.time_stop_session, Some(5));
    // design 5: time_stop_bar stays in the struct, set to the entry session's close bar.
    assert_eq!(p.time_stop_bar, 389);
    assert!(!flattens_at_close(&p));
}

#[test]
fn an_intraday_geometry_resolves_byte_for_byte_as_before() {
    let mut rel = overnight_geometry();
    rel.time_stop_after_entry_sessions = None;
    rel.time_stop_after_entry_minutes = 11;
    let fills = [
        EntryFill {
            quantity: 16,
            price: dec!(50.00),
        },
        EntryFill {
            quantity: 24,
            price: dec!(50.05),
        },
    ];
    let p = resolve_exit_policy(&rel, &fills, dec!(0.01), 1, 12, 390).unwrap();
    assert_eq!(p.time_stop_session, None);
    assert_eq!(p.time_stop_bar, 23);
    let json = serde_json::to_value(&p).unwrap();
    assert!(json.get("time_stop_session").is_none());
    let mut expected = fixture_exit_policy();
    expected.protective_stop.native_required = true;
    assert_eq!(
        serde_json::to_string(&p).unwrap(),
        serde_json::to_string(&expected).unwrap()
    );
}
