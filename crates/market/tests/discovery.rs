//! Real desk 5.3: `select` and `rank` against `contracts/test-vectors/discovery.json`.
use market::discovery::{
    rank, select, DiscoveryPolicy, Origin, PairResult, Selected, Skip, SymbolFacts,
};
use proptest::prelude::*;
use rust_decimal::Decimal;
use serde_json::Value;
use std::collections::BTreeSet;

fn vectors() -> Value {
    serde_json::from_str(
        &std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../contracts/test-vectors/discovery.json"
        ))
        .unwrap(),
    )
    .unwrap()
}

fn policy(overrides: &Value) -> DiscoveryPolicy {
    let mut p = serde_json::to_value(DiscoveryPolicy::default()).unwrap();
    for (k, v) in overrides.as_object().unwrap() {
        p[k] = v.clone();
    }
    serde_json::from_value(p).unwrap()
}

fn skip_code(s: Skip) -> String {
    serde_json::to_value(s)
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned()
}

fn symbols(watch: &[SymbolFacts]) -> Vec<&str> {
    watch.iter().map(|f| f.symbol.as_str()).collect()
}

fn skipped_json(s: &Selected) -> Value {
    s.skipped
        .iter()
        .map(|(f, r)| serde_json::json!({"symbol": f.symbol, "reason": skip_code(*r)}))
        .collect()
}

fn check_invariants(p: &DiscoveryPolicy, facts: &[SymbolFacts], out: &Selected) {
    assert!(out.watch.len() <= p.max_watch as usize);
    let excluded: BTreeSet<&String> = p.excludes.iter().collect();
    assert!(out.watch.iter().all(|f| !excluded.contains(&f.symbol)));
    // Every distinct input symbol appears exactly once in watch or skipped.
    let input: BTreeSet<&str> = facts.iter().map(|f| f.symbol.as_str()).collect();
    let mut output: Vec<&str> = symbols(&out.watch);
    output.extend(out.skipped.iter().map(|(f, _)| f.symbol.as_str()));
    assert_eq!(output.len(), input.len());
    assert_eq!(output.into_iter().collect::<BTreeSet<_>>(), input);
}

#[test]
fn select_matches_vectors_and_is_order_invariant() {
    let v = vectors();
    for case in v["select"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let p = policy(&case["policy"]);
        let facts: Vec<SymbolFacts> = serde_json::from_value(case["facts"].clone()).unwrap();
        let out = select(&p, facts.clone());
        let expect = &case["expect"];
        let want: Vec<&str> = expect["watch"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_str().unwrap())
            .collect();
        assert_eq!(symbols(&out.watch), want, "{name}: watch");
        assert_eq!(skipped_json(&out), expect["skipped"], "{name}: skipped");
        let all = out.watch.iter().chain(out.skipped.iter().map(|(f, _)| f));
        for f in all {
            if let Some(o) = expect.get("origins").and_then(|o| o.get(&f.symbol)) {
                let want: BTreeSet<Origin> = serde_json::from_value(o.clone()).unwrap();
                assert_eq!(f.origins, want, "{name}: origins of {}", f.symbol);
            }
            if let Some(h) = expect.get("has_history").and_then(|h| h.get(&f.symbol)) {
                assert_eq!(
                    Value::Bool(f.has_history),
                    *h,
                    "{name}: history of {}",
                    f.symbol
                );
            }
        }
        check_invariants(&p, &facts, &out);
        let n = facts.len();
        for k in 0..n {
            let mut shuffled = facts.clone();
            shuffled.rotate_left(k);
            if k % 2 == 1 {
                shuffled.reverse();
            }
            assert_eq!(select(&p, shuffled), out, "{name}: rotation {k}");
        }
    }
}

#[test]
fn rank_matches_vectors_and_is_order_invariant() {
    let v = vectors();
    for case in v["rank"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let watch: Vec<SymbolFacts> = case["watch"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| SymbolFacts {
                symbol: s.as_str().unwrap().to_owned(),
                name: None,
                origins: BTreeSet::from([Origin::Base]),
                tradable: Some(true),
                listed: Some(true),
                last_price: None,
                prev_dollar_volume: None,
                spread_bp: None,
                recheck_spread_bp: None,
                has_history: true,
            })
            .collect();
        let pairs: Vec<PairResult> = serde_json::from_value(case["pairs"].clone()).unwrap();
        let out = rank(&watch, &pairs);
        let got: Value = out
            .iter()
            .map(|r| {
                serde_json::json!({
                    "symbol": r.symbol, "rank": r.rank, "state": r.state, "reason_code": r.reason_code,
                    "best_strategy_version_id": r.best.as_ref().map(|b| &b.strategy_version_id),
                })
            })
            .collect();
        assert_eq!(got, case["expect"], "{name}");
        let (mut w, mut p) = (watch.clone(), pairs.clone());
        w.reverse();
        p.reverse();
        assert_eq!(rank(&w, &p), out, "{name}: reversed");
    }
}

