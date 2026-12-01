//! Owner: Ennead_8 A3. `GET /v1/runs/{runId}/evidence` (A §4.4): the evidence cards behind a run.
//! Read-only (`tx::scoped_snapshot`). News cards come only from evidence pinned in the run's
//! snapshot (fixture) or the vendor news its events cite (Market, always `vendor_reported`); every
//! other card is derived from one trace event. A card's number is assigned over the whole run
//! before the bar filter, so it never shifts as the clock moves.
use crate::decisions;
use crate::tx::Tx;
use crate::StorageError;
use chrono::{DateTime, Utc};
use domain::enums::RoleKey;
use domain::events::{EventEnvelope, EventType};
use domain::ids::RunId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const EVENT_LIMIT: i64 = 10_000;

/// OpenAPI `EvidenceCard`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvidenceCardDto {
    pub number: u32,
    #[serde(rename = "ref")]
    pub r#ref: String,
    pub section: String,
    #[serde(rename = "type")]
    pub r#type: String,
    pub role: i16,
    pub bar: u32,
    pub event_seqs: Vec<i64>,
    pub seen_at_label: String,
    pub title: String,
    pub body: String,
    pub source_label: String,
    pub verification: String,
    pub facts: Vec<[String; 2]>,
    pub untrusted: bool,
    pub syndicated_of: Option<String>,
    pub correction_of: Option<String>,
}

/// OpenAPI `RunEvidence`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunEvidenceDto {
    pub run_id: RunId,
    pub run_source: String,
    pub as_of_bar: u32,
    pub independent_events: u32,
    pub cards: Vec<EvidenceCardDto>,
}

/// A card before numbering, with what is needed to label it.
struct Draft {
    card: EvidenceCardDto,
    seen_at: DateTime<Utc>,
    /// The issuer event a News card belongs to (`None` for commentary and non-news cards).
    issuer_event: Option<String>,
}

fn role_card(role: i16) -> Option<(&'static str, &'static str, &'static str)> {
    // (section, type, source label) of a research role's event.
    Some(match RoleKey::from_index(role)? {
        RoleKey::Coordinator => ("setup", "Snapshot", "Desk"),
        RoleKey::NewsAnalyst => return None, // its sources are the News cards
        RoleKey::TechnicalAnalyst => ("tradable", "Check", "Desk"),
        RoleKey::QuantResearcher => ("payoff", "Model", "Desk"),
        RoleKey::StrategySelector => ("strategy", "Score", "Desk"),
        RoleKey::Challenger => ("risk", "Scenario", "Desk"),
        RoleKey::PortfolioPlanner => ("plan", "Rule", "Desk"),
        RoleKey::PositionMonitor => ("manage", "Rule", "Desk"),
        RoleKey::OutcomeReviewer => ("exit", "Ledger", "Desk"),
    })
}

/// The card of a server event, if it backs one: (section, type, role, source, verification).
fn server_card(
    e: &EventEnvelope,
    entry_done: bool,
) -> Option<(&'static str, &'static str, i16, &'static str, &'static str)> {
    Some(match e.event_type {
        EventType::OrderAcknowledged => ("order", "Broker", -1, "Broker gateway", "broker"),
        EventType::FillBooked if !entry_done => ("order", "Broker", -1, "Broker gateway", "broker"),
        EventType::FillBooked => ("exit", "Broker", -1, "Broker gateway", "broker"),
        EventType::ExitTriggered => ("manage", "Rule", 7, "Desk", "computed"),
        EventType::PositionClosed => ("exit", "Ledger", 8, "Desk", "ledger"),
        _ => return None,
    })
}

fn research_role(e: &EventEnvelope) -> Option<i16> {
    let key = e.producer.strip_prefix("research.")?;
    RoleKey::ALL
        .iter()
        .find(|r| r.key() == key)
        .map(|r| r.index())
}

