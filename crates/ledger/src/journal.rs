//! Owner: task G. Account vocabulary: contracts/test-vectors/accounting.json.
use chrono::{DateTime, Utc};
use domain::ids::{AccountId, AttemptId, DecisionId, MandateId, RunId};
use domain::money::Currency;
use execution::Side;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum LedgerError {
    #[error("sell of {requested} exceeds open lots of {open}")]
    InsufficientLots { requested: i64, open: i64 },
    #[error("invalid ledger input: {0}")]
    Invalid(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Posting {
    pub account: String,
    pub amount: Decimal,
    pub currency: Currency,
    pub mandate_id: Option<MandateId>,
    pub instrument_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JournalEntry {
    pub source_key: String,
    pub kind: JournalKind,
    pub occurred_at: DateTime<Utc>,
    pub mandate_id: Option<MandateId>,
    pub run_id: Option<RunId>,
    pub postings: Vec<Posting>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JournalKind {
    Opening,
    EntryFill,
    ExitFill,
    Fee,
    ModelCharge,
    Allocation,
    Reversal,
    Adjustment,
    ExternalActivity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AllocationKind {
    SharedResearch,
    OtherCompute,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExecutionFact {
    pub execution_id: String,
    pub instrument_id: String,
    pub side: Side,
    pub qty: i64,
    pub price: Decimal,
    pub fee: Decimal,
    pub at: DateTime<Utc>,
    pub mandate_id: MandateId,
    pub run_id: Option<RunId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewLot {
    pub open_execution_id: String,
    pub qty: i64,
    pub unit_cost: Decimal,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LotView {
    pub lot_id: Uuid,
    pub open_execution_id: String,
    pub opened_at: DateTime<Utc>,
    pub qty_open: i64,
    pub unit_cost: Decimal,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LotMatchFact {
    pub lot_id: Uuid,
    pub qty: i64,
    pub basis: Decimal,
    pub proceeds: Decimal,
    pub realized: Decimal,
}

pub const CASH_TRADE_DATE: &str = "cash:broker:trade_date";
pub const EQUITY_OPENING: &str = "equity:opening";
pub const BROKER_FEES: &str = "expense:broker_fees";
pub const LLM_EXPENSE: &str = "expense:research:llm";
pub const OTHER_EXPENSE: &str = "expense:allocated:other";
pub const PAYABLE_PROVIDER: &str = "payable:model_provider";
pub const PAYABLE_PLATFORM: &str = "payable:platform_allocation";
pub const REALIZED_PNL: &str = "pnl:realized";
/// Prefix of the securities moved by executions the desk did not originate, carried at their trade
/// price. Kept apart from the desk's lots and positions.
pub const EXTERNAL_SECURITIES: &str = "securities:external";

/// Ledger account holding the cost basis of one instrument.
pub fn securities_account(instrument_id: &str) -> String {
    format!("securities:{instrument_id}")
}

/// Debit positive, credit negative.
fn line(account: impl Into<String>, amount: Decimal, mandate: Option<MandateId>) -> Posting {
    Posting {
        account: account.into(),
        amount,
        currency: Currency::Usd,
        mandate_id: mandate,
        instrument_id: None,
    }
}

/// A balanced two-line journal body: `debit` gains `amount`, `credit` loses it.
fn transfer(debit: &str, credit: &str, amount: Decimal) -> Vec<Posting> {
    vec![line(debit, amount, None), line(credit, -amount, None)]
}

fn execution_entry(
    e: &ExecutionFact,
    prefix: &str,
    kind: JournalKind,
    postings: Vec<Posting>,
) -> JournalEntry {
    JournalEntry {
        source_key: format!("{prefix}:{}", e.execution_id),
        kind,
        occurred_at: e.at,
        mandate_id: Some(e.mandate_id),
        run_id: e.run_id,
        postings,
    }
}

fn securities_line(e: &ExecutionFact, amount: Decimal) -> Posting {
    Posting {
        instrument_id: Some(e.instrument_id.clone()),
        ..line(
            securities_account(&e.instrument_id),
            amount,
            Some(e.mandate_id),
        )
    }
}

pub fn opening(account_id: AccountId, amount: Decimal, at: DateTime<Utc>) -> JournalEntry {
    JournalEntry {
        source_key: format!("opening:{account_id}"),
        kind: JournalKind::Opening,
        occurred_at: at,
        mandate_id: None,
        run_id: None,
        postings: transfer(CASH_TRADE_DATE, EQUITY_OPENING, amount),
    }
}

pub fn entry_fill(e: &ExecutionFact) -> (JournalEntry, NewLot) {
    let cost = Decimal::from(e.qty) * e.price;
    let postings = vec![
        securities_line(e, cost),
        line(CASH_TRADE_DATE, -cost, Some(e.mandate_id)),
    ];
    let lot = NewLot {
        open_execution_id: e.execution_id.clone(),
        qty: e.qty,
        unit_cost: e.price,
    };
    (
        execution_entry(e, "exec", JournalKind::EntryFill, postings),
        lot,
    )
}

/// An execution of an order the desk never sent (a manual or external trade): the cash it moved
/// against `securities:external:<symbol>`, with any fee. No lot, mandate or run is involved, so no
/// realized result is claimed for it.
#[allow(clippy::too_many_arguments)]
pub fn external_activity(
    source_key: String,
    symbol: &str,
    side: Side,
    qty: i64,
    price: Decimal,
    fee: Decimal,
    at: DateTime<Utc>,
) -> JournalEntry {
    let gross = Decimal::from(qty) * price;
    let signed = match side {
        Side::Buy => gross,
        Side::Sell => -gross,
    };
    let mut security = line(format!("{EXTERNAL_SECURITIES}:{symbol}"), signed, None);
    security.instrument_id = Some(symbol.to_owned());
    let mut postings = vec![security, line(CASH_TRADE_DATE, -signed, None)];
    if !fee.is_zero() {
        postings.push(line(BROKER_FEES, fee, None));
        postings.push(line(CASH_TRADE_DATE, -fee, None));
    }
    JournalEntry {
        source_key,
        kind: JournalKind::ExternalActivity,
        occurred_at: at,
        mandate_id: None,
        run_id: None,
        postings,
    }
}

/// `None` when the fee is zero.
pub fn fee(e: &ExecutionFact) -> Option<JournalEntry> {
    if e.fee.is_zero() {
        return None;
    }
    let postings = vec![
        line(BROKER_FEES, e.fee, Some(e.mandate_id)),
        line(CASH_TRADE_DATE, -e.fee, Some(e.mandate_id)),
    ];
    Some(execution_entry(e, "fee", JournalKind::Fee, postings))
}

/// A venue fee tied to no run, expensed at account level (negative for a rebate). The venue's
/// activity id is the immutable source. `None` when the amount is zero.
pub fn venue_fee(
    account_id: AccountId,
    activity_id: &str,
    amount: Decimal,
    at: DateTime<Utc>,
) -> Option<JournalEntry> {
    if amount.is_zero() {
        return None;
    }
    Some(JournalEntry {
        source_key: format!("venue_fee:{account_id}:{activity_id}"),
        kind: JournalKind::Fee,
        occurred_at: at,
        mandate_id: None,
        run_id: None,
        postings: transfer(BROKER_FEES, CASH_TRADE_DATE, amount),
    })
}

/// Matches the sale against `open_lots_fifo` in the given order. A zero realized result has no
/// `pnl:realized` line (the database forbids zero postings).
pub fn exit_fill(
    e: &ExecutionFact,
    open_lots_fifo: &[LotView],
) -> Result<(JournalEntry, Vec<LotMatchFact>), LedgerError> {
    if e.qty <= 0 || e.price <= Decimal::ZERO {
        return Err(LedgerError::Invalid(format!(
            "execution {} needs a positive quantity and price",
            e.execution_id
        )));
    }
    let mut remaining = e.qty;
    let mut matches = Vec::new();
    for lot in open_lots_fifo {
        let qty = remaining.min(lot.qty_open);
        if qty <= 0 {
            continue;
        }
        let basis = Decimal::from(qty) * lot.unit_cost;
        let proceeds = Decimal::from(qty) * e.price;
        matches.push(LotMatchFact {
            lot_id: lot.lot_id,
            qty,
            basis,
            proceeds,
            realized: proceeds - basis,
        });
        remaining -= qty;
    }
    if remaining > 0 {
        return Err(LedgerError::InsufficientLots {
            requested: e.qty,
            open: e.qty - remaining,
        });
    }
    let basis: Decimal = matches.iter().map(|m| m.basis).sum();
    let proceeds: Decimal = matches.iter().map(|m| m.proceeds).sum();
    let mut postings = vec![
        line(CASH_TRADE_DATE, proceeds, Some(e.mandate_id)),
        securities_line(e, -basis),
    ];
    if proceeds != basis {
        postings.push(line(REALIZED_PNL, basis - proceeds, Some(e.mandate_id)));
    }
    Ok((
        execution_entry(e, "exec", JournalKind::ExitFill, postings),
        matches,
    ))
}

pub fn model_charge(
    attempt_id: AttemptId,
    cost: Decimal,
    at: DateTime<Utc>,
    run: RunId,
) -> JournalEntry {
    JournalEntry {
        source_key: format!("usage:{attempt_id}"),
        kind: JournalKind::ModelCharge,
        occurred_at: at,
        mandate_id: None,
        run_id: Some(run),
        postings: transfer(LLM_EXPENSE, PAYABLE_PROVIDER, cost),
    }
}

/// Source key `alloc:<pool_id>:<decision>`; a pool id that already ends in the decision id (the
/// per-decision `other-compute:<decision>` pool) is not repeated.
pub fn allocation(
    pool_id: &str,
    kind: AllocationKind,
    decision: DecisionId,
    amount: Decimal,
    at: DateTime<Utc>,
    run: RunId,
) -> JournalEntry {
    let suffix = decision.to_string();
    let source_key = if pool_id.ends_with(&suffix) {
        format!("alloc:{pool_id}")
    } else {
        format!("alloc:{pool_id}:{suffix}")
    };
    let expense = match kind {
        AllocationKind::SharedResearch => LLM_EXPENSE,
        AllocationKind::OtherCompute => OTHER_EXPENSE,
    };
    JournalEntry {
        source_key,
        kind: JournalKind::Allocation,
        occurred_at: at,
        mandate_id: None,
        run_id: Some(run),
        postings: transfer(expense, PAYABLE_PLATFORM, amount),
    }
}

pub fn reversal(original: &JournalEntry, source_key: String, at: DateTime<Utc>) -> JournalEntry {
    JournalEntry {
        source_key,
        kind: JournalKind::Reversal,
        occurred_at: at,
        mandate_id: original.mandate_id,
        run_id: original.run_id,
        postings: original
            .postings
            .iter()
            .map(|p| Posting {
                amount: -p.amount,
                ..p.clone()
            })
            .collect(),
    }
}

/// Non-empty and summing to zero (one currency is enabled).
pub fn is_balanced(j: &JournalEntry) -> bool {
    !j.postings.is_empty()
        && j.postings
            .iter()
            .map(|p| p.amount)
            .sum::<Decimal>()
            .is_zero()
}
