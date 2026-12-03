//! Per-session context features (finding-edge design 4.3): the prior close, the opening return and
//! the news features. Pure: time comes from `window_end`, news from explicit stamps.
//! A value that cannot be computed is left out, so a strategy that depends on it abstains with
//! `feature_unavailable:<name>`.
use crate::{FeatureSet, FeatureValue};
use chrono::{DateTime, DurationRound, Utc};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

/// Names `add_context` may append (also listed in `market::policy::MARKET_RUN_FEATURES`).
pub const CONTEXT_FEATURES: [&str; 6] = [
    "prev_close",
    "open_return_bp",
    "news_age_min",
    "news_cluster_size",
    "news_reaction_bp",
    "relative_volume",
];

/// Default seconds from `published_at` until a story is usable (finding-edge 4.1: poll interval plus
/// vendor delay, a first guess; never below 120). Digested through
/// `calibration::MethodParams::news_usable_delay_secs`.
pub const NEWS_USABLE_DELAY_SECS: u32 = 120;

/// When a story published at `published_at` becomes usable: plus `delay_secs`, rounded up to the
/// next whole minute (a bar close). `received_at` never enters, so a backfilled row replays like a
/// live one.
pub fn usable_at(published_at: DateTime<Utc>, delay_secs: u32) -> DateTime<Utc> {
    let t = published_at + chrono::Duration::seconds(i64::from(delay_secs));
    let floor = t.duration_trunc(chrono::Duration::minutes(1)).unwrap_or(t);
    if floor < t {
        floor + chrono::Duration::minutes(1)
    } else {
        floor
    }
}

/// One clustered news story about a symbol: usable from `usable_at` (published + delay, rounded up
/// to the next bar close; never `received_at`, so backfilled rows replay). Home of the type:
/// `calibration::types` re-exports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewsStamp {
    pub usable_at: DateTime<Utc>,
    pub venue_id: String,
    pub cluster_size: u32,
}

/// What a session knows besides its own bars.
#[derive(Debug, Clone, Copy)]
pub struct DayContext<'a> {
    /// The close of the prior regular session; never a close of the same session.
    pub prev_close: Option<Decimal>,
    /// Stamps of the symbol, ascending `usable_at`.
    pub news: &'a [NewsStamp],
}

/// Appends `prev_close`, `open_return_bp`, `news_age_min`, `news_cluster_size`, `news_reaction_bp`,
/// `relative_volume` to a set built by `compute_from_bars`. A value that cannot be computed is left
/// out, so the signal abstains with `feature_unavailable:<name>`.
///
/// Rules and golden values: `contracts/test-vectors/context-features.json`. Only bars closed by
/// `window_end` count; `bar` is the minute index from the session open. Alpaca news history (the
/// source of backfilled stamps) was never exercised against the real service.
pub fn add_context(
    set: &mut FeatureSet,
    bars: &[market::Bar],
    ctx: &DayContext<'_>,
    window_end: DateTime<Utc>,
) {
    let minute = chrono::Duration::minutes(1);
    let mut closed: Vec<&market::Bar> = bars
        .iter()
        .filter(|b| b.start + minute <= window_end)
        .collect();
    closed.sort_by_key(|b| b.bar);
    let instrument = set.instrument_id.clone();
    let mut push = |name: &str, value: Decimal, unit: &str, dp: Option<u32>| {
        set.values.push(FeatureValue {
            computation_id: format!("features:{instrument}:{name}"),
            name: name.to_string(),
            value: dp.map_or(value, |dp| {
                value.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven)
            }),
            unit: unit.to_string(),
        });
    };
    let bp = |price: Decimal, reference: Decimal| {
        price
            .checked_div(reference)
            .map(|r| (r - Decimal::ONE) * Decimal::from(10_000))
    };

    if let Some(prev) = ctx.prev_close {
        push("prev_close", prev, "USD", None);
        // The 10:00 New York price: the last close at or before bar 29, once bar 29 has passed.
        if closed.last().is_some_and(|b| b.bar >= 29) {
            if let Some(r) = closed
                .iter()
                .rev()
                .find(|b| b.bar <= 29)
                .and_then(|b| bp(b.close, prev))
            {
                push("open_return_bp", r, "bp", Some(2));
            }
        }
    }

    // Newest usable story; tie: larger cluster, then smallest venue id.
    let story = ctx
        .news
        .iter()
        .filter(|s| s.usable_at <= window_end)
        .max_by(|a, b| {
            (a.usable_at, a.cluster_size)
                .cmp(&(b.usable_at, b.cluster_size))
                .then_with(|| b.venue_id.cmp(&a.venue_id))
        });
    let Some(story) = story else { return };
    let age = (window_end - story.usable_at).num_minutes();
    if age > 30 {
        return;
    }
    push("news_age_min", Decimal::from(age), "min", None);
    push(
        "news_cluster_size",
        Decimal::from(story.cluster_size),
        "count",
        None,
    );
    let (before, after): (Vec<&market::Bar>, Vec<&market::Bar>) = closed
        .iter()
        .copied()
        .filter(|b| b.start + minute <= story.usable_at || b.start >= story.usable_at)
        .partition(|b| b.start + minute <= story.usable_at);
    let reference = before.last().map(|b| b.close).or(ctx.prev_close);
    if let (Some(last), Some(reference)) = (closed.last(), reference) {
        if let Some(r) = bp(last.close, reference) {
            push("news_reaction_bp", r, "bp", Some(2));
        }
    }
    let mean = |v: &[&market::Bar]| {
        Decimal::from(v.iter().map(|b| b.volume).sum::<i64>()).checked_div(Decimal::from(v.len()))
    };
    if let (Some(a), Some(b)) = (mean(&after), mean(&before)) {
        if let Some(ratio) = a.checked_div(b) {
            push("relative_volume", ratio, "ratio", Some(2));
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn usable_at_matches_vector() {
        let v: serde_json::Value = serde_json::from_str(include_str!(
            "../../../contracts/test-vectors/context-features.json"
        ))
        .unwrap();
        for case in v["usable_at"].as_array().unwrap() {
            let at = |k: &str| case[k].as_str().unwrap().parse().unwrap();
            assert_eq!(
                super::usable_at(at("published_at"), super::NEWS_USABLE_DELAY_SECS),
                at("usable_at"),
                "{case}"
            );
        }
    }
}
