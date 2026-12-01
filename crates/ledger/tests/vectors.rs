//! Ledger contract vectors: accounting.json, numeric.json and the acceptance receipt.
use chrono::{DateTime, TimeZone, Utc};
use domain::enums::Environment;
use domain::ids::{AccountId, AttemptId, DecisionId, MandateId, RunId};
use domain::money::parse_decimal;
use execution::Side;
use ledger::*;
use proptest::prelude::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use uuid::Uuid;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn load(rel: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(root().join(rel)).unwrap()).unwrap()
}

fn d(v: &Value) -> Decimal {
    parse_decimal(v.as_str().unwrap()).unwrap()
}

fn at(minute: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 20, 15, minute, 0).unwrap()
}

fn fill(id: &str, side: Side, qty: i64, price: Decimal, minute: u32) -> ExecutionFact {
    ExecutionFact {
        execution_id: id.into(),
        instrument_id: "SYN:KITE".into(),
        side,
        qty,
        price,
        fee: dec!(0.10),
        at: at(minute),
        mandate_id: MandateId::from_uuid(Uuid::from_u128(10)),
        run_id: Some(RunId::from_uuid(Uuid::from_u128(1042))),
    }
}

/// (journals in vector order, lot matches per exit execution, fills)
fn fixture_journals() -> (Vec<JournalEntry>, Vec<(String, Vec<LotMatchFact>)>) {
    let account = AccountId::from_uuid("00000000-0000-4000-8000-000000000002".parse().unwrap());
    let mut journals = vec![opening(account, dec!(25884.60), at(0))];
    let mut lots: Vec<LotView> = Vec::new();
    let mut matches = Vec::new();
    for (i, f) in [
        fill("E1", Side::Buy, 16, dec!(50.00), 12),
        fill("E2", Side::Buy, 24, dec!(50.05), 13),
        fill("X1", Side::Sell, 25, dec!(50.80), 20),
        fill("X2", Side::Sell, 15, dec!(50.60), 23),
    ]
    .iter()
    .enumerate()
    {
        match f.side {
            Side::Buy => {
                let (j, lot) = entry_fill(f);
                lots.push(LotView {
                    lot_id: Uuid::from_u128(i as u128 + 1),
                    open_execution_id: lot.open_execution_id,
                    opened_at: f.at,
                    qty_open: lot.qty,
                    unit_cost: lot.unit_cost,
                });
                journals.push(j);
            }
            Side::Sell => {
                let (j, m) = exit_fill(f, &lots).unwrap();
                for x in &m {
                    lots.iter_mut()
                        .find(|l| l.lot_id == x.lot_id)
                        .unwrap()
                        .qty_open -= x.qty;
                }
                matches.push((f.execution_id.clone(), m));
                journals.push(j);
            }
        }
        journals.push(fee(f).unwrap());
    }
    check_lots(&lots, 0);
    (journals, matches)
}

fn check_lots(lots: &[LotView], position: i64) {
    invariants::check_lots_vs_position(lots, position).unwrap();
    assert!(invariants::check_lots_vs_position(lots, position + 1).is_err());
}

