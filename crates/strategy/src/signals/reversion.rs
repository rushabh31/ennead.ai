//! Mean-reversion signals (long-only: oversold setups enter, the "short" side only ever exits).
//!
//! Same conventions as [`super::trend`]: `position_open == false` evaluates only the entry rule,
//! `true` only the exit rule; warmup returns `Hold` with `insufficient_bars`; bad parameters
//! return `Hold` with `invalid_params`; strength is in [0, 1] and `Hold` is 0; reason codes are
//! sorted snake_case strings.
//!
//! Mean reversion is only a sensible bet in a ranging market. These rules do not check the
//! regime themselves; wrap them with [`super::ensemble::regime_gated`].
use features::stats::descriptive::rolling_zscore;
use features::stats::timeseries::ou_half_life;
use features::ta::closes;
use features::ta::latest;
use features::ta::momentum::rsi;
use features::ta::volatility::bollinger_series;
use features::ta::volume::vwap_deviation_bp_series;
use market::Bar;
use rust_decimal::Decimal;

use super::trend::{insufficient, invalid_params, sig, unit_ratio, NO_SETUP};
use super::{Signal, SignalSide};

fn no_setup() -> Signal {
    Signal::hold(NO_SETUP)
}

// ---------------------------------------------------------------------------------------------
// RSI + Bollinger
// ---------------------------------------------------------------------------------------------

/// Parameters for [`rsi_bollinger_reversion`]. Defaults: RSI(14) 30/70 (Wilder, 1978) and
/// Bollinger(20, 2) (Bollinger, 2001).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RsiBollingerParams {
    pub rsi_period: usize,
    pub rsi_oversold: Decimal,
    pub rsi_overbought: Decimal,
    pub bb_period: usize,
    pub bb_k: Decimal,
}

impl Default for RsiBollingerParams {
    fn default() -> Self {
        Self {
            rsi_period: 14,
            rsi_oversold: Decimal::from(30),
            rsi_overbought: Decimal::from(70),
            bb_period: 20,
            bb_k: Decimal::from(2),
        }
    }
}

/// RSI plus Bollinger-band reversion (Wilder, *New Concepts in Technical Trading Systems*, 1978;
/// Bollinger, *Bollinger on Bollinger Bands*, 2001; short-horizon reversal evidence in Jegadeesh,
/// 1990 and Lehmann, 1990).
///
/// Enter when `RSI < rsi_oversold` and `close <= lower band`. Exit when `close >= middle band`
/// or `RSI > rsi_overbought`. Needs `max(rsi_period + 1, bb_period)` bars. Strength: entry
/// `(rsi_oversold - RSI) / rsi_oversold`; exit the larger of `(RSI - rsi_overbought) /
/// (100 - rsi_overbought)` and `(close - middle) / (upper - middle)`; capped at 1.
/// Reasons: `rsi_oversold`, `below_lower_band`, `at_middle_band`, `rsi_overbought`.
///
/// The current bar is included in the Bollinger bands it is compared against (the conventional
/// definition). On the exit path either leg alone suffices, so a missing RSI never blocks a
/// `close >= middle` exit (and a missing band never blocks an RSI exit).
pub fn rsi_bollinger_reversion(
    bars: &[Bar],
    p: &RsiBollingerParams,
    position_open: bool,
) -> Signal {
    if p.rsi_period == 0 || p.bb_period == 0 || p.bb_k <= Decimal::ZERO {
        return invalid_params();
    }
    let Some(rsi_need) = p.rsi_period.checked_add(1) else {
        return invalid_params();
    };
    if bars.len() < rsi_need.max(p.bb_period) {
        return insufficient();
    }
    rsi_bb_eval(bars, p, position_open).unwrap_or_else(insufficient)
}

