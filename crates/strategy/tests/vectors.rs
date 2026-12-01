use domain::enums::{FixtureId, RejectionCode, RunVariant};
use domain::ids::{AccountId, MandateId, RunId};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::Value;
use std::path::PathBuf;
use strategy::*;

fn repo(p: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(p)
}

fn fx(id: FixtureId) -> market::SessionFixture {
    market::load_by_id(&repo("fixtures"), id).unwrap()
}

fn vectors() -> Value {
    serde_json::from_str(include_str!("../../../contracts/test-vectors/numeric.json")).unwrap()
}

fn opt(v: &Value) -> Option<Decimal> {
    v.as_str().map(|s| s.parse().unwrap())
}

fn policy() -> ScreenPolicy {
    ScreenPolicy {
        max_spread_bp: dec!(15),
        allowed_symbols: ["KITE", "ORLN", "VLTA", "MRDN"].map(String::from).to_vec(),
        top_k: 3,
    }
}

fn approved() -> Vec<String> {
    load_manifests(&repo("strategies"))
        .unwrap()
        .iter()
        .map(|m| m.strategy_version_id.clone())
        .collect()
}

fn ranked(id: FixtureId) -> Ranking {
    let fx = fx(id);
    let p = policy();
    rank(&fx, &screen(&fx, &p), &p, &approved())
}

#[test]
fn every_scoring_vector() {
    for c in vectors()["scoring"]["cases"].as_array().unwrap() {
        let s = score_pair(&PairInput {
            instrument_id: c["instrument_id"].as_str().unwrap().into(),
            strategy_version: c["strategy_version"].as_str().unwrap().into(),
            ev_net: None,
            lower_bound: opt(&c["lower_bound"]),
            es95: opt(&c["es95"]),
            lambda: opt(&c["lambda"]).unwrap(),
            reserved_capital: opt(&c["reserved_capital"]).unwrap(),
            spread_bp: opt(&c["spread_bp"]).unwrap(),
            max_spread_bp: opt(&c["max_spread_bp"]).unwrap(),
            model_support: true,
            executable_quote: true,
            capacity_ok: true,
            stress_ok: true,
        });
        let e = &c["expect"];
        assert_eq!(s.score_bp, opt(&e["score_bp"]), "{c}");
        assert_eq!(serde_json::to_value(s.state).unwrap(), e["state"], "{c}");
        assert_eq!(
            serde_json::to_value(s.rejection).unwrap(),
            e["rejection_code"],
            "{c}"
        );
    }
}

#[test]
fn each_hard_gate_rejects() {
    let base = ranked(FixtureId::EarningsSession).selected.unwrap().input;
    type Edit = fn(&mut PairInput);
    let cases: [(Edit, RejectionCode); 6] = [
        (
            |i| i.lower_bound = Some(dec!(0)),
            RejectionCode::LowerBoundNotPositive,
        ),
        (|i| i.model_support = false, RejectionCode::NoModelSupport),
        (
            |i| i.executable_quote = false,
            RejectionCode::NoExecutableQuote,
        ),
        (|i| i.capacity_ok = false, RejectionCode::Capacity),
        (|i| i.stress_ok = false, RejectionCode::StressLimit),
        (
            |i| i.reserved_capital = dec!(0),
            RejectionCode::NoModelSupport,
        ),
    ];
    for (edit, code) in cases {
        let mut i = base.clone();
        edit(&mut i);
        let s = score_pair(&i);
        assert_eq!(
            (s.state, s.rejection),
            (CandidateState::Skipped, Some(code))
        );
    }
}

#[test]
fn screen_orders_and_excludes() {
    let fx = fx(FixtureId::EarningsSession);
    let rows = screen(&fx, &policy());
    let ids: Vec<_> = rows.iter().map(|r| r.instrument_id.as_str()).collect();
    assert_eq!(ids, ["SYN:KITE", "SYN:ORLN", "SYN:VLTA", "SYN:MRDN"]);
    assert!(rows[..3]
        .iter()
        .all(|r| r.eligible && r.exclusion.is_none()));
    assert_eq!(rows[3].exclusion, Some(RejectionCode::SpreadLimit));
    let mut p = policy();
    p.allowed_symbols.retain(|s| s != "KITE");
    p.top_k = 1;
    let rows = screen(&fx, &p);
    assert_eq!(rows[0].exclusion, Some(RejectionCode::NotInUniverse));
    assert!(rows[1].eligible);
    assert_eq!(rows[2].exclusion, Some(RejectionCode::Capacity));
}

#[test]
fn ranking_matches_the_vectors() {
    let r = ranked(FixtureId::EarningsSession);
    let v = vectors();
    let s = &v["scoring"];
    let order: Vec<_> = r
        .pairs
        .iter()
        .map(|p| p.input.instrument_id.clone())
        .collect();
    assert_eq!(
        serde_json::to_value(order).unwrap(),
        s["expected_display_order"]
    );
    let e = &s["expected_selected"];
    let sel = r.selected.as_ref().unwrap();
    assert_eq!(
        sel.input.instrument_id,
        e["instrument_id"].as_str().unwrap()
    );
    assert_eq!(
        sel.input.strategy_version,
        e["strategy_version"].as_str().unwrap()
    );
    let up = r.runner_up.as_ref().unwrap();
    assert_eq!(
        up.input.instrument_id,
        e["runner_up"]["instrument_id"].as_str().unwrap()
    );
    assert_eq!(up.score_bp, opt(&e["runner_up"]["score_bp"]));
    assert_eq!(r.strongest_rejection, Some(RejectionCode::ScoreNotPositive));
    assert_eq!(r.scorer_version, "scorer@1");
    assert_eq!(r.ranking_id, domain::digest::canonical_digest(&r.pairs));
    assert_eq!(r, ranked(FixtureId::EarningsSession));
}