#[test]
fn fixture_journals_and_lot_matches_match_the_vector() {
    let vector = load("contracts/test-vectors/accounting.json");
    let (journals, matches) = fixture_journals();
    let expected: Vec<&Value> = vector["fixture_journals"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|j| j.get("postings").is_some())
        .filter(|j| j["kind"] != "allocation")
        .collect();
    assert_eq!(journals.len(), expected.len());
    for (j, e) in journals.iter().zip(&expected) {
        assert_eq!(j.source_key, e["source_key"].as_str().unwrap());
        assert_eq!(serde_json::to_value(j.kind).unwrap(), e["kind"]);
        let got: Vec<(String, Decimal)> = j
            .postings
            .iter()
            .map(|p| (p.account.clone(), p.amount))
            .collect();
        let want: Vec<(String, Decimal)> = e["postings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (p[0].as_str().unwrap().to_string(), d(&p[1])))
            .collect();
        assert_eq!(got, want, "{}", j.source_key);
        assert!(is_balanced(j));
        if j.kind != JournalKind::Opening {
            assert!(j.postings.iter().all(|p| p.mandate_id.is_some()));
        }
    }
    for (exec, got) in &matches {
        let e = expected
            .iter()
            .find(|e| e["source_key"] == format!("exec:{exec}"))
            .unwrap();
        let want = e["lot_matches"].as_array().unwrap();
        assert_eq!(got.len(), want.len());
        for (m, w) in got.iter().zip(want) {
            assert_eq!(m.qty, w["quantity"].as_i64().unwrap());
            assert_eq!(
                (m.basis, m.proceeds, m.realized),
                (d(&w["basis"]), d(&w["proceeds"]), d(&w["realized"]))
            );
        }
    }
}

#[test]
fn fixture_totals_and_charge_journals() {
    let vector = load("contracts/test-vectors/accounting.json");
    let totals = &vector["fixture_totals"];
    let (mut journals, _) = fixture_journals();
    let run = RunId::from_uuid(Uuid::from_u128(1042));
    let session = load("fixtures/earnings-session/session.json");
    for (i, role) in session["roles"].as_array().unwrap().iter().enumerate() {
        let attempt = AttemptId::from_uuid(Uuid::from_u128(i as u128 + 100));
        let j = model_charge(attempt, d(&role["cost"]), at(23), run);
        assert_eq!(j.source_key, format!("usage:{attempt}"));
        assert_eq!(j.kind, JournalKind::ModelCharge);
        assert_eq!(j.postings[0].account, "expense:research:llm");
        assert_eq!(j.postings[1].account, "payable:model_provider");
        journals.push(j);
    }
    let decision = DecisionId::from_uuid(Uuid::from_u128(7));
    let shared = allocation(
        "shared-research:2026-11-20",
        AllocationKind::SharedResearch,
        decision,
        dec!(0.12),
        at(23),
        run,
    );
    assert_eq!(
        shared.source_key,
        format!("alloc:shared-research:2026-11-20:{decision}")
    );
    assert_eq!(shared.postings[0].account, "expense:research:llm");
    let other = allocation(
        &format!("other-compute:{decision}"),
        AllocationKind::OtherCompute,
        decision,
        dec!(0.16),
        at(23),
        run,
    );
    assert_eq!(other.source_key, format!("alloc:other-compute:{decision}"));
    assert_eq!(other.postings[0].account, "expense:allocated:other");
    assert_eq!(other.postings[1].account, "payable:platform_allocation");
    journals.push(shared);
    journals.push(other);
    assert!(journals.iter().all(is_balanced));
    let sum = |account: &str| -> Decimal {
        journals
            .iter()
            .flat_map(|j| &j.postings)
            .filter(|p| p.account == account)
            .map(|p| p.amount)
            .sum()
    };
    let cash = sum("cash:broker:trade_date");
    assert_eq!(cash, d(&totals["account_cash_after"]));
    assert_eq!(cash - dec!(25884.60), d(&totals["broker_cash_change"]));
    assert_eq!(-sum("pnl:realized"), d(&totals["gross_realized"]));
    assert_eq!(sum("expense:broker_fees"), d(&totals["broker_fees"]));
    assert_eq!(sum("expense:research:llm"), d(&totals["llm_total"]));
    assert_eq!(
        sum("expense:allocated:other"),
        d(&totals["other_allocated"])
    );
    assert_eq!(
        -sum("pnl:realized")
            - sum("expense:broker_fees")
            - sum("expense:research:llm")
            - sum("expense:allocated:other"),
        d(&totals["net_contribution"])
    );
    invariants::check_balanced_cash(dec!(25912.00), Decimal::ZERO, cash).unwrap();
    assert!(invariants::check_balanced_cash(dec!(25912.00), dec!(1), cash).is_err());
}

#[test]
fn reversal_negates_and_fee_free_execution_has_no_fee_journal() {
    let mut f = fill("E1", Side::Buy, 16, dec!(50), 12);
    let (j, _) = entry_fill(&f);
    let r = reversal(&j, "reversal:exec:E1".into(), at(30));
    assert_eq!(r.kind, JournalKind::Reversal);
    assert_eq!(r.source_key, "reversal:exec:E1");
    for (a, b) in j.postings.iter().zip(&r.postings) {
        assert_eq!((&a.account, a.amount), (&b.account, -b.amount));
    }
    assert!(is_balanced(&r));
    f.fee = Decimal::ZERO;
    assert!(fee(&f).is_none());
    let mut unbalanced = j;
    unbalanced.postings.pop();
    assert!(!is_balanced(&unbalanced));
}

#[test]
fn selling_more_than_the_open_lots_is_rejected() {
    let lot = LotView {
        lot_id: Uuid::from_u128(1),
        open_execution_id: "E1".into(),
        opened_at: at(1),
        qty_open: 5,
        unit_cost: dec!(50),
    };
    let err = exit_fill(&fill("X1", Side::Sell, 6, dec!(51), 2), &[lot]).unwrap_err();
    assert!(matches!(
        err,
        LedgerError::InsufficientLots {
            requested: 6,
            open: 5
        }
    ));
}

#[test]
fn a_break_even_exit_posts_no_zero_line() {
    let lot = LotView {
        lot_id: Uuid::from_u128(1),
        open_execution_id: "E1".into(),
        opened_at: at(1),
        qty_open: 5,
        unit_cost: dec!(50),
    };
    let (j, m) = exit_fill(&fill("X1", Side::Sell, 5, dec!(50), 2), &[lot]).unwrap();
    assert_eq!(j.postings.len(), 2);
    assert_eq!(m[0].realized, Decimal::ZERO);
}

#[test]
fn every_allocation_case() {
    let vector = load("contracts/test-vectors/numeric.json");
    for case in vector["allocation"]["cases"].as_array().unwrap() {
        let weights: BTreeMap<String, Decimal> = case["weights"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.as_str().unwrap().parse().unwrap()))
            .collect();
        let got = allocate(d(&case["pool_total"]), &weights);
        if let Some(code) = case["expect"].get("error") {
            let err = got.unwrap_err().to_string();
            assert!(err.contains(code.as_str().unwrap()), "{err}");
        } else {
            let want: BTreeMap<String, Decimal> = case["expect"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), d(v)))
                .collect();
            assert_eq!(got.unwrap(), want);
        }
    }
    // Ties on the largest weight give the remainder to the lowest id.
    let half: BTreeMap<_, _> = [("b".to_string(), dec!(0.5)), ("a".to_string(), dec!(0.5))].into();
    let out = allocate(dec!(0.05), &half).unwrap();
    assert_eq!((out["a"], out["b"]), (dec!(0.03), dec!(0.02)));
    assert!(allocate(dec!(1), &BTreeMap::new()).is_err());
}

