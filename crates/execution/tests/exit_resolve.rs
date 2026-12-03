//! Relative exit resolution: bp offsets from the average entry price, tick-rounded half-even.
use domain::proposal::{ExitPolicy, FinalTarget};
use execution::{
    average_entry_price, resolve_exit_policy, EntryFill, RelativeExitPolicy, RelativeFinalTarget,
    ResolveError,
};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use std::path::PathBuf;

fn repo(p: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(p)
}

/// The geometry every market manifest declares (derived from the earnings fixture at 50.03).
fn fixture_geometry() -> RelativeExitPolicy {
    serde_json::from_value(serde_json::json!({
        "protective_stop": {"offset_bp": "-105.94", "order_type": "stop", "native_required": true},
        "scale_out": {"trigger_offset_bp": "143.91", "fraction_of_filled": "0.625"},
        "trailing_exit": {"after_scale_out": true, "trigger_offset_bp": "113.93"},
        "review_after_entry_bars": 2,
        "time_stop_after_entry_minutes": 11
    }))
    .unwrap()
}

fn fill(quantity: i64, price: Decimal) -> EntryFill {
    EntryFill { quantity, price }
}

fn fixture_exit_policy() -> ExitPolicy {
    let text = std::fs::read_to_string(repo("fixtures/earnings-session/session.json")).unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    serde_json::from_value(v["exit_policy"].clone()).unwrap()
}

#[test]
fn partial_fill_average_entry_is_volume_weighted_and_exact() {
    // E1 16 @ 50.00 and E2 24 @ 50.05: 2001.20 / 40.
    let fills = [fill(16, dec!(50.00)), fill(24, dec!(50.05))];
    assert_eq!(average_entry_price(&fills).unwrap(), dec!(50.03));
    assert_eq!(average_entry_price(&fills[..1]).unwrap(), dec!(50.00));
    assert_eq!(average_entry_price(&[]), Err(ResolveError::NoFills));
    assert_eq!(
        average_entry_price(&[fill(0, dec!(50))]),
        Err(ResolveError::InvalidFill)
    );
    assert_eq!(
        average_entry_price(&[fill(5, dec!(0))]),
        Err(ResolveError::InvalidFill)
    );
}

#[test]
fn fixture_fills_resolve_back_to_the_fixture_exit_policy() {
    // Round trip: the derived distances at the fixture's own fills give back its absolute levels.
    let fills = [fill(16, dec!(50.00)), fill(24, dec!(50.05))];
    let resolved =
        resolve_exit_policy(&fixture_geometry(), &fills, dec!(0.01), 1, 12, 390).unwrap();
    assert_eq!(resolved, fixture_exit_policy());
    assert_eq!(resolved.protective_stop.trigger, dec!(49.50));
    assert_eq!(resolved.scale_out.trigger_close_gte, dec!(50.75));
    assert_eq!(resolved.scale_out.quantity, 25);
    assert_eq!(resolved.trailing_exit.trigger_close_lte, dec!(50.60));
    assert_eq!(resolved.time_stop_bar, 23);
}

#[test]
fn first_partial_fill_resolves_from_the_fills_so_far() {
    // After E1 only (16 @ 50.00): 49.47035.. -> 49.47, 50.71955 -> 50.72, 50.56965 -> 50.57.
    let resolved = resolve_exit_policy(
        &fixture_geometry(),
        &[fill(16, dec!(50.00))],
        dec!(0.01),
        1,
        12,
        390,
    )
    .unwrap();
    assert_eq!(resolved.protective_stop.trigger, dec!(49.47));
    assert_eq!(resolved.scale_out.trigger_close_gte, dec!(50.72));
    assert_eq!(resolved.trailing_exit.trigger_close_lte, dec!(50.57));
    // floor(16 * 0.625) = 10.
    assert_eq!(resolved.scale_out.quantity, 10);
}

fn flat(stop_bp: Decimal) -> RelativeExitPolicy {
    let mut g = fixture_geometry();
    g.protective_stop.offset_bp = stop_bp;
    g
}

