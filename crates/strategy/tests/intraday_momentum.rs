//! intraday-momentum@1 (finding-edge 5.2): asserts `contracts/test-vectors/signals-edge.json`
//! (`intraday_momentum` cases). The vectors are golden values; nothing here re-derives them.
use chrono::{DateTime, Duration, Utc};
use domain::live::RunSource;
use market::Bar;
use rust_decimal::Decimal;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::str::FromStr;
use strategy::manifest::Parameter;
use strategy::signals::{intraday_momentum, SignalSide};
use strategy::{load_manifests_for, market_signal, StrategyManifest};

fn repo(p: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(p)
}

fn dec(v: &Value) -> Decimal {
    Decimal::from_str(v.as_str().unwrap()).unwrap()
}

fn manifest() -> StrategyManifest {
    load_manifests_for(&repo("strategies"), RunSource::Market)
        .unwrap()
        .into_iter()
        .find(|m| m.strategy_version_id == "intraday-momentum@1")
        .expect("strategies/market/intraday-momentum/manifest.json")
}

fn open() -> DateTime<Utc> {
    "2026-12-01T14:30:00Z".parse().unwrap()
}

fn bars(runs: &Value) -> Vec<Bar> {
    let mut out = Vec::new();
    for run in runs.as_array().unwrap() {
        let close = dec(&run[2]);
        for i in run[0].as_u64().unwrap()..=run[1].as_u64().unwrap() {
            out.push(Bar {
                bar: u32::try_from(i).unwrap(),
                start: open() + Duration::minutes(i64::try_from(i).unwrap()),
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

fn feature_set(values: &Value, bars: &[Bar]) -> features::FeatureSet {
    features::FeatureSet {
        snapshot_id: "market:test".into(),
        instrument_id: "SPY".into(),
        window_end: bars
            .last()
            .map_or(open(), |b| b.start + Duration::minutes(1)),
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
                unit: "bp".into(),
            })
            .collect(),
    }
}

#[test]
fn signals_edge_vectors() {
    let raw = std::fs::read_to_string(repo("contracts/test-vectors/signals-edge.json")).unwrap();
    let vectors: Value = serde_json::from_str(&raw).unwrap();
    let cases = vectors["intraday_momentum"].as_array().unwrap();
    assert!(!cases.is_empty());
    let base = manifest();
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let mut m = base.clone();
        m.parameters = case["params"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| {
                let p = Parameter {
                    value: dec(v),
                    min: Decimal::from(-1000),
                    max: Decimal::from(1000),
                    unit: "bp".into(),
                };
                (k.clone(), p)
            })
            .collect::<BTreeMap<_, _>>();
        let b = bars(&case["bars"]);
        let got = intraday_momentum::signal(&m, &b, &feature_set(&case["features"], &b));
        let want = &case["expected"];
        if let Some(code) = want.get("abstain") {
            assert_eq!(got.unwrap_err().code(), code.as_str().unwrap(), "{name}");
            continue;
        }
        let s = got.unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let side = match want["side"].as_str().unwrap() {
            "enter_long" => SignalSide::EnterLong,
            "hold" => SignalSide::Hold,
            other => panic!("{name}: side {other}"),
        };
        assert_eq!(s.side, side, "{name}");
        let reasons: Vec<String> = serde_json::from_value(want["reasons"].clone()).unwrap();
        assert_eq!(s.reason_codes, reasons, "{name}");
    }
}

#[test]
fn the_manifest_is_a_draft_market_version_with_the_design_exits() {
    let m = manifest();
    assert_eq!(m.implementation, "intraday_momentum");
    assert_eq!(m.status, "draft");
    assert_eq!(m.run_sources(), vec![RunSource::Market]);
    assert!(m.feature_dependencies.iter().any(|f| f == "open_return_bp"));
    let rel = m.relative_exit.as_ref().unwrap();
    assert_eq!(rel.protective_stop.offset_bp, Decimal::from(-50));
    assert_eq!(rel.time_stop_after_entry_minutes, 25);
    assert!(rel.chandelier.is_none() && rel.final_target.is_none());
    // "No scale-out": the trailing exit waits for a scale-out that a doubling of the price
    // would be needed to reach, so only the stop, the time stop and the close flatten act.
    assert!(rel.trailing_exit.after_scale_out);
    assert_eq!(rel.scale_out.trigger_offset_bp, Decimal::from(10000));
}

#[test]
fn market_signal_dispatches_to_the_rule() {
    let m = manifest();
    let b = bars(&serde_json::json!([
        [0, 149, "100.00"],
        [150, 359, "100.20"]
    ]));
    let mut f = feature_set(&serde_json::json!({ "open_return_bp": "25" }), &b);
    // The manifest's other dependencies, as a Market run computes them.
    for name in &m.feature_dependencies {
        if !f.values.iter().any(|v| &v.name == name) {
            f.values.push(features::FeatureValue {
                computation_id: "test".into(),
                name: name.clone(),
                value: Decimal::ONE,
                unit: "x".into(),
            });
        }
    }
    let s = market_signal(&m, &b, &f).unwrap();
    assert_eq!(s.side, SignalSide::EnterLong);
    assert_eq!(s.reason_codes, ["intraday_momentum"]);
}