pub async fn get(
    tx: &mut Tx<'_>,
    run: RunId,
    bar: Option<u32>,
    now: DateTime<Utc>,
) -> Result<RunEvidenceDto, StorageError> {
    let row = decisions::load_run(tx, run).await?;
    let clock = crate::runs_read::clock(tx, run, now).await?;
    let as_of_bar = bar.unwrap_or(clock.bar);
    let events = crate::trace::list_after(tx, run, 0, None, EVENT_LIMIT).await?;
    let bar_of = |at: DateTime<Utc>| -> u32 {
        u32::try_from((at - row.session_start).num_seconds().div_euclid(60)).unwrap_or(0)
    };
    let event_bar = |e: &EventEnvelope| e.display.as_ref().map_or(bar_of(e.occurred_at), |d| d.bar);
    let citing = |r: &str| -> Vec<i64> {
        events
            .iter()
            .filter(|e| e.evidence_refs.iter().any(|x| x == r))
            .map(|e| e.seq)
            .collect()
    };
    let mut drafts: Vec<Draft> = Vec::new();
    let market = row.is_market();
    if market {
        // Vendor news cited by the run's events: always vendor_reported, never "issuer".
        let refs: BTreeSet<String> = events
            .iter()
            .flat_map(|e| e.evidence_refs.iter().cloned())
            .filter(|r| r.starts_with("N-"))
            .collect();
        for r in refs {
            let venue = r.trim_start_matches("N-");
            let venue = venue.split('@').next().unwrap_or(venue).to_string();
            let item: Option<(String, String, DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
                "SELECT headline, source, published_at, received_at FROM desk.news_item
                  WHERE tenant_id = desk.current_tenant() AND venue_id = $1
                  ORDER BY received_at LIMIT 1",
            )
            .bind(&venue)
            .fetch_optional(&mut **tx)
            .await?;
            let Some((headline, source, published_at, received_at)) = item else {
                continue;
            };
            drafts.push(Draft {
                card: EvidenceCardDto {
                    number: 0,
                    r#ref: format!("N-{venue}"),
                    section: "why".into(),
                    r#type: "News".into(),
                    role: RoleKey::NewsAnalyst.index(),
                    bar: bar_of(received_at),
                    event_seqs: citing(&r),
                    seen_at_label: String::new(),
                    title: headline,
                    body: "Vendor-reported headline.".into(),
                    source_label: source,
                    verification: "vendor_reported".into(),
                    facts: vec![["Published".into(), published_at.to_rfc3339()]],
                    untrusted: true,
                    syndicated_of: None,
                    correction_of: None,
                },
                seen_at: received_at,
                issuer_event: Some(venue),
            });
        }
    } else {
        // Only evidence pinned in the run's snapshot is shown (never a later correction).
        let fx = row.session()?;
        let pinned: Vec<String> = sqlx::query_scalar(
            "SELECT jsonb_array_elements_text(s.manifest->'evidence_refs')
               FROM desk.workflow_run r JOIN desk.snapshot s USING (snapshot_id)
              WHERE r.tenant_id = desk.current_tenant() AND r.run_id = $1",
        )
        .bind(run.as_uuid())
        .fetch_all(&mut **tx)
        .await?;
        for e in &fx.evidence {
            let r = format!("{}@{}", e.evidence_id, e.revision);
            if !pinned.contains(&r) {
                continue;
            }
            let commentary =
                e.payload.get("category").and_then(|c| c.as_str()) == Some("commentary");
            let (verification, body) = if commentary {
                (
                    "commentary",
                    "Commentary. Not a source of facts.".to_string(),
                )
            } else if let Some(of) = &e.syndicated_of {
                ("syndication", format!("Syndicated copy of {of}."))
            } else {
                (
                    "synthetic_issuer_release",
                    "Synthetic issuer release.".to_string(),
                )
            };
            let correction_of =
                (e.revision > 1).then(|| format!("{}@{}", e.evidence_id, e.revision - 1));
            drafts.push(Draft {
                card: EvidenceCardDto {
                    number: 0,
                    r#ref: r.clone(),
                    section: "why".into(),
                    r#type: "News".into(),
                    role: RoleKey::NewsAnalyst.index(),
                    bar: bar_of(e.known_at),
                    event_seqs: citing(&r),
                    seen_at_label: String::new(),
                    title: e.headline.clone(),
                    body,
                    source_label: e.publisher.clone(),
                    verification: verification.into(),
                    facts: vec![["Document".into(), e.document_id.clone()]],
                    untrusted: commentary,
                    syndicated_of: e.syndicated_of.clone(),
                    correction_of,
                },
                seen_at: e.known_at,
                issuer_event: (!commentary).then(|| {
                    e.syndicated_of
                        .clone()
                        .unwrap_or_else(|| e.document_id.clone())
                }),
            });
        }
    }
    // One card per supporting trace event; fills after the first exit order are exit fills.
    let mut entry_done = false;
    for e in &events {
        let (section, kind, role, source, verification) = if let Some(role) = research_role(e) {
            let Some((section, kind, source)) = role_card(role) else {
                continue;
            };
            (
                section,
                kind,
                role,
                source,
                if market { "computed" } else { "snapshot" },
            )
        } else if let Some(c) = server_card(e, entry_done) {
            c
        } else {
            continue;
        };
        if e.event_type == EventType::ExitTriggered {
            entry_done = true;
        }
        let (title, body) = match &e.display {
            Some(d) => (d.title.clone(), d.detail.clone()),
            None => (e.summary.clone(), String::new()),
        };
        drafts.push(Draft {
            card: EvidenceCardDto {
                number: 0,
                r#ref: format!("T-{}", e.seq),
                section: section.into(),
                r#type: kind.into(),
                role,
                bar: event_bar(e),
                event_seqs: vec![e.seq],
                seen_at_label: String::new(),
                title,
                body,
                source_label: source.into(),
                verification: verification.into(),
                facts: Vec::new(),
                // Research text from a model on a Market run is untrusted.
                untrusted: market && research_role(e).is_some(),
                syndicated_of: None,
                correction_of: None,
            },
            seen_at: e.occurred_at,
            issuer_event: None,
        });
    }
    // Numbers over the whole run in citation order: first event seq, then ref.
    drafts.sort_by(|a, b| {
        let key = |d: &Draft| {
            (
                d.card.event_seqs.first().copied().unwrap_or(i64::MAX),
                d.card.r#ref.clone(),
            )
        };
        key(a).cmp(&key(b))
    });
    for (i, d) in drafts.iter_mut().enumerate() {
        d.card.number = u32::try_from(i + 1).unwrap_or(u32::MAX);
    }
    drafts.retain(|d| d.card.bar <= as_of_bar);
    // ET labels of what each card saw, in one read.
    let times: Vec<DateTime<Utc>> = drafts.iter().map(|d| d.seen_at).collect();
    let labels: Vec<String> = sqlx::query_scalar(
        "SELECT to_char(t AT TIME ZONE 'America/New_York', 'HH24:MI:SS')
           FROM unnest($1::timestamptz[]) WITH ORDINALITY AS u(t, n) ORDER BY n",
    )
    .bind(&times)
    .fetch_all(&mut **tx)
    .await?;
    let independent: BTreeSet<&String> = drafts
        .iter()
        .filter(|d| d.card.r#type == "News")
        .filter_map(|d| d.issuer_event.as_ref())
        .collect();
    let independent_events = u32::try_from(independent.len()).unwrap_or(u32::MAX);
    let cards = drafts
        .into_iter()
        .zip(labels)
        .map(|(mut d, label)| {
            d.card.seen_at_label = label;
            d.card
        })
        .collect();
    Ok(RunEvidenceDto {
        run_id: run,
        run_source: if market { "market" } else { "fixture" }.into(),
        as_of_bar,
        independent_events,
        cards,
    })
}
