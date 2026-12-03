//! Package B: statistics (design 4.6). Golden values come from contracts/test-vectors/calibration.json.
mod stats {
    use calibration::stats::*;
    use calibration::{CostModel, MethodParams};
    use chrono::NaiveDate;
    use rust_decimal::{Decimal, MathematicalOps, RoundingStrategy};
    use serde_json::Value;
    use std::str::FromStr;

    fn vector() -> Value {
        let p = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../contracts/test-vectors/calibration.json"
        );
        serde_json::from_str(&std::fs::read_to_string(p).expect("vector file"))
            .expect("vector json")
    }
    fn dec(v: &Value) -> Decimal {
        Decimal::from_str(v.as_str().expect("string")).expect("decimal")
    }
    fn day(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }
    fn d(n: i64) -> NaiveDate {
        day("2026-01-01") + chrono::Duration::days(n)
    }
    pub fn manifest(dir: &str) -> strategy::StrategyManifest {
        let p = format!(
            "{}/../../strategies/market/{dir}/manifest.json",
            env!("CARGO_MANIFEST_DIR")
        );
        serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
    }

    #[test]
    fn split_takes_the_last_one_hundred_eighty_sessions() {
        // calib@2 (finding-edge 5.1, Q6): 60 selection + 120 evaluation sessions.
        let p = MethodParams::default();
        let all: Vec<NaiveDate> = (0..200).map(d).collect();
        let s = split(&all, &p).unwrap();
        assert_eq!(s.selection.len(), 60);
        assert_eq!(s.evaluation.len(), 120);
        assert_eq!(s.selection[0], d(20));
        assert_eq!(*s.evaluation.last().unwrap(), d(199));
        assert_eq!(
            s.selection.last().unwrap().succ_opt().unwrap(),
            s.evaluation[0]
        );
        assert!(split(&all[..179], &p).is_none());
        assert!(split(&all[..180], &p).is_some());
        let mut bad = all.clone();
        bad.swap(3, 4);
        assert!(split(&bad, &p).is_none());
    }

    #[test]
    fn cluster_mean_matches_vector() {
        let v = vector();
        let c = &v["cluster_mean"];
        let x: Vec<(NaiveDate, Decimal)> = c["series"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (day(r[0].as_str().unwrap()), dec(&r[1])))
            .collect();
        let m = cluster_mean(&x).unwrap();
        assert_eq!(m.mean, dec(&c["mean"]));
        assert_eq!(m.trades, c["trades"].as_u64().unwrap() as u32);
        assert_eq!(m.sessions, c["sessions"].as_u64().unwrap() as u32);
        assert!(
            (m.se - dec(&c["se"])).abs() <= dec(&c["se_tolerance"]),
            "se {}",
            m.se
        );
        // input order does not matter
        let mut rev = x.clone();
        rev.reverse();
        assert_eq!(cluster_mean(&rev).unwrap(), m);
    }

    #[test]
    fn cluster_mean_needs_two_sessions() {
        assert!(cluster_mean(&[]).is_none());
        let one = vec![(d(0), Decimal::ONE), (d(0), Decimal::TWO)];
        assert!(cluster_mean(&one).is_none());
    }

    #[test]
    fn bonferroni_z_matches_vector() {
        let v = vector();
        let z = &v["bonferroni_z"];
        let alpha = dec(&z["alpha"]);
        let tol = dec(&z["tolerance"]);
        for c in z["cases"].as_array().unwrap() {
            let got = bonferroni_z(alpha, c["family_size"].as_u64().unwrap() as u32).unwrap();
            assert!(
                (got - dec(&c["z"])).abs() <= tol,
                "m={} got {got}",
                c["family_size"]
            );
        }
        assert!(bonferroni_z(alpha, 0).is_none());
        assert!(bonferroni_z(Decimal::ZERO, 1).is_none());
    }

    #[test]
    fn pair_seed_matches_vector() {
        let v = vector();
        for c in v["pair_seed"]["cases"].as_array().unwrap() {
            let got = pair_seed(
                c["seed"].as_u64().unwrap(),
                c["symbol"].as_str().unwrap(),
                c["strategy_version_id"].as_str().unwrap(),
            );
            assert_eq!(got, c["pair_seed"].as_u64().unwrap());
        }
    }

    #[test]
    fn stop_floor_matches_vector() {
        let v = vector();
        let s = &v["stop_floor"];
        let m = manifest("trend-following");
        let cost = CostModel {
            half_spread_bp: dec(&s["cost"]["half_spread_bp"]),
            slippage_bp: Decimal::TWO,
            stop_slippage_bp: dec(&s["cost"]["stop_slippage_bp"]),
            fee_per_execution: dec(&s["cost"]["fee_per_execution"]),
            half_spread_source: "default".into(),
            half_spread_samples: 0,
            half_spread_sessions: 0,
            half_spread_percentile: Decimal::ZERO,
        };
        assert_eq!(
            stop_floor(&m, &cost, &MethodParams::default()).unwrap(),
            dec(&s["value"])
        );
        let mut none = m.clone();
        none.relative_exit = None;
        assert!(stop_floor(&none, &cost, &MethodParams::default()).is_none());
    }

    #[test]
    fn rounding_matches_vector() {
        let v = vector();
        for c in v["rounding"]["cases"].as_array().unwrap() {
            let input = dec(&c["input"]);
            let expected = dec(&c["expected"]);
            let (dp, how) = match c["field"].as_str().unwrap() {
                "ev_net" => (2, RoundingStrategy::MidpointNearestEven),
                "lower_bound" => (2, RoundingStrategy::ToNegativeInfinity),
                "es95" => (2, RoundingStrategy::ToPositiveInfinity),
                "stress_ratio" => (4, RoundingStrategy::ToPositiveInfinity),
                f => panic!("{f}"),
            };
            assert_eq!(input.round_dp_with_strategy(dp, how), expected, "{c}");
        }
    }

    fn series(per_session: &[&[i64]]) -> Vec<(NaiveDate, Decimal)> {
        let mut out = Vec::new();
        for (i, s) in per_session.iter().enumerate() {
            for v in *s {
                out.push((d(i as i64), Decimal::from(*v)));
            }
        }
        out
    }

    #[test]
    fn bootstrap_constant_series_returns_the_constant() {
        let v = vector();
        let x = series(&[&[2], &[2, 2], &[2], &[2], &[2, 2]]);
        let got = bootstrap_lcb(&x, dec(&v["bootstrap"]["alpha"]), 400, 1).unwrap();
        assert_eq!(got, dec(&v["bootstrap"]["constant_series_lcb"]));
    }

    #[test]
    fn bootstrap_is_deterministic_and_seed_sensitive() {
        let x = series(&[
            &[3, -1],
            &[2],
            &[-4, 1],
            &[5],
            &[0, 2],
            &[-2],
            &[4],
            &[1, 1],
            &[-3],
            &[2],
        ]);
        let a = Decimal::new(10, 2);
        let r1 = bootstrap_lcb(&x, a, 500, 99).unwrap();
        assert_eq!(r1, bootstrap_lcb(&x, a, 500, 99).unwrap());
        let others: Vec<Decimal> = (100..110)
            .map(|s| bootstrap_lcb(&x, a, 500, s).unwrap())
            .collect();
        assert!(
            others.iter().any(|o| *o != r1),
            "ten other seeds all gave {r1}"
        );
        // below the mean: the 10% quantile of a distribution centred on it
        let mean = cluster_mean(&x).unwrap().mean;
        assert!(r1 < mean);
        assert!(bootstrap_lcb(&x[..1], a, 500, 1).is_none());
        assert!(bootstrap_lcb(&x, a, 0, 1).is_none());
    }

    #[test]
    fn data_digest_binds_feed_bars_news_and_prior_closes() {
        use calibration::{NewsStamp, SessionBars};
        use chrono::{TimeZone, Utc};
        use std::collections::BTreeMap;
        let s = |bars| SessionBars {
            date: d(0),
            open_at: Utc.with_ymd_and_hms(2026, 1, 1, 14, 30, 0).unwrap(),
            close_at: Utc.with_ymd_and_hms(2026, 1, 1, 21, 0, 0).unwrap(),
            bars,
        };
        let none = BTreeMap::new();
        let a = data_digest("iex", &[s(vec![])], &[], &none);
        assert_eq!(a, data_digest("iex", &[s(vec![])], &[], &none));
        assert_ne!(a, data_digest("sip", &[s(vec![])], &[], &none));
        assert!(a.starts_with("sha256:"));
        // spec 4.1: news and prior closes are part of the data identity
        let stamp = |size| NewsStamp {
            usable_at: Utc.with_ymd_and_hms(2026, 1, 1, 15, 0, 0).unwrap(),
            venue_id: "n1".into(),
            cluster_size: size,
        };
        let with_news = data_digest("iex", &[s(vec![])], &[stamp(1)], &none);
        assert_ne!(a, with_news);
        assert_ne!(
            with_news,
            data_digest("iex", &[s(vec![])], &[stamp(2)], &none)
        );
        let closes = BTreeMap::from([(d(0), Decimal::from(100))]);
        let with_close = data_digest("iex", &[s(vec![])], &[], &closes);
        assert_ne!(a, with_close);
        let other = BTreeMap::from([(d(0), Decimal::from(101))]);
        assert_ne!(with_close, data_digest("iex", &[s(vec![])], &[], &other));
    }

    // ---- false-positive rate -------------------------------------------------------------------

    /// Uniform in (0,1) from a SplitMix64 stream, 53 bits, no floating point.
    struct Rng(sim::SplitMix64);
    impl Rng {
        fn unif(&mut self) -> Decimal {
            let u = self.0.next_u64() >> 11;
            Decimal::from(u) / Decimal::from(1u64 << 53)
        }
        /// Irwin-Hall approximation of a standard normal (sum of 12 uniforms less 6).
        fn normal(&mut self) -> Decimal {
            let mut s = Decimal::ZERO;
            for _ in 0..12 {
                s += self.unif();
            }
            s - Decimal::from(6)
        }
        /// Student t with 4 degrees of freedom, unit variance (t4 has variance 2).
        fn t4_unit(&mut self) -> Decimal {
            let z = self.normal();
            let mut chi = Decimal::ZERO;
            for _ in 0..4 {
                let n = self.normal();
                chi += n * n;
            }
            // t = z / sqrt(chi/4); sd of t4 = sqrt(2)
            let t = z
                / (chi / Decimal::from(4))
                    .sqrt()
                    .unwrap()
                    .max(Decimal::new(1, 3));
            t / Decimal::TWO.sqrt().unwrap()
        }
    }

    /// A zero-mean series: 60 sessions, 1 to 4 trades each, within-session correlation 0.5, t4 tails,
    /// scaled to a stop-sized unit (20 USD per R).
    fn null_series(rng: &mut Rng) -> Vec<(NaiveDate, Decimal)> {
        let scale = Decimal::from(20);
        let half = Decimal::new(5, 1).sqrt().unwrap();
        let mut out = Vec::new();
        for s in 0..60 {
            let n = 1 + (rng.0.next_u64() % 4) as usize;
            let common = rng.t4_unit();
            for _ in 0..n {
                let e = rng.t4_unit();
                out.push((d(s), (common * half + e * half) * scale));
            }
        }
        out
    }

    #[test]
    fn false_positive_rate_is_controlled() {
        let alpha = Decimal::new(10, 2);
        let mut rng = Rng(sim::SplitMix64::new(20_261_201));
        let (mut pos1, mut pos10) = (0u32, 0u32);
        let runs = 1000u32;
        let z1 = bonferroni_z(alpha, 1).unwrap();
        let z10 = bonferroni_z(alpha, 10).unwrap();
        for i in 0..runs {
            let x = null_series(&mut rng);
            let cm = cluster_mean(&x).unwrap();
            // fewer resamples than production (4000) to keep the test fast; the 10% quantile is still k = 10%
            let boot = bootstrap_lcb(&x, alpha, 400, u64::from(i)).unwrap();
            if (cm.mean - z1 * cm.se).min(boot) > Decimal::ZERO {
                pos1 += 1;
            }
            if (cm.mean - z10 * cm.se).min(boot) > Decimal::ZERO {
                pos10 += 1;
            }
        }
        assert!(pos1 * 100 <= 13 * runs, "m=1 false positives {pos1}/{runs}");
        // the bootstrap term is unadjusted (4000 draws cannot resolve alpha/m), so with m=10 the
        // normal term does the work; the bound is the design's
        // min(normal, boot) is positive only when the normal term is, so its rate is at most the
        // normal term's (the design's 3% bound for m = 10; see the Bonferroni-alone test below)
        assert!(
            pos10 * 100 <= 3 * runs,
            "m=10 false positives (min of both) {pos10}/{runs}"
        );
    }

    #[test]
    fn false_positive_rate_with_bonferroni_alone_at_m10() {
        let alpha = Decimal::new(10, 2);
        let mut rng = Rng(sim::SplitMix64::new(77));
        let z10 = bonferroni_z(alpha, 10).unwrap();
        let mut pos = 0u32;
        for _ in 0..1000 {
            let cm = cluster_mean(&null_series(&mut rng)).unwrap();
            if cm.mean - z10 * cm.se > Decimal::ZERO {
                pos += 1;
            }
        }
        assert!(
            pos * 100 <= 3 * 1000,
            "m=10 normal-term false positives {pos}/1000"
        );
    }
}