#[test]
fn tick_rounding_is_half_even() {
    let fills = [fill(10, dec!(50.00))];
    // -1 bp: 49.995 is 4999.5 ticks -> 5000 (even) -> 50.00. Half-up would also say 50.00.
    // -3 bp: 49.985 is 4998.5 ticks -> 4998 (even) -> 49.98. Half-up would say 49.99.
    // -5 bp: 49.975 is 4997.5 ticks -> 4998 (even) -> 49.98.
    let stop = |bp| {
        resolve_exit_policy(&flat(bp), &fills, dec!(0.01), 1, 0, 390)
            .map(|p| p.protective_stop.trigger)
    };
    assert_eq!(stop(dec!(-3)), Ok(dec!(49.98)));
    assert_eq!(stop(dec!(-5)), Ok(dec!(49.98)));
    assert_eq!(stop(dec!(-1)), Err(ResolveError::Ordering));
    // A 0.05 tick: 49.4703.. is 989.406 ticks -> 989 -> 49.45.
    let coarse =
        resolve_exit_policy(&fixture_geometry(), &fills[..], dec!(0.05), 1, 0, 390).unwrap();
    assert_eq!(coarse.protective_stop.trigger, dec!(49.45));
    assert_eq!(coarse.scale_out.trigger_close_gte, dec!(50.70));
    assert_eq!(coarse.trailing_exit.trigger_close_lte, dec!(50.55));
}

#[test]
fn prices_beyond_two_decimals_are_refused_not_rounded() {
    let fills = [fill(10, dec!(50.00))];
    assert_eq!(
        resolve_exit_policy(&fixture_geometry(), &fills, dec!(0.005), 1, 0, 390),
        Err(ResolveError::NotTwoDecimals)
    );
    assert_eq!(
        resolve_exit_policy(&fixture_geometry(), &fills, dec!(0), 1, 0, 390),
        Err(ResolveError::InvalidTick)
    );
}

#[test]
fn scale_out_quantity_is_floored_to_lots_and_never_zero() {
    let g = fixture_geometry();
    // floor(40 * 0.625) = 25, floored to a lot of 10 -> 20.
    let fills = [fill(40, dec!(50.03))];
    assert_eq!(
        resolve_exit_policy(&g, &fills, dec!(0.01), 10, 0, 390)
            .unwrap()
            .scale_out
            .quantity,
        20
    );
    // floor(1 * 0.625) = 0: refused rather than a zero-share exit.
    assert_eq!(
        resolve_exit_policy(&g, &[fill(1, dec!(50))], dec!(0.01), 1, 0, 390),
        Err(ResolveError::ScaleOutBelowOneLot)
    );
}

#[test]
fn time_stop_counts_minutes_from_entry_and_never_passes_the_close() {
    let g = fixture_geometry();
    let fills = [fill(40, dec!(50.03))];
    let at = |entry, close| {
        resolve_exit_policy(&g, &fills, dec!(0.01), 1, entry, close)
            .unwrap()
            .time_stop_bar
    };
    assert_eq!(at(12, 390), 23);
    assert_eq!(at(100, 390), 111);
    assert_eq!(at(385, 389), 389);
}

#[test]
fn incoherent_geometry_is_refused() {
    let fills = [fill(40, dec!(50.03))];
    // A stop above entry.
    assert_eq!(
        resolve_exit_policy(&flat(dec!(10)), &fills, dec!(0.01), 1, 0, 390),
        Err(ResolveError::Ordering)
    );
    // A fraction outside (0, 1].
    let mut g = fixture_geometry();
    g.scale_out.fraction_of_filled = dec!(1.5);
    assert_eq!(
        resolve_exit_policy(&g, &fills, dec!(0.01), 1, 0, 390),
        Err(ResolveError::InvalidFraction)
    );
    // A stop at or below zero.
    assert_eq!(
        resolve_exit_policy(&flat(dec!(-10000)), &fills, dec!(0.01), 1, 0, 390),
        Err(ResolveError::Ordering)
    );
}

