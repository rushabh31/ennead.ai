use chrono::{DateTime, Utc};
use domain::enums::FixtureId;
use market::*;
use rust_decimal_macros::dec;
use serde_json::Value;
use std::path::PathBuf;

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn fx() -> SessionFixture {
    load_by_id(&fixtures(), FixtureId::EarningsSession).unwrap()
}

fn at(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

#[test]
fn loads_both_sessions() {
    assert_eq!(fx().session_id, "earnings-session-v1");
    assert_eq!(
        load_session(&fixtures().join("wide-spread-session"))
            .unwrap()
            .fixture,
        FixtureId::WideSpreadSession
    );
    assert!(matches!(
        load_session(&fixtures().join("nope")),
        Err(MarketError::Io(_))
    ));
}

#[test]
fn bars_and_quotes() {
    let fx = fx();
    let b = bars(&fx);
    assert_eq!(b.len(), 24);
    assert_eq!(b[10].start, at("2026-11-20T15:10:00Z"));
    assert_eq!((b[10].close, b[10].volume), (dec!(49.88), 26700));
    for row in &fx.quotes_at_decision.rows {
        let q = quote_at_decision(&fx, &row.instrument_id).unwrap();
        assert_eq!(spread_bp(q.bid, q.ask), row.spread_bp);
        assert_eq!(q.age_ms, 400);
    }
    assert!(quote_at_decision(&fx, "SYN:NONE").is_none());
}

#[test]
fn every_information_time_vector() {
    let v: Value = serde_json::from_str(include_str!(
        "../../../contracts/test-vectors/accounting.json"
    ))
    .unwrap();
    let fx = fx();
    let cases = v["info_time"]["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 4);
    for c in cases {
        let cutoff = at(c["cutoff"].as_str().unwrap());
        let events = resolve_syndication(&evidence_as_of(&fx, cutoff));
        let primary = events.first().map(|e| e.evidence_ref.clone());
        assert_eq!(primary.as_deref(), c["expect_primary"].as_str(), "{c}");
        let versions = primary_source_versions_at(&fx, cutoff);
        assert_eq!(
            versions.first().map(String::as_str),
            c["expect_source_version"].as_str(),
            "{c}"
        );
    }
}

#[test]
fn syndication_resolves_to_one_event() {
    let fx = fx();
    let items = evidence_as_of(&fx, fx.decision_cutoff);
    let events = resolve_syndication(&items);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].document_id, "KITE-PR-2026-11-20");
    assert_eq!(events[0].evidence_ref, "E-14@1");
    assert_eq!(events[0].syndicated_copies, ["E-14S1@1", "E-14S2@1"]);
    assert!(events[0].confirmed);
    let blog = items.iter().find(|e| e.evidence_id == "E-90").unwrap();
    assert_eq!(blog.category, EvidenceCategory::Commentary);
    assert_eq!(
        primary_source_versions_at(&fx, at("2026-11-20T15:10:00Z")),
        ["release-v1"]
    );
}

#[test]
fn copies_without_their_original_are_unconfirmed() {
    let fx = fx();
    let mut items = evidence_as_of(&fx, fx.decision_cutoff);
    items.retain(|e| e.evidence_id != "E-14");
    let events = resolve_syndication(&items);
    assert_eq!(events.len(), 1);
    assert!(!events[0].confirmed);
    assert_eq!(events[0].syndicated_copies, ["E-14S2@1"]);
}

#[test]
fn freeze_is_deterministic_and_point_in_time() {
    let fx = fx();
    let sv = vec![
        ("range-breakout@2".to_string(), "sha256:b".to_string()),
        ("event-continuation@3".to_string(), "sha256:a".to_string()),
    ];
    let a = freeze(&fx, fx.decision_cutoff, &sv);
    let mut reversed = sv.clone();
    reversed.reverse();
    let b = freeze(&fx, fx.decision_cutoff, &reversed);
    assert_eq!(a, b);
    assert_eq!(a.snapshot_id, fx.expected_snapshot_at_cutoff.snapshot_id);
    assert_eq!(
        a.evidence_refs,
        fx.expected_snapshot_at_cutoff.evidence_refs
    );
    assert_eq!(a.feature_versions, ["features@1"]);
    assert!(a.digest.starts_with("sha256:"));
    let later = freeze(&fx, at("2026-11-20T15:12:00Z"), &sv);
    assert_ne!(later.digest, a.digest);
    assert!(later.evidence_refs.contains(&"E-14@2".to_string()));
}

/// Ennead_8: every `FixtureId` maps to its directory (`fixtures/<id>/session.json`), Target 2 too.
#[test]
fn load_by_id_maps_every_fixture_id() {
    for id in FixtureId::ALL {
        assert_eq!(load_by_id(&fixtures(), id).unwrap().fixture, id);
    }
    let t2 = load_by_id(&fixtures(), FixtureId::EarningsSessionT2).unwrap();
    assert_eq!(t2.session_id, "earnings-session-t2");
    assert_eq!(t2.bars.rows.len(), fx().bars.rows.len());
    assert_eq!(t2.decision_cutoff, fx().decision_cutoff);
}
