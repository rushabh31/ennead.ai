//! contracts/schemas/proposal.v1.json and the strategy-manifest ExitPolicy.
use crate::enums::{Environment, RunVariant};
use crate::ids::{AccountId, MandateId, RunId};
use crate::money::{serde_money2, Currency};
use chrono::{DateTime, SecondsFormat, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize, Serializer};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtectiveStop {
    #[serde(with = "serde_money2")]
    pub trigger: Decimal,
    pub order_type: String,
    pub native_required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScaleOut {
    #[serde(with = "serde_money2")]
    pub trigger_close_gte: Decimal,
    pub quantity: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrailingExit {
    pub after_scale_out: bool,
    #[serde(with = "serde_money2")]
    pub trigger_close_lte: Decimal,
}

/// After the scale-out, sell every remaining share at market on the first bar close
/// `>= trigger_close_gte`. The quantity is the remainder; it never adds size.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinalTarget {
    #[serde(with = "serde_money2")]
    pub trigger_close_gte: Decimal,
}

/// Deterministic exit rules executed by the position supervisor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExitPolicy {
    pub protective_stop: ProtectiveStop,
    pub scale_out: ScaleOut,
    pub trailing_exit: TrailingExit,
    pub review_after_entry_bars: u32,
    pub time_stop_bar: u32,
    /// Optional Target 2. Absent serializes as before (no key, not null), so proposals without
    /// it keep their canonical digests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_target: Option<FinalTarget>,
    /// Overnight-paper design 5: the time stop in regular sessions after the entry session (the
    /// entry session is 0), 1..=10. Present only on an overnight version's policy, and then every
    /// reader checks it before `time_stop_bar`. Absent is never serialised, so intraday policies
    /// and every existing proposal digest are unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_stop_session: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunnerUp {
    pub strategy_version: String,
    pub instrument_id: String,
    #[serde(with = "serde_money2")]
    pub score_bp: Decimal,
}

/// Timestamps render as RFC 3339 with a `Z` suffix (whole seconds when there is no fraction).
fn rfc3339_z<S: Serializer>(t: &DateTime<Utc>, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&t.to_rfc3339_opts(SecondsFormat::AutoSi, true))
}

/// Typed trade proposal. Every field participates in `proposal_digest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    pub schema_version: u32,
    pub run_id: RunId,
    pub account_id: AccountId,
    pub environment: Environment,
    pub mandate_id: MandateId,
    pub mandate_revision: i32,
    pub policy_digest: String,
    pub instrument_id: String,
    pub symbol: String,
    /// Always "buy" (long-only release).
    pub side: String,
    /// Always "limit".
    pub order_type: String,
    pub quantity: i64,
    #[serde(with = "serde_money2")]
    pub limit_price: Decimal,
    #[serde(with = "serde_money2")]
    pub stop_trigger: Decimal,
    #[serde(with = "serde_money2")]
    pub fee_reserve: Decimal,
    #[serde(with = "serde_money2")]
    pub cash_reservation: Decimal,
    #[serde(with = "serde_money2")]
    pub planned_loss: Decimal,
    #[serde(with = "serde_money2")]
    pub stress_exit_price: Decimal,
    #[serde(with = "serde_money2")]
    pub stress_loss: Decimal,
    #[serde(with = "serde_money2")]
    pub expected_model_cost: Decimal,
    pub currency: Currency,
    pub strategy_version: String,
    pub strategy_digest: String,
    pub snapshot_id: String,
    pub snapshot_digest: String,
    #[serde(with = "serde_money2")]
    pub score_bp: Decimal,
    pub runner_up: Option<RunnerUp>,
    pub evidence_refs: Vec<String>,
    #[serde(serialize_with = "rfc3339_z")]
    pub decided_at: DateTime<Utc>,
    #[serde(serialize_with = "rfc3339_z")]
    pub expires_at: DateTime<Utc>,
    pub exit_policy: ExitPolicy,
    pub variant: RunVariant,
}
