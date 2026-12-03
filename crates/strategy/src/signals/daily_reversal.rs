//! daily-reversal@1 (finding-edge 5.3, slice SW1): a short pullback in an uptrend on daily bars, 2 to 5 day hold. Calibration only until D-S part 2.
//!
//! Rule (Connors and Alvarez, "Short Term Trading Strategies That Work", 2009): the last close is
//! above its `trend_sessions` simple average and the `rsi_period` RSI of the closes is below
//! `max_rsi`. The hold (`max_hold_sessions`) and the stop are the daily engine's
//! (`calibration::daily`). Parameters are read from the manifest; a missing or malformed one is
//! unsupported, never a default.
//!
//! The bars must be daily bars (oldest first): on one-minute bars (a Market run today) the signal
//! holds with `not_daily_bars`, so the version can never enter intraday.
use crate::market_run::{dec_param, usize_param, MarketSignalAbstain};
use crate::signals::{Signal, SignalSide};
use crate::StrategyManifest;
use chrono::Duration;
use rust_decimal::Decimal;

/// True when every two consecutive bars start at least 20 hours apart (one bar per session).
pub fn daily_bars(bars: &[market::Bar]) -> bool {
    bars.windows(2)
        .all(|w| w[1].start - w[0].start >= Duration::hours(20))
}

/// The entry signal on closed daily bars. Order: parameters, then `not_daily_bars`,
/// `insufficient_history`, `below_trend`, `rsi_not_oversold`; enter reason `daily_reversal`.
pub fn signal(
    manifest: &StrategyManifest,
    bars: &[market::Bar],
    _features: &features::FeatureSet,
) -> Result<Signal, MarketSignalAbstain> {
    let unsupported =
        || MarketSignalAbstain::UnsupportedImplementation(manifest.implementation.clone());
    let trend = usize_param(manifest, "trend_sessions").ok_or_else(unsupported)?;
    let rsi_period = usize_param(manifest, "rsi_period").ok_or_else(unsupported)?;
    let max_rsi = dec_param(manifest, "max_rsi").ok_or_else(unsupported)?;
    if !daily_bars(bars) {
        return Ok(Signal::hold("not_daily_bars"));
    }
    let closes: Vec<Decimal> = bars.iter().map(|b| b.close).collect();
    let (Some(sma), Some(rsi), Some(last)) = (
        features::ta::trend::sma(&closes, trend),
        features::ta::momentum::rsi(&closes, rsi_period),
        closes.last(),
    ) else {
        return Ok(Signal::hold("insufficient_history"));
    };
    if *last <= sma {
        return Ok(Signal::hold("below_trend"));
    }
    if rsi >= max_rsi {
        return Ok(Signal::hold("rsi_not_oversold"));
    }
    Ok(Signal::new(
        SignalSide::EnterLong,
        Decimal::ONE,
        vec!["daily_reversal".into()],
    ))
}