#[test]
fn wide_spread_selects_nothing() {
    let r = ranked(FixtureId::WideSpreadSession);
    assert!(r.selected.is_none() && r.runner_up.is_none());
    assert_eq!(r.pairs.len(), 4);
    assert!(r
        .pairs
        .iter()
        .all(|p| p.score_bp.is_none() && p.rejection == Some(RejectionCode::SpreadLimit)));
    assert_eq!(r.strongest_rejection, Some(RejectionCode::SpreadLimit));
}

#[test]
fn candidate_copy_is_verbatim() {
    let fx = fx(FixtureId::EarningsSession);
    assert_eq!(
        candidate_why(&fx, "SYN:VLTA"),
        "Tail-loss penalty exceeds the lower bound on mean payoff."
    );
    assert_eq!(candidate_why(&fx, "SYN:X"), "");
}

#[test]
fn manifest_digests_verify_and_tampering_fails() {
    let m = load_manifests(&repo("strategies")).unwrap();
    let ids: Vec<_> = m.iter().map(|m| m.strategy_version_id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "event-continuation@3",
            "event-continuation@5",
            "range-breakout@2",
            "trend-following@4"
        ]
    );
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir(tmp.path().join("x")).unwrap();
    let text = std::fs::read_to_string(repo("strategies/event-continuation/manifest.json"))
        .unwrap()
        .replace("\"sizing_ceiling_qty\": 500", "\"sizing_ceiling_qty\": 501");
    std::fs::write(tmp.path().join("x/manifest.json"), text).unwrap();
    assert!(matches!(
        load_manifests(tmp.path()),
        Err(StrategyError::Digest(_))
    ));
    assert!(load_manifests(&tmp.path().join("missing")).is_err());
}

#[test]
fn baseline_proposal_reproduces_the_worked_example() {
    let fx = fx(FixtureId::EarningsSession);
    let manifests = load_manifests(&repo("strategies")).unwrap();
    let lite = StrategyManifestLite::from(&manifests[0]);
    let ranking = ranked(FixtureId::EarningsSession);
    let input = sizing_input_for(&fx, &lite, dec!(2050), dec!(25), dec!(1.00));
    let sizing = risk::size_long(&input).unwrap();
    assert_eq!((sizing.quantity, sizing.stress_loss), (40, dec!(46.60)));
    let snapshot = market::freeze(&fx, fx.decision_cutoff, &[]);
    let ctx = BaselineContext {
        fx: &fx,
        manifest: &lite,
        ranking: &ranking,
        sizing: &sizing,
        run_id: RunId::new_v4(),
        account_id: AccountId::new_v4(),
        mandate_id: MandateId::new_v4(),
        mandate_revision: 1,
        policy_digest: "sha256:p".into(),
        snapshot: &snapshot,
        variant: RunVariant::Baseline,
        expected_model_cost: dec!(0),
    };
    let p = build_proposal(&ctx).unwrap();
    assert_eq!((p.symbol.as_str(), p.quantity), ("KITE", 40));
    assert_eq!(p.limit_price, dec!(50.05));
    assert_eq!(p.fee_reserve, dec!(1.00));
    assert_eq!(p.cash_reservation, dec!(2003.00));
    assert_eq!(p.planned_loss, dec!(24.80));
    assert_eq!(p.score_bp, dec!(18.00));
    assert_eq!(p.runner_up.as_ref().unwrap().instrument_id, "SYN:ORLN");
    assert_eq!(p.evidence_refs, ["E-14@1"]);
    assert_eq!(p.decided_at, fx.decided_at());
    assert_eq!(p.expires_at, fx.expires_at());
    assert_eq!(p.snapshot_digest, snapshot.digest);

    let mut other = lite.clone();
    other.id = "range-breakout@2".into();
    assert!(build_proposal(&BaselineContext {
        manifest: &other,
        policy_digest: ctx.policy_digest.clone(),
        ..ctx
    })
    .is_err());
    // Target 2: carried into the proposal when there is a remainder (40 - 25 = 15) ...
    let mut t2 = lite.clone();
    t2.exit_policy.final_target = Some(domain::proposal::FinalTarget {
        trigger_close_gte: dec!(51.10),
    });
    let p2 = build_proposal(&BaselineContext {
        manifest: &t2,
        policy_digest: ctx.policy_digest.clone(),
        ..ctx
    })
    .unwrap();
    assert_eq!(p2.exit_policy.final_target, t2.exit_policy.final_target);
    // ... and refused when the scale-out would sell every sized share.
    let mut all = t2.clone();
    all.exit_policy.scale_out.quantity = 40;
    match build_proposal(&BaselineContext {
        manifest: &all,
        policy_digest: ctx.policy_digest.clone(),
        ..ctx
    }) {
        Err(StrategyError::Invalid(m)) => {
            assert!(m.contains(strategy::FINAL_TARGET_NEEDS_REMAINDER), "{m}")
        }
        other => panic!("expected Invalid, got {other:?}"),
    }
    let wide = ranked(FixtureId::WideSpreadSession);
    let none = BaselineContext {
        ranking: &wide,
        fx: &fx,
        manifest: &lite,
        sizing: &sizing,
        run_id: RunId::new_v4(),
        account_id: AccountId::new_v4(),
        mandate_id: MandateId::new_v4(),
        mandate_revision: 1,
        policy_digest: String::new(),
        snapshot: &snapshot,
        variant: RunVariant::Baseline,
        expected_model_cost: dec!(0),
    };
    assert!(matches!(
        build_proposal(&none),
        Err(StrategyError::NoEligible)
    ));
}
