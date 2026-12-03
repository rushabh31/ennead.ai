//! Exit-rule precedence for a held long position at a bar close (A-data-contracts §5.2).
//!
//! Pure: no IO, no clock. Exactly one rule fires per bar close, in the fixed order
//! ScaleOut, FinalTarget, Trailing, TimeStop. `open` is always `held − pending` (pending = shares
//! already in working sell orders), so no rule can sell shares a working order is selling;
//! `clamp_exits` stays the last guard. Market-only rules (SessionClose, StopBreached) are the
//! caller's and keep their precedence above this function.
//!
//! The returned price is the rule's trigger level (T1, T2 or the trailing level), which is what the
//! tape prints as `{trigger}`; for the time stop, which has no level, it is the close.
use domain::proposal::ExitPolicy;
use rust_decimal::Decimal;

/// The rule that fired, in precedence order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExitRule {
    ScaleOut,
    FinalTarget,
    Trailing,
    TimeStop,
}

impl ExitRule {
    /// The trace/tape name (`exit.triggered` payload `rule`, template `exit.{name}`).
    pub fn name(self) -> &'static str {
        match self {
            Self::ScaleOut => "scale_out",
            Self::FinalTarget => "final_target",
            Self::Trailing => "trailing",
            Self::TimeStop => "time_stop",
        }
    }
}

/// What the supervisor knows about the scale-out leg.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ExitState {
    /// `position_episode.scale_out_done`: the scale-out order was submitted (set at insert, so a
    /// rejected scale-out still counts as submitted).
    pub scale_out_submitted: bool,
    /// A scale-out exit intent is live (submitted, acknowledged or partially filled).
    pub scale_out_working: bool,
}

impl ExitState {
    /// The scale-out was submitted and nothing of it is still working.
    pub fn scale_out_filled(self) -> bool {
        self.scale_out_submitted && !self.scale_out_working
    }
}

