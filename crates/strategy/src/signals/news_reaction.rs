//! news-reaction@1 (finding-edge 5.2, slice S2): enter long on a fresh, clustered, vendor-reported
//! story with a strong price and volume reaction (context features of 4.3).
//!
//! Rules (in order, the first failing one is the only reason): `news_age_min <= max_news_age_min`,
//! `news_reaction_bp >= min_reaction_bp`, `relative_volume >= min_relative_volume`. Parameters come
//! from the manifest; a missing or malformed one is unsupported, never a default. The headline stays
//! vendor-reported: it is never relabelled issuer-confirmed. Alpaca news history (the backfill that
//! feeds these features) was never exercised against the real service.
use crate::market_run::{dec_param, usize_param, MarketSignalAbstain};
use crate::signals::{Signal, SignalSide};
use crate::StrategyManifest;
use rust_decimal::Decimal;

/// The entry signal on the run's closed session bars and their features (context included).
pub fn signal(
    manifest: &StrategyManifest,
    _bars: &[market::Bar],
    features: &features::FeatureSet,
) -> Result<Signal, MarketSignalAbstain> {
    let unsupported =
        || MarketSignalAbstain::UnsupportedImplementation(manifest.implementation.clone());
    let max_age = Decimal::from(usize_param(manifest, "max_news_age_min").ok_or_else(unsupported)?);
    let min_reaction = dec_param(manifest, "min_reaction_bp").ok_or_else(unsupported)?;
    let min_rvol = dec_param(manifest, "min_relative_volume").ok_or_else(unsupported)?;
    let f = |name: &str| {
        features
            .values
            .iter()
            .find(|v| v.name == name)
            .map(|v| v.value)
            .ok_or_else(|| MarketSignalAbstain::FeatureUnavailable(name.into()))
    };
    let (age, reaction, rvol) = (
        f("news_age_min")?,
        f("news_reaction_bp")?,
        f("relative_volume")?,
    );
    Ok(if age > max_age {
        Signal::hold("news_too_old")
    } else if reaction < min_reaction {
        Signal::hold("reaction_below_min")
    } else if rvol < min_rvol {
        Signal::hold("relative_volume_below_min")
    } else {
        Signal::new(
            SignalSide::EnterLong,
            Decimal::ONE,
            vec!["news_reaction".into()],
        )
    })
}
