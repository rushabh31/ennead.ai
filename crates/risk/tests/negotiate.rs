//! risk::negotiate against contracts/test-vectors/plan-negotiation.json (A-data-contracts §4.2,
//! §5.1). Every test name starts with `negotiate_` so `cargo test -p risk negotiate` runs them.
use domain::enums::{Authority, Environment, GateCode};
use domain::proposal::Proposal;
use risk::negotiate::{
    effective_policy, grid, point, stop_bounds, target2_bounds, terms_digest, Bounds, IssueCode,
    NegotiateError, NegotiationInput, PlanField, PlanPointTerms, RestKind,
};
use risk::{evaluate_gates, GateContext, GateMandate};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{json, Value};

fn vector() -> Value {
    serde_json::from_str(include_str!(
        "../../../contracts/test-vectors/plan-negotiation.json"
    ))
    .unwrap()
}

fn d(v: &Value) -> Decimal {
    v.as_str().unwrap().parse().unwrap()
}

fn od(v: &Value) -> Option<Decimal> {
    if v.is_null() {
        None
    } else {
        Some(d(v))
    }
}

/// A full `Proposal` with the vector's seven fields overlaid (the vector carries only those).
fn proposal(with_t2: bool) -> Proposal {
    let v = vector();
    let p = &v["inputs"]["proposal"];
    let mut exit = p["exit_policy"].clone();
    if !with_t2 {
        exit.as_object_mut().unwrap().remove("final_target");
    }
    serde_json::from_value(json!({
        "schema_version": 1,
        "run_id": "00000000-0000-4000-8000-000000000101",
        "account_id": "00000000-0000-4000-8000-000000000102",
        "environment": "paper",
        "mandate_id": "00000000-0000-4000-8000-000000000103",
        "mandate_revision": 1,
        "policy_digest": "sha256:00",
        "instrument_id": "SYN:KITE",
        "symbol": "KITE",
        "side": "buy",
        "order_type": "limit",
        "quantity": p["quantity"],
        "limit_price": p["limit_price"],
        "stop_trigger": p["stop_trigger"],
        "fee_reserve": "1.20",
        "cash_reservation": "2003.20",
        "planned_loss": p["planned_loss"],
        "stress_exit_price": p["stress_exit_price"],
        "stress_loss": p["stress_loss"],
        "expected_model_cost": "0.84",
        "currency": "USD",
        "strategy_version": "event-continuation@5",
        "strategy_digest": "sha256:01",
        "snapshot_id": "snap",
        "snapshot_digest": "sha256:02",
        "score_bp": "18.00",
        "runner_up": null,
        "evidence_refs": [],
        "decided_at": "2026-11-20T15:10:00Z",
        "expires_at": "2026-11-20T15:15:00Z",
        "exit_policy": exit,
        "variant": "full_team"
    }))
    .unwrap()
}

/// Every gate passes except what the vector's three limits decide.
fn gate_ctx() -> GateContext {
    let v = vector();
    let m = &v["inputs"]["mandate"];
    GateContext {
        mandate: GateMandate {
            paused: false,
            authority: Authority::Review,
            strategies: vec!["event-continuation@5".into()],
            capital: dec!(5000.00),
            planned_loss: d(&m["planned_loss"]),
            stress_limit: d(&m["stress_limit"]),
            daily_loss: d(&m["daily_loss"]),
            daily_model_budget: dec!(5.00),
        },
        account_available: dec!(10000.00),
        account_paused: false,
        environment: Environment::Paper,
        live_ready: false,
        outstanding_order: false,
        strategy: "event-continuation@5".into(),
        cash_reservation: dec!(2003.20),
        planned_loss_at_stop: dec!(24.80),
        stress_loss: dec!(46.60),
        expected_model_cost: dec!(0.84),
    }
}

