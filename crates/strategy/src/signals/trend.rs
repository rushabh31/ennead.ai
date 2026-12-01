//! Trend-following signals (long-only: a "short" setup is an exit or a hold).
//!
//! Every signal is a pure function `(&[market::Bar], &Params, position_open) -> Signal`:
//! bars are oldest first, nothing reads a clock, and no model text is involved.
//!
//! Shared conventions (also used by `reversion`, `regime` and `ensemble`):
//! - `position_open == false` evaluates only the entry rule; `position_open == true` evaluates only
//!   the exit rule. A level rule that fires in the wrong state returns `Hold` with `no_setup`.
//! - Too few bars (warmup) or arithmetic that cannot be evaluated returns `Hold` with
//!   `insufficient_bars`; nonsensical parameters (zero periods, fast >= slow) return `Hold` with
//!   `invalid_params`. Nothing panics.
//! - Strength is a `Decimal` in [0, 1]: the distance past the rule's threshold divided by a scale
//!   (normally ATR(14), or ATR over all bars when fewer than 14 exist), capped at 1. When the scale
//!   is zero or undefined, a positive excess maps to 1 and anything else to 0.
//! - Reason codes are stable snake_case strings, sorted and de-duplicated.
use features::stats::descriptive::{defined, simple_returns, stdev};
use features::ta::closes;
use features::ta::trend::{adx, ema_series, macd};
use features::ta::volatility::atr;
use features::ta::volume::relative_volume_prior;
use market::Bar;
use rust_decimal::{Decimal, MathematicalOps};

use super::{Signal, SignalSide};

/// ATR period used to normalise strength (Wilder, 1978).
pub(crate) const ATR_PERIOD: usize = 14;
/// Reason code for a flat evaluation: no entry/exit condition holds in the current state.
pub(crate) const NO_SETUP: &str = "no_setup";

pub(crate) fn insufficient() -> Signal {
    Signal::hold("insufficient_bars")
}

pub(crate) fn invalid_params() -> Signal {
    Signal::hold("invalid_params")
}

/// Strength helper: `excess / scale` clamped to [0, 1]; degenerate scale maps a positive excess to 1.
pub(crate) fn unit_ratio(excess: Decimal, scale: Option<Decimal>) -> Decimal {
    match scale {
        Some(s) if s > Decimal::ZERO => excess
            .checked_div(s)
            .unwrap_or(Decimal::ONE)
            .max(Decimal::ZERO)
            .min(Decimal::ONE),
        _ => {
            if excess > Decimal::ZERO {
                Decimal::ONE
            } else {
                Decimal::ZERO
            }
        }
    }
}

/// ATR(14), or ATR over every bar when fewer than 14 exist.
pub(crate) fn atr_scale(bars: &[Bar]) -> Option<Decimal> {
    atr(bars, ATR_PERIOD.min(bars.len()))
}

/// `(previous, latest)` of a series, both defined.
pub(crate) fn last_two(series: &[Option<Decimal>]) -> Option<(Decimal, Decimal)> {
    let n = series.len();
    let prev = (*series.get(n.checked_sub(2)?)?)?;
    let cur = (*series.get(n.checked_sub(1)?)?)?;
    Some((prev, cur))
}

/// Build a signal with sorted, de-duplicated reason codes.
pub(crate) fn sig(side: SignalSide, strength: Decimal, codes: &[&str]) -> Signal {
    let mut v: Vec<String> = codes.iter().map(|c| (*c).to_string()).collect();
    v.sort();
    v.dedup();
    Signal::new(side, strength, v)
}

fn no_setup() -> Signal {
    Signal::hold(NO_SETUP)
}

// ---------------------------------------------------------------------------------------------
// MA crossover
// ---------------------------------------------------------------------------------------------

/// Parameters for [`ma_crossover`]. Defaults 12/26 (the Appel MACD pair).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaCrossoverParams {
    pub fast: usize,
    pub slow: usize,
}

impl Default for MaCrossoverParams {
    fn default() -> Self {
        Self { fast: 12, slow: 26 }
    }
}

/// Fast/slow EMA crossover (Murphy, *Technical Analysis of the Financial Markets*, 1999; Brock,
/// Lakonishok and LeBaron, 1992, J. Finance, for moving-average rules).
///
/// Rule: enter on the bar where `EMA(fast)` crosses above `EMA(slow)` (`prev_fast <= prev_slow`
/// and `fast > slow`); exit on the bar where it crosses below. Edge-triggered: a persistent gap is
/// `Hold`. Needs `slow + 1` bars. Strength: `|fast - slow| / ATR(14)`, capped at 1.
/// Reasons: `ma_cross_up`, `ma_cross_down`.
pub fn ma_crossover(bars: &[Bar], p: &MaCrossoverParams, position_open: bool) -> Signal {
    if p.fast == 0 || p.slow == 0 || p.fast >= p.slow {
        return invalid_params();
    }
    let Some(need) = p.slow.checked_add(1) else {
        return invalid_params();
    };
    if bars.len() < need {
        return insufficient();
    }
    ma_eval(bars, p, position_open).unwrap_or_else(insufficient)
}