fn rsi_bb_eval(bars: &[Bar], p: &RsiBollingerParams, pos: bool) -> Option<Signal> {
    let cl = closes(bars);
    let close = *cl.last()?;
    let r = rsi(&cl, p.rsi_period);
    let bands = bollinger_series(&cl, p.bb_period, p.bb_k).latest();
    if !pos {
        // Entry needs both indicators.
        let (r, (lower, _, _)) = (r?, bands?);
        if r < p.rsi_oversold && close <= lower {
            let strength = unit_ratio(p.rsi_oversold.checked_sub(r)?, Some(p.rsi_oversold));
            return Some(sig(
                SignalSide::EnterLong,
                strength,
                &["below_lower_band", "rsi_oversold"],
            ));
        }
        return Some(no_setup());
    }
    // Exit: either leg alone is enough, so a missing indicator never blocks the other.
    let hundred = Decimal::ONE_HUNDRED;
    let mut codes = Vec::new();
    let mut strength = Decimal::ZERO;
    if let Some((_, middle, upper)) = bands {
        if close >= middle {
            codes.push("at_middle_band");
            let s = unit_ratio(close.checked_sub(middle)?, Some(upper.checked_sub(middle)?));
            strength = strength.max(s);
        }
    }
    if let Some(r) = r {
        if r > p.rsi_overbought {
            codes.push("rsi_overbought");
            let s = unit_ratio(
                r.checked_sub(p.rsi_overbought)?,
                Some(hundred.checked_sub(p.rsi_overbought)?),
            );
            strength = strength.max(s);
        }
    }
    if codes.is_empty() {
        return Some(no_setup());
    }
    Some(sig(SignalSide::ExitLong, strength, &codes))
}

// ---------------------------------------------------------------------------------------------
// VWAP reversion
// ---------------------------------------------------------------------------------------------

/// Parameters for [`vwap_reversion`].
///
/// `entry_bp` (30) has no literature-standard value: it is a configurable intraday threshold, in
/// basis points below session VWAP. `exit_bp` 0 exits at VWAP. `min_bars` (5) is the warmup
/// before the session VWAP is trusted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VwapReversionParams {
    pub entry_bp: Decimal,
    pub exit_bp: Decimal,
    pub min_bars: usize,
}

impl Default for VwapReversionParams {
    fn default() -> Self {
        Self {
            entry_bp: Decimal::from(30),
            exit_bp: Decimal::ZERO,
            min_bars: 5,
        }
    }
}

/// Session-VWAP reversion. VWAP as the intraday fair-value anchor follows Berkowitz, Logue and
/// Noser, 1988 (J. Finance) and the practitioner use in Zarattini and Aziz, 2023, SSRN 4631351
/// (who trade it as a trend anchor, so this mean-reversion use is an assumption, not a result
/// from that paper).
///
/// With `dev = (close - VWAP) / VWAP * 10000` (bp, session VWAP over the whole slice, which must
/// start at the session open): enter when `dev <= -entry_bp`; exit when `dev >= exit_bp`.
/// Needs `min_bars` bars. Strength: entry `(-dev - entry_bp) / entry_bp`; exit
/// `(dev - exit_bp) / entry_bp`; capped at 1. Reasons: `below_vwap`, `back_at_vwap`.
/// The current bar is included in the session VWAP it is compared against (conventional).
pub fn vwap_reversion(bars: &[Bar], p: &VwapReversionParams, position_open: bool) -> Signal {
    if p.entry_bp <= Decimal::ZERO {
        return invalid_params();
    }
    if bars.len() < p.min_bars.max(1) {
        return insufficient();
    }
    vwap_eval(bars, p, position_open).unwrap_or_else(insufficient)
}

fn vwap_eval(bars: &[Bar], p: &VwapReversionParams, pos: bool) -> Option<Signal> {
    let dev = latest(&vwap_deviation_bp_series(bars))?;
    if !pos && dev <= -p.entry_bp {
        let excess = (-dev).checked_sub(p.entry_bp)?;
        return Some(sig(
            SignalSide::EnterLong,
            unit_ratio(excess, Some(p.entry_bp)),
            &["below_vwap"],
        ));
    }
    if pos && dev >= p.exit_bp {
        let excess = dev.checked_sub(p.exit_bp)?;
        return Some(sig(
            SignalSide::ExitLong,
            unit_ratio(excess, Some(p.entry_bp)),
            &["back_at_vwap"],
        ));
    }
    Some(no_setup())
}

// ---------------------------------------------------------------------------------------------
// Z-score reversion
// ---------------------------------------------------------------------------------------------

/// Parameters for [`zscore_reversion`]. Defaults: 20-bar window, enter at `z <= -2`, exit at
/// `z >= -0.5`, no half-life gate.
///
/// `half_life_bars = Some((min, max))` additionally requires the Ornstein-Uhlenbeck half-life of
/// the whole supplied close series to lie in `[min, max]` bars before an entry (exits are never
/// blocked by the gate).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZScoreParams {
    pub period: usize,
    pub entry_z: Decimal,
    pub exit_z: Decimal,
    pub half_life_bars: Option<(Decimal, Decimal)>,
}

