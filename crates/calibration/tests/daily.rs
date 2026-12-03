//! The daily engine (`calib-d@1`, finding-edge 5.3, slice SW1). Zero costs so every price is read
//! off the bars; backtest expectations come from `contracts/test-vectors/daily-signals.json`.
use calibration::daily::{self, DailyPair};
use calibration::{CostModel, MethodParams};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use domain::live::RunSource;
use market::Bar;
use rust_decimal::Decimal;
use std::path::PathBuf;
use strategy::StrategyManifest;

fn manifest() -> StrategyManifest {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../strategies");
    let mut m = strategy::load_manifests_for(&root, RunSource::Market)
        .unwrap()
        .into_iter()
        .find(|m| m.strategy_version_id == "daily-reversal@1")
        .unwrap();
    m.parameters.get_mut("trend_sessions").unwrap().value = Decimal::from(24);
    m.warmup_bars = 24;
    m
}

fn zero_cost() -> CostModel {
    CostModel {
        half_spread_bp: Decimal::ZERO,
        slippage_bp: Decimal::ZERO,
        stop_slippage_bp: Decimal::ZERO,
        fee_per_execution: Decimal::ZERO,
        half_spread_source: "default".into(),
        half_spread_samples: 0,
        half_spread_sessions: 0,
        half_spread_percentile: Decimal::ZERO,
    }
}

fn t0() -> DateTime<Utc> {
    "2026-01-05T14:30:00Z".parse().unwrap()
}

fn bar(i: usize, open: i64, low: i64, close: i64) -> Bar {
    Bar {
        bar: i as u32,
        start: t0() + Duration::days(i as i64),
        open: Decimal::from(open),
        high: Decimal::from(open.max(close)),
        low: Decimal::from(low),
        close: Decimal::from(close),
        volume: 1_000_000,
    }
}

/// Days 0..=23: 100..=120 then 117, 114, 111, which signals at the close of day 23 (see the
/// strategy test: RSI(2) 4.55 < 10, SMA(24) 110.5 < 111). Then flat days at 112 up to `n` days.
/// RSI(2) after day 24 (+1) is 30 and flat days keep it there, so nothing signals again.
fn days(n: usize) -> Vec<Bar> {
    let mut closes: Vec<i64> = (100..=120).collect();
    closes.extend([117, 114, 111]);
    let mut v: Vec<Bar> = closes
        .iter()
        .enumerate()
        .map(|(i, c)| bar(i, *c, *c, *c))
        .collect();
    for i in 24..n {
        v.push(bar(i, 112, 112, 112));
    }
    v
}

fn pair<'a>(m: &'a StrategyManifest, days: &'a [Bar]) -> DailyPair<'a> {
    DailyPair {
        symbol: "SPY",
        manifest: m,
        days,
        peers: &[],
        cost: zero_cost(),
        feed: "iex",
        universe_size: 1,
    }
}

/// `contracts/test-vectors/daily-signals.json` `engine` cases (golden values, not re-derived).
#[test]
fn engine_vectors() {
    let raw = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../contracts/test-vectors/daily-signals.json"),
    )
    .unwrap();
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let dec = |v: &serde_json::Value| v.as_str().unwrap().parse::<Decimal>().unwrap();
    for case in v["engine"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let mut m = manifest();
        for k in case["remove"].as_array().into_iter().flatten() {
            m.parameters.remove(k.as_str().unwrap());
        }
        let mut d = days(case["days"].as_u64().unwrap() as usize);
        for s in case["set"].as_array().into_iter().flatten() {
            let n = |j: usize| s[j].as_i64().unwrap();
            let i = n(0) as usize;
            d[i] = bar(i, n(1), n(2), n(3));
        }
        let bt = daily::backtest(&pair(&m, &d), &MethodParams::default()).unwrap();
        let e = &case["expected"];
        let count = |k: &str| e[k].as_u64().unwrap() as u32;
        assert_eq!(
            (bt.signals, bt.unfilled, bt.unresolved),
            (count("signals"), count("unfilled"), count("unresolved")),
            "{name}"
        );
        let want = e["trades"].as_array().unwrap();
        assert_eq!(bt.trades.len(), want.len(), "{name}");
        for (t, w) in bt.trades.iter().zip(want) {
            let bar_of = |k: &str| w[k].as_u64().unwrap() as u32;
            assert_eq!(
                (t.signal_bar, t.entry_bar, t.exit_bar),
                (
                    bar_of("signal_bar"),
                    bar_of("entry_bar"),
                    bar_of("exit_bar")
                ),
                "{name}"
            );
            assert_eq!(t.exits.len(), 1, "{name}");
            assert_eq!(t.exits[0].rule, w["rule"].as_str().unwrap(), "{name}");
            assert_eq!(t.entry_price, dec(&w["entry_price"]), "{name}");
            assert_eq!(t.exits[0].price, dec(&w["exit_price"]), "{name}");
            assert_eq!(t.gross_usd, dec(&w["gross_usd"]), "{name}");
            assert_eq!(
                t.session.to_string(),
                w["session"].as_str().unwrap(),
                "{name}"
            );
            // Zero fees: the net is the gross scaled to the reserved capital.
            assert_eq!(
                t.net_per_reserved,
                t.gross_usd * Decimal::from(2000) / (Decimal::from(t.quantity) * t.entry_price),
                "{name}"
            );
        }
    }
}

#[test]
fn the_job_is_weekly_deterministic_and_never_calib2() {
    let m = manifest();
    let d = days(60);
    let calendar: Vec<NaiveDate> = d.iter().map(|b| b.start.date_naive()).collect();
    let p = [pair(&m, &d)];
    let a = daily::calibrate(&p, &MethodParams::default(), 42, 0, &calendar).unwrap();
    let b = daily::calibrate(&p, &MethodParams::default(), 42, 0, &calendar).unwrap();
    assert_eq!(a[0].digest(), b[0].digest());
    assert_eq!(a[0].method_version, daily::METHOD_VERSION);
    assert_ne!(a[0].method_version, calibration::METHOD_VERSION);
    // 60 days from Monday 2026-01-05 span 9 ISO weeks, each dated by its Monday.
    assert_eq!(a[0].data_from, NaiveDate::from_ymd_opt(2026, 1, 5).unwrap());
    assert_eq!(a[0].data_to, NaiveDate::from_ymd_opt(2026, 3, 2).unwrap());
    assert!(!a[0].model_support);
    for r in ["too_few_trades", "too_few_sessions"] {
        assert!(a[0].support_reasons.iter().any(|s| s == r), "{r}");
    }
    // Weekly coverage: every calendar day has a bar.
    assert!(!a[0].support_reasons.iter().any(|s| s == "thin_data"));
}

#[test]
fn a_symbol_missing_weeks_is_thin() {
    let m = manifest();
    let d = days(60);
    let calendar: Vec<NaiveDate> = d.iter().map(|b| b.start.date_naive()).collect();
    // Keep days 0..=27 only: 4 full weeks of 9 have bars, so the median week has none.
    let short = &d[..28];
    let a = daily::calibrate(
        &[pair(&m, short)],
        &MethodParams::default(),
        42,
        0,
        &calendar,
    )
    .unwrap();
    assert!(a[0].support_reasons.iter().any(|s| s == "thin_data"));
    assert!(a[0].support_reasons.iter().any(|s| s == "stale"));
}
