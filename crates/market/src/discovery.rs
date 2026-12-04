//! Real desk 5.3: the daily discovery filter and rank. Pure: no IO, no clock, no floats.
//! Frozen by P0 (types and signatures); bodies are package A's (TDD with
//! `contracts/test-vectors/discovery.json`).
//!
//! Ids are `String` (uuid text): this crate has no uuid dependency.
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

/// Large liquid US stocks and ETFs, chosen by size, not by recent return. Changing it is a code
/// change. Every entry satisfies `crate::universe::is_venue_symbol`.
///
/// Rule (finding-edge 6, owner Q7): the broad index and bond funds, the 11 sector funds, and the
/// S&P 100 members with one share class each (GOOGL, not GOOG), cut to `MAX_UNIVERSE` by leaving
/// out the 17 smallest members by approximate market cap (SNDK, GM, FDX, USB, BNY, EMR, UPS, MDLZ,
/// CVS, MMM, SBUX, DELL, MO, GD, DUK, SO, LMT). Membership: Wikipedia's S&P 100 components table,
/// read 2026-12-03; the size order is approximate and was not checked against market data.
pub const BASE_UNIVERSE: &[&str] = &[
    // Broad index and bond funds.
    "SPY", "QQQ", "IWM", "DIA", "TLT", "GLD", // The 11 sector funds.
    "XLB", "XLC", "XLE", "XLF", "XLI", "XLK", "XLP", "XLRE", "XLU", "XLV", "XLY",
    // S&P 100 members (83).
    "AAPL", "ABBV", "ABT", "ACN", "ADBE", "AMAT", "AMD", "AMGN", "AMT", "AMZN", "ANET", "AVGO",
    "AXP", "BA", "BAC", "BKNG", "BLK", "BMY", "BRK.B", "C", "CAT", "CMCSA", "COF", "COP", "COST",
    "CRM", "CSCO", "CVX", "DE", "DHR", "DIS", "GE", "GEV", "GILD", "GOOGL", "GS", "HD", "IBM",
    "INTC", "INTU", "ISRG", "JNJ", "JPM", "KO", "LIN", "LLY", "LOW", "LRCX", "MA", "MCD", "MDT",
    "META", "MRK", "MS", "MSFT", "MU", "NEE", "NFLX", "NOW", "NVDA", "ORCL", "PANW", "PEP", "PFE",
    "PG", "PLTR", "PM", "QCOM", "RTX", "SCHW", "T", "TMO", "TMUS", "TSLA", "TXN", "UBER", "UNH",
    "UNP", "V", "VZ", "WFC", "WMT", "XOM",
];

/// The owner's rules for one connection's daily scan. Stored as `desk.discovery_policy.policy`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoveryPolicy {
    pub enabled: bool,
    pub min_price: Decimal,
    /// Previous session, on the connection's feed (IEX scale by default).
    pub min_dollar_volume: Decimal,
    pub max_spread_bp: Decimal,
    pub max_watch: u32,
    pub max_new_per_day: u32,
    pub use_screener: bool,
    pub pins: Vec<String>,
    pub excludes: Vec<String>,
}

/// Hard ceiling of `max_watch`.
pub const MAX_WATCH_CEILING: u32 = 50;

impl Default for DiscoveryPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            min_price: Decimal::new(500, 2),
            // shortcut: unchecked against stored bars (desk_dev held none on 2026-12-02); revisit
            // after the first real IEX scan.
            min_dollar_volume: Decimal::new(200_000_000, 2),
            max_spread_bp: Decimal::from(10),
            max_watch: 20,
            max_new_per_day: 5,
            use_screener: true,
            pins: Vec::new(),
            excludes: Vec::new(),
        }
    }
}

/// Where a symbol came from. Order is the serialised order of `origins`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Base,
    Screener,
    Pin,
    Agent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolFacts {
    pub symbol: String,
    pub name: Option<String>,
    pub origins: BTreeSet<Origin>,
    /// None = unknown (fails closed).
    pub tradable: Option<bool>,
    pub listed: Option<bool>,
    pub last_price: Option<Decimal>,
    pub prev_dollar_volume: Option<Decimal>,
    pub spread_bp: Option<Decimal>,
    /// The newest measured intraday re-check of the previous session (paper only; spec
    /// 2026-12-04-intraday-spread-recheck-design). At most `max_spread_bp`, it lifts `SpreadWide` and
    /// ranks first among new symbols; `spread_bp` stays the multi-session number.
    #[serde(default)]
    pub recheck_spread_bp: Option<Decimal>,
    /// Enough `calibration_bar` rows already stored.
    pub has_history: bool,
}

