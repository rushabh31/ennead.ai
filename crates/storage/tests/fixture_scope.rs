//! Ennead_8 A §5.4.1 (revision 3): a fixture run sees exactly the strategy versions its session's
//! `pairs.rows` name. The `@3` earnings-session outputs (snapshot digest, `ranking_id`, proposal
//! digest, candidates) are pinned here and must not move when more fixture manifests exist.
//! Every handler runs as `desk_api`; the owner pool only inspects.
use domain::enums::{FixtureId, PaceMode, RunVariant};
use domain::ids::{MandateId, RunId};
use domain::time::SystemClock;
use serde_json::json;
use sqlx::PgPool;
use std::path::PathBuf;
use storage::research::{self, ResearchData, StartRunInput};
use storage::testkit::{role_pool, seeded, SeededTenant};
use storage::tx;

/// The @3 golden outputs, pinned in `contracts/test-vectors/earnings-session-at3-digests.json`.
fn at3(key: &str) -> String {
    let v: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(repo(
            "contracts/test-vectors/earnings-session-at3-digests.json",
        ))
        .unwrap(),
    )
    .unwrap();
    v[key].as_str().unwrap().to_string()
}

fn repo(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}

pub struct Outputs {
    pub snapshot_id: String,
    pub snapshot_digest: String,
    pub strategy_versions: Vec<String>,
    pub ranking_id: String,
    pub proposal_digest: String,
    pub proposal_strategy: String,
    pub proposal: serde_json::Value,
    pub reason: Option<String>,
    pub candidates: Vec<(String, String, Option<String>)>,
}

async fn baseline_run(
    owner: &PgPool,
    t: &SeededTenant,
    mandate: MandateId,
    fixture: FixtureId,
    key: &str,
) -> Outputs {
    run_outputs(owner, t, mandate, fixture, RunVariant::Baseline, key).await
}

/// A seed-42 run at seed pace. A Baseline run submits its own proposal; a full-team run gets the
/// proposal the research worker would submit (the fixture baseline), as `admission_trading` does.
async fn run_outputs(
    owner: &PgPool,
    t: &SeededTenant,
    mandate: MandateId,
    fixture: FixtureId,
    variant: RunVariant,
    key: &str,
) -> Outputs {
    let api = role_pool(owner, "desk_api").await;
    let out = research::start_run(
        &api,
        t.ids.tenant,
        &repo("fixtures"),
        &repo("strategies"),
        StartRunInput {
            mandate_id: mandate,
            fixture,
            variant,
            pace_mode: PaceMode::Seed,
            trigger: "test".into(),
            seed: 42,
            idempotency_key: key.into(),
            request_hash: "h".into(),
            evaluation: None,
        },
        &SystemClock,
    )
    .await
    .unwrap();
    if variant != RunVariant::Baseline {
        submit_baseline(&api, t, out.run_id, fixture, variant, |_| {})
            .await
            .unwrap();
    }
    let (snapshot_id, snapshot_digest, versions): (String, String, serde_json::Value) =
        sqlx::query_as(
            "SELECT s.snapshot_id, s.digest, s.manifest->'strategy_versions'
               FROM desk.workflow_run r JOIN desk.snapshot s USING (snapshot_id)
              WHERE r.run_id = $1",
        )
        .bind(out.run_id.as_uuid())
        .fetch_one(owner)
        .await
        .unwrap();
    let strategy_versions = versions
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p[0].as_str().unwrap().to_string())
        .collect();
    let decision: Option<(String, String, serde_json::Value)> = sqlx::query_as(
        "SELECT proposal_digest, proposal->>'strategy_version', proposal FROM desk.decision
          WHERE run_id = $1",
    )
    .bind(out.run_id.as_uuid())
    .fetch_optional(owner)
    .await
    .unwrap();
    let (proposal_digest, proposal_strategy, proposal) = decision.unwrap_or_default();
    let reason: Option<String> =
        sqlx::query_scalar("SELECT terminal_reason_code FROM desk.workflow_run WHERE run_id = $1")
            .bind(out.run_id.as_uuid())
            .fetch_one(owner)
            .await
            .unwrap();
    let candidates: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT symbol, strategy_version_id, score_bp::text FROM desk.candidate_score
          WHERE run_id = $1 ORDER BY candidate_rank, pair_rank",
    )
    .bind(out.run_id.as_uuid())
    .fetch_all(owner)
    .await
    .unwrap();
    // The score tool's ranking: the research data a run of this fixture loads, ranked under the
    // mandate policy.
    let data = ResearchData::load(&repo("fixtures"), &repo("strategies"), fixture).unwrap();
    let mut t2 = tx::scoped_read(&api, t.ids.tenant).await.unwrap();
    let m = research::mandate_state(&mut t2, mandate, None, Some(out.run_id))
        .await
        .unwrap();
    let (_, ranking, _) = data.rank(&m.policy);
    assert!(research::ranking_matches(&mut t2, out.run_id, &ranking)
        .await
        .unwrap());
    Outputs {
        snapshot_id,
        snapshot_digest,
        strategy_versions,
        ranking_id: ranking.ranking_id,
        proposal_digest,
        proposal_strategy,
        proposal,
        reason,
        candidates,
    }
}

