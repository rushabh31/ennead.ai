//! Owner: Ennead_8 A3. `GET /v1/decisions/{id}/plan-options` (A §4.2) and the negotiation input
//! T1 re-validates a plan override with (A §4.3, §5.3). Read-only; every number comes from the pure
//! `risk::negotiate`, never from the client or a model.
use crate::decisions::{
    self, gate_authority, CurrentMandate, DecisionAuthority, DecisionRow, DecisionStatus, Exposure,
    RunRow,
};
use crate::tx::Tx;
use crate::StorageError;
use chrono::{DateTime, Utc};
use domain::enums::Environment;
use domain::ids::DecisionId;
use domain::money::serde_money2;
use domain::proposal::Proposal;
use risk::negotiate::{self, Bounds, NegotiationInput, PlanPointTerms};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// `ApproveRequest.plan_override` (A §4.3): the selected grid point.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanOverride {
    #[serde(with = "serde_money2")]
    pub stop_trigger: Decimal,
    #[serde(default, with = "serde_money2::option")]
    pub target2: Option<Decimal>,
    pub terms_digest: String,
}

/// OpenAPI `PlanPoint`: the pure terms plus their digest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanPointDto {
    #[serde(flatten)]
    pub terms: PlanPointTerms,
    pub terms_digest: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanBoundsDto {
    pub stop: Bounds,
    pub target2: Option<Bounds>,
}

/// OpenAPI `PlanOptions`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanOptionsDto {
    pub decision_id: DecisionId,
    pub proposal_digest: String,
    pub mandate_revision: i32,
    pub environment: Environment,
    pub editable: bool,
    pub not_editable_reason: Option<String>,
    pub quantity: i64,
    pub crew: PlanPointDto,
    pub bounds: PlanBoundsDto,
    pub points: Vec<PlanPointDto>,
    pub computed_at: DateTime<Utc>,
}

/// What a negotiation reads beside the proposal (owned, so callers can build the pure input).
pub(crate) struct Negotiation {
    pub gate_ctx: risk::GateContext,
    pub recent_lows: Vec<Decimal>,
    pub entry_ref: Decimal,
    pub time_limit_label: String,
}

impl Negotiation {
    pub(crate) fn input<'a>(&'a self, proposal: &'a Proposal) -> NegotiationInput<'a> {
        NegotiationInput {
            proposal,
            gate_ctx: &self.gate_ctx,
            recent_lows: &self.recent_lows,
            entry_ref: self.entry_ref,
            time_limit_label: &self.time_limit_label,
        }
    }
}

/// The negotiation context of a decision under the current mandate (as T1 reads it).
/// - Gates: the mandate gates of [`decisions::gate_live`] on the crew exposure; a live decision
///   is evaluated as live-ready here because T1 runs the live gate itself (a moved level can only
///   add a blocking issue, never remove a gate).
/// - Recent lows: the 10 fixture bars ending at the proposal bar. A Market run has none, so it
///   gets no recent-range advisory (deviation: advisory only, never blocking).
/// - Entry reference: before any fill, the fixture's expected entry (or the limit).
pub(crate) async fn negotiation(
    tx: &mut Tx<'_>,
    run: &RunRow,
    mandate: &CurrentMandate,
    d: &DecisionRow,
) -> Result<Negotiation, StorageError> {
    let p = &d.proposal;
    let authority = gate_authority(d.authority, mandate.authority);
    let gate_ctx = decisions::gate_context(
        mandate,
        authority,
        &Exposure::from(d),
        d.environment == Environment::Live,
    );
    let (recent_lows, entry_ref, mut time_limit_label) = match run.fixture {
        Some(_) => {
            let fx = run.session()?;
            let proposal_bar =
                u32::try_from((p.decided_at - fx.session_start).num_minutes()).unwrap_or(0);
            let mut lows: Vec<Decimal> = fx
                .bars
                .rows
                .iter()
                .filter(|b| b.0 <= proposal_bar)
                .map(|b| b.3)
                .collect();
            let keep = lows.len().saturating_sub(10);
            lows.drain(..keep);
            let entry_ref = if p.instrument_id == fx.primary_instrument {
                fx.sizing_inputs.expected_entry_price
            } else {
                p.limit_price
            };
            let label = format!(
                "{} ET",
                domain::time::bar_label_et(p.exit_policy.time_stop_bar)
            );
            (lows, entry_ref, label)
        }
        None => {
            let at = domain::time::bar_time(run.session_start, p.exit_policy.time_stop_bar);
            let label: String = sqlx::query_scalar(
                "SELECT to_char($1::timestamptz AT TIME ZONE 'America/New_York', 'HH24:MI')",
            )
            .bind(at)
            .fetch_one(&mut **tx)
            .await?;
            (Vec::new(), p.limit_price, format!("{label} ET"))
        }
    };
    // Overnight (design 5): the session time stop is read first; its bar only marks the entry close.
    if let Some(label) = execution::plan::session_time_limit(&p.exit_policy) {
        time_limit_label = label;
    }
    Ok(Negotiation {
        gate_ctx,
        recent_lows,
        entry_ref,
        time_limit_label,
    })
}

pub(crate) fn point_dto(d: &DecisionRow, terms: PlanPointTerms) -> PlanPointDto {
    let terms_digest = negotiate::terms_digest(
        &d.decision_id.to_string(),
        &d.digest,
        d.mandate_revision,
        &terms,
    );
    PlanPointDto {
        terms,
        terms_digest,
    }
}

/// `storage::plan_options::get` (A §5.3): the decision's grid under the current mandate. A
/// decision that cannot be edited still answers, with `editable: false` and only the crew point.
pub async fn get(
    tx: &mut Tx<'_>,
    id: DecisionId,
    now: DateTime<Utc>,
) -> Result<PlanOptionsDto, StorageError> {
    let d = decisions::load_decision(tx, id, false).await?;
    let run = decisions::load_run(tx, d.run_id).await?;
    let mandate = decisions::current_mandate_at(tx, d.mandate_id, d.run_id, Some(now)).await?;
    let neg = negotiation(tx, &run, &mandate, &d).await?;
    let input = neg.input(&d.proposal);
    let p = &d.proposal;
    let crew_t2 = p
        .exit_policy
        .final_target
        .as_ref()
        .map(|f| f.trigger_close_gte);
    let crew = negotiate::point(&input, p.stop_trigger, crew_t2)
        .map_err(|e| StorageError::Conflict(format!("crew plan point: {e}")))?;
    let reason = if d.status != DecisionStatus::PendingApproval {
        Some(format!("The decision is {}.", d.status))
    } else if d.authority != DecisionAuthority::ApprovalRequired {
        Some("The mandate authorized this decision; there is no approval to edit.".to_string())
    } else if run.now_at(Some(now)) >= d.expires_at {
        Some("The decision has expired.".to_string())
    } else {
        None
    };
    let crew = point_dto(&d, crew);
    let points = if reason.is_some() {
        vec![crew.clone()]
    } else {
        negotiate::grid(&input)
            .into_iter()
            .map(|t| point_dto(&d, t))
            .collect()
    };
    Ok(PlanOptionsDto {
        decision_id: d.decision_id,
        proposal_digest: d.digest.clone(),
        mandate_revision: d.mandate_revision,
        environment: d.environment,
        editable: reason.is_none(),
        not_editable_reason: reason,
        quantity: p.quantity,
        crew,
        bounds: PlanBoundsDto {
            stop: negotiate::stop_bounds(p),
            target2: negotiate::target2_bounds(p),
        },
        points,
        computed_at: now,
    })
}
