//! BE-GUARDS: the T1 policy path reads the account's automatic guards. Handlers run as
//! `desk_api`; the owner pool only seeds and inspects.
use domain::enums::{Environment, FixtureId, RunVariant};
use domain::ids::RunId;
use domain::proposal::Proposal;
use domain::time::SystemClock;
use sqlx::PgPool;
use std::path::PathBuf;
use storage::admission::{accept, ApproveInput};
use storage::decisions::{self, DecisionStatus, PrincipalCtx, SubmitContext};
use storage::guards::{self, Guards};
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
    fn who(&self) -> PrincipalCtx {
        PrincipalCtx {
            tenant: self.t.ids.tenant,
            user: Some(self.t.ids.user),
        }
    }

    async fn sql(&self, sql: &str) {
        sqlx::raw_sql(sql).execute(&self.owner).await.unwrap();
    }

    async fn guards(&self, g: Guards) {
        let mut t = tx::scoped(&self.api, self.t.ids.tenant).await.unwrap();
        guards::save(&mut t, &self.who(), self.t.ids.paper_account, g)
            .await
            .unwrap();
        t.commit().await.unwrap();
    }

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

    async fn submit(&self, number: u32) -> decisions::ProposalOutcomeDto {
        let run = self.run(number).await;
        let proposal = self.proposal(run).await;
        decisions::submit_proposal(
            &self.api,
            self.t.ids.tenant,
            run,
            proposal,
            SubmitContext::default(),
            &SystemClock,
        )
        .await
        .unwrap()
    }

    async fn approve(
        &self,
        out: &decisions::ProposalOutcomeDto,
        key: &str,
    ) -> Result<decisions::DispositionDto, StorageError> {
        let input = ApproveInput {
            decision_id: out.decision_id,
            proposal_digest: out.proposal_digest.clone(),
            account_id: self.t.ids.paper_account,
            environment: Environment::Paper,
            expires_at: out.expires_at,
            idem_key: key.to_string(),
        };
        accept(&self.api, &self.who(), input, false).await
    }

    async fn policy(&self, patch: &str) {
        self.sql(&format!(
            "UPDATE desk.mandate_version SET policy = policy || '{patch}'::jsonb"
        ))
        .await;
    }
}

const ON: Guards = Guards {
    daily_loss: true,
    stale_data: true,
    agent_timeout: true,
    uncovered: true,
    authority_expiry: true,
};

fn gate(out: &decisions::ProposalOutcomeDto) -> (DecisionStatus, Option<&str>) {
    (out.status, out.gate_message.as_deref())
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn guards_authority_expiry_is_read_by_t1(owner: PgPool) {
    let d = desk(owner).await;
    // The mandate authority expired before the fixture decision (15:10Z).
    d.policy(r#"{"authority_expires_at": "2026-11-20T15:00:00Z"}"#)
        .await;
    let out = d.submit(2001).await;
    assert_eq!(
        gate(&out),
        (
            DecisionStatus::Rejected,
            Some("Mandate authority has expired.")
        )
    );
    d.guards(Guards {
        authority_expiry: false,
        ..ON
    })
    .await;
    let out = d.submit(2002).await;
    assert_eq!(gate(&out), (DecisionStatus::PendingApproval, None));
    // T1 reads it again at approval: switched back on, the approval is refused.
    d.guards(ON).await;
    let e: domain::error::ApiError = d.approve(&out, "approve-guard-1").await.unwrap_err().into();
    assert_eq!(e.message, "Mandate authority has expired.");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn guards_stale_data_is_read_by_t1(owner: PgPool) {
    let d = desk(owner).await;
    d.policy(r#"{"max_quote_age_ms": 0}"#).await;
    let out = d.submit(2001).await;
    assert_eq!(
        gate(&out),
        (
            DecisionStatus::Rejected,
            Some("Quote is older than the mandate allows.")
        )
    );
    d.guards(Guards {
        stale_data: false,
        ..ON
    })
    .await;
    let out = d.submit(2002).await;
    assert_eq!(gate(&out), (DecisionStatus::PendingApproval, None));
    d.approve(&out, "approve-guard-2").await.expect("admitted");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn guards_daily_loss_is_read_by_t1(owner: PgPool) {
    let d = desk(owner).await;
    d.sql(&format!(
        "INSERT INTO desk.mandate_risk_state (tenant_id, mandate_id, latched_at, latch_reason)
         VALUES ('{}', '{}', '2026-11-20T14:00:00Z', 'test latch')",
        d.t.ids.tenant, d.t.ids.mandate
    ))
    .await;
    let out = d.submit(2001).await;
    assert_eq!(
        gate(&out),
        (
            DecisionStatus::Rejected,
            Some("Daily loss limit reached. New entries are blocked until reset.")
        )
    );
    d.guards(Guards {
        daily_loss: false,
        ..ON
    })
    .await;
    let out = d.submit(2002).await;
    assert_eq!(gate(&out), (DecisionStatus::PendingApproval, None));
}
