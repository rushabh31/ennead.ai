//! Measured trading cost (finding-edge design 3.2, 3.3): the half spread of the cost model and the
//! full spread of the discovery filter, both from stored spread samples. Pure, `Decimal` only.
//!
//! Golden values: `contracts/test-vectors/cost-model.json` (asserted by `tests/cost.rs`).
use crate::types::CostModel;
use chrono::NaiveDate;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Where a sample came from. History quotes come from Alpaca's historical quotes endpoint, which
/// was never exercised against the real service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SampleSource {
    HistorySip,
    HistoryIex,
    StoredIex,
}

/// One sample: the median half spread (bp) of the valid quotes in `[instant, instant + 60 s)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpreadSample {
    pub session: NaiveDate,
    /// Minutes after New York midnight (09:35 = 575).
    pub instant_min: u16,
    pub half_spread_bp: Decimal,
    pub source: SampleSource,
}

/// The cost model of one pair from its samples inside the data window (3.2). The caller passes
/// only regular-session samples of the window.
pub fn cost_model(
    samples: &[SpreadSample],
    median_close: Decimal,
    fee_per_execution: Decimal,
) -> CostModel {
    let sessions = samples
        .iter()
        .map(|s| s.session)
        .collect::<BTreeSet<_>>()
        .len();
    let mut model = CostModel {
        half_spread_bp: Decimal::from(3),
        slippage_bp: Decimal::TWO,
        stop_slippage_bp: Decimal::from(5),
        fee_per_execution,
        half_spread_source: "default".into(),
        half_spread_samples: 0,
        half_spread_sessions: 0,
        half_spread_percentile: Decimal::ZERO,
    };
    if samples.len() < 60 || sessions < 12 {
        return model;
    }
    let mut v: Vec<Decimal> = samples.iter().map(|s| s.half_spread_bp).collect();
    v.sort();
    // Nearest rank: the ceil(0.75 n)-th smallest.
    let p75 = v[(3 * v.len()).div_ceil(4) - 1];
    // A spread cannot be under one cent: 0.005 / close x 10000. A non-positive close has no tick.
    let half_tick = Decimal::from(50)
        .checked_div(median_close)
        .unwrap_or(Decimal::ZERO);
    let source = samples
        .iter()
        .map(|s| s.source)
        .max_by_key(|s| match s {
            SampleSource::HistorySip => 0,
            SampleSource::HistoryIex => 1,
            SampleSource::StoredIex => 2,
        })
        .expect("at least 60 samples");
    model.half_spread_bp = p75
        .max(half_tick)
        .max(Decimal::new(25, 2))
        .round_dp_with_strategy(2, RoundingStrategy::ToPositiveInfinity);
    model.half_spread_source = match source {
        SampleSource::HistorySip => "history_sip",
        SampleSource::HistoryIex => "history_iex",
        SampleSource::StoredIex => "stored_iex",
    }
    .into();
    model.half_spread_samples = samples.len() as u32;
    model.half_spread_sessions = sessions as u32;
    model.half_spread_percentile = Decimal::from(75);
    model
}

/// The full spread (bp) for the discovery filter (3.3); `None` = unknown (fail closed).
/// 2 x the median of the samples of the 5 most recent sessions, when there are at least 9 of
/// them from at least 3 sessions.
pub fn discovery_spread_bp(samples: &[SpreadSample]) -> Option<Decimal> {
    let recent: BTreeSet<NaiveDate> = samples
        .iter()
        .map(|s| s.session)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .rev()
        .take(5)
        .collect();
    let mut v: Vec<Decimal> = samples
        .iter()
        .filter(|s| recent.contains(&s.session))
        .map(|s| s.half_spread_bp)
        .collect();
    if v.len() < 9 || recent.len() < 3 {
        return None;
    }
    v.sort();
    let n = v.len();
    let median = if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / Decimal::TWO
    };
    Some(median * Decimal::TWO)
}

/// The full spread (bp) of an intraday re-check (spec 2026-12-04-intraday-spread-recheck-design):
/// 2 x the median of the last hour's half-spread samples, when there are at least 9; `None` =
/// unknown (fails closed). One session is enough, unlike [`discovery_spread_bp`].
pub fn recheck_spread_bp(half_spreads: &[Decimal]) -> Option<Decimal> {
    if half_spreads.len() < 9 {
        return None;
    }
    let mut v = half_spreads.to_vec();
    v.sort();
    let n = v.len();
    let median = if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / Decimal::TWO
    };
    Some(median * Decimal::TWO)
}

/// Fewest fills of one order type before their measured slippage may move the cost model.
pub const MIN_MEASURED_FILLS: u32 = 50;

/// Realized slippage of one order type over the account's latest fills (`storage::fill_quality`):
/// the mean signed slippage in bp (positive = worse than modelled) and how many fills it covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeasuredSlippage {
    pub fills: u32,
    pub mean_bp: Decimal,
}

/// The cost model with measured slippage fed back (firm review #4). It may only raise the
/// constants, never lower them, and only from at least `MIN_MEASURED_FILLS` fills. Entries and
/// close-rule (market) exits share `slippage_bp` in the fill model, so the larger of the two wins;
/// stops feed `stop_slippage_bp`.
pub fn with_measured_slippage(
    mut model: CostModel,
    limit: Option<MeasuredSlippage>,
    market: Option<MeasuredSlippage>,
    stop: Option<MeasuredSlippage>,
) -> CostModel {
    let raise = |current: Decimal, m: Option<MeasuredSlippage>| match m {
        Some(m) if m.fills >= MIN_MEASURED_FILLS => current.max(m.mean_bp),
        _ => current,
    };
    model.slippage_bp = raise(raise(model.slippage_bp, limit), market);
    model.stop_slippage_bp = raise(model.stop_slippage_bp, stop);
    model
}