impl Default for ZScoreParams {
    fn default() -> Self {
        Self {
            period: 20,
            entry_z: Decimal::from(2),
            exit_z: Decimal::new(5, 1),
            half_life_bars: None,
        }
    }
}

/// Rolling z-score reversion (Chan, *Algorithmic Trading*, 2013, ch. 2, for the z-score entry and
/// the OU half-life as a feasibility check; Uhlenbeck and Ornstein, 1930).
///
/// `z = (close - mean) / stdev` over the last `period` closes (population stdev, including the
/// current close, so `|z| <= (period - 1) / sqrt(period)`: a 5-bar window cannot reach 2).
/// Enter when `z <= -entry_z`; exit when `z >= -exit_z`. Needs `period` bars. A flat window
/// (zero stdev) has no z-score and returns `insufficient_bars`. Strength: entry
/// `(-z - entry_z) / entry_z`, exit `(z + exit_z) / entry_z`, capped at 1.
/// The current close is part of the window mean and stdev it is scored against (conventional).
/// While long, a flat window (no z-score) counts as `z = 0`, so the exit can still fire.
/// Reasons: `zscore_oversold`, `zscore_reverted`; gate failures return `Hold` with
/// `half_life_out_of_range` or `half_life_unavailable`.
pub fn zscore_reversion(bars: &[Bar], p: &ZScoreParams, position_open: bool) -> Signal {
    if p.period < 2 || p.entry_z <= Decimal::ZERO {
        return invalid_params();
    }
    if bars.len() < p.period {
        return insufficient();
    }
    z_eval(bars, p, position_open).unwrap_or_else(insufficient)
}

fn z_eval(bars: &[Bar], p: &ZScoreParams, pos: bool) -> Option<Signal> {
    let cl = closes(bars);
    let Some(z) = latest(&rolling_zscore(&cl, p.period)) else {
        // A flat window has no z-score. While long, treat it as z = 0 (close == mean), so the
        // exit at `z >= -exit_z` can still fire.
        if pos && p.exit_z >= Decimal::ZERO {
            return Some(sig(
                SignalSide::ExitLong,
                unit_ratio(p.exit_z, Some(p.entry_z)),
                &["zscore_reverted"],
            ));
        }
        return None;
    };
    if !pos && z <= -p.entry_z {
        if let Some((lo, hi)) = p.half_life_bars {
            match ou_half_life(&cl) {
                None => return Some(Signal::hold("half_life_unavailable")),
                Some(h) if h < lo || h > hi => return Some(Signal::hold("half_life_out_of_range")),
                Some(_) => {}
            }
        }
        let excess = (-z).checked_sub(p.entry_z)?;
        return Some(sig(
            SignalSide::EnterLong,
            unit_ratio(excess, Some(p.entry_z)),
            &["zscore_oversold"],
        ));
    }
    if pos && z >= -p.exit_z {
        let excess = z.checked_add(p.exit_z)?;
        return Some(sig(
            SignalSide::ExitLong,
            unit_ratio(excess, Some(p.entry_z)),
            &["zscore_reverted"],
        ));
    }
    Some(no_setup())
}

#[cfg(test)]
mod tests {
    use super::super::trend::testutil::*;
    use super::*;
    use proptest::prelude::*;
    use rust_decimal_macros::dec;

    fn with_last(n_wiggle: usize, last: Decimal) -> Vec<Bar> {
        let mut c = wiggle(n_wiggle);
        c.push(last);
        bars(&c)
    }

    // ---- rsi_bollinger_reversion ---------------------------------------------------------

    #[test]
    fn rsi_bb_enters_on_sharp_drop() {
        let b = with_last(24, dec!(90));
        let s = rsi_bollinger_reversion(&b, &RsiBollingerParams::default(), false);
        assert_eq!(s.side, SignalSide::EnterLong, "{s:?}");
        assert_eq!(s.reason_codes, vec!["below_lower_band", "rsi_oversold"]);
        assert!(s.strength > dec!(0.5));
        // Already long: no entry.
        assert_eq!(
            rsi_bollinger_reversion(&b, &RsiBollingerParams::default(), true).side,
            SignalSide::Hold
        );
    }