fn assert_at3_golden(o: &Outputs) {
    eprintln!(
        "snapshot_digest={} ranking_id={} proposal_digest={}",
        o.snapshot_digest, o.ranking_id, o.proposal_digest
    );
    assert_eq!(o.snapshot_id, at3("snapshot_id"));
    assert_eq!(
        o.strategy_versions,
        [
            "event-continuation@3",
            "range-breakout@2",
            "trend-following@4"
        ]
    );
    assert_eq!(o.proposal_strategy, "event-continuation@3");
    assert_eq!(o.snapshot_digest, at3("snapshot_digest"));
    assert_eq!(o.ranking_id, at3("ranking_id"));
    assert_eq!(o.proposal_digest, at3("proposal_digest"));
    // ORLN on range-breakout@2 stays the runner-up.
    let runner_up = o
        .candidates
        .iter()
        .find(|c| c.0 == "ORLN" && c.1 == "range-breakout@2")
        .expect("ORLN runner-up");
    assert_eq!(runner_up.2.as_deref(), Some("6.0000"));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn research_fixture_scope_keeps_the_at3_earnings_session_outputs(owner: PgPool) {
    let t = seeded(&owner).await;
    let o = baseline_run(
        &owner,
        &t,
        t.ids.mandate,
        FixtureId::EarningsSession,
        "scope-at3",
    )
    .await;
    assert_at3_golden(&o);
}

#[test]
fn research_fixture_versions_are_the_sessions_pair_versions() {
    let fx = market::load_by_id(&repo("fixtures"), FixtureId::EarningsSession).unwrap();
    let versions: Vec<String> = research::fixture_versions(&fx).into_iter().collect();
    assert_eq!(
        versions,
        [
            "event-continuation@3",
            "range-breakout@2",
            "trend-following@4"
        ]
    );
    let wide = market::load_by_id(&repo("fixtures"), FixtureId::WideSpreadSession).unwrap();
    assert_eq!(
        research::fixture_versions(&wide),
        research::fixture_versions(&fx)
    );
}

async fn submit_baseline(
    api: &PgPool,
    t: &SeededTenant,
    run: RunId,
    fixture: FixtureId,
    variant: RunVariant,
    tweak: impl FnOnce(&mut domain::proposal::Proposal),
) -> Result<(), storage::StorageError> {
    let data = ResearchData::load(&repo("fixtures"), &repo("strategies"), fixture).unwrap();
    let mut tr = tx::scoped_read(api, t.ids.tenant).await.unwrap();
    let record = research::run_record(&mut tr, run).await.unwrap();
    let m = research::mandate_state(&mut tr, record.mandate_id, None, Some(run))
        .await
        .unwrap();
    drop(tr);
    let (screen, ranking, _) = data.rank(&m.policy);
    let assessment = research::assess(&data, &screen, &ranking, &m, variant).unwrap();
    let Some((_, sizing)) = assessment.sizing else {
        return Ok(()); // gated: the session driver abstains it
    };
    let selected = ranking.selected.as_ref().unwrap();
    let manifest = data.manifest(&selected.input.strategy_version).unwrap();
    let mut proposal = strategy::build_proposal(&strategy::BaselineContext {
        fx: &data.fx,
        manifest: &manifest,
        ranking: &ranking,
        sizing: &sizing,
        run_id: run,
        account_id: record.account_id,
        mandate_id: record.mandate_id,
        mandate_revision: record.mandate_revision,
        policy_digest: m.policy_digest.clone(),
        snapshot: &record.snapshot,
        variant,
        expected_model_cost: data.expected_model_cost(variant),
    })
    .unwrap();
    tweak(&mut proposal);
    storage::decisions::submit_proposal(
        api,
        t.ids.tenant,
        run,
        proposal,
        storage::decisions::SubmitContext {
            ranking_id: Some(ranking.ranking_id.clone()),
            ..Default::default()
        },
        &SystemClock,
    )
    .await
    .map(|_| ())
}

/// A new active revision of the seed mandate pinning `ids` (as an edit through the API would,
/// once the label maps to the new version). Owner pool: test setup only.
async fn pin_mandate(owner: &PgPool, t: &SeededTenant, ids: &[&str]) {
    let ids: Vec<String> = ids.iter().map(|s| s.to_string()).collect();
    sqlx::query(
        "INSERT INTO desk.mandate_version
         SELECT (jsonb_populate_record(v, jsonb_build_object('revision', v.revision + 1,
                 'strategy_version_ids', $2::text[]))).*
           FROM desk.mandate_version v WHERE v.mandate_id = $1 AND v.revision = 1",
    )
    .bind(t.ids.mandate.as_uuid())
    .bind(&ids)
    .execute(owner)
    .await
    .unwrap();
    sqlx::query("UPDATE desk.mandate SET active_revision = 2 WHERE mandate_id = $1")
        .bind(t.ids.mandate.as_uuid())
        .execute(owner)
        .await
        .unwrap();
}

/// Ennead_8 A §5.4.1: a new `@5` mandate can still run `earnings-session`, which selects `@3`
/// (`fixture_strategies_for`): the snapshot, ranking and candidates are the `@3` golden's.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn research_fixture_scope_an_at5_mandate_runs_the_at3_earnings_session(owner: PgPool) {
    let t = seeded(&owner).await;
    pin_mandate(&owner, &t, &["event-continuation@5"]).await;
    let o = baseline_run(
        &owner,
        &t,
        t.ids.mandate,
        FixtureId::EarningsSession,
        "scope-at5-earnings",
    )
    .await;
    assert_eq!(o.reason, None);
    assert_eq!(o.snapshot_id, at3("snapshot_id"));
    assert_eq!(o.snapshot_digest, at3("snapshot_digest"));
    assert_eq!(o.ranking_id, at3("ranking_id"));
    assert_eq!(o.proposal_strategy, "event-continuation@3");
    assert!(o.proposal["exit_policy"].get("final_target").is_none());
    assert!(o
        .candidates
        .iter()
        .any(|c| c.0 == "ORLN" && c.1 == "range-breakout@2" && c.2.as_deref() == Some("6.0000")));
}

