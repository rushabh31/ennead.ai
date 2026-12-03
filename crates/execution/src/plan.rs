//! Trade-plan revision rule: while a position is held, a revision may only reduce risk.
//! Rust is the authority; the Python twin (`autonomy/plan.py::check_revision`) is a pre-check.
//! Pure: no IO, no clock. Long positions only.
use domain::proposal::ExitPolicy;
use rust_decimal::Decimal;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanTerms {
    pub instrument_id: String,
    pub strategy_version: String,
    pub quantity: i64,
    pub exit: ExitPolicy,
}

/// Declaration order is the precedence order: the first violated rule is returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevisionRefusal {
    NotHeld,
    PairChanged,
    SizeAdded,
    StopLowered,
    TrailingLowered,
    TrailingBelowStop,
    TimeExtended,
    ScaleOutAdded,
    PolicyShape,
    /// A revision adds or removes the final target (Target 2).
    FinalTargetShape,
    /// The final target is at or below the scale-out trigger (`t2 <= t1`).
    TargetBelowScaleOut,
    NotTwoDecimals,
}

impl RevisionRefusal {
    pub fn code(self) -> &'static str {
        match self {
            Self::NotHeld => "NOT_HELD",
            Self::PairChanged => "PAIR_CHANGED",
            Self::SizeAdded => "SIZE_ADDED",
            Self::StopLowered => "STOP_LOWERED",
            Self::TrailingLowered => "TRAILING_LOWERED",
            Self::TrailingBelowStop => "TRAILING_BELOW_STOP",
            Self::TimeExtended => "TIME_EXTENDED",
            Self::ScaleOutAdded => "SCALE_OUT_ADDED",
            Self::PolicyShape => "POLICY_SHAPE",
            Self::FinalTargetShape => "FINAL_TARGET_SHAPE",
            Self::TargetBelowScaleOut => "TARGET_BELOW_SCALE_OUT",
            Self::NotTwoDecimals => "NOT_TWO_DECIMALS",
        }
    }
}

fn two_places(d: Decimal) -> bool {
    d.normalize().scale() <= 2
}

pub fn check_revision(old: &PlanTerms, new: &PlanTerms, held: i64) -> Result<(), RevisionRefusal> {
    use RevisionRefusal as R;
    let (o, n) = (&old.exit, &new.exit);
    if held < 1 {
        return Err(R::NotHeld);
    }
    if old.instrument_id != new.instrument_id || old.strategy_version != new.strategy_version {
        return Err(R::PairChanged);
    }
    if new.quantity > old.quantity {
        return Err(R::SizeAdded);
    }
    if n.protective_stop.trigger < o.protective_stop.trigger {
        return Err(R::StopLowered);
    }
    if n.trailing_exit.trigger_close_lte < o.trailing_exit.trigger_close_lte {
        return Err(R::TrailingLowered);
    }
    if n.trailing_exit.trigger_close_lte < n.protective_stop.trigger {
        return Err(R::TrailingBelowStop);
    }
    // Overnight (design 5): a session time stop is read before the bar, which then only marks the
    // entry session's close. Adding or dropping it is a shape change (below).
    let extended = match (o.time_stop_session, n.time_stop_session) {
        (Some(o), Some(n)) => n > o,
        (None, None) => n.time_stop_bar > o.time_stop_bar,
        _ => false,
    };
    if extended {
        return Err(R::TimeExtended);
    }
    if n.scale_out.quantity > o.scale_out.quantity {
        return Err(R::ScaleOutAdded);
    }
    if n.protective_stop.order_type != o.protective_stop.order_type
        || (o.protective_stop.native_required && !n.protective_stop.native_required)
        || (!o.trailing_exit.after_scale_out && n.trailing_exit.after_scale_out)
        || o.time_stop_session.is_some() != n.time_stop_session.is_some()
    {
        return Err(R::PolicyShape);
    }
    // Target 2 may move up or down (it adds no loss), but never appear, vanish or sink to T1.
    if o.final_target.is_some() != n.final_target.is_some() {
        return Err(R::FinalTargetShape);
    }
    if let Some(t2) = &n.final_target {
        if t2.trigger_close_gte <= n.scale_out.trigger_close_gte {
            return Err(R::TargetBelowScaleOut);
        }
    }
    if ![
        n.protective_stop.trigger,
        n.scale_out.trigger_close_gte,
        n.trailing_exit.trigger_close_lte,
    ]
    .into_iter()
    .chain(n.final_target.as_ref().map(|t| t.trigger_close_gte))
    .all(two_places)
    {
        return Err(R::NotTwoDecimals);
    }
    Ok(())
}

/// The plan's time limit in words for an overnight policy (design 5): the time stop is sent at the
/// open after `n` sessions, and no calendar is read here, so it is said in sessions, never as a
/// date. `None` for an intraday policy, whose label stays its clock time.
pub fn session_time_limit(policy: &ExitPolicy) -> Option<String> {
    policy.time_stop_session.map(|n| match n {
        1 => "the open 1 session after entry".to_string(),
        n => format!("the open {n} sessions after entry"),
    })
}

#[cfg(test)]
mod overnight_tests {
    use super::*;
    use domain::proposal::{ProtectiveStop, ScaleOut, TrailingExit};
    use rust_decimal_macros::dec;

    fn terms(bar: u32, sessions: Option<u32>) -> PlanTerms {
        PlanTerms {
            instrument_id: "i1".into(),
            strategy_version: "s1".into(),
            quantity: 10,
            exit: ExitPolicy {
                protective_stop: ProtectiveStop {
                    trigger: dec!(95.00),
                    order_type: "stop".into(),
                    native_required: true,
                },
                scale_out: ScaleOut {
                    trigger_close_gte: dec!(110.00),
                    quantity: 5,
                },
                trailing_exit: TrailingExit {
                    after_scale_out: true,
                    trigger_close_lte: dec!(98.00),
                },
                review_after_entry_bars: 2,
                time_stop_bar: bar,
                final_target: None,
                time_stop_session: sessions,
            },
        }
    }

    #[test]
    fn the_session_time_stop_is_read_before_the_bar() {
        let old = terms(387, Some(5));
        assert_eq!(check_revision(&old, &terms(387, Some(4)), 10), Ok(()));
        // A later bar on the same session count extends nothing: the bar is the entry close.
        assert_eq!(check_revision(&old, &terms(389, Some(5)), 10), Ok(()));
        assert_eq!(
            check_revision(&old, &terms(10, Some(6)), 10),
            Err(RevisionRefusal::TimeExtended)
        );
    }

    #[test]
    fn adding_or_dropping_the_session_stop_is_a_shape_change() {
        let intraday = terms(20, None);
        let overnight = terms(20, Some(1));
        assert_eq!(
            check_revision(&intraday, &overnight, 10),
            Err(RevisionRefusal::PolicyShape)
        );
        assert_eq!(
            check_revision(&overnight, &intraday, 10),
            Err(RevisionRefusal::PolicyShape)
        );
        // Intraday keeps its bar rule.
        assert_eq!(
            check_revision(&intraday, &terms(21, None), 10),
            Err(RevisionRefusal::TimeExtended)
        );
    }

    #[test]
    fn the_overnight_time_limit_is_said_in_sessions() {
        assert_eq!(session_time_limit(&terms(20, None).exit), None);
        assert_eq!(
            session_time_limit(&terms(387, Some(1)).exit).as_deref(),
            Some("the open 1 session after entry")
        );
        assert_eq!(
            session_time_limit(&terms(387, Some(5)).exit).as_deref(),
            Some("the open 5 sessions after entry")
        );
    }
}
