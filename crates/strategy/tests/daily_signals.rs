//! daily-reversal@1 and relative-strength@1 (finding-edge 5.3, slice SW1): asserts
//! `contracts/test-vectors/daily-signals.json` (`daily_reversal`, `relative_strength`, `peer_rank`).
//! The vectors are golden values; nothing here re-derives them.
use chrono::{DateTime, Duration, NaiveDate, Utc};
use domain::live::RunSource;
use market::Bar;
use rust_decimal::Decimal;
use serde_json::Value;
use std::path::PathBuf;
use std::str::FromStr;
use strategy::market_run::MarketSignalAbstain;
use strategy::signals::{daily_reversal, relative_strength, Signal};
use strategy::{load_manifests_for, market_signal, StrategyManifest};

fn repo(p: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(p)
}

fn vectors() -> Value {
    serde_json::from_str(
        &std::fs::read_to_string(repo("contracts/test-vectors/daily-signals.json")).unwrap(),
    )
    .unwrap()
}

fn manifest(id: &str) -> StrategyManifest {
    load_manifests_for(&repo("strategies"), RunSource::Market)
        .unwrap()
        .into_iter()
        .find(|m| m.strategy_version_id == id)
        .unwrap()
}

/// The manifest with the case's `params` overrides and `remove` deletions.
fn case_manifest(id: &str, case: &Value) -> StrategyManifest {
    let mut m = manifest(id);
    if let Some(p) = case["params"].as_object() {
        for (k, v) in p {
            m.parameters.get_mut(k).unwrap().value =
                Decimal::from_str(v.as_str().unwrap()).unwrap();
        }
    }
    for k in case["remove"].as_array().into_iter().flatten() {
        m.parameters.remove(k.as_str().unwrap());
    }
    m
}

fn t0() -> DateTime<Utc> {
    "2026-01-05T14:30:00Z".parse().unwrap()
}

/// One bar per calendar day from Monday 2026-01-05, open = high = low = close.
fn daily(closes: &[Decimal]) -> Vec<Bar> {
    closes
        .iter()
        .enumerate()
        .map(|(i, c)| Bar {
            bar: i as u32,
            start: t0() + Duration::days(i as i64),
            open: *c,
            high: *c,
            low: *c,
            close: *c,
            volume: 1_000_000,
        })
        .collect()
}

fn ints(v: &Value) -> Vec<Decimal> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|c| Decimal::from(c.as_i64().unwrap()))
        .collect()
}

fn features_with(rank: Option<i64>) -> features::FeatureSet {
    features::FeatureSet {
        snapshot_id: "t".into(),
        instrument_id: "XLK".into(),
        window_end: t0(),
        lookback_bars: 0,
        warmup_ok: true,
        quality_flags: vec![],
        values: rank
            .map(|r| features::FeatureValue {
                computation_id: "t".into(),
                name: "peer_rank".into(),
                value: Decimal::from(r),
                unit: "rank".into(),
            })
            .into_iter()
            .collect(),
    }
}

fn check(name: &str, got: Result<Signal, MarketSignalAbstain>, expected: &Value) {
    if let Some(code) = expected["abstain"].as_str() {
        assert_eq!(got.unwrap_err().code(), code, "{name}");
        return;
    }
    let s = got.unwrap_or_else(|e| panic!("{name}: {}", e.code()));
    assert_eq!(
        serde_json::to_value(s.side).unwrap(),
        expected["side"],
        "{name}"
    );
    assert_eq!(
        serde_json::to_value(&s.reason_codes).unwrap(),
        expected["reasons"],
        "{name}"
    );
}

#[test]
fn daily_reversal_vectors() {
    for case in vectors()["daily_reversal"].as_array().unwrap() {
        let m = case_manifest("daily-reversal@1", case);
        let bars = daily(&ints(&case["closes"]));
        let got = daily_reversal::signal(&m, &bars, &features_with(None));
        check(case["name"].as_str().unwrap(), got, &case["expected"]);
    }
}

#[test]
fn relative_strength_vectors() {
    for case in vectors()["relative_strength"].as_array().unwrap() {
        let m = case_manifest("relative-strength@1", case);
        let n = case["bars"].as_u64().unwrap() as usize;
        let bars = daily(&vec![Decimal::from(100); n]);
        let got = relative_strength::signal(&m, &bars, &features_with(case["peer_rank"].as_i64()));
        check(case["name"].as_str().unwrap(), got, &case["expected"]);
    }
}

#[test]
fn peer_rank_vectors() {
    let group = relative_strength::PEER_GROUP;
    for case in vectors()["peer_rank"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let dropped: Vec<&str> = case["drop"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|v| v.as_str().unwrap())
            .collect();
        let series: Vec<(&str, Vec<Bar>)> = group
            .iter()
            .enumerate()
            .filter(|(_, s)| !dropped.contains(s))
            .map(|(k, s)| {
                let closes = match case["closes"].get(*s) {
                    Some(c) => ints(c),
                    None => [100, 100, 100 + k as i64].map(Decimal::from).to_vec(),
                };
                (*s, daily(&closes))
            })
            .collect();
        let peers: Vec<(&str, &[Bar])> = series.iter().map(|(s, b)| (*s, b.as_slice())).collect();
        let date: NaiveDate = case["date"].as_str().unwrap().parse().unwrap();
        let got = relative_strength::peer_rank(
            case["symbol"].as_str().unwrap(),
            &peers,
            date,
            case["lookback"].as_u64().unwrap() as usize,
        );
        assert_eq!(got.map(i64::from), case["expected"].as_i64(), "{name}");
    }
}

#[test]
fn daily_reversal_never_enters_on_minute_bars() {
    let m = manifest("daily-reversal@1");
    let mut bars = daily(&vec![Decimal::from(100); 250]);
    for (i, b) in bars.iter_mut().enumerate() {
        b.start = t0() + Duration::minutes(i as i64);
    }
    assert_eq!(
        market_signal(&m, &bars, &features_with(None)),
        Err(MarketSignalAbstain::NoSignal(vec!["not_daily_bars".into()]))
    );
}

#[test]
fn relative_strength_abstains_on_a_market_run() {
    // peer_rank is not a Market-run feature: market_signal stops at the dependency.
    let m = manifest("relative-strength@1");
    assert_eq!(
        market_signal(
            &m,
            &daily(&vec![Decimal::from(100); 70]),
            &features_with(None)
        )
        .unwrap_err()
        .code(),
        "feature_unavailable:peer_rank"
    );
    assert!(!market::policy::MARKET_RUN_FEATURES.contains(&"peer_rank"));
}
