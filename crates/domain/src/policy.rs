//! MandatePolicy (OpenAPI components.schemas.MandatePolicy) and strategy labels.
use crate::money::Currency;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TradingWindow {
    pub start_et: String,
    pub end_et: String,
}

impl Default for TradingWindow {
    fn default() -> Self {
        Self {
            start_et: "09:35".into(),
            end_et: "15:45".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MandatePolicy {
    pub settlement_currency: Currency,
    pub fee_buffer: Decimal,
    pub max_active_positions: u32,
    pub allowed_symbols: Vec<String>,
    /// "native_stop" | "native_bracket"
    pub stop_type: String,
    /// "last_trade" | "bid"
    pub trigger_reference: String,
    pub protective_limit_offset: Decimal,
    pub trailing_distance: Decimal,
    pub max_gross_exposure: Decimal,
    pub max_issuer_concentration_pct: Decimal,
    pub overnight_exposure: bool,
    pub leverage_cap: Decimal,
    pub drawdown_limit: Decimal,
    pub consecutive_loss_cooldown: u32,
    pub max_spread_bp: Decimal,
    pub max_participation_pct: Decimal,
    pub max_slippage_bp: Decimal,
    pub max_quote_age_ms: u64,
    pub trading_window: TradingWindow,
    pub allowed_order_types: Vec<String>,
    pub max_orders_per_day: u32,
    pub per_call_model_cap: Decimal,
    pub per_run_model_cap: Decimal,
    pub authority_expires_at: Option<chrono::DateTime<chrono::Utc>>,
    /// "session"
    pub loss_reset: String,
}

impl Default for MandatePolicy {
    fn default() -> Self {
        let cents = |v: i64| Decimal::new(v, 2);
        let int = Decimal::from;
        let strings = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
        Self {
            settlement_currency: Currency::Usd,
            fee_buffer: cents(100),
            max_active_positions: 1,
            allowed_symbols: strings(&["KITE", "ORLN", "VLTA", "MRDN"]),
            stop_type: "native_stop".into(),
            trigger_reference: "last_trade".into(),
            protective_limit_offset: cents(0),
            trailing_distance: cents(0),
            max_gross_exposure: cents(205_000),
            max_issuer_concentration_pct: int(100),
            overnight_exposure: false,
            leverage_cap: int(1),
            drawdown_limit: cents(20_000),
            consecutive_loss_cooldown: 3,
            max_spread_bp: int(15),
            max_participation_pct: int(5),
            max_slippage_bp: int(20),
            max_quote_age_ms: 5000,
            trading_window: TradingWindow::default(),
            allowed_order_types: strings(&["limit", "stop", "market"]),
            max_orders_per_day: 10,
            per_call_model_cap: cents(40),
            per_run_model_cap: cents(100),
            authority_expires_at: None,
            loss_reset: "session".into(),
        }
    }
}

/// Strategy label -> the fixture version a new or edited mandate pins.
/// Ennead_8 (A §4.1, rulings §21): "Event continuation" is `@5` (Target 2). Existing mandates keep
/// `@3` until edited (`LEGACY_IDS`).
const STRATEGIES: [(&str, &str); 3] = [
    ("Event continuation", "event-continuation@5"),
    ("Range breakout", "range-breakout@2"),
    ("Trend following", "trend-following@4"),
];

/// Fixture versions that are no longer the current pin for their label but that existing
/// mandates may still pin, so `strategy_label_for_id` keeps working for them.
const LEGACY_IDS: [(&str, &str); 1] = [("event-continuation@3", "Event continuation")];

pub fn strategy_id_for_label(label: &str) -> Option<&'static str> {
    strategy_id_for_label_in(&STRATEGIES, label)
}

/// `strategy_id_for_label` against an explicit "current" table (so tests can model a future
/// version replacing `@5` as current).
pub fn strategy_id_for_label_in(
    current: &[(&'static str, &'static str)],
    label: &str,
) -> Option<&'static str> {
    current.iter().find(|(l, _)| *l == label).map(|(_, id)| *id)
}

/// The current label -> id table (the argument `strategy_id_for_label_in` takes by default).
pub fn current_strategies() -> &'static [(&'static str, &'static str)] {
    &STRATEGIES
}

/// Label of ANY known fixture version id: current, legacy, or any fixture version ever paired in
/// `MARKET_SIBLING`, so retiring a version from `STRATEGIES` never makes its label unresolvable.
/// Market-only ids stay `None` here (see `display_label_for_id`).
pub fn strategy_label_for_id(id: &str) -> Option<&'static str> {
    STRATEGIES
        .iter()
        .map(|(l, i)| (*i, *l))
        .chain(LEGACY_IDS.iter().copied())
        .find(|(i, _)| *i == id)
        .map(|(_, l)| l)
        .or_else(|| {
            // Every fixture version ever shipped is in MARKET_SIBLING; resolve it through the
            // label whose id family matches.
            let (name, _) = split_version(id)?;
            MARKET_SIBLING.iter().find(|(f, _)| *f == id).and_then(|_| {
                STRATEGIES
                    .iter()
                    .chain(MARKET_STRATEGIES.iter())
                    .chain(LEGACY_IDS.iter())
                    .map(|(l, i)| (*l, *i))
                    .find(|(_, i)| split_version(i).map(|(n, _)| n) == Some(name))
                    .map(|(l, _)| l)
            })
        })
}

