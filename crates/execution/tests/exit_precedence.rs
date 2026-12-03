//! T2-02: same-bar precedence among FinalTarget, Trailing and TimeStop. `exit-rules.json` has no
//! case where two of these match on one bar (its cases 1-10 cover ScaleOut vs FinalTarget, the
//! scale-out-fill gate on FinalTarget, Trailing alone, and TimeStop alone), so these are added.
//! With the standard geometry (T2 51.10 > trailing 50.60) FinalTarget and Trailing cannot both
//! match on one close, so that pair uses an inverted-geometry policy to force the overlap.
use domain::proposal::{ExitPolicy, FinalTarget, ProtectiveStop, ScaleOut, TrailingExit};
use execution::{next_exit, ExitRule, ExitState};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

fn policy(t2: Decimal, trail: Decimal) -> ExitPolicy {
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
            trigger_close_lte: trail,
        },
        review_after_entry_bars: 2,
        time_stop_bar: 23,
        final_target: Some(FinalTarget {
            trigger_close_gte: t2,
        }),
        time_stop_session: None,
    }
}

const DONE: ExitState = ExitState {
    scale_out_submitted: true,
    scale_out_working: false,
};
const WORKING: ExitState = ExitState {
    scale_out_submitted: true,
    scale_out_working: true,
};

#[test]
fn final_target_beats_trailing_and_time_stop_on_the_same_bar() {
    // Inverted geometry: close 51.10 satisfies T2 (>= 51.10) and trailing (<= 51.20), at the time stop.
    let p = policy(dec!(51.10), dec!(51.20));
    assert_eq!(
        next_exit(&p, DONE, 23, dec!(51.10), 15),
        Some((ExitRule::FinalTarget, 15, dec!(51.10)))
    );
    // Same, before the time-stop bar (FinalTarget over Trailing alone).
    assert_eq!(
        next_exit(&p, DONE, 21, dec!(51.10), 15),
        Some((ExitRule::FinalTarget, 15, dec!(51.10)))
    );
}

#[test]
fn final_target_beats_time_stop_with_standard_geometry() {
    let p = policy(dec!(51.10), dec!(50.60));
    assert_eq!(
        next_exit(&p, DONE, 23, dec!(51.12), 15),
        Some((ExitRule::FinalTarget, 15, dec!(51.10)))
    );
}

#[test]
fn trailing_beats_time_stop_on_the_same_bar() {
    let p = policy(dec!(51.10), dec!(50.60));
    assert_eq!(
        next_exit(&p, DONE, 23, dec!(50.58), 15),
        Some((ExitRule::Trailing, 15, dec!(50.60)))
    );
    // And a later bar (>= time stop) still prefers Trailing.
    assert_eq!(
        next_exit(&p, DONE, 25, dec!(50.58), 15),
        Some((ExitRule::Trailing, 15, dec!(50.60)))
    );
}

#[test]
fn final_target_does_not_fire_before_the_scale_out_fill() {
    // Scale-out working: T2 matches but is gated, so Trailing (inverted geometry) wins.
    let inverted = policy(dec!(51.10), dec!(51.20));
    assert_eq!(
        next_exit(&inverted, WORKING, 21, dec!(51.10), 15),
        Some((ExitRule::Trailing, 15, dec!(51.20)))
    );
    // Scale-out working at the time-stop bar with T2 matching only: TimeStop wins.
    let std = policy(dec!(51.10), dec!(50.60));
    assert_eq!(
        next_exit(&std, WORKING, 23, dec!(51.12), 15),
        Some((ExitRule::TimeStop, 15, dec!(51.12)))
    );
    // Both gated and Trailing absent: nothing fires before the time stop.
    assert_eq!(next_exit(&std, WORKING, 21, dec!(51.12), 15), None);
    // Once the scale-out is filled, T2 fires at the same close.
    assert_eq!(
        next_exit(&std, DONE, 21, dec!(51.12), 15),
        Some((ExitRule::FinalTarget, 15, dec!(51.10)))
    );
}