fn ma_eval(bars: &[Bar], p: &MaCrossoverParams, pos: bool) -> Option<Signal> {
    let cl = closes(bars);
    let (f0, f1) = last_two(&ema_series(&cl, p.fast))?;
    let (s0, s1) = last_two(&ema_series(&cl, p.slow))?;
    let gap = f1.checked_sub(s1)?;
    if !pos && f0 <= s0 && f1 > s1 {
        return Some(sig(
            SignalSide::EnterLong,
            unit_ratio(gap, atr_scale(bars)),
            &["ma_cross_up"],
        ));
    }
    if pos && f0 >= s0 && f1 < s1 {
        return Some(sig(
            SignalSide::ExitLong,
            unit_ratio(-gap, atr_scale(bars)),
            &["ma_cross_down"],
        ));
    }
    Some(no_setup())
}

// ---------------------------------------------------------------------------------------------
// Donchian breakout
// ---------------------------------------------------------------------------------------------

/// Parameters for [`donchian_breakout`]. Defaults 20/10 (Turtle System 1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DonchianParams {
    pub entry_period: usize,
    pub exit_period: usize,
}

impl Default for DonchianParams {
    fn default() -> Self {
        Self {
            entry_period: 20,
            exit_period: 10,
        }
    }
}

/// Donchian channel breakout, Turtle style (Richard Donchian, 1950s; Covel, *The Complete
/// TurtleTrader*; channel-rule evidence in Brock, Lakonishok and LeBaron, 1992).
///
/// Rule: enter when the latest close is above the highest high of the previous `entry_period`
/// bars (the current bar is excluded); exit when the close is below the lowest low of the previous
/// `exit_period` bars. Needs `max(entry, exit) + 1` bars. Strength: distance past the channel /
/// ATR(14), capped at 1. Reasons: `donchian_breakout_high`, `donchian_breakdown_low`.
pub fn donchian_breakout(bars: &[Bar], p: &DonchianParams, position_open: bool) -> Signal {
    if p.entry_period == 0 || p.exit_period == 0 {
        return invalid_params();
    }
    let Some(need) = p.entry_period.max(p.exit_period).checked_add(1) else {
        return invalid_params();
    };
    if bars.len() < need {
        return insufficient();
    }
    donchian_eval(bars, p, position_open).unwrap_or_else(insufficient)
}

fn donchian_eval(bars: &[Bar], p: &DonchianParams, pos: bool) -> Option<Signal> {
    let n = bars.len();
    let close = bars.last()?.close;
    if !pos {
        let w = bars.get(n.checked_sub(p.entry_period.checked_add(1)?)?..n.checked_sub(1)?)?;
        let high = w.iter().map(|b| b.high).max()?;
        if close > high {
            let excess = close.checked_sub(high)?;
            return Some(sig(
                SignalSide::EnterLong,
                unit_ratio(excess, atr_scale(bars)),
                &["donchian_breakout_high"],
            ));
        }
    } else {
        let w = bars.get(n.checked_sub(p.exit_period.checked_add(1)?)?..n.checked_sub(1)?)?;
        let low = w.iter().map(|b| b.low).min()?;
        if close < low {
            let excess = low.checked_sub(close)?;
            return Some(sig(
                SignalSide::ExitLong,
                unit_ratio(excess, atr_scale(bars)),
                &["donchian_breakdown_low"],
            ));
        }
    }
    Some(no_setup())
}

// ---------------------------------------------------------------------------------------------
// Opening-range breakout
// ---------------------------------------------------------------------------------------------

/// Parameters for [`opening_range_breakout`].
///
/// Defaults: a 15-bar opening range and a relative-volume filter of 1.5 (the catalog quotes
/// "about 1.0 to 1.5"); relative volume is the latest volume over the mean volume of
/// the `rvol_period` (20) bars *before* it (`relative_volume_prior`: the current bar is excluded from
/// its own baseline, so a spike is not damped by itself), shortened to all earlier bars when fewer
/// exist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrbParams {
    pub range_bars: usize,
    pub min_rel_volume: Decimal,
    pub rvol_period: usize,
}

