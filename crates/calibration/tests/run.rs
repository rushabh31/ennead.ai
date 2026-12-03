//! Package B: the pure job (design 4.6, 11.4). `assess` is driven with constructed backtests so the
//! statistics are tested independently of the engine (package A); the `calibrate` tests at the end
//! go through `engine::backtest`.
mod run {
    use calibration::run::{assess, calibrate};
    use calibration::stats::stop_floor;
    use calibration::*;
    use chrono::{Duration, NaiveDate, TimeZone, Utc};
    use rust_decimal::Decimal;

    fn manifest(dir: &str) -> strategy::StrategyManifest {
        let p = format!(
            "{}/../../strategies/market/{dir}/manifest.json",
            env!("CARGO_MANIFEST_DIR")
        );
        serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
    }
    fn dd(n: i64) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 1, 1).unwrap() + Duration::days(n)
    }
    fn sessions(n: i64) -> Vec<SessionBars> {
        (0..n)
            .map(|i| SessionBars {
                date: dd(i),
                open_at: Utc.with_ymd_and_hms(2026, 1, 1, 14, 30, 0).unwrap() + Duration::days(i),
                close_at: Utc.with_ymd_and_hms(2026, 1, 1, 21, 0, 0).unwrap() + Duration::days(i),
                bars: vec![],
            })
            .collect()
    }
    static NO_PREV_CLOSES: std::collections::BTreeMap<NaiveDate, Decimal> =
        std::collections::BTreeMap::new();
    /// The statistics are tested on the calib@1 window (30 + 60 sessions): the window length is a
    /// parameter, and these constructed series and the vector were built for it.
    fn window_30_60() -> MethodParams {
        MethodParams {
            selection_sessions: 30,
            evaluation_sessions: 60,
            ..MethodParams::default()
        }
    }
    fn cost() -> CostModel {
        CostModel {
            half_spread_bp: Decimal::from(3),
            slippage_bp: Decimal::TWO,
            stop_slippage_bp: Decimal::from(5),
            fee_per_execution: Decimal::new(10, 2),
            half_spread_source: "default".into(),
            half_spread_samples: 0,
            half_spread_sessions: 0,
            half_spread_percentile: Decimal::ZERO,
        }
    }
    fn trade(day: i64, x: Decimal) -> Trade {
        Trade {
            session: dd(day),
            signal_bar: 10,
            entry_bar: 11,
            exit_bar: 40,
            quantity: 10,
            entry_price: Decimal::from(100),
            gross_usd: x,
            executions: 2,
            net_per_reserved: x,
            exits: vec![],
        }
    }
    /// One trade per session over all `n` sessions, value from `f(day)`.
    fn backtest_of(n: i64, f: impl Fn(i64) -> Decimal) -> Backtest {
        Backtest {
            trades: (0..n).map(|i| trade(i, f(i))).collect(),
            signals: n as u32,
            unfilled: 0,
            unresolved: 0,
            late: 0,
            median_coverage_pct: Decimal::from(95),
            p10_bar_volume: 10_000,
            median_close: Decimal::from(100),
        }
    }
    fn pair<'a>(
        m: &'a strategy::StrategyManifest,
        s: &'a [SessionBars],
        sym: &'a str,
    ) -> PairData<'a> {
        PairData {
            symbol: sym,
            manifest: m,
            sessions: s,
            cost: cost(),
            feed: "iex",
            universe_size: 1,
            news: &[],
            prev_closes: &NO_PREV_CLOSES,
        }
    }
    /// 390 one-minute bars: flat 100.00, a breakout close at bar 10, a winning entry bar 11.
    fn winning_session(i: i64) -> SessionBars {
        let open_at = Utc.with_ymd_and_hms(2026, 1, 1, 14, 30, 0).unwrap() + Duration::days(i);
        let d = Decimal::new;
        let bars = (0..390u32)
            .map(|n| {
                let (o, h, l, c) = match n {
                    0..=9 => (d(10000, 2), d(10000, 2), d(10000, 2), d(10000, 2)),
                    10 => (d(10000, 2), d(10050, 2), d(10000, 2), d(10050, 2)),
                    11 => (d(10040, 2), d(10160, 2), d(10040, 2), d(10160, 2)),
                    _ => (d(10160, 2), d(10160, 2), d(10160, 2), d(10160, 2)),
                };
                market::Bar {
                    bar: n,
                    start: open_at + Duration::minutes(i64::from(n)),
                    open: o,
                    high: h,
                    low: l,
                    close: c,
                    volume: 1_000_000,
                }
            })
            .collect();
        SessionBars {
            date: dd(i),
            open_at,
            close_at: open_at + Duration::minutes(390),
            bars,
        }
    }
    fn cal(n: i64) -> Vec<NaiveDate> {
        (0..n).map(dd).collect()
    }

    /// Alternating 6 and 2 (mean 4): a clearly positive, low-variance rule.
    fn positive(i: i64) -> Decimal {
        if i % 2 == 0 {
            Decimal::from(6)
        } else {
            Decimal::TWO
        }
    }

    #[test]
    fn positive_edge_gets_support() {
        let m = manifest("trend-following");
        let s = sessions(90);
        let p = pair(&m, &s, "SPY");
        let bt = backtest_of(90, positive);
        let b = assess(&p, &window_30_60(), 42, 1, &cal(90), Some(&bt)).unwrap();
        assert!(b.support_reasons.is_empty(), "{:?}", b.support_reasons);
        assert!(b.model_support);
        assert_eq!(b.ev_net, Some(Decimal::from(4)));
        let lb = b.lower_bound.unwrap();
        assert!(lb > Decimal::ZERO && lb <= Decimal::from(4), "{lb}");
        assert_eq!(b.sample_size, 60);
        assert_eq!(b.selection_trades, 30);
        assert_eq!(b.trade_sessions, 60);
        assert_eq!((b.data_from, b.data_to), (dd(0), dd(89)));
        assert_eq!((b.selection_from, b.selection_to), (dd(0), dd(29)));
        assert_eq!((b.evaluation_from, b.evaluation_to), (dd(30), dd(89)));
        assert!(b.capacity_ok);
        assert_eq!(b.method_version, "calib@2");
        assert_eq!(b.valid_until, s[89].close_at + Duration::days(7));
        // es95 is at least the stop floor, rounded up to the cent
        let sf = stop_floor(&m, &cost(), &window_30_60()).unwrap();
        assert!(b.es95.unwrap() >= sf);
        assert!(b.stress_ratio.unwrap() >= Decimal::TWO);
        assert_eq!(b.manifest_digest, m.content_digest);
    }

    #[test]
    fn negative_edge_has_no_support() {
        let m = manifest("trend-following");
        let s = sessions(90);
        let p = pair(&m, &s, "SPY");
        let bt = backtest_of(90, |i| {
            if i % 2 == 0 {
                Decimal::from(-6)
            } else {
                Decimal::from(-2)
            }
        });
        let b = assess(&p, &window_30_60(), 42, 1, &cal(90), Some(&bt)).unwrap();
        assert!(!b.model_support);
        assert!(b.support_reasons.contains(&"selection_failed".to_string()));
        assert!(b.ev_net.unwrap() < Decimal::ZERO);
        assert!(b.lower_bound.unwrap() < b.ev_net.unwrap());
    }

    #[test]
    fn rounding_lower_bound_down_es_up() {
        let m = manifest("trend-following");
        let s = sessions(90);
        let p = pair(&m, &s, "SPY");
        // values that do not land on cents
        let bt = backtest_of(90, |i| Decimal::new(300 + (i % 7) * 13 + i, 3));
        let b = assess(&p, &window_30_60(), 42, 1, &cal(90), Some(&bt)).unwrap();
        let lb = b.lower_bound.unwrap();
        let es = b.es95.unwrap();
        assert!(lb.scale() <= 2 && es.scale() <= 2);
        assert!(b.stress_ratio.unwrap().scale() <= 4);
        // es95 never below the (unrounded) stop floor
        let sf = stop_floor(&m, &cost(), &window_30_60()).unwrap();
        assert!(es >= sf);
        assert_eq!(
            es,
            es.max(
                sf.round_dp_with_strategy(2, rust_decimal::RoundingStrategy::ToPositiveInfinity)
            )
        );
    }

    #[test]
    fn determinism_and_seed_effect() {
        let m = manifest("trend-following");
        let s = sessions(90);
        let p = pair(&m, &s, "SPY");
        let bt = backtest_of(90, |i| {
            Decimal::new(100 + (i * 37) % 900, 2) - Decimal::new(250, 2)
        });
        let params = window_30_60();
        let a = assess(&p, &params, 42, 1, &cal(90), Some(&bt)).unwrap();
        let a2 = assess(&p, &params, 42, 1, &cal(90), Some(&bt)).unwrap();
        assert_eq!(a, a2);
        assert_eq!(a.digest(), a2.digest());
        assert_eq!(a.label(), a2.label());
        let b = assess(&p, &params, 43, 1, &cal(90), Some(&bt)).unwrap();
        assert_ne!(a.digest(), b.digest());
        // only the seed and the bootstrap-dependent lower bound may differ
        assert_eq!(a.ev_net, b.ev_net);
        assert_eq!(a.es95, b.es95);
        assert_eq!(a.stdev, b.stdev);
        assert_eq!(a.stress_ratio, b.stress_ratio);
        assert_eq!(a.sample_size, b.sample_size);
        assert_eq!(a.data_digest, b.data_digest);
        assert_eq!(a.support_reasons, b.support_reasons);
    }

    #[test]
    fn family_size_widens_the_bound_and_is_recorded() {
        let m = manifest("trend-following");
        let s = sessions(90);
        let p = pair(&m, &s, "SPY");
        let bt = backtest_of(90, |i| {
            Decimal::new(100 + (i * 37) % 900, 2) - Decimal::new(250, 2)
        });
        let params = window_30_60();
        let one = assess(&p, &params, 42, 1, &cal(90), Some(&bt)).unwrap();
        let ten = assess(&p, &params, 42, 10, &cal(90), Some(&bt)).unwrap();
        assert_eq!((one.family_size, ten.family_size), (1, 10));
        assert!(ten.lower_bound.unwrap() <= one.lower_bound.unwrap());
        assert_ne!(one.digest(), ten.digest());
    }

    #[test]
    fn family_is_this_jobs_passed_plus_prior_and_never_below_one() {
        use calibration::run::family_size;
        assert_eq!(family_size(0, 0), 1);
        assert_eq!(family_size(3, 0), 3);
        // two jobs of 3 passing pairs each: the second job's m is 6, not 3
        assert_eq!(family_size(3, 3), 6);
        assert_eq!(family_size(0, 7), 7);
        assert_eq!(family_size(u32::MAX, 5), u32::MAX);
    }

    #[test]
    fn calibrate_adds_the_prior_family_to_the_passed_pairs() {
        // Three pairs pass selection on the engine's own winning sessions; a first job already
        // stored three passing lineages, so the second job's family is 6.
        let mut m = manifest("range-breakout");
        m.relative_exit = Some(
            serde_json::from_value(serde_json::json!({
                "protective_stop": {"offset_bp": "-100", "order_type": "stop", "native_required": true},
                "scale_out": {"trigger_offset_bp": "100", "fraction_of_filled": "1"},
                "trailing_exit": {"after_scale_out": true, "trigger_offset_bp": "-50"},
                "review_after_entry_bars": 2,
                "time_stop_after_entry_minutes": 30
            }))
            .unwrap(),
        );
        let s: Vec<SessionBars> = (0..90).map(winning_session).collect();
        let pairs = [
            pair(&m, &s, "AAA"),
            pair(&m, &s, "BBB"),
            pair(&m, &s, "CCC"),
        ];
        let params = window_30_60();
        let first = calibrate(&pairs, &params, 42, 0).unwrap();
        assert!(first.iter().all(|b| b.family_size == 3), "first job m = 3");
        let second = calibrate(&pairs, &params, 42, 3).unwrap();
        assert!(
            second.iter().all(|b| b.family_size == 6),
            "second job m = 6"
        );
    }

    #[test]
    fn a_symbol_missing_its_last_sessions_of_bars_is_stale() {
        let m = manifest("trend-following");
        let bar = market::Bar {
            bar: 0,
            start: Utc.with_ymd_and_hms(2026, 1, 1, 14, 30, 0).unwrap(),
            open: Decimal::from(100),
            high: Decimal::from(100),
            low: Decimal::from(100),
            close: Decimal::from(100),
            volume: 1000,
        };
        let params = window_30_60();
        let mut s = sessions(90);
        for x in s.iter_mut() {
            x.bars = vec![bar.clone()];
        }
        let bt = backtest_of(90, positive);
        let fresh = assess(&pair(&m, &s, "SPY"), &params, 42, 1, &cal(90), Some(&bt)).unwrap();
        assert!(!fresh.support_reasons.contains(&"stale".to_string()));
        // the last five sessions have no bars for this pair: it is five sessions behind the job
        for x in s.iter_mut().skip(85) {
            x.bars = vec![];
        }
        let late = assess(&pair(&m, &s, "SPY"), &params, 42, 1, &cal(90), Some(&bt)).unwrap();
        assert!(
            late.support_reasons.contains(&"stale".to_string()),
            "{:?}",
            late.support_reasons
        );
    }

    #[test]
    fn each_support_reason_fires() {
        let m = manifest("trend-following");
        let params = window_30_60();
        let check = |s: &[SessionBars], bt: &Backtest, cal_days: i64, want: &str| {
            let p = pair(&m, s, "SPY");
            let b = assess(&p, &params, 42, 1, &cal(cal_days), Some(bt)).unwrap();
            assert!(!b.model_support, "{want}");
            assert!(
                b.support_reasons.contains(&want.to_string()),
                "{want}: {:?}",
                b.support_reasons
            );
        };
        let s90 = sessions(90);
        // too_few_trades and too_few_sessions: one trade in every third B session (20 trades, 20 sessions)
        let mut bt = backtest_of(90, positive);
        bt.trades
            .retain(|t| t.session < dd(30) || (t.session - dd(30)).num_days() % 3 == 0);
        check(&s90, &bt, 90, "too_few_trades");
        // too_few_sessions: many trades in few sessions
        let mut bt = backtest_of(90, positive);
        bt.trades
            .retain(|t| t.session < dd(30) || t.session < dd(45));
        let extra: Vec<Trade> = (0..60)
            .map(|k| trade(30 + k % 10, Decimal::from(3)))
            .collect();
        bt.trades.extend(extra);
        check(&s90, &bt, 90, "too_few_sessions");
        // short_span: B trades only in the first 30 B sessions
        let mut bt = backtest_of(90, positive);
        bt.trades.retain(|t| t.session < dd(60));
        let extra: Vec<Trade> = (0..40)
            .map(|k| trade(30 + k % 25, Decimal::from(3)))
            .collect();
        bt.trades.extend(extra);
        check(&s90, &bt, 90, "short_span");
        // stale: B ends 5 sessions before the calendar's end
        let bt = backtest_of(90, positive);
        check(&s90, &bt, 95, "stale");
        // thin_data
        let mut bt = backtest_of(90, positive);
        bt.median_coverage_pct = Decimal::from(79);
        check(&s90, &bt, 90, "thin_data");
        // price_out_of_range, low and high
        let mut bt = backtest_of(90, positive);
        bt.median_close = Decimal::new(99, 2);
        check(&s90, &bt, 90, "price_out_of_range");
        bt.median_close = Decimal::from(2001);
        check(&s90, &bt, 90, "price_out_of_range");
        // selection_failed: A has 9 trades
        let mut bt = backtest_of(90, positive);
        bt.trades
            .retain(|t| t.session >= dd(30) || t.session < dd(9));
        check(&s90, &bt, 90, "selection_failed");
        // fewer than 90 sessions: never supported, and the body still satisfies the stored row's date checks
        let s50 = sessions(50);
        let bt = backtest_of(50, positive);
        check(&s50, &bt, 50, "too_few_sessions");
        let b = assess(&pair(&m, &s50, "SPY"), &params, 42, 1, &cal(50), Some(&bt)).unwrap();
        assert!(
            b.data_from <= b.selection_from
                && b.selection_to < b.evaluation_from
                && b.evaluation_to <= b.data_to
        );
    }

    #[test]
    fn boundary_values_pass() {
        let m = manifest("trend-following");
        let params = window_30_60();
        let s = sessions(90);
        let p = pair(&m, &s, "SPY");
        let mut bt = backtest_of(90, positive);
        bt.median_coverage_pct = Decimal::from(80);
        bt.median_close = Decimal::ONE;
        bt.p10_bar_volume = 1_000_000;
        let b = assess(&p, &params, 42, 1, &cal(93), Some(&bt)).unwrap(); // exactly 3 sessions behind
        assert!(b.support_reasons.is_empty(), "{:?}", b.support_reasons);
        // R / median close = 2000 shares needed; 5% of 40_000 = 2000 passes, of 39_999 fails
        bt.median_close = Decimal::ONE;
        bt.p10_bar_volume = 40_000;
        assert!(
            assess(&p, &params, 42, 1, &cal(90), Some(&bt))
                .unwrap()
                .capacity_ok
        );
        bt.p10_bar_volume = 39_999;
        assert!(
            !assess(&p, &params, 42, 1, &cal(90), Some(&bt))
                .unwrap()
                .capacity_ok
        );
    }

    #[test]
    fn no_relative_exit_means_no_exit_policy() {
        let mut m = manifest("trend-following");
        m.relative_exit = None;
        let s = sessions(90);
        let p = pair(&m, &s, "SPY");
        let b = assess(&p, &window_30_60(), 42, 1, &cal(90), None).unwrap();
        assert!(!b.model_support);
        assert!(b.support_reasons.contains(&"no_exit_policy".to_string()));
        assert_eq!(
            (b.ev_net, b.lower_bound, b.es95, b.stdev, b.stress_ratio),
            (None, None, None, None, None)
        );
        assert!(!b.capacity_ok);
    }

    #[test]
    fn event_continuation_6_has_no_trades_and_no_support() {
        // no signals: a version needing news produces nothing (design 4.1), so it can never be supported.
        let m = manifest("event-continuation-6");
        assert_eq!(m.strategy_version_id, "event-continuation@6");
        let s = sessions(90);
        let p = pair(&m, &s, "SPY");
        let bt = Backtest {
            trades: vec![],
            signals: 0,
            unfilled: 0,
            unresolved: 0,
            late: 0,
            median_coverage_pct: Decimal::from(95),
            p10_bar_volume: 10_000,
            median_close: Decimal::from(100),
        };
        let b = assess(&p, &window_30_60(), 42, 1, &cal(90), Some(&bt)).unwrap();
        assert!(!b.model_support);
        assert_eq!(b.sample_size, 0);
        for r in ["too_few_trades", "too_few_sessions", "selection_failed"] {
            assert!(b.support_reasons.contains(&r.to_string()), "{r}");
        }
        assert_eq!(b.lower_bound, None);
    }

    #[test]
    fn calibrate_rejects_unordered_sessions() {
        let m = manifest("trend-following");
        let mut s = sessions(90);
        s.swap(5, 6);
        let p = pair(&m, &s, "SPY");
        let e = calibrate(&[p], &window_30_60(), 42, 0).unwrap_err();
        assert!(matches!(e, CalibrationError::Unordered));
    }

    #[test]
    fn calibrate_without_exit_policy_never_calls_the_engine() {
        let mut m = manifest("trend-following");
        m.relative_exit = None;
        let s = sessions(90);
        let out = calibrate(
            &[pair(&m, &s, "SPY"), pair(&m, &s, "QQQ")],
            &window_30_60(),
            42,
            0,
        )
        .unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(
            (out[0].symbol.as_str(), out[1].symbol.as_str()),
            ("SPY", "QQQ")
        );
        assert!(out.iter().all(|b| !b.model_support && b.family_size == 1));
        // prior family raises m, and is recorded
        let out = calibrate(&[pair(&m, &s, "SPY")], &window_30_60(), 42, 7).unwrap();
        assert_eq!(out[0].family_size, 7);
    }

    #[test]
    fn calibrate_on_flat_sessions_end_to_end() {
        // goes through engine::backtest (package A): flat, quote-less sessions give no signal at all
        let m = manifest("event-continuation-6");
        let s = sessions(90);
        let out = calibrate(&[pair(&m, &s, "SPY")], &window_30_60(), 42, 0).unwrap();
        assert!(!out[0].model_support);
        assert_eq!(out[0].sample_size, 0);
    }

    #[test]
    fn fewer_than_two_sessions_cannot_form_a_window() {
        let m = manifest("trend-following");
        for n in [0, 1] {
            let s = sessions(n);
            let e = calibrate(&[pair(&m, &s, "SPY")], &window_30_60(), 42, 0);
            assert!(e.is_err() || m.relative_exit.is_some());
            let bt = backtest_of(n, positive);
            assert!(assess(
                &pair(&m, &s, "SPY"),
                &window_30_60(),
                42,
                1,
                &cal(n),
                Some(&bt)
            )
            .is_err());
        }
    }

    #[test]
    fn rounding_through_assess_matches_vector() {
        // constant B series (se = 0, every resample equal), so the stored values are the rounding of known inputs
        let v: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../contracts/test-vectors/calibration.json"
            ))
            .unwrap(),
        )
        .unwrap();
        let r = &v["assess_rounding"];
        let dec = |k: &str| -> Decimal { r[k].as_str().unwrap().parse().unwrap() };
        let m = manifest("trend-following");
        let s = sessions(90);
        let mut p = pair(&m, &s, "SPY");
        p.cost.stop_slippage_bp = dec("stop_slippage_bp");
        let mut bt = backtest_of(90, |i| {
            if i < 30 {
                Decimal::from(10)
            } else {
                dec("b_trade")
            }
        });
        bt.trades[0].net_per_reserved = dec("a_loss");
        let b = assess(&p, &window_30_60(), 42, 1, &cal(90), Some(&bt)).unwrap();
        assert_eq!(
            stop_floor(&m, &p.cost, &window_30_60()).unwrap(),
            dec("stop_floor")
        );
        assert_eq!(b.ev_net, Some(dec("ev_net")));
        assert_eq!(b.lower_bound, Some(dec("lower_bound")));
        assert_eq!(b.es95, Some(dec("es95")));
        assert_eq!(b.stress_ratio, Some(dec("stress_ratio")));
    }
}