/// Skip reasons, checked in this order; the first that fails is the reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Skip {
    ExcludedByOwner,
    NotTradable,
    NoData,
    PriceBelowMin,
    Illiquid,
    SpreadWide,
    OverCap,
    NewSymbolCap,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selected {
    pub watch: Vec<SymbolFacts>,
    pub skipped: Vec<(SymbolFacts, Skip)>,
}

/// Filter `facts` by `policy` (design 5.3 rules). Deterministic.
pub fn select(policy: &DiscoveryPolicy, facts: Vec<SymbolFacts>) -> Selected {
    let mut groups: BTreeMap<String, Vec<SymbolFacts>> = BTreeMap::new();
    for f in facts {
        groups.entry(f.symbol.clone()).or_default().push(f);
    }
    let is_pin =
        |f: &SymbolFacts| f.origins.contains(&Origin::Pin) || policy.pins.contains(&f.symbol);
    let mut survivors = Vec::new();
    let mut skipped = Vec::new();
    for group in groups.into_values() {
        let f = merge(group);
        match first_failure(policy, &f) {
            Some(skip) => skipped.push((f, skip)),
            None => survivors.push(f),
        }
    }
    // Pins first in symbol order, then re-checked (option A: they take the new-symbol slots
    // first), then dollar volume descending, then symbol.
    survivors.sort_by_key(|f| {
        let pin = is_pin(f);
        let rechecked = !pin && rechecked(policy, f);
        let dv = if pin {
            Decimal::ZERO
        } else {
            -f.prev_dollar_volume.unwrap_or_default()
        };
        (!pin, !rechecked, dv, f.symbol.clone())
    });
    let max_watch = policy.max_watch.min(MAX_WATCH_CEILING) as usize;
    let mut watch = Vec::new();
    let mut new_count = 0u32;
    for f in survivors {
        if watch.len() >= max_watch {
            skipped.push((f, Skip::OverCap));
        } else if !f.has_history && new_count >= policy.max_new_per_day {
            // A later symbol with history may still take the slot; this one waits for a later day.
            skipped.push((f, Skip::NewSymbolCap));
        } else {
            new_count += u32::from(!f.has_history);
            watch.push(f);
        }
    }
    skipped.sort_by(|a, b| a.0.symbol.cmp(&b.0.symbol));
    Selected { watch, skipped }
}

/// A passing intraday spread re-check (at most `max_spread_bp`).
fn rechecked(policy: &DiscoveryPolicy, f: &SymbolFacts) -> bool {
    f.recheck_spread_bp
        .is_some_and(|r| r <= policy.max_spread_bp)
}

/// The first failing check in enum order, or None when the symbol passes the filter.
fn first_failure(policy: &DiscoveryPolicy, f: &SymbolFacts) -> Option<Skip> {
    if policy.excludes.contains(&f.symbol) {
        return Some(Skip::ExcludedByOwner);
    }
    if f.tradable == Some(false) || f.listed == Some(false) {
        return Some(Skip::NotTradable);
    }
    let (Some(_), Some(_), Some(price), Some(dv), Some(spread)) = (
        f.tradable,
        f.listed,
        f.last_price,
        f.prev_dollar_volume,
        f.spread_bp,
    ) else {
        return Some(Skip::NoData);
    };
    if price < policy.min_price {
        Some(Skip::PriceBelowMin)
    } else if dv < policy.min_dollar_volume {
        Some(Skip::Illiquid)
    } else if spread > policy.max_spread_bp && !rechecked(policy, f) {
        Some(Skip::SpreadWide)
    } else {
        None
    }
}

