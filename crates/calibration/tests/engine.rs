//! Package A: the backtest engine (design 4.1, 4.2, 9.3 rows "positive edge", "zero edge, engine",
//! "negative edge", "fills", "reuse", "event-continuation@6").
use calibration::fill::{close_rule_fill, entry_fill, entry_limit, stop_fill, synthetic_quote};
use calibration::{engine, Backtest, CostModel, MethodParams, PairData, SessionBars};
use chrono::{Duration, NaiveDate, TimeZone, Utc};
use domain::live::RunSource;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use std::path::PathBuf;
use strategy::StrategyManifest;

static NO_PREV_CLOSES: std::collections::BTreeMap<NaiveDate, Decimal> =
    std::collections::BTreeMap::new();

const SESSION_MINUTES: u32 = 390;

fn repo(p: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(p)
}

fn market_manifest(id: &str) -> StrategyManifest {
    strategy::load_manifests_for(&repo("strategies"), RunSource::Market)
        .unwrap()
        .into_iter()
        .find(|m| m.strategy_version_id == id)
        .unwrap()
}

/// `range-breakout@3` (5-bar Donchian breakout) with a simple, hand-checkable exit geometry: stop
/// -100 bp, scale out ALL shares at +100 bp, trailing -50 bp, time stop 30 minutes.
fn breakout() -> StrategyManifest {
    let mut m = market_manifest("range-breakout@3");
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
    m
}

fn cost() -> CostModel {
    CostModel {
        half_spread_bp: dec!(3),
        slippage_bp: dec!(2),
        stop_slippage_bp: dec!(5),
        fee_per_execution: dec!(0.10),
        half_spread_source: "default".into(),
        half_spread_samples: 0,
        half_spread_sessions: 0,
        half_spread_percentile: Decimal::ZERO,
    }
}

type Ohlc = (Decimal, Decimal, Decimal, Decimal);

fn flat(p: Decimal) -> Ohlc {
    (p, p, p, p)
}

/// Session `day` (days after 2026-01-05) of 390 one-minute bars; `f(bar)` gives (o, h, l, c).
fn session(day: i64, mut f: impl FnMut(u32) -> Ohlc) -> SessionBars {
    let date = NaiveDate::from_ymd_opt(2026, 1, 5).unwrap() + Duration::days(day);
    let open_at = Utc.from_utc_datetime(&date.and_hms_opt(14, 30, 0).unwrap());
    let bars = (0..SESSION_MINUTES)
        .map(|n| {
            let (open, high, low, close) = f(n);
            market::Bar {
                bar: n,
                start: open_at + Duration::minutes(i64::from(n)),
                open,
                high,
                low,
                close,
                volume: 1_000_000,
            }
        })
        .collect();
    SessionBars {
        date,
        open_at,
        close_at: open_at + Duration::minutes(i64::from(SESSION_MINUTES)),
        bars,
    }
}

fn run(m: &StrategyManifest, sessions: &[SessionBars]) -> Backtest {
    let pair = PairData {
        symbol: "TEST",
        manifest: m,
        sessions,
        cost: cost(),
        feed: "iex",
        universe_size: 1,
        news: &[],
        prev_closes: &NO_PREV_CLOSES,
    };
    engine::backtest(&pair, &MethodParams::default()).unwrap()
}

/// Flat at 100.00; bar 10 closes at 100.50 (a breakout over the previous five highs); bar 11 is the
/// entry bar; `tail(bar)` gives bars 11 and later.
fn breakout_day(day: i64, tail: impl Fn(u32) -> Ohlc) -> SessionBars {
    session(day, move |n| match n {
        0..=9 => flat(dec!(100.00)),
        10 => (dec!(100.00), dec!(100.50), dec!(100.00), dec!(100.50)),
        n => tail(n),
    })
}

/// Entry bar opens at 100.40: filled at ceil(100.40 * 1.0005) = 100.46, inside the limit 100.54.
/// The close of the entry bar (101.60) is above the +100 bp trigger (101.45), so the scale-out
/// order goes out and fills at the next open.
fn winning_tail(n: u32) -> Ohlc {
    match n {
        11 => (dec!(100.40), dec!(101.60), dec!(100.40), dec!(101.60)),
        _ => flat(dec!(101.60)),
    }
}