impl Default for OrbParams {
    fn default() -> Self {
        Self {
            range_bars: 15,
            min_rel_volume: Decimal::new(15, 1),
            rvol_period: 20,
        }
    }
}

/// Opening-range breakout (Crabel, *Day Trading with Short Term Price Patterns and Opening Range
/// Breakout*, 1990; Zarattini, Barbon and Aziz, 2024, "A Profitable Day Trading Strategy For The
/// U.S. Equity Market", SSRN 4729284).
///
/// The first `range_bars` bars of the slice form the range (so the slice must start at the
/// session open). Rule: enter when the latest close is above the range high (max high) and
/// relative volume >= `min_rel_volume`; exit when the close is below the range low (min low).
/// A breakout without enough volume is `Hold` with `orb_low_relative_volume`. Needs
/// `range_bars + 1` bars. Strength: distance past the range edge / ATR(14), capped at 1.
/// Reasons: `orb_breakout_high`, `orb_breakdown_low`.
pub fn opening_range_breakout(bars: &[Bar], p: &OrbParams, position_open: bool) -> Signal {
    if p.range_bars == 0 {
        return invalid_params();
    }
    let Some(need) = p.range_bars.checked_add(1) else {
        return invalid_params();
    };
    if bars.len() < need {
        return insufficient();
    }
    orb_eval(bars, p, position_open).unwrap_or_else(insufficient)
}

fn orb_eval(bars: &[Bar], p: &OrbParams, pos: bool) -> Option<Signal> {
    let n = bars.len();
    let range = bars.get(..p.range_bars)?;
    let close = bars.last()?.close;
    if !pos {
        let high = range.iter().map(|b| b.high).max()?;
        if close > high {
            let rvol = relative_volume_prior(bars, p.rvol_period.max(1).min(n.saturating_sub(1)));
            return Some(match rvol {
                Some(r) if r >= p.min_rel_volume => sig(
                    SignalSide::EnterLong,
                    unit_ratio(close.checked_sub(high)?, atr_scale(bars)),
                    &["orb_breakout_high"],
                ),
                _ => Signal::hold("orb_low_relative_volume"),
            });
        }
    } else {
        let low = range.iter().map(|b| b.low).min()?;
        if close < low {
            return Some(sig(
                SignalSide::ExitLong,
                unit_ratio(low.checked_sub(close)?, atr_scale(bars)),
                &["orb_breakdown_low"],
            ));
        }
    }
    Some(no_setup())
}

// ---------------------------------------------------------------------------------------------
// Time-series momentum
// ---------------------------------------------------------------------------------------------

/// Parameters for [`time_series_momentum`]. Defaults: 30-bar lookback, entry at z >= 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TsMomParams {
    pub lookback: usize,
    pub min_z: Decimal,
}

impl Default for TsMomParams {
    fn default() -> Self {
        Self {
            lookback: 30,
            min_z: Decimal::ONE,
        }
    }
}

/// Time-series momentum (Moskowitz, Ooi and Pedersen, 2012, "Time series momentum", J. Financial
/// Economics 104(2); applied here to intraday bars, which the paper does not test).
///
/// Let `r` be the return over the last `lookback` bars (`close / close[-lookback] - 1`) and
/// `sigma_L = stdev(1-bar simple returns in that window, ddof 1) * sqrt(lookback)` the volatility
/// of that return. The score is `z = r / sigma_L`, the sign of the lookback return scaled by its
/// own volatility. Enter if `z >= min_z`; exit if `z < 0`. Zero volatility is `Hold` with
/// `zero_volatility`. Needs `lookback + 1` bars (and `lookback >= 2`). Strength:
/// entry `(z - min_z) / max(min_z, 1)`, exit `-z / max(min_z, 1)`, capped at 1.
/// While long with degenerate (zero) volatility, a negative lookback return still exits (strength
/// 1); otherwise the result is `zero_volatility`.
/// Reasons: `tsmom_positive`, `tsmom_negative`.
pub fn time_series_momentum(bars: &[Bar], p: &TsMomParams, position_open: bool) -> Signal {
    if p.lookback < 2 {
        return invalid_params();
    }
    let Some(need) = p.lookback.checked_add(1) else {
        return invalid_params();
    };
    if bars.len() < need {
        return insufficient();
    }
    tsmom_eval(bars, p, position_open).unwrap_or_else(insufficient)
}

