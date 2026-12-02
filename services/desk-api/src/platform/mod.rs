//! Owner: task D. Platform helpers; D's handler tests live under `platform::tests`.
use crate::AppState;
use chrono::{DateTime, Utc};
use domain::error::{ApiError, ErrorCode};
use domain::fixture::SessionFixture;
use domain::ids::TenantId;
use domain::money::{parse_decimal, usd};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;
use storage::mandates::{MandateDto, PreviewDto};
use strategy::StrategyManifestLite;

#[cfg(test)]
mod attention;
#[cfg(test)]
mod tests;

const DEFAULT_PAGE: i64 = 50;
const MAX_PAGE: i64 = 200;

/// In-memory state carried in `AppState` (worker heartbeats, rate-limit buckets).
#[derive(Clone, Default)]
pub struct PlatformState {
    heartbeat: Arc<Mutex<Option<DateTime<Utc>>>>,
    pub(crate) buckets: Arc<Mutex<HashMap<TenantId, crate::ratelimit::Bucket>>>,
    /// Session digest to tenant, so rate limiting does not query on every request.
    pub(crate) tenants: Arc<Mutex<HashMap<String, (TenantId, Instant)>>>,
}

/// The maps stay consistent even if a holder panicked.
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl PlatformState {
    pub fn record_research_heartbeat(&self, at: DateTime<Utc>) {
        *lock(&self.heartbeat) = Some(at);
    }
    pub fn research_heartbeat(&self) -> Option<DateTime<Utc>> {
        *lock(&self.heartbeat)
    }
}

/// `limit` of a list endpoint (1..=200, default 50).
pub(crate) fn page_limit(limit: Option<i64>) -> Result<i64, ApiError> {
    match limit {
        None => Ok(DEFAULT_PAGE),
        Some(l) if (1..=MAX_PAGE).contains(&l) => Ok(l),
        Some(_) => Err(ApiError::new(
            ErrorCode::Validation,
            "limit must be between 1 and 200.",
        )),
    }
}

fn internal(context: &str, error: impl std::fmt::Display) -> ApiError {
    tracing::error!(%error, "{context}");
    ApiError::new(ErrorCode::Internal, "Internal error.")
}

pub(crate) async fn session_fixture(
    state: &AppState,
    fixture: &str,
) -> Result<SessionFixture, ApiError> {
    let path = state.cfg.fixtures_dir.join(fixture).join("session.json");
    let text = tokio::fs::read_to_string(&path)
        .await
        .map_err(|e| internal("read session fixture", e))?;
    SessionFixture::from_json_str(&text).map_err(|e| internal("parse session fixture", e))
}

/// Fills the spec ch.7 preview text of each mandate from its limits and the fixture strategy.
pub(crate) async fn add_previews(
    state: &AppState,
    mandates: &mut [MandateDto],
) -> Result<(), ApiError> {
    if mandates.is_empty() {
        return Ok(());
    }
    let fx = session_fixture(state, "earnings-session").await?;
    let manifests = strategy::load_manifests(&state.cfg.strategies_dir)
        .map_err(|e| internal("load strategy manifests", e))?;
    for mandate in mandates {
        let manifest = mandate
            .strategy_version_ids
            .first()
            .and_then(|id| manifests.iter().find(|m| &m.strategy_version_id == id))
            .map(StrategyManifestLite::from);
        mandate.preview = preview(&fx, manifest.as_ref(), mandate)?;
    }
    Ok(())
}

fn preview(
    fx: &SessionFixture,
    manifest: Option<&StrategyManifestLite>,
    m: &MandateDto,
) -> Result<PreviewDto, ApiError> {
    let money = |s: &str| parse_decimal(s).map_err(|e| internal("stored mandate amount", e));
    let sizing = match manifest {
        Some(manifest) => risk::size_long(&strategy::sizing_input_for(
            fx,
            manifest,
            money(&m.capital)?,
            money(&m.planned_loss)?,
            m.policy.fee_buffer,
        ))
        .ok(),
        None => None,
    };
    let scenario = match sizing {
        Some(s) => format!("the modeled gap scenario loses {}.", usd(s.stress_loss)),
        None => "no whole share fits these limits, so no gap scenario is modeled.".into(),
    };
    Ok(PreviewDto {
        freeze_event: format!(
            "New entries freeze when realized plus marked loss for the session reaches {} or the account is paused.",
            usd(money(&m.daily_loss)?)
        ),
        reset: "Loss limits reset at the next regular session open (09:30 ET).".into(),
        can_exceed_planned_loss: format!(
            "A gap through the {} stop can fill below it; {scenario}",
            usd(fx.sizing_inputs.stop_trigger)
        ),
    })
}
