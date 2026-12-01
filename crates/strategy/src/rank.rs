//! Owner: task A. Stage 2 pair scoring.
use crate::screen::{ScreenPolicy, ScreenRow};
use domain::digest::canonical_digest;
use domain::enums::RejectionCode;
use domain::fixture::SessionFixture;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

const SCORER_VERSION: &str = "scorer@1";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PairInput {
    pub instrument_id: String,
    pub strategy_version: String,
    pub ev_net: Option<Decimal>,
    pub lower_bound: Option<Decimal>,
    pub es95: Option<Decimal>,
    pub lambda: Decimal,
    pub reserved_capital: Decimal,
    pub spread_bp: Decimal,
    pub max_spread_bp: Decimal,
    pub model_support: bool,
    pub executable_quote: bool,
    pub capacity_ok: bool,
    pub stress_ok: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CandidateState {
    Eligible,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PairScore {
    pub input: PairInput,
    pub score_bp: Option<Decimal>,
    pub state: CandidateState,
    pub rejection: Option<RejectionCode>,
}

/// numeric.json#scoring
pub fn score_pair(i: &PairInput) -> PairScore {
    let skipped = |score_bp, code| PairScore {
        input: i.clone(),
        score_bp,
        state: CandidateState::Skipped,
        rejection: Some(code),
    };
    // Gates without which no score is computed.
    if i.spread_bp > i.max_spread_bp {
        return skipped(None, RejectionCode::SpreadLimit);
    }
    if !i.model_support {
        return skipped(None, RejectionCode::NoModelSupport);
    }
    if !i.executable_quote {
        return skipped(None, RejectionCode::NoExecutableQuote);
    }
    let (Some(lower), Some(es95)) = (i.lower_bound, i.es95) else {
        return skipped(None, RejectionCode::NoModelSupport);
    };
    let score = i
        .lambda
        .checked_mul(es95)
        .and_then(|penalty| lower.checked_sub(penalty))
        .and_then(|v| v.checked_mul(Decimal::from(10_000)))
        .filter(|_| i.reserved_capital > Decimal::ZERO)
        .and_then(|v| v.checked_div(i.reserved_capital))
        .map(|v| v.round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven));
    let Some(score) = score else {
        return skipped(None, RejectionCode::NoModelSupport);
    };
    let rejection = if lower <= Decimal::ZERO {
        RejectionCode::LowerBoundNotPositive
    } else if score <= Decimal::ZERO {
        RejectionCode::ScoreNotPositive
    } else if !i.capacity_ok {
        RejectionCode::Capacity
    } else if !i.stress_ok {
        RejectionCode::StressLimit
    } else {
        return PairScore {
            input: i.clone(),
            score_bp: Some(score),
            state: CandidateState::Eligible,
            rejection: None,
        };
    };
    skipped(Some(score), rejection)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ranking {
    /// Canonical digest of `pairs`.
    pub ranking_id: String,
    /// "scorer@1"
    pub scorer_version: String,
    /// Display order.
    pub pairs: Vec<PairScore>,
    pub selected: Option<PairScore>,
    pub runner_up: Option<PairScore>,
    pub strongest_rejection: Option<RejectionCode>,
}

pub fn rank(
    fx: &SessionFixture,
    screen: &[ScreenRow],
    p: &ScreenPolicy,
    approved: &[String],
) -> Ranking {
    // Scored in screen order, so the stable sort below keeps excluded pairs in that order.
    let mut groups: Vec<Vec<PairScore>> = screen
        .iter()
        .map(|row| {
            let mut pairs: Vec<PairScore> = fx
                .pairs
                .rows
                .iter()
                .filter(|r| r.instrument_id == row.instrument_id)
                .map(|r| {
                    let quote = market::quote_at_decision(fx, &r.instrument_id);
                    let mut pair = score_pair(&PairInput {
                        instrument_id: r.instrument_id.clone(),
                        strategy_version: r.strategy_version.clone(),
                        ev_net: r.ev_net,
                        lower_bound: r.lower_bound,
                        es95: r.es95,
                        lambda: fx.pairs.lambda,
                        reserved_capital: fx.pairs.reserved_capital,
                        spread_bp: row.spread_bp,
                        max_spread_bp: p.max_spread_bp,
                        model_support: r.model_support,
                        executable_quote: quote.is_some_and(|q| {
                            q.bid > Decimal::ZERO
                                && q.ask >= q.bid
                                && q.bid_size > 0
                                && q.ask_size > 0
                        }),
                        capacity_ok: r.capacity_ok,
                        stress_ok: r.stress_ok,
                    });
                    // An instrument or strategy outside the shortlist is never scored.
                    let excluded = row.exclusion.or_else(|| {
                        (!approved.contains(&r.strategy_version))
                            .then_some(RejectionCode::NotInUniverse)
                    });
                    if let Some(code) = excluded {
                        pair.score_bp = None;
                        pair.state = CandidateState::Skipped;
                        pair.rejection = Some(code);
                    }
                    pair
                })
                .collect();
            pairs.sort_by(display_order);
            pairs
        })
        .filter(|g| !g.is_empty())
        .collect();
    groups.sort_by(|a, b| display_order(&a[0], &b[0]));
    let pairs: Vec<PairScore> = groups.into_iter().flatten().collect();
    // Eligible pairs of different instruments can interleave, so rank them across groups.
    let mut eligible: Vec<&PairScore> = pairs
        .iter()
        .filter(|p| p.state == CandidateState::Eligible)
        .collect();
    eligible.sort_by(|a, b| display_order(a, b));
    let selected = eligible.first().map(|p| (*p).clone());
    let runner_up = eligible.get(1).map(|p| (*p).clone());
    let strongest_rejection = pairs
        .iter()
        .filter(|p| p.state == CandidateState::Skipped)
        .min_by(|a, b| display_order(a, b))
        .and_then(|p| p.rejection);
    Ranking {
        ranking_id: canonical_digest(&pairs),
        scorer_version: SCORER_VERSION.to_string(),
        pairs,
        selected,
        runner_up,
        strongest_rejection,
    }
}

/// Eligible by score desc, then scored-but-skipped by score desc, then unscored (equal here, so a
/// stable sort keeps screen order). Ties: lower es95, then strategy version id.
fn display_order(a: &PairScore, b: &PairScore) -> Ordering {
    let class = |p: &PairScore| match (p.state, p.score_bp) {
        (CandidateState::Eligible, _) => 0,
        (CandidateState::Skipped, Some(_)) => 1,
        (CandidateState::Skipped, None) => 2,
    };
    class(a).cmp(&class(b)).then_with(|| {
        if a.score_bp.is_none() {
            return Ordering::Equal;
        }
        b.score_bp
            .cmp(&a.score_bp)
            .then_with(|| a.input.es95.cmp(&b.input.es95))
            .then_with(|| a.input.strategy_version.cmp(&b.input.strategy_version))
    })
}

/// Fixture `candidate_copy` text.
pub fn candidate_why(fx: &SessionFixture, instrument_id: &str) -> String {
    fx.candidate_copy_entries()
        .find(|(id, _)| *id == instrument_id)
        .map(|(_, why)| why.to_string())
        .unwrap_or_default()
}

/// Candidate text stating what the gates decided for `pair` within `ranking`.
pub fn why_for(fx: &SessionFixture, ranking: &Ranking, pair: &PairScore) -> String {
    let text = match pair.rejection {
        None => return eligible_why(fx, ranking, pair),
        Some(RejectionCode::SpreadLimit) => {
            return format!(
                "Observed spread of {} bp exceeds the {} bp mandate limit.",
                pair.input.spread_bp.normalize(),
                pair.input.max_spread_bp.normalize()
            )
        }
        Some(RejectionCode::ScoreNotPositive) => {
            "Tail-loss penalty exceeds the lower bound on mean payoff."
        }
        Some(RejectionCode::LowerBoundNotPositive) => {
            "The lower bound on mean payoff is not positive."
        }
        Some(RejectionCode::NoModelSupport) => "No calibrated model supports this pair.",
        Some(RejectionCode::NoExecutableQuote) => {
            "No executable two-sided quote at the decision time."
        }
        Some(RejectionCode::NotInUniverse) => "Outside the approved universe.",
        Some(RejectionCode::Warmup) => "Not enough history to warm up the strategy features.",
        Some(RejectionCode::Capacity) => "Beyond the shortlist or capacity limit.",
        Some(RejectionCode::StressLimit) => "The stress scenario exceeds the stress limit.",
    };
    text.to_string()
}

fn eligible_why(fx: &SessionFixture, ranking: &Ranking, pair: &PairScore) -> String {
    // Instruments in placing order; `ranking.pairs` lists the eligible ones first, best first.
    let mut placed: Vec<&PairScore> = Vec::new();
    for p in &ranking.pairs {
        if p.state == CandidateState::Eligible
            && placed
                .iter()
                .all(|q| q.input.instrument_id != p.input.instrument_id)
        {
            placed.push(p);
        }
    }
    let place = placed
        .iter()
        .position(|p| p.input.instrument_id == pair.input.instrument_id)
        .unwrap_or_default();
    if place == 0 {
        let released = fx.evidence.iter().any(|e| {
            e.instrument_id.as_deref() == Some(pair.input.instrument_id.as_str())
                && e.known_at <= fx.decision_cutoff
                && e.syndicated_of.is_none()
                && e.payload["category"] != "commentary"
        });
        return if released {
            "A confirmed issuer release and executable spread cleared the strategy gates."
        } else {
            "An executable spread cleared the strategy gates."
        }
        .to_string();
    }
    let lead = if pair.input.strategy_version.starts_with("range-breakout@") {
        "Volume confirmed the breakout."
    } else {
        "The pair cleared the strategy gates."
    };
    let smaller = placed
        .first()
        .is_some_and(|top| pair.input.lower_bound < top.input.lower_bound);
    let reason = if smaller {
        "A smaller conservative payoff"
    } else {
        "A lower risk-adjusted score"
    };
    let ordinal = match place {
        1 => "second".to_string(),
        2 => "third".to_string(),
        n => format!("number {}", n + 1),
    };
    format!("{lead} {reason} places it {ordinal}.")
}
