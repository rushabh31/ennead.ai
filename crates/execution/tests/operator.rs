//! rust-design.json#operator and #allocation: pure operator-command reducers.
use execution::operator::*;
use serde_json::Value;

fn vectors() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../contracts/test-vectors/rust-design.json"
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn case(id: &str) -> Value {
    vectors()["operator"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
        .unwrap_or_else(|| panic!("no operator case {id}"))
        .clone()
}

fn int(v: &Value) -> i64 {
    v.as_i64().unwrap()
}

#[test]
fn take_profit_percent_resolves_06() {
    let c = case("06-resolve");
    let held = int(&c["held"]);
    let qty = resolve_take_profit(held, TakeProfit::PercentBp(int(&c["percent_bp"]))).unwrap();
    assert_eq!(qty, int(&c["expect"]["qty"]));
    assert_eq!(held - qty, int(&c["expect"]["desired_residual"]));
}

#[test]
fn take_profit_zero_result_is_refused() {
    let c = case("zero-result");
    assert_eq!(c["expect"]["refused"], true);
    let r = resolve_take_profit(
        int(&c["held"]),
        TakeProfit::PercentBp(int(&c["percent_bp"])),
    );
    assert_eq!(r, Err(Refusal::ZeroQuantity));
}

#[test]
fn take_profit_qty_bounds() {
    assert_eq!(resolve_take_profit(1000, TakeProfit::Qty(250)), Ok(250));
    assert_eq!(resolve_take_profit(1000, TakeProfit::Qty(1000)), Ok(1000));
    assert_eq!(
        resolve_take_profit(1000, TakeProfit::Qty(1001)),
        Err(Refusal::AboveHeld)
    );
    assert_eq!(
        resolve_take_profit(1000, TakeProfit::Qty(0)),
        Err(Refusal::ZeroQuantity)
    );
    assert_eq!(
        resolve_take_profit(1000, TakeProfit::Qty(-5)),
        Err(Refusal::ZeroQuantity)
    );
    assert_eq!(
        resolve_take_profit(0, TakeProfit::Qty(1)),
        Err(Refusal::NotHeld)
    );
    assert_eq!(
        resolve_take_profit(1000, TakeProfit::PercentBp(10_001)),
        Err(Refusal::BadPercent)
    );
    assert_eq!(
        resolve_take_profit(1000, TakeProfit::PercentBp(0)),
        Err(Refusal::ZeroQuantity)
    );
    assert_eq!(
        resolve_take_profit(1000, TakeProfit::PercentBp(10_000)),
        Ok(1000)
    );
    // 33.33% of 1000 = 333.3 rounds down.
    assert_eq!(
        resolve_take_profit(1000, TakeProfit::PercentBp(3333)),
        Ok(333)
    );
    assert_eq!(Refusal::ZeroQuantity.code(), "ZERO_QUANTITY");
}

#[test]
fn remaining_to_sell_16a_and_16b() {
    for id in ["16a", "16b"] {
        let c = case(id);
        let held_now = int(&c["held_now"]);
        let desired = int(&c["desired_residual"]);
        let sell = remaining_to_sell(
            int(&c["accepted_start"]),
            desired,
            held_now,
            int(&c["pending_exit"]),
        );
        assert_eq!(sell, int(&c["expect"]["sell"]), "case {id}");
        if c["expect"]["status"] == "Completed" {
            assert!(
                held_now <= desired,
                "case {id}: completed means at or below residual"
            );
            assert_eq!(held_now - sell, int(&c["expect"]["remaining"]));
        }
    }
}

#[test]
fn remaining_to_sell_is_bounded() {
    for start in [0, 10, 1000] {
        for desired in [0, 5, 750, 1000] {
            for held in [0, 3, 700, 900, 1000] {
                for pending in [0, 1, 100, 900, 2000] {
                    let s = remaining_to_sell(start, desired, held, pending);
                    assert!(s >= 0);
                    assert!(s <= (held - pending).max(0));
                    assert!(
                        s <= (start - desired).max(0),
                        "never more than the command asked"
                    );
                    assert!(s <= (held - desired).max(0), "never below the residual");
                }
            }
        }
    }
    // Pending exits count against what is still to sell.
    assert_eq!(remaining_to_sell(1000, 750, 1000, 100), 150);
    // A late entry fill does not grow the take-profit beyond what was accepted.
    assert_eq!(remaining_to_sell(1000, 750, 1100, 0), 250);
}

#[test]
fn close_all_already_flat_10() {
    let c = case("10");
    let p = close_all(int(&c["held"]), 0, c["working_entry"].as_bool().unwrap());
    assert!(p.already_flat);
    assert!(!p.cancel_entry);
    assert_eq!(p.sell, int(&c["expect"]["sell"]));
}

#[test]
fn close_all_late_entry_fill_17() {
    let c = case("17");
    let held = int(&c["held"]);
    let first = close_all(held, 0, c["working_entry"].as_bool().unwrap());
    assert_eq!(
        first.cancel_entry,
        c["expect"]["cancel_entry"].as_bool().unwrap()
    );
    assert!(!first.already_flat);
    assert_eq!(first.sell, held);
    // The entry fills late before its cancel lands: the reducer runs again on the new holding,
    // with the first exit still pending.
    let late = int(&c["late_entry_fill"]);
    let second = close_all(held + late, first.sell, false);
    assert!(!second.cancel_entry);
    assert_eq!(first.sell + second.sell, int(&c["expect"]["total_sold"]));
    // Both exits fill: flat.
    let after = close_all(0, 0, false);
    assert_eq!(after.already_flat, c["expect"]["flat"].as_bool().unwrap());
}

#[test]
fn close_all_repeat_adds_no_order_18() {
    let c = case("18");
    let held = int(&c["held"]);
    let first = close_all(held, 0, false);
    assert_eq!(first.sell, held);
    let repeat = close_all(held, first.sell, false);
    assert_eq!(repeat.sell, int(&c["expect"]["orders_added_by_repeat"]));
    assert!(!repeat.cancel_entry);
}

#[test]
fn stale_epoch() {
    assert!(is_stale(3, 4));
    assert!(!is_stale(4, 4));
    assert!(is_stale(5, 4));
}

#[test]
fn split_by_bps_allocation_vectors() {
    for c in vectors()["allocation"].as_array().unwrap() {
        let bps: Vec<i64> = c["bps"].as_array().unwrap().iter().map(int).collect();
        let want: Vec<i64> = c["expect"].as_array().unwrap().iter().map(int).collect();
        assert_eq!(split_by_bps(int(&c["quantity"]), &bps), want, "{c}");
    }
}

#[test]
fn split_by_bps_sums_to_qty() {
    for qty in [0, 1, 7, 999, 1001, 12345] {
        for bps in [
            vec![10_000],
            vec![3333, 3333, 3334],
            vec![2500, 2500, 5000],
            vec![1, 9999],
        ] {
            let s = split_by_bps(qty, &bps);
            assert_eq!(s.len(), bps.len());
            assert_eq!(s.iter().sum::<i64>(), qty);
            assert!(s.iter().all(|&x| x >= 0));
        }
    }
}

#[test]
#[should_panic(expected = "split_by_bps")]
fn split_by_bps_refuses_weights_over_one() {
    split_by_bps(1000, &[10_000, 10_000, 10_000]);
}

#[test]
#[should_panic(expected = "split_by_bps")]
fn split_by_bps_refuses_negative_weight() {
    split_by_bps(1000, &[12_000, -2_000]);
}
