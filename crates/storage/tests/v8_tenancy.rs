//! Ennead_8 plan negotiation (A §4.2, §4.3, §5.3): plan options, the T1 override and the
//! `desk.decision_amendment` insert point. Handlers run as `desk_api` / `desk_worker`; the owner
//! pool only seeds and inspects.
use domain::enums::{Environment, FixtureId, PaceMode, RunVariant};
use domain::error::{ApiError, ErrorCode};
use domain::ids::RunId;
use domain::time::SystemClock;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use std::path::PathBuf;
use storage::admission::{self, ApproveInput, LiveGate};
use storage::decisions::{self, PrincipalCtx, SubmitContext};
use storage::plan_options::{self, PlanOverride};
use storage::research::{self, ResearchData, StartRunInput};
use storage::testkit::{role_pool, second_tenant, seeded, SeededTenant};
use storage::{tx, StorageError};

fn repo(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}

struct Desk {
    owner: PgPool,
    api: PgPool,
    t: SeededTenant,
}

const AMENDMENTS: &str = "SELECT count(*) FROM desk.decision_amendment";

async fn desk(owner: PgPool) -> Desk {
    let t = seeded(&owner).await;
    desk_for(owner, t).await
}

async fn desk_for(owner: PgPool, t: SeededTenant) -> Desk {
    // A @5 mandate revision, as an edit through the API makes once the label maps to @5.
    sqlx::query(
        "INSERT INTO desk.mandate_version
         SELECT (jsonb_populate_record(v, jsonb_build_object('revision', 2,
                 'strategy_version_ids', ARRAY['event-continuation@5']))).*
           FROM desk.mandate_version v WHERE v.mandate_id = $1 AND v.revision = 1",
    )
    .bind(t.ids.mandate.as_uuid())
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query("UPDATE desk.mandate SET active_revision = 2 WHERE mandate_id = $1")
        .bind(t.ids.mandate.as_uuid())
        .execute(&owner)
        .await
        .unwrap();
    let api = role_pool(&owner, "desk_api").await;
    Desk { owner, api, t }
}

fn refused<T: std::fmt::Debug>(r: Result<T, StorageError>) -> ApiError {
    match r {
        Err(e) => e.into(),
        Ok(v) => panic!("expected a refusal, got {v:?}"),
    }
}

impl Desk {
    fn who(&self) -> PrincipalCtx {
        PrincipalCtx {
            tenant: self.t.ids.tenant,
            user: Some(self.t.ids.user),
        }
    }

    async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(&self.owner)
            .await
            .unwrap()
    }

    #[allow(dead_code)]
    async fn sql(&self, sql: &str) {
        sqlx::raw_sql(sql).execute(&self.owner).await.unwrap();
    }

    /// A seed-42 full-team `earnings-session-t2` run with its pending decision.
    async fn pending(&self, key: &str) -> (RunId, ApproveInput) {
        let out = research::start_run(
            &self.api,
            self.t.ids.tenant,
            &repo("fixtures"),
            &repo("strategies"),
            StartRunInput {
                mandate_id: self.t.ids.mandate,
                fixture: FixtureId::EarningsSessionT2,
                variant: RunVariant::FullTeam,
                pace_mode: PaceMode::Seed,
                trigger: "test".into(),
                seed: 42,
                idempotency_key: format!("run-{key}"),
                request_hash: "h".into(),
                evaluation: None,
            },
            &SystemClock,
        )
        .await
        .unwrap();
        let run = out.run_id;
        let data = ResearchData::load(
            &repo("fixtures"),
            &repo("strategies"),
            FixtureId::EarningsSessionT2,
        )
        .unwrap();
        let mut tr = tx::scoped_read(&self.api, self.t.ids.tenant).await.unwrap();
        let record = research::run_record(&mut tr, run).await.unwrap();
        let m = research::mandate_state(&mut tr, record.mandate_id, None, Some(run))
            .await
            .unwrap();
        drop(tr);
        let (screen, ranking, _) = data.rank(&m.policy);
        let assessment =
            research::assess(&data, &screen, &ranking, &m, RunVariant::FullTeam).unwrap();
        let (_, sizing) = assessment.sizing.unwrap();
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
        let out = decisions::submit_proposal(
            &self.api,
            self.t.ids.tenant,
            run,
            proposal,
            SubmitContext::default(),
            &SystemClock,
        )
        .await
        .unwrap();
        (
            run,
            ApproveInput {
                decision_id: out.decision_id,
                proposal_digest: out.proposal_digest,
                account_id: self.t.ids.paper_account,
                environment: Environment::Paper,
                expires_at: out.expires_at,
                idem_key: format!("approve-{key}"),
            },
        )
    }

    async fn options(&self, input: &ApproveInput) -> plan_options::PlanOptionsDto {
        let mut t = tx::scoped_read(&self.api, self.t.ids.tenant).await.unwrap();
        plan_options::get(&mut t, input.decision_id, chrono::Utc::now())
            .await
            .unwrap()
    }

    /// The override for a grid point, with its digest from plan options.
    async fn point(&self, input: &ApproveInput, stop: Decimal, t2: Decimal) -> PlanOverride {
        let options = self.options(input).await;
        let p = options
            .points
            .iter()
            .find(|p| p.terms.stop_trigger == stop && p.terms.target2 == Some(t2))
            .unwrap_or_else(|| panic!("no grid point {stop}/{t2}"));
        PlanOverride {
            stop_trigger: stop,
            target2: Some(t2),
            terms_digest: p.terms_digest.clone(),
        }
    }

    async fn approve(
        &self,
        input: &ApproveInput,
        plan: Option<PlanOverride>,
    ) -> Result<decisions::DispositionDto, StorageError> {
        admission::accept_with_plan(
            &self.api,
            &self.who(),
            input.clone(),
            LiveGate::off(),
            false,
            plan,
        )
        .await
    }
}

