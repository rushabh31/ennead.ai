//! Slice A: the measured cost rule (finding-edge design 3.2, 3.3). Golden values come from
//! contracts/test-vectors/cost-model.json; they are asserted, never re-derived here.
mod cost {
    use calibration::cost::{cost_model, discovery_spread_bp, SampleSource, SpreadSample};
    use chrono::NaiveDate;
    use rust_decimal::Decimal;
    use serde_json::Value;
    use std::str::FromStr;

    fn vector() -> Value {
        let p = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../contracts/test-vectors/cost-model.json"
        );
        serde_json::from_str(&std::fs::read_to_string(p).expect("vector file"))
            .expect("vector json")
    }
    fn dec(v: &Value) -> Decimal {
        Decimal::from_str(v.as_str().expect("string")).expect("decimal")
    }
    fn samples(v: &Value) -> Vec<SpreadSample> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|s| SpreadSample {
                session: NaiveDate::parse_from_str(s[0].as_str().unwrap(), "%Y-%m-%d").unwrap(),
                instant_min: s[1].as_u64().unwrap() as u16,
                half_spread_bp: dec(&s[2]),
                source: serde_json::from_value::<SampleSource>(s[3].clone()).unwrap(),
            })
            .collect()
    }

    #[test]
    fn cost_model_matches_the_vector() {
        let v = vector();
        let cases = v["cost_model"].as_array().unwrap();
        assert!(!cases.is_empty());
        for c in cases {
            let name = c["name"].as_str().unwrap();
            let m = cost_model(
                &samples(&c["samples"]),
                dec(&c["median_close"]),
                dec(&c["fee_per_execution"]),
            );
            let e = &c["expected"];
            assert_eq!(m.half_spread_bp, dec(&e["half_spread_bp"]), "{name}");
            assert_eq!(m.slippage_bp, dec(&e["slippage_bp"]), "{name}");
            assert_eq!(m.stop_slippage_bp, dec(&e["stop_slippage_bp"]), "{name}");
            assert_eq!(m.fee_per_execution, dec(&e["fee_per_execution"]), "{name}");
            assert_eq!(
                m.half_spread_source,
                e["half_spread_source"].as_str().unwrap(),
                "{name}"
            );
            assert_eq!(
                u64::from(m.half_spread_samples),
                e["half_spread_samples"].as_u64().unwrap(),
                "{name}"
            );
            assert_eq!(
                u64::from(m.half_spread_sessions),
                e["half_spread_sessions"].as_u64().unwrap(),
                "{name}"
            );
            assert_eq!(
                m.half_spread_percentile,
                dec(&e["half_spread_percentile"]),
                "{name}"
            );
        }
    }

    #[test]
    fn discovery_spread_matches_the_vector() {
        let v = vector();
        let cases = v["discovery_spread"].as_array().unwrap();
        assert!(!cases.is_empty());
        for c in cases {
            let name = c["name"].as_str().unwrap();
            let got = discovery_spread_bp(&samples(&c["samples"]));
            let want = match &c["expected_spread_bp"] {
                Value::Null => None,
                x => Some(dec(x)),
            };
            assert_eq!(got, want, "{name}");
        }
    }

    #[test]
    fn a_zero_close_does_not_panic() {
        let s: Vec<SpreadSample> = (0..60)
            .map(|i| SpreadSample {
                session: NaiveDate::from_ymd_opt(2026, 6, 1).unwrap()
                    + chrono::Duration::days(i / 5),
                instant_min: 575,
                half_spread_bp: Decimal::ONE,
                source: SampleSource::HistoryIex,
            })
            .collect();
        let m = cost_model(&s, Decimal::ZERO, Decimal::ONE);
        assert_eq!(m.half_spread_bp, Decimal::ONE);
    }

    #[test]
    fn measured_slippage_only_raises_and_needs_fifty_fills() {
        use calibration::cost::{with_measured_slippage, MeasuredSlippage};
        let base = cost_model(&[], Decimal::from(100), Decimal::ONE);
        let m = |fills: u32, mean: i64| {
            Some(MeasuredSlippage {
                fills,
                mean_bp: Decimal::from(mean),
            })
        };
        // Under 50 fills: no change.
        let r = with_measured_slippage(base.clone(), m(49, 9), None, m(49, 9));
        assert_eq!(
            (r.slippage_bp, r.stop_slippage_bp),
            (Decimal::TWO, Decimal::from(5))
        );
        // Lower than the constants: never lowers.
        let r = with_measured_slippage(base.clone(), m(50, -4), m(80, 1), m(50, 3));
        assert_eq!(
            (r.slippage_bp, r.stop_slippage_bp),
            (Decimal::TWO, Decimal::from(5))
        );
        // Higher: raises; entries and market exits share slippage_bp, so the larger mean wins.
        let r = with_measured_slippage(base.clone(), m(50, 3), m(60, 4), m(50, 7));
        assert_eq!(
            (r.slippage_bp, r.stop_slippage_bp),
            (Decimal::from(4), Decimal::from(7))
        );
        // Nothing else moves.
        assert_eq!(r.half_spread_bp, base.half_spread_bp);
        assert_eq!(r.fee_per_execution, base.fee_per_execution);
    }
}

// 2026-12-04 intraday spread re-check: the last hour's samples, one session is enough.
#[test]
fn the_recheck_spread_is_twice_the_median_of_at_least_nine_samples() {
    use calibration::cost::recheck_spread_bp;
    let d = |v: i64| rust_decimal::Decimal::from(v);
    let eight: Vec<_> = (1..=8).map(d).collect();
    assert_eq!(recheck_spread_bp(&eight), None, "fewer than 9 fails closed");
    let nine: Vec<_> = [9, 1, 8, 2, 7, 3, 6, 4, 5].into_iter().map(d).collect();
    assert_eq!(recheck_spread_bp(&nine), Some(d(10)), "2 x median 5");
    let ten: Vec<_> = (1..=10).map(d).collect();
    assert_eq!(
        recheck_spread_bp(&ten),
        Some(d(11)),
        "even count: 2 x (5 + 6) / 2"
    );
}
