//! Owner: task A (slice A2b). Plan negotiation: the grid of stop / Target 2 points a human may
//! pick before approving, with each point's losses, rewards and issues
//! (A-data-contracts.md §4.2, §5.1; golden values in contracts/test-vectors/plan-negotiation.json).
//!
//! Pure: no IO, no clock. Nothing here clamps a value: a stop or target off the grid is
//! [`NegotiateError::OffGrid`], outside the bounds [`NegotiateError::OutOfBounds`]. The crew
//! value is always on the grid. Issues are deterministic rules, never model text.
use crate::gates::{evaluate_gates, GateContext};
use domain::digest::canonical_digest;
use domain::enums::GateCode;
use domain::money::{serde_money2, usd};
use domain::proposal::{ExitPolicy, FinalTarget, Proposal};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

/// Policy constants (asserted by plan-negotiation.json#/constants).
/// `step = max(MIN_STEP, round_half_even(limit × STEP_FRACTION, 2))`.
pub const STEP_FRACTION: Decimal = Decimal::from_parts(10, 0, 0, false, 4); // 0.0010
pub const MIN_STEP: Decimal = Decimal::from_parts(1, 0, 0, false, 2); // 0.01
/// Stop min = crew stop − 3·step (floored so the stress exit stays above 0).
pub const STOP_STEPS_BELOW: i64 = 3;
/// Stop max = min(limit − 2·step, trailing − 1·step).
pub const STOP_STEPS_UNDER_LIMIT: i64 = 2;
pub const STOP_STEPS_UNDER_TRAIL: i64 = 1;
/// T2 min = max(crew T2 − 4·step, scale-out trigger + 1·step); T2 max = crew T2 + 3·step.
pub const T2_STEPS_BELOW: i64 = 4;
pub const T2_STEPS_OVER_SCALE_OUT: i64 = 1;
pub const T2_STEPS_ABOVE: i64 = 3;

