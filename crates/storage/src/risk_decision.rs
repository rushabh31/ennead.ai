//! `desk.risk_decision` (migration 0044; plan 2026-12-04 W0 stub, built by S2): the sizing of a
//! decision or refusal with every cap's quantity and the binding one, also when denied.
use crate::tx::Tx;
use crate::StorageError;
use chrono::{DateTime, Utc};
use domain::error::{ApiError, ErrorCode};
use domain::ids::{DecisionId, RunId};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use std::collections::BTreeMap;
use uuid::Uuid;

/// One row of `desk.risk_decision` (the 0044 columns; the generated `risk_decision_id` is the
/// return value of [`record`] and never goes into a trace payload).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RiskDecisionRow {
    pub run_id: RunId,
    pub decision_id: Option<DecisionId>,
    pub authorized: bool,
    pub quantity: i64,
    /// snake_case `risk::Binding` name.
    pub binding: Option<String>,
    /// snake_case `risk::Binding` name to whole shares (contracts `RiskCaps`).
    pub caps: BTreeMap<String, i64>,
    /// The sizing input, money as Decimal strings.
    pub inputs: serde_json::Value,
    pub gate_code: Option<String>,
    pub gate_message: Option<String>,
    pub policy_digest: String,
    pub as_of: DateTime<Utc>,
}

impl RiskDecisionRow {
    /// The row of one sizing: R1's explanation of `input`, refused when a gate failed or nothing
    /// could be sized. `gate_code` is the refusal code as given: a `GateCode` or a Market refusal
    /// code such as `GAP_STRESS` (contracts `RiskDecision.gate_code`).
    pub fn of(
        run_id: RunId,
        decision_id: Option<DecisionId>,
        explained: &(risk::SizingInput, risk::SizingExplained),
        refusal: Option<(&str, &str)>,
        policy_digest: &str,
        as_of: DateTime<Utc>,
    ) -> Result<Self, StorageError> {
        let (input, e) = explained;
        Ok(Self {
            run_id,
            decision_id,
            authorized: refusal.is_none() && e.error.is_none(),
            quantity: e.quantity,
            binding: e.binding.map(|b| risk::binding_name(b).to_string()),
            caps: e
                .caps_by_name()
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
            inputs: serde_json::to_value(input)
                .map_err(|err| ApiError::new(ErrorCode::Validation, err.to_string()))?,
            gate_code: refusal.map(|(code, _)| code.to_string()),
            gate_message: refusal.map(|(_, m)| m.to_string()),
            policy_digest: policy_digest.to_string(),
            as_of,
        })
    }

    /// The binding, caps and quantity a `risk.reserved` or `risk.rejected` payload carries
    /// (never a generated id).
    pub fn event_fields(&self) -> serde_json::Value {
        serde_json::json!({ "binding": self.binding, "caps": self.caps, "quantity": self.quantity })
    }
}

/// Appends one row; returns its generated id (never put into a trace payload).
pub async fn record(tx: &mut Tx<'_>, d: &RiskDecisionRow) -> Result<Uuid, StorageError> {
    let caps = serde_json::to_value(&d.caps)
        .map_err(|e| ApiError::new(ErrorCode::Validation, e.to_string()))?;
    let id = sqlx::query_scalar(
        "INSERT INTO desk.risk_decision (tenant_id, run_id, decision_id, authorized, quantity,
           binding, caps, inputs, gate_code, gate_message, policy_digest, as_of)
         VALUES (desk.current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)
         RETURNING risk_decision_id",
    )
    .bind(d.run_id.as_uuid())
    .bind(d.decision_id.map(|id| id.as_uuid()))
    .bind(d.authorized)
    .bind(d.quantity)
    .bind(&d.binding)
    .bind(caps)
    .bind(&d.inputs)
    .bind(&d.gate_code)
    .bind(&d.gate_message)
    .bind(&d.policy_digest)
    .bind(d.as_of)
    .fetch_one(&mut **tx)
    .await?;
    Ok(id)
}

/// The latest row of a decision (submission, then T1 or its refusal, may each add one).
pub async fn for_decision(
    tx: &mut Tx<'_>,
    id: DecisionId,
) -> Result<Option<RiskDecisionRow>, StorageError> {
    let row = sqlx::query(
        "SELECT run_id, decision_id, authorized, quantity, binding, caps, inputs, gate_code,
                gate_message, policy_digest, as_of
           FROM desk.risk_decision
          WHERE tenant_id = desk.current_tenant() AND decision_id = $1
          ORDER BY recorded_at DESC, as_of DESC LIMIT 1",
    )
    .bind(id.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let Some(r) = row else { return Ok(None) };
    let caps: serde_json::Value = r.try_get("caps")?;
    Ok(Some(RiskDecisionRow {
        run_id: RunId::from_uuid(r.try_get("run_id")?),
        decision_id: r
            .try_get::<Option<Uuid>, _>("decision_id")?
            .map(DecisionId::from_uuid),
        authorized: r.try_get("authorized")?,
        quantity: r.try_get("quantity")?,
        binding: r.try_get("binding")?,
        caps: serde_json::from_value(caps)
            .map_err(|e| ApiError::new(ErrorCode::Validation, e.to_string()))?,
        inputs: r.try_get("inputs")?,
        gate_code: r.try_get("gate_code")?,
        gate_message: r.try_get("gate_message")?,
        policy_digest: r.try_get("policy_digest")?,
        as_of: r.try_get("as_of")?,
    }))
}
