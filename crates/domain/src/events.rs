//! Mirrors contracts/schemas/event-envelope.v1.json.
use crate::enums::{Environment, TapeKind};
use crate::ids::{AccountId, DecisionId, EventId, RunId, TenantId};
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

crate::string_enum!(EventType {
    RunCreated => "run.created",
    SnapshotPinned => "snapshot.pinned",
    EvidenceVerified => "evidence.verified",
    FeaturesChecked => "features.checked",
    PayoffEstimated => "payoff.estimated",
    StrategySelected => "strategy.selected",
    StressTested => "stress.tested",
    ChallengeRaised => "challenge.raised",
    ProposalCreated => "proposal.created",
    RunAbstained => "run.abstained",
    ApprovalRequested => "approval.requested",
    ApprovalGranted => "approval.granted",
    ApprovalDeclined => "approval.declined",
    ApprovalRejected => "approval.rejected",
    ApprovalExpired => "approval.expired",
    RiskReserved => "risk.reserved",
    RiskRejected => "risk.rejected",
    OrderSubmitted => "order.submitted",
    OrderAcknowledged => "order.acknowledged",
    OrderRejected => "order.rejected",
    OrderUnknown => "order.unknown",
    OrderCancelRequested => "order.cancel_requested",
    OrderCanceled => "order.canceled",
    FillBooked => "fill.booked",
    FillDuplicate => "fill.duplicate",
    FillConflict => "fill.conflict",
    ProtectionUpdated => "protection.updated",
    ProtectionUncovered => "protection.uncovered",
    PositionOpened => "position.opened",
    PositionReviewed => "position.reviewed",
    ExitTriggered => "exit.triggered",
    PositionClosed => "position.closed",
    ReceiptPublished => "receipt.published",
    UsageRecorded => "usage.recorded",
    BudgetExhausted => "budget.exhausted",
    InvalidationOpened => "invalidation.opened",
    PauseApplied => "pause.applied",
    PauseReleased => "pause.released",
    FlattenPlanned => "flatten.planned",
    ReconciliationBreak => "reconciliation.break",
    WriterFenced => "writer.fenced",
    ClockChanged => "clock.changed",
    BreakDispositioned => "break.dispositioned",
    EntrySkipped => "entry.skipped",
    OperatorCommand => "operator.command",
});

/// Candle-tape block of an event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TapeDisplay {
    pub bar: u32,
    /// 0..8 role index, -1 = Paper gateway.
    pub role: i16,
    pub kind: TapeKind,
    pub title: String,
    pub detail: String,
    /// Signed share delta for Buy/Sell fills, else 0.
    pub qty: i64,
    pub price: Decimal,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventEnvelope {
    pub schema_version: u32,
    pub event_id: EventId,
    #[serde(rename = "type")]
    pub event_type: EventType,
    pub seq: i64,
    pub tenant_id: TenantId,
    pub account_id: AccountId,
    pub run_id: RunId,
    #[serde(default)]
    pub decision_id: Option<DecisionId>,
    pub environment: Environment,
    pub parent_event_ids: Vec<String>,
    pub correlation_id: uuid::Uuid,
    #[serde(default)]
    pub causation_id: Option<uuid::Uuid>,
    pub producer: String,
    pub occurred_at: DateTime<Utc>,
    pub recorded_at: DateTime<Utc>,
    #[serde(default)]
    pub strategy_version: Option<String>,
    pub evidence_refs: Vec<String>,
    pub summary: String,
    pub payload: serde_json::Value,
    #[serde(default)]
    pub display: Option<TapeDisplay>,
    pub tape: bool,
}
