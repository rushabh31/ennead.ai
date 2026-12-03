//! Statistics (design 4.6, 11.4). Package B owns this file.
//!
//! Every value is `Decimal`; there is no clock and no IO. Series are `(session, net_per_reserved)`
//! pairs in entry-time order; sessions are the unit of independence.
use crate::types::{CostModel, MethodParams, NewsStamp, SessionBars};
use chrono::NaiveDate;
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, MathematicalOps};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub struct Split {
    pub selection: Vec<NaiveDate>,
    pub evaluation: Vec<NaiveDate>,
}

/// The last `selection_sessions + evaluation_sessions` dates of `sessions` (ascending), the first
/// part being A (selection), the rest B (evaluation). `None` when there are fewer dates than that,
/// or the dates are not strictly ascending.
pub fn split(sessions: &[NaiveDate], p: &MethodParams) -> Option<Split> {
    let sel = p.selection_sessions as usize;
    let ev = p.evaluation_sessions as usize;
    if sel == 0 || ev == 0 || sessions.len() < sel + ev {
        return None;
    }
    if sessions.windows(2).any(|w| w[0] >= w[1]) {
        return None;
    }
    let window = &sessions[sessions.len() - (sel + ev)..];
    Some(Split {
        selection: window[..sel].to_vec(),
        evaluation: window[sel..].to_vec(),
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClusterMean {
    pub mean: Decimal,
    pub se: Decimal,
    pub trades: u32,
    pub sessions: u32,
}

/// Mean and session-clustered standard error (4.6): `se = sqrt(G/(G-1) * sum(r_g^2)) / N` with
/// `r_g = S_g - mean * n_g`. `None` for fewer than two sessions with a trade or on overflow.
pub fn cluster_mean(x: &[(NaiveDate, Decimal)]) -> Option<ClusterMean> {
    let mut groups: BTreeMap<NaiveDate, (Decimal, u32)> = BTreeMap::new();
    for (d, v) in x {
        let e = groups.entry(*d).or_insert((Decimal::ZERO, 0));
        e.0 = e.0.checked_add(*v)?;
        e.1 += 1;
    }
    let g = groups.len();
    if g < 2 {
        return None;
    }
    let n = u32::try_from(x.len()).ok()?;
    let nd = Decimal::from(n);
    let total = groups
        .values()
        .try_fold(Decimal::ZERO, |a, (s, _)| a.checked_add(*s))?;
    let mean = total.checked_div(nd)?;
    let mut ss = Decimal::ZERO;
    for (s, c) in groups.values() {
        let r = s.checked_sub(mean.checked_mul(Decimal::from(*c))?)?;
        ss = ss.checked_add(r.checked_mul(r)?)?;
    }
    let gd = Decimal::from(g as u64);
    let corr = gd.checked_div(gd - Decimal::ONE)?;
    let se = corr.checked_mul(ss)?.sqrt()?.checked_div(nd)?;
    Some(ClusterMean {
        mean,
        se,
        trades: n,
        sessions: g as u32,
    })
}

/// `z = norm_inv(1 - alpha/m)`: the Bonferroni-adjusted one-sided critical value. `None` for
/// `family_size == 0` or `alpha` outside (0, 1).
pub fn bonferroni_z(alpha: Decimal, family_size: u32) -> Option<Decimal> {
    if family_size == 0 || alpha <= Decimal::ZERO || alpha >= Decimal::ONE {
        return None;
    }
    let p = Decimal::ONE.checked_sub(alpha.checked_div(Decimal::from(family_size))?)?;
    features::stats::performance::norm_inv(p)
}

/// A uniform index in `0..n` from the generator (modulo bias is below 2^-40 for any realistic `n`).
fn draw(rng: &mut sim::SplitMix64, n: usize) -> usize {
    (rng.next_u64() % n as u64) as usize
}

/// Session-block bootstrap lower confidence bound (4.6): resample whole sessions with replacement,
/// statistic `sum(S*) / sum(n*)`, return the `k = floor(alpha * resamples)`-th smallest (k >= 1).
/// `None` for fewer than two sessions, `resamples == 0` or `alpha` outside (0, 1).
pub fn bootstrap_lcb(
    x: &[(NaiveDate, Decimal)],
    alpha: Decimal,
    resamples: u32,
    seed: u64,
) -> Option<Decimal> {
    if resamples == 0 || alpha <= Decimal::ZERO || alpha >= Decimal::ONE {
        return None;
    }
    let mut groups: BTreeMap<NaiveDate, (Decimal, u32)> = BTreeMap::new();
    for (d, v) in x {
        let e = groups.entry(*d).or_insert((Decimal::ZERO, 0));
        e.0 = e.0.checked_add(*v)?;
        e.1 += 1;
    }
    let blocks: Vec<(Decimal, u32)> = groups.into_values().collect();
    let g = blocks.len();
    if g < 2 {
        return None;
    }
    let mut rng = sim::SplitMix64::new(seed);
    let mut stats: Vec<Decimal> = Vec::with_capacity(resamples as usize);
    while stats.len() < resamples as usize {
        let mut sum = Decimal::ZERO;
        let mut cnt: u64 = 0;
        for _ in 0..g {
            let (s, c) = blocks[draw(&mut rng, g)];
            sum = sum.checked_add(s)?;
            cnt += u64::from(c);
        }
        if cnt == 0 {
            continue; // a resample with no trades is redrawn
        }
        stats.push(sum.checked_div(Decimal::from(cnt))?);
    }
    stats.sort();
    let k = (alpha.checked_mul(Decimal::from(resamples))?)
        .floor()
        .to_usize()?
        .clamp(1, stats.len());
    Some(stats[k - 1])
}

/// `R * (|stop offset_bp| + 2 * half_spread_bp + stop_slippage_bp) / 10000 + 2 * fee_per_execution`
/// (4.6). `None` when the manifest has no `relative_exit`.
pub fn stop_floor(
    manifest: &strategy::StrategyManifest,
    cost: &CostModel,
    p: &MethodParams,
) -> Option<Decimal> {
    let rel = manifest.relative_exit.as_ref()?;
    let bp = rel
        .protective_stop
        .offset_bp
        .abs()
        .checked_add(Decimal::TWO.checked_mul(cost.half_spread_bp)?)?
        .checked_add(cost.stop_slippage_bp)?;
    p.reserved_capital
        .checked_mul(bp)?
        .checked_div(Decimal::from(10_000))?
        .checked_add(Decimal::TWO.checked_mul(cost.fee_per_execution)?)
}

/// `u64` from the first 8 bytes (big-endian) of `sha256("{seed}|{symbol}|{strategy_version_id}")`.
pub fn pair_seed(seed: u64, symbol: &str, strategy_version_id: &str) -> u64 {
    let hex =
        domain::digest::sha256_hex(format!("{seed}|{symbol}|{strategy_version_id}").as_bytes());
    u64::from_str_radix(&hex[..16], 16).expect("sha256 hex is hexadecimal")
}

/// `sha256:<hex>` of the canonical JSON of the feed, the sessions' bars, the news stamps
/// (`[usable_at, venue_id, cluster_size]` each) and the prior closes: the stored data identity
/// (finding-edge 4.1).
pub fn data_digest(
    feed: &str,
    sessions: &[SessionBars],
    news: &[NewsStamp],
    prev_closes: &BTreeMap<NaiveDate, Decimal>,
) -> String {
    let news: Vec<_> = news
        .iter()
        .map(|n| serde_json::json!([n.usable_at, n.venue_id, n.cluster_size]))
        .collect();
    domain::digest::canonical_digest(&serde_json::json!({
        "feed": feed, "sessions": sessions, "news": news, "prev_closes": prev_closes,
    }))
}
