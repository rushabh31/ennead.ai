//! Owner: task G. Journals, FIFO lots, usage cost, allocation and the receipt projection.
#![recursion_limit = "256"]
pub mod allocation;
pub mod invariants;
pub mod journal;
pub mod receipt;
pub mod usage;

pub use allocation::allocate;
pub use journal::{
    allocation, entry_fill, exit_fill, external_activity, fee, is_balanced, model_charge, opening,
    reversal, venue_fee, AllocationKind, ExecutionFact, JournalEntry, JournalKind, LedgerError,
    LotMatchFact, LotView, NewLot, Posting,
};
pub use journal::{
    securities_account, BROKER_FEES, CASH_TRADE_DATE, EQUITY_OPENING, EXTERNAL_SECURITIES,
    LLM_EXPENSE, OTHER_EXPENSE, PAYABLE_PLATFORM, PAYABLE_PROVIDER, REALIZED_PNL,
};
pub use receipt::{project_receipt, ReceiptInputs};
pub use usage::{usage_cost, NormalizedUsage, ReasoningBilling, Tariff};