fn fact_strategy() -> impl Strategy<Value = SymbolFacts> {
    let dec = |lo: i64, hi: i64| {
        proptest::option::weighted(0.9, (lo..hi).prop_map(|c| Decimal::new(c, 2)))
    };
    (
        prop::sample::select(vec!["A", "B", "C", "D", "E", "F", "G", "H"]),
        prop::sample::subsequence(
            vec![Origin::Base, Origin::Screener, Origin::Pin, Origin::Agent],
            1..=2,
        ),
        proptest::option::weighted(0.9, any::<bool>()),
        proptest::option::weighted(0.9, any::<bool>()),
        dec(400, 1_000),
        dec(150_000_000, 600_000_000),
        dec(0, 1_500),
        any::<bool>(),
    )
        .prop_map(|(s, o, t, l, price, dv, spread, h)| SymbolFacts {
            symbol: s.to_owned(),
            name: None,
            origins: o.into_iter().collect(),
            tradable: t,
            listed: l,
            last_price: price,
            prev_dollar_volume: dv,
            spread_bp: spread,
            recheck_spread_bp: None,
            has_history: h,
        })
}

proptest! {
    #[test]
    fn select_invariants_hold(
        facts in prop::collection::vec(fact_strategy(), 0..20),
        max_watch in 0u32..6,
        max_new in 0u32..3,
        pins in prop::sample::subsequence(vec!["A", "C", "E"], 0..=3),
        excludes in prop::sample::subsequence(vec!["A", "B", "G"], 0..=3),
    ) {
        let p = DiscoveryPolicy {
            max_watch,
            max_new_per_day: max_new,
            pins: pins.into_iter().map(str::to_owned).collect(),
            excludes: excludes.into_iter().map(str::to_owned).collect(),
            ..DiscoveryPolicy::default()
        };
        let out = select(&p, facts.clone());
        check_invariants(&p, &facts, &out);
        let new = out.watch.iter().filter(|f| !f.has_history).count();
        prop_assert!(new <= max_new as usize);
        let mut rev = facts.clone();
        rev.reverse();
        prop_assert_eq!(select(&p, rev), out);
    }
}

// 2026-12-04 intraday spread re-check (spec 2026-12-04-intraday-spread-recheck-design, option A).
fn fact(symbol: &str, dv: i64, spread: i64, recheck: Option<i64>, history: bool) -> SymbolFacts {
    SymbolFacts {
        symbol: symbol.into(),
        name: None,
        origins: BTreeSet::from([Origin::Base]),
        tradable: Some(true),
        listed: Some(true),
        last_price: Some(Decimal::from(50)),
        prev_dollar_volume: Some(Decimal::from(dv)),
        spread_bp: Some(Decimal::from(spread)),
        recheck_spread_bp: recheck.map(Decimal::from),
        has_history: history,
    }
}

fn recheck_policy() -> DiscoveryPolicy {
    policy(&serde_json::json!({"max_spread_bp": "10", "max_new_per_day": 1}))
}

#[test]
fn a_passing_recheck_lifts_spread_wide_and_a_failing_one_does_not() {
    let out = select(
        &recheck_policy(),
        vec![
            fact("TGHT", 9_000_000, 40, Some(8), true),
            fact("WIDE", 9_000_000, 40, Some(12), true),
            fact("NONE", 9_000_000, 40, None, true),
        ],
    );
    assert_eq!(symbols(&out.watch), ["TGHT"]);
    assert_eq!(
        skipped_json(&out),
        serde_json::json!([
            {"symbol": "NONE", "reason": "SPREAD_WIDE"},
            {"symbol": "WIDE", "reason": "SPREAD_WIDE"}
        ])
    );
}

#[test]
fn a_rechecked_new_symbol_takes_the_cap_slot_first_but_pins_stay_first() {
    // One new-symbol slot: the re-checked one beats a higher dollar volume new symbol.
    let out = select(
        &recheck_policy(),
        vec![
            fact("BIGV", 90_000_000, 5, None, false),
            fact("RECH", 3_000_000, 40, Some(6), false),
        ],
    );
    assert_eq!(symbols(&out.watch), ["RECH"]);
    assert_eq!(
        skipped_json(&out),
        serde_json::json!([{"symbol": "BIGV", "reason": "NEW_SYMBOL_CAP"}])
    );
    // A pin still comes first and takes the slot.
    let p =
        policy(&serde_json::json!({"max_spread_bp": "10", "max_new_per_day": 1, "pins": ["PINN"]}));
    let out = select(
        &p,
        vec![
            fact("PINN", 2_500_000, 5, None, false),
            fact("RECH", 3_000_000, 40, Some(6), false),
        ],
    );
    assert_eq!(symbols(&out.watch), ["PINN"]);
}
