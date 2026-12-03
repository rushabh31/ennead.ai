//! intraday-momentum@1 (finding-edge 5.2, slice S1): at 15:30 New York, enter long if the return
//! from the prior close to 10:00 is above `min_open_return_bp` and the 12:00 to 15:30 return is
//! not negative (Gao, Han, Li and Zhou 2018). One trade a day at most: the rule fires only on the
//! bar that closes at 15:30. Pure; the parameter is read from the manifest and a missing or
//! malformed one is unsupported, never a default.
use crate::market_run::{dec_param, MarketSignalAbstain};
use crate::signals::{Signal, SignalSide};
use crate::StrategyManifest;
use rust_decimal::Decimal;

/// Session bar that closes at 15:30 New York (bar `i` opens `i` minutes after 09:30).
const SIGNAL_BAR: u32 = 359;
/// Last session bar that closes at or before 12:00 New York.
const MIDDAY_BAR: u32 = 149;

/// The entry signal on the run's closed session bars and their features (context included).
pub fn signal(
    manifest: &StrategyManifest,
    bars: &[market::Bar],
    features: &features::FeatureSet,
) -> Result<Signal, MarketSignalAbstain> {
    let min_open_return_bp = dec_param(manifest, "min_open_return_bp").ok_or_else(|| {
        MarketSignalAbstain::UnsupportedImplementation(manifest.implementation.clone())
    })?;
    let open_return_bp = features
        .values
        .iter()
        .find(|v| v.name == "open_return_bp")
        .map(|v| v.value)
        .ok_or_else(|| MarketSignalAbstain::FeatureUnavailable("open_return_bp".into()))?;
    let Some(last) = bars.last().filter(|b| b.bar == SIGNAL_BAR) else {
        return Ok(Signal::hold("not_signal_time"));
    };
    if open_return_bp <= min_open_return_bp {
        return Ok(Signal::hold("open_return_below_min"));
    }
    let Some(midday) = bars.iter().rev().find(|b| b.bar <= MIDDAY_BAR) else {
        return Ok(Signal::hold("no_midday_price"));
    };
    if last.close < midday.close {
        return Ok(Signal::hold("midday_return_negative"));
    }
    Ok(Signal::new(
        SignalSide::EnterLong,
        Decimal::ONE,
        vec!["intraday_momentum".into()],
    ))
}