/// The `'static` form of a known fixture version id (so a mandate can keep its pin).
pub fn known_fixture_id(id: &str) -> Option<&'static str> {
    MARKET_SIBLING
        .iter()
        .find(|(f, _)| *f == id)
        .map(|(f, _)| *f)
}

/// True only for fixture versions whose stored mandate digests predate `strategy_id` in the
/// digested fields (the seeded `event-continuation@3`). Every other version's digest includes it.
pub fn is_legacy_digest_id(id: &str) -> bool {
    id == "event-continuation@3"
}

/// The market-data version a strategy label selects for a new Market mandate
/// (`strategies/market/*/manifest.json`).
/// Ennead_8: "Event continuation" selects `@6`; `@4` stays reachable as `@3`'s fixed sibling.
const MARKET_STRATEGIES: [(&str, &str); 3] = [
    ("Event continuation", "event-continuation@6"),
    ("Range breakout", "range-breakout@3"),
    ("Trend following", "trend-following@5"),
];

/// The market version a strategy label selects for a Market run.
pub fn market_strategy_id_for_label(label: &str) -> Option<&'static str> {
    MARKET_STRATEGIES
        .iter()
        .find(|(l, _)| *l == label)
        .map(|(_, id)| *id)
}

/// Fixed pairing of each fixture version with its market sibling: (fixture id, market id).
/// A pinned fixture version always keeps the same market version, so changing the current
/// version of a label never moves an existing mandate's Market runs (live ones included).
const MARKET_SIBLING: [(&str, &str); 4] = [
    ("event-continuation@3", "event-continuation@4"),
    ("event-continuation@5", "event-continuation@6"),
    ("range-breakout@2", "range-breakout@3"),
    ("trend-following@4", "trend-following@5"),
];

/// The versions a mandate that pins `pinned` allows on a Market run: every pinned id, plus the
/// fixed market sibling of each pinned fixture version (`MARKET_SIBLING`). Market ids and unknown
/// ids pass through unchanged. Fixture runs use `pinned` as is.
pub fn market_strategies_for(pinned: &[String]) -> Vec<String> {
    let mut out = pinned.to_vec();
    for id in pinned {
        if let Some((_, market)) = MARKET_SIBLING.iter().find(|(f, _)| f == id) {
            if !out.iter().any(|o| o == market) {
                out.push((*market).to_string());
            }
        }
    }
    out
}

/// True for a market-only version id (the market side of `MARKET_SIBLING` or a current
/// `MARKET_STRATEGIES` entry).
fn is_market_id(id: &str) -> bool {
    MARKET_SIBLING.iter().any(|(_, m)| *m == id) || MARKET_STRATEGIES.iter().any(|(_, m)| *m == id)
}

/// The display label of any known version id, market ids included: a fixture id through
/// `strategy_label_for_id`, a market id through the reverse of `MARKET_SIBLING` (so
/// `event-continuation@4` reads "Event continuation"). `strategy_label_for_id` itself stays
/// fixture-only, so receipts keep printing the raw market version id.
pub fn display_label_for_id(id: &str) -> Option<&'static str> {
    strategy_label_for_id(id).or_else(|| {
        MARKET_SIBLING
            .iter()
            .find(|(_, m)| *m == id)
            .and_then(|(f, _)| strategy_label_for_id(f))
    })
}

/// `"event-continuation@5"` -> `("event-continuation", 5)`.
fn split_version(id: &str) -> Option<(&str, u32)> {
    let (name, v) = id.rsplit_once('@')?;
    Some((name, v.parse().ok()?))
}

/// **Fixture runs only; never Market, never live.** The versions a mandate that pins `pinned`
/// may run on a fixture whose session names `fixture_versions` (its `pairs.rows` strategy
/// versions): every pinned id, plus any **older** fixture version of the same strategy that the
/// fixture contains. Never a newer one, and never a market id. So a `@5` mandate can run
/// `earnings-session` (which names `@3`), while a `@3` mandate cannot run a fixture that names
/// only `@5`. Market runs use `market_strategies_for`; live gates use the pinned ids as is.
pub fn fixture_strategies_for<I, S>(pinned: &[String], fixture_versions: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut out = pinned.to_vec();
    let available: Vec<String> = fixture_versions
        .into_iter()
        .map(|s| s.as_ref().to_string())
        .collect();
    for id in pinned {
        if is_market_id(id) {
            continue;
        }
        let Some((name, version)) = split_version(id) else {
            continue;
        };
        for candidate in &available {
            if is_market_id(candidate) || out.contains(candidate) {
                continue;
            }
            if let Some((n, v)) = split_version(candidate) {
                if n == name && v < version {
                    out.push(candidate.clone());
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod market_strategy_tests {
    use super::*;

    #[test]
    fn a_pinned_version_selects_its_paired_market_version_on_market_runs_only() {
        let pinned = vec!["event-continuation@3".to_string()];
        assert_eq!(
            market_strategies_for(&pinned),
            vec!["event-continuation@3", "event-continuation@4"]
        );
        assert_eq!(
            market_strategies_for(&["event-continuation@5".to_string()]),
            vec!["event-continuation@5", "event-continuation@6"]
        );
        assert_eq!(
            market_strategies_for(&["trend-following@5".to_string()]),
            vec!["trend-following@5"]
        );
        assert_eq!(
            market_strategies_for(&["unknown@1".to_string()]),
            vec!["unknown@1"]
        );
        assert_eq!(
            market_strategy_id_for_label("Range breakout"),
            Some("range-breakout@3")
        );
        assert_eq!(market_strategy_id_for_label("range breakout"), None);
    }
}