/// A `@3`-pinned mandate cannot run the Target 2 fixture until it is edited (rulings §11).
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn research_fixture_scope_an_at3_mandate_is_refused_on_the_t2_fixture(owner: PgPool) {
    let t = seeded(&owner).await;
    let o = baseline_run(
        &owner,
        &t,
        t.ids.mandate,
        FixtureId::EarningsSessionT2,
        "scope-at3-on-t2",
    )
    .await;
    assert_eq!(o.reason.as_deref(), Some("STRATEGY_NOT_APPROVED"));
    assert_eq!(o.proposal_digest, "");
}

/// Recorded by the first green run (A3), to be pinned in `earnings-session-t2.json`.
const T2_SNAPSHOT_DIGEST: &str =
    "sha256:20cf7b536db6132500239fa80fbc354c2d9024ca8d6b70a4ef1bec513e47c351";
const T2_RANKING_ID: &str =
    "sha256:f7bedbeea3c828d3d82b708775abd53257bc39dcdd5a6c04f0d1dc5281c7fb18";
const T2_PROPOSAL_DIGEST: &str =
    "sha256:739a4852262ab545b95e67d8d7f700498099b11ca18e1dc8381a11fc56cd194c";

/// `earnings-session-t2` (seed 42, full_team, a mandate pinned to `@5`) matches the vector.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn research_fixture_scope_the_t2_fixture_matches_its_vector(owner: PgPool) {
    let t = seeded(&owner).await;
    pin_mandate(&owner, &t, &["event-continuation@5"]).await;
    let vector: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(repo("contracts/test-vectors/earnings-session-t2.json")).unwrap(),
    )
    .unwrap();
    let e = &vector["expected"];
    let o = run_outputs(
        &owner,
        &t,
        t.ids.mandate,
        FixtureId::EarningsSessionT2,
        RunVariant::FullTeam,
        "scope-t2-full-team",
    )
    .await;
    eprintln!(
        "T2 snapshot_digest={} ranking_id={} proposal_digest={}",
        o.snapshot_digest, o.ranking_id, o.proposal_digest
    );
    assert_eq!(o.snapshot_id, e["snapshot_id"].as_str().unwrap());
    assert_eq!(json!(o.strategy_versions), e["fixture_versions"]);
    assert_eq!(o.proposal_strategy, "event-continuation@5");
    for key in [
        "strategy_version",
        "quantity",
        "limit_price",
        "stop_trigger",
        "planned_loss",
        "stress_exit_price",
        "stress_loss",
        "cash_reservation",
        "score_bp",
        "exit_policy",
    ] {
        assert_eq!(o.proposal[key], e["proposal"][key], "{key}");
    }
    assert_eq!(o.snapshot_digest, T2_SNAPSHOT_DIGEST);
    assert_eq!(
        o.snapshot_digest,
        e["snapshot_digest"].as_str().unwrap(),
        "pinned in the vector"
    );
    assert_eq!(o.ranking_id, T2_RANKING_ID);
    assert_eq!(
        o.ranking_id,
        e["ranking_id"].as_str().unwrap(),
        "pinned in the vector"
    );
    assert_eq!(o.proposal_digest, T2_PROPOSAL_DIGEST);
    assert_eq!(
        o.proposal_digest,
        e["proposal_digest"].as_str().unwrap(),
        "pinned in the vector"
    );
    // Selected and runner-up as the vector says.
    let kite = o.candidates.iter().find(|c| c.0 == "KITE").unwrap();
    assert_eq!(kite.1, "event-continuation@5");
    assert!(o
        .candidates
        .iter()
        .any(|c| c.0 == "ORLN" && c.1 == "range-breakout@2" && c.2.as_deref() == Some("6.0000")));
}

