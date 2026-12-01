//! Serde mirror of contracts/schemas/fixture-session.v1.json. Pure: parse from a string only.
//! Keys beginning with '$' are comments; map accessors skip them.
use crate::enums::{FixtureId, TapeKind};
use crate::error::DomainError;
use crate::money::Currency;
use crate::proposal::ExitPolicy;
use chrono::{DateTime, Duration, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// A map that may carry "$comment" keys.
pub type CommentedMap = BTreeMap<String, Value>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionFixture {
    pub schema_version: u32,
    pub session_id: String,
    pub fixture: FixtureId,
    pub dataset_label: String,
    pub session_date: NaiveDate,
    pub session_label: String,
    pub timezone_display: String,
    pub session_start: DateTime<Utc>,
    pub bar_seconds: u32,
    pub seed: i64,
    pub currency: Currency,
    pub rights_tag: String,
    pub primary_instrument: String,
    pub instruments: Vec<Instrument>,
    pub bars: BarTable,
    pub quotes_at_decision: Quotes,
    pub evidence: Vec<FixtureEvidence>,
    pub decision_cutoff: DateTime<Utc>,
    pub expected_snapshot_at_cutoff: ExpectedSnapshot,
    pub screen: ScreenFixture,
    pub pairs: PairsFixture,
    pub candidate_copy: CommentedMap,
    pub sizing_inputs: SizingInputs,
    pub decision: DecisionTiming,
    pub fill_schedule: FillSchedule,
    pub exit_policy: ExitPolicy,
    pub expected_bars: CommentedMap,
    pub roles: Vec<FixtureRole>,
    pub role_trace_info: Vec<String>,
    pub fixture_provider_outputs: CommentedMap,
    pub gateway_tape_templates: CommentedMap,
    /// Rows of [bar, role, kind, title, detail, qty, price].
    pub expected_tape: Vec<ExpectedTapeRow>,
    pub status_by_bar: CommentedMap,
    pub allocations: Allocations,
    pub seed_workspace: SeedWorkspace,
    /// The 14 checker keys plus receipt extras.
    pub expected_receipt: CommentedMap,
    pub expected_account_after_close: CommentedMap,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Instrument {
    pub instrument_id: String,
    pub symbol: String,
    pub name: String,
    pub venue: String,
    pub currency: Currency,
    pub tick: Decimal,
    pub lot: i64,
    pub effective_from: NaiveDate,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BarTable {
    pub instrument_id: String,
    pub columns: Vec<String>,
    pub rows: Vec<BarRow>,
}

/// [bar, open, high, low, close, volume]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BarRow(
    pub u32,
    pub Decimal,
    pub Decimal,
    pub Decimal,
    pub Decimal,
    pub i64,
);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Quotes {
    pub observed_at: DateTime<Utc>,
    pub quote_age_ms: i64,
    pub rows: Vec<QuoteRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuoteRow {
    pub instrument_id: String,
    pub bid: Decimal,
    pub ask: Decimal,
    pub bid_size: i64,
    pub ask_size: i64,
    pub spread_bp: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FixtureEvidence {
    pub evidence_id: String,
    pub revision: u32,
    pub source_version_id: String,
    pub document_id: String,
    pub publisher: String,
    pub published_at: DateTime<Utc>,
    pub known_at: DateTime<Utc>,
    pub instrument_id: Option<String>,
    pub headline: String,
    pub fingerprint: String,
    pub syndicated_of: Option<String>,
    pub rights_tag: String,
    #[serde(default)]
    pub payload: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpectedSnapshot {
    pub snapshot_id: String,
    pub evidence_refs: Vec<String>,
    pub resolved_events: Vec<Value>,
    pub commentary_refs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenFixture {
    pub rows: Vec<ScreenFixtureRow>,
    pub top_k: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenFixtureRow {
    pub instrument_id: String,
    pub conservative_edge_upper: Decimal,
    pub dollar_volume: Decimal,
    pub warmup_ok: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairsFixture {
    pub lambda: Decimal,
    pub reserved_capital: Decimal,
    pub rows: Vec<PairFixtureRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairFixtureRow {
    pub instrument_id: String,
    pub strategy_version: String,
    pub ev_net: Option<Decimal>,
    pub lower_bound: Option<Decimal>,
    pub es95: Option<Decimal>,
    pub sample_size: i64,
    pub effective_sample: i64,
    pub model_support: bool,
    pub capacity_ok: bool,
    pub stress_ok: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SizingInputs {
    pub entry_limit: Decimal,
    pub stop_trigger: Decimal,
    pub adverse_execution_per_share: Decimal,
    pub fee_reserve: Decimal,
    pub liquidity_cap_qty: i64,
    pub exposure_cap_qty: i64,
    pub lot_size: i64,
    pub stress_exit_price: Decimal,
    pub expected_entry_price: Decimal,
    pub fee_per_execution: Decimal,
    pub expected_executions: i64,
    pub expected_model_cost: Decimal,
    pub other_allocated_cost: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecisionTiming {
    pub decided_at: DateTime<Utc>,
    pub expires_after_seconds: i64,
    pub proposal_bar: u32,
    pub approval_resume_bar: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FillSchedule {
    pub fee_per_execution: Decimal,
    pub entry: Vec<ScheduledFill>,
    pub exit_execution_ids: Vec<String>,
    pub ack_bar_offset: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduledFill {
    /// Bars after the entry is acknowledged.
    pub bar_offset: u32,
    pub execution_id: String,
    pub quantity: i64,
    pub price: Decimal,
    /// Number of identical deliveries (dedupe drill).
    #[serde(default = "one")]
    pub deliveries: u32,
}
fn one() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FixtureRole {
    pub index: i16,
    pub key: String,
    pub name: String,
    pub duty: String,
    pub tools: Vec<String>,
    pub source: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cost: Decimal,
}

/// Entry of `fixture_provider_outputs`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderOutput {
    pub display: ProviderDisplay,
    pub summary: String,
    pub output: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderDisplay {
    pub bar: u32,
    pub kind: TapeKind,
    pub title: String,
    pub detail: String,
}

/// Entry of `gateway_tape_templates`; `detail` has `{placeholders}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TapeTemplate {
    pub role: i16,
    pub kind: TapeKind,
    pub title: String,
    pub detail: String,
    #[serde(default)]
    pub bar: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpectedTapeRow(
    pub u32,
    pub i16,
    pub TapeKind,
    pub String,
    pub String,
    pub i64,
    pub Decimal,
);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Allocations {
    pub shared_research: SharedResearch,
    pub other_compute: OtherCompute,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharedResearch {
    pub pool_id: String,
    pub pool_total: Decimal,
    pub policy_version: String,
    pub beneficiaries: Vec<Beneficiary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Beneficiary {
    pub beneficiary: String,
    pub weight: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OtherCompute {
    /// Template containing `{decision_id}`.
    pub pool_id: String,
    pub amount: Decimal,
    pub policy_version: String,
    pub applies_to: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeedWorkspace {
    pub tenant_id: uuid::Uuid,
    pub user_id: uuid::Uuid,
    pub user_display_name: String,
    pub user_initials: String,
    pub paper_account_id: uuid::Uuid,
    pub live_account_id: uuid::Uuid,
    pub paper_opening_cash: Decimal,
    pub workspace_name: String,
    pub mandate_id: uuid::Uuid,
    pub seed_run_display_id: String,
    pub seed_run_pace_mode: String,
}

fn entries(map: &CommentedMap) -> impl Iterator<Item = (&str, &Value)> {
    map.iter()
        .filter(|(k, _)| !k.starts_with('$'))
        .map(|(k, v)| (k.as_str(), v))
}

impl SessionFixture {
    /// Parses and checks that every typed map entry is well formed.
    pub fn from_json_str(s: &str) -> Result<Self, DomainError> {
        let invalid = |e: String| DomainError::Invalid(format!("session fixture: {e}"));
        let fx: Self = serde_json::from_str(s).map_err(|e| invalid(e.to_string()))?;
        if fx.schema_version != 1 {
            return Err(invalid(format!(
                "unsupported schema_version {}",
                fx.schema_version
            )));
        }
        for (name, v) in entries(&fx.fixture_provider_outputs) {
            ProviderOutput::deserialize(v)
                .map_err(|e| invalid(format!("provider output {name}: {e}")))?;
        }
        for (name, v) in entries(&fx.gateway_tape_templates) {
            TapeTemplate::deserialize(v)
                .map_err(|e| invalid(format!("tape template {name}: {e}")))?;
        }
        Ok(fx)
    }
    pub fn bar_count(&self) -> u32 {
        self.bars.rows.len() as u32
    }
    pub fn decided_at(&self) -> DateTime<Utc> {
        self.decision.decided_at
    }
    pub fn expires_at(&self) -> DateTime<Utc> {
        self.decision.decided_at + Duration::seconds(self.decision.expires_after_seconds)
    }
    /// (instrument_id, prototype "why" text)
    pub fn candidate_copy_entries(&self) -> impl Iterator<Item = (&str, &str)> {
        entries(&self.candidate_copy).filter_map(|(k, v)| v.as_str().map(|s| (k, s)))
    }
    pub fn provider_output(&self, role_key: &str) -> Option<ProviderOutput> {
        entries(&self.fixture_provider_outputs)
            .find(|(k, _)| *k == role_key)
            .and_then(|(_, v)| ProviderOutput::deserialize(v).ok())
    }
    pub fn gateway_templates(&self) -> impl Iterator<Item = (&str, TapeTemplate)> {
        entries(&self.gateway_tape_templates)
            .filter_map(|(k, v)| TapeTemplate::deserialize(v).ok().map(|t| (k, t)))
    }
    pub fn gateway_template(&self, name: &str) -> Option<TapeTemplate> {
        self.gateway_templates()
            .find(|(k, _)| *k == name)
            .map(|(_, t)| t)
    }
    /// bar -> run status (prototype status track).
    pub fn status_by_bar_entries(&self) -> impl Iterator<Item = (u32, &str)> {
        entries(&self.status_by_bar).filter_map(|(k, v)| Some((k.parse().ok()?, v.as_str()?)))
    }
}