/// The exit `policy` demands at the close of `bar`, as (rule, quantity, trigger).
pub fn next_exit(
    policy: &ExitPolicy,
    s: ExitState,
    bar: u32,
    close: Decimal,
    open: i64,
) -> Option<(ExitRule, i64, Decimal)> {
    if open <= 0 {
        return None;
    }
    let scale = &policy.scale_out;
    let trail = &policy.trailing_exit;
    if !s.scale_out_submitted && close >= scale.trigger_close_gte {
        return Some((
            ExitRule::ScaleOut,
            scale.quantity.min(open),
            scale.trigger_close_gte,
        ));
    }
    if let Some(t2) = &policy.final_target {
        // Profit-taking waits for the scale-out to fill; re-evaluated on the next close.
        if s.scale_out_filled() && close >= t2.trigger_close_gte {
            return Some((ExitRule::FinalTarget, open, t2.trigger_close_gte));
        }
    }
    // The protective exit does not wait for the scale-out fill (today's behaviour).
    if (s.scale_out_submitted || !trail.after_scale_out) && close <= trail.trigger_close_lte {
        return Some((ExitRule::Trailing, open, trail.trigger_close_lte));
    }
    if bar >= policy.time_stop_bar {
        return Some((ExitRule::TimeStop, open, close));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use domain::proposal::{FinalTarget, ProtectiveStop, ScaleOut, TrailingExit};
    use rust_decimal_macros::dec;

    /// Held 40, scale-out 25; t1 50.75 / t2 51.10 / trail 50.60 / time stop 23 (A §5.4).
    fn policy(t2: bool) -> ExitPolicy {
        ExitPolicy {
            protective_stop: ProtectiveStop {
                trigger: dec!(49.50),
                order_type: "stop".into(),
                native_required: true,
            },
            scale_out: ScaleOut {
                trigger_close_gte: dec!(50.75),
                quantity: 25,
            },
            trailing_exit: TrailingExit {
                after_scale_out: true,
                trigger_close_lte: dec!(50.60),
            },
            review_after_entry_bars: 2,
            time_stop_bar: 23,
            final_target: t2.then(|| FinalTarget {
                trigger_close_gte: dec!(51.10),
            }),
            time_stop_session: None,
        }
    }

    const NONE: ExitState = ExitState {
        scale_out_submitted: false,
        scale_out_working: false,
    };
    const WORKING: ExitState = ExitState {
        scale_out_submitted: true,
        scale_out_working: true,
    };
    /// Filled, or rejected (submitted flag set, no working order): the same state.
    const DONE: ExitState = ExitState {
        scale_out_submitted: true,
        scale_out_working: false,
    };

    fn at(
        s: ExitState,
        bar: u32,
        close: Decimal,
        held: i64,
        pending: i64,
    ) -> Option<(ExitRule, i64, Decimal)> {
        next_exit(&policy(true), s, bar, close, held - pending)
    }

    #[test]
    fn case_1_close_above_t1_nothing_submitted_scales_out() {
        assert_eq!(
            at(NONE, 19, dec!(50.76), 40, 0),
            Some((ExitRule::ScaleOut, 25, dec!(50.75)))
        );
    }

    #[test]
    fn case_2_close_above_t2_while_the_scale_out_is_working_sells_nothing() {
        assert_eq!(at(WORKING, 20, dec!(51.12), 40, 25), None);
    }

    #[test]
    fn case_3_close_above_t2_with_the_scale_out_partially_filled_sells_nothing() {
        // open would be 40 − 10 − 15 working = 15, but the scale-out has not filled.
        assert_eq!(at(WORKING, 21, dec!(51.15), 30, 15), None);
    }

    #[test]
    fn case_4_close_above_t2_after_the_scale_out_filled_sells_the_rest() {
        assert_eq!(
            at(DONE, 21, dec!(51.12), 15, 0),
            Some((ExitRule::FinalTarget, 15, dec!(51.10)))
        );
    }

    #[test]
    fn case_5_close_above_t2_with_nothing_submitted_fires_the_scale_out_only() {
        assert_eq!(
            at(NONE, 19, dec!(51.20), 40, 0),
            Some((ExitRule::ScaleOut, 25, dec!(50.75)))
        );
    }

    #[test]
    fn case_6_trailing_while_the_scale_out_is_working_sells_held_minus_pending() {
        assert_eq!(
            at(WORKING, 21, dec!(50.58), 40, 25),
            Some((ExitRule::Trailing, 15, dec!(50.60)))
        );
    }

    #[test]
    fn case_7_trailing_after_the_scale_out_filled() {
        assert_eq!(
            at(DONE, 22, dec!(50.58), 15, 0),
            Some((ExitRule::Trailing, 15, dec!(50.60)))
        );
    }

    #[test]
    fn case_8_rejected_scale_out_then_t2_sells_all_held() {
        assert_eq!(
            at(DONE, 21, dec!(51.12), 40, 0),
            Some((ExitRule::FinalTarget, 40, dec!(51.10)))
        );
    }

    /// Case 9: no final target (`@3`), fixture closes from the entry to the time stop. A market
    /// exit submitted at bar n fills at the close of bar n+1 (fixture fill schedule), booked
    /// before bar n+1 is evaluated. The same sequence holds with T2 (the t2 fixture never
    /// reaches 51.10).
    #[test]
    fn case_9_fixture_sequence_matches_today_with_and_without_t2() {
        let closes = [
            (14, dec!(50.19)),
            (15, dec!(50.13)),
            (16, dec!(50.31)),
            (17, dec!(50.47)),
            (18, dec!(50.61)),
            (19, dec!(50.76)),
            (20, dec!(50.80)),
            (21, dec!(50.72)),
            (22, dec!(50.59)),
            (23, dec!(50.60)),
        ];
        for t2 in [false, true] {
            let p = policy(t2);
            let (mut held, mut pending) = (40_i64, 0_i64);
            let mut s = NONE;
            let mut fired = Vec::new();
            for (bar, close) in closes {
                // The order submitted on the previous bar fills now.
                held -= pending;
                pending = 0;
                s.scale_out_working = false;
                if let Some((rule, qty, trigger)) = next_exit(&p, s, bar, close, held - pending) {
                    fired.push((bar, rule, qty, trigger));
                    pending += qty;
                    if rule == ExitRule::ScaleOut {
                        s = WORKING;
                    }
                }
            }
            assert_eq!(
                fired,
                vec![
                    (19, ExitRule::ScaleOut, 25, dec!(50.75)),
                    (22, ExitRule::Trailing, 15, dec!(50.60)),
                ],
                "t2 = {t2}"
            );
        }
    }

    #[test]
    fn case_10_time_stop_with_15_held() {
        assert_eq!(
            at(DONE, 23, dec!(50.70), 15, 0),
            Some((ExitRule::TimeStop, 15, dec!(50.70)))
        );
    }

    #[test]
    fn nothing_fires_without_open_shares() {
        assert_eq!(at(NONE, 23, dec!(51.20), 25, 25), None);
        assert_eq!(at(DONE, 23, dec!(50.00), 15, 20), None);
    }

    #[test]
    fn trailing_before_the_scale_out_only_when_not_after_scale_out() {
        let mut p = policy(true);
        assert_eq!(next_exit(&p, NONE, 15, dec!(50.50), 40), None);
        p.trailing_exit.after_scale_out = false;
        assert_eq!(
            next_exit(&p, NONE, 15, dec!(50.50), 40),
            Some((ExitRule::Trailing, 40, dec!(50.60)))
        );
    }

    /// Without a final target, `next_exit` is exactly the pre-T2 `positions.rs::exit_rule`.
    #[test]
    fn without_a_final_target_it_equals_the_legacy_rule() {
        fn legacy(
            p: &ExitPolicy,
            done: bool,
            bar: u32,
            close: Decimal,
            open: i64,
        ) -> Option<(ExitRule, i64, Decimal)> {
            if open <= 0 {
                return None;
            }
            let (scale, trail) = (&p.scale_out, &p.trailing_exit);
            if !done && close >= scale.trigger_close_gte {
                Some((
                    ExitRule::ScaleOut,
                    scale.quantity.min(open),
                    scale.trigger_close_gte,
                ))
            } else if (done || !trail.after_scale_out) && close <= trail.trigger_close_lte {
                Some((ExitRule::Trailing, open, trail.trigger_close_lte))
            } else if bar >= p.time_stop_bar {
                Some((ExitRule::TimeStop, open, close))
            } else {
                None
            }
        }
        let mut p = policy(false);
        for after in [true, false] {
            p.trailing_exit.after_scale_out = after;
            for cents in 5040..=5130 {
                let close = Decimal::new(cents, 2);
                for bar in [20, 23, 24] {
                    for open in [-1, 0, 10, 15, 40] {
                        for s in [NONE, WORKING, DONE] {
                            assert_eq!(
                                next_exit(&p, s, bar, close, open),
                                legacy(&p, s.scale_out_submitted, bar, close, open)
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn rule_names() {
        assert_eq!(ExitRule::ScaleOut.name(), "scale_out");
        assert_eq!(ExitRule::FinalTarget.name(), "final_target");
        assert_eq!(ExitRule::Trailing.name(), "trailing");
        assert_eq!(ExitRule::TimeStop.name(), "time_stop");
    }

    /// `contracts/test-vectors/exit-rules.json`: rule, quantity and `open = held − pending` per
    /// case. The vector's `price` is the triggering close; this function returns the trigger
    /// level (what the tape prints), so the price is asserted as: level for ScaleOut/FinalTarget/
    /// Trailing, close for TimeStop (reported as a CONTRACT ISSUE).
    #[test]
    fn the_exit_rules_vector() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../contracts/test-vectors/exit-rules.json"
        );
        let text = std::fs::read_to_string(path).expect("contracts/test-vectors/exit-rules.json");
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        let rule_of = |name: &str| match name {
            "ScaleOut" => ExitRule::ScaleOut,
            "FinalTarget" => ExitRule::FinalTarget,
            "Trailing" => ExitRule::Trailing,
            "TimeStop" => ExitRule::TimeStop,
            other => panic!("unknown rule {other}"),
        };
        for (name, rule) in v["rule_names"].as_object().unwrap() {
            assert_eq!(rule_of(name).name(), rule.as_str().unwrap());
        }
        let dec_of = |x: &serde_json::Value| x.as_str().unwrap().parse::<Decimal>().unwrap();
        let mut checked = 0;
        for case in v["cases"].as_array().unwrap() {
            let p: ExitPolicy =
                serde_json::from_value(v["policies"][case["policy"].as_str().unwrap()].clone())
                    .unwrap();
            let steps = case["sequence"]
                .as_array()
                .cloned()
                .unwrap_or_else(|| vec![case.clone()]);
            for step in &steps {
                let held = step["held"].as_i64().unwrap();
                let pending = step["pending"].as_i64().unwrap();
                if let Some(open) = step.get("open") {
                    assert_eq!(
                        open.as_i64().unwrap(),
                        held - pending,
                        "case {}",
                        case["case"]
                    );
                }
                let s = ExitState {
                    scale_out_submitted: step["state"]["scale_out_submitted"].as_bool().unwrap(),
                    scale_out_working: step["state"]["scale_out_working"].as_bool().unwrap(),
                };
                let close = dec_of(&step["close"]);
                let got = next_exit(
                    &p,
                    s,
                    step["bar"].as_u64().unwrap() as u32,
                    close,
                    held - pending,
                );
                let want = step["expect"].as_object().map(|e| {
                    let rule = rule_of(e["rule"].as_str().unwrap());
                    let level = match rule {
                        ExitRule::ScaleOut => p.scale_out.trigger_close_gte,
                        ExitRule::FinalTarget => p.final_target.as_ref().unwrap().trigger_close_gte,
                        ExitRule::Trailing => p.trailing_exit.trigger_close_lte,
                        ExitRule::TimeStop => close,
                    };
                    // `expect` is {rule, qty, close, trigger} (rulings §16).
                    assert_eq!(dec_of(&e["close"]), close, "case {}", case["case"]);
                    assert_eq!(dec_of(&e["trigger"]), level, "case {}", case["case"]);
                    (rule, e["qty"].as_i64().unwrap(), level)
                });
                assert_eq!(got, want, "case {}", case["case"]);
                checked += 1;
            }
        }
        assert_eq!(checked, 13);
    }
}
