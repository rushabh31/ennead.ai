use domain::proposal::{ExitPolicy, ProtectiveStop, ScaleOut, TrailingExit};
use execution::plan::{check_revision, PlanTerms, RevisionRefusal as R};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

fn exit(stop: Decimal, target: Decimal, trail: Decimal, bar: u32) -> ExitPolicy {
    ExitPolicy {
        protective_stop: ProtectiveStop {
            trigger: stop,
            order_type: "stop".into(),
            native_required: true,
        },
        scale_out: ScaleOut {
            trigger_close_gte: target,
            quantity: 5,
        },
        trailing_exit: TrailingExit {
            after_scale_out: true,
            trigger_close_lte: trail,
        },
        review_after_entry_bars: 2,
        time_stop_bar: bar,
        final_target: None,
        time_stop_session: None,
    }
}

fn base() -> PlanTerms {
    PlanTerms {
        instrument_id: "i1".into(),
        strategy_version: "s1".into(),
        quantity: 10,
        exit: exit(dec!(95.00), dec!(110.00), dec!(98.00), 20),
    }
}

fn refused(new: PlanTerms) -> R {
    check_revision(&base(), &new, 10).unwrap_err()
}

#[test]
fn noop_allowed() {
    assert_eq!(check_revision(&base(), &base(), 10), Ok(()));
}

#[test]
fn not_held_even_for_tightening() {
    let mut n = base();
    n.exit.protective_stop.trigger = dec!(96.00);
    assert_eq!(check_revision(&base(), &n, 0), Err(R::NotHeld));
    assert_eq!(check_revision(&base(), &n, -1), Err(R::NotHeld));
}

#[test]
fn pair_changed() {
    let mut n = base();
    n.instrument_id = "i2".into();
    assert_eq!(refused(n), R::PairChanged);
    let mut n = base();
    n.strategy_version = "s2".into();
    assert_eq!(refused(n), R::PairChanged);
}

#[test]
fn size_added() {
    let mut n = base();
    n.quantity = 11;
    assert_eq!(refused(n), R::SizeAdded);
}

#[test]
fn stop_lowered() {
    let mut n = base();
    n.exit.protective_stop.trigger = dec!(94.99);
    assert_eq!(refused(n), R::StopLowered);
}

#[test]
fn trailing_lowered() {
    let mut n = base();
    n.exit.trailing_exit.trigger_close_lte = dec!(97.99);
    assert_eq!(refused(n), R::TrailingLowered);
}

#[test]
fn trailing_below_stop() {
    // Raise the stop above the (unchanged) trail: trail not lowered, but below the new stop.
    let mut n = base();
    n.exit.protective_stop.trigger = dec!(99.00);
    assert_eq!(refused(n), R::TrailingBelowStop);
}

#[test]
fn time_extended() {
    let mut n = base();
    n.exit.time_stop_bar = 21;
    assert_eq!(refused(n), R::TimeExtended);
}

#[test]
fn scale_out_added() {
    let mut n = base();
    n.exit.scale_out.quantity = 6;
    assert_eq!(refused(n), R::ScaleOutAdded);
}

#[test]
fn policy_shape() {
    let mut n = base();
    n.exit.trailing_exit.after_scale_out = false;
    n.exit.protective_stop.order_type = "stop_limit".into();
    assert_eq!(refused(n), R::PolicyShape);
    let mut n = base();
    n.exit.protective_stop.native_required = false;
    assert_eq!(refused(n), R::PolicyShape);
    let mut o = base();
    o.exit.trailing_exit.after_scale_out = false;
    assert_eq!(check_revision(&o, &base(), 10), Err(R::PolicyShape));
}

#[test]
fn after_scale_out_true_to_false_allowed() {
    let mut n = base();
    n.exit.trailing_exit.after_scale_out = false;
    assert_eq!(check_revision(&base(), &n, 10), Ok(()));
}

#[test]
fn not_two_decimals() {
    let mut n = base();
    n.exit.protective_stop.trigger = dec!(95.005);
    assert_eq!(refused(n), R::NotTwoDecimals);
    let mut n = base();
    n.exit.scale_out.trigger_close_gte = dec!(109.999);
    assert_eq!(refused(n), R::NotTwoDecimals);
    // trailing zeros are not extra places
    let mut n = base();
    n.exit.protective_stop.trigger = dec!(96.000);
    assert_eq!(check_revision(&base(), &n, 10), Ok(()));
}

