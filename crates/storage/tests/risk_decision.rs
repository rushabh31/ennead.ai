//! S2 (plan 2026-12-04): `desk.risk_decision` and the `risk.reserved` / `risk.rejected` payloads.
//! Handlers run as `desk_api`; the owner pool only seeds and inspects. Every test name starts
//! with `risk_decision_` (the acceptance filter).
use domain::enums::{Authority, Environment, FixtureId, RunVariant};
use domain::ids::{DecisionId, MandateId, RunId};
use domain::proposal::Proposal;
use domain::time::SystemClock;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::path::PathBuf;
use storage::admission::{accept, ApproveInput};
use storage::decisions::{self, DecisionStatus, PrincipalCtx, SubmitContext};
use storage::research::{self, ResearchData};
use storage::risk_decision::{self, RiskDecisionRow};
use storage::testkit::{role_pool, seeded, SeededTenant};
use storage::{tx, StorageError};

fn repo(dir: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(dir)
}

struct Desk {
    owner: PgPool,
    api: PgPool,
    t: SeededTenant,
    data: ResearchData,
}

async fn desk(owner: PgPool) -> Desk {
    let t = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let data = ResearchData::load(
        &repo("fixtures"),
        &repo("strategies"),
        FixtureId::EarningsSession,
    )
    .unwrap();
    Desk {
        owner,
        api,
        t,
        data,
    }
}

impl Desk {
    async fn sql(&self, sql: &str) {
        sqlx::raw_sql(sql).execute(&self.owner).await.unwrap();
    }

    async fn payloads(&self, event_type: &str) -> Vec<Value> {
        sqlx::query_scalar("SELECT payload FROM desk.trace_event WHERE event_type = $1")
            .bind(event_type)
            .fetch_all(&self.owner)
            .await
            .unwrap()
    }

    async fn run(&self, mandate: MandateId) -> RunId {
        let versions: Vec<(String, String)> = self
            .data
            .manifests
            .iter()
            .map(|m| (m.strategy_version_id.clone(), m.content_digest.clone()))
            .collect();
        let snapshot = market::freeze(&self.data.fx, self.data.fx.decision_cutoff, &versions);
        sqlx::query(
            "INSERT INTO desk.snapshot (snapshot_id, session_id, as_of, manifest, digest)
             VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING",
        )
        .bind(&snapshot.snapshot_id)
        .bind(&snapshot.session_id)
        .bind(snapshot.as_of)
        .bind(serde_json::to_value(&snapshot).unwrap())
        .bind(&snapshot.digest)
        .execute(&self.owner)
        .await
        .unwrap();
        let run = RunId::new_v4();
        sqlx::query(
            "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
               mandate_id, mandate_revision, variant, fixture, trigger, snapshot_id, status,
               profile_pins, idempotency_key, request_hash, created_at)
             VALUES ($1,$2,'R-2001',$3,'paper',$4,1,'full_team','earnings-session','test',$5,
               'Researching','[]','R-2001','h',now())",
        )
        .bind(self.t.ids.tenant.as_uuid())
        .bind(run.as_uuid())
        .bind(self.t.ids.paper_account.as_uuid())
        .bind(mandate.as_uuid())
        .bind(&snapshot.snapshot_id)
        .execute(&self.owner)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO desk.run_clock (tenant_id, run_id, clock_kind, session_start, pace_mode,
               awaiting)
             VALUES ($1,$2,'simulated',$3,'stream','decision')",
        )
        .bind(self.t.ids.tenant.as_uuid())
        .bind(run.as_uuid())
        .bind(self.data.fx.session_start)
        .execute(&self.owner)
        .await
        .unwrap();
        run
    }

    /// The proposal the research worker would submit, and R1's explanation of its sizing.
    async fn proposal(&self, run: RunId) -> (Proposal, risk::SizingExplained) {
        let mut t = tx::scoped_read(&self.api, self.t.ids.tenant).await.unwrap();
        let record = research::run_record(&mut t, run).await.unwrap();
        let m = research::mandate_state(&mut t, record.mandate_id, None, Some(run))
            .await
            .unwrap();
        let (screen, ranking, _) = self.data.rank(&m.policy);
        let assessment =
            research::assess(&self.data, &screen, &ranking, &m, RunVariant::FullTeam).unwrap();
        let (input, sizing) = assessment.sizing.expect("sized");
        let selected = ranking.selected.as_ref().unwrap();
        let manifest = self
            .data
            .manifest(&selected.input.strategy_version)
            .unwrap();
        let proposal = strategy::build_proposal(&strategy::BaselineContext {
            fx: &self.data.fx,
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
            expected_model_cost: self.data.expected_model_cost(RunVariant::FullTeam),
        })
        .unwrap();
        (proposal, risk::explain_long(&input, None))
    }

    async fn submit_as(
        &self,
        proposal: Proposal,
        authority: Option<Authority>,
    ) -> Result<decisions::ProposalOutcomeDto, StorageError> {
        let context = SubmitContext {
            authority_override: authority,
            ..Default::default()
        };
        decisions::submit_proposal(
            &self.api,
            self.t.ids.tenant,
            proposal.run_id,
            proposal,
            context,
            &SystemClock,
        )
        .await
    }

    async fn stored(&self, id: DecisionId) -> RiskDecisionRow {
        let mut t = tx::scoped_read(&self.api, self.t.ids.tenant).await.unwrap();
        risk_decision::for_decision(&mut t, id)
            .await
            .unwrap()
            .expect("a risk decision row")
    }
}

