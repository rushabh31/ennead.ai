//! Deterministic combination of signals: a weighted vote with a conservative exit veto, and a
//! regime router. Nothing here sizes a trade or reads a model's text.
use rust_decimal::Decimal;

use super::regime::Regime;
use super::{Signal, SignalSide};

/// Parameters for [`combine`].
///
/// Defaults: `entry_threshold` 0.5 (at least half of the total weight must vote enter) and
/// `exit_veto_weight` 0.25 (one exit voter carrying a quarter of the weight vetoes every entry;
/// this assumes weights roughly sum to 1, so scale it if they do not).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnsembleParams {
    pub entry_threshold: Decimal,
    pub exit_veto_weight: Decimal,
}

impl Default for EnsembleParams {
    fn default() -> Self {
        Self {
            entry_threshold: Decimal::new(5, 1),
            exit_veto_weight: Decimal::new(25, 2),
        }
    }
}

fn rank(side: SignalSide) -> u8 {
    match side {
        SignalSide::EnterLong => 0,
        SignalSide::ExitLong => 1,
        SignalSide::Hold => 2,
    }
}

fn union_codes<'a>(it: impl Iterator<Item = &'a Signal>, extra: &str) -> Vec<String> {
    let mut v: Vec<String> = it
        .flat_map(|s| s.reason_codes.iter().cloned())
        .chain(std::iter::once(extra.to_string()))
        .collect();
    v.sort();
    v.dedup();
    v
}

/// Weighted vote over `(signal, weight)` pairs. Negative weights count as 0.
///
/// 1. **Exit veto.** If any `ExitLong` has `weight >= exit_veto_weight` (and weight > 0), the
///    result is `ExitLong` with the largest strength among the vetoing exits and reason codes
///    `ensemble_exit_veto` plus the union of those exits' codes. Exits win over any entries.
/// 2. **Entry.** Otherwise let `E` be the total weight of `EnterLong` signals and `W` the total
///    weight of all signals (including holds and sub-veto exits). If `E > 0` and
///    `E / W >= entry_threshold` the result is `EnterLong` with strength `sum(w * strength over
///    entries) / W` (at most `E / W <= 1`) and codes `ensemble_entry` plus the union of the
///    entering signals' codes.
/// 3. **Otherwise** `Hold` with `ensemble_no_consensus` plus the union of every signal's codes.
///    Zero total weight (or no signals) is `Hold` with `ensemble_no_weight`.
///
/// Reason codes are always the sorted, de-duplicated union. The inputs are first put in a
/// canonical order (side, weight, strength, codes) and only then summed, so the output does not
/// depend on input order at all; identical entries are interchangeable, which is the only tie.
pub fn combine(signals: &[(Signal, Decimal)], p: &EnsembleParams) -> Signal {
    let mut items: Vec<(&Signal, Decimal)> = signals
        .iter()
        .map(|(s, w)| (s, (*w).max(Decimal::ZERO)))
        .collect();
    items.sort_by(|a, b| {
        (rank(a.0.side), a.1, a.0.strength, &a.0.reason_codes).cmp(&(
            rank(b.0.side),
            b.1,
            b.0.strength,
            &b.0.reason_codes,
        ))
    });
    combine_sorted(&items, p).unwrap_or_else(|| Signal::hold("ensemble_arithmetic_overflow"))
}