#[test]
fn fills_follow_the_model_rows() {
    let c = cost();
    // Entry limit: the ask at the decision, rounded up, never the close itself.
    assert_eq!(entry_limit(dec!(100.50), &c), dec!(100.54));
    let bar = |o: Decimal, l: Decimal| market::Bar {
        bar: 11,
        start: Utc.with_ymd_and_hms(2026, 1, 5, 14, 41, 0).unwrap(),
        open: o,
        high: o.max(dec!(101)),
        low: l,
        close: o,
        volume: 10,
    };
    // Open inside the limit: fills at ceil(open * (1 + h + s)).
    assert_eq!(
        entry_fill(dec!(100.54), &bar(dec!(100.40), dec!(100.40)), &c),
        Some(dec!(100.46))
    );
    // Open too high and the low only touched the limit: a touch is not a fill.
    assert_eq!(
        entry_fill(dec!(100.54), &bar(dec!(100.50), dec!(100.50)), &c),
        None
    );
    // One tick through is still not enough: the ask at the low must be under limit - tick.
    assert_eq!(
        entry_fill(dec!(100.54), &bar(dec!(100.50), dec!(100.49)), &c),
        None
    );
    // The low traded through the limit by more than a tick: fills at the limit.
    assert_eq!(
        entry_fill(dec!(100.54), &bar(dec!(100.50), dec!(100.48)), &c),
        Some(dec!(100.54))
    );
    // The bar never trades at the limit: no fill.
    assert_eq!(
        entry_fill(dec!(100.54), &bar(dec!(101.00), dec!(100.90)), &c),
        None
    );
    // Stop: untouched, touched in-bar (fills at the stop less 5 bp), gapped (fills at the open).
    assert_eq!(
        stop_fill(dec!(99.45), &bar(dec!(100.40), dec!(99.50)), &c),
        None
    );
    assert_eq!(
        stop_fill(dec!(99.45), &bar(dec!(100.40), dec!(99.00)), &c),
        Some(dec!(99.40))
    );
    assert_eq!(
        stop_fill(dec!(99.45), &bar(dec!(98.00), dec!(97.50)), &c),
        Some(dec!(97.95))
    );
    // Close rules fill at the next open less h + s, or at the close with no next bar; rounded down.
    assert_eq!(
        close_rule_fill(Some(dec!(101.60)), dec!(101.70), &c),
        dec!(101.54)
    );
    assert_eq!(close_rule_fill(None, dec!(101.70), &c), dec!(101.64));
    // The synthetic quote is the model spread around the close, rounded outward.
    let q = synthetic_quote("TEST", &bar(dec!(100.00), dec!(100.00)), &c);
    assert_eq!((q.bid, q.ask), (dec!(99.97), dec!(100.03)));
    assert_eq!((q.bid_size, q.ask_size), (100, 100));
    assert_eq!(
        q.observed_at,
        Utc.with_ymd_and_hms(2026, 1, 5, 14, 42, 0).unwrap()
    );
}

#[test]
fn positive_edge_matches_the_constructed_gain_less_costs() {
    let m = breakout();
    let sessions: Vec<_> = (0..30).map(|d| breakout_day(d, winning_tail)).collect();
    let bt = run(&m, &sessions);
    assert_eq!(bt.trades.len(), 30);
    assert_eq!(
        (bt.signals, bt.unfilled, bt.unresolved, bt.late),
        (30, 0, 0, 0)
    );
    // Constructed: in at 100.46 (never the signal close, 100.50), out at the next open 101.60 less
    // 5 bp = 101.54; 500 shares, normalized to 2000 and charged 2 executions of 0.10.
    let edge = (dec!(101.54) - dec!(100.46)) * dec!(2000) / dec!(100.46) - dec!(0.20);
    let mean = bt
        .trades
        .iter()
        .map(|t| t.net_per_reserved)
        .sum::<Decimal>()
        / Decimal::from(30);
    assert!(
        ((mean - edge) / edge).abs() < dec!(0.02),
        "mean {mean} edge {edge}"
    );
    let t = &bt.trades[0];
    assert_eq!((t.signal_bar, t.entry_bar, t.exit_bar), (10, 11, 12));
    assert_eq!((t.quantity, t.executions), (500, 2));
    assert_eq!(t.entry_price, dec!(100.46));
    assert_eq!(t.exits.len(), 1);
    assert_eq!(t.exits[0].rule, "scale_out");
    assert_eq!(t.exits[0].price, dec!(101.54));
    assert_eq!(t.gross_usd, dec!(540.00));
    assert_eq!(bt.median_coverage_pct, dec!(100.00));
    assert_eq!(bt.p10_bar_volume, 1_000_000);
}