fn tsmom_eval(bars: &[Bar], p: &TsMomParams, pos: bool) -> Option<Signal> {
    let n = bars.len();
    let w = bars.get(n.checked_sub(p.lookback.checked_add(1)?)?..)?;
    let prices = closes(w);
    let first = *prices.first()?;
    let last = *prices.last()?;
    let r = last.checked_div(first)?.checked_sub(Decimal::ONE)?;
    let rets = defined(&simple_returns(&prices));
    let sigma_l = stdev(&rets, 1)
        .and_then(|sd| sd.checked_mul(Decimal::from(p.lookback as u64).sqrt()?))
        .filter(|s| !s.is_zero());
    let Some(sigma_l) = sigma_l else {
        // Degenerate volatility: the sign of the lookback return still decides an exit.
        if pos && r < Decimal::ZERO {
            return Some(sig(SignalSide::ExitLong, Decimal::ONE, &["tsmom_negative"]));
        }
        return Some(Signal::hold("zero_volatility"));
    };
    let z = r.checked_div(sigma_l)?;
    let scale = Some(p.min_z.max(Decimal::ONE));
    if !pos && z >= p.min_z && z > Decimal::ZERO {
        let excess = z.checked_sub(p.min_z)?;
        return Some(sig(
            SignalSide::EnterLong,
            unit_ratio(excess, scale),
            &["tsmom_positive"],
        ));
    }
    if pos && z < Decimal::ZERO {
        return Some(sig(
            SignalSide::ExitLong,
            unit_ratio(-z, scale),
            &["tsmom_negative"],
        ));
    }
    Some(no_setup())
}

// ---------------------------------------------------------------------------------------------
// MACD + ADX
// ---------------------------------------------------------------------------------------------

/// Parameters for [`macd_adx_trend`]. Defaults MACD 12/26/9, ADX(14) >= 25.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacdAdxParams {
    pub fast: usize,
    pub slow: usize,
    pub signal: usize,
    pub adx_period: usize,
    pub adx_min: Decimal,
}

impl Default for MacdAdxParams {
    fn default() -> Self {
        Self {
            fast: 12,
            slow: 26,
            signal: 9,
            adx_period: 14,
            adx_min: Decimal::from(25),
        }
    }
}

/// MACD histogram filtered by ADX (Appel, MACD; Wilder, 1978, ADX with the "25 = trending"
/// convention).
///
/// Rule: enter when the MACD histogram is > 0 and ADX >= `adx_min`; exit when the histogram is < 0
/// (no ADX condition on the exit). A positive histogram with weak ADX is `Hold` with
/// `trend_too_weak`. Needs about `slow + signal - 1` bars for the histogram and `2 * adx_period`
/// for ADX (34 and 28 at the defaults). Strength: `histogram / ATR(14)` (entry) or
/// `-histogram / ATR(14)` (exit), capped at 1. Reasons: `macd_hist_positive`,
/// `macd_hist_negative`.
pub fn macd_adx_trend(bars: &[Bar], p: &MacdAdxParams, position_open: bool) -> Signal {
    if p.fast == 0 || p.slow == 0 || p.signal == 0 || p.adx_period == 0 || p.fast >= p.slow {
        return invalid_params();
    }
    macd_adx_eval(bars, p, position_open).unwrap_or_else(insufficient)
}

fn macd_adx_eval(bars: &[Bar], p: &MacdAdxParams, pos: bool) -> Option<Signal> {
    let cl = closes(bars);
    let m = macd(&cl, p.fast, p.slow, p.signal)?;
    if pos {
        // Exits never depend on ADX, so a still-undefined ADX cannot block them.
        if m.histogram < Decimal::ZERO {
            return Some(sig(
                SignalSide::ExitLong,
                unit_ratio(-m.histogram, atr_scale(bars)),
                &["macd_hist_negative"],
            ));
        }
        return Some(no_setup());
    }
    if m.histogram > Decimal::ZERO {
        let a = adx(bars, p.adx_period)?;
        if a.adx < p.adx_min {
            return Some(Signal::hold("trend_too_weak"));
        }
        return Some(sig(
            SignalSide::EnterLong,
            unit_ratio(m.histogram, atr_scale(bars)),
            &["macd_hist_positive"],
        ));
    }
    Some(no_setup())
}

// ---------------------------------------------------------------------------------------------
// Test support shared by the signal modules
// ---------------------------------------------------------------------------------------------

#[cfg(test)]
pub(crate) mod testutil {
    use super::super::{Signal, SignalSide};
    use chrono::{Duration, TimeZone, Utc};
    use market::Bar;
    use proptest::prelude::*;
    use rust_decimal::Decimal;
    use rust_decimal_macros::dec;

