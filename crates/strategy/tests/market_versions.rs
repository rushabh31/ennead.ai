//! Market-run strategy versions: run-source selection, evidence policy, relative exits and the
//! honest `event_surprise` limit.
use chrono::{NaiveDate, TimeZone, Utc};
use domain::live::RunSource;
use market::evidence::ResolvedEvent;
use market::news::{NewsEvent, Verification};
use market::policy::{AbstainReason, NewsVerificationPolicy};
use market::session::{HoursPolicy, SessionState, TradingSession};
use market::{Freshness, Universe};
use std::path::{Path, PathBuf};
use strategy::{
    approved_for, load_manifests, load_manifests_for, market_run_eligibility_for, MarketAbstain,
    StrategyError, StrategyManifest,
};

fn repo(p: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(p)
}

fn ids(m: &[StrategyManifest]) -> Vec<&str> {
    m.iter().map(|m| m.strategy_version_id.as_str()).collect()
}

/// Every Market version, sorted. The finding-edge versions count once their slice (S1, S2, SW1)
/// has written the manifest; until then they are pending, not missing.
fn market_ids() -> Vec<&'static str> {
    const PENDING: [(&str, &str); 4] = [
        (
            "daily-reversal@1",
            "strategies/market/daily-reversal/manifest.json",
        ),
        (
            "intraday-momentum@1",
            "strategies/market/intraday-momentum/manifest.json",
        ),
        (
            "news-reaction@1",
            "strategies/market/news-reaction/manifest.json",
        ),
        (
            "relative-strength@1",
            "strategies/market/relative-strength/manifest.json",
        ),
    ];
    let mut v = vec![
        "ema-crossover@1",
        "event-continuation@4",
        "event-continuation@6",
        "gap-drift@1",
        "macd-adx-trend@1",
        "opening-range-breakout@1",
        "range-breakout@3",
        "rsi-bollinger-reversion@1",
        "squeeze-breakout@1",
        "trend-following@5",
        "vwap-reversion@1",
        "zscore-reversion@1",
    ];
    v.extend(
        PENDING
            .iter()
            .filter(|(_, p)| repo(p).exists())
            .map(|(id, _)| *id),
    );
    v.sort_unstable();
    v
}

fn by_id<'a>(m: &'a [StrategyManifest], id: &str) -> &'a StrategyManifest {
    m.iter().find(|m| m.strategy_version_id == id).unwrap()
}

#[test]
fn fixture_runs_never_see_market_versions() {
    let fixture = load_manifests_for(&repo("strategies"), RunSource::Fixture).unwrap();
    assert_eq!(
        ids(&fixture),
        [
            "event-continuation@3",
            "event-continuation@5",
            "range-breakout@2",
            "trend-following@4"
        ]
    );
    // The default loader is the fixture loader, so existing callers are unchanged.
    assert_eq!(load_manifests(&repo("strategies")).unwrap(), fixture);
}

#[test]
fn market_runs_never_see_fixture_versions() {
    let market = load_manifests_for(&repo("strategies"), RunSource::Market).unwrap();
    assert_eq!(ids(&market), market_ids());
    for m in &market {
        assert!(m.runs_on(RunSource::Market) && !m.runs_on(RunSource::Fixture));
        assert_eq!(m.status, "draft", "{}", m.strategy_version_id);
        assert!(m.relative_exit.is_some(), "{}", m.strategy_version_id);
        let notes = m.notes.as_deref().unwrap_or_default();
        // Fixture-derived versions cite the 50.03 anchor; the technical-analysis library
        // (chandelier exits) has its own reference geometry at 100.00.
        let anchor = if m
            .relative_exit
            .as_ref()
            .is_some_and(|r| r.chandelier.is_some())
        {
            "100.00"
        } else {
            "50.03"
        };
        assert!(
            notes.contains(anchor) && notes.to_lowercase().contains("unvalidated"),
            "{notes}"
        );
    }
}

#[test]
fn existing_manifests_keep_todays_meaning_and_bytes() {
    for m in load_manifests(&repo("strategies")).unwrap() {
        assert_eq!(m.run_sources(), vec![RunSource::Fixture]);
        assert_eq!(
            m.news_verification(),
            NewsVerificationPolicy::IssuerConfirmed
        );
        assert!(m.relative_exit.is_none() && m.evidence_policy.is_none() && m.notes.is_none());
        // Re-serialising adds no keys, so the content digest is unchanged.
        let raw: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(repo(fixture_manifest_path(&m.strategy_version_id))).unwrap(),
        )
        .unwrap();
        assert_eq!(serde_json::to_value(&m).unwrap(), raw);
        // Only the Target 2 version carries a final target; the old ones are untouched.
        assert_eq!(
            m.exit_policy.final_target.is_some(),
            m.strategy_version_id == "event-continuation@5",
            "{}",
            m.strategy_version_id
        );
    }
}