    #[test]
    fn rsi_bb_exits_on_rebound_and_holds_otherwise() {
        let b = with_last(24, dec!(110));
        let s = rsi_bollinger_reversion(&b, &RsiBollingerParams::default(), true);
        assert_eq!(s.side, SignalSide::ExitLong, "{s:?}");
        assert!(s.reason_codes.contains(&"at_middle_band".to_string()));
        assert!(s.reason_codes.contains(&"rsi_overbought".to_string()));
        // Flat market, flat state: nothing to do. Not an entry either.
        let calm = bars(&wiggle(30));
        assert_eq!(
            rsi_bollinger_reversion(&calm, &RsiBollingerParams::default(), false).reason_codes,
            vec![NO_SETUP]
        );
    }

    #[test]
    fn rsi_bb_insufficient_and_invalid() {
        let b = bars(&wiggle(10));
        assert_eq!(
            rsi_bollinger_reversion(&b, &RsiBollingerParams::default(), false).reason_codes,
            vec!["insufficient_bars"]
        );
        let p = RsiBollingerParams {
            rsi_period: 0,
            ..RsiBollingerParams::default()
        };
        assert_eq!(
            rsi_bollinger_reversion(&b, &p, false).reason_codes,
            vec!["invalid_params"]
        );
    }

    // ---- vwap_reversion ------------------------------------------------------------------

    #[test]
    fn vwap_enter_exit_hold_insufficient() {
        let mut c = vec![dec!(100); 9];
        c.push(dec!(99.5)); // VWAP 99.95, deviation about -45 bp
        let s = vwap_reversion(&bars(&c), &VwapReversionParams::default(), false);
        assert_eq!(s.side, SignalSide::EnterLong, "{s:?}");
        assert_eq!(s.reason_codes, vec!["below_vwap"]);
        assert!(s.strength > Decimal::ZERO && s.strength < Decimal::ONE);

        let mut c = vec![dec!(100); 9];
        c.push(dec!(100.5));
        let s = vwap_reversion(&bars(&c), &VwapReversionParams::default(), true);
        assert_eq!(s.side, SignalSide::ExitLong);
        assert_eq!(s.reason_codes, vec!["back_at_vwap"]);

        let flat = bars(&[dec!(100); 10]);
        assert_eq!(
            vwap_reversion(&flat, &VwapReversionParams::default(), false).side,
            SignalSide::Hold
        );
        assert_eq!(
            vwap_reversion(&flat[..3], &VwapReversionParams::default(), false).reason_codes,
            vec!["insufficient_bars"]
        );
    }

    // ---- zscore_reversion ----------------------------------------------------------------

    fn z_params() -> ZScoreParams {
        ZScoreParams {
            period: 10,
            ..ZScoreParams::default()
        }
    }

    #[test]
    fn zscore_enter_exit_hold_insufficient() {
        let drop = with_last(9, dec!(90));
        let s = zscore_reversion(&drop, &z_params(), false);
        assert_eq!(s.side, SignalSide::EnterLong, "{s:?}");
        assert_eq!(s.reason_codes, vec!["zscore_oversold"]);

        let back = with_last(9, dec!(100.05));
        let s = zscore_reversion(&back, &z_params(), true);
        assert_eq!(s.side, SignalSide::ExitLong, "{s:?}");
        assert_eq!(s.reason_codes, vec!["zscore_reverted"]);

        assert_eq!(
            zscore_reversion(&back, &z_params(), false).side,
            SignalSide::Hold
        );
        assert_eq!(
            zscore_reversion(&drop, &z_params(), true).side,
            SignalSide::Hold
        );
        assert_eq!(
            zscore_reversion(&drop[..4], &z_params(), false).reason_codes,
            vec!["insufficient_bars"]
        );
        let flat = bars(&[dec!(100); 12]);
        assert_eq!(
            zscore_reversion(&flat, &z_params(), false).side,
            SignalSide::Hold
        );
    }