#[test]
fn negative_edge_loses_at_the_stop() {
    let m = breakout();
    // The entry bar trades down through the stop (99.46): sold at the stop less 5 bp.
    let sessions: Vec<_> = (0..30)
        .map(|d| {
            breakout_day(d, |n| match n {
                11 => (dec!(100.40), dec!(100.40), dec!(98.00), dec!(98.50)),
                _ => flat(dec!(98.50)),
            })
        })
        .collect();
    let bt = run(&m, &sessions);
    assert_eq!(bt.trades.len(), 30);
    let loss = (dec!(99.41) - dec!(100.46)) * dec!(2000) / dec!(100.46) - dec!(0.20);
    for t in &bt.trades {
        assert_eq!(t.exits.len(), 1);
        assert_eq!(t.exits[0].rule, "stop");
        assert_eq!(t.exits[0].price, dec!(99.41));
        assert!(t.net_per_reserved < Decimal::ZERO);
        assert!(((t.net_per_reserved - loss) / loss).abs() < dec!(0.02));
    }
}

#[test]
fn no_fill_when_the_next_bar_never_trades_at_the_limit() {
    let m = breakout();
    let bt = run(
        &m,
        &[breakout_day(0, |n| match n {
            11 => (dec!(101.00), dec!(101.50), dec!(100.90), dec!(100.40)),
            _ => flat(dec!(100.40)),
        })],
    );
    assert!(bt.trades.is_empty());
    assert_eq!((bt.signals, bt.unfilled), (1, 1));
}

#[test]
fn a_gap_through_the_stop_fills_at_the_open_less_slippage() {
    let m = breakout();
    // Entry at 100.46 (stop 99.46); bar 11 closes below the scale-out trigger; bar 12 opens at 98.00.
    let bt = run(
        &m,
        &[breakout_day(0, |n| match n {
            11 => (dec!(100.40), dec!(100.60), dec!(100.40), dec!(100.60)),
            12 => (dec!(98.00), dec!(98.20), dec!(97.50), dec!(97.60)),
            _ => flat(dec!(97.60)),
        })],
    );
    assert_eq!(bt.trades.len(), 1);
    let leg = &bt.trades[0].exits[0];
    assert_eq!(
        (leg.rule.as_str(), leg.bar, leg.quantity),
        ("stop", 12, 500)
    );
    assert_eq!(leg.price, dec!(97.95));
}

#[test]
fn the_stop_beats_a_target_working_in_the_same_bar() {
    let m = breakout();
    // Bar 11 closes above the trigger (scale-out goes out); bar 12 opens at 101.60 but trades down
    // to 99.00, through the stop 99.46: the stop sells the shares, not the scale-out.
    let bt = run(
        &m,
        &[breakout_day(0, |n| match n {
            11 => (dec!(100.40), dec!(101.60), dec!(100.40), dec!(101.60)),
            12 => (dec!(101.60), dec!(101.60), dec!(99.00), dec!(99.50)),
            _ => flat(dec!(99.50)),
        })],
    );
    assert_eq!(bt.trades.len(), 1);
    let t = &bt.trades[0];
    assert_eq!(t.exits.len(), 1);
    assert_eq!(t.exits[0].rule, "stop");
    assert_eq!(t.exits[0].price, dec!(99.41));
}

#[test]
fn a_signal_too_late_for_the_time_stop_is_counted_not_traded() {
    let m = breakout();
    // Breakout at bar 380: the 30-minute time stop (411) is past the last full bar (388).
    let late = session(0, |n| match n {
        380 => (dec!(100.00), dec!(100.50), dec!(100.00), dec!(100.50)),
        _ => flat(dec!(100.00)),
    });
    let bt = run(&m, &[late]);
    assert!(bt.trades.is_empty());
    assert_eq!((bt.signals, bt.late), (1, 1));
}

