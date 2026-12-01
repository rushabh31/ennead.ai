//! Owner: BE-ROOM (B5). Opportunity extras: each candidate's validity label and a reason per
//! strategy pair. Read only, from the run's decision, the fixture and the stored candidate scores
//! of [`crate::research::read_candidates`].
use crate::research::{self, CandidatePair, CandidateRow};
use crate::settlement::session;
use crate::tx::Tx;
use crate::StorageError;
use chrono::{DateTime, Utc};
use domain::enums::RejectionCode;
use domain::ids::RunId;
use domain::time::bar_label_et;
use serde::{Deserialize, Serialize};

/// A strategy pair of OpenAPI `Candidate.pairs` with its reason line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CandidateReadPair {
    #[serde(flatten)]
    pub pair: CandidatePair,
    /// Per-pair reason ('Other strategies' rows).
    pub note: Option<String>,
}

/// OpenAPI `Candidate` with the BE-ROOM extras. Serializes as the candidate's own fields with
/// `pairs` replaced by [`Self::pairs`] (each carrying its `note`) and `valid_until` added.
#[derive(Debug, Clone, PartialEq)]
pub struct CandidateReadDto {
    /// The stored candidate; its own `pairs` is emptied and moved to [`Self::pairs`].
    pub candidate: CandidateRow,
    /// "Until 10:11 ET": the decision expiry (sim time) of the run that scored the candidate.
    pub valid_until: Option<String>,
    /// `candidate.pairs` in the same order, each with its note.
    pub pairs: Vec<CandidateReadPair>,
}

impl Serialize for CandidateReadDto {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::Error;
        let mut v = serde_json::to_value(&self.candidate).map_err(S::Error::custom)?;
        let Some(o) = v.as_object_mut() else {
            return Err(S::Error::custom("candidate is not an object"));
        };
        o.insert(
            "valid_until".into(),
            serde_json::to_value(&self.valid_until).map_err(S::Error::custom)?,
        );
        o.insert(
            "pairs".into(),
            serde_json::to_value(&self.pairs).map_err(S::Error::custom)?,
        );
        v.serialize(s)
    }
}

/// The reason shown beside a strategy pair. `best` is the candidate's first (highest) pair.
pub fn pair_note(pair: &CandidatePair, best: bool) -> String {
    let code = pair
        .rejection_code
        .as_deref()
        .and_then(|c| c.parse::<RejectionCode>().ok());
    match code {
        Some(RejectionCode::SpreadLimit) => "Observed spread exceeds the mandate limit.".into(),
        Some(RejectionCode::ScoreNotPositive) => {
            "Tail-loss penalty exceeds the lower bound on mean payoff.".into()
        }
        Some(RejectionCode::LowerBoundNotPositive) => {
            "The lower bound on mean payoff is not positive.".into()
        }
        Some(RejectionCode::NoModelSupport) => "No calibrated model supports this pair.".into(),
        Some(RejectionCode::NoExecutableQuote) => {
            "No executable two-sided quote at the decision time.".into()
        }
        Some(RejectionCode::NotInUniverse) => "Outside the approved universe.".into(),
        Some(RejectionCode::Warmup) => {
            "Not enough history to warm up the strategy features.".into()
        }
        Some(RejectionCode::Capacity) => "Beyond the shortlist or capacity limit.".into(),
        Some(RejectionCode::StressLimit) => "The stress scenario exceeds the stress limit.".into(),
        None if best => "Highest conservative score for this instrument.".into(),
        None => match &pair.score {
            Some(bp) => format!("Eligible at {bp} bp, below the selected strategy."),
            None => "Eligible, below the selected strategy.".into(),
        },
    }
}

/// "Until HH:MM ET" for a sim time of the fixture session.
fn until_label(session_start: DateTime<Utc>, at: DateTime<Utc>, bar_seconds: u32) -> String {
    let bar = ((at - session_start).num_seconds() / i64::from(bar_seconds.max(1))).max(0) as u32;
    format!("Until {} ET", bar_label_et(bar))
}

/// The run's candidates with their validity label and pair reasons.
pub async fn candidates(
    tx: &mut Tx<'_>,
    run: RunId,
) -> Result<Vec<CandidateReadDto>, StorageError> {
    let rows = research::read_candidates(tx, run).await?;
    let (fixture, expires): (String, Option<DateTime<Utc>>) = sqlx::query_as(
        "SELECT r.fixture,
                (SELECT d.expires_at FROM desk.decision d
                  WHERE d.tenant_id = r.tenant_id AND d.run_id = r.run_id
                  ORDER BY (d.status = 'superseded'), d.created_at DESC LIMIT 1)
           FROM desk.workflow_run r
          WHERE r.tenant_id = desk.current_tenant() AND r.run_id = $1",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("run"))?;
    let fx = session(&fixture)?;
    let valid_until = until_label(
        fx.session_start,
        expires.unwrap_or_else(|| fx.expires_at()),
        fx.bar_seconds,
    );
    Ok(rows
        .into_iter()
        .map(|mut candidate| {
            let pairs = std::mem::take(&mut candidate.pairs)
                .into_iter()
                .enumerate()
                .map(|(i, pair)| CandidateReadPair {
                    note: Some(pair_note(&pair, i == 0)),
                    pair,
                })
                .collect();
            CandidateReadDto {
                candidate,
                valid_until: Some(valid_until.clone()),
                pairs,
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(code: Option<&str>, score: Option<&str>) -> CandidatePair {
        CandidatePair {
            strategy_version: "range-breakout@2".into(),
            strategy: "Range breakout".into(),
            score: score.map(str::to_owned),
            state: "Eligible".into(),
            rejection_code: code.map(str::to_owned),
            edge: None,
            tail: None,
        }
    }

    #[test]
    fn notes_name_the_gate_or_the_ranking() {
        assert_eq!(
            pair_note(&pair(Some("SCORE_NOT_POSITIVE"), None), false),
            "Tail-loss penalty exceeds the lower bound on mean payoff."
        );
        assert_eq!(
            pair_note(&pair(None, Some("6.00")), false),
            "Eligible at 6.00 bp, below the selected strategy."
        );
        assert_eq!(
            pair_note(&pair(None, Some("18.00")), true),
            "Highest conservative score for this instrument."
        );
    }

    #[test]
    fn validity_is_the_decision_expiry_in_desk_time() {
        let start: DateTime<Utc> = "2026-11-20T15:00:00Z".parse().unwrap();
        let at: DateTime<Utc> = "2026-11-20T15:11:00Z".parse().unwrap();
        assert_eq!(until_label(start, at, 60), "Until 10:11 ET");
    }
}
