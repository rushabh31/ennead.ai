//! The paper position agent's exit-policy registry (plan D2 b): a policy id and a frame give a
//! reduce-only action or a refusal. Never widens a stop, never sells more than held minus pending.
use execution::exit_registry::{decide, ExitAction, PolicyId, PositionFrame, Refusal};
use proptest::prelude::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;

fn frame(held: i64, pending: i64) -> PositionFrame {
    PositionFrame {
        position_generation: 3,
        held_qty: held,
        pending_exit_qty: pending,
        avg_cost: dec!(50.01),
        stop: dec!(49.50),
        scale_out_trigger: dec!(50.60),
        final_target: Some(dec!(51.00)),
        mark: Some(dec!(50.68)),
        tick: dec!(0.01),
    }
}

#[test]
fn ids_round_trip_and_unknown_ids_are_refused() {
    for id in PolicyId::ALL {
        assert_eq!(id.as_str().parse::<PolicyId>(), Ok(id));
    }
    assert!("momentum_fade/v3".parse::<PolicyId>().is_err());
}

#[test]
fn exit_all_sells_what_is_held_and_not_already_being_sold() {
    assert_eq!(
        decide(PolicyId::ExitAll, None, &frame(500, 120)),
        Ok(ExitAction::Sell { qty: 380 })
    );
    assert_eq!(
        decide(PolicyId::ExitAll, None, &frame(500, 500)),
        Err(Refusal::NothingFree)
    );
    assert_eq!(
        decide(PolicyId::ExitAll, None, &frame(0, 0)),
        Err(Refusal::NothingHeld)
    );
    assert_eq!(
        decide(PolicyId::ExitAll, Some(5000), &frame(500, 0)),
        Err(Refusal::FractionNotAllowed)
    );
}

#[test]
fn trim_sells_a_fixed_fraction_floored_and_capped_at_what_is_free() {
    assert_eq!(
        decide(PolicyId::Trim, Some(5000), &frame(1000, 0)),
        Ok(ExitAction::Sell { qty: 500 })
    );
    assert_eq!(
        decide(PolicyId::Trim, Some(7500), &frame(1000, 600)),
        Ok(ExitAction::Sell { qty: 400 })
    );
    assert_eq!(
        decide(PolicyId::Trim, Some(2500), &frame(3, 0)),
        Err(Refusal::ZeroQuantity)
    );
    assert_eq!(
        decide(PolicyId::Trim, Some(3000), &frame(1000, 0)),
        Err(Refusal::FractionNotAllowed)
    );
    assert_eq!(
        decide(PolicyId::Trim, None, &frame(1000, 0)),
        Err(Refusal::FractionRequired)
    );
}

#[test]
fn tighten_to_breakeven_raises_the_stop_to_the_cost_rounded_up_to_the_tick() {
    let mut f = frame(500, 0);
    f.avg_cost = dec!(50.0125);
    assert_eq!(
        decide(PolicyId::TightenToBreakeven, None, &f),
        Ok(ExitAction::RaiseStop {
            from: dec!(49.50),
            to: dec!(50.02)
        })
    );
}

#[test]
fn tighten_never_widens_and_never_lands_at_or_above_the_mark() {
    let mut f = frame(500, 0);
    f.stop = dec!(50.01);
    assert_eq!(
        decide(PolicyId::TightenToBreakeven, None, &f),
        Err(Refusal::NotTighter)
    );
    let mut f = frame(500, 0);
    f.mark = Some(dec!(50.01));
    assert_eq!(
        decide(PolicyId::TightenToBreakeven, None, &f),
        Err(Refusal::AtOrAboveMark)
    );
    let mut f = frame(500, 0);
    f.mark = None;
    assert_eq!(
        decide(PolicyId::TightenToBreakeven, None, &f),
        Err(Refusal::NoMark)
    );
    assert_eq!(
        decide(PolicyId::TightenToBreakeven, None, &frame(0, 0)),
        Err(Refusal::NothingHeld)
    );
}

proptest! {
    #[test]
    fn no_action_sells_more_than_free_or_lowers_the_stop(
        held in 0i64..5000,
        pending in 0i64..6000,
        id in 0usize..3,
        frac in prop::sample::select(vec![None, Some(2500i64), Some(5000), Some(7500), Some(10000)]),
        stop_c in 1i64..10000,
        cost_c in 1i64..10000,
        mark_c in prop::option::of(1i64..10000),
    ) {
        let f = PositionFrame {
            position_generation: 0,
            held_qty: held,
            pending_exit_qty: pending,
            avg_cost: Decimal::new(cost_c, 2),
            stop: Decimal::new(stop_c, 2),
            scale_out_trigger: dec!(100.00),
            final_target: None,
            mark: mark_c.map(|m| Decimal::new(m, 2)),
            tick: dec!(0.01),
        };
        match decide(PolicyId::ALL[id], frac, &f) {
            Ok(ExitAction::Sell { qty }) => {
                prop_assert!(qty >= 1);
                prop_assert!(qty <= held - pending);
            }
            Ok(ExitAction::RaiseStop { from, to }) => {
                prop_assert_eq!(from, f.stop);
                prop_assert!(to > f.stop);
                prop_assert!(to < f.mark.unwrap());
            }
            Err(_) => {}
        }
    }
}