#[test]
fn an_open_position_is_flattened_before_the_session_close() {
    let mut m = breakout();
    // Entered at bar 11 with a time stop exactly on the last full bar (388): not dropped by the
    // cut-off. The position sits between stop and trigger all day, so the flatten ends it: the order
    // goes out at the close of bar 388 and fills at bar 389's open.
    if let Some(r) = m.relative_exit.as_mut() {
        r.time_stop_after_entry_minutes = 377;
    }
    let bt = run(
        &m,
        &[session(0, |n| match n {
            0..=9 => flat(dec!(100.00)),
            10 => (dec!(100.00), dec!(100.50), dec!(100.00), dec!(100.50)),
            11 => (dec!(100.40), dec!(100.45), dec!(100.40), dec!(100.40)),
            _ => flat(dec!(100.40)),
        })],
    );
    assert_eq!((bt.signals, bt.late, bt.trades.len()), (1, 0, 1));
    let leg = &bt.trades[0].exits[0];
    assert_eq!(
        (leg.rule.as_str(), leg.bar, leg.quantity),
        ("session_close", 389, 500)
    );
    assert_eq!(leg.price, dec!(100.34));
}

#[test]
fn a_time_stop_past_the_last_full_bar_drops_the_signal() {
    let mut m = breakout();
    if let Some(r) = m.relative_exit.as_mut() {
        r.time_stop_after_entry_minutes = 378;
    }
    let bt = run(
        &m,
        &[breakout_day(0, |n| match n {
            11 => (dec!(100.40), dec!(100.45), dec!(100.40), dec!(100.40)),
            _ => flat(dec!(100.40)),
        })],
    );
    assert_eq!((bt.signals, bt.late, bt.trades.len()), (1, 1, 0));
}

fn walk(seed: u64, day: i64) -> SessionBars {
    let mut rng = sim::SplitMix64::new(seed.wrapping_mul(1_000_003).wrapping_add(day as u64));
    let mut price = dec!(100.00);
    session(day, move |_| {
        let step = |r: u64| Decimal::from(i64::try_from(r % 7).unwrap() - 3) / dec!(100);
        let open = price;
        let close = (open + step(rng.next_u64())).max(dec!(50.00));
        let high =
            open.max(close) + Decimal::from(i64::try_from(rng.next_u64() % 3).unwrap()) / dec!(100);
        let low =
            open.min(close) - Decimal::from(i64::try_from(rng.next_u64() % 3).unwrap()) / dec!(100);
        price = close;
        (open, high, low, close)
    })
}

#[test]
fn zero_edge_walks_do_not_make_money_after_costs() {
    let m = market_manifest("range-breakout@3");
    let mut nonpositive_mean = 0;
    let mut nonpositive_lcb = 0;
    for seed in 0..20u64 {
        let sessions: Vec<_> = (0..30).map(|d| walk(seed, d)).collect();
        let bt = run(&m, &sessions);
        let n = bt.trades.len();
        if n == 0 {
            nonpositive_mean += 1;
            nonpositive_lcb += 1;
            continue;
        }
        let x: Vec<Decimal> = bt.trades.iter().map(|t| t.net_per_reserved).collect();
        let mean = x.iter().sum::<Decimal>() / Decimal::from(n);
        if mean <= Decimal::ZERO {
            nonpositive_mean += 1;
        }
        // A plain normal lower bound (z = 1.2816, one-sided 10%) on the trade mean; the clustered
        // statistics are package B's, this only guards the engine against a built-in positive bias.
        let var = x.iter().map(|v| (*v - mean) * (*v - mean)).sum::<Decimal>()
            / Decimal::from(n.max(2) - 1);
        let se = decimal_sqrt(var / Decimal::from(n));
        if mean - dec!(1.2816) * se <= Decimal::ZERO {
            nonpositive_lcb += 1;
        }
    }
    assert!(
        nonpositive_mean >= 18,
        "mean <= 0 in only {nonpositive_mean} of 20"
    );
    assert_eq!(nonpositive_lcb, 20);
}

fn decimal_sqrt(v: Decimal) -> Decimal {
    use rust_decimal::prelude::ToPrimitive;
    // Test-only helper; the crate itself never uses floats.
    Decimal::try_from(v.to_f64().unwrap_or(0.0).sqrt()).unwrap_or_default()
}

#[test]
fn event_continuation_6_has_no_signals_and_no_trades() {
    let m = market_manifest("event-continuation@6");
    let sessions: Vec<_> = (0..10).map(|d| walk(7, d)).collect();
    let bt = run(&m, &sessions);
    assert_eq!((bt.signals, bt.trades.len()), (0, 0));
}

