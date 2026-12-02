//! Server-side validation of contracts/schemas/role-outputs.v1.json.
use chrono::{DateTime, Utc};
use domain::enums::{RoleKey, TapeKind};
use domain::money::parse_decimal;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer};
use uuid::Uuid;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleOutput {
    pub schema_version: u32,
    pub role: RoleKey,
    pub run_id: Uuid,
    pub logical_invocation: String,
    pub summary: String,
    pub display: Display,
    pub output: Output,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Display {
    pub bar: u32,
    pub kind: TapeKind,
    pub title: String,
    pub detail: String,
    #[serde(default = "yes")]
    pub tape: bool,
}

fn yes() -> bool {
    true
}

/// A required field that may be null.
fn nullable<'de, D: Deserializer<'de>>(de: D) -> Result<Option<String>, D::Error> {
    Option::deserialize(de)
}

fn decimal<'de, D: Deserializer<'de>>(de: D) -> Result<String, D::Error> {
    let s = String::deserialize(de)?;
    parse_decimal(&s).map_err(D::Error::custom)?;
    Ok(s)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkItem {
    pub role: RoleKey,
    pub evidence_types: Vec<String>,
    pub depends_on: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Novelty {
    NewInformation,
    AlreadyKnown,
    Commentary,
    Ambiguous,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectionType {
    StaleData,
    WeakSample,
    RegimeBreak,
    CorrelatedExposure,
    GapRisk,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Objection {
    pub r#type: ObjectionType,
    pub claim: String,
    pub evidence_ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    None,
    Minor,
    Material,
    Hard,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exclusion {
    pub instrument_id: String,
    pub strategy_version: String,
    pub code: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestedAction {
    None,
    TightenProtection,
    ExitReview,
}

/// The `kind` tag names the role.
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Output {
    Coordinator {
        work_plan: Vec<WorkItem>,
        required_roles: Vec<RoleKey>,
        deadline_ms: u64,
    },
    NewsAnalyst {
        claim: String,
        novelty: Novelty,
        evidence_ids: Vec<String>,
        observed_at: DateTime<Utc>,
        contradiction_ids: Vec<String>,
        missing_inputs: Vec<String>,
    },
    TechnicalAnalyst {
        computation_ids: Vec<String>,
        horizon: String,
        #[serde(deserialize_with = "decimal")]
        invalidation_level: String,
        spread_ok: bool,
    },
    QuantResearcher {
        scenario_ids: Vec<String>,
        sample_support: u64,
        calibration_ok: bool,
        cost_sensitivity_note: String,
    },
    StrategySelector {
        ranking_id: String,
        #[serde(deserialize_with = "nullable")]
        selected: Option<String>,
        exclusions: Vec<Exclusion>,
    },
    Challenger {
        objections: Vec<Objection>,
        severity: Severity,
        requests_evidence: bool,
        #[serde(default)]
        scenario_id: Option<String>,
    },
    PortfolioPlanner {
        sizing_id: String,
        explanation: String,
        citations: Vec<String>,
    },
    PositionMonitor {
        explanation: String,
        requested_action: RequestedAction,
    },
    OutcomeReviewer {
        cause_hypotheses: Vec<String>,
        forecast_error_note: String,
        #[serde(deserialize_with = "nullable")]
        research_ticket: Option<String>,
    },
}

impl Output {
    pub fn role(&self) -> RoleKey {
        match self {
            Output::Coordinator { .. } => RoleKey::Coordinator,
            Output::NewsAnalyst { .. } => RoleKey::NewsAnalyst,
            Output::TechnicalAnalyst { .. } => RoleKey::TechnicalAnalyst,
            Output::QuantResearcher { .. } => RoleKey::QuantResearcher,
            Output::StrategySelector { .. } => RoleKey::StrategySelector,
            Output::Challenger { .. } => RoleKey::Challenger,
            Output::PortfolioPlanner { .. } => RoleKey::PortfolioPlanner,
            Output::PositionMonitor { .. } => RoleKey::PositionMonitor,
            Output::OutcomeReviewer { .. } => RoleKey::OutcomeReviewer,
        }
    }

    /// Every evidence reference the output cites, without repeats.
    pub fn evidence_refs(&self) -> Vec<String> {
        let mut refs: Vec<&String> = match self {
            Output::NewsAnalyst {
                evidence_ids,
                contradiction_ids,
                ..
            } => evidence_ids.iter().chain(contradiction_ids).collect(),
            Output::Challenger { objections, .. } => {
                objections.iter().flat_map(|o| &o.evidence_ids).collect()
            }
            Output::PortfolioPlanner { citations, .. } => citations.iter().collect(),
            _ => Vec::new(),
        };
        let mut seen = std::collections::BTreeSet::new();
        refs.retain(|r| seen.insert(r.as_str()));
        refs.into_iter().cloned().collect()
    }

    /// Constraints serde cannot express.
    fn check(&self) -> Result<(), &'static str> {
        let ok = match self {
            Output::Coordinator { deadline_ms, .. } => *deadline_ms >= 1,
            Output::NewsAnalyst { evidence_ids, .. } => !evidence_ids.is_empty(),
            Output::TechnicalAnalyst {
                computation_ids, ..
            } => !computation_ids.is_empty(),
            Output::QuantResearcher { scenario_ids, .. } => !scenario_ids.is_empty(),
            Output::PortfolioPlanner { citations, .. } => !citations.is_empty(),
            _ => true,
        };
        ok.then_some(())
            .ok_or("the output is missing a required value")
    }
}

impl RoleOutput {
    /// Validation on a fixture (simulated) clock: display bars 0..23.
    pub fn validate(&self, run_id: Uuid) -> Result<(), &'static str> {
        self.validate_on_clock(run_id, false)
    }

    /// `wall_clock`: a Market run, whose display bars are session minutes 0..389
    /// (role-outputs.v1.json); otherwise the fixture session's 0..23.
    pub fn validate_on_clock(&self, run_id: Uuid, wall_clock: bool) -> Result<(), &'static str> {
        if self.schema_version != 1 {
            return Err("unsupported schema_version");
        }
        if self.run_id != run_id {
            return Err("run_id does not match the path");
        }
        if self.role != self.output.role() {
            return Err("role does not match output.kind");
        }
        if self.logical_invocation.is_empty() {
            return Err("logical_invocation is empty");
        }
        if self.summary.chars().count() > 400 {
            return Err("summary is longer than 400 characters");
        }
        if !matches!(
            self.display.kind,
            TapeKind::Observe | TapeKind::Decision | TapeKind::Review
        ) {
            return Err(
                "display.kind must be one of Observe, Decision, Review (a role may not emit \
                 Order, Buy, Sell, Gate, Plan, Dissent, Asked or Answered)",
            );
        }
        if self.display.bar > if wall_clock { 389 } else { 23 } {
            return Err("display.bar is outside the session");
        }
        self.output.check()
    }
}

#[cfg(test)]
mod research_role_output_bar_tests {
    use super::RoleOutput;
    use serde::Deserialize;
    use serde_json::json;
    use uuid::Uuid;

    fn news(run: Uuid, bar: u32) -> RoleOutput {
        RoleOutput::deserialize(json!({
            "schema_version": 1, "role": "news_analyst", "run_id": run,
            "logical_invocation": "news_analyst:collect:1", "summary": "s",
            "display": {"bar": bar, "kind": "Observe", "title": "News", "detail": "d"},
            "output": {"kind": "news_analyst", "claim": "c", "novelty": "ambiguous",
                       "evidence_ids": ["N-1@1"], "observed_at": "2026-12-01T15:00:00Z",
                       "contradiction_ids": [], "missing_inputs": []},
        }))
        .unwrap()
    }

    /// FIX3-NEWS: a fixture (simulated) clock has bars 0..23; a wall-clock (Market) run has the
    /// session minutes 0..389, as role-outputs.v1.json allows.
    #[test]
    fn research_display_bar_bounds_follow_the_clock() {
        let run = Uuid::new_v4();
        assert!(news(run, 23).validate(run).is_ok());
        assert!(news(run, 24).validate(run).is_err());
        assert!(news(run, 389).validate_on_clock(run, true).is_ok());
        assert!(news(run, 390).validate_on_clock(run, true).is_err());
        assert!(news(run, 24).validate_on_clock(run, false).is_err());
    }

    fn with_kind(run: Uuid, kind: &str) -> RoleOutput {
        RoleOutput::deserialize(json!({
            "schema_version": 1, "role": "news_analyst", "run_id": run,
            "logical_invocation": "news_analyst:collect:1", "summary": "s",
            "display": {"bar": 1, "kind": kind, "title": "News", "detail": "d"},
            "output": {"kind": "news_analyst", "claim": "c", "novelty": "ambiguous",
                       "evidence_ids": ["N-1@1"], "observed_at": "2026-12-01T15:00:00Z",
                       "contradiction_ids": [], "missing_inputs": []},
        }))
        .unwrap()
    }

    /// G2 / R-F F6: a role event may carry only Observe, Decision or Review; every other kind
    /// (execution kinds, the projected-only kinds, Gate) is a validation error, not a DB 500.
    #[test]
    fn research_display_kind_is_limited_to_what_a_role_may_store() {
        let run = Uuid::new_v4();
        for ok in ["Observe", "Decision", "Review"] {
            assert!(with_kind(run, ok).validate(run).is_ok(), "{ok}");
        }
        for bad in [
            "Buy", "Sell", "Order", "Gate", "Plan", "Dissent", "Asked", "Answered",
        ] {
            let e = with_kind(run, bad).validate(run).unwrap_err();
            assert!(e.contains("display.kind"), "{bad}: {e}");
        }
    }
}
