//! SQL lives only here. Shared primitives (Wave 0) plus one module per area.
pub mod activity;
pub mod error;
pub mod idempotency;
pub mod reference;
pub mod seed;
pub mod testkit;
pub mod trace;
pub mod tx;

// Area modules. Note: inside this crate the `ledger` crate is `::ledger`.
pub mod admission; // B2
pub mod agent_exit; // team in the trade
pub mod alerts; // live-readiness W0 (frozen), P2
pub mod attention; // Ennead_8 A3
pub mod booking; // B1
pub mod calibration; // market calibration C1 (stub by P0)
pub mod calibration_monitor; // market calibration G (stub by P0)
pub mod clock; // B1
pub mod connections; // D
pub mod corporate_actions; // overnight paper N-C (stub by N-P0)
pub mod daily_bars; // finding edge SW1
pub mod decisions; // B2
pub mod desk_status; // real desk P0 (C2)
pub mod discovery; // real desk P0 (C1)
pub mod dispatch; // B1
pub mod fill_quality; // firm review #4
pub mod funnel; // rust design W0 stub, S1
pub mod guards; // BE-GUARDS
pub mod identity; // D
pub mod lease; // B1
pub mod ledger; // G
pub mod limits; // MND-2 (fix wave)
pub mod live_access; // BE-LIVE
pub mod live_baseline; // live-readiness W0 (frozen), P2
pub mod mandates; // D
pub mod market_data; // BE-MARKET
pub mod market_proposal; // BE-MARKET4
pub mod market_runs; // BE-MARKET
pub mod market_tape; // BE-MARKET4
pub mod missed; // rust design W0 stub, S3
pub mod model_routing; // B4 (Ennead model routing)
pub mod orders; // B2
pub mod orders_bulk; // BE-GUARDS
pub mod orders_read; // BE-ROOM
pub mod plan_options; // Ennead_8 A3
pub mod pooled_calibration; // firm review #2, D-P (paper only)
pub mod position_agent; // rust design wave 3, P1
pub mod position_commands; // rust design W0 stub, S4
pub mod positions; // B1
pub mod profiles; // D
pub mod providers; // D
pub mod receipts; // G
pub mod reconcile; // B1
pub mod research; // A
pub mod research_read; // BE-ROOM
pub mod risk_decision; // rust design W0 stub, S2
pub mod run_evidence; // Ennead_8 A3
pub mod run_session; // overnight paper N-D (stub by N-P0)
pub mod runs_read; // D
pub mod runs_room; // BE-ROOM
pub mod scan; // LS2
pub mod scoring; // BE-MARKET
pub mod sectors; // rust design wave 2, K1
pub mod settlement; // G
pub mod spread; // finding edge P0 (stub), C
pub mod strategy_approval; // FIX-APPROVE
pub mod summary; // G
pub mod team_questions; // team questions
pub mod usage; // G
pub mod venue_health; // live-readiness W0 (frozen), P2
pub mod workspace; // D

pub use error::StorageError;

pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../db/migrations");

pub async fn connect(url: &str, max_connections: u32) -> Result<sqlx::PgPool, StorageError> {
    Ok(sqlx::postgres::PgPoolOptions::new()
        .max_connections(max_connections)
        .acquire_timeout(std::time::Duration::from_secs(10))
        .connect(url)
        .await?)
}
