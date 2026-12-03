//! Pooled calibration (D-P, `calib-pd@1`) of gap-drift@1 on synthetic daily bars. Zero costs.
use calibration::pool::{self, Pool};
use calibration::{CalibrationBody, CostModel, MethodParams};
use chrono::{DateTime, Datelike, Duration, NaiveDate, Utc, Weekday};
use domain::live::RunSource;
use market::Bar;
use rust_decimal::Decimal;
use std::path::PathBuf;
use strategy::StrategyManifest;

fn manifest() -> StrategyManifest {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../strategies");
    strategy::load_manifests_for(&root, RunSource::Market)
        .unwrap()
        .into_iter()
        .find(|m| m.strategy_version_id == "gap-drift@1")
        .unwrap()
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

/// A short window so a pool passes selection on a few months of bars.
fn params() -> MethodParams {
    MethodParams {
        selection_sessions: 4,
        evaluation_sessions: 8,
        min_selection_trades: 1,
        recent_sessions: 4,
        min_recent_trades: 1,
        bootstrap_resamples: 200,
        ..MethodParams::default()
    }
}

/// Weekdays from Monday 2026-01-05.
fn calendar(n: usize) -> Vec<NaiveDate> {
    let mut d = NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
    let mut v = Vec::new();
    while v.len() < n {
        if !matches!(d.weekday(), Weekday::Sat | Weekday::Sun) {
            v.push(d);
        }
        d += Duration::days(1);
    }
    v
}

fn at(d: NaiveDate) -> DateTime<Utc> {
    d.and_hms_opt(14, 30, 0).unwrap().and_utc()
}

/// A 15-day cycle shifted by `shift` days: 8 quiet days at 100, a held gap on 3x volume (103 to
/// 104), five days at 106 (entry at the 104 open), the exit day.
fn member(dates: &[NaiveDate], shift: usize) -> Vec<Bar> {
    dates
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let (o, h, l, c, v) = match (i + shift) % 15 {
                8 => (103, 105, 102, 104, 3000),
                9 => (104, 106, 104, 106, 1000),
                10..=14 => (106, 106, 106, 106, 1000),
                _ => (100, 101, 99, 100, 1000),
            };
            Bar {
                bar: i as u32,
                start: at(*d),
                open: Decimal::from(o),
                high: Decimal::from(h),
                low: Decimal::from(l),
                close: Decimal::from(c),
                volume: v,
            }
        })
        .collect()
}

fn run(members: &[(&str, &[Bar])], prior: u32, dates: &[NaiveDate]) -> CalibrationBody {
    let m = manifest();
    let pools = [Pool {
        manifest: &m,
        members,
        cost: zero_cost(),
        feed: "iex",
        universe_size: 2,
    }];
    pool::calibrate(&pools, &params(), 42, prior, dates)
        .unwrap()
        .remove(0)
}

#[test]
fn same_inputs_same_digest_and_the_group_is_in_it() {
    let dates = calendar(90);
    let (a, b) = (member(&dates, 0), member(&dates, 7));
    let one = run(&[("AAA", &a), ("BBB", &b)], 0, &dates);
    let two = run(&[("AAA", &a), ("BBB", &b)], 0, &dates);
    assert_eq!(one, two);
    assert_eq!(one.digest(), two.digest());
    assert_eq!(one.symbol, "AAA+BBB");
    assert_eq!(one.method_version, pool::METHOD_VERSION);
    assert!(one.sample_size > 0, "the pool trades");
    // same bars under another member name: another group, another digest
    let other = run(&[("AAA", &a), ("CCC", &b)], 0, &dates);
    assert_eq!(other.sample_size, one.sample_size);
    assert_ne!(other.digest(), one.digest());
}

#[test]
fn a_group_must_be_ascending_with_two_members() {
    let dates = calendar(90);
    let a = member(&dates, 0);
    let m = manifest();
    for members in [
        vec![("AAA", a.as_slice())],
        vec![("BBB", a.as_slice()), ("AAA", a.as_slice())],
        vec![("AAA", a.as_slice()), ("AAA", a.as_slice())],
    ] {
        let pools = [Pool {
            manifest: &m,
            members: &members,
            cost: zero_cost(),
            feed: "iex",
            universe_size: 2,
        }];
        assert!(pool::calibrate(&pools, &params(), 42, 0, &dates).is_err());
    }
}

#[test]
fn bonferroni_counts_the_pooled_family() {
    let dates = calendar(90);
    let (a, b, c) = (member(&dates, 0), member(&dates, 7), member(&dates, 3));
    let alone = run(&[("AAA", &a), ("BBB", &b)], 0, &dates);
    assert!(!alone
        .support_reasons
        .contains(&"selection_failed".to_string()));
    assert_eq!(alone.family_size, 1);
    // prior lineages on the same window count
    assert_eq!(run(&[("AAA", &a), ("BBB", &b)], 3, &dates).family_size, 4);
    // two pools that pass selection in one job: m = 2
    let m = manifest();
    let g1 = [("AAA", a.as_slice()), ("BBB", b.as_slice())];
    let g2 = [("AAA", a.as_slice()), ("CCC", c.as_slice())];
    let pools: Vec<Pool<'_>> = [&g1[..], &g2[..]]
        .into_iter()
        .map(|members| Pool {
            manifest: &m,
            members,
            cost: zero_cost(),
            feed: "iex",
            universe_size: 3,
        })
        .collect();
    let bodies = pool::calibrate(&pools, &params(), 42, 0, &dates).unwrap();
    assert!(bodies.iter().all(|b| b.family_size == 2));
}

#[test]
fn a_stale_member_makes_the_pool_stale() {
    let dates = calendar(90);
    let a = member(&dates, 0);
    let b = member(&dates, 7);
    let b_short = &b[..b.len() - 25]; // five weeks missing at the end
    let fresh = run(&[("AAA", &a), ("BBB", &b)], 0, &dates);
    assert!(!fresh.support_reasons.contains(&"stale".to_string()));
    let stale = run(&[("AAA", &a), ("BBB", b_short)], 0, &dates);
    assert!(stale.support_reasons.contains(&"stale".to_string()));
    assert!(!stale.model_support);
}

#[test]
fn the_stop_is_the_atr_stop_from_the_bars() {
    let dates = calendar(90);
    let a = member(&dates, 0);
    let m = manifest();
    let bt = pool::backtest_member(&m, "AAA", &a, &zero_cost(), &params()).unwrap();
    assert!(!bt.trades.is_empty());
    // first signal day: index 8 + 15 = 23 (warmup 21); entry at the next open, 104
    let t = &bt.trades[0];
    assert_eq!(t.entry_bar, 24);
    assert_eq!(t.entry_price, Decimal::from(104));
    let off = strategy::manifest::atr_stop_offset_bp(&m, &a[..=23]).unwrap();
    assert!(off > Decimal::from(-800) && off < Decimal::ZERO);
    assert_eq!(t.exits[0].rule, "time_stop");
}