#[test]
fn a_version_without_a_relative_exit_is_an_error() {
    let mut m = breakout();
    m.relative_exit = None;
    let sessions = [breakout_day(0, winning_tail)];
    let pair = PairData {
        symbol: "TEST",
        manifest: &m,
        sessions: &sessions,
        cost: cost(),
        feed: "iex",
        universe_size: 1,
        news: &[],
        prev_closes: &NO_PREV_CLOSES,
    };
    assert!(matches!(
        engine::backtest(&pair, &MethodParams::default()),
        Err(calibration::CalibrationError::NoRelativeExit(_))
    ));
}

#[test]
fn sessions_out_of_order_are_refused() {
    let m = breakout();
    let sessions = [breakout_day(1, winning_tail), breakout_day(0, winning_tail)];
    let pair = PairData {
        symbol: "TEST",
        manifest: &m,
        sessions: &sessions,
        cost: cost(),
        feed: "iex",
        universe_size: 1,
        news: &[],
        prev_closes: &NO_PREV_CLOSES,
    };
    assert!(matches!(
        engine::backtest(&pair, &MethodParams::default()),
        Err(calibration::CalibrationError::Unordered)
    ));
}

/// The engine's entries are exactly the bars where `strategy::market_signal` says enter on the same
/// slice with the same synthetic quote, and its exits come from `execution::next_exit`.
#[test]
fn reuse_signals_and_exit_rules_come_from_the_shared_functions() {
    use proptest::prelude::*;
    let m = market_manifest("range-breakout@3");
    let mut runner = proptest::test_runner::TestRunner::new(ProptestConfig::with_cases(24));
    runner
        .run(&(0u64..10_000), |seed| {
            let s = walk(seed, 0);
            let bt = run(&m, std::slice::from_ref(&s));
            let c = cost();
            for t in &bt.trades {
                let i = t.signal_bar as usize;
                let q = synthetic_quote("TEST", &s.bars[i], &c);
                let f = features::compute_from_bars(
                    "calibration",
                    "TEST",
                    &s.bars[..=i],
                    Some(&q),
                    s.bars[i].start + Duration::minutes(1),
                )
                .unwrap();
                prop_assert!(strategy::market_signal(&m, &s.bars[..=i], &f).is_ok());
                prop_assert!(t.entry_bar == t.signal_bar + 1);
                prop_assert!(!t.exits.is_empty());
                prop_assert!(t.exits.iter().map(|l| l.quantity).sum::<i64>() == t.quantity);
            }
            prop_assert_eq!(
                u32::try_from(bt.trades.len()).unwrap() + bt.unfilled + bt.unresolved + bt.late,
                bt.signals
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn the_scale_out_then_target_two_waits_one_bar() {
    // Fraction 0.5 with Target 2: scale-out at the close of the entry bar fills at bar 12's open;
    // the target (+250 bp) is evaluated at the close of bar 12 at the earliest, fills at bar 13's.
    let mut m = breakout();
    m.relative_exit = Some(
        serde_json::from_value(serde_json::json!({
            "protective_stop": {"offset_bp": "-100", "order_type": "stop", "native_required": true},
            "scale_out": {"trigger_offset_bp": "100", "fraction_of_filled": "0.5"},
            "trailing_exit": {"after_scale_out": true, "trigger_offset_bp": "-50"},
            "review_after_entry_bars": 2,
            "time_stop_after_entry_minutes": 30,
            "final_target": {"trigger_offset_bp": "150"}
        }))
        .unwrap(),
    );
    let bt = run(
        &m,
        &[breakout_day(0, |n| match n {
            11 => (dec!(100.40), dec!(101.60), dec!(100.40), dec!(101.60)),
            _ => flat(dec!(102.50)),
        })],
    );
    assert_eq!(bt.trades.len(), 1);
    let t = &bt.trades[0];
    let rules: Vec<_> = t
        .exits
        .iter()
        .map(|l| (l.rule.as_str(), l.bar, l.quantity))
        .collect();
    assert_eq!(rules, [("scale_out", 12, 250), ("final_target", 13, 250)]);
    assert_eq!(t.executions, 3);
}

#[test]
fn a_scale_out_on_the_last_bar_of_early_ending_data_closes_the_whole_position() {
    // Half is scaled out; the data ends on the entry bar (bar 11 is the last), so no next bar can
    // work the order: the whole open quantity closes at that close, not only the scale-out part.
    let mut m = breakout();
    m.relative_exit = Some(
        serde_json::from_value(serde_json::json!({
            "protective_stop": {"offset_bp": "-100", "order_type": "stop", "native_required": true},
            "scale_out": {"trigger_offset_bp": "100", "fraction_of_filled": "0.5"},
            "trailing_exit": {"after_scale_out": true, "trigger_offset_bp": "-50"},
            "review_after_entry_bars": 2,
            "time_stop_after_entry_minutes": 30
        }))
        .unwrap(),
    );
    let mut day = breakout_day(0, winning_tail);
    day.bars.truncate(12);
    let bt = run(&m, &[day]);
    assert_eq!(bt.trades.len(), 1);
    let t = &bt.trades[0];
    let qty: i64 = t.exits.iter().map(|l| l.quantity).sum();
    assert_eq!(qty, t.quantity, "nothing is dropped: {:?}", t.exits);
    assert_eq!(t.exits.len(), 1);
    assert_eq!(t.exits[0].quantity, 500);
}

// ---- calib@2: news availability and prior-day context (finding-edge 4.1, 4.3; slice G) ----
// These pairs read the context features `features::context::add_context` appends (slice F) through
// the two new signals (slices S1, S2). Alpaca news history was never exercised against the real service.

fn context_pair<'a>(
    m: &'a StrategyManifest,
    sessions: &'a [SessionBars],
    news: &'a [calibration::types::NewsStamp],
    prev_closes: &'a std::collections::BTreeMap<NaiveDate, Decimal>,
) -> PairData<'a> {
    PairData {
        symbol: "TEST",
        manifest: m,
        sessions,
        cost: cost(),
        feed: "iex",
        universe_size: 1,
        news,
        prev_closes,
    }
}

fn context_manifest(id: &str, implementation: &str, params: serde_json::Value) -> StrategyManifest {
    let mut v = serde_json::to_value(breakout()).unwrap();
    v["strategy_version_id"] = id.into();
    v["implementation"] = implementation.into();
    v["warmup_bars"] = 1.into();
    v["feature_dependencies"] = serde_json::json!([]);
    v["parameters"] = params;
    v["relative_exit"] = serde_json::json!({
        "protective_stop": {"offset_bp": "-50", "order_type": "stop", "native_required": true},
        "scale_out": {"trigger_offset_bp": "200", "fraction_of_filled": "1"},
        "trailing_exit": {"after_scale_out": true, "trigger_offset_bp": "-25"},
        "review_after_entry_bars": 2,
        "time_stop_after_entry_minutes": 25
    });
    serde_json::from_value(v).unwrap()
}

fn param(value: &str) -> serde_json::Value {
    serde_json::json!({"value": value, "min": "0", "max": "100000", "unit": "x"})
}

/// news-reaction@1 with its default thresholds (finding-edge 5.2).
fn news_reaction() -> StrategyManifest {
    context_manifest(
        "news-reaction@1",
        "news_reaction",
        serde_json::json!({
            "max_news_age_min": param("15"),
            "min_reaction_bp": param("30"),
            "min_relative_volume": param("2"),
        }),
    )
}

/// intraday-momentum@1 with `min_open_return_bp` 10.
fn intraday_momentum() -> StrategyManifest {
    context_manifest(
        "intraday-momentum@1",
        "intraday_momentum",
        serde_json::json!({ "min_open_return_bp": param("10") }),
    )
}

/// Flat at 100.00 (volume 1000) until bar 62; from bar 63 the close is 101.00 on volume 5000:
/// a +100 bp move on five times the volume, after a story usable at 15:33 (bar 62 closes then).
fn news_day() -> SessionBars {
    let mut s = session(0, |n| {
        if n < 63 {
            flat(dec!(100.00))
        } else if n == 64 {
            // The entry bar trades through the limit (a touch is not a fill).
            (dec!(101.00), dec!(101.00), dec!(100.95), dec!(101.00))
        } else {
            flat(dec!(101.00))
        }
    });
    for b in &mut s.bars {
        b.volume = if b.bar < 63 { 1000 } else { 5000 };
    }
    s
}

fn stamp(usable_at: chrono::DateTime<Utc>) -> calibration::types::NewsStamp {
    calibration::types::NewsStamp {
        usable_at,
        venue_id: "n1".into(),
        cluster_size: 1,
    }
}

#[test]
fn a_story_counts_only_from_its_usable_time() {
    let m = news_reaction();
    let s = [news_day()];
    let none = std::collections::BTreeMap::new();
    // Published 15:30:30: usable at 15:30:30 + 120 s, rounded up to the 15:33 bar close. Only the
    // published time enters, so a backfilled row (received today) replays like a live one.
    let published = s[0].open_at + Duration::minutes(60) + Duration::seconds(30);
    let usable =
        features::context::usable_at(published, MethodParams::default().news_usable_delay_secs);
    assert_eq!(usable, s[0].open_at + Duration::minutes(63));
    let news = [stamp(usable)];
    let bt = engine::backtest(
        &context_pair(&m, &s, &news, &none),
        &MethodParams::default(),
    )
    .unwrap();
    // The move closes with bar 63 (15:34), the first close after the story is usable.
    assert_eq!(bt.trades.len(), 1, "{bt:?}");
    assert_eq!(bt.trades[0].signal_bar, 63);

    // A story usable only after the move (15:40) never sees it: the reaction is measured from the
    // close before it became usable, so nothing enters.
    let late = [stamp(s[0].open_at + Duration::minutes(70))];
    let bt = engine::backtest(
        &context_pair(&m, &s, &late, &none),
        &MethodParams::default(),
    )
    .unwrap();
    assert_eq!(bt.signals, 0, "{bt:?}");

    // No news, no trade.
    let bt = engine::backtest(&context_pair(&m, &s, &[], &none), &MethodParams::default()).unwrap();
    assert_eq!(bt.signals, 0);
}

#[test]
fn news_out_of_order_is_refused() {
    let m = news_reaction();
    let s = [news_day()];
    let none = std::collections::BTreeMap::new();
    let news = [
        stamp(s[0].open_at + Duration::minutes(70)),
        stamp(s[0].open_at + Duration::minutes(63)),
    ];
    assert!(matches!(
        engine::backtest(
            &context_pair(&m, &s, &news, &none),
            &MethodParams::default()
        ),
        Err(calibration::CalibrationError::Unordered)
    ));
}

/// 100.50 all day: from a prior close of 100.00 the 10:00 return is +50 bp; the afternoon is flat.
/// The 15:31 entry bar (360) trades through the limit (a touch is not a fill).
fn momentum_day(day: i64) -> SessionBars {
    session(day, |n| {
        if n == 360 {
            (dec!(100.50), dec!(100.50), dec!(100.45), dec!(100.50))
        } else {
            flat(dec!(100.50))
        }
    })
}

#[test]
fn the_prior_close_comes_only_from_the_prior_session_map() {
    let m = intraday_momentum();
    let s = [momentum_day(0), momentum_day(1)];
    // Only the second session has a prior close: the first never enters, even though its own
    // closes and the session before it are in the data.
    let prev = std::collections::BTreeMap::from([(s[1].date, dec!(100.00))]);
    let bt = engine::backtest(&context_pair(&m, &s, &[], &prev), &MethodParams::default()).unwrap();
    assert_eq!(bt.trades.len(), 1, "{bt:?}");
    let t = &bt.trades[0];
    assert_eq!(t.session, s[1].date);
    // Signal at the 15:30 close (bar 359), entry 15:31, time stop 25 minutes later (bar 385).
    assert_eq!((t.signal_bar, t.entry_bar), (359, 360));
    assert_eq!(t.exits[0].rule, "time_stop");

    // No prior closes at all: the engine never derives one from the previous session's bars.
    let none = std::collections::BTreeMap::new();
    let bt = engine::backtest(&context_pair(&m, &s, &[], &none), &MethodParams::default()).unwrap();
    assert_eq!(bt.signals, 0);
}

#[test]
fn context_runs_are_deterministic() {
    let s = [news_day(), momentum_day(1)];
    let news = [stamp(s[0].open_at + Duration::minutes(63))];
    let prev = std::collections::BTreeMap::from([(s[1].date, dec!(100.00))]);
    for m in [news_reaction(), intraday_momentum()] {
        let a = engine::backtest(
            &context_pair(&m, &s, &news, &prev),
            &MethodParams::default(),
        )
        .unwrap();
        let b = engine::backtest(
            &context_pair(&m, &s, &news, &prev),
            &MethodParams::default(),
        )
        .unwrap();
        assert_eq!(a, b);
        assert_eq!(a.trades.len(), 1, "{}: {a:?}", m.strategy_version_id);
    }
}
