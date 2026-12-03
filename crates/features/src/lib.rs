//! Owner: task A. Features from immutable bar windows.
use chrono::{DateTime, Utc};
use domain::fixture::SessionFixture;
use domain::time::bar_time;
use rust_decimal::{Decimal, MathematicalOps, RoundingStrategy};
use serde::{Deserialize, Serialize};

pub mod context;
pub mod stats;
pub mod ta;

pub const FEATURE_VERSION: &str = "features@1";

#[derive(Debug, thiserror::Error)]
pub enum FeatureError {
    #[error("unknown instrument {0}")]
    UnknownInstrument(String),
    #[error("invalid feature window: {0}")]
    Invalid(String),
    #[error(transparent)]
    Market(#[from] market::MarketError),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeatureValue {
    pub computation_id: String,
    pub name: String,
    pub value: Decimal,
    pub unit: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeatureSet {
    pub snapshot_id: String,
    pub instrument_id: String,
    pub window_end: DateTime<Utc>,
    pub lookback_bars: u32,
    pub warmup_ok: bool,
    pub quality_flags: Vec<String>,
    pub values: Vec<FeatureValue>,
}

const LOOKBACK_BARS: usize = 20;
/// `warmup_bars` of every registered strategy manifest.
const WARMUP_BARS: u32 = 5;

/// Least-squares slope of the closes against the bar index.
fn slope(window: &[market::Bar]) -> Decimal {
    let n = Decimal::from(window.len());
    let mean_x = (n - Decimal::ONE) / Decimal::TWO;
    let mean_y = window.iter().map(|b| b.close).sum::<Decimal>() / n;
    let (mut xy, mut xx) = (Decimal::ZERO, Decimal::ZERO);
    for (i, b) in window.iter().enumerate() {
        let dx = Decimal::from(i) - mean_x;
        xy += dx * (b.close - mean_y);
        xx += dx * dx;
    }
    xy.checked_div(xx).unwrap_or_default()
}

fn earnings_surprise(fx: &SessionFixture, evidence_id: &str, revision: u32) -> Option<Decimal> {
    let payload = &fx
        .evidence
        .iter()
        .find(|e| e.evidence_id == evidence_id && e.revision == revision)?
        .payload;
    let field = |k: &str| payload.get(k)?.as_str()?.parse::<Decimal>().ok();
    let consensus = field("eps_consensus")?;
    (field("eps_actual")? - consensus).checked_div(consensus.abs())
}

type Push<'a> = dyn FnMut(&str, Decimal, &str, u32) + 'a;

/// Dollar volume, ATR, volatility and trend slope of a non-empty bar window. Shared by `compute`
/// (fixture sessions) and `compute_from_bars` (ingested market bars), so both use one formula.
fn bar_values(window: &[market::Bar], push: &mut Push<'_>) -> Result<(), FeatureError> {
    {
        let traded: Decimal = window
            .iter()
            .map(|b| b.close * Decimal::from(b.volume))
            .sum();
        push("dollar_volume", traded, "USD", 2);
    }
    if window.len() >= 2 {
        let n = Decimal::from(window.len() - 1);
        let pairs = || window.windows(2).map(|w| (&w[0], &w[1]));
        let true_range: Decimal = pairs()
            .map(|(p, b)| {
                (b.high - b.low)
                    .max((b.high - p.close).abs())
                    .max((b.low - p.close).abs())
            })
            .sum();
        push("atr", true_range / n, "USD", 6);
        let returns: Vec<Decimal> = pairs()
            .filter_map(|(p, b)| (b.close - p.close).checked_div(p.close))
            .collect();
        let mean = returns.iter().sum::<Decimal>() / n;
        let variance = returns
            .iter()
            .map(|r| (r - mean) * (r - mean))
            .sum::<Decimal>()
            / n;
        let deviation = variance
            .sqrt()
            .ok_or_else(|| FeatureError::Invalid("negative variance".into()))?;
        push("volatility", deviation, "ratio_per_bar", 6);
        push("trend_slope", slope(window), "USD_per_bar", 6);
    }
    Ok(())
}

pub fn compute(
    fx: &SessionFixture,
    snapshot_id: &str,
    instrument_id: &str,
    window_end_bar: u32,
) -> Result<FeatureSet, FeatureError> {
    if !fx
        .instruments
        .iter()
        .any(|i| i.instrument_id == instrument_id)
    {
        return Err(FeatureError::UnknownInstrument(instrument_id.to_string()));
    }
    if window_end_bar >= fx.bar_count() {
        return Err(FeatureError::Invalid(format!(
            "bar {window_end_bar} is outside the session"
        )));
    }
    let window_end = bar_time(fx.session_start, window_end_bar);
    let mut window: Vec<_> = if fx.bars.instrument_id == instrument_id {
        market::bars(fx)
            .into_iter()
            .filter(|b| b.bar <= window_end_bar)
            .collect()
    } else {
        Vec::new()
    };
    window.drain(..window.len().saturating_sub(LOOKBACK_BARS));
    let screen_row = fx
        .screen
        .rows
        .iter()
        .find(|r| r.instrument_id == instrument_id);
    let warmup_ok = window_end_bar >= WARMUP_BARS && screen_row.is_none_or(|r| r.warmup_ok);

    let mut flags = Vec::new();
    let mut values = Vec::new();
    let mut push = |name: &str, value: Decimal, unit: &str, dp: u32| {
        values.push(FeatureValue {
            computation_id: format!("features:{instrument_id}:{name}"),
            name: name.to_string(),
            value: value.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven),
            unit: unit.to_string(),
        });
    };
    if !warmup_ok {
        flags.push("warmup".to_string());
    }
    let quote =
        market::quote_at_decision(fx, instrument_id).filter(|q| q.observed_at <= window_end);
    match &quote {
        Some(q) => push("spread_bp", market::spread_bp(q.bid, q.ask), "bp", 2),
        None => flags.push("no_quote".to_string()),
    }
    if window.is_empty() {
        flags.push("no_bars".to_string());
        // The certified trailing figure of the screen is dated at the decision cutoff.
        if let Some(r) = screen_row.filter(|_| window_end >= fx.decision_cutoff) {
            push("dollar_volume", r.dollar_volume, "USD", 2);
        }
    } else {
        bar_values(&window, &mut push)?;
    }
    // The latest earnings figures known when the window closed.
    let surprise = market::evidence_as_of(fx, window_end)
        .into_iter()
        .filter(|e| e.instrument_id.as_deref() == Some(instrument_id))
        .filter(|e| e.category == market::EvidenceCategory::IssuerRelease)
        .find_map(|e| earnings_surprise(fx, &e.evidence_id, e.revision));
    if let Some(s) = surprise {
        push("event_surprise", s, "ratio", 6);
    }
    Ok(FeatureSet {
        snapshot_id: snapshot_id.to_string(),
        instrument_id: instrument_id.to_string(),
        window_end,
        lookback_bars: window.len() as u32,
        warmup_ok,
        quality_flags: flags,
        values,
    })
}

/// Features of a Market run from ingested one-minute session bars (`market::session::session_bars`)
/// and the latest stored quote, at `window_end` (wall clock). Same formulas as `compute`. Never
/// emits `event_surprise`: actual and consensus EPS exist only in fixture payloads, so a strategy
/// that needs it abstains (`market::policy`).
pub fn compute_from_bars(
    snapshot_id: &str,
    instrument_id: &str,
    bars: &[market::Bar],
    quote: Option<&market::Quote>,
    window_end: DateTime<Utc>,
) -> Result<FeatureSet, FeatureError> {
    let mut window: Vec<market::Bar> = bars
        .iter()
        .filter(|b| b.start + chrono::Duration::minutes(1) <= window_end)
        .cloned()
        .collect();
    window.sort_by_key(|b| b.bar);
    window.drain(..window.len().saturating_sub(LOOKBACK_BARS));
    let warmup_ok = window.last().is_some_and(|b| b.bar >= WARMUP_BARS);
    let mut flags = Vec::new();
    let mut values = Vec::new();
    let mut push = |name: &str, value: Decimal, unit: &str, dp: u32| {
        values.push(FeatureValue {
            computation_id: format!("features:{instrument_id}:{name}"),
            name: name.to_string(),
            value: value.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven),
            unit: unit.to_string(),
        });
    };
    if !warmup_ok {
        flags.push("warmup".to_string());
    }
    match quote.filter(|q| q.instrument_id == instrument_id && q.observed_at <= window_end) {
        Some(q) => push("spread_bp", market::spread_bp(q.bid, q.ask), "bp", 2),
        None => flags.push("no_quote".to_string()),
    }
    if window.is_empty() {
        flags.push("no_bars".to_string());
    } else {
        bar_values(&window, &mut push)?;
    }
    Ok(FeatureSet {
        snapshot_id: snapshot_id.to_string(),
        instrument_id: instrument_id.to_string(),
        window_end,
        lookback_bars: window.len() as u32,
        warmup_ok,
        quality_flags: flags,
        values,
    })
}
