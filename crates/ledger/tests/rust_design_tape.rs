//! L1: the spec's cash arithmetic (§16, 16A–16G) booked through the existing ledger.
//! Golden values: `contracts/test-vectors/rust-design.json#scenarios`.
use chrono::{DateTime, TimeZone, Utc};
use domain::ids::{AccountId, MandateId, RunId};
use domain::money::parse_decimal;
use execution::Side;
use ledger::*;
use rust_decimal::Decimal;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::PathBuf;
use uuid::Uuid;

const INSTRUMENT: &str = "SYN:RDT";

fn scenario(id: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../contracts/test-vectors/rust-design.json");
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    v["scenarios"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == id)
        .unwrap_or_else(|| panic!("scenario {id} missing"))
        .clone()
}

fn d(v: &Value) -> Decimal {
    parse_decimal(v.as_str().unwrap()).unwrap()
}

/// Sim time: fill *i* at `2026-11-20T15:00:00Z + i min`.
fn at(i: usize) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 20, 15, 0, 0).unwrap() + chrono::Duration::minutes(i as i64)
}

fn fills(s: &Value, key: &str) -> Vec<(i64, Decimal)> {
    s[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| (f[0].as_i64().unwrap(), d(&f[1])))
        .collect()
}

struct Booked {
    journals: Vec<JournalEntry>,
    /// Lot matches per sell, in vector order.
    sells: Vec<Vec<LotMatchFact>>,
    lots: Vec<LotView>,
}

/// Books the scenario's buys then sells; the whole fee is charged on the first buy.
fn book(s: &Value) -> Booked {
    let mandate = MandateId::from_uuid(Uuid::from_u128(10));
    let run = Some(RunId::from_uuid(Uuid::from_u128(1042)));
    let account = AccountId::from_uuid(Uuid::from_u128(2));
    let mut journals = vec![opening(account, Decimal::from(100_000), at(0))];
    let mut lots: Vec<LotView> = Vec::new();
    let mut sells = Vec::new();
    let mut fee_left = d(&s["fees"]);
    let tape = fills(s, "buys")
        .into_iter()
        .map(|f| (Side::Buy, f))
        .chain(fills(s, "sells").into_iter().map(|f| (Side::Sell, f)));
    for (i, (side, (qty, price))) in tape.enumerate() {
        let e = ExecutionFact {
            execution_id: format!("X{i}"),
            instrument_id: INSTRUMENT.into(),
            side,
            qty,
            price,
            fee: std::mem::take(&mut fee_left),
            at: at(i + 1),
            mandate_id: mandate,
            run_id: run,
        };
        match side {
            Side::Buy => {
                let (j, lot) = entry_fill(&e);
                lots.push(LotView {
                    lot_id: Uuid::from_u128(i as u128 + 1),
                    open_execution_id: lot.open_execution_id,
                    opened_at: e.at,
                    qty_open: lot.qty,
                    unit_cost: lot.unit_cost,
                });
                journals.push(j);
            }
            Side::Sell => {
                let (j, m) = exit_fill(&e, &lots).unwrap();
                for x in &m {
                    lots.iter_mut()
                        .find(|l| l.lot_id == x.lot_id)
                        .unwrap()
                        .qty_open -= x.qty;
                }
                journals.push(j);
                sells.push(m);
            }
        }
        journals.extend(fee(&e));
    }
    Booked {
        journals,
        sells,
        lots,
    }
}

fn sum(journals: &[JournalEntry], account: &str) -> Decimal {
    journals
        .iter()
        .flat_map(|j| &j.postings)
        .filter(|p| p.account == account)
        .map(|p| p.amount)
        .sum()
}

fn gross_of(m: &[Vec<LotMatchFact>]) -> Decimal {
    m.iter().flatten().map(|x| x.realized).sum()
}

