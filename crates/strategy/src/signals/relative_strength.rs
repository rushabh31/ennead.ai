//! relative-strength@1 (finding-edge 5.3, slice SW1): the top names of a fixed peer group by 63-day return, weekly check. Calibration only until D-S part 2.
//!
//! The peer group is [`PEER_GROUP`], the eleven Select Sector SPDR funds, fixed in code and named in
//! the manifest notes (so the manifest digest covers it). Cross-sectional momentum (Jegadeesh and
//! Titman 1993; Moskowitz and Grinblatt 1999 for industries). The rank is computed by the daily
//! engine with [`peer_rank`] and handed to the signal as the `peer_rank` feature (1 = best); a
//! Market run cannot compute it (`peer_rank` is not a Market-run feature), so the version abstains
//! there with `feature_unavailable:peer_rank`. Parameters are read from the manifest; a missing or
//! malformed one is unsupported, never a default.
use crate::market_run::{usize_param, MarketSignalAbstain};
use crate::signals::daily_reversal::daily_bars;
use crate::signals::{Signal, SignalSide};
use crate::StrategyManifest;
use chrono::{Datelike, NaiveDate};
use rust_decimal::Decimal;

/// The fixed peer group (Select Sector SPDR funds). Leveraged and inverse funds are never in it.
pub const PEER_GROUP: [&str; 11] = [
    "XLB", "XLC", "XLE", "XLF", "XLI", "XLK", "XLP", "XLRE", "XLU", "XLV", "XLY",
];

/// The feature the daily engine supplies.
pub const PEER_RANK: &str = "peer_rank";

/// The rank of `symbol` (1 = best, ties share the better rank) by its return over the last
/// `lookback` sessions ending on `date`, among every [`PEER_GROUP`] member. `peers` holds each
/// member's daily bars, oldest first, with `start.date_naive()` the session date. `None` when
/// `symbol` is not in the group or any member lacks a bar on `date` or `lookback` sessions before
/// it: a fixed group is ranked whole or not at all.
pub fn peer_rank(
    symbol: &str,
    peers: &[(&str, &[market::Bar])],
    date: NaiveDate,
    lookback: usize,
) -> Option<u32> {
    if !PEER_GROUP.contains(&symbol) || lookback == 0 {
        return None;
    }
    let mut returns = Vec::with_capacity(PEER_GROUP.len());
    for member in PEER_GROUP {
        let bars = peers.iter().find(|(s, _)| *s == member)?.1;
        let i = bars.iter().position(|b| b.start.date_naive() == date)?;
        let base = bars.get(i.checked_sub(lookback)?)?.close;
        let r = bars[i].close.checked_div(base)?;
        returns.push((member, r));
    }
    let own = returns.iter().find(|(s, _)| *s == symbol)?.1;
    let better = returns.iter().filter(|(_, r)| *r > own).count();
    u32::try_from(better + 1).ok()
}

/// The feature value for the daily engine: [`peer_rank`] with the manifest's
/// `lookback_sessions`. `None` when the parameter is missing or the rank cannot be computed.
pub fn peer_rank_feature(
    manifest: &StrategyManifest,
    symbol: &str,
    peers: &[(&str, &[market::Bar])],
    date: NaiveDate,
) -> Option<Decimal> {
    let lookback = usize_param(manifest, "lookback_sessions")?;
    peer_rank(symbol, peers, date, lookback).map(Decimal::from)
}

/// The entry signal on closed daily bars and the `peer_rank` feature. Order: parameters
/// (`lookback_sessions`, `top_n`), the `peer_rank` feature, then `not_daily_bars`,
/// `not_rebalance_day` (the last bar is not the first session of its ISO week), `rank_below_top`
/// (rank > `top_n`); enter reason `relative_strength`.
pub fn signal(
    manifest: &StrategyManifest,
    bars: &[market::Bar],
    features: &features::FeatureSet,
) -> Result<Signal, MarketSignalAbstain> {
    let unsupported =
        || MarketSignalAbstain::UnsupportedImplementation(manifest.implementation.clone());
    usize_param(manifest, "lookback_sessions").ok_or_else(unsupported)?;
    let top_n = usize_param(manifest, "top_n").ok_or_else(unsupported)?;
    let rank = features
        .values
        .iter()
        .find(|v| v.name == PEER_RANK)
        .map(|v| v.value)
        .ok_or_else(|| MarketSignalAbstain::FeatureUnavailable(PEER_RANK.into()))?;
    if !daily_bars(bars) {
        return Ok(Signal::hold("not_daily_bars"));
    }
    let week = |b: &market::Bar| b.start.date_naive().iso_week();
    let first_of_week = match bars {
        [.., prev, last] => week(prev) != week(last),
        [_] => true,
        [] => false,
    };
    if !first_of_week {
        return Ok(Signal::hold("not_rebalance_day"));
    }
    if rank > Decimal::from(top_n) {
        return Ok(Signal::hold("rank_below_top"));
    }
    Ok(Signal::new(
        SignalSide::EnterLong,
        Decimal::ONE,
        vec!["relative_strength".into()],
    ))
}