#[test]
fn usage_cost_vector() {
    let vector = load("contracts/test-vectors/numeric.json");
    let case = &vector["usage_cost"];
    let t = &case["tariff"];
    let mut tariff = Tariff {
        price_table_version: t["price_table_version"].as_str().unwrap().into(),
        uncached_input_per_million: d(&t["uncached_input_per_million"]),
        cached_input_per_million: d(&t["cached_input_per_million"]),
        cache_write_per_million: d(&t["cache_write_per_million"]),
        output_per_million: d(&t["output_per_million"]),
        reasoning_per_million: None,
    };
    let n = &case["normalized"];
    let mut usage = NormalizedUsage {
        uncached_input: n["uncached_input"].as_i64().unwrap(),
        cached_input: n["cached_input"].as_i64().unwrap(),
        cache_write: n["cache_write"].as_i64().unwrap(),
        output: n["output"].as_i64().unwrap(),
        reasoning: n["reasoning_subset"].as_i64().unwrap(),
        reasoning_billing: ReasoningBilling::Subset,
    };
    assert_eq!(usage_cost(&usage, &tariff), d(&case["expect_cost"]));
    // Separately billed reasoning uses its own rate, else the output rate.
    usage.reasoning_billing = ReasoningBilling::Separate;
    assert_eq!(usage_cost(&usage, &tariff), dec!(0.0181));
    tariff.reasoning_per_million = Some(dec!(10));
    assert_eq!(usage_cost(&usage, &tariff), dec!(0.0187));
}