/// Lows of fixture bars 1..10 (earnings-session bars, shared by the t2 fixture).
fn recent_lows() -> Vec<Decimal> {
    let v: Value = serde_json::from_str(include_str!(
        "../../../contracts/test-vectors/earnings-session.json"
    ))
    .unwrap();
    v["bars"]["rows"].as_array().unwrap()[1..=10]
        .iter()
        .map(|r| d(&r[3]))
        .collect()
}

struct Fx {
    p: Proposal,
    g: GateContext,
    lows: Vec<Decimal>,
    label: String,
    entry: Decimal,
}

impl Fx {
    fn new(with_t2: bool) -> Fx {
        let v = vector();
        Fx {
            p: proposal(with_t2),
            g: gate_ctx(),
            lows: recent_lows(),
            label: v["inputs"]["time_limit_label"].as_str().unwrap().into(),
            entry: d(&v["inputs"]["entry_ref"]),
        }
    }
    fn input(&self) -> NegotiationInput<'_> {
        NegotiationInput {
            proposal: &self.p,
            gate_ctx: &self.g,
            recent_lows: &self.lows,
            entry_ref: self.entry,
            time_limit_label: &self.label,
        }
    }
}

fn bounds_json(b: &Bounds) -> Value {
    serde_json::to_value(b).unwrap()
}

/// The vector's point minus `terms_digest` (pinned from the implementation, see below).
fn without_digest(v: &Value) -> Value {
    let mut v = v.clone();
    v.as_object_mut().unwrap().remove("terms_digest");
    v
}

#[test]
fn negotiate_recent_range_low_is_49_54() {
    let lows = recent_lows();
    assert_eq!(lows.len(), 10);
    assert_eq!(
        lows.iter().min().copied(),
        Some(d(&vector()["inputs"]["recent_range_low"]))
    );
    assert_eq!(lows.iter().min().copied(), Some(dec!(49.54)));
}

#[test]
fn negotiate_bounds_match_vector() {
    let v = vector();
    let p = proposal(true);
    assert_eq!(bounds_json(&stop_bounds(&p)), v["bounds"]["stop"]);
    assert_eq!(
        bounds_json(&target2_bounds(&p).unwrap()),
        v["bounds"]["target2"]
    );
    assert_eq!(target2_bounds(&proposal(false)), None);
    assert_eq!(
        stop_bounds(&p),
        Bounds {
            min: dec!(49.35),
            max: dec!(49.95),
            step: dec!(0.05)
        }
    );
}

#[test]
fn negotiate_grid_matches_every_vector_point() {
    let v = vector();
    let fx = Fx::new(true);
    let g = grid(&fx.input());
    let expect = v["points"].as_array().unwrap();
    assert_eq!(g.len(), 104);
    assert_eq!(expect.len(), 104);
    for (got, want) in g.iter().zip(expect) {
        assert_eq!(
            serde_json::to_value(got).unwrap(),
            without_digest(want),
            "point {} / {}",
            got.stop_trigger,
            got.target2.unwrap()
        );
    }
    // Stop ascending, then T2 ascending; 13 × 8.
    let stops: std::collections::BTreeSet<_> = g.iter().map(|p| p.stop_trigger).collect();
    let t2s: std::collections::BTreeSet<_> = g.iter().map(|p| p.target2.unwrap()).collect();
    assert_eq!(stops.len(), 13);
    assert_eq!(t2s.len(), 8);
    assert!(g
        .windows(2)
        .all(|w| (w[0].stop_trigger, w[0].target2) < (w[1].stop_trigger, w[1].target2)));
    assert_eq!(g.iter().filter(|p| p.is_crew).count(), 1);
}