    #[test]
    fn zscore_half_life_gate() {
        let drop = with_last(9, dec!(90));
        // An impossible window blocks the entry; exits are not gated.
        let blocked = ZScoreParams {
            half_life_bars: Some((dec!(1000), dec!(2000))),
            ..z_params()
        };
        let s = zscore_reversion(&drop, &blocked, false);
        assert_eq!(s.side, SignalSide::Hold);
        assert!(
            s.reason_codes == vec!["half_life_out_of_range"]
                || s.reason_codes == vec!["half_life_unavailable"]
        );
        let back = with_last(9, dec!(100.05));
        assert_eq!(
            zscore_reversion(&back, &blocked, true).side,
            SignalSide::ExitLong
        );
        // A wide window lets a strongly mean-reverting series (+-5 saw-tooth, then a dip) through.
        let mut saw: Vec<Decimal> = (0..29)
            .map(|i| if i % 2 == 0 { dec!(95) } else { dec!(105) })
            .collect();
        saw.push(dec!(80));
        let open = ZScoreParams {
            half_life_bars: Some((dec!(0), dec!(1000))),
            ..z_params()
        };
        let s = zscore_reversion(&bars(&saw), &open, false);
        assert_eq!(s.side, SignalSide::EnterLong, "{s:?}");
    }

    // ---- review fixes --------------------------------------------------------------------

    #[test]
    fn exits_survive_missing_indicators() {
        // Flat series: zero stdev (no z-score) and a degenerate RSI, yet close == middle band.
        let flat = bars(&[dec!(100); 30]);
        let s = rsi_bollinger_reversion(&flat, &RsiBollingerParams::default(), true);
        assert_eq!(s.side, SignalSide::ExitLong, "{s:?}");
        assert!(s.reason_codes.contains(&"at_middle_band".to_string()));
        let s = zscore_reversion(&flat, &z_params(), true);
        assert_eq!(s.side, SignalSide::ExitLong, "{s:?}");
        assert_eq!(s.reason_codes, vec!["zscore_reverted"]);
        // Entries still need a real z-score.
        assert_eq!(
            zscore_reversion(&flat, &z_params(), false).reason_codes,
            vec!["insufficient_bars"]
        );
    }

    #[test]
    fn huge_periods_do_not_panic() {
        let b = bars(&wiggle(40));
        let m = usize::MAX;
        for pos in [false, true] {
            check(&rsi_bollinger_reversion(
                &b,
                &RsiBollingerParams {
                    rsi_period: m,
                    ..RsiBollingerParams::default()
                },
                pos,
            ));
            check(&rsi_bollinger_reversion(
                &b,
                &RsiBollingerParams {
                    bb_period: m,
                    ..RsiBollingerParams::default()
                },
                pos,
            ));
            check(&vwap_reversion(
                &b,
                &VwapReversionParams {
                    min_bars: m,
                    ..VwapReversionParams::default()
                },
                pos,
            ));
            check(&zscore_reversion(
                &b,
                &ZScoreParams {
                    period: m,
                    ..ZScoreParams::default()
                },
                pos,
            ));
        }
    }

    // ---- properties ----------------------------------------------------------------------

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn reversion_outputs_are_well_formed(b in arb_bars(60), pos in any::<bool>()) {
            check(&rsi_bollinger_reversion(&b, &RsiBollingerParams::default(), pos));
            check(&vwap_reversion(&b, &VwapReversionParams::default(), pos));
            check(&zscore_reversion(&b, &ZScoreParams::default(), pos));
            let gated = ZScoreParams { half_life_bars: Some((dec!(1), dec!(30))), ..ZScoreParams::default() };
            check(&zscore_reversion(&b, &gated, pos));
        }

        #[test]
        fn reversion_signals_are_scale_free(b in arb_bars(60), pos in any::<bool>(), k in arb_k()) {
            let s = scale(&b, k);
            prop_assert_eq!(
                rsi_bollinger_reversion(&b, &RsiBollingerParams::default(), pos).side,
                rsi_bollinger_reversion(&s, &RsiBollingerParams::default(), pos).side
            );
            prop_assert_eq!(
                vwap_reversion(&b, &VwapReversionParams::default(), pos).side,
                vwap_reversion(&s, &VwapReversionParams::default(), pos).side
            );
            prop_assert_eq!(
                zscore_reversion(&b, &ZScoreParams::default(), pos).side,
                zscore_reversion(&s, &ZScoreParams::default(), pos).side
            );
        }

        #[test]
        fn reversion_entries_only_when_flat(b in arb_bars(60), pos in any::<bool>()) {
            for s in [
                rsi_bollinger_reversion(&b, &RsiBollingerParams::default(), pos),
                vwap_reversion(&b, &VwapReversionParams::default(), pos),
                zscore_reversion(&b, &ZScoreParams::default(), pos),
            ] {
                if pos { prop_assert_ne!(s.side, SignalSide::EnterLong); }
                else { prop_assert_ne!(s.side, SignalSide::ExitLong); }
            }
        }
    }
}