/// Gross, net, flat position and balanced postings, against the vector.
fn check(id: &str) -> (Value, Booked) {
    let s = scenario(id);
    let b = book(&s);
    let gross = d(&s["gross"]);
    let net = d(&s["net"]);
    let fees = d(&s["fees"]);

    for j in &b.journals {
        assert!(is_balanced(j), "{id}: unbalanced {}", j.source_key);
    }
    let keys: BTreeSet<_> = b.journals.iter().map(|j| &j.source_key).collect();
    assert_eq!(keys.len(), b.journals.len(), "{id}: a fill booked twice");

    // Flat: every lot closed and no cost basis left on the books.
    assert!(b.lots.iter().all(|l| l.qty_open == 0), "{id}: not flat");
    assert_eq!(
        sum(&b.journals, &securities_account(INSTRUMENT)),
        Decimal::ZERO,
        "{id}: securities left"
    );

    assert_eq!(gross_of(&b.sells), gross, "{id}: gross from lot matches");
    assert_eq!(-sum(&b.journals, REALIZED_PNL), gross, "{id}: gross booked");
    assert_eq!(sum(&b.journals, BROKER_FEES), fees, "{id}: fees booked");
    assert_eq!(gross - fees, net, "{id}: net");
    // Cash moved by the trade (opening excluded) is exactly the net result.
    assert_eq!(
        sum(&b.journals, CASH_TRADE_DATE) - Decimal::from(100_000),
        net,
        "{id}: cash"
    );
    (s, b)
}

#[test]
fn rust_design_scenario_01() {
    let (s, b) = check("01");
    let basis: Decimal = b.sells.iter().flatten().map(|m| m.basis).sum();
    let proceeds: Decimal = b.sells.iter().flatten().map(|m| m.proceeds).sum();
    assert_eq!(basis, d(&s["cash_paid"]));
    assert_eq!(proceeds, d(&s["proceeds"]));
    assert_eq!(basis / Decimal::from(1000), d(&s["avg_entry"]));
}

#[test]
fn rust_design_scenario_02() {
    check("02");
}

#[test]
fn rust_design_scenario_03() {
    check("03");
}

#[test]
fn rust_design_scenario_04() {
    let (s, _) = check("04");
    assert_eq!(s["exit_reason"], "TIME_LIMIT");
}

#[test]
fn rust_design_scenario_05() {
    let (s, _) = check("05");
    // The gap loss is the planned loss plus what slipped past the stop.
    assert_eq!(
        -d(&s["gross"]),
        d(&s["planned_loss"]) + d(&s["gross_loss_beyond_planned"])
    );
    // The exit filled below the stop trigger.
    assert!(fills(&s, "sells")[0].1 < d(&s["stop_trigger"]));
}

#[test]
fn rust_design_scenario_06() {
    let (s, b) = check("06");
    // The human took the first two sells, the agent the last.
    assert_eq!(gross_of(&b.sells[..2]), d(&s["human_gross"]));
    assert_eq!(gross_of(&b.sells[2..]), d(&s["agent_gross"]));
    // Preview: the human's 250 shares at a 50.74 bid.
    let preview: Decimal = b.sells[..2]
        .iter()
        .flatten()
        .map(|m| Decimal::from(m.qty) * parse_decimal("50.74").unwrap() - m.basis)
        .sum();
    assert_eq!(preview, d(&s["preview_gross_at_bid_50_74"]));
}

#[test]
fn rust_design_scenario_07() {
    check("07");
}

#[test]
fn rust_design_scenario_08() {
    check("08");
}

#[test]
fn rust_design_scenario_12() {
    check("12");
}

#[test]
fn rust_design_scenario_14() {
    check("14");
}

#[test]
fn rust_design_scenario_17() {
    check("17");
}

/// Every scenario in the vector has a test above.
#[test]
fn rust_design_scenarios_all_covered() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../contracts/test-vectors/rust-design.json");
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let ids: Vec<&str> = v["scenarios"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        ["01", "02", "03", "04", "05", "06", "07", "08", "12", "14", "17"]
    );
}
