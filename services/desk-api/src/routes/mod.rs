//! Frozen: merges every area router.
use crate::AppState;
use axum::Router;

pub mod admin;
pub mod agent_exit;
pub mod calibrations; // market calibration E (stub by P0)
pub mod connections;
pub mod discovery; // real desk E (stub by P0)
pub mod economics;
pub mod funnel; // rust design W0 stub, API1
pub mod guards;
pub mod identity;
pub mod internal_research;
pub mod internal_trading;
pub mod internal_usage;
pub mod live_access;
pub mod mandates;
pub mod market;
pub mod model_routing;
pub mod models;
pub mod position_agent; // rust design wave 3, P1
pub mod position_commands; // rust design W0 stub, S4
pub mod research;
pub mod runs_read;
pub mod sse;
pub mod strategy_approval;
pub mod team_questions;
pub mod trading;
pub mod workspace;

pub fn routes() -> Router<AppState> {
    Router::new()
        .merge(identity::routes())
        .merge(workspace::routes())
        .merge(mandates::routes())
        .merge(runs_read::routes())
        .merge(sse::routes())
        .merge(models::routes())
        .merge(model_routing::routes())
        .merge(connections::routes())
        .merge(admin::routes())
        .merge(research::routes())
        .merge(internal_research::routes())
        .merge(trading::routes())
        .merge(guards::routes())
        .merge(live_access::routes())
        .merge(strategy_approval::routes())
        .merge(market::routes())
        .merge(internal_trading::routes())
        .merge(economics::routes())
        .merge(internal_usage::routes())
        .merge(team_questions::routes())
        .merge(agent_exit::routes())
        .merge(calibrations::routes())
        .merge(discovery::routes())
        .merge(funnel::routes())
        .merge(position_commands::routes())
        .merge(position_agent::routes())
}
