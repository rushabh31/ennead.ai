//! Owner: task A.
use chrono::{DateTime, Utc};
use domain::fixture::{FixtureEvidence, SessionFixture};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceCategory {
    IssuerRelease,
    Syndication,
    Commentary,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvidenceRevision {
    /// "E-14@1"
    pub r#ref: String,
    pub evidence_id: String,
    pub revision: u32,
    pub source_version_id: String,
    pub document_id: String,
    pub publisher: String,
    pub published_at: DateTime<Utc>,
    pub known_at: DateTime<Utc>,
    pub instrument_id: Option<String>,
    pub headline: String,
    pub fingerprint: String,
    pub syndicated_of: Option<String>,
    pub category: EvidenceCategory,
}

fn revision(e: &FixtureEvidence) -> EvidenceRevision {
    let commentary = e.payload.get("category").and_then(|c| c.as_str()) == Some("commentary");
    let category = if commentary {
        EvidenceCategory::Commentary
    } else if e.syndicated_of.is_some() {
        EvidenceCategory::Syndication
    } else {
        EvidenceCategory::IssuerRelease
    };
    EvidenceRevision {
        r#ref: format!("{}@{}", e.evidence_id, e.revision),
        evidence_id: e.evidence_id.clone(),
        revision: e.revision,
        source_version_id: e.source_version_id.clone(),
        document_id: e.document_id.clone(),
        publisher: e.publisher.clone(),
        published_at: e.published_at,
        known_at: e.known_at,
        instrument_id: e.instrument_id.clone(),
        headline: e.headline.clone(),
        fingerprint: e.fingerprint.clone(),
        syndicated_of: e.syndicated_of.clone(),
        category,
    }
}

/// The latest revision of each evidence id known at `cutoff` (knowledge time), ordered by id.
pub fn evidence_as_of(fx: &SessionFixture, cutoff: DateTime<Utc>) -> Vec<EvidenceRevision> {
    let mut latest = BTreeMap::new();
    for e in fx.evidence.iter().filter(|e| e.known_at <= cutoff) {
        let kept = latest.entry(e.evidence_id.as_str()).or_insert(e);
        if e.revision > kept.revision {
            *kept = e;
        }
    }
    latest.into_values().map(revision).collect()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedEvent {
    pub document_id: String,
    pub evidence_ref: String,
    pub syndicated_copies: Vec<String>,
    pub confirmed: bool,
}

pub fn resolve_syndication(items: &[EvidenceRevision]) -> Vec<ResolvedEvent> {
    let reference = |e: &EvidenceRevision| e.r#ref.clone();
    let copies_of = |document: &str| -> Vec<String> {
        items
            .iter()
            .filter(|e| {
                e.category == EvidenceCategory::Syndication
                    && e.syndicated_of.as_deref() == Some(document)
            })
            .map(reference)
            .collect()
    };
    let mut events: Vec<ResolvedEvent> = items
        .iter()
        .filter(|e| e.category == EvidenceCategory::IssuerRelease)
        .map(|e| ResolvedEvent {
            document_id: e.document_id.clone(),
            evidence_ref: reference(e),
            syndicated_copies: copies_of(&e.document_id),
            confirmed: true,
        })
        .collect();
    // Copies whose original is not known yet still describe one event, but an unconfirmed one.
    for e in items {
        let Some(original) = e.syndicated_of.as_deref() else {
            continue;
        };
        if e.category != EvidenceCategory::Syndication
            || events.iter().any(|v| v.document_id == original)
        {
            continue;
        }
        let mut copies = copies_of(original);
        let first = copies.remove(0);
        events.push(ResolvedEvent {
            document_id: original.to_string(),
            evidence_ref: first,
            syndicated_copies: copies,
            confirmed: false,
        });
    }
    events
}

/// `["release-v1"]` at 15:10:00 for the earnings session.
pub fn primary_source_versions_at(fx: &SessionFixture, cutoff: DateTime<Utc>) -> Vec<String> {
    evidence_as_of(fx, cutoff)
        .into_iter()
        .filter(|e| e.category == EvidenceCategory::IssuerRelease)
        .map(|e| e.source_version_id)
        .collect()
}