    /// Bars with high = close * 1.002, low = close * 0.998 (so typical price == close), fixed
    /// start 2026-11-20T15:00:00Z + i minutes. Missing volumes default to 1000.
    pub fn bars_vol(closes: &[Decimal], vols: &[i64]) -> Vec<Bar> {
        let t0 = Utc
            .with_ymd_and_hms(2026, 11, 20, 15, 0, 0)
            .single()
            .unwrap_or_default();
        closes
            .iter()
            .enumerate()
            .map(|(i, c)| Bar {
                bar: i as u32,
                start: t0 + Duration::minutes(i as i64),
                open: *c,
                high: *c * dec!(1.002),
                low: *c * dec!(0.998),
                close: *c,
                volume: vols.get(i).copied().unwrap_or(1000),
            })
            .collect()
    }

    pub fn bars(closes: &[Decimal]) -> Vec<Bar> {
        bars_vol(closes, &[])
    }

    pub fn scale(bars: &[Bar], k: Decimal) -> Vec<Bar> {
        bars.iter()
            .map(|b| Bar {
                open: b.open * k,
                high: b.high * k,
                low: b.low * k,
                close: b.close * k,
                ..b.clone()
            })
            .collect()
    }

    /// `n` closes: `start + step * i`.
    pub fn ramp(start: Decimal, step: Decimal, n: usize) -> Vec<Decimal> {
        (0..n)
            .map(|i| start + step * Decimal::from(i as u64))
            .collect()
    }

    /// `n` alternating closes 100, 100.1, 100, ... (tiny noise around 100).
    pub fn wiggle(n: usize) -> Vec<Decimal> {
        (0..n)
            .map(|i| dec!(100) + dec!(0.1) * Decimal::from((i % 2) as u64))
            .collect()
    }

    /// Random-walk closes in cents, 0..max_len points, always positive.
    pub fn arb_closes(max_len: usize) -> impl Strategy<Value = Vec<Decimal>> {
        prop::collection::vec(-80i64..=80, 0..max_len).prop_map(|steps| {
            let mut px = 10_000i64;
            steps
                .into_iter()
                .map(|s| {
                    px = (px + s).max(100);
                    Decimal::new(px, 2)
                })
                .collect()
        })
    }

    pub fn arb_bars(max_len: usize) -> impl Strategy<Value = Vec<Bar>> {
        (
            arb_closes(max_len),
            prop::collection::vec(0i64..5000, max_len),
        )
            .prop_map(|(c, v)| bars_vol(&c, &v))
    }

    pub fn arb_k() -> impl Strategy<Value = Decimal> {
        prop_oneof![Just(dec!(2)), Just(dec!(5)), Just(dec!(10))]
    }

