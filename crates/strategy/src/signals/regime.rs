//! Market-regime classification and the Bollinger-in-Keltner squeeze release.
//!
//! Both functions are pure over `&[market::Bar]` (oldest first), take no clock and never panic.
use features::stats::timeseries::{hurst_exponent_of_prices, variance_ratio};
use features::ta::closes;
use features::ta::trend::adx;
use features::ta::volatility::{bollinger_series, squeeze_series};
use market::Bar;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use super::trend::{atr_scale, insufficient, invalid_params, sig, unit_ratio, NO_SETUP};
use super::{Signal, SignalSide};

/// Market regime. `Unknown` means there were not enough bars (or the indicators disagreed), and
/// every gate must treat it as "do not trade this setup".
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Regime {
    Trending,
    MeanReverting,
    Random,
    Unknown,
}

impl Regime {
    /// Stable snake_case code, `regime_<name>`.
    pub fn code(self) -> &'static str {
        match self {
            Regime::Trending => "regime_trending",
            Regime::MeanReverting => "regime_mean_reverting",
            Regime::Random => "regime_random",
            Regime::Unknown => "regime_unknown",
        }
    }
}

/// Thresholds for [`classify_regime`].
///
/// | Indicator | Needs | Trending vote | Mean-reverting vote | Else |
/// |---|---|---|---|---|
/// | ADX(14) (Wilder, 1978) | 28 bars | `adx >= 25` | `adx <= 20` | random (neutral) |
/// | Variance ratio VR(4) (Lo and MacKinlay, 1988) | `vr_min_bars` = 60 | `vr >= 1.2` | `vr <= 0.8` | random |
/// | Hurst, R/S (Hurst, 1951) | `hurst_min_bars` = 128 | `h >= 0.65` | `h <= 0.45` | random |
///
/// The Hurst thresholds are deliberately wide of 0.5: R/S is biased upward in small samples (Anis
/// and Lloyd, 1976), and white noise reads roughly 0.55 to 0.6 at a few hundred points. VR and
/// Hurst need far more bars than the 20-bar fixtures offer, so on fixtures the classifier is
/// `Unknown` (ADX itself needs 28). The `*_min_bars` fields are reliability floors above the
/// indicators' bare minimums (VR needs `q + 2` prices, Hurst 65 prices).
#[derive(Debug, Clone, PartialEq)]
pub struct RegimeParams {
    pub adx_period: usize,
    pub adx_trending_min: Decimal,
    pub adx_ranging_max: Decimal,
    pub vr_q: usize,
    pub vr_min_bars: usize,
    pub vr_trending_min: Decimal,
    pub vr_reverting_max: Decimal,
    pub hurst_min_bars: usize,
    pub hurst_trending_min: Decimal,
    pub hurst_reverting_max: Decimal,
}

