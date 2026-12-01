//! Owner: BE-MARKET. News items as point-in-time evidence: freshness, symbol matching, dedup.
//!
//! **A vendor headline is not proof of an issuer release.** Items from a news vendor (Alpaca
//! news) are always `Verification::VendorReported`; nothing in this crate upgrades them. They map
//! onto the existing evidence shape as `Syndication` copies of a derived cluster document, so
//! `resolve_syndication` gives one event per cluster with `confirmed: false`, and strategies read
//! news and fixture evidence through the same code path.
//!
//! News text is untrusted input. It is length-bounded here and must reach models as quoted data,
//! never as instructions.
use crate::evidence::{resolve_syndication, EvidenceCategory, EvidenceRevision, ResolvedEvent};
use crate::staleness::within_window;
use crate::universe::Universe;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

pub const MAX_HEADLINE_CHARS: usize = 500;
pub const MAX_SOURCE_CHARS: usize = 100;
pub const MAX_URL_CHARS: usize = 2048;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verification {
    /// A news vendor reported it. Every Alpaca news item.
    VendorReported,
    /// The issuer's own primary release. Only fixture evidence declares this; no real source
    /// exists yet (the database refuses the value on `desk.news_item`).
    IssuerConfirmed,
}

impl Verification {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::VendorReported => "vendor_reported",
            Self::IssuerConfirmed => "issuer_confirmed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewsItem {
    /// The vendor's article id.
    pub venue_id: String,
    pub published_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// When the desk received it: the knowledge time.
    pub received_at: DateTime<Utc>,
    pub headline: String,
    pub source: String,
    pub url: Option<String>,
    pub symbols: Vec<String>,
    pub verification: Verification,
}

/// Cuts `text` to at most `max` characters (on a char boundary) and trims it.
pub fn bound_text(text: &str, max: usize) -> String {
    text.trim()
        .chars()
        .take(max)
        .collect::<String>()
        .trim()
        .to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewsWindow {
    /// How old a published item may be and still count.
    pub freshness_secs: i64,
    /// Items about one symbol published this close together may be one story.
    pub dedup_secs: i64,
}

impl Default for NewsWindow {
    fn default() -> Self {
        Self {
            freshness_secs: 4 * 3600,
            dedup_secs: 30 * 60,
        }
    }
}

const STOPWORDS: [&str; 16] = [
    "a", "an", "and", "as", "at", "by", "for", "from", "in", "inc", "of", "on", "the", "to",
    "with", "its",
];

/// Lower-case alphanumeric tokens, stopwords removed.
pub fn headline_tokens(headline: &str) -> BTreeSet<String> {
    headline
        .split(|c: char| !c.is_alphanumeric() && c != '.')
        .map(|t| t.trim_matches('.').to_lowercase())
        .filter(|t| !t.is_empty() && !STOPWORDS.contains(&t.as_str()))
        .collect()
}

/// Jaccard similarity of the token sets is at least 1/2 (integer arithmetic).
pub fn similar_headlines(a: &str, b: &str) -> bool {
    let (ta, tb) = (headline_tokens(a), headline_tokens(b));
    let union = ta.union(&tb).count();
    union > 0 && 2 * ta.intersection(&tb).count() >= union
}

fn fingerprint(headline: &str) -> String {
    let joined: Vec<String> = headline_tokens(headline).into_iter().collect();
    hex::encode(Sha256::digest(joined.join(" ").as_bytes()))
}

/// Several items that tell one story about one symbol.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewsCluster {
    pub cluster_id: String,
    pub symbol: String,
    /// Ordered by (published_at, venue_id); the first is the anchor.
    pub items: Vec<NewsItem>,
}