fn caps_of(e: &risk::SizingExplained) -> BTreeMap<String, i64> {
    e.caps_by_name()
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn risk_decision_sized_proposal_stores_the_caps_of_r1(pool: PgPool) {
    let d = desk(pool).await;
    let run = d.run(d.t.ids.mandate).await;
    let (proposal, explained) = d.proposal(run).await;
    let out = d.submit_as(proposal.clone(), None).await.unwrap();
    assert_eq!(out.status, DecisionStatus::PendingApproval);
    let row = d.stored(out.decision_id).await;
    assert!(row.authorized);
    assert_eq!(row.run_id, run);
    assert_eq!(row.decision_id, Some(out.decision_id));
    assert_eq!(row.quantity, proposal.quantity);
    assert_eq!(row.caps, caps_of(&explained));
    assert_eq!(row.caps.len(), 5, "no stress cap on an intraday fixture");
    assert_eq!(
        row.binding.as_deref(),
        explained.binding.map(risk::binding_name)
    );
    assert_eq!(row.gate_code, None);
    assert_eq!(
        row.inputs["entry_limit"],
        Value::String(proposal.limit_price.to_string())
    );
    assert_eq!(row.policy_digest, proposal.policy_digest);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn risk_decision_gate_refusal_is_stored_with_its_caps(pool: PgPool) {
    let d = desk(pool).await;
    let run = d.run(d.t.ids.mandate).await;
    let (proposal, explained) = d.proposal(run).await;
    d.sql("UPDATE desk.mandate SET paused = true").await;
    let out = d.submit_as(proposal, None).await.unwrap();
    assert_eq!(out.status, DecisionStatus::Rejected);
    let row = d.stored(out.decision_id).await;
    assert!(!row.authorized);
    assert_eq!(row.gate_code.as_deref(), Some("MANDATE_PAUSED"));
    assert_eq!(row.gate_message.as_deref(), Some("Mandate is paused."));
    assert_eq!(row.caps, caps_of(&explained));
    let rejected = d.payloads("risk.rejected").await;
    assert_eq!(rejected.len(), 1);
    let p = &rejected[0];
    assert_eq!(p["reason_code"], "MANDATE_PAUSED");
    assert_eq!(
        p["binding"],
        Value::from(explained.binding.map(risk::binding_name))
    );
    assert_eq!(
        p["caps"],
        serde_json::to_value(caps_of(&explained)).unwrap()
    );
    assert_eq!(p["quantity"], explained.quantity);
    assert!(p.get("decision_id").is_none(), "no generated id");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn risk_decision_reservation_carries_binding_and_caps(pool: PgPool) {
    let d = desk(pool).await;
    let run = d.run(d.t.ids.mandate).await;
    let (proposal, explained) = d.proposal(run).await;
    let out = d.submit_as(proposal.clone(), None).await.unwrap();
    let input = ApproveInput {
        decision_id: out.decision_id,
        proposal_digest: out.proposal_digest,
        account_id: proposal.account_id,
        environment: Environment::Paper,
        expires_at: out.expires_at,
        idem_key: "approve-risk-decision".into(),
    };
    let who = PrincipalCtx {
        tenant: d.t.ids.tenant,
        user: Some(d.t.ids.user),
    };
    accept(&d.api, &who, input, false).await.unwrap();
    let reserved = d.payloads("risk.reserved").await;
    assert_eq!(reserved.len(), 1);
    let p = &reserved[0];
    assert_eq!(
        p["binding"],
        Value::from(explained.binding.map(risk::binding_name))
    );
    assert_eq!(
        p["caps"],
        serde_json::to_value(caps_of(&explained)).unwrap()
    );
    assert_eq!(p["quantity"], proposal.quantity);
    let row = d.stored(out.decision_id).await;
    assert!(row.authorized);
    assert_eq!(row.caps, caps_of(&explained));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn risk_decision_t1_refusal_commits_an_unauthorized_row(pool: PgPool) {
    let d = desk(pool).await;
    let run = d.run(d.t.ids.mandate).await;
    let (proposal, explained) = d.proposal(run).await;
    d.sql("UPDATE desk.account SET egress_enabled = false")
        .await;
    let out = d
        .submit_as(proposal, Some(Authority::AutoPaper))
        .await
        .unwrap();
    assert_eq!(out.status, DecisionStatus::Rejected);
    let row = d.stored(out.decision_id).await;
    assert!(!row.authorized);
    assert!(row.gate_message.is_some());
    assert_eq!(row.caps, caps_of(&explained));
    assert_eq!(d.payloads("risk.rejected").await.len(), 1);
    assert!(d.payloads("risk.reserved").await.is_empty());
}

#[test]
fn risk_decision_vector_caps_match_r1() {
    let v: Value = serde_json::from_str(
        &std::fs::read_to_string(repo("contracts/test-vectors/rust-design.json")).unwrap(),
    )
    .unwrap();
    let cases = v["sizing"].as_array().unwrap();
    let base: risk::SizingInput = serde_json::from_value(cases[0]["input"].clone()).unwrap();
    for case in cases {
        let mut input = base.clone();
        if let Some(pl) = case["override"]["planned_loss"].as_str() {
            input.planned_loss = pl.parse().unwrap();
        }
        let e = risk::explain_long(&input, case["stress_cap_qty"].as_i64());
        let want: BTreeMap<String, i64> =
            serde_json::from_value(case["expect"]["caps"].clone()).unwrap();
        assert_eq!(caps_of(&e), want, "{}", case["name"]);
        assert_eq!(
            e.binding.map(risk::binding_name),
            case["expect"]["binding"].as_str(),
            "{}",
            case["name"]
        );
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn risk_decision_refused_person_approval_commits_an_unauthorized_row(pool: PgPool) {
    let d = desk(pool).await;
    let run = d.run(d.t.ids.mandate).await;
    let (proposal, explained) = d.proposal(run).await;
    let out = d.submit_as(proposal.clone(), None).await.unwrap();
    assert_eq!(out.status, DecisionStatus::PendingApproval);
    d.sql("UPDATE desk.account SET egress_enabled = false")
        .await;
    let who = PrincipalCtx {
        tenant: d.t.ids.tenant,
        user: Some(d.t.ids.user),
    };
    for key in ["approve-refused-1", "approve-refused-2"] {
        let input = ApproveInput {
            decision_id: out.decision_id,
            proposal_digest: out.proposal_digest.clone(),
            account_id: proposal.account_id,
            environment: Environment::Paper,
            expires_at: out.expires_at,
            idem_key: key.into(),
        };
        assert!(accept(&d.api, &who, input, false).await.is_err());
    }
    let row = d.stored(out.decision_id).await;
    assert!(!row.authorized);
    assert_eq!(row.gate_code.as_deref(), Some("PAUSED"));
    assert!(row.gate_message.is_some());
    assert_eq!(row.caps, caps_of(&explained));
    assert_eq!(
        d.payloads("risk.rejected").await.len(),
        1,
        "once per decision"
    );
    assert!(d.payloads("risk.reserved").await.is_empty());
    // A person's refused approval is not a completed decision: the run does not abstain.
    let status: String =
        sqlx::query_scalar("SELECT status FROM desk.workflow_run WHERE run_id = $1")
            .bind(run.as_uuid())
            .fetch_one(&d.owner)
            .await
            .unwrap();
    assert_ne!(status, "abstained");
    let decision: String =
        sqlx::query_scalar("SELECT status FROM desk.decision WHERE decision_id = $1")
            .bind(out.decision_id.as_uuid())
            .fetch_one(&d.owner)
            .await
            .unwrap();
    assert_eq!(decision, "pending_approval");
}

#[test]
fn risk_decision_market_refusal_code_is_stored_raw() {
    let v: Value = serde_json::from_str(
        &std::fs::read_to_string(repo("contracts/test-vectors/rust-design.json")).unwrap(),
    )
    .unwrap();
    let input: risk::SizingInput = serde_json::from_value(v["sizing"][0]["input"].clone()).unwrap();
    let e = risk::explain_long(&input, None);
    for code in ["GAP_STRESS", "NO_EXECUTABLE_QUOTE", "MANDATE_PAUSED"] {
        let row = RiskDecisionRow::of(
            RunId::new_v4(),
            None,
            &(input.clone(), e.clone()),
            Some((code, "refused")),
            "digest",
            chrono::Utc::now(),
        )
        .unwrap();
        assert!(!row.authorized);
        assert_eq!(row.gate_code.as_deref(), Some(code));
    }
}