#[test]
fn negotiate_crew_point_golden() {
    let v = vector();
    let fx = Fx::new(true);
    let c = point(&fx.input(), dec!(49.50), Some(dec!(51.10))).unwrap();
    assert_eq!(
        serde_json::to_value(&c).unwrap(),
        without_digest(&v["crew"])
    );
    assert_eq!(c.planned_loss, dec!(24.80));
    assert_eq!(c.stress_exit_price, dec!(48.90));
    assert_eq!(c.stress_loss, dec!(46.60));
    assert_eq!(c.reward_target1, dec!(18.00));
    assert_eq!(c.reward_target2, Some(dec!(16.05)));
    assert_eq!(c.reward_rest, Some(dec!(16.05)));
    assert_eq!(c.rest_kind, RestKind::Target2);
    assert_eq!(c.reward_total, dec!(34.05));
    assert_eq!(c.risk_reward, "1.4");
    assert_eq!(c.risk_reward_label, "1.4 to 1");
    assert!(c.is_crew && !c.blocking && c.issues.is_empty());
}

#[test]
fn negotiate_lowest_stop_and_loss_limit() {
    let fx = Fx::new(true);
    let p = point(&fx.input(), dec!(49.35), Some(dec!(51.10))).unwrap();
    assert_eq!(
        (p.planned_loss, p.stress_exit_price, p.stress_loss),
        (dec!(30.80), dec!(48.75), dec!(52.60))
    );
    // 49.45: planned 26.80 > 25.00, stress 50.60 <= 55.00.
    let p = point(&fx.input(), dec!(49.45), Some(dec!(51.10))).unwrap();
    let codes: Vec<_> = p.issues.iter().map(|i| i.code).collect();
    assert_eq!(codes, vec![IssueCode::PlannedLossOverLimit]);
    let i = &p.issues[0];
    assert_eq!(
        (i.role, i.blocking, i.gate),
        (6, true, Some(GateCode::LossLimit))
    );
    assert_eq!(
        i.text,
        "A stop at $49.45 means a planned loss of $26.80, over your $25.00 per-trade limit. This cannot be sent."
    );
    assert!(p.blocking);
}

#[test]
fn negotiate_stress_and_daily_split() {
    let mut fx = Fx::new(true);
    fx.g.mandate.planned_loss = dec!(100.00);
    fx.g.mandate.stress_limit = dec!(50.00);
    fx.g.mandate.daily_loss = dec!(26.00);
    let p = point(&fx.input(), dec!(49.40), Some(dec!(51.10))).unwrap();
    // planned 28.80 > daily 26.00; stress 50.60 > 50.00.
    let got: Vec<_> = p
        .issues
        .iter()
        .map(|i| (i.code, i.role, i.blocking, i.gate, i.text.as_str()))
        .collect();
    assert_eq!(
        got,
        vec![
            (
                IssueCode::DailyLossOverLimit,
                6,
                true,
                Some(GateCode::LossLimit),
                "A stop at $49.40 means a planned loss of $28.80, over your $26.00 daily loss ceiling. This cannot be sent."
            ),
            (
                IssueCode::StressOverLimit,
                5,
                true,
                Some(GateCode::LossLimit),
                "A gap to $48.80 would lose $50.60, over your $50.00 stress limit."
            ),
        ]
    );
}

#[test]
fn negotiate_other_gate_failure_is_gate_issue() {
    let mut fx = Fx::new(true);
    fx.g.mandate.paused = true;
    let p = point(&fx.input(), dec!(49.35), Some(dec!(51.10))).unwrap();
    // evaluate_gates reports only the first failure: the paused mandate.
    assert_eq!(p.issues.len(), 1);
    let i = &p.issues[0];
    assert_eq!(i.code, IssueCode::Gate);
    assert_eq!((i.role, i.blocking), (6, true));
    assert_eq!(i.gate, Some(GateCode::MandatePaused));
    assert_eq!(
        i.text,
        GateCode::MandatePaused.message(Some(dec!(2003.20)), None)
    );
    assert!(p.blocking);
}