    /// Universal output invariants.
    pub fn check(s: &Signal) {
        assert!(
            s.strength >= Decimal::ZERO && s.strength <= Decimal::ONE,
            "{s:?}"
        );
        if s.side == SignalSide::Hold {
            assert_eq!(s.strength, Decimal::ZERO, "{s:?}");
        }
        assert!(!s.reason_codes.is_empty(), "{s:?}");
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::*;
    use super::*;
    use proptest::prelude::*;
    use rust_decimal_macros::dec;

    fn side(s: &Signal) -> SignalSide {
        s.side
    }

    // ---- ma_crossover --------------------------------------------------------------------

    fn ma_params() -> MaCrossoverParams {
        MaCrossoverParams { fast: 2, slow: 5 }
    }

    #[test]
    fn ma_cross_up_enters_and_cross_down_exits() {
        let mut up = vec![dec!(10); 7];
        up.push(dec!(12));
        let s = ma_crossover(&bars(&up), &ma_params(), false);
        assert_eq!(s.side, SignalSide::EnterLong);
        assert_eq!(s.reason_codes, vec!["ma_cross_up"]);
        assert!(s.strength > Decimal::ZERO);

        let mut down = vec![dec!(10); 7];
        down.push(dec!(8));
        let s = ma_crossover(&bars(&down), &ma_params(), true);
        assert_eq!(s.side, SignalSide::ExitLong);
        assert_eq!(s.reason_codes, vec!["ma_cross_down"]);
    }

    #[test]
    fn ma_cross_holds_when_flat_wrong_state_or_short() {
        let flat = bars(&[dec!(10); 10]);
        assert_eq!(
            ma_crossover(&flat, &ma_params(), false).reason_codes,
            vec![NO_SETUP]
        );
        let mut up = vec![dec!(10); 7];
        up.push(dec!(12));
        // Already long: a cross up is not an entry.
        assert_eq!(
            side(&ma_crossover(&bars(&up), &ma_params(), true)),
            SignalSide::Hold
        );
        let short = bars(&[dec!(10), dec!(11), dec!(12)]);
        assert_eq!(
            ma_crossover(&short, &ma_params(), false).reason_codes,
            vec!["insufficient_bars"]
        );
        assert_eq!(
            ma_crossover(&short, &MaCrossoverParams { fast: 5, slow: 2 }, false).reason_codes,
            vec!["invalid_params"]
        );
        assert_eq!(
            ma_crossover(&[], &MaCrossoverParams::default(), false).side,
            SignalSide::Hold
        );
    }

    // ---- donchian_breakout ---------------------------------------------------------------

    fn don_params() -> DonchianParams {
        DonchianParams {
            entry_period: 5,
            exit_period: 3,
        }
    }

    #[test]
    fn donchian_enter_exit_hold_insufficient() {
        let mut c = vec![dec!(100); 6];
        c.push(dec!(105));
        let s = donchian_breakout(&bars(&c), &don_params(), false);
        assert_eq!(s.side, SignalSide::EnterLong);
        assert_eq!(s.reason_codes, vec!["donchian_breakout_high"]);
        assert_eq!(s.strength, Decimal::ONE); // 4.8 above the channel vs ATR 0.4 -> capped

        let mut c = vec![dec!(100); 6];
        c.push(dec!(95));
        let s = donchian_breakout(&bars(&c), &don_params(), true);
        assert_eq!(s.side, SignalSide::ExitLong);
        assert_eq!(s.reason_codes, vec!["donchian_breakdown_low"]);

        let flat = bars(&[dec!(100); 8]);
        assert_eq!(
            donchian_breakout(&flat, &don_params(), false).side,
            SignalSide::Hold
        );
        assert_eq!(
            donchian_breakout(&flat, &don_params(), true).side,
            SignalSide::Hold
        );
        assert_eq!(
            donchian_breakout(&flat[..3], &don_params(), false).reason_codes,
            vec!["insufficient_bars"]
        );
    }

    #[test]
    fn donchian_excludes_the_current_bar_from_the_channel() {
        // Close equals the prior high exactly: not a breakout.
        let mut c = bars(&[dec!(100); 6]);
        let prior_high = c[0].high;
        if let Some(last) = c.last_mut() {
            last.close = prior_high;
        }
        assert_eq!(
            donchian_breakout(&c, &don_params(), false).side,
            SignalSide::Hold
        );
    }

    // ---- opening_range_breakout ----------------------------------------------------------

    fn orb_params() -> OrbParams {
        OrbParams {
            range_bars: 3,
            min_rel_volume: dec!(1.5),
            rvol_period: 20,
        }
    }

    #[test]
    fn orb_enter_needs_volume() {
        let c = [dec!(100), dec!(100), dec!(100), dec!(102)];
        let hi = bars_vol(&c, &[1000, 1000, 1000, 3000]);
        let s = opening_range_breakout(&hi, &orb_params(), false);
        assert_eq!(s.side, SignalSide::EnterLong);
        assert_eq!(s.reason_codes, vec!["orb_breakout_high"]);

        let lo = bars_vol(&c, &[1000, 1000, 1000, 1000]);
        let s = opening_range_breakout(&lo, &orb_params(), false);
        assert_eq!(s.side, SignalSide::Hold);
        assert_eq!(s.reason_codes, vec!["orb_low_relative_volume"]);
    }

    #[test]
    fn orb_exit_hold_insufficient() {
        let down = bars(&[dec!(100), dec!(100), dec!(100), dec!(98)]);
        let s = opening_range_breakout(&down, &orb_params(), true);
        assert_eq!(s.side, SignalSide::ExitLong);
        assert_eq!(s.reason_codes, vec!["orb_breakdown_low"]);
        let inside = bars(&[dec!(100), dec!(100), dec!(100), dec!(100)]);
        assert_eq!(
            opening_range_breakout(&inside, &orb_params(), false).side,
            SignalSide::Hold
        );
        assert_eq!(
            opening_range_breakout(&inside, &orb_params(), true).side,
            SignalSide::Hold
        );
        assert_eq!(
            opening_range_breakout(&inside[..3], &orb_params(), false).reason_codes,
            vec!["insufficient_bars"]
        );
    }

    // ---- time_series_momentum ------------------------------------------------------------

    fn tsmom_params() -> TsMomParams {
        TsMomParams {
            lookback: 5,
            min_z: Decimal::ONE,
        }
    }

    #[test]
    fn tsmom_enter_exit_hold_insufficient() {
        let up = bars(&ramp(dec!(100), dec!(1), 6));
        let s = time_series_momentum(&up, &tsmom_params(), false);
        assert_eq!(s.side, SignalSide::EnterLong);
        assert_eq!(s.reason_codes, vec!["tsmom_positive"]);
        assert_eq!(s.strength, Decimal::ONE);

        let down = bars(&ramp(dec!(100), dec!(-1), 6));
        let s = time_series_momentum(&down, &tsmom_params(), true);
        assert_eq!(s.side, SignalSide::ExitLong);
        assert_eq!(s.reason_codes, vec!["tsmom_negative"]);
        // Falling while flat or rising while long is nothing to do.
        assert_eq!(
            time_series_momentum(&down, &tsmom_params(), false).side,
            SignalSide::Hold
        );
        assert_eq!(
            time_series_momentum(&up, &tsmom_params(), true).side,
            SignalSide::Hold
        );

        let flat = bars(&[dec!(100); 6]);
        assert_eq!(
            time_series_momentum(&flat, &tsmom_params(), false).reason_codes,
            vec!["zero_volatility"]
        );
        assert_eq!(
            time_series_momentum(&up[..4], &tsmom_params(), false).reason_codes,
            vec!["insufficient_bars"]
        );
        assert_eq!(
            time_series_momentum(
                &up,
                &TsMomParams {
                    lookback: 1,
                    min_z: dec!(1)
                },
                false
            )
            .reason_codes,
            vec!["invalid_params"]
        );
    }

    #[test]
    fn tsmom_below_threshold_holds() {
        let up = bars(&ramp(dec!(100), dec!(1), 6));
        let p = TsMomParams {
            lookback: 5,
            min_z: dec!(1000),
        };
        assert_eq!(
            time_series_momentum(&up, &p, false).reason_codes,
            vec![NO_SETUP]
        );
    }

    // ---- macd_adx_trend ------------------------------------------------------------------

    fn macd_params() -> MacdAdxParams {
        MacdAdxParams {
            fast: 3,
            slow: 6,
            signal: 3,
            adx_period: 5,
            adx_min: dec!(25),
        }
    }

    fn quad(sign: i64, n: usize) -> Vec<Decimal> {
        (0..n)
            .map(|i| {
                let i = Decimal::from(i as u64);
                dec!(200) + Decimal::from(sign) * dec!(0.05) * i * i
            })
            .collect()
    }

    #[test]
    fn macd_adx_enter_exit_hold_insufficient() {
        let up = bars(&quad(1, 40));
        let s = macd_adx_trend(&up, &macd_params(), false);
        assert_eq!(s.side, SignalSide::EnterLong, "{s:?}");
        assert_eq!(s.reason_codes, vec!["macd_hist_positive"]);

        let weak = MacdAdxParams {
            adx_min: dec!(101),
            ..macd_params()
        };
        assert_eq!(
            macd_adx_trend(&up, &weak, false).reason_codes,
            vec!["trend_too_weak"]
        );

        let down = bars(&quad(-1, 40));
        let s = macd_adx_trend(&down, &macd_params(), true);
        assert_eq!(s.side, SignalSide::ExitLong, "{s:?}");
        assert_eq!(s.reason_codes, vec!["macd_hist_negative"]);

        let flat = bars(&[dec!(100); 40]);
        assert_eq!(
            macd_adx_trend(&flat, &macd_params(), false).side,
            SignalSide::Hold
        );
        assert_eq!(
            macd_adx_trend(&flat, &macd_params(), true).side,
            SignalSide::Hold
        );
        assert_eq!(
            macd_adx_trend(&up[..8], &macd_params(), false).reason_codes,
            vec!["insufficient_bars"]
        );
        assert_eq!(
            macd_adx_trend(
                &up,
                &MacdAdxParams {
                    fast: 9,
                    ..macd_params()
                },
                false
            )
            .reason_codes,
            vec!["invalid_params"]
        );
    }

    // ---- review fixes --------------------------------------------------------------------

    #[test]
    fn macd_exit_does_not_need_adx() {
        // MACD(3,6,3) is defined by bar 8, but ADX(20) needs 39 bars: the exit must still fire.
        let p = MacdAdxParams {
            adx_period: 20,
            ..macd_params()
        };
        let down = bars(&quad(-1, 20));
        assert!(adx(&down, 20).is_none());
        let s = macd_adx_trend(&down, &p, true);
        assert_eq!(s.side, SignalSide::ExitLong, "{s:?}");
        // Entry still needs ADX.
        let up = bars(&quad(1, 20));
        assert_eq!(
            macd_adx_trend(&up, &p, false).reason_codes,
            vec!["insufficient_bars"]
        );
    }

    #[test]
    fn tsmom_exit_survives_zero_volatility() {
        // Equal -50% returns: stdev is exactly zero, return is negative.
        let c = [
            dec!(100),
            dec!(50),
            dec!(25),
            dec!(12.5),
            dec!(6.25),
            dec!(3.125),
        ];
        let b = bars(&c);
        let s = time_series_momentum(&b, &tsmom_params(), true);
        assert_eq!(s.side, SignalSide::ExitLong, "{s:?}");
        assert_eq!(
            time_series_momentum(&b, &tsmom_params(), false).reason_codes,
            vec!["zero_volatility"]
        );
    }

    #[test]
    fn orb_relative_volume_excludes_the_current_bar() {
        // Prior mean 1000, current 1500: prior-baseline rvol is 1.5 (meets the filter). The
        // inclusive mean would give 1500 / 1125 = 1.33 and wrongly reject it.
        let c = [dec!(100), dec!(100), dec!(100), dec!(102)];
        let b = bars_vol(&c, &[1000, 1000, 1000, 1500]);
        let s = opening_range_breakout(&b, &orb_params(), false);
        assert_eq!(s.side, SignalSide::EnterLong, "{s:?}");
    }

    #[test]
    fn huge_periods_do_not_panic() {
        let b = bars(&ramp(dec!(100), dec!(1), 40));
        let m = usize::MAX;
        for pos in [false, true] {
            check(&ma_crossover(
                &b,
                &MaCrossoverParams { fast: 2, slow: m },
                pos,
            ));
            check(&donchian_breakout(
                &b,
                &DonchianParams {
                    entry_period: m,
                    exit_period: 3,
                },
                pos,
            ));
            check(&donchian_breakout(
                &b,
                &DonchianParams {
                    entry_period: 3,
                    exit_period: m,
                },
                pos,
            ));
            check(&opening_range_breakout(
                &b,
                &OrbParams {
                    range_bars: m,
                    ..OrbParams::default()
                },
                pos,
            ));
            check(&opening_range_breakout(
                &b,
                &OrbParams {
                    rvol_period: m,
                    range_bars: 3,
                    ..OrbParams::default()
                },
                pos,
            ));
            check(&time_series_momentum(
                &b,
                &TsMomParams {
                    lookback: m,
                    min_z: dec!(1),
                },
                pos,
            ));
            check(&macd_adx_trend(
                &b,
                &MacdAdxParams {
                    slow: m,
                    ..MacdAdxParams::default()
                },
                pos,
            ));
            check(&macd_adx_trend(
                &b,
                &MacdAdxParams {
                    adx_period: m,
                    ..MacdAdxParams::default()
                },
                pos,
            ));
        }
    }

    // ---- properties ----------------------------------------------------------------------

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn trend_outputs_are_well_formed(b in arb_bars(90), pos in any::<bool>()) {
            check(&ma_crossover(&b, &MaCrossoverParams::default(), pos));
            check(&donchian_breakout(&b, &DonchianParams::default(), pos));
            check(&opening_range_breakout(&b, &OrbParams::default(), pos));
            check(&time_series_momentum(&b, &TsMomParams::default(), pos));
            check(&macd_adx_trend(&b, &MacdAdxParams::default(), pos));
        }

        #[test]
        fn trend_signals_are_scale_free(b in arb_bars(90), pos in any::<bool>(), k in arb_k()) {
            let s = scale(&b, k);
            prop_assert_eq!(
                ma_crossover(&b, &MaCrossoverParams::default(), pos).side,
                ma_crossover(&s, &MaCrossoverParams::default(), pos).side
            );
            prop_assert_eq!(
                donchian_breakout(&b, &DonchianParams::default(), pos).side,
                donchian_breakout(&s, &DonchianParams::default(), pos).side
            );
            prop_assert_eq!(
                opening_range_breakout(&b, &OrbParams::default(), pos).side,
                opening_range_breakout(&s, &OrbParams::default(), pos).side
            );
            prop_assert_eq!(
                time_series_momentum(&b, &TsMomParams::default(), pos).side,
                time_series_momentum(&s, &TsMomParams::default(), pos).side
            );
            prop_assert_eq!(
                macd_adx_trend(&b, &MacdAdxParams::default(), pos).side,
                macd_adx_trend(&s, &MacdAdxParams::default(), pos).side
            );
        }

        #[test]
        fn entries_only_when_flat_and_exits_only_when_long(b in arb_bars(90), pos in any::<bool>()) {
            let all = [
                ma_crossover(&b, &MaCrossoverParams::default(), pos),
                donchian_breakout(&b, &DonchianParams::default(), pos),
                opening_range_breakout(&b, &OrbParams::default(), pos),
                time_series_momentum(&b, &TsMomParams::default(), pos),
                macd_adx_trend(&b, &MacdAdxParams::default(), pos),
            ];
            for s in &all {
                if pos { prop_assert_ne!(s.side, SignalSide::EnterLong); }
                else { prop_assert_ne!(s.side, SignalSide::ExitLong); }
            }
        }
    }
}
