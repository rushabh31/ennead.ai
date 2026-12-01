//! Owner: task A.
use domain::enums::{Authority, Environment, GateCode};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GateMandate {
    pub paused: bool,
    pub authority: Authority,
    pub strategies: Vec<String>,
    pub capital: Decimal,
    pub planned_loss: Decimal,
    pub stress_limit: Decimal,
    pub daily_loss: Decimal,
    pub daily_model_budget: Decimal,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GateContext {
    pub mandate: GateMandate,
    pub account_available: Decimal,
    pub account_paused: bool,
    pub environment: Environment,
    /// The live gate passed for this live entry (operator flag, all five live-access steps, an
    /// unexpired and unrevoked authority, Alpaca live, a market-data run). Ignored on paper.
    /// Absent means false: failing closed.
    #[serde(default)]
    pub live_ready: bool,
    pub outstanding_order: bool,
    pub strategy: String,
    pub cash_reservation: Decimal,
    pub planned_loss_at_stop: Decimal,
    pub stress_loss: Decimal,
    pub expected_model_cost: Decimal,
}

/// First failing gate with its exact message. Order: LiveDisabled, AccountPaused, then
/// numeric.json#gates.order.
pub fn evaluate_gates(c: &GateContext) -> Option<(GateCode, String)> {
    let m = &c.mandate;
    let short_of_capital =
        m.capital < c.cash_reservation || c.account_available < c.cash_reservation;
    let over_loss = m.planned_loss < c.planned_loss_at_stop
        || m.stress_limit < c.stress_loss
        || m.daily_loss < c.planned_loss_at_stop;
    let checks = [
        (
            c.environment == Environment::Live && !c.live_ready,
            GateCode::LiveDisabled,
        ),
        (c.account_paused, GateCode::AccountPaused),
        (m.paused, GateCode::MandatePaused),
        (
            m.authority == Authority::ResearchOnly,
            GateCode::ResearchOnly,
        ),
        (
            !m.strategies.contains(&c.strategy),
            GateCode::StrategyNotApproved,
        ),
        (short_of_capital, GateCode::InsufficientCapital),
        (over_loss, GateCode::LossLimit),
        (
            m.daily_model_budget < c.expected_model_cost,
            GateCode::ModelBudget,
        ),
        (c.outstanding_order, GateCode::OutstandingOrder),
    ];
    checks
        .into_iter()
        .find(|(failed, _)| *failed)
        .map(|(_, code)| (code, code.message(Some(c.cash_reservation), None)))
}