fn receipt_inputs() -> ReceiptInputs {
    let (_, matches) = fixture_journals();
    let session = load("fixtures/earnings-session/session.json");
    let usage = session["roles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            json!({"role": r["key"], "input_tokens": r["input_tokens"], "output_tokens": r["output_tokens"],
                   "cost": r["cost"], "finality": "final", "model": "fixture", "profile_revision": 1})
        })
        .collect();
    ReceiptInputs {
        run_id: RunId::from_uuid(Uuid::from_u128(1042)),
        display_id: "R-1042".into(),
        trade_id: None,
        decision_id: None,
        proposal_digest: None,
        kind: "trade".into(),
        status: "final".into(),
        environment: Environment::Paper,
        simulation_label: "Paper receipt".into(),
        execution_source: "simulation".into(),
        strategy_version: "event-continuation@3".into(),
        evidence_at_decision: vec!["release-v1".into()],
        opening_broker_cash: dec!(2050.00),
        entry_reservation: dec!(2003.00),
        executions: vec![
            fill("E1", Side::Buy, 16, dec!(50.00), 12),
            fill("E2", Side::Buy, 24, dec!(50.05), 13),
            fill("X1", Side::Sell, 25, dec!(50.80), 20),
            fill("X2", Side::Sell, 15, dec!(50.60), 23),
        ],
        lot_matches: matches.into_iter().flat_map(|(_, m)| m).collect(),
        usage,
        llm_direct: dec!(0.72),
        llm_allocated: dec!(0.12),
        other_allocated: dec!(0.16),
        fee_adjustment: Decimal::ZERO,
        protection: None,
        approved_terms: None,
        selected_strategy: None,
        rejected_alternatives: vec![],
        adjustments: vec![],
        policy_revision: 1,
        journal_watermark: "journals:19".into(),
        usage_watermark: "attempts:9/9".into(),
        revision: 1,
        reason: None,
        reconciled_at: Some(at(23)),
    }
}

#[test]
fn receipt_projection_equals_the_expected_receipt_and_passes_the_checker() {
    let session = load("fixtures/earnings-session/session.json");
    let expected = session["expected_receipt"].as_object().unwrap();
    let receipt = project_receipt(&receipt_inputs());
    for (key, value) in expected {
        if !key.starts_with('$') {
            assert_eq!(&receipt[key], value, "{key}");
        }
    }
    let schema = load("contracts/schemas/receipt.v1.json");
    for key in schema["required"].as_array().unwrap() {
        assert!(
            receipt.get(key.as_str().unwrap()).is_some(),
            "missing {key}"
        );
    }
    for key in receipt.as_object().unwrap().keys() {
        assert!(schema["properties"].get(key).is_some(), "extra key {key}");
    }
    assert_eq!(receipt["fills"].as_array().unwrap().len(), 4);
    assert_eq!(receipt["fills"][0]["venue_time"], "2026-11-20T15:12:00Z");
    assert_eq!(receipt["fills"][2]["label"], "Sell");

    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out.json");
    std::fs::write(&out, serde_json::to_string(&receipt).unwrap()).unwrap();
    let check = std::process::Command::new("python3")
        .arg(root().join("docs/requirements/appendix/check_receipt.py"))
        .arg(root().join("docs/requirements/appendix/fixture.json"))
        .arg(&out)
        .output()
        .unwrap();
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
}

