//! news-reaction@1 (finding-edge 5.2, slice S2): asserts `contracts/test-vectors/signals-edge.json`.
use chrono::{DateTime, Duration, Utc};
use domain::live::RunSource;
use rust_decimal::Decimal;
use serde_json::Value;
use std::path::PathBuf;
use strategy::signals::{news_reaction, SignalSide};
use strategy::StrategyManifest;

fn repo(p: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(p)
}

fn manifest() -> StrategyManifest {
    strategy::load_manifests_for(&repo("strategies"), RunSource::Market)
        .unwrap()
        .into_iter()
        .find(|m| m.strategy_version_id == "news-reaction@1")
        .expect("strategies/market/news-reaction/manifest.json")
}

fn dec(v: &Value) -> Decimal {
    v.as_str().unwrap().parse().unwrap()
}

fn open() -> DateTime<Utc> {
    "2026-12-01T14:30:00Z".parse().unwrap()
}

fn bars(runs: &Value) -> Vec<market::Bar> {
    let mut out = Vec::new();
    for r in runs.as_array().unwrap() {
        let (from, to, close) = (r[0].as_u64().unwrap(), r[1].as_u64().unwrap(), dec(&r[2]));
        for i in from..=to {
            out.push(market::Bar {
                bar: i as u32,
                start: open() + Duration::minutes(i as i64),
                open: close,
                high: close,
                low: close,
                close,
                volume: 1000,
            });
        }
    }
    out
}

fn features(values: &Value, end: DateTime<Utc>) -> features::FeatureSet {
    features::FeatureSet {
        snapshot_id: "test".into(),
        instrument_id: "AAPL".into(),
        window_end: end,
        lookback_bars: 20,
        warmup_ok: true,
        quality_flags: vec![],
        values: values
            .as_object()
            .unwrap()
            .iter()
            .map(|(name, v)| features::FeatureValue {
                computation_id: "test".into(),
                name: name.clone(),
                value: dec(v),
                unit: "test".into(),
            })
            .collect(),
    }
}

#[test]
fn news_reaction_matches_vectors() {
    let v: Value = serde_json::from_str(include_str!(
        "../../../contracts/test-vectors/signals-edge.json"
    ))
    .unwrap();
    let base = manifest();
    let cases = v["news_reaction"].as_array().unwrap();
    assert!(!cases.is_empty());
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let mut m = base.clone();
        let template = m.parameters.values().next().unwrap().clone();
        m.parameters.clear();
        for (k, val) in case["params"].as_object().unwrap() {
            let mut p = template.clone();
            p.value = dec(val);
            m.parameters.insert(k.clone(), p);
        }
        let b = bars(&case["bars"]);
        let f = features(
            &case["features"],
            b.last().unwrap().start + Duration::minutes(1),
        );
        let got = news_reaction::signal(&m, &b, &f);
        let exp = &case["expected"];
        if let Some(code) = exp.get("abstain") {
            assert_eq!(got.unwrap_err().code(), code.as_str().unwrap(), "{name}");
        } else {
            let s = got.unwrap_or_else(|e| panic!("{name}: {}", e.code()));
            let side = match exp["side"].as_str().unwrap() {
                "enter_long" => SignalSide::EnterLong,
                "hold" => SignalSide::Hold,
                other => panic!("{name}: side {other}"),
            };
            assert_eq!(s.side, side, "{name}");
            let reasons: Vec<String> = serde_json::from_value(exp["reasons"].clone()).unwrap();
            assert_eq!(s.reason_codes, reasons, "{name}");
        }
    }
}

#[test]
fn manifest_holds_the_design_defaults_and_stays_vendor_reported() {
    let m = manifest();
    let p = |k: &str| m.parameters[k].value;
    assert_eq!(p("max_news_age_min"), Decimal::from(15));
    assert_eq!(p("min_reaction_bp"), Decimal::from(30));
    assert_eq!(p("min_relative_volume"), Decimal::from(2));
    assert_eq!(m.implementation, "news_reaction");
    assert_eq!(m.status, "draft");
    assert_eq!(
        m.news_verification(),
        market::policy::NewsVerificationPolicy::VendorReported
    );
    let rel = m.relative_exit.as_ref().unwrap();
    assert_eq!(rel.protective_stop.offset_bp, Decimal::from(-100));
    assert_eq!(rel.time_stop_after_entry_minutes, 120);
    assert!(rel.chandelier.is_some());
    for f in ["news_age_min", "news_reaction_bp", "relative_volume"] {
        assert!(m.feature_dependencies.iter().any(|d| d == f), "{f}");
    }
}
