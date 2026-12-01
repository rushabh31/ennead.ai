//! Owner: task G (only task G constructs `ReceiptInputs`; it may change these fields).
use crate::journal::{ExecutionFact, LotMatchFact};
use chrono::{DateTime, SecondsFormat, Utc};
use domain::enums::Environment;
use domain::ids::{DecisionId, RunId, TradeId};
use domain::money::fmt2;
use execution::Side;
use rust_decimal::Decimal;
use serde_json::{json, Value};

#[derive(Debug, Clone)]
pub struct ReceiptInputs {
    pub run_id: RunId,
    pub display_id: String,
    pub trade_id: Option<TradeId>,
    pub decision_id: Option<DecisionId>,
    pub proposal_digest: Option<String>,
    /// "trade" | "declined" | "abstained"
    pub kind: String,
    /// "provisional" | "final"
    pub status: String,
    pub environment: Environment,
    pub simulation_label: String,
    pub execution_source: String,
    pub strategy_version: String,
    pub evidence_at_decision: Vec<String>,
    /// Mandate allocation at entry.
    pub opening_broker_cash: Decimal,
    pub entry_reservation: Decimal,
    /// Unique, ordered.
    pub executions: Vec<ExecutionFact>,
    pub lot_matches: Vec<LotMatchFact>,
    /// receipt.v1.json#/properties/usage items
    pub usage: Vec<Value>,
    pub llm_direct: Decimal,
    pub llm_allocated: Decimal,
    pub other_allocated: Decimal,
    /// Broker fee corrections posted to the ledger beyond the fees on the executions.
    pub fee_adjustment: Decimal,
    pub protection: Option<Value>,
    pub approved_terms: Option<Value>,
    pub selected_strategy: Option<Value>,
    pub rejected_alternatives: Vec<Value>,
    pub adjustments: Vec<Value>,
    pub policy_revision: i32,
    pub journal_watermark: String,
    pub usage_watermark: String,
    pub revision: i32,
    pub reason: Option<String>,
    pub reconciled_at: Option<DateTime<Utc>>,
}

fn timestamp(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

/// receipt.v1.json; money via `domain::money::fmt2`. Totals are computed unrounded and rounded
/// once. Declined and abstained receipts carry only the research spend (`llm_total`).
pub fn project_receipt(i: &ReceiptInputs) -> Value {
    let trade = i.kind == "trade";
    let money = |d: Decimal| fmt2(if trade { d } else { Decimal::ZERO });
    let (mut bought, mut sold) = (0, 0);
    let (mut basis, mut proceeds, mut fees) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    for e in &i.executions {
        let notional = Decimal::from(e.qty) * e.price;
        match e.side {
            Side::Buy => {
                bought += e.qty;
                basis += notional;
            }
            Side::Sell => {
                sold += e.qty;
                proceeds += notional;
            }
        }
        fees += e.fee;
    }
    fees += i.fee_adjustment;
    // Realized P&L comes from the FIFO matches, so a still-open quantity is not counted.
    let gross: Decimal = i.lot_matches.iter().map(|m| m.realized).sum();
    let llm_total = i.llm_direct + i.llm_allocated;
    let average = if bought > 0 {
        basis / Decimal::from(bought)
    } else {
        Decimal::ZERO
    };
    let fills: Vec<Value> = i
        .executions
        .iter()
        .map(|e| {
            let (side, label) = match e.side {
                Side::Buy => ("buy", "Buy"),
                Side::Sell => ("sell", "Sell"),
            };
            json!({
                "execution_id": e.execution_id, "side": side, "quantity": e.qty,
                "price": fmt2(e.price), "fee": fmt2(e.fee), "venue_time": timestamp(e.at),
                "label": label,
            })
        })
        .collect();
    let mut receipt = json!({
        "schema_version": 1,
        "receipt_kind": i.kind,
        "run_id": i.run_id,
        "display_id": i.display_id,
        "trade_id": i.trade_id,
        "decision_id": i.decision_id,
        "proposal_digest": i.proposal_digest,
        "revision": i.revision,
        "status": i.status,
        "simulation_label": i.simulation_label,
        "execution_source": i.execution_source,
        "environment": i.environment,
        "currency": "USD",
        "strategy_version": i.strategy_version,
        "evidence_at_decision": i.evidence_at_decision,
        "unique_executions": i.executions.len(),
        "open_quantity": bought - sold,
        "entry_reservation": money(i.entry_reservation),
        "entry_basis": money(basis),
        "exit_proceeds": money(proceeds),
        "gross_realized": money(gross),
        "broker_fees": money(fees),
        "broker_cash_after_fills": money(i.opening_broker_cash + gross - fees),
        "llm_total": fmt2(llm_total),
        "net_contribution": money(gross - fees - llm_total - i.other_allocated),
        "opening_broker_cash": money(i.opening_broker_cash),
        "broker_cash_change": money(gross - fees),
        "llm_direct": money(i.llm_direct),
        "llm_allocated": money(i.llm_allocated),
        "other_allocated": money(i.other_allocated),
        "average_entry_price": money(average),
        "policy_revision": i.policy_revision,
        "approved_terms": i.approved_terms,
        "selected_strategy": i.selected_strategy,
        "rejected_alternatives": i.rejected_alternatives,
        "fills": fills,
        "protection": i.protection,
        "usage": i.usage,
        "adjustments": i.adjustments,
        "journal_watermark": i.journal_watermark,
        "usage_watermark": i.usage_watermark,
        "reconciled_at": i.reconciled_at.map(timestamp),
    });
    // `reason` is a string in the schema, so it is omitted rather than null.
    if let Some(reason) = &i.reason {
        receipt["reason"] = json!(reason);
    }
    receipt
}