/// Point-in-time news for the listed symbols at `now`:
/// 1. known (`received_at <= now`) and fresh (`published_at` inside `window.freshness_secs`);
/// 2. symbols intersected with the allowlist (an item with none listed is dropped);
/// 3. per symbol, items within `window.dedup_secs` of a cluster's anchor with similar headlines
///    join that cluster (a heuristic: a reworded syndication may still count twice).
pub fn cluster_news(
    items: &[NewsItem],
    universe: &Universe,
    now: DateTime<Utc>,
    window: NewsWindow,
) -> Vec<NewsCluster> {
    let mut known: Vec<&NewsItem> = items
        .iter()
        .filter(|i| i.received_at <= now)
        .filter(|i| {
            within_window(
                i.published_at,
                now,
                Duration::seconds(window.freshness_secs),
            )
        })
        .collect();
    known.sort_by(|a, b| (a.published_at, &a.venue_id).cmp(&(b.published_at, &b.venue_id)));
    known.dedup_by(|a, b| a.venue_id == b.venue_id);
    let mut clusters: Vec<NewsCluster> = Vec::new();
    for item in known {
        for symbol in universe.intersect(&item.symbols) {
            let joined = clusters.iter_mut().find(|c| {
                let anchor = &c.items[0];
                c.symbol == symbol
                    && item.published_at - anchor.published_at
                        <= Duration::seconds(window.dedup_secs)
                    && similar_headlines(&anchor.headline, &item.headline)
            });
            match joined {
                Some(c) => c.items.push(item.clone()),
                None => clusters.push(NewsCluster {
                    cluster_id: format!("news-cluster:{symbol}:{}", item.venue_id),
                    symbol: symbol.clone(),
                    items: vec![item.clone()],
                }),
            }
        }
    }
    clusters
}

/// One story about one symbol, resolved through the shared evidence code.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewsEvent {
    pub symbol: String,
    pub resolved: ResolvedEvent,
    /// `IssuerConfirmed` only when the cluster holds an issuer-confirmed item.
    pub verification: Verification,
    pub item_count: usize,
    pub first_published_at: DateTime<Utc>,
    pub revisions: Vec<EvidenceRevision>,
}

fn revision(cluster: &NewsCluster, item: &NewsItem) -> EvidenceRevision {
    let confirmed = item.verification == Verification::IssuerConfirmed;
    EvidenceRevision {
        r#ref: format!("N-{}@1", item.venue_id),
        evidence_id: format!("N-{}", item.venue_id),
        revision: 1,
        source_version_id: format!(
            "news:{}:{}",
            item.venue_id,
            item.updated_at.format("%Y%m%dT%H%M%SZ")
        ),
        document_id: if confirmed {
            cluster.cluster_id.clone()
        } else {
            format!("news:{}", item.venue_id)
        },
        publisher: bound_text(&item.source, MAX_SOURCE_CHARS),
        published_at: item.published_at,
        known_at: item.received_at,
        instrument_id: Some(cluster.symbol.clone()),
        headline: bound_text(&item.headline, MAX_HEADLINE_CHARS),
        fingerprint: fingerprint(&item.headline),
        syndicated_of: (!confirmed).then(|| cluster.cluster_id.clone()),
        category: if confirmed {
            EvidenceCategory::IssuerRelease
        } else {
            EvidenceCategory::Syndication
        },
    }
}

/// Each cluster counts once: one `ResolvedEvent` whose copies are the other items.
pub fn resolve_news(clusters: &[NewsCluster]) -> Vec<NewsEvent> {
    clusters
        .iter()
        .filter_map(|c| {
            let revisions: Vec<EvidenceRevision> = c.items.iter().map(|i| revision(c, i)).collect();
            let resolved = resolve_syndication(&revisions)
                .into_iter()
                .find(|e| e.document_id == c.cluster_id)?;
            Some(NewsEvent {
                symbol: c.symbol.clone(),
                verification: if resolved.confirmed {
                    Verification::IssuerConfirmed
                } else {
                    Verification::VendorReported
                },
                resolved,
                item_count: c.items.len(),
                first_published_at: c.items[0].published_at,
                revisions,
            })
        })
        .collect()
}
