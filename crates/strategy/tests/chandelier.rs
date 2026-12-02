//! The ATR chandelier trail (LeBeau): `highest close since entry - mult * ATR(period)`, floored
//! to the tick, and a held position's trailing level only ever rises.
use chrono::{DateTime, Duration, Utc};
use market::Bar;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use strategy::signals::exits::{chandelier_level, ratchet_trailing};

fn open() -> DateTime<Utc> {
    "2026-12-01T14:30:00Z".parse().unwrap()
}

/// Bars with a constant high-low range of `range` around each close (so every true range is
/// `range` while closes move by less than half of it), oldest first.
fn bars(closes: &[Decimal], range: Decimal) -> Vec<Bar> {
    closes
        .iter()
        .enumerate()
        .map(|(i, c)| Bar {
            bar: i as u32,
            start: open() + Duration::minutes(i as i64),
            open: *c,
            high: *c + range / dec!(2),
            low: *c - range / dec!(2),
            close: *c,
            volume: 1000,
        })
        .collect()
}

#[test]
fn the_level_is_the_highest_close_since_entry_less_mult_atr() {
    // ATR(3) of a constant 0.80 range is 0.80. Entry at bar 2; highest close since then 100.40.
    let b = bars(
        &[
            dec!(100.00),
            dec!(100.05),
            dec!(100.10),
            dec!(100.40),
            dec!(100.30),
        ],
        dec!(0.80),
    );
    // 100.40 - 3 * 0.80 = 98.00
    assert_eq!(
        chandelier_level(&b, 2, 3, dec!(3), dec!(0.01)),
        Some(dec!(98.00))
    );
    // A close before entry never counts: entry at bar 4 sees only 100.30.
    assert_eq!(
        chandelier_level(&b, 4, 3, dec!(3), dec!(0.01)),
        Some(dec!(97.90))
    );
}

#[test]
fn the_level_is_floored_to_the_tick_so_it_is_never_tighter_than_the_rule() {
    // ATR(2) of a constant 0.203 range: 100.05 - 2.5 * 0.203 = 99.5425, floored to 99.54.
    let b = bars(&[dec!(100.00), dec!(100.05)], dec!(0.203));
    assert_eq!(
        chandelier_level(&b, 0, 2, dec!(2.5), dec!(0.01)),
        Some(dec!(99.54))
    );
}

#[test]
fn no_level_without_enough_bars_or_a_bar_since_entry() {
    let b = bars(&[dec!(100.00), dec!(100.10)], dec!(0.20));
    assert_eq!(
        chandelier_level(&b, 0, 5, dec!(3), dec!(0.01)),
        None,
        "ATR warmup"
    );
    assert_eq!(
        chandelier_level(&b, 9, 2, dec!(3), dec!(0.01)),
        None,
        "entry after the last bar"
    );
    assert_eq!(chandelier_level(&[], 0, 2, dec!(3), dec!(0.01)), None);
    assert_eq!(
        chandelier_level(&b, 0, 2, dec!(3), dec!(0)),
        None,
        "a zero tick is refused"
    );
    // A level at or below zero is no level.
    assert_eq!(chandelier_level(&b, 0, 2, dec!(1000), dec!(0.01)), None);
}

#[test]
fn the_trailing_level_only_ever_rises() {
    assert_eq!(
        ratchet_trailing(dec!(99.50), Some(dec!(99.80))),
        dec!(99.80)
    );
    assert_eq!(
        ratchet_trailing(dec!(99.50), Some(dec!(99.20))),
        dec!(99.50)
    );
    assert_eq!(ratchet_trailing(dec!(99.50), None), dec!(99.50));
}

#[test]
fn a_rally_then_a_pullback_locks_in_the_gain() {
    // Enter at 100.00, rally to 102.00, then fall back: the trail follows the high up and the
    // first close at or below it is above the entry, so the trade exits in profit.
    let mut closes: Vec<Decimal> = vec![dec!(100.00); 5];
    closes.extend((1..=20).map(|i| dec!(100.00) + Decimal::from(i) * dec!(0.10)));
    let mut trail = dec!(99.40);
    let mut exited_at = None;
    for down in 1..=20 {
        let mut path = closes.clone();
        path.extend((1..=down).map(|i| dec!(102.00) - Decimal::from(i) * dec!(0.10)));
        let b = bars(&path, dec!(0.20));
        trail = ratchet_trailing(trail, chandelier_level(&b, 4, 14, dec!(3), dec!(0.01)));
        if *path.last().unwrap() <= trail {
            exited_at = Some(*path.last().unwrap());
            break;
        }
    }
    let exit = exited_at.expect("the trail never fired");
    assert!(
        exit > dec!(100.00),
        "exited at {exit}, at or below the entry"
    );
}

/// A flat tape (every bar's range is zero) has no volatility to trail by: the level would equal
/// the highest close and the next close would sell the whole position. No level then.
#[test]
fn a_flat_tape_has_no_level() {
    let b = bars(&[dec!(50.00); 20], dec!(0));
    assert_eq!(chandelier_level(&b, 0, 14, dec!(3), dec!(0.01)), None);
}