#[test]
fn declined_receipts_carry_only_the_research_spend() {
    let mut i = receipt_inputs();
    i.kind = "declined".into();
    i.executions.clear();
    i.lot_matches.clear();
    i.llm_allocated = Decimal::ZERO;
    i.other_allocated = Decimal::ZERO;
    i.execution_source = "none".into();
    i.reason = Some("User declined the proposal. No order was submitted.".into());
    let r = project_receipt(&i);
    assert_eq!(r["receipt_kind"], "declined");
    assert_eq!(r["llm_total"], "0.72");
    for key in [
        "entry_reservation",
        "entry_basis",
        "exit_proceeds",
        "gross_realized",
        "broker_fees",
        "broker_cash_after_fills",
        "net_contribution",
        "opening_broker_cash",
        "broker_cash_change",
        "llm_direct",
        "llm_allocated",
        "other_allocated",
        "average_entry_price",
    ] {
        assert_eq!(r[key], "0.00", "{key}");
    }
    assert_eq!(r["reason"], i.reason.unwrap());
}

proptest! {
    #[test]
    fn journals_balance_and_fifo_realized_is_proceeds_less_basis(
        buys in prop::collection::vec((1i64..500, 1i64..1_000_000, 0i64..500), 1..8),
        sells in prop::collection::vec((1i64..500, 1i64..1_000_000, 0i64..500), 1..8),
    ) {
        let mut lots = Vec::new();
        let mut held = 0;
        for (n, (qty, cents, fee_cents)) in buys.into_iter().enumerate() {
            let mut f = fill(&format!("B{n}"), Side::Buy, qty, Decimal::new(cents, 2), 1);
            f.fee = Decimal::new(fee_cents, 2);
            let (j, lot) = entry_fill(&f);
            prop_assert!(is_balanced(&j));
            prop_assert!(fee(&f).iter().all(is_balanced));
            lots.push(LotView { lot_id: Uuid::from_u128(n as u128), open_execution_id: lot.open_execution_id,
                opened_at: f.at, qty_open: lot.qty, unit_cost: lot.unit_cost });
            held += qty;
        }
        for (n, (qty, cents, _)) in sells.into_iter().enumerate() {
            let f = fill(&format!("S{n}"), Side::Sell, qty, Decimal::new(cents, 2), 2);
            let result = exit_fill(&f, &lots);
            if qty > held {
                prop_assert!(result.is_err());
                continue;
            }
            let (j, matches) = result.unwrap();
            prop_assert!(is_balanced(&j));
            prop_assert_eq!(matches.iter().map(|m| m.qty).sum::<i64>(), qty);
            for m in &matches {
                prop_assert_eq!(m.realized, m.proceeds - m.basis);
                let i = lots.iter().position(|l| l.lot_id == m.lot_id).unwrap();
                // FIFO: every earlier lot is exhausted before a later one is touched.
                prop_assert!(lots[..i].iter().all(|l| l.qty_open == 0));
                lots[i].qty_open -= m.qty;
            }
            held -= qty;
            prop_assert!(invariants::check_lots_vs_position(&lots, held).is_ok());
        }
    }

    #[test]
    fn allocation_shares_sum_to_the_pool(cents in 0i64..1_000_000, split in prop::collection::vec(1u32..100, 1..6)) {
        let total: u32 = split.iter().sum();
        let mut weights = BTreeMap::new();
        let mut used = Decimal::ZERO;
        for (n, part) in split.iter().enumerate().skip(1) {
            let w = (Decimal::from(*part) / Decimal::from(total)).round_dp(10);
            used += w;
            weights.insert(format!("d{n}"), w);
        }
        weights.insert("d0".into(), Decimal::ONE - used);
        let pool = Decimal::new(cents, 2);
        let out = allocate(pool, &weights).unwrap();
        prop_assert_eq!(out.values().copied().sum::<Decimal>(), pool);
    }
}
