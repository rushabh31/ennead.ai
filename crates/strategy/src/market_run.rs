//! Owner: BE-STRAT. Whether a strategy version may enter on a Market run: the manifest's run
//! sources, feature dependencies and news policy fed to `market::policy::market_run_eligibility`.
//!
//! No proxy stands in for a missing feature: a version that needs `event_surprise` (actual vs
//! consensus EPS, which no real source provides) abstains with `feature_unavailable:event_surprise`.
use crate::StrategyManifest;
use domain::live::RunSource;
use market::news::NewsEvent;
use market::policy::{market_run_eligibility, AbstainReason, Eligible, MarketRunInputs};
use market::session::{HoursPolicy, SessionState};
use market::{Freshness, Universe};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MarketAbstain {
    /// The version does not list `market` in its run sources.
    NotAMarketVersion,
    Market(AbstainReason),
}

impl MarketAbstain {
    pub fn code(&self) -> String {
        match self {
            Self::NotAMarketVersion => "not_a_market_version".into(),
            Self::Market(r) => r.code(),
        }
    }
}

pub fn market_run_eligibility_for<'a>(
    manifest: &'a StrategyManifest,
    symbol: &'a str,
    universe: &'a Universe,
    freshness: Freshness,
    session: SessionState,
    hours: HoursPolicy,
    events: &'a [NewsEvent],
) -> Result<Eligible<'a>, MarketAbstain> {
    if !manifest.runs_on(RunSource::Market) {
        return Err(MarketAbstain::NotAMarketVersion);
    }
    market_run_eligibility(&MarketRunInputs {
        symbol,
        universe,
        freshness,
        session,
        hours,
        feature_dependencies: &manifest.feature_dependencies,
        news_policy: manifest.news_verification(),
        events,
    })
    .map_err(MarketAbstain::Market)
}

/// Why an eligible market version does not enter now, after its features, warmup and signal
/// were evaluated on the run's own session bars (R3-5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MarketSignalAbstain {
    /// Fewer closed session bars than the manifest's `warmup_bars`.
    Warmup { have: u32, need: u32 },
    /// A feature the version depends on could not be computed from the data.
    FeatureUnavailable(String),
    /// The signal did not ask to enter long; its reason codes.
    NoSignal(Vec<String>),
    /// No market signal is implemented for this `implementation`: never traded.
    UnsupportedImplementation(String),
}

impl MarketSignalAbstain {
    pub fn code(&self) -> String {
        match self {
            Self::Warmup { .. } => "warmup".into(),
            Self::FeatureUnavailable(f) => format!("feature_unavailable:{f}"),
            Self::NoSignal(_) => "no_signal".into(),
            Self::UnsupportedImplementation(i) => format!("unsupported_implementation:{i}"),
        }
    }
}

pub(crate) fn usize_param(manifest: &StrategyManifest, name: &str) -> Option<usize> {
    manifest
        .parameters
        .get(name)
        .filter(|p| p.value.fract().is_zero())
        .and_then(|p| rust_decimal::prelude::ToPrimitive::to_usize(&p.value))
        .filter(|n| *n > 0)
}

pub(crate) fn dec_param(manifest: &StrategyManifest, name: &str) -> Option<rust_decimal::Decimal> {
    manifest.parameters.get(name).map(|p| p.value)
}

