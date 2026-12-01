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
    if n.time_stop_bar > o.time_stop_bar {
        return Err(R::TimeExtended);
    }
    if n.scale_out.quantity > o.scale_out.quantity {
        return Err(R::ScaleOutAdded);
    }
    if n.protective_stop.order_type != o.protective_stop.order_type
        || (o.protective_stop.native_required && !n.protective_stop.native_required)
        || (!o.trailing_exit.after_scale_out && n.trailing_exit.after_scale_out)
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
