//! R-F F7: the proposal submit checks `proposal.evidence_refs` against what the run's pinned
//! snapshot confirms about the instrument (the set the proposal builder and `requote` cite).
//! Handlers run as `desk_api`; the owner pool only seeds and inspects.
use domain::enums::{FixtureId, RunVariant};
use domain::error::ErrorCode;
use domain::ids::RunId;
use domain::proposal::Proposal;
use domain::time::SystemClock;
use sqlx::PgPool;
use std::path::PathBuf;
use storage::decisions::{self, SubmitContext};
use storage::research::{self, ResearchData};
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
    /// A run waiting for its decision, as `start_run` leaves a research run.
    async fn run(&self, number: u32) -> RunId {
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
             VALUES ($1,$2,$3,$4,'paper',$5,1,'full_team','earnings-session','test',$6,
               'Researching','[]',$3,'h',now())",
        )
        .bind(self.t.ids.tenant.as_uuid())
        .bind(run.as_uuid())
        .bind(format!("R-{number}"))
        .bind(self.t.ids.paper_account.as_uuid())
        .bind(self.t.ids.mandate.as_uuid())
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

    /// The proposal the research worker would submit for the run.
    async fn proposal(&self, run: RunId) -> Proposal {
        let mut t = tx::scoped_read(&self.api, self.t.ids.tenant).await.unwrap();
        let record = research::run_record(&mut t, run).await.unwrap();
        let m = research::mandate_state(&mut t, record.mandate_id, None, Some(run))
            .await
            .unwrap();
        let (screen, ranking, _) = self.data.rank(&m.policy);
        let assessment =
            research::assess(&self.data, &screen, &ranking, &m, RunVariant::FullTeam).unwrap();
        let (_, sizing) = assessment.sizing.expect("sized");
        let selected = ranking.selected.as_ref().unwrap();
        let manifest = self
            .data
            .manifest(&selected.input.strategy_version)
            .unwrap();
        strategy::build_proposal(&strategy::BaselineContext {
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
        .unwrap()
    }

    async fn submit(
        &self,
        run: RunId,
        proposal: Proposal,
    ) -> Result<decisions::ProposalOutcomeDto, StorageError> {
        decisions::submit_proposal(
            &self.api,
            self.t.ids.tenant,
            run,
            proposal,
            SubmitContext::default(),
            &SystemClock,
        )
        .await
    }

    async fn decisions(&self) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM desk.decision")
            .fetch_one(&self.owner)
            .await
            .unwrap()
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn decisions_refuse_evidence_the_snapshot_does_not_confirm(pool: PgPool) {
    let d = desk(pool).await;
    let run = d.run(2001).await;
    let good = d.proposal(run).await;
    // The fixture proposal cites the one confirmed release about the instrument.
    assert_eq!(good.evidence_refs, ["E-14@1"]);
    let refused: [(&str, &[&str]); 6] = [
        ("no evidence", &[]),
        ("a ref that does not exist", &["E-999@1"]),
        ("a ref next to the confirmed one", &["E-14@1", "E-999@1"]),
        // In the snapshot, but a syndicated copy and a commentary: neither is a confirmed release.
        ("a syndicated copy", &["E-14S1@1"]),
        ("a commentary", &["E-90@1"]),
        // Known only after the snapshot was taken.
        ("a later revision", &["E-14@2"]),
    ];
    for (what, refs) in refused {
        let mut p = good.clone();
        p.evidence_refs = refs.iter().map(|r| r.to_string()).collect();
        let e = match d.submit(run, p).await {
            Err(StorageError::Api(e)) => e,
            other => panic!("{what}: expected a refusal, got {other:?}"),
        };
        assert_eq!(e.code, ErrorCode::Validation, "{what}");
        assert_eq!(e.next_action.as_deref(), Some("abstain"), "{what}");
        assert!(e.message.starts_with("TERMS_MISMATCH"), "{what}");
        assert!(
            e.violations.iter().any(|v| v.field == "evidence_refs"),
            "{what}: {:?}",
            e.violations
        );
    }
    assert_eq!(d.decisions().await, 0);

    // The unchanged fixture proposal is accepted, after the refusals.
    d.submit(run, good).await.unwrap();
    assert_eq!(d.decisions().await, 1);
}