/// Where each fixture version's manifest lives (directory names are not always the label).
fn fixture_manifest_path(id: &str) -> &'static str {
    match id {
        "event-continuation@3" => "strategies/event-continuation/manifest.json",
        "event-continuation@5" => "strategies/event-continuation-5/manifest.json",
        "range-breakout@2" => "strategies/range-breakout/manifest.json",
        "trend-following@4" => "strategies/trend-following/manifest.json",
        other => panic!("unexpected fixture version {other}"),
    }
}

#[test]
fn target2_versions_are_pinned_and_differ_from_their_bases_only_by_target2() {
    let fixture = load_manifests_for(&repo("strategies"), RunSource::Fixture).unwrap();
    let market = load_manifests_for(&repo("strategies"), RunSource::Market).unwrap();
    let v5 = by_id(&fixture, "event-continuation@5");
    let v6 = by_id(&market, "event-continuation@6");
    assert_eq!(
        v5.content_digest,
        "sha256:89866b5b417d70df0042a57ab9ce08dfd0aaa926b417190633dee28ccedeb44e"
    );
    assert_eq!(
        v6.content_digest,
        "sha256:22b8b9a98e5a224e2f411dc949b5582c0fa60f3169cdd12052bb2065e413ab5f"
    );
    // @5 is fixture-only, @6 market-only.
    assert!(v5.runs_on(RunSource::Fixture) && !v5.runs_on(RunSource::Market));
    assert!(v6.runs_on(RunSource::Market) && !v6.runs_on(RunSource::Fixture));
    let t2 = rust_decimal::Decimal::new(5110, 2);
    assert_eq!(
        v5.exit_policy
            .final_target
            .as_ref()
            .map(|f| f.trigger_close_gte),
        Some(t2)
    );
    assert_eq!(
        v6.relative_exit
            .as_ref()
            .and_then(|r| r.final_target.as_ref())
            .map(|f| f.trigger_offset_bp),
        Some(rust_decimal::Decimal::new(21387, 2))
    );
    // Same exits as the base apart from the final target.
    let strip = |m: &StrategyManifest| {
        let mut ep = m.exit_policy.clone();
        ep.final_target = None;
        let rel = m.relative_exit.clone().map(|mut r| {
            r.final_target = None;
            r
        });
        (ep, rel, m.parameters.clone(), m.sizing.clone())
    };
    assert_eq!(strip(v5), strip(by_id(&fixture, "event-continuation@3")));
    assert_eq!(strip(v6), strip(by_id(&market, "event-continuation@4")));
}

#[test]
fn evidence_policy_is_read_from_the_manifest() {
    let market = load_manifests_for(&repo("strategies"), RunSource::Market).unwrap();
    assert_eq!(
        by_id(&market, "event-continuation@4").news_verification(),
        NewsVerificationPolicy::VendorReported
    );
    for id in ["range-breakout@3", "trend-following@5"] {
        assert_eq!(
            by_id(&market, id).news_verification(),
            NewsVerificationPolicy::IssuerConfirmed
        );
    }
}

#[test]
fn approved_lists_filter_by_run_source() {
    let mut all = load_manifests_for(&repo("strategies"), RunSource::Fixture).unwrap();
    all.extend(load_manifests_for(&repo("strategies"), RunSource::Market).unwrap());
    assert_eq!(
        approved_for(&all, RunSource::Fixture),
        [
            "event-continuation@3",
            "event-continuation@5",
            "range-breakout@2",
            "trend-following@4"
        ]
    );
    assert_eq!(approved_for(&all, RunSource::Market), market_ids());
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

fn market_manifest_json() -> serde_json::Value {
    serde_json::from_str(
        &std::fs::read_to_string(repo("strategies/market/range-breakout/manifest.json")).unwrap(),
    )
    .unwrap()
}

#[test]
fn a_market_version_without_relative_exits_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let mut v = market_manifest_json();
    v.as_object_mut().unwrap().remove("relative_exit");
    write_manifest(tmp.path(), "market/x", v);
    assert!(matches!(
        load_manifests_for(tmp.path(), RunSource::Market),
        Err(StrategyError::Invalid(_))
    ));
}