mod platform_v8_tenancy {
    use super::*;

    /// RL-01/RL-03: tenant B, through `tx::scoped` as `desk_api`, sees none of tenant A's
    /// amendment, run evidence, plan options or attention items; A sees its own (control).
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn another_tenant_sees_no_amendment_evidence_plan_options_or_attention(pool: PgPool) {
        let a = desk(pool.clone()).await;
        let b_seed = second_tenant(&pool).await;
        let b = desk_for(pool.clone(), b_seed).await;
        let (run, input) = a.pending("tenancy").await;
        // A second pending decision stays pending, so A's attention has an item.
        let (_, pending_input) = a.pending("tenancy-pending").await;
        let plan = a.point(&input, dec!(49.60), dec!(51.00)).await;
        a.approve(&input, Some(plan)).await.unwrap();
        assert_eq!(a.count(AMENDMENTS).await, 1);

        // Control: A reads its own.
        let mut t = tx::scoped_read(&a.api, a.t.ids.tenant).await.unwrap();
        let own: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.decision_amendment")
            .fetch_one(&mut *t)
            .await
            .unwrap();
        assert_eq!(own, 1);
        drop(t);
        let mut t = tx::scoped_snapshot(&a.api, a.t.ids.tenant).await.unwrap();
        let mine = storage::attention::get(&mut t, a.t.ids.paper_account)
            .await
            .unwrap();
        drop(t);
        assert!(!mine.items.is_empty(), "A has attention items");
        let mut t = tx::scoped_snapshot(&a.api, a.t.ids.tenant).await.unwrap();
        storage::run_evidence::get(&mut t, run, Some(23), chrono::Utc::now())
            .await
            .unwrap();
        drop(t);

        // Tenant B: zero amendment rows (RLS), as desk_api and as desk_worker.
        for pool in [&b.api, &role_pool(&pool, "desk_worker").await] {
            let mut t = tx::scoped_read(pool, b.t.ids.tenant).await.unwrap();
            let n: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.decision_amendment")
                .fetch_one(&mut *t)
                .await
                .unwrap();
            assert_eq!(n, 0);
            let d: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.decision")
                .fetch_one(&mut *t)
                .await
                .unwrap();
            assert_eq!(d, 0, "B sees none of A's decisions");
        }

        // A's run evidence: not found for B.
        let mut t = tx::scoped_snapshot(&b.api, b.t.ids.tenant).await.unwrap();
        let e = storage::run_evidence::get(&mut t, run, Some(23), chrono::Utc::now()).await;
        drop(t);
        assert_eq!(refused(e).code, ErrorCode::NotFound);

        // A's plan options: not found for B, for the amended and the pending decision alike.
        for id in [input.decision_id, pending_input.decision_id] {
            let mut t = tx::scoped_read(&b.api, b.t.ids.tenant).await.unwrap();
            let o = plan_options::get(&mut t, id, chrono::Utc::now()).await;
            drop(t);
            assert_eq!(refused(o).code, ErrorCode::NotFound);
        }

        // B's attention read lists none of A's items, whether for A's account or its own.
        for account in [a.t.ids.paper_account, b.t.ids.paper_account] {
            let mut t = tx::scoped_snapshot(&b.api, b.t.ids.tenant).await.unwrap();
            match storage::attention::get(&mut t, account).await {
                Ok(dto) => assert!(dto.items.is_empty(), "{:?}", dto.items),
                Err(e) => assert_eq!(ApiError::from(e).code, ErrorCode::NotFound),
            }
        }
    }
}
