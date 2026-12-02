//! Ennead_8 plan negotiation against a whole desk (A §4.2-4.6, §5.4):
//! - the three new read operations (`getPlanOptions`, `getRunEvidence`, `getAttention`) and an
//!   approval with `plan_override`, recorded for `tests/contract/openapi_conformance.py`;
//! - `deskctl replay --approve-stop --approve-target2`: two seed-42 replays with the same override
//!   produce the same economic digest, and both store the amendment.
//!
//! Paper only: the simulator gateway. Nothing here talks to a real venue (live Target 2 has never
//! run against real Alpaca).
mod common;

use common::*;
use reqwest::Method;
use serde_json::{json, Value};
use std::path::PathBuf;

#[test]
fn worker_process() {
    common::worker_process();
}

/// A mandate on the paper account that reviews every proposal, pinning "Event continuation" by
/// label (now @5, the only version `earnings-session-t2` sees).
async fn review_mandate(desk: &Desk, name: &str) -> String {
    let (status, mandate) = desk
        .post(
            &format!("/v1/accounts/{}/mandates", desk.account()),
            Some(json!({
                "name": name, "capital": "2050.00", "planned_loss": "25.00",
                "stress_limit": "55.00", "daily_loss": "100.00", "daily_model_budget": "3.00",
                "strategy": "Event continuation", "authority": "review",
            })),
        )
        .await;
    assert_eq!(status, 201, "{mandate}");
    let id = mandate["mandate_id"].as_str().unwrap().to_string();
    let key = uuid::Uuid::new_v4().to_string();
    let revision = mandate["revision"].to_string();
    let (status, active) = desk
        .send(
            Method::POST,
            &format!("/v1/mandates/{id}/activate"),
            Some(json!({"policy_digest": mandate["policy_digest"]})),
            &[("Idempotency-Key", &key), ("If-Match", &revision)],
        )
        .await;
    assert_eq!(status, 200, "{active}");
    id
}