#[test]
fn empty_run_sources_and_unknown_evidence_keys_are_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let mut v = market_manifest_json();
    v["run_sources"] = serde_json::json!([]);
    write_manifest(tmp.path(), "market/x", v);
    assert!(matches!(
        load_manifests_for(tmp.path(), RunSource::Market),
        Err(StrategyError::Invalid(_))
    ));
    let tmp = tempfile::tempdir().unwrap();
    let mut v = market_manifest_json();
    v["evidence_policy"] = serde_json::json!({"news_verification": "vendor_reported", "x": 1});
    write_manifest(tmp.path(), "market/x", v);
    assert!(matches!(
        load_manifests_for(tmp.path(), RunSource::Market),
        Err(StrategyError::Json(_))
    ));
}

#[test]
fn relative_exits_hold_only_exact_decimal_strings() {
    let tmp = tempfile::tempdir().unwrap();
    let mut v = market_manifest_json();
    v["relative_exit"]["protective_stop"]["offset_bp"] = serde_json::json!(-105.94);
    write_manifest(tmp.path(), "market/x", v);
    assert!(load_manifests_for(tmp.path(), RunSource::Market).is_err());
}

fn vendor_event(symbol: &str) -> NewsEvent {
    NewsEvent {
        symbol: symbol.into(),
        resolved: ResolvedEvent {
            document_id: "news:1".into(),
            evidence_ref: "N-1@1".into(),
            syndicated_copies: vec![],
            confirmed: false,
        },
        verification: Verification::VendorReported,
        item_count: 1,
        first_published_at: Utc.with_ymd_and_hms(2026, 11, 30, 14, 0, 0).unwrap(),
        revisions: vec![],
    }
}

fn open() -> SessionState {
    SessionState::Open {
        session: TradingSession {
            date: NaiveDate::from_ymd_opt(2026, 11, 30).unwrap(),
            open_at: Utc.with_ymd_and_hms(2026, 11, 30, 14, 30, 0).unwrap(),
            close_at: Utc.with_ymd_and_hms(2026, 11, 30, 21, 0, 0).unwrap(),
        },
    }
}

#[test]
fn event_continuation_4_abstains_until_event_surprise_has_a_real_source() {
    let market = load_manifests_for(&repo("strategies"), RunSource::Market).unwrap();
    let universe = Universe::new(["AAPL"]).unwrap();
    let events = [vendor_event("AAPL")];
    let check = |id: &str| {
        market_run_eligibility_for(
            by_id(&market, id),
            "AAPL",
            &universe,
            Freshness::Fresh { age_ms: 1_000 },
            open(),
            HoursPolicy::RegularOnly,
            &events,
        )
        .map(|e| e.event.is_some())
        .map_err(|r| r.code())
    };
    // The vendor-reported story is accepted under @4's policy, so the run reaches the feature
    // check, and abstains there: no real actual-vs-consensus EPS source exists.
    assert_eq!(
        check("event-continuation@4"),
        Err("feature_unavailable:event_surprise".to_string())
    );
    // Price and volume strategies are the ones eligible on Market runs.
    assert_eq!(check("range-breakout@3"), Ok(false));
    assert_eq!(check("trend-following@5"), Ok(false));

    // Under the issuer-confirmed policy the same story would not qualify.
    let mut issuer_only = by_id(&market, "event-continuation@4").clone();
    issuer_only.evidence_policy = None;
    assert_eq!(
        market_run_eligibility_for(
            &issuer_only,
            "AAPL",
            &universe,
            Freshness::Fresh { age_ms: 1_000 },
            open(),
            HoursPolicy::RegularOnly,
            &events,
        )
        .unwrap_err(),
        MarketAbstain::Market(AbstainReason::VendorReportedNotAccepted)
    );
}

#[test]
fn fixture_versions_are_not_eligible_for_market_runs() {
    let fixture = load_manifests(&repo("strategies")).unwrap();
    let universe = Universe::new(["AAPL"]).unwrap();
    let r = market_run_eligibility_for(
        by_id(&fixture, "range-breakout@2"),
        "AAPL",
        &universe,
        Freshness::Fresh { age_ms: 1_000 },
        open(),
        HoursPolicy::RegularOnly,
        &[],
    );
    let err = r.unwrap_err();
    assert_eq!(err, MarketAbstain::NotAMarketVersion);
    assert_eq!(err.code(), "not_a_market_version");
}
