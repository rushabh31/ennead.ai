//! Owner: task A. Fixture/manifest -> sizing mapping and the Rust baseline proposal.
use crate::{Ranking, StrategyError, StrategyManifestLite};
use domain::enums::{Environment, RunVariant};
use domain::fixture::SessionFixture;
use domain::ids::{AccountId, MandateId, RunId};
use domain::money::Currency;
use domain::proposal::{Proposal, RunnerUp};
use rust_decimal::Decimal;

/// Fixture `sizing_inputs` plus mandate limits.
pub fn sizing_input_for(
    fx: &SessionFixture,
    manifest: &StrategyManifestLite,
    allocation_available: Decimal,
    planned_loss: Decimal,
    fee_reserve: Decimal,
) -> risk::SizingInput {
    let s = &fx.sizing_inputs;
    risk::SizingInput {
        allocation_available,
        fee_reserve,
        entry_limit: s.entry_limit,
        stop_trigger: s.stop_trigger,
        adverse_execution_per_share: manifest.adverse_execution_per_share,
        planned_loss,
        liquidity_cap_qty: s.liquidity_cap_qty,
        exposure_cap_qty: s.exposure_cap_qty,
        sizing_ceiling_qty: manifest.sizing_ceiling_qty,
        lot_size: manifest.lot_size,
        stress_exit_price: s.stress_exit_price,
        expected_entry_price: s.expected_entry_price,
        fee_per_execution: manifest.fee_per_execution,
        expected_executions: s.expected_executions,
        expected_model_cost: s.expected_model_cost,
        other_allocated_cost: s.other_allocated_cost,
    }
}

pub struct BaselineContext<'a> {
    pub fx: &'a SessionFixture,
    pub manifest: &'a StrategyManifestLite,
    pub ranking: &'a Ranking,
    pub sizing: &'a risk::SizingResult,
    pub run_id: RunId,
    pub account_id: AccountId,
    pub mandate_id: MandateId,
    pub mandate_revision: i32,
    pub policy_digest: String,
    pub snapshot: &'a market::SnapshotManifest,
    pub variant: RunVariant,
    pub expected_model_cost: Decimal,
}

/// Also used by the server-side recompute of the Python path.
pub fn build_proposal(c: &BaselineContext) -> Result<Proposal, StrategyError> {
    let selected = c
        .ranking
        .selected
        .as_ref()
        .ok_or(StrategyError::NoEligible)?;
    let pair = &selected.input;
    if pair.strategy_version != c.manifest.id {
        return Err(StrategyError::Invalid(format!(
            "manifest {} does not match the selected strategy {}",
            c.manifest.id, pair.strategy_version
        )));
    }
    let score_bp = selected.score_bp.ok_or(StrategyError::NoEligible)?;
    // A final target needs shares left after the scale-out at the sized quantity. A policy
    // without one passes unchanged.
    crate::manifest::check_final_target(&c.manifest.exit_policy, c.sizing.quantity)
        .map_err(|e| StrategyError::Invalid(format!("{}: {e}", c.manifest.id)))?;
    let symbol =
        c.fx.instruments
            .iter()
            .find(|i| i.instrument_id == pair.instrument_id)
            .map(|i| i.symbol.clone())
            .ok_or_else(|| {
                StrategyError::Invalid(format!("unknown instrument {}", pair.instrument_id))
            })?;
    let inputs = &c.fx.sizing_inputs;
    // The reservation is quantity * limit + fee reserve; recover the reserve the sizing used.
    let fee_reserve =
        c.sizing.cash_reservation - Decimal::from(c.sizing.quantity) * inputs.entry_limit;
    // Evidence cited: confirmed releases in the snapshot about the selected instrument.
    let pinned: Vec<_> = market::evidence_as_of(c.fx, c.snapshot.as_of)
        .into_iter()
        .filter(|e| e.instrument_id.as_deref() == Some(pair.instrument_id.as_str()))
        .filter(|e| c.snapshot.evidence_refs.contains(&e.r#ref))
        .collect();
    let evidence_refs = market::resolve_syndication(&pinned)
        .into_iter()
        .filter(|e| e.confirmed)
        .map(|e| e.evidence_ref)
        .collect();
    let runner_up = c.ranking.runner_up.as_ref().and_then(|r| {
        Some(RunnerUp {
            strategy_version: r.input.strategy_version.clone(),
            instrument_id: r.input.instrument_id.clone(),
            score_bp: r.score_bp?,
        })
    });
    Ok(Proposal {
        schema_version: 1,
        run_id: c.run_id,
        account_id: c.account_id,
        environment: Environment::Paper,
        mandate_id: c.mandate_id,
        mandate_revision: c.mandate_revision,
        policy_digest: c.policy_digest.clone(),
        instrument_id: pair.instrument_id.clone(),
        symbol,
        side: "buy".into(),
        order_type: "limit".into(),
        quantity: c.sizing.quantity,
        limit_price: inputs.entry_limit,
        stop_trigger: inputs.stop_trigger,
        fee_reserve,
        cash_reservation: c.sizing.cash_reservation,
        planned_loss: c.sizing.planned_loss_at_stop,
        stress_exit_price: inputs.stress_exit_price,
        stress_loss: c.sizing.stress_loss,
        expected_model_cost: c.expected_model_cost,
        currency: Currency::Usd,
        strategy_version: c.manifest.id.clone(),
        strategy_digest: c.manifest.content_digest.clone(),
        snapshot_id: c.snapshot.snapshot_id.clone(),
        snapshot_digest: c.snapshot.digest.clone(),
        score_bp,
        runner_up,
        evidence_refs,
        decided_at: c.fx.decided_at(),
        expires_at: c.fx.expires_at(),
        exit_policy: c.manifest.exit_policy.clone(),
        variant: c.variant,
    })
}
