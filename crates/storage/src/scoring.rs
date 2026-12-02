//! Owner: BE-MARKET. Where a pair's calibrated statistics come from.
//!
//! `strategy::score_pair` needs a calibrated expectancy (`ev_net`, its lower bound, tail risk
//! `es95`) and a model-support flag. Fixture sessions carry those numbers in their pair rows
//! (`FixtureScoring`). Real symbols are scored from the tenant's stored calibrations: the Market
//! default is `StoredOrNone`, which makes the run load them (`calibration::load_for_run`, per run,
//! inside the run's transaction). With none usable the fallback is exactly `NoCalibration`: every
//! pair is skipped with `NO_MODEL_SUPPORT` and the run abstains, visibly. No score is ever
//! invented, and fixture numbers are never copied onto real symbols. Tests may supply their own
//! clearly labelled calibration through `ScoringSource`.
use domain::enums::RejectionCode;
use domain::fixture::SessionFixture;
use rust_decimal::Decimal;
use strategy::{score_pair, PairInput, PairScore};

/// Calibrated statistics of one (instrument, strategy version) pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Calibration {
    pub ev_net: Option<Decimal>,
    pub lower_bound: Option<Decimal>,
    pub es95: Option<Decimal>,
    pub model_support: bool,
    pub capacity_ok: bool,
    pub stress_ok: bool,
    pub lambda: Decimal,
    pub reserved_capital: Decimal,
}

pub trait ScoringSource: Send + Sync {
    /// Shown in the transcript ("no calibration", "fixture pair rows", ...).
    fn label(&self) -> &str;
    fn calibration(&self, instrument_id: &str, strategy_version: &str) -> Option<Calibration>;
    /// True: the Market run loads the tenant's stored calibrations and scores from them; this
    /// source then only supplies the fallback (no calibration). Defaulted, so every existing
    /// implementation keeps compiling (market calibration 7.1).
    fn defers_to_stored(&self) -> bool {
        false
    }
}

/// Production default: stored calibrations when the tenant has usable ones, otherwise exactly
/// `NoCalibration`. `market_runs::start_in_tx` acts on `defers_to_stored`.
#[derive(Debug, Clone, Copy, Default)]
pub struct StoredOrNone;

impl ScoringSource for StoredOrNone {
    fn label(&self) -> &str {
        "no calibration"
    }

    fn calibration(&self, _: &str, _: &str) -> Option<Calibration> {
        None
    }

    fn defers_to_stored(&self) -> bool {
        true
    }
}

/// The Market default: no calibrated model exists for real symbols.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoCalibration;

impl ScoringSource for NoCalibration {
    fn label(&self) -> &str {
        "no calibration"
    }

    fn calibration(&self, _: &str, _: &str) -> Option<Calibration> {
        None
    }
}

/// The fixture session's own pair rows (what `strategy::rank` reads for fixture runs).
pub struct FixtureScoring<'a>(pub &'a SessionFixture);

impl ScoringSource for FixtureScoring<'_> {
    fn label(&self) -> &str {
        "fixture pair rows"
    }

    fn calibration(&self, instrument_id: &str, strategy_version: &str) -> Option<Calibration> {
        let fx = self.0;
        fx.pairs
            .rows
            .iter()
            .find(|r| r.instrument_id == instrument_id && r.strategy_version == strategy_version)
            .map(|r| Calibration {
                ev_net: r.ev_net,
                lower_bound: r.lower_bound,
                es95: r.es95,
                model_support: r.model_support,
                capacity_ok: r.capacity_ok,
                stress_ok: r.stress_ok,
                lambda: fx.pairs.lambda,
                reserved_capital: fx.pairs.reserved_capital,
            })
    }
}

/// Market facts of the instrument at the decision time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarketFacts {
    pub instrument_id: String,
    pub spread_bp: Decimal,
    pub max_spread_bp: Decimal,
    pub executable_quote: bool,
}

/// Scores every `(instrument, version)` pair through `source`. A pair without a calibration is
/// skipped with `NO_MODEL_SUPPORT` by `strategy::score_pair` itself (no statistics, no support).
pub fn score_pairs(
    source: &dyn ScoringSource,
    facts: &MarketFacts,
    versions: &[String],
) -> Vec<PairScore> {
    versions
        .iter()
        .map(|version| {
            let c = source.calibration(&facts.instrument_id, version);
            score_pair(&PairInput {
                instrument_id: facts.instrument_id.clone(),
                strategy_version: version.clone(),
                ev_net: c.as_ref().and_then(|c| c.ev_net),
                lower_bound: c.as_ref().and_then(|c| c.lower_bound),
                es95: c.as_ref().and_then(|c| c.es95),
                lambda: c.as_ref().map_or(Decimal::ZERO, |c| c.lambda),
                reserved_capital: c.as_ref().map_or(Decimal::ZERO, |c| c.reserved_capital),
                spread_bp: facts.spread_bp,
                max_spread_bp: facts.max_spread_bp,
                model_support: c.as_ref().is_some_and(|c| c.model_support),
                executable_quote: facts.executable_quote,
                capacity_ok: c.as_ref().is_some_and(|c| c.capacity_ok),
                stress_ok: c.as_ref().is_some_and(|c| c.stress_ok),
            })
        })
        .collect()
}

/// True when no pair could be scored for lack of a calibrated model: the abstention reason a
/// Market run reports.
pub fn all_unsupported(scores: &[PairScore]) -> bool {
    !scores.is_empty()
        && scores
            .iter()
            .all(|s| s.rejection == Some(RejectionCode::NoModelSupport))
}