/// One symbol seen from several sources: origins are united; a fact is kept only when every
/// source that knows it agrees (disagreement is unknown, which fails closed); history needs all.
fn merge(group: Vec<SymbolFacts>) -> SymbolFacts {
    fn agree<T: PartialEq>(vals: impl Iterator<Item = Option<T>>) -> Option<T> {
        let mut out: Option<T> = None;
        for v in vals.flatten() {
            match &out {
                None => out = Some(v),
                Some(o) if *o == v => {}
                Some(_) => return None,
            }
        }
        out
    }
    let g = &group;
    SymbolFacts {
        symbol: g[0].symbol.clone(),
        name: agree(g.iter().map(|f| f.name.clone())),
        origins: g.iter().flat_map(|f| f.origins.iter().copied()).collect(),
        tradable: agree(g.iter().map(|f| f.tradable)),
        listed: agree(g.iter().map(|f| f.listed)),
        last_price: agree(g.iter().map(|f| f.last_price)),
        prev_dollar_volume: agree(g.iter().map(|f| f.prev_dollar_volume)),
        spread_bp: agree(g.iter().map(|f| f.spread_bp)),
        recheck_spread_bp: agree(g.iter().map(|f| f.recheck_spread_bp)),
        has_history: g.iter().all(|f| f.has_history),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairResult {
    pub symbol: String,
    pub strategy_version_id: String,
    /// uuid text.
    pub calibration_id: String,
    pub model_support: bool,
    pub support_reasons: Vec<String>,
    pub score_bp: Option<Decimal>,
    pub ev_net: Option<Decimal>,
    pub es95: Option<Decimal>,
    pub lower_bound: Option<Decimal>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateState {
    Eligible,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ranked {
    pub symbol: String,
    pub rank: u32,
    pub state: CandidateState,
    pub reason_code: Option<String>,
    pub best: Option<PairResult>,
}

/// Rank the watchlist by its best supported pair (design 5.3 rules). Deterministic.
pub fn rank(watch: &[SymbolFacts], pairs: &[PairResult]) -> Vec<Ranked> {
    // Highest score wins; ties go to the lower strategy version id (then calibration id).
    let better = |a: &&PairResult, b: &&PairResult| -> Ordering {
        a.score_bp
            .cmp(&b.score_bp)
            .then_with(|| b.strategy_version_id.cmp(&a.strategy_version_id))
            .then_with(|| b.calibration_id.cmp(&a.calibration_id))
    };
    let symbols: BTreeSet<&str> = watch.iter().map(|f| f.symbol.as_str()).collect();
    let mut eligible = Vec::new();
    let mut rest = Vec::new();
    for symbol in symbols {
        let mine = || pairs.iter().filter(move |p| p.symbol == symbol);
        // Fail closed: support without a positive score is not an edge.
        let has_edge =
            |p: &&PairResult| p.model_support && p.score_bp.is_some_and(|s| s > Decimal::ZERO);
        if let Some(best) = mine().filter(has_edge).max_by(better) {
            eligible.push((symbol, None, Some(best.clone())));
        } else if let Some(best) = mine().filter(|p| p.model_support).max_by(better) {
            // Supported but no positive score: its own code, not the support reasons.
            rest.push((
                symbol,
                Some("NO_POSITIVE_SCORE".to_owned()),
                Some(best.clone()),
            ));
        } else if let Some(best) = mine().max_by(better) {
            let reason = best
                .support_reasons
                .first()
                .map_or("NO_MODEL_SUPPORT", String::as_str);
            rest.push((symbol, Some(reason.to_owned()), Some(best.clone())));
        } else {
            rest.push((symbol, Some("NOT_CALIBRATED".to_owned()), None));
        }
    }
    let score = |b: &Option<PairResult>| b.as_ref().and_then(|p| p.score_bp);
    eligible.sort_by(|a, b| score(&b.2).cmp(&score(&a.2)).then_with(|| a.0.cmp(b.0)));
    let eligible_count = eligible.len();
    eligible
        .into_iter()
        .chain(rest)
        .enumerate()
        .map(|(i, (symbol, reason_code, best))| Ranked {
            symbol: symbol.to_owned(),
            rank: u32::try_from(i + 1).unwrap_or(u32::MAX),
            state: if i < eligible_count {
                CandidateState::Eligible
            } else {
                CandidateState::Skipped
            },
            reason_code,
            best,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_universe_is_venue_symbols_without_duplicates() {
        let set: BTreeSet<_> = BASE_UNIVERSE.iter().collect();
        assert_eq!(set.len(), BASE_UNIVERSE.len());
        assert!(BASE_UNIVERSE.len() <= crate::universe::MAX_UNIVERSE);
        for s in BASE_UNIVERSE {
            assert!(crate::universe::is_venue_symbol(s), "{s}");
        }
    }

    #[test]
    fn default_policy_round_trips() {
        let p = DiscoveryPolicy::default();
        let json = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<DiscoveryPolicy>(&json).unwrap(), p);
        assert!(p.max_watch <= MAX_WATCH_CEILING);
    }
}
