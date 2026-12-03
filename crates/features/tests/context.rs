//! Finding-edge 4.3: `features::context::add_context` against `contracts/test-vectors/context-features.json`.
//! Expected values come from the vector; nothing is re-derived here.
use chrono::{DateTime, Duration, Utc};
use features::context::{add_context, DayContext, NewsStamp, CONTEXT_FEATURES};
use features::FeatureSet;
use rust_decimal::Decimal;
use serde_json::Value;

fn vector() -> Value {
    serde_json::from_str(include_str!(
        "../../../contracts/test-vectors/context-features.json"
    ))
    .unwrap()
}

fn time(v: &Value) -> DateTime<Utc> {
    v.as_str().unwrap().parse().unwrap()
}

fn dec(v: &Value) -> Decimal {
    v.as_str().unwrap().parse().unwrap()
}

fn bars(case: &Value) -> Vec<market::Bar> {
    let open_at: DateTime<Utc> = "2026-11-20T14:30:00Z".parse().unwrap();
    let mut out = Vec::new();
    for run in case["bars"].as_array().unwrap() {
        let close = dec(&run[2]);
        for bar in run[0].as_u64().unwrap()..=run[1].as_u64().unwrap() {
            out.push(market::Bar {
                bar: bar as u32,
                start: open_at + Duration::minutes(bar as i64),
                open: close,
                high: close,
                low: close,
                close,
                volume: run[3].as_i64().unwrap(),
            });
        }
    }
    out
}

fn news(case: &Value) -> Vec<NewsStamp> {
    serde_json::from_value(case["news"].clone()).unwrap()
}

fn empty_set(window_end: DateTime<Utc>) -> FeatureSet {
    FeatureSet {
        snapshot_id: "s".into(),
        instrument_id: "i".into(),
        window_end,
        lookback_bars: 0,
        warmup_ok: true,
        quality_flags: Vec::new(),
        values: Vec::new(),
    }
}

fn run(case: &Value) -> FeatureSet {
    let window_end = time(&case["window_end"]);
    let stamps = news(case);
    let ctx = DayContext {
        prev_close: case["prev_close"].as_str().map(|s| s.parse().unwrap()),
        news: &stamps,
    };
    let mut set = empty_set(window_end);
    add_context(&mut set, &bars(case), &ctx, window_end);
    set
}

#[test]
fn add_context_matches_every_vector_case() {
    let v = vector();
    for case in v["add_context"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let set = run(case);
        let expected = case["expected"].as_object().unwrap();
        // Exactly the expected features, in the frozen order.
        let want: Vec<&str> = CONTEXT_FEATURES
            .iter()
            .copied()
            .filter(|n| expected.contains_key(*n))
            .collect();
        let got: Vec<&str> = set.values.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(got, want, "{name}");
        for f in &set.values {
            assert_eq!(f.value, dec(&expected[&f.name]), "{name}: {}", f.name);
            assert_eq!(f.computation_id, format!("features:i:{}", f.name), "{name}");
            let unit = match f.name.as_str() {
                "prev_close" => "USD",
                "open_return_bp" | "news_reaction_bp" => "bp",
                "news_age_min" => "min",
                "news_cluster_size" => "count",
                "relative_volume" => "ratio",
                other => panic!("{name}: unexpected feature {other}"),
            };
            assert_eq!(f.unit, unit, "{name}: {}", f.name);
        }
    }
}

#[test]
fn appends_after_existing_values_and_keeps_them() {
    let v = vector();
    let case = &v["add_context"][0];
    let window_end = time(&case["window_end"]);
    let mut set = empty_set(window_end);
    set.values.push(features::FeatureValue {
        computation_id: "features:i:atr".into(),
        name: "atr".into(),
        value: Decimal::ONE,
        unit: "USD".into(),
    });
    let ctx = DayContext {
        prev_close: Some(dec(&case["prev_close"])),
        news: &[],
    };
    add_context(&mut set, &bars(case), &ctx, window_end);
    assert_eq!(set.values[0].name, "atr");
    assert_eq!(set.values.len(), 3);
}

#[test]
fn a_story_is_invisible_until_usable_at_and_backfill_replays_identically() {
    // A story published during bar 10 (14:40:30) is usable at 14:43 (published + 120 s, rounded up).
    let published: DateTime<Utc> = "2026-11-20T14:40:30Z".parse().unwrap();
    let usable = features::context::usable_at(published, features::context::NEWS_USABLE_DELAY_SECS);
    assert_eq!(
        usable,
        "2026-11-20T14:43:00Z".parse::<DateTime<Utc>>().unwrap()
    );
    let v = vector();
    let case = &v["add_context"][4]; // story_features bars
    let stamps = vec![NewsStamp {
        usable_at: usable,
        venue_id: "n-1".into(),
        cluster_size: 1,
    }];
    let bars = bars(case);
    let at = |end: &str| {
        let end: DateTime<Utc> = end.parse().unwrap();
        let mut set = empty_set(end);
        add_context(
            &mut set,
            &bars,
            &DayContext {
                prev_close: None,
                news: &stamps,
            },
            end,
        );
        set
    };
    assert!(at("2026-11-20T14:42:59Z").values.is_empty());
    let seen = at("2026-11-20T14:43:00Z");
    assert!(seen.values.iter().any(|f| f.name == "news_age_min"));
    // `NewsStamp` carries no received_at: a backfilled row is the same stamp, so two runs agree.
    assert_eq!(seen, at("2026-11-20T14:43:00Z"));
}