#[test]
fn negotiate_advisories_texts() {
    let fx = Fx::new(true);
    // 49.60 sits above the 49.54 low (the recorded deviation from the mock's 49.60 threshold).
    let p = point(&fx.input(), dec!(49.60), Some(dec!(51.10))).unwrap();
    assert_eq!(p.issues.len(), 1);
    let i = &p.issues[0];
    assert_eq!(
        (i.code, i.role, i.blocking, i.gate),
        (IssueCode::StopInsideRecentRange, 2, false, None)
    );
    assert_eq!(
        i.text,
        "A stop at $49.60 sits inside the range of the last ten candles. Ordinary noise could trigger it before the thesis plays out."
    );
    assert!(!p.blocking);
    // 49.50 does not.
    assert!(point(&fx.input(), dec!(49.50), Some(dec!(51.10)))
        .unwrap()
        .issues
        .is_empty());

    let below = point(&fx.input(), dec!(49.50), Some(dec!(50.90))).unwrap();
    assert_eq!(below.issues.len(), 1);
    assert_eq!(below.issues[0].code, IssueCode::Target2BelowModel);
    assert_eq!((below.issues[0].role, below.issues[0].blocking), (3, false));
    assert_eq!(
        below.issues[0].text,
        "A final target of $50.90 gives up $3.00 of modelled reward."
    );
    let beyond = point(&fx.input(), dec!(49.50), Some(dec!(51.15))).unwrap();
    assert_eq!(beyond.issues[0].code, IssueCode::Target2BeyondModel);
    assert_eq!(
        beyond.issues[0].text,
        "A final target of $51.15 is beyond the move the model supports. It may not fill before the 10:23 ET time limit."
    );
    // No lows: no range advisory.
    let mut fx = Fx::new(true);
    fx.lows.clear();
    assert!(point(&fx.input(), dec!(49.95), Some(dec!(51.10)))
        .unwrap()
        .issues
        .is_empty());
}

#[test]
fn negotiate_off_grid_vectors_error_never_clamp() {
    let v = vector();
    let fx = Fx::new(true);
    for case in v["off_grid"].as_array().unwrap() {
        let o = &case["plan_override"];
        let err = point(&fx.input(), d(&o["stop_trigger"]), od(&o["target2"])).unwrap_err();
        let field = match &err {
            NegotiateError::OffGrid { field, .. } | NegotiateError::OutOfBounds { field, .. } => {
                *field
            }
            e => panic!("unexpected {e:?}"),
        };
        assert_eq!(
            format!("plan_override.{field}"),
            case["expect"]["field"].as_str().unwrap(),
            "{case}"
        );
    }
    assert!(matches!(
        point(&fx.input(), dec!(49.52), Some(dec!(51.10))),
        Err(NegotiateError::OffGrid {
            field: PlanField::StopTrigger,
            ..
        })
    ));
    assert!(matches!(
        point(&fx.input(), dec!(49.30), Some(dec!(51.10))),
        Err(NegotiateError::OutOfBounds {
            field: PlanField::StopTrigger,
            ..
        })
    ));
    assert!(matches!(
        point(&fx.input(), dec!(49.50), Some(dec!(51.12))),
        Err(NegotiateError::OffGrid {
            field: PlanField::Target2,
            ..
        })
    ));
    assert!(matches!(
        point(&fx.input(), dec!(49.50), Some(dec!(51.30))),
        Err(NegotiateError::OutOfBounds {
            field: PlanField::Target2,
            ..
        })
    ));
    // stop >= limit is out of bounds.
    assert!(matches!(
        point(&fx.input(), dec!(50.05), Some(dec!(51.10))),
        Err(NegotiateError::OutOfBounds { .. })
    ));
    // An absent T2 means the crew target; a T2 is refused without a final target.
    assert_eq!(
        point(&fx.input(), dec!(49.55), None),
        point(&fx.input(), dec!(49.55), Some(dec!(51.10)))
    );
    assert!(point(&fx.input(), dec!(49.50), None).unwrap().is_crew);
    let nt = Fx::new(false);
    assert_eq!(
        point(&nt.input(), dec!(49.50), Some(dec!(51.10))),
        Err(NegotiateError::NoFinalTarget)
    );
}