pub struct NegotiationInput<'a> {
    pub proposal: &'a Proposal,
    pub gate_ctx: &'a GateContext,
    /// Lows of the 10 bars ending at the proposal bar. Empty means no recent-range advisory.
    pub recent_lows: &'a [Decimal],
    /// Expected entry (or limit) before any fill, the average fill price after.
    pub entry_ref: Decimal,
    /// E.g. "10:23 ET".
    pub time_limit_label: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bounds {
    #[serde(with = "serde_money2")]
    pub min: Decimal,
    #[serde(with = "serde_money2")]
    pub max: Decimal,
    #[serde(with = "serde_money2")]
    pub step: Decimal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestKind {
    Target2,
    TrailingExit,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum IssueCode {
    PlannedLossOverLimit,
    DailyLossOverLimit,
    StressOverLimit,
    Gate,
    StopInsideRecentRange,
    Target2BelowModel,
    Target2BeyondModel,
}

impl IssueCode {
    pub fn as_str(self) -> &'static str {
        match self {
            IssueCode::PlannedLossOverLimit => "PLANNED_LOSS_OVER_LIMIT",
            IssueCode::DailyLossOverLimit => "DAILY_LOSS_OVER_LIMIT",
            IssueCode::StressOverLimit => "STRESS_OVER_LIMIT",
            IssueCode::Gate => "GATE",
            IssueCode::StopInsideRecentRange => "STOP_INSIDE_RECENT_RANGE",
            IssueCode::Target2BelowModel => "TARGET2_BELOW_MODEL",
            IssueCode::Target2BeyondModel => "TARGET2_BEYOND_MODEL",
        }
    }
    /// Domain owner (RoleIndex) shown with the issue.
    pub fn role(self) -> u8 {
        match self {
            IssueCode::PlannedLossOverLimit | IssueCode::DailyLossOverLimit | IssueCode::Gate => 6,
            IssueCode::StressOverLimit => 5,
            IssueCode::StopInsideRecentRange => 2,
            IssueCode::Target2BelowModel | IssueCode::Target2BeyondModel => 3,
        }
    }
    pub fn blocking(self) -> bool {
        matches!(
            self,
            IssueCode::PlannedLossOverLimit
                | IssueCode::DailyLossOverLimit
                | IssueCode::StressOverLimit
                | IssueCode::Gate
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanIssue {
    pub code: IssueCode,
    pub role: u8,
    pub blocking: bool,
    pub gate: Option<GateCode>,
    pub text: String,
}

/// One point of the grid: `PlanPoint` without `terms_digest` (see [`terms_digest`], which needs
/// the decision id and proposal digest that the pure input does not carry).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanPointTerms {
    #[serde(with = "serde_money2")]
    pub stop_trigger: Decimal,
    #[serde(with = "serde_money2::option")]
    pub target2: Option<Decimal>,
    #[serde(with = "serde_money2")]
    pub planned_loss: Decimal,
    #[serde(with = "serde_money2")]
    pub stress_exit_price: Decimal,
    #[serde(with = "serde_money2")]
    pub stress_loss: Decimal,
    #[serde(with = "serde_money2")]
    pub reward_target1: Decimal,
    #[serde(with = "serde_money2::option")]
    pub reward_target2: Option<Decimal>,
    #[serde(with = "serde_money2::option")]
    pub reward_rest: Option<Decimal>,
    pub rest_kind: RestKind,
    #[serde(with = "serde_money2")]
    pub reward_total: Decimal,
    /// `^\d+\.\d$`: reward_total / planned_loss, 1 dp half-even.
    pub risk_reward: String,
    pub risk_reward_label: String,
    pub issues: Vec<PlanIssue>,
    pub blocking: bool,
    pub is_crew: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanField {
    StopTrigger,
    Target2,
}

impl PlanField {
    pub fn as_str(self) -> &'static str {
        match self {
            PlanField::StopTrigger => "stop_trigger",
            PlanField::Target2 => "target2",
        }
    }
}

impl std::fmt::Display for PlanField {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NegotiateError {
    #[error("{field} {value} is outside {min}..{max}")]
    OutOfBounds {
        field: PlanField,
        value: Decimal,
        min: Decimal,
        max: Decimal,
    },
    #[error("{field} {value} is not on the {step} grid")]
    OffGrid {
        field: PlanField,
        value: Decimal,
        step: Decimal,
    },
    #[error("this proposal has no final target to move")]
    NoFinalTarget,
    #[error("planned loss must be positive")]
    NonPositiveLoss,
}

fn round2(d: Decimal) -> Decimal {
    d.round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven)
}

fn steps(n: i64, step: Decimal) -> Decimal {
    Decimal::from(n) * step
}

/// `max(0.01, round_half_even(limit × 0.0010, 2))`: 0.05 on the fixture (limit 50.05).
pub fn step(p: &Proposal) -> Decimal {
    round2(p.limit_price * STEP_FRACTION).max(MIN_STEP)
}

/// `crew_stop − stress_exit_price`: how far the stress scenario gaps below the stop.
fn gap_offset(p: &Proposal) -> Decimal {
    p.stop_trigger - p.stress_exit_price
}

/// Whole steps from `anchor` to `x`, rounded toward the anchor.
fn whole_steps(anchor: Decimal, x: Decimal, step: Decimal) -> i64 {
    use rust_decimal::prelude::ToPrimitive;
    ((x - anchor) / step).trunc().to_i64().unwrap_or(0)
}

/// Stop bounds on the lattice `crew_stop + k·step`. `min = crew − 3·step`, raised until the
/// stress exit stays above 0; `max = min(limit − 2·step, trailing − step)`, snapped down onto the
/// lattice. The crew stop is always inside.
pub fn stop_bounds(p: &Proposal) -> Bounds {
    let s = step(p);
    let crew = p.stop_trigger;
    let gap = gap_offset(p);
    let min = (0..=STOP_STEPS_BELOW)
        .rev()
        .map(|k| crew - steps(k, s))
        .find(|c| *c > Decimal::ZERO && *c - gap > Decimal::ZERO)
        .unwrap_or(crew);
    let raw_max = (p.limit_price - steps(STOP_STEPS_UNDER_LIMIT, s))
        .min(p.exit_policy.trailing_exit.trigger_close_lte - steps(STOP_STEPS_UNDER_TRAIL, s));
    let max = (crew + steps(whole_steps(crew, raw_max, s), s)).max(crew);
    Bounds {
        min: round2(min),
        max: round2(max),
        step: s,
    }
}

/// T2 bounds on the lattice `crew_t2 + k·step`: `min = max(crew_t2 − 4·step, scale-out trigger
/// + step)` snapped up onto the lattice, `max = crew_t2 + 3·step`. `None` without a final target.
pub fn target2_bounds(p: &Proposal) -> Option<Bounds> {
    let crew = p.exit_policy.final_target.as_ref()?.trigger_close_gte;
    let s = step(p);
    let raw_min = (crew - steps(T2_STEPS_BELOW, s))
        .max(p.exit_policy.scale_out.trigger_close_gte + steps(T2_STEPS_OVER_SCALE_OUT, s));
    let min = (crew - steps(whole_steps(raw_min, crew, s), s)).min(crew);
    Some(Bounds {
        min: round2(min),
        max: round2(crew + steps(T2_STEPS_ABOVE, s)),
        step: s,
    })
}

/// Bounds first, then the lattice anchored on the crew value. Never clamps.
fn check(field: PlanField, v: Decimal, b: &Bounds, anchor: Decimal) -> Result<(), NegotiateError> {
    if v < b.min || v > b.max {
        return Err(NegotiateError::OutOfBounds {
            field,
            value: v,
            min: b.min,
            max: b.max,
        });
    }
    if !((v - anchor) % b.step).is_zero() {
        return Err(NegotiateError::OffGrid {
            field,
            value: v,
            step: b.step,
        });
    }
    Ok(())
}

fn issue(code: IssueCode, gate: Option<GateCode>, text: String) -> PlanIssue {
    PlanIssue {
        code,
        role: code.role(),
        blocking: code.blocking(),
        gate,
        text,
    }
}

/// The terms of one grid point. Errors on a stop or T2 off the grid or out of bounds, on a T2
/// for a proposal without a final target. A missing T2 on a proposal with one means the crew T2.
pub fn point(
    i: &NegotiationInput,
    stop: Decimal,
    t2: Option<Decimal>,
) -> Result<PlanPointTerms, NegotiateError> {
    let p = i.proposal;
    let crew_stop = p.stop_trigger;
    check(PlanField::StopTrigger, stop, &stop_bounds(p), crew_stop)?;
    let crew_t2 = p
        .exit_policy
        .final_target
        .as_ref()
        .map(|f| f.trigger_close_gte);
    // PlanOverride.target2: null/absent = the crew target; must be null without a final target.
    let t2 = match (target2_bounds(p), crew_t2, t2) {
        (Some(b), Some(anchor), Some(v)) => {
            check(PlanField::Target2, v, &b, anchor)?;
            Some(v)
        }
        (Some(_), crew, None) => crew,
        (None, _, Some(_)) => return Err(NegotiateError::NoFinalTarget),
        _ => None,
    };

    let q = Decimal::from(p.quantity);
    let delta = q * (crew_stop - stop);
    let planned_loss = round2(p.planned_loss + delta);
    if planned_loss <= Decimal::ZERO {
        return Err(NegotiateError::NonPositiveLoss);
    }
    let (stress_exit_price, stress_loss) = if p.exit_policy.time_stop_session.is_some() {
        // Overnight (design 7): the gap stress exit is set by the entry and the symbol's gap, not
        // by the stop, so a tighter stop keeps it; a wider stop may only lower it further.
        let exit = round2((stop - gap_offset(p)).min(p.stress_exit_price));
        (
            exit,
            round2(p.stress_loss + q * (p.stress_exit_price - exit)),
        )
    } else {
        (round2(stop - gap_offset(p)), round2(p.stress_loss + delta))
    };

    // Rewards.
    let ex = &p.exit_policy;
    let scale_qty = ex.scale_out.quantity.clamp(0, p.quantity);
    let rest = Decimal::from(p.quantity - scale_qty);
    let reward_target1 =
        round2(Decimal::from(scale_qty) * (ex.scale_out.trigger_close_gte - i.entry_ref));
    let (reward_target2, reward_rest, rest_kind) = if rest.is_zero() {
        (None, None, RestKind::None)
    } else if let Some(v) = t2 {
        let r2 = round2(rest * (v - i.entry_ref));
        (Some(r2), Some(r2), RestKind::Target2)
    } else {
        let trail = round2(rest * (ex.trailing_exit.trigger_close_lte - i.entry_ref));
        (None, Some(trail), RestKind::TrailingExit)
    };
    let reward_total = reward_target1 + reward_rest.unwrap_or(Decimal::ZERO);
    let ratio = reward_total.max(Decimal::ZERO) / planned_loss;
    let rr = ratio.round_dp_with_strategy(1, RoundingStrategy::MidpointNearestEven);
    let risk_reward = format!("{rr:.1}");
    let risk_reward_label = if ratio < Decimal::ONE {
        "under 1 to 1".to_string()
    } else {
        format!("{risk_reward} to 1")
    };

    // Issues, in the fixed order: loss splits / GATE, recent range, T2 advisories.
    let mut issues = Vec::new();
    let mut ctx = i.gate_ctx.clone();
    ctx.planned_loss_at_stop = planned_loss;
    ctx.stress_loss = stress_loss;
    match evaluate_gates(&ctx) {
        Some((GateCode::LossLimit, _)) => {
            let m = &ctx.mandate;
            let gate = Some(GateCode::LossLimit);
            if m.planned_loss < planned_loss {
                issues.push(issue(
                    IssueCode::PlannedLossOverLimit,
                    gate,
                    format!(
                        "A stop at {} means a planned loss of {}, over your {} per-trade limit. This cannot be sent.",
                        usd(stop),
                        usd(planned_loss),
                        usd(m.planned_loss)
                    ),
                ));
            }
            if m.daily_loss < planned_loss {
                issues.push(issue(
                    IssueCode::DailyLossOverLimit,
                    gate,
                    format!(
                        "A stop at {} means a planned loss of {}, over your {} daily loss ceiling. This cannot be sent.",
                        usd(stop),
                        usd(planned_loss),
                        usd(m.daily_loss)
                    ),
                ));
            }
            if m.stress_limit < stress_loss {
                issues.push(issue(
                    IssueCode::StressOverLimit,
                    gate,
                    format!(
                        "A gap to {} would lose {}, over your {} stress limit.",
                        usd(stress_exit_price),
                        usd(stress_loss),
                        usd(m.stress_limit)
                    ),
                ));
            }
        }
        Some((code, message)) => issues.push(issue(IssueCode::Gate, Some(code), message)),
        None => {}
    }
    if let Some(low) = i.recent_lows.iter().min() {
        if stop > *low {
            issues.push(issue(
                IssueCode::StopInsideRecentRange,
                None,
                format!(
                    "A stop at {} sits inside the range of the last ten candles. Ordinary noise could trigger it before the thesis plays out.",
                    usd(stop)
                ),
            ));
        }
    }
    if let (Some(v), Some(model)) = (t2, crew_t2) {
        if v < model {
            issues.push(issue(
                IssueCode::Target2BelowModel,
                None,
                format!(
                    "A final target of {} gives up {} of modelled reward.",
                    usd(v),
                    usd(round2(rest * (model - v)))
                ),
            ));
        } else if v > model {
            issues.push(issue(
                IssueCode::Target2BeyondModel,
                None,
                format!(
                    "A final target of {} is beyond the move the model supports. It may not fill before the {} time limit.",
                    usd(v),
                    i.time_limit_label
                ),
            ));
        }
    }
    let blocking = issues.iter().any(|x| x.blocking);

    Ok(PlanPointTerms {
        stop_trigger: round2(stop),
        target2: t2.map(round2),
        planned_loss,
        stress_exit_price,
        stress_loss,
        reward_target1,
        reward_target2,
        reward_rest,
        rest_kind,
        reward_total,
        risk_reward,
        risk_reward_label,
        issues,
        blocking,
        is_crew: stop == crew_stop && t2 == crew_t2,
    })
}

fn lattice(b: &Bounds) -> Vec<Decimal> {
    let n = whole_steps(b.min, b.max, b.step);
    (0..=n).map(|k| round2(b.min + steps(k, b.step))).collect()
}

/// The full grid: stop ascending, then T2 ascending (one point per stop without a final target).
pub fn grid(i: &NegotiationInput) -> Vec<PlanPointTerms> {
    let p = i.proposal;
    let stops = lattice(&stop_bounds(p));
    let t2s: Vec<Option<Decimal>> = match target2_bounds(p) {
        Some(b) => lattice(&b).into_iter().map(Some).collect(),
        None => vec![None],
    };
    stops
        .iter()
        .flat_map(|s| t2s.iter().map(move |t| (*s, *t)))
        .filter_map(|(s, t)| point(i, s, t).ok())
        .collect()
}

/// The proposal's exit policy with the point's stop and final target in place.
pub fn effective_policy(p: &Proposal, t: &PlanPointTerms) -> ExitPolicy {
    let mut e = p.exit_policy.clone();
    e.protective_stop.trigger = t.stop_trigger;
    if let Some(v) = t.target2 {
        e.final_target = Some(FinalTarget {
            trigger_close_gte: v,
        });
    }
    e
}

#[derive(Serialize)]
struct TermsDigestInput<'a> {
    decision_id: &'a str,
    proposal_digest: &'a str,
    mandate_revision: i32,
    #[serde(with = "serde_money2")]
    stop_trigger: Decimal,
    #[serde(with = "serde_money2::option")]
    target2: Option<Decimal>,
    #[serde(with = "serde_money2")]
    planned_loss: Decimal,
    #[serde(with = "serde_money2")]
    stress_exit_price: Decimal,
    #[serde(with = "serde_money2")]
    stress_loss: Decimal,
    issue_codes: Vec<&'static str>,
}

/// `canonical_digest` of {decision_id, proposal_digest, mandate_revision, stop_trigger, target2,
/// planned_loss, stress_exit_price, stress_loss, issue_codes}. Money as 2 dp strings, target2
/// null when absent, issue codes in the point's order.
pub fn terms_digest(
    decision_id: &str,
    proposal_digest: &str,
    mandate_revision: i32,
    t: &PlanPointTerms,
) -> String {
    canonical_digest(&TermsDigestInput {
        decision_id,
        proposal_digest,
        mandate_revision,
        stop_trigger: t.stop_trigger,
        target2: t.target2,
        planned_loss: t.planned_loss,
        stress_exit_price: t.stress_exit_price,
        stress_loss: t.stress_loss,
        issue_codes: t.issues.iter().map(|x| x.code.as_str()).collect(),
    })
}
