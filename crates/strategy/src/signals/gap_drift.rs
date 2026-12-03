//! gap-drift@1 (finding-edge design 5.3, decision D-P, daily form): an opening gap on unusual
//! volume that holds through the day tends to drift on (post-earnings / news drift, Bernard and
//! Thomas 1989; Chan 2003). Daily horizon, calibrated pooled over a fixed symbol group
//! (`calibration::pool`), paper only.
//!
//! The gap and its volume are the surprise measure: `gap_strength` = (open - prior close) / ATR of
//! the prior `lookback_sessions` days. It is a named rule input, not a stand-in for
//! `event_surprise`, and no consensus data is used. The design's "news item overnight" input is
//! not used: the daily engine replays no news (not built).
//!
//! Parameters are read from the manifest; a missing or malformed one is unsupported, never a
//! default. On one-minute bars the signal holds with `not_daily_bars`.
use crate::market_run::{dec_param, usize_param, MarketSignalAbstain};
use crate::signals::daily_reversal::daily_bars;
use crate::signals::{Signal, SignalSide};
use crate::StrategyManifest;
use rust_decimal::Decimal;

/// `(open - prior close) / ATR(lookback)` of the last bar, the ATR taken on the bars before it.
/// `None` with fewer than `lookback + 1` bars or a zero ATR.
pub fn gap_strength(bars: &[market::Bar], lookback: usize) -> Option<Decimal> {
    let (last, prior) = bars.split_last()?;
    let atr = features::ta::volatility::atr(prior, lookback).filter(|a| *a > Decimal::ZERO)?;
    last.open.checked_sub(prior.last()?.close)?.checked_div(atr)
}

/// The entry signal on closed daily bars (the last one is the signal day). Order: parameters
/// (`lookback_sessions`, `min_gap_strength`, `min_relative_volume`), then `not_daily_bars`,
/// `insufficient_history`, `gap_too_small`, `gap_not_held` (close below the open), `low_volume`
/// (volume / mean of the prior `lookback_sessions` days); enter reason `gap_drift`.
pub fn signal(
    manifest: &StrategyManifest,
    bars: &[market::Bar],
    _features: &features::FeatureSet,
) -> Result<Signal, MarketSignalAbstain> {
    let unsupported =
        || MarketSignalAbstain::UnsupportedImplementation(manifest.implementation.clone());
    let lookback = usize_param(manifest, "lookback_sessions").ok_or_else(unsupported)?;
    let min_gap = dec_param(manifest, "min_gap_strength").ok_or_else(unsupported)?;
    let min_volume = dec_param(manifest, "min_relative_volume").ok_or_else(unsupported)?;
    if !daily_bars(bars) {
        return Ok(Signal::hold("not_daily_bars"));
    }
    let n = bars.len();
    let (Some(strength), true) = (gap_strength(bars, lookback), n > lookback) else {
        return Ok(Signal::hold("insufficient_history"));
    };
    let last = &bars[n - 1];
    if strength < min_gap {
        return Ok(Signal::hold("gap_too_small"));
    }
    if last.close < last.open {
        return Ok(Signal::hold("gap_not_held"));
    }
    let prior_volume: i64 = bars[n - 1 - lookback..n - 1].iter().map(|b| b.volume).sum();
    let relative = Decimal::from(last.volume)
        .checked_mul(Decimal::from(lookback))
        .and_then(|v| v.checked_div(Decimal::from(prior_volume)));
    if relative.is_none_or(|r| r < min_volume) {
        return Ok(Signal::hold("low_volume"));
    }
    Ok(Signal::new(
        SignalSide::EnterLong,
        Decimal::ONE,
        vec!["gap_drift".into()],
    ))
}