fn combine_sorted(items: &[(&Signal, Decimal)], p: &EnsembleParams) -> Option<Signal> {
    let mut total = Decimal::ZERO;
    for (_, w) in items {
        total = total.checked_add(*w)?;
    }
    if total.is_zero() {
        return Some(Signal::hold("ensemble_no_weight"));
    }

    let vetoes: Vec<&Signal> = items
        .iter()
        .filter(|(s, w)| {
            s.side == SignalSide::ExitLong && *w > Decimal::ZERO && *w >= p.exit_veto_weight
        })
        .map(|(s, _)| *s)
        .collect();
    if !vetoes.is_empty() {
        let strength = vetoes
            .iter()
            .map(|s| s.strength)
            .max()
            .unwrap_or(Decimal::ZERO);
        return Some(Signal::new(
            SignalSide::ExitLong,
            strength,
            union_codes(vetoes.iter().copied(), "ensemble_exit_veto"),
        ));
    }

    let entries: Vec<&(&Signal, Decimal)> = items
        .iter()
        .filter(|(s, w)| s.side == SignalSide::EnterLong && *w > Decimal::ZERO)
        .collect();
    let mut entry_w = Decimal::ZERO;
    let mut weighted_strength = Decimal::ZERO;
    for (s, w) in entries.iter().map(|e| (e.0, e.1)) {
        entry_w = entry_w.checked_add(w)?;
        weighted_strength = weighted_strength.checked_add(w.checked_mul(s.strength)?)?;
    }
    if entry_w > Decimal::ZERO && entry_w.checked_div(total)? >= p.entry_threshold {
        return Some(Signal::new(
            SignalSide::EnterLong,
            weighted_strength.checked_div(total)?,
            union_codes(entries.iter().map(|e| e.0), "ensemble_entry"),
        ));
    }

    Some(Signal::new(
        SignalSide::Hold,
        Decimal::ZERO,
        union_codes(items.iter().map(|(s, _)| *s), "ensemble_no_consensus"),
    ))
}