/// A seed-42 full-team `earnings-session-t2` run on `mandate` whose proposal is submitted through
/// `/internal/v1` with the service token, as the research worker does: (run id, decision id).
async fn submitted_t2_run(desk: &Desk, mandate: &str) -> (String, String) {
    use domain::enums::{FixtureId, PaceMode, RunVariant};
    use storage::research::{self, ResearchData, StartRunInput};
    let mandate = domain::ids::MandateId::from_uuid(mandate.parse().unwrap());
    let fixture = FixtureId::EarningsSessionT2;
    let out = research::start_run(
        &desk.owner,
        desk.ids.tenant,
        &repo("fixtures"),
        &repo("strategies"),
        StartRunInput {
            mandate_id: mandate,
            fixture,
            variant: RunVariant::FullTeam,
            pace_mode: PaceMode::Seed,
            trigger: "test".into(),
            seed: 42,
            idempotency_key: "plan-replay-run".into(),
            request_hash: "h".into(),
            evaluation: None,
        },
        &domain::time::SystemClock,
    )
    .await
    .expect("start run");
    let run = out.run_id;
    let data = ResearchData::load(&repo("fixtures"), &repo("strategies"), fixture).unwrap();
    let mut tr = storage::tx::scoped_read(&desk.owner, desk.ids.tenant)
        .await
        .unwrap();
    let record = research::run_record(&mut tr, run).await.unwrap();
    let m = research::mandate_state(&mut tr, record.mandate_id, None, Some(run))
        .await
        .unwrap();
    drop(tr);
    let (screen, ranking, _) = data.rank(&m.policy);
    let assessment = research::assess(&data, &screen, &ranking, &m, RunVariant::FullTeam).unwrap();
    let (_, sizing) = assessment.sizing.expect("sized");
    let manifest = data
        .manifest(&ranking.selected.as_ref().unwrap().input.strategy_version)
        .unwrap();
    let proposal = strategy::build_proposal(&strategy::BaselineContext {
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
        variant: RunVariant::FullTeam,
        expected_model_cost: data.expected_model_cost(RunVariant::FullTeam),
    })
    .unwrap();
    let path = format!("/internal/v1/runs/{run}/proposals");
    let response = desk
        .http
        .post(format!("{}{path}", desk.base))
        .bearer_auth("acceptance-service-token")
        .header("x-desk-tenant", desk.ids.tenant.to_string())
        .json(&json!({ "proposal": proposal, "sizing_id": "s", "ranking_id": "r" }))
        .send()
        .await
        .expect("submit proposal");
    let status = response.status().as_u16();
    let body: Value = response.json().await.expect("submit body");
    assert_eq!(status, 201, "{body}");
    (
        run.to_string(),
        body["decision_id"].as_str().unwrap().to_string(),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn ennead8_plan_options_evidence_and_attention_operations() {
    // No research worker: the proposal is built and submitted as the worker would, through
    // /internal/v1, so this test records the three reads independently of the worker.
    let desk = Desk::start().await;
    let mandate = review_mandate(&desk, "Target 2 review").await;
    let (run, decision) = submitted_t2_run(&desk, &mandate).await;

    let attention = desk
        .get(&format!("/v1/accounts/{}/attention", desk.account()))
        .await;
    assert_eq!(attention["items"][0]["kind"], "decision", "{attention}");
    assert_eq!(attention["items"][0]["decision_id"], decision.as_str());

    let evidence = desk.get(&format!("/v1/runs/{run}/evidence")).await;
    assert_eq!(evidence["run_source"], "fixture");
    let late = desk.get(&format!("/v1/runs/{run}/evidence?bar=23")).await;
    assert!(late["cards"]
        .as_array()
        .unwrap()
        .iter()
        .all(|c| c["ref"] != "E-14@2"));

    let options = desk
        .get(&format!("/v1/decisions/{decision}/plan-options"))
        .await;
    assert_eq!(options["editable"], true, "{options}");
    assert_eq!(options["points"].as_array().unwrap().len(), 104);
    let point = options["points"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["stop_trigger"] == "49.60" && p["target2"] == "51.00")
        .expect("grid point 49.60 / 51.00")
        .clone();
    let d = desk.get(&format!("/v1/decisions/{decision}")).await;
    let (status, out) = desk
        .post(
            &format!("/v1/decisions/{decision}/approve"),
            Some(json!({
                "proposal_digest": d["proposal_digest"],
                "account_id": d["proposal"]["account_id"],
                "environment": "paper", "expires_at": d["expires_at"],
                "plan_override": {"stop_trigger": "49.60", "target2": "51.00",
                                  "terms_digest": point["terms_digest"]},
            })),
        )
        .await;
    assert_eq!(status, 200, "{out}");
    let d = desk.get(&format!("/v1/decisions/{decision}")).await;
    assert_eq!(d["amendment"]["terms_digest"], point["terms_digest"]);
    // After the approval the options answer read-only, with the crew point only.
    let after = desk
        .get(&format!("/v1/decisions/{decision}/plan-options"))
        .await;
    assert_eq!(after["editable"], false);
}

/// `DESKCTL_BIN`, else the binary `cargo build -p deskctl` reports (same target directory).
fn deskctl_bin() -> PathBuf {
    if let Some(bin) = std::env::var_os("DESKCTL_BIN") {
        return PathBuf::from(bin);
    }
    let out = std::process::Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
        .args([
            "build",
            "-p",
            "deskctl",
            "--locked",
            "--message-format=json",
        ])
        .current_dir(repo("."))
        .output()
        .expect("cargo build -p deskctl");
    assert!(
        out.status.success(),
        "cargo build -p deskctl failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|m| m["target"]["name"] == "deskctl")
        .find_map(|m| m["executable"].as_str().map(PathBuf::from))
        .expect("deskctl executable")
}

/// One `deskctl replay` of `fixture` against this desk with the given extra flags:
/// (economic digest, override terms digest).
async fn replay(desk: &Desk, bin: &PathBuf, fixture: &str, flags: &[&str]) -> (String, String) {
    let dir = repo(&format!("fixtures/{fixture}"));
    let mut args = vec![
        "replay",
        dir.to_str().unwrap(),
        "--seed",
        "42",
        "--variant",
        "full_team",
    ];
    args.extend_from_slice(flags);
    let out = tokio::process::Command::new(bin)
        .args(&args)
        .env("DESK_API_URL", &desk.base)
        .env("DESK_API_TOKEN", &desk.token)
        .output()
        .await
        .expect("deskctl replay");
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    // Kept for diffing two replays when their digests differ.
    let dump = repo("target/plan-replay");
    let _ = std::fs::create_dir_all(&dump);
    let _ = std::fs::write(
        dump.join(format!("{fixture}-{}.txt", uuid::Uuid::new_v4().simple())),
        &stdout,
    );
    assert!(
        out.status.success(),
        "deskctl replay failed:\n{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let line = |prefix: &str| {
        stdout
            .lines()
            .find_map(|l| l.strip_prefix(prefix))
            .unwrap_or_else(|| panic!("no '{prefix}' line in:\n{stdout}"))
            .trim()
            .to_string()
    };
    (
        line("economic digest:"),
        line("plan override terms digest:"),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn two_seed_42_replays_with_one_override_share_an_economic_digest() {
    let bin = tokio::task::spawn_blocking(deskctl_bin).await.unwrap();
    let mut desk = Desk::start().await;
    desk.start_workers();
    let flags = ["--approve-stop", "49.60", "--approve-target2", "51.00"];
    let (first, first_terms) = replay(&desk, &bin, "earnings-session-t2", &flags).await;
    let (second, second_terms) = replay(&desk, &bin, "earnings-session-t2", &flags).await;
    assert_eq!(first, second, "economic digests differ");
    // The digest has no stop or target key, and Target 2 cannot fill on this fixture: it shares
    // the earnings-session bars by design (A §5.4.1, so its receipt equals @3's), whose highest
    // close is 50.80 at bar 20, below even the lowest Target 2 the grid offers (50.90). The
    // supervisor holds the amended Target 2 and exits on the trailing rule; a Target 2 fill is
    // proven on a Market run (crates/storage/tests/final_target.rs). So equal digests alone would
    // not prove the override: both runs stored it, and both episodes carry it.
    assert_eq!(
        desk.count(
            "SELECT count(*) FROM desk.position_episode
              WHERE exit_policy->'final_target'->>'trigger_close_gte' = '51.00'
                AND exit_policy->'protective_stop'->>'trigger' = '49.60'"
        )
        .await,
        2
    );
    assert_eq!(
        desk.count(
            "SELECT count(*) FROM desk.trace_event
              WHERE event_type = 'exit.triggered' AND payload->>'rule' = 'final_target'"
        )
        .await,
        0
    );
    assert_eq!(
        desk.count(
            "SELECT count(*) FROM desk.trace_event
              WHERE event_type = 'exit.triggered' AND payload->>'rule' = 'trailing'"
        )
        .await,
        2
    );
    assert_ne!(
        first_terms, second_terms,
        "terms digests bind the decision id"
    );
    assert_eq!(
        desk.count(
            "SELECT count(*) FROM desk.decision_amendment
              WHERE stop_trigger = 49.60 AND target2 = 51.00 AND crew_stop = 49.50"
        )
        .await,
        2
    );
    for terms in [first_terms, second_terms] {
        assert_eq!(
            desk.count(&format!(
                "SELECT count(*) FROM desk.decision_amendment WHERE terms_digest = '{terms}'"
            ))
            .await,
            1
        );
    }
}

/// The same proof on `earnings-session` (@3, no Target 2): a stop-only override.
#[tokio::test(flavor = "multi_thread")]
async fn two_seed_42_replays_with_one_stop_override_share_an_economic_digest() {
    let bin = tokio::task::spawn_blocking(deskctl_bin).await.unwrap();
    let mut desk = Desk::start().await;
    desk.start_workers();
    let flags = ["--approve-stop", "49.60"];
    let (first, first_terms) = replay(&desk, &bin, "earnings-session", &flags).await;
    let (second, second_terms) = replay(&desk, &bin, "earnings-session", &flags).await;
    assert_eq!(first, second, "economic digests differ");
    assert_ne!(
        first_terms, second_terms,
        "terms digests bind the decision id"
    );
    assert_eq!(
        desk.count(
            "SELECT count(*) FROM desk.decision_amendment
              WHERE stop_trigger = 49.60 AND target2 IS NULL AND crew_stop = 49.50"
        )
        .await,
        2
    );
}