#[test]
fn negotiate_no_final_target() {
    let v = vector();
    let nft = &v["no_final_target"];
    let fx = Fx::new(false);
    let g = grid(&fx.input());
    assert_eq!(g.len() as u64, nft["points"].as_u64().unwrap());
    assert!(g.iter().all(|p| p.target2.is_none()
        && p.reward_target2.is_none()
        && p.rest_kind == RestKind::TrailingExit));
    let c: &PlanPointTerms = g.iter().find(|p| p.is_crew).unwrap();
    let got = serde_json::to_value(c).unwrap();
    for (k, want) in nft["crew"].as_object().unwrap() {
        assert_eq!(&got[k], want, "{k}");
    }
    assert!(nft["bounds_target2"].is_null());
}

#[test]
fn negotiate_under_one_to_one_label() {
    // No T2: 49.45 gives 26.55 / 26.80 = 0.99 → below 1.0 even though it rounds to "1.0".
    let fx = Fx::new(false);
    let p = point(&fx.input(), dec!(49.45), None).unwrap();
    assert_eq!(p.reward_total, dec!(26.55));
    assert_eq!(p.planned_loss, dec!(26.80));
    assert_eq!(p.risk_reward, "1.0");
    assert_eq!(p.risk_reward_label, "under 1 to 1");
}

#[test]
fn negotiate_effective_policy_replaces_stop_and_target() {
    let fx = Fx::new(true);
    let t = point(&fx.input(), dec!(49.60), Some(dec!(51.00))).unwrap();
    let e = effective_policy(&fx.p, &t);
    assert_eq!(e.protective_stop.trigger, dec!(49.60));
    assert_eq!(
        e.final_target.as_ref().unwrap().trigger_close_gte,
        dec!(51.00)
    );
    let mut rest = e.clone();
    rest.protective_stop.trigger = fx.p.exit_policy.protective_stop.trigger;
    rest.final_target = fx.p.exit_policy.final_target.clone();
    assert_eq!(rest, fx.p.exit_policy);
    // Crew point: unchanged policy.
    let c = point(&fx.input(), dec!(49.50), Some(dec!(51.10))).unwrap();
    assert_eq!(effective_policy(&fx.p, &c), fx.p.exit_policy);
}

#[test]
fn negotiate_terms_digest_is_deterministic_and_bound() {
    let fx = Fx::new(true);
    let c = point(&fx.input(), dec!(49.50), Some(dec!(51.10))).unwrap();
    let base = terms_digest("dec-1", "sha256:pd", 3, &c);
    assert!(base.starts_with("sha256:") && base.len() == 7 + 64);
    assert_eq!(base, terms_digest("dec-1", "sha256:pd", 3, &c));
    assert_ne!(base, terms_digest("dec-2", "sha256:pd", 3, &c));
    assert_ne!(base, terms_digest("dec-1", "sha256:px", 3, &c));
    assert_ne!(base, terms_digest("dec-1", "sha256:pd", 4, &c));
    let other = point(&fx.input(), dec!(49.55), Some(dec!(51.10))).unwrap();
    assert_ne!(base, terms_digest("dec-1", "sha256:pd", 3, &other));
    let t2 = point(&fx.input(), dec!(49.50), Some(dec!(51.15))).unwrap();
    assert_ne!(base, terms_digest("dec-1", "sha256:pd", 3, &t2));
    // Rewards are not part of the digest.
    let mut r = c.clone();
    r.reward_total = dec!(1.00);
    assert_eq!(base, terms_digest("dec-1", "sha256:pd", 3, &r));
    // Issue codes are.
    let mut i = c.clone();
    i.issues = other.issues.clone();
    assert_ne!(base, terms_digest("dec-1", "sha256:pd", 3, &i));
    // 49.5 and 49.50 hash the same (2 dp strings).
    let mut s = c.clone();
    s.stop_trigger = dec!(49.5);
    assert_eq!(base, terms_digest("dec-1", "sha256:pd", 3, &s));
}