/// `fixture_strategies_for` is for fixture runs only: a Market start (no run yet) of a `@5`
/// mandate reads `@5` and its market sibling `@6`, never the older fixture `@3`.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn research_fixture_scope_never_widens_market_runs(owner: PgPool) {
    let t = seeded(&owner).await;
    pin_mandate(&owner, &t, &["event-continuation@5"]).await;
    let api = role_pool(&owner, "desk_api").await;
    let mut tr = tx::scoped_read(&api, t.ids.tenant).await.unwrap();
    let m = research::mandate_state(&mut tr, t.ids.mandate, None, None)
        .await
        .unwrap();
    // The pinned twins lead; on paper (owner decision 2026-12-03) every other Market version
    // follows, and never a fixture-only one such as `@3`.
    assert_eq!(
        m.strategies[..2],
        ["event-continuation@5", "event-continuation@6"]
    );
    for fixture_only in [
        "event-continuation@3",
        "range-breakout@2",
        "trend-following@4",
    ] {
        assert!(
            !m.strategies.iter().any(|s| s == fixture_only),
            "{fixture_only}"
        );
    }
    assert_eq!(m.pinned_strategies, ["event-continuation@5"]);
}

/// A final target needs shares left after the scale-out: a proposal whose scale-out sells every
/// share is a 422 VALIDATION on submit (`strategy::check_final_target`).
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn decisions_a_final_target_without_a_remainder_is_refused(owner: PgPool) {
    let t = seeded(&owner).await;
    pin_mandate(&owner, &t, &["event-continuation@5"]).await;
    let api = role_pool(&owner, "desk_api").await;
    let out = research::start_run(
        &api,
        t.ids.tenant,
        &repo("fixtures"),
        &repo("strategies"),
        StartRunInput {
            mandate_id: t.ids.mandate,
            fixture: FixtureId::EarningsSessionT2,
            variant: RunVariant::FullTeam,
            pace_mode: PaceMode::Seed,
            trigger: "test".into(),
            seed: 42,
            idempotency_key: "scope-no-remainder".into(),
            request_hash: "h".into(),
            evaluation: None,
        },
        &SystemClock,
    )
    .await
    .unwrap();
    let result = submit_baseline(
        &api,
        &t,
        out.run_id,
        FixtureId::EarningsSessionT2,
        RunVariant::FullTeam,
        |p| p.exit_policy.scale_out.quantity = p.quantity,
    )
    .await;
    let Err(storage::StorageError::Api(e)) = result else {
        panic!("expected a validation error, got {result:?}");
    };
    assert_eq!(e.code, domain::error::ErrorCode::Validation);
    assert_eq!(
        e.message,
        "A final target needs shares left after the scale-out."
    );
    assert_eq!(e.violations[0].field, "exit_policy.final_target");
}