impl Default for RegimeParams {
    fn default() -> Self {
        Self {
            adx_period: 14,
            adx_trending_min: Decimal::from(25),
            adx_ranging_max: Decimal::from(20),
            vr_q: 4,
            vr_min_bars: 60,
            vr_trending_min: Decimal::new(12, 1),
            vr_reverting_max: Decimal::new(8, 1),
            hurst_min_bars: 128,
            hurst_trending_min: Decimal::new(65, 2),
            hurst_reverting_max: Decimal::new(45, 2),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Vote {
    Trend,
    Revert,
    Neutral,
}

fn vote(value: Decimal, trend_min: Decimal, revert_max: Decimal) -> Vote {
    if value >= trend_min {
        Vote::Trend
    } else if value <= revert_max {
        Vote::Revert
    } else {
        Vote::Neutral
    }
}

/// Classify the regime from ADX, the variance ratio and the Hurst exponent, using whichever
/// indicators have enough bars (see [`RegimeParams`] for thresholds).
///
/// Each available indicator casts one vote (trending, mean-reverting or neutral). A class wins
/// with a strict majority of the available votes (neutral wins as `Random`); a split vote, or no
/// available indicator, is `Unknown`. With only ADX available (28 to 59 bars) ADX decides alone.
/// The reason list names every indicator's vote or why it was unavailable, for example
/// `adx_trending`, `vr_mean_reverting`, `hurst_unavailable_insufficient_bars`, and ends with the
/// regime code. Reasons are in fixed order (adx, vr, hurst, regime), so output is deterministic.
pub fn classify_regime(bars: &[Bar], p: &RegimeParams) -> (Regime, Vec<String>) {
    let mut reasons: Vec<String> = Vec::new();
    let mut votes: Vec<Vote> = Vec::new();
    let note = |name: &str, v: Option<Vote>, reasons: &mut Vec<String>| match v {
        Some(Vote::Trend) => reasons.push(format!("{name}_trending")),
        Some(Vote::Revert) => reasons.push(format!("{name}_mean_reverting")),
        Some(Vote::Neutral) => reasons.push(format!("{name}_neutral")),
        None => reasons.push(format!("{name}_unavailable_insufficient_bars")),
    };

    let adx_vote = if p.adx_period == 0 {
        None
    } else {
        adx(bars, p.adx_period).map(|a| vote(a.adx, p.adx_trending_min, p.adx_ranging_max))
    };
    note("adx", adx_vote, &mut reasons);

    let prices = closes(bars);
    let vr_vote = if bars.len() >= p.vr_min_bars {
        variance_ratio(&prices, p.vr_q).map(|v| vote(v.vr, p.vr_trending_min, p.vr_reverting_max))
    } else {
        None
    };
    note("vr", vr_vote, &mut reasons);

    let hurst_vote = if bars.len() >= p.hurst_min_bars {
        hurst_exponent_of_prices(&prices)
            .map(|h| vote(h, p.hurst_trending_min, p.hurst_reverting_max))
    } else {
        None
    };
    note("hurst", hurst_vote, &mut reasons);

    votes.extend([adx_vote, vr_vote, hurst_vote].into_iter().flatten());
    let n = votes.len();
    let count = |v: Vote| votes.iter().filter(|x| **x == v).count();
    let regime = if n == 0 {
        reasons.push("regime_no_indicators".to_string());
        Regime::Unknown
    } else if count(Vote::Trend) * 2 > n {
        Regime::Trending
    } else if count(Vote::Revert) * 2 > n {
        Regime::MeanReverting
    } else if count(Vote::Neutral) * 2 > n {
        Regime::Random
    } else {
        reasons.push("regime_split_votes".to_string());
        Regime::Unknown
    };
    reasons.push(regime.code().to_string());
    (regime, reasons)
}

// ---------------------------------------------------------------------------------------------
// Squeeze release
// ---------------------------------------------------------------------------------------------

/// Parameters for [`squeeze_release`]. Defaults: Bollinger(20, 2), Keltner(EMA 20, ATR 10, 1.5)
/// (Carter's multiple), squeeze counted if it was on at any of the previous 3 bars.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqueezeParams {
    pub bb_period: usize,
    pub bb_k: Decimal,
    pub kc_ema_period: usize,
    pub kc_atr_period: usize,
    pub kc_mult: Decimal,
    pub lookback: usize,
}

impl Default for SqueezeParams {
    fn default() -> Self {
        Self {
            bb_period: 20,
            bb_k: Decimal::from(2),
            kc_ema_period: 20,
            kc_atr_period: 10,
            kc_mult: Decimal::new(15, 1),
            lookback: 3,
        }
    }
}

/// Volatility-squeeze release (Carter, *Mastering the Trade*, 2005; Bollinger, 2001; Keltner).
///
/// A squeeze is on when the Bollinger bands lie strictly inside the Keltner channels. Rule: enter
/// long when the squeeze was on at any of the previous `lookback` bars, is off on the latest bar,
/// and the latest close is above the upper Bollinger band. A release with the close not above
/// the band (or a close below the lower band) is `Hold`. This signal only enters (exits belong to
/// the trend/ATR rules); with `position_open` it always returns `Hold` (`no_setup`). The band the
/// close is compared against includes the current bar (the conventional definition). Needs about `max(bb_period, kc_ema_period, kc_atr_period) + 1` bars.
/// Strength: `(close - upper band) / ATR(14)`, capped at 1. Reason: `squeeze_release_up`.
pub fn squeeze_release(bars: &[Bar], p: &SqueezeParams, position_open: bool) -> Signal {
    if p.bb_period == 0
        || p.kc_ema_period == 0
        || p.kc_atr_period == 0
        || p.lookback == 0
        || p.bb_k <= Decimal::ZERO
    {
        return invalid_params();
    }
    if position_open {
        return Signal::hold(NO_SETUP);
    }
    squeeze_eval(bars, p).unwrap_or_else(insufficient)
}

fn squeeze_eval(bars: &[Bar], p: &SqueezeParams) -> Option<Signal> {
    let n = bars.len();
    let flags = squeeze_series(
        bars,
        p.bb_period,
        p.bb_k,
        p.kc_ema_period,
        p.kc_atr_period,
        p.kc_mult,
    );
    let now = (*flags.last()?)?;
    let from = n.saturating_sub(p.lookback.saturating_add(1));
    let prior = flags.get(from..n.checked_sub(1)?)?;
    if now || !prior.contains(&Some(true)) {
        return Some(Signal::hold(NO_SETUP));
    }
    let cl = closes(bars);
    let (_, _, upper) = bollinger_series(&cl, p.bb_period, p.bb_k).latest()?;
    let close = *cl.last()?;
    if close > upper {
        return Some(sig(
            SignalSide::EnterLong,
            unit_ratio(close.checked_sub(upper)?, atr_scale(bars)),
            &["squeeze_release_up"],
        ));
    }
    Some(Signal::hold(NO_SETUP))
}

#[cfg(test)]
mod tests {
    use super::super::trend::testutil::*;
    use super::*;
    use proptest::prelude::*;
    use rust_decimal_macros::dec;

    fn saw(n: usize, amp: Decimal) -> Vec<Decimal> {
        (0..n)
            .map(|i| {
                if i % 2 == 0 {
                    dec!(100) - amp
                } else {
                    dec!(100) + amp
                }
            })
            .collect()
    }

    // ---- classify_regime -----------------------------------------------------------------

    #[test]
    fn fixture_length_is_unknown() {
        let (r, why) = classify_regime(
            &bars(&ramp(dec!(100), dec!(1), 20)),
            &RegimeParams::default(),
        );
        assert_eq!(r, Regime::Unknown);
        assert!(why.contains(&"adx_unavailable_insufficient_bars".to_string()));
        assert!(why.contains(&"vr_unavailable_insufficient_bars".to_string()));
        assert!(why.contains(&"hurst_unavailable_insufficient_bars".to_string()));
        assert!(why.contains(&"regime_no_indicators".to_string()));
        assert_eq!(why.last().map(String::as_str), Some("regime_unknown"));
        assert_eq!(
            classify_regime(&[], &RegimeParams::default()).0,
            Regime::Unknown
        );
    }

    #[test]
    fn adx_alone_decides_between_28_and_59_bars() {
        let up = bars(&ramp(dec!(100), dec!(1), 40));
        let (r, why) = classify_regime(&up, &RegimeParams::default());
        assert_eq!(r, Regime::Trending, "{why:?}");
        assert!(why.contains(&"adx_trending".to_string()));

        // Tight saw-tooth with a small drift: no directional movement persists, ADX is low.
        let range = bars(&saw(40, dec!(1)));
        let (r, why) = classify_regime(&range, &RegimeParams::default());
        assert_eq!(r, Regime::MeanReverting, "{why:?}");
        assert!(why.contains(&"adx_mean_reverting".to_string()));
    }

    #[test]
    fn neutral_adx_is_random_and_split_votes_are_unknown() {
        let up = bars(&ramp(dec!(100), dec!(1), 70));
        // Force ADX to vote trending and VR to vote mean-reverting.
        let split = RegimeParams {
            adx_trending_min: dec!(0),
            vr_trending_min: dec!(1000),
            vr_reverting_max: dec!(1000),
            hurst_min_bars: 10_000,
            ..RegimeParams::default()
        };
        let (r, why) = classify_regime(&up, &split);
        assert_eq!(r, Regime::Unknown, "{why:?}");
        assert!(why.contains(&"regime_split_votes".to_string()));

        let neutral = RegimeParams {
            adx_trending_min: dec!(1000),
            adx_ranging_max: dec!(-1),
            hurst_min_bars: 10_000,
            vr_min_bars: 10_000,
            ..RegimeParams::default()
        };
        assert_eq!(classify_regime(&up, &neutral).0, Regime::Random);
    }

    #[test]
    fn long_series_uses_all_three_indicators() {
        let long = bars(&ramp(dec!(100), dec!(0.1), 200));
        let (_, why) = classify_regime(&long, &RegimeParams::default());
        assert!(why
            .iter()
            .any(|w| w.starts_with("adx_") && !w.contains("unavailable")));
        assert!(why
            .iter()
            .any(|w| w.starts_with("vr_") && !w.contains("unavailable")));
        assert!(why.iter().any(|w| w.starts_with("hurst_")));
    }

    // ---- squeeze_release -----------------------------------------------------------------

    fn squeezed(n: usize) -> Vec<Decimal> {
        (0..n)
            .map(|i| dec!(100) + dec!(0.05) * Decimal::from((i % 2) as u64))
            .collect()
    }

    #[test]
    fn squeeze_release_enters_on_upside_break() {
        let mut c = squeezed(40);
        c.push(dec!(103));
        let s = squeeze_release(&bars(&c), &SqueezeParams::default(), false);
        assert_eq!(s.side, SignalSide::EnterLong, "{s:?}");
        assert_eq!(s.reason_codes, vec!["squeeze_release_up"]);
        assert!(s.strength > Decimal::ZERO);
    }

    #[test]
    fn squeeze_release_never_enters_while_long() {
        let mut c = squeezed(40);
        c.push(dec!(103));
        let s = squeeze_release(&bars(&c), &SqueezeParams::default(), true);
        assert_eq!(s.reason_codes, vec![NO_SETUP]);
    }

    #[test]
    fn squeeze_release_huge_lookback_does_not_panic() {
        let b = bars(&squeezed(40));
        let p = SqueezeParams {
            lookback: usize::MAX,
            ..SqueezeParams::default()
        };
        check(&squeeze_release(&b, &p, false));
    }

    #[test]
    fn squeeze_release_holds_without_release_or_upside() {
        // Still squeezed: no release.
        let still = bars(&squeezed(41));
        assert_eq!(
            squeeze_release(&still, &SqueezeParams::default(), false).reason_codes,
            vec![NO_SETUP]
        );
        // Downside release: close under the lower band is not a long entry.
        let mut c = squeezed(40);
        c.push(dec!(97));
        assert_eq!(
            squeeze_release(&bars(&c), &SqueezeParams::default(), false).side,
            SignalSide::Hold
        );
        // Warmup.
        assert_eq!(
            squeeze_release(&bars(&squeezed(10)), &SqueezeParams::default(), false).reason_codes,
            vec!["insufficient_bars"]
        );
        assert_eq!(
            squeeze_release(
                &still,
                &SqueezeParams {
                    lookback: 0,
                    ..SqueezeParams::default()
                },
                false
            )
            .reason_codes,
            vec!["invalid_params"]
        );
    }

    // ---- properties ----------------------------------------------------------------------

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(24))]

        #[test]
        fn squeeze_output_is_well_formed_and_scale_free(b in arb_bars(70), k in arb_k()) {
            let s = squeeze_release(&b, &SqueezeParams::default(), false);
            check(&s);
            prop_assert_ne!(s.side, SignalSide::ExitLong);
            prop_assert_eq!(s.side, squeeze_release(&scale(&b, k), &SqueezeParams::default(), false).side);
        }

        #[test]
        fn regime_is_deterministic_scale_free_and_explained(b in arb_bars(150), k in arb_k()) {
            let p = RegimeParams::default();
            let (r1, why1) = classify_regime(&b, &p);
            let (r2, why2) = classify_regime(&b, &p);
            prop_assert_eq!(r1, r2);
            prop_assert_eq!(&why1, &why2);
            prop_assert_eq!(why1.last().map(String::as_str), Some(r1.code()));
            if b.len() < 28 { prop_assert_eq!(r1, Regime::Unknown); }
            prop_assert_eq!(r1, classify_regime(&scale(&b, k), &p).0);
        }
    }
}