/// The entry signal of an eligible market version on the run's closed session `bars` (oldest
/// first) with the features computed from them (`features::compute_from_bars`). Order: warmup,
/// then every feature dependency present, then the version's own rule, which must say
/// `EnterLong`. Pure; a version without a market rule never enters.
///
/// Rules: `range_breakout` is a Donchian breakout over `range_lookback_bars` (close above the
/// previous bars' high); `trend_following` is time-series momentum over `slope_lookback_bars`
/// (z >= 1). `event_continuation` needs `event_surprise`, which no real source provides, so it
/// stops at its feature dependency.
///
/// The technical-analysis library (`strategies/market/*`, each parameter read from the manifest;
/// a missing or malformed parameter means the version is unsupported, never a default):
/// `ema_crossover` ([`trend::ma_crossover`]), `opening_range_breakout`
/// ([`trend::opening_range_breakout`]), `macd_adx_trend` ([`trend::macd_adx_trend`]),
/// `rsi_bollinger_reversion` ([`reversion::rsi_bollinger_reversion`]), `vwap_reversion`
/// ([`reversion::vwap_reversion`]), `zscore_reversion` ([`reversion::zscore_reversion`]) and
/// `squeeze_breakout` ([`regime::squeeze_release`]). ORB and VWAP read the slice from the
/// session open, which is what a Market run passes.
pub fn market_signal(
    manifest: &StrategyManifest,
    bars: &[market::Bar],
    features: &features::FeatureSet,
) -> Result<crate::signals::Signal, MarketSignalAbstain> {
    let have = u32::try_from(bars.len()).unwrap_or(u32::MAX);
    if have < manifest.warmup_bars || !features.warmup_ok {
        return Err(MarketSignalAbstain::Warmup {
            have,
            need: manifest.warmup_bars,
        });
    }
    for dependency in &manifest.feature_dependencies {
        if !features.values.iter().any(|v| &v.name == dependency) {
            return Err(MarketSignalAbstain::FeatureUnavailable(dependency.clone()));
        }
    }
    // Firm review #9: a volatility stop is entered only by a path that computed it from the bars.
    let atr = crate::manifest::ATR_STOP_FEATURE;
    if manifest.atr_stop().is_some() && !features.values.iter().any(|v| v.name == atr) {
        return Err(MarketSignalAbstain::FeatureUnavailable(atr.into()));
    }
    use crate::signals::{regime, reversion, trend, SignalSide};
    let unsupported =
        || MarketSignalAbstain::UnsupportedImplementation(manifest.implementation.clone());
    let n = |name: &str| usize_param(manifest, name).ok_or_else(unsupported);
    let d = |name: &str| dec_param(manifest, name).ok_or_else(unsupported);
    let signal = match manifest.implementation.as_str() {
        "range_breakout" => {
            let n = usize_param(manifest, "range_lookback_bars").ok_or_else(unsupported)?;
            trend::donchian_breakout(
                bars,
                &trend::DonchianParams {
                    entry_period: n,
                    exit_period: n,
                },
                false,
            )
        }
        "trend_following" => {
            let n = usize_param(manifest, "slope_lookback_bars").ok_or_else(unsupported)?;
            trend::time_series_momentum(
                bars,
                &trend::TsMomParams {
                    lookback: n,
                    min_z: rust_decimal::Decimal::ONE,
                },
                false,
            )
        }
        "ema_crossover" => trend::ma_crossover(
            bars,
            &trend::MaCrossoverParams {
                fast: n("fast_period")?,
                slow: n("slow_period")?,
            },
            false,
        ),
        "opening_range_breakout" => trend::opening_range_breakout(
            bars,
            &trend::OrbParams {
                range_bars: n("range_bars")?,
                min_rel_volume: d("min_relative_volume")?,
                rvol_period: n("relative_volume_period")?,
            },
            false,
        ),
        "macd_adx_trend" => trend::macd_adx_trend(
            bars,
            &trend::MacdAdxParams {
                fast: n("macd_fast")?,
                slow: n("macd_slow")?,
                signal: n("macd_signal")?,
                adx_period: n("adx_period")?,
                adx_min: d("adx_min")?,
            },
            false,
        ),
        "rsi_bollinger_reversion" => reversion::rsi_bollinger_reversion(
            bars,
            &reversion::RsiBollingerParams {
                rsi_period: n("rsi_period")?,
                rsi_oversold: d("rsi_oversold")?,
                rsi_overbought: d("rsi_overbought")?,
                bb_period: n("bollinger_period")?,
                bb_k: d("bollinger_k")?,
            },
            false,
        ),
        "vwap_reversion" => reversion::vwap_reversion(
            bars,
            &reversion::VwapReversionParams {
                entry_bp: d("entry_below_vwap_bp")?,
                exit_bp: d("exit_vs_vwap_bp")?,
                min_bars: n("min_bars")?,
            },
            false,
        ),
        "zscore_reversion" => reversion::zscore_reversion(
            bars,
            &reversion::ZScoreParams {
                period: n("zscore_period")?,
                entry_z: d("entry_z")?,
                exit_z: d("exit_z")?,
                half_life_bars: None,
            },
            false,
        ),
        "squeeze_breakout" => regime::squeeze_release(
            bars,
            &regime::SqueezeParams {
                bb_period: n("bollinger_period")?,
                bb_k: d("bollinger_k")?,
                kc_ema_period: n("keltner_ema_period")?,
                kc_atr_period: n("keltner_atr_period")?,
                kc_mult: d("keltner_mult")?,
                lookback: n("squeeze_lookback_bars")?,
            },
            false,
        ),
        // Finding-edge signals: each module reads its own parameters and context features.
        "intraday_momentum" => crate::signals::intraday_momentum::signal(manifest, bars, features)?,
        "news_reaction" => crate::signals::news_reaction::signal(manifest, bars, features)?,
        "daily_reversal" => crate::signals::daily_reversal::signal(manifest, bars, features)?,
        "relative_strength" => crate::signals::relative_strength::signal(manifest, bars, features)?,
        "gap_drift" => crate::signals::gap_drift::signal(manifest, bars, features)?,
        _ => return Err(unsupported()),
    };
    if signal.side == SignalSide::EnterLong {
        Ok(signal)
    } else {
        Err(MarketSignalAbstain::NoSignal(signal.reason_codes))
    }
}