/// Route a trend signal and a reversion signal by regime.
///
/// - `Trending`: the entry decision comes from `trend`; `MeanReverting`: from `reversion`.
///   The routed signal's codes gain the regime code (`regime_trending` / `regime_mean_reverting`).
/// - `Random` / `Unknown`: no entry; `Hold` with `regime_not_actionable` and the regime code.
/// - **Deviation from "Hold otherwise", on purpose:** an `ExitLong` from either input always
///   passes through, whatever the regime (the stronger one wins, codes are the sorted union,
///   plus the regime code). Gating exits would strand an open position whenever the regime
///   flips or becomes `Unknown`. Entries are the only thing the gate blocks.
pub fn regime_gated(regime: Regime, trend: &Signal, reversion: &Signal) -> Signal {
    let exits: Vec<&Signal> = [trend, reversion]
        .into_iter()
        .filter(|s| s.side == SignalSide::ExitLong)
        .collect();
    if !exits.is_empty() {
        let strength = exits
            .iter()
            .map(|s| s.strength)
            .max()
            .unwrap_or(Decimal::ZERO);
        return Signal::new(
            SignalSide::ExitLong,
            strength,
            union_codes(exits.iter().copied(), regime.code()),
        );
    }
    let routed = match regime {
        Regime::Trending => Some(trend),
        Regime::MeanReverting => Some(reversion),
        Regime::Random | Regime::Unknown => None,
    };
    match routed {
        Some(s) => Signal::new(
            s.side,
            s.strength,
            union_codes(std::iter::once(s), regime.code()),
        ),
        // "regime_not_actionable" sorts before every regime code, so this vec is already sorted.
        None => Signal::new(
            SignalSide::Hold,
            Decimal::ZERO,
            vec![
                "regime_not_actionable".to_string(),
                regime.code().to_string(),
            ],
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use rust_decimal_macros::dec;

    fn enter(s: Decimal, code: &str) -> Signal {
        Signal::new(SignalSide::EnterLong, s, vec![code.to_string()])
    }
    fn exit(s: Decimal, code: &str) -> Signal {
        Signal::new(SignalSide::ExitLong, s, vec![code.to_string()])
    }
    fn hold(code: &str) -> Signal {
        Signal::hold(code)
    }

    // ---- combine -------------------------------------------------------------------------

    #[test]
    fn majority_entry_with_union_codes() {
        let v = [
            (enter(dec!(0.8), "b_up"), dec!(0.4)),
            (enter(dec!(0.4), "a_up"), dec!(0.3)),
            (hold("c_flat"), dec!(0.3)),
        ];
        let s = combine(&v, &EnsembleParams::default());
        assert_eq!(s.side, SignalSide::EnterLong);
        // (0.4*0.8 + 0.3*0.4) / 1.0
        assert_eq!(s.strength, dec!(0.44));
        assert_eq!(s.reason_codes, vec!["a_up", "b_up", "ensemble_entry"]);
    }

    #[test]
    fn below_threshold_holds_with_all_codes() {
        let v = [
            (enter(dec!(0.8), "up"), dec!(0.2)),
            (hold("flat"), dec!(0.8)),
        ];
        let s = combine(&v, &EnsembleParams::default());
        assert_eq!(s.side, SignalSide::Hold);
        assert_eq!(s.strength, Decimal::ZERO);
        assert_eq!(s.reason_codes, vec!["ensemble_no_consensus", "flat", "up"]);
    }

    #[test]
    fn exit_veto_beats_entries() {
        let v = [
            (enter(dec!(1), "up_a"), dec!(0.4)),
            (enter(dec!(1), "up_b"), dec!(0.4)),
            (exit(dec!(0.3), "stop"), dec!(0.25)),
        ];
        let s = combine(&v, &EnsembleParams::default());
        assert_eq!(s.side, SignalSide::ExitLong);
        assert_eq!(s.strength, dec!(0.3));
        assert_eq!(s.reason_codes, vec!["ensemble_exit_veto", "stop"]);
    }

    #[test]
    fn light_exit_does_not_veto_but_dilutes() {
        let v = [
            (enter(dec!(1), "up"), dec!(0.6)),
            (exit(dec!(1), "stop"), dec!(0.1)),
        ];
        let s = combine(&v, &EnsembleParams::default());
        assert_eq!(s.side, SignalSide::EnterLong);
        assert!(!s.reason_codes.contains(&"stop".to_string()));
    }

    #[test]
    fn empty_zero_and_negative_weights_hold() {
        let p = EnsembleParams::default();
        assert_eq!(combine(&[], &p).reason_codes, vec!["ensemble_no_weight"]);
        let v = [
            (enter(dec!(1), "up"), dec!(0)),
            (exit(dec!(1), "x"), dec!(-1)),
        ];
        let s = combine(&v, &p);
        assert_eq!(s.side, SignalSide::Hold);
        assert_eq!(s.reason_codes, vec!["ensemble_no_weight"]);
    }

    // ---- regime_gated --------------------------------------------------------------------

    #[test]
    fn regime_routes_entries() {
        let t = enter(dec!(0.7), "trend_up");
        let r = enter(dec!(0.2), "revert_up");
        let s = regime_gated(Regime::Trending, &t, &r);
        assert_eq!((s.side, s.strength), (SignalSide::EnterLong, dec!(0.7)));
        assert_eq!(s.reason_codes, vec!["regime_trending", "trend_up"]);
        let s = regime_gated(Regime::MeanReverting, &t, &r);
        assert_eq!((s.side, s.strength), (SignalSide::EnterLong, dec!(0.2)));
        assert_eq!(s.reason_codes, vec!["regime_mean_reverting", "revert_up"]);
        // Routed Hold stays Hold.
        let s = regime_gated(Regime::Trending, &hold("quiet"), &r);
        assert_eq!(s.side, SignalSide::Hold);
        assert_eq!(s.strength, Decimal::ZERO);
    }

    #[test]
    fn regime_random_and_unknown_hold_but_exits_pass() {
        let t = enter(dec!(0.7), "trend_up");
        let r = enter(dec!(0.7), "revert_up");
        for reg in [Regime::Random, Regime::Unknown] {
            let s = regime_gated(reg, &t, &r);
            assert_eq!(s.side, SignalSide::Hold);
            assert_eq!(
                s.reason_codes,
                vec!["regime_not_actionable".to_string(), reg.code().to_string()]
            );
        }
        let x = exit(dec!(0.5), "trend_down");
        let s = regime_gated(Regime::Unknown, &x, &r);
        assert_eq!(s.side, SignalSide::ExitLong);
        assert_eq!(s.strength, dec!(0.5));
        let s = regime_gated(Regime::Trending, &t, &exit(dec!(0.9), "rsi_high"));
        assert_eq!((s.side, s.strength), (SignalSide::ExitLong, dec!(0.9)));
    }

    // ---- properties ----------------------------------------------------------------------

    fn arb_item() -> impl Strategy<Value = (Signal, Decimal)> {
        (0u8..3, 0i64..=100, 0i64..=100, 0u8..6).prop_map(|(side, st, w, code)| {
            let side = match side {
                0 => SignalSide::EnterLong,
                1 => SignalSide::ExitLong,
                _ => SignalSide::Hold,
            };
            (
                Signal::new(side, Decimal::new(st, 2), vec![format!("code_{code}")]),
                Decimal::new(w, 2),
            )
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn combine_is_well_formed(items in prop::collection::vec(arb_item(), 0..8)) {
            let s = combine(&items, &EnsembleParams::default());
            prop_assert!(s.strength >= Decimal::ZERO && s.strength <= Decimal::ONE);
            if s.side == SignalSide::Hold { prop_assert_eq!(s.strength, Decimal::ZERO); }
            let mut sorted = s.reason_codes.clone();
            sorted.sort();
            sorted.dedup();
            prop_assert_eq!(&sorted, &s.reason_codes);
            prop_assert!(!s.reason_codes.is_empty());
        }

        #[test]
        fn combine_is_order_invariant(items in prop::collection::vec(arb_item(), 0..8), rot in 0usize..8) {
            let p = EnsembleParams::default();
            let base = combine(&items, &p);
            let mut rev = items.clone();
            rev.reverse();
            prop_assert_eq!(&base, &combine(&rev, &p));
            let mut rotated = items.clone();
            if !rotated.is_empty() {
                let k = rot % rotated.len();
                rotated.rotate_left(k);
            }
            prop_assert_eq!(&base, &combine(&rotated, &p));
        }

        #[test]
        fn exit_veto_always_beats_entries(
            items in prop::collection::vec(arb_item(), 0..8),
            veto_w in 25i64..=100,
            veto_st in 0i64..=100,
        ) {
            let p = EnsembleParams::default();
            let mut all = items;
            all.push((
                Signal::new(SignalSide::ExitLong, Decimal::new(veto_st, 2), vec!["veto".to_string()]),
                Decimal::new(veto_w, 2),
            ));
            let s = combine(&all, &p);
            prop_assert_eq!(s.side, SignalSide::ExitLong);
            prop_assert!(s.reason_codes.contains(&"ensemble_exit_veto".to_string()));
        }

        #[test]
        fn gated_exit_always_passes_and_entries_need_the_right_regime(
            a in arb_item(), b in arb_item(), reg in 0u8..4
        ) {
            let regime = match reg { 0 => Regime::Trending, 1 => Regime::MeanReverting, 2 => Regime::Random, _ => Regime::Unknown };
            let s = regime_gated(regime, &a.0, &b.0);
            prop_assert!(s.strength >= Decimal::ZERO && s.strength <= Decimal::ONE);
            if s.side == SignalSide::Hold { prop_assert_eq!(s.strength, Decimal::ZERO); }
            if a.0.side == SignalSide::ExitLong || b.0.side == SignalSide::ExitLong {
                prop_assert_eq!(s.side, SignalSide::ExitLong);
            }
            if s.side == SignalSide::EnterLong {
                prop_assert!(matches!(regime, Regime::Trending | Regime::MeanReverting));
            }
        }
    }
}
