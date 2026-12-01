//! BE-MARKET: the scoring source. Without calibration every pair is NO_MODEL_SUPPORT; the fixture
//! implementation reproduces the fixture ranking's scores; a test calibration is supplied here,
//! from the test's own setup, never from production files.
use domain::enums::{FixtureId, RejectionCode};
use rust_decimal_macros::dec;
use std::path::PathBuf;
use storage::research::ResearchData;
use storage::scoring::{
    all_unsupported, score_pairs, Calibration, FixtureScoring, MarketFacts, NoCalibration,
    ScoringSource,
};

fn data() -> ResearchData {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    ResearchData::load(
        &repo.join("fixtures"),
        &repo.join("strategies"),
        FixtureId::EarningsSession,
    )
    .unwrap()
}

fn market_versions() -> Vec<String> {
    vec![
        "event-continuation@4".into(),
        "range-breakout@3".into(),
        "trend-following@5".into(),
    ]
}

#[test]
fn without_calibration_every_market_pair_is_unsupported() {
    let facts = MarketFacts {
        instrument_id: "AAPL".into(),
        spread_bp: dec!(3.70),
        max_spread_bp: dec!(25),
        executable_quote: true,
    };
    let scores = score_pairs(&NoCalibration, &facts, &market_versions());
    assert_eq!(scores.len(), 3);
    assert!(scores
        .iter()
        .all(|s| s.score_bp.is_none() && s.rejection == Some(RejectionCode::NoModelSupport)));
    assert!(all_unsupported(&scores));
    assert_eq!(NoCalibration.label(), "no calibration");
}

#[test]
fn the_fixture_rows_reproduce_the_fixture_ranking() {
    let d = data();
    let (_, ranking, _) = d.rank(&domain::policy::MandatePolicy::default());
    let source = FixtureScoring(&d.fx);
    let mut compared = 0;
    for p in ranking.pairs.iter().filter(|p| p.score_bp.is_some()) {
        let facts = MarketFacts {
            instrument_id: p.input.instrument_id.clone(),
            spread_bp: p.input.spread_bp,
            max_spread_bp: p.input.max_spread_bp,
            executable_quote: p.input.executable_quote,
        };
        let ours = score_pairs(
            &source,
            &facts,
            std::slice::from_ref(&p.input.strategy_version),
        );
        assert_eq!(ours[0].score_bp, p.score_bp, "{:?}", p.input);
        assert_eq!(ours[0].input, p.input);
        compared += 1;
    }
    assert!(compared > 0, "the fixture ranking scored at least one pair");
}

/// TEST-ONLY calibration: labelled, built in the test, never loaded by production code.
struct TestCalibration;

impl ScoringSource for TestCalibration {
    fn label(&self) -> &str {
        "TEST-ONLY calibration"
    }

    fn calibration(&self, _: &str, version: &str) -> Option<Calibration> {
        (version == "range-breakout@3").then_some(Calibration {
            ev_net: Some(dec!(12.00)),
            lower_bound: Some(dec!(3.00)),
            es95: Some(dec!(20.00)),
            model_support: true,
            capacity_ok: true,
            stress_ok: true,
            lambda: dec!(0.10),
            reserved_capital: dec!(1000),
        })
    }
}

#[test]
fn a_supplied_calibration_scores_only_what_it_calibrates() {
    let facts = MarketFacts {
        instrument_id: "AAPL".into(),
        spread_bp: dec!(3.70),
        max_spread_bp: dec!(25),
        executable_quote: true,
    };
    let scores = score_pairs(&TestCalibration, &facts, &market_versions());
    let by = |v: &str| {
        scores
            .iter()
            .find(|s| s.input.strategy_version == v)
            .unwrap()
    };
    assert!(
        by("range-breakout@3").score_bp.is_some(),
        "{:?}",
        by("range-breakout@3")
    );
    assert_eq!(
        by("event-continuation@4").rejection,
        Some(RejectionCode::NoModelSupport)
    );
    assert!(!all_unsupported(&scores));
}