#[test]
fn negotiate_gates_unchanged_for_crew_context() {
    // evaluate_gates itself is untouched; with the crew values the vector's mandate passes.
    assert_eq!(evaluate_gates(&gate_ctx()), None);
}

#[test]
fn negotiate_bounds_snap_to_crew_lattice_and_floor_stress() {
    // limit 50.07: step still 0.05, raw max 49.97 snaps down to 49.95 (crew 49.50 + 9 steps).
    let mut p = proposal(true);
    p.limit_price = dec!(50.07);
    assert_eq!(stop_bounds(&p).max, dec!(49.95));
    // Scale-out 51.02: raw T2 min 51.07 snaps up onto the crew lattice, i.e. the crew 51.10.
    p.exit_policy.scale_out.trigger_close_gte = dec!(51.02);
    let b = target2_bounds(&p).unwrap();
    assert_eq!((b.min, b.max), (dec!(51.10), dec!(51.25)));
    // Stress floor: stop 0.20, stress exit 0.02 (gap 0.18), step 0.01 → min 0.19.
    let mut p = proposal(false);
    p.limit_price = dec!(1.00);
    p.stop_trigger = dec!(0.20);
    p.stress_exit_price = dec!(0.02);
    p.exit_policy.trailing_exit.trigger_close_lte = dec!(1.50);
    let b = stop_bounds(&p);
    assert_eq!((b.min, b.max, b.step), (dec!(0.19), dec!(0.98), dec!(0.01)));
}

#[test]
fn negotiate_gap_offset_matches_vector_on_every_grid_point() {
    // gap_offset = crew_stop - stress_exit_price = 0.60 (vector "gap_offset"); every grid point's
    // stress exit is its stop minus that gap, and the crew point reproduces the vector's 48.90.
    let v = vector();
    let gap = d(&v["gap_offset"]);
    assert_eq!(gap, dec!(0.60));
    assert_eq!(
        d(&v["crew"]["stop_trigger"]) - d(&v["crew"]["stress_exit_price"]),
        gap
    );
    let fx = Fx::new(true);
    let g = grid(&fx.input());
    assert_eq!(g.len(), 104);
    for p in &g {
        assert_eq!(
            p.stop_trigger - p.stress_exit_price,
            gap,
            "stop {}",
            p.stop_trigger
        );
    }
}

#[test]
fn negotiate_overnight_gap_stress_exit_stays_fixed_when_the_stop_tightens() {
    // An overnight proposal (`time_stop_session` present): the crew stress exit is the gap exit
    // (stop 49.50, gap exit 44.00, 40 shares). A tighter stop never lowers the stress loss; a
    // wider one only lowers the exit further, by the stop's own move.
    let mut fx = Fx::new(true);
    fx.p.exit_policy.time_stop_session = Some(5);
    fx.p.stress_exit_price = dec!(44.00);
    fx.p.stress_loss = dec!(250.00);
    fx.g.mandate.stress_limit = dec!(400.00);
    let q = Decimal::from(fx.p.quantity);
    let input = fx.input();
    let tighter = point(&input, dec!(49.70), None).unwrap();
    assert_eq!(
        (tighter.stress_exit_price, tighter.stress_loss),
        (dec!(44.00), dec!(250.00))
    );
    let wider = point(&input, dec!(49.40), None).unwrap();
    assert_eq!(wider.stress_exit_price, dec!(43.90));
    assert_eq!(wider.stress_loss, dec!(250.00) + q * dec!(0.10));
    // Intraday (field absent) is unchanged: the exit follows the stop.
    let fx = Fx::new(true);
    let intraday = point(&fx.input(), dec!(49.70), None).unwrap();
    assert_eq!(intraday.stress_exit_price, dec!(49.10));
}