#[test]
fn tightenings_allowed() {
    let mut n = base();
    n.exit.protective_stop.trigger = dec!(96.00);
    assert_eq!(check_revision(&base(), &n, 10), Ok(()));
    let mut n = base();
    n.exit.trailing_exit.trigger_close_lte = dec!(99.00);
    assert_eq!(check_revision(&base(), &n, 10), Ok(()));
    let mut n = base();
    n.exit.scale_out.trigger_close_gte = dec!(105.00);
    assert_eq!(check_revision(&base(), &n, 10), Ok(()));
    let mut n = base();
    n.exit.time_stop_bar = 15;
    assert_eq!(check_revision(&base(), &n, 10), Ok(()));
    let mut n = base();
    n.quantity = 8;
    assert_eq!(check_revision(&base(), &n, 10), Ok(()));
    let mut n = base();
    n.exit.scale_out.quantity = 3;
    assert_eq!(check_revision(&base(), &n, 10), Ok(()));
}

#[test]
fn first_refusal_in_enum_order() {
    let mut n = base();
    n.exit.time_stop_bar = 30;
    n.exit.protective_stop.trigger = dec!(90.00);
    assert_eq!(refused(n.clone()), R::StopLowered);
    n.quantity = 12;
    assert_eq!(refused(n.clone()), R::SizeAdded);
    n.instrument_id = "x".into();
    assert_eq!(refused(n), R::PairChanged);
}

#[test]
fn codes() {
    assert_eq!(R::StopLowered.code(), "STOP_LOWERED");
    assert_eq!(R::NotHeld.code(), "NOT_HELD");
    assert_eq!(R::TrailingBelowStop.code(), "TRAILING_BELOW_STOP");
    assert_eq!(R::NotTwoDecimals.code(), "NOT_TWO_DECIMALS");
}

fn with_t2(t2: Decimal) -> PlanTerms {
    let mut t = base();
    t.exit.final_target = Some(domain::proposal::FinalTarget {
        trigger_close_gte: t2,
    });
    t
}

#[test]
fn final_target_shape_add_or_remove_refused() {
    // Adding a final target.
    assert_eq!(refused(with_t2(dec!(115.00))), R::FinalTargetShape);
    // Removing one.
    assert_eq!(
        check_revision(&with_t2(dec!(115.00)), &base(), 10),
        Err(R::FinalTargetShape)
    );
}

#[test]
fn target_below_scale_out_refused() {
    let old = with_t2(dec!(115.00));
    assert_eq!(
        check_revision(&old, &with_t2(dec!(110.00)), 10),
        Err(R::TargetBelowScaleOut)
    );
    assert_eq!(
        check_revision(&old, &with_t2(dec!(109.00)), 10),
        Err(R::TargetBelowScaleOut)
    );
    // Compared with the new T1: lowering T1 below an unchanged T2 is fine, raising T1 to it is not.
    let mut n = with_t2(dec!(115.00));
    n.exit.scale_out.trigger_close_gte = dec!(115.00);
    assert_eq!(check_revision(&old, &n, 10), Err(R::TargetBelowScaleOut));
}

#[test]
fn moving_t2_up_or_down_allowed() {
    let old = with_t2(dec!(115.00));
    assert_eq!(check_revision(&old, &with_t2(dec!(120.00)), 10), Ok(()));
    assert_eq!(check_revision(&old, &with_t2(dec!(110.01)), 10), Ok(()));
    assert_eq!(check_revision(&old, &old.clone(), 10), Ok(()));
}

#[test]
fn not_two_decimals_includes_t2() {
    let old = with_t2(dec!(115.00));
    assert_eq!(
        check_revision(&old, &with_t2(dec!(115.005)), 10),
        Err(R::NotTwoDecimals)
    );
    assert_eq!(check_revision(&old, &with_t2(dec!(115.100)), 10), Ok(()));
}

#[test]
fn final_target_codes() {
    assert_eq!(R::FinalTargetShape.code(), "FINAL_TARGET_SHAPE");
    assert_eq!(R::TargetBelowScaleOut.code(), "TARGET_BELOW_SCALE_OUT");
}
