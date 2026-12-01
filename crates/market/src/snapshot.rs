//! Owner: task A.
use crate::{bars, evidence_as_of};
use chrono::{DateTime, Utc};
use domain::digest::canonical_digest;
use domain::fixture::SessionFixture;
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnapshotManifest {
    pub snapshot_id: String,
    pub session_id: String,
    pub as_of: DateTime<Utc>,
    pub evidence_refs: Vec<String>,
    pub security_master_rev: String,
    pub calendar_rev: String,
    pub feature_versions: Vec<String>,
    /// (strategy_version_id, content_digest)
    pub strategy_versions: Vec<(String, String)>,
    pub digest: String,
}

/// Must equal `features::FEATURE_VERSION` (`features` depends on this crate).
const SNAPSHOT_FEATURE_VERSION: &str = "features@1";

/// `snapshot_id` = "snapshot:<session_id>:<yyyymmddThhmmssZ>".
pub fn freeze(
    fx: &SessionFixture,
    cutoff: DateTime<Utc>,
    strategy_versions: &[(String, String)],
) -> SnapshotManifest {
    let mut strategy_versions = strategy_versions.to_vec();
    strategy_versions.sort();
    let mut manifest = SnapshotManifest {
        snapshot_id: format!(
            "snapshot:{}:{}",
            fx.session_id,
            cutoff.format("%Y%m%dT%H%M%SZ")
        ),
        session_id: fx.session_id.clone(),
        as_of: cutoff,
        evidence_refs: evidence_as_of(fx, cutoff)
            .into_iter()
            .map(|e| e.r#ref)
            .collect(),
        security_master_rev: format!("security-master:{}", canonical_digest(&fx.instruments)),
        calendar_rev: format!("calendar:{}", fx.session_date),
        feature_versions: vec![SNAPSHOT_FEATURE_VERSION.to_string()],
        strategy_versions,
        digest: String::new(),
    };
    // The digest also covers the market data visible at the cutoff, not only its identifiers.
    let visible_bars: Vec<_> = bars(fx).into_iter().filter(|b| b.start <= cutoff).collect();
    let quotes = (fx.quotes_at_decision.observed_at <= cutoff).then_some(&fx.quotes_at_decision);
    manifest.digest = canonical_digest(&json!({
        "manifest": manifest,
        "bars": visible_bars,
        "quotes": quotes,
    }));
    manifest
}