#[test]
fn every_market_manifest_relative_exit_parses_and_resolves_to_the_fixture_geometry() {
    // Cross-check against the strategy crate's copy of the schema type: the on-disk JSON must
    // deserialize into this crate's type too (both deny unknown fields).
    let fills = [fill(16, dec!(50.00)), fill(24, dec!(50.05))];
    let dir = repo("strategies/market");
    let mut seen = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path().join("manifest.json");
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let rel: RelativeExitPolicy = serde_json::from_value(v["relative_exit"].clone()).unwrap();
        let resolved = resolve_exit_policy(&rel, &fills, dec!(0.01), 1, 12, 390).unwrap();
        if rel.chandelier.is_some() {
            // The technical-analysis library has its own geometry (not the fixture's): it
            // resolves coherently, with the trail protecting from entry (between stop and entry).
            let p = &resolved;
            assert!(!p.trailing_exit.after_scale_out, "{}", path.display());
            assert!(
                p.protective_stop.trigger < p.trailing_exit.trigger_close_lte
                    && p.trailing_exit.trigger_close_lte < dec!(50.03)
                    && dec!(50.03) < p.scale_out.trigger_close_gte
                    && p.final_target.as_ref().unwrap().trigger_close_gte
                        > p.scale_out.trigger_close_gte,
                "{}",
                path.display()
            );
            seen += 1;
            continue;
        }
        if v["relative_exit"]["protective_stop"]["offset_bp"] != "-105.94" {
            // Finding-edge versions (intraday momentum, the daily swing pair) carry their own
            // levels, not the fixture's: they resolve coherently around the 50.03 anchor.
            let p = &resolved;
            assert!(
                p.protective_stop.trigger < dec!(50.03)
                    && dec!(50.03) < p.scale_out.trigger_close_gte,
                "{}",
                path.display()
            );
            seen += 1;
            continue;
        }
        let mut expected = fixture_exit_policy();
        expected.protective_stop.native_required = v["relative_exit"]["protective_stop"]
            ["native_required"]
            .as_bool()
            .unwrap();
        // A manifest with a relative final target (market `@6`, 213.87 bp) resolves to 51.10.
        if rel.final_target.is_some() {
            expected.final_target = Some(FinalTarget {
                trigger_close_gte: dec!(51.10),
            });
        }
        assert_eq!(resolved, expected, "{}", path.display());
        seen += 1;
    }
    assert!(seen >= 3, "{seen}");
}

fn with_t2(bp: Decimal) -> RelativeExitPolicy {
    let mut g = fixture_geometry();
    g.final_target = Some(RelativeFinalTarget {
        trigger_offset_bp: bp,
    });
    g
}

#[test]
fn relative_final_target_resolves_at_the_anchor_rounded_to_the_tick() {
    // (51.10 / 50.03 − 1) × 10⁴ = 213.87 bp; 50.03 × 1.021387 = 51.1000... → 51.10.
    let fills = [fill(16, dec!(50.00)), fill(24, dec!(50.05))];
    let p = resolve_exit_policy(&with_t2(dec!(213.87)), &fills, dec!(0.01), 1, 12, 390).unwrap();
    assert_eq!(
        p.final_target,
        Some(FinalTarget {
            trigger_close_gte: dec!(51.10)
        })
    );
    assert_eq!(p.final_target.unwrap().trigger_close_gte.scale(), 2);
    // A coarser tick rounds half-even: 51.1000 / 0.05 = 1022 ticks.
    let p = resolve_exit_policy(&with_t2(dec!(213.87)), &fills, dec!(0.05), 1, 12, 390).unwrap();
    assert_eq!(p.final_target.unwrap().trigger_close_gte, dec!(51.10));
    // Without one, none (and the JSON form without the key parses as before).
    let p = resolve_exit_policy(&fixture_geometry(), &fills, dec!(0.01), 1, 12, 390).unwrap();
    assert_eq!(p.final_target, None);
}

#[test]
fn relative_final_target_parses_from_json_and_round_trips() {
    let mut v = serde_json::to_value(fixture_geometry()).unwrap();
    assert!(v.get("final_target").is_none());
    v["final_target"] = serde_json::json!({"trigger_offset_bp": "213.87"});
    let rel: RelativeExitPolicy = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(rel, with_t2(dec!(213.87)));
    assert_eq!(serde_json::to_value(&rel).unwrap(), v);
    // Unknown fields are still refused.
    v["final_target"]["extra"] = serde_json::json!(1);
    assert!(serde_json::from_value::<RelativeExitPolicy>(v).is_err());
}

#[test]
fn a_final_target_at_or_below_the_scale_out_is_refused() {
    let fills = [fill(40, dec!(50.03))];
    // Equal to the scale-out trigger (143.91 bp → 50.75).
    assert_eq!(
        resolve_exit_policy(&with_t2(dec!(143.91)), &fills, dec!(0.01), 1, 12, 390),
        Err(ResolveError::Ordering)
    );
    assert_eq!(
        resolve_exit_policy(&with_t2(dec!(100)), &fills, dec!(0.01), 1, 12, 390),
        Err(ResolveError::Ordering)
    );
}
