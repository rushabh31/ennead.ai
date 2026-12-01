//! Task B2: proposal submission, decisions, T1 admission and the order journal. Every handler call
//! runs as `desk_api`, so row-level security is real; the owner pool only seeds and inspects.
//! Test names start with `admission_`, `decisions_` or `orders_` (the acceptance filter).
use chrono::{Duration, Utc};
use domain::digest::canonical_digest;
use domain::enums::{Authority, Environment, FixtureId, OrderState, RunStatus, RunVariant};
use domain::error::{ApiError, ErrorCode};
use domain::ids::{MandateId, RunId};
use domain::proposal::Proposal;
use domain::time::SystemClock;
use execution::Side;
use ledger::ExecutionFact;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use std::path::PathBuf;
use storage::admission::{accept, ApproveInput};
use storage::decisions::{
    self, DecisionAuthority, DecisionStatus, DispositionKind, PrincipalCtx, SubmitContext,
};
use storage::research::{self, ResearchData};
use storage::testkit::{role_pool, second_tenant, seeded, SeededTenant};
use storage::{orders, tx, StorageError};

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

    async fn text(&self, sql: &str) -> String {
        sqlx::query_scalar::<_, Option<String>>(sql)
            .fetch_one(&self.owner)
            .await
            .unwrap()
            .unwrap_or_default()
    }

    async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(&self.owner)
            .await
            .unwrap()
    }

    /// A run waiting for its decision, as `start_run` leaves a research run.
    async fn run(&self, mandate: MandateId, number: u32) -> RunId {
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

    /// A pending decision on the seeded mandate and the matching approval request.
    async fn pending(&self, number: u32) -> (RunId, ApproveInput) {
        let run = self.run(self.t.ids.mandate, number).await;
        self.pending_for(run, &format!("approve-{number}")).await
    }

    async fn pending_for(&self, run: RunId, key: &str) -> (RunId, ApproveInput) {
        let proposal = self.proposal(run).await;
        let account = proposal.account_id;
        let out = self.submit_as(proposal, None).await.unwrap();
        assert_eq!(out.status, DecisionStatus::PendingApproval);
        let input = ApproveInput {
            decision_id: out.decision_id,
            proposal_digest: out.proposal_digest,
            account_id: account,
            environment: Environment::Paper,
            expires_at: out.expires_at,
            idem_key: key.to_string(),
        };
        (run, input)
    }

    async fn approve(
        &self,
        input: ApproveInput,
    ) -> Result<decisions::DispositionDto, StorageError> {
        accept(&self.api, &self.who(), input, false).await
    }

    async fn decision(&self, id: domain::ids::DecisionId) -> decisions::DecisionDto {
        let mut t = tx::scoped_snapshot(&self.api, self.t.ids.tenant)
            .await
            .unwrap();
        decisions::get_decision(&mut t, id).await.unwrap()
    }

    /// A second active mandate on the paper account with the seeded terms and `capital`.
    async fn second_mandate(&self, capital: Decimal) -> MandateId {
        let id = MandateId::new_v4();
        let seeded = self.t.ids.mandate;
        self.sql(&format!(
            "INSERT INTO desk.mandate
               SELECT (jsonb_populate_record(m, jsonb_build_object('mandate_id','{id}'))).*
                 FROM desk.mandate m WHERE mandate_id = '{seeded}';
             INSERT INTO desk.mandate_version
               SELECT (jsonb_populate_record(v, jsonb_build_object('mandate_id','{id}'))).*
                 FROM desk.mandate_version v WHERE mandate_id = '{seeded}';
             INSERT INTO desk.mandate_allocation
               SELECT (jsonb_populate_record(a, jsonb_build_object('mandate_id','{id}'))).*
                 FROM desk.mandate_allocation a WHERE mandate_id = '{seeded}';"
        ))
        .await;
        self.capital(id, capital).await;
        id
    }

    async fn capital(&self, mandate: MandateId, capital: Decimal) {
        self.sql(&format!(
            "UPDATE desk.mandate_version SET capital_usd = {capital} WHERE mandate_id = '{mandate}';
             UPDATE desk.mandate_allocation SET available_usd = {capital}
              WHERE mandate_id = '{mandate}';"
        ))
        .await;
    }

    async fn critical_break(&self) {
        self.sql(&format!(
            "INSERT INTO desk.reconciliation_break (tenant_id, break_id, account_id, environment,
               kind, severity, details)
             VALUES ('{}', gen_random_uuid(), '{}', 'paper', 'cash_mismatch', 'critical', '{{}}')",
            self.t.ids.tenant, self.t.ids.paper_account
        ))
        .await;
    }
}

fn refused<T: std::fmt::Debug>(result: Result<T, StorageError>) -> ApiError {
    match result {
        Err(e) => e.into(),
        Ok(v) => panic!("expected a refusal, got {v:?}"),
    }
}

const INTENTS: &str = "SELECT COUNT(*) FROM desk.order_intent";
const RESUMES: &str = "SELECT COUNT(*) FROM desk.research_job WHERE kind = 'run.resume'";

// ----- submit_proposal and decision reads -----------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn decisions_review_authority_creates_a_pending_decision(pool: PgPool) {
    let d = desk(pool).await;
    let run = d.run(d.t.ids.mandate, 2001).await;
    let proposal = d.proposal(run).await;
    let out = d.submit_as(proposal.clone(), None).await.unwrap();
    assert_eq!(out.status, DecisionStatus::PendingApproval);
    assert_eq!(out.authority, DecisionAuthority::ApprovalRequired);
    assert_eq!(out.run_status, RunStatus::Researching);
    assert_eq!(out.proposal_digest, canonical_digest(&proposal));
    assert_eq!(out.expires_at, d.data.fx.expires_at());
    assert_eq!(
        d.text("SELECT awaiting || ':' || bar FROM desk.run_clock")
            .await,
        "approval:0"
    );
    assert_eq!(
        d.count(
            "SELECT COUNT(*) FROM desk.trace_event
                  WHERE event_type = 'approval.requested' AND NOT tape"
        )
        .await,
        1
    );
    // Submitting the same proposal again returns the same decision.
    let again = d.submit_as(proposal, None).await.unwrap();
    assert_eq!(again.decision_id, out.decision_id);
    assert_eq!(d.count("SELECT COUNT(*) FROM desk.decision").await, 1);

    let dto = d.decision(out.decision_id).await;
    assert_eq!(dto.gate_message, None);
    assert_eq!(dto.review.headline, "Buy 40 KITE · Limit $50.05");
    assert_eq!(dto.review.mandate_name, "Event-driven equities");
    assert_eq!(dto.review.cash_reservation, dec!(2003.00));
    assert_eq!(dto.review.planned_loss_allowance, dec!(25.00));
    assert_eq!(dto.review.stop_trigger, dec!(49.50));
    assert_eq!(dto.review.modeled_gap_loss, dec!(46.60));
    assert_eq!(dto.review.expected_model_cost, dec!(0.84));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn decisions_terms_that_differ_from_the_recomputation_are_rejected(pool: PgPool) {
    let d = desk(pool).await;
    let run = d.run(d.t.ids.mandate, 2001).await;
    let good = d.proposal(run).await;
    type Change = fn(&mut Proposal);
    let changes: [(&str, Change); 6] = [
        ("quantity", |p| p.quantity = 39),
        ("cash_reservation", |p| p.cash_reservation = dec!(1.00)),
        ("limit_price", |p| p.limit_price = dec!(50.10)),
        ("stop_trigger", |p| p.stop_trigger = dec!(49.00)),
        ("expires_at", |p| p.expires_at += Duration::hours(1)),
        ("stress_loss", |p| p.stress_loss = dec!(1.00)),
    ];
    for (field, change) in changes {
        let mut p = good.clone();
        change(&mut p);
        let e = refused(d.submit_as(p, None).await);
        assert_eq!(e.code, ErrorCode::Validation, "{field}");
        assert_eq!(e.next_action.as_deref(), Some("abstain"), "{field}");
        assert!(e.message.starts_with("TERMS_MISMATCH"), "{field}");
        assert!(e.violations.iter().any(|v| v.field == field), "{field}");
    }
    assert_eq!(d.count("SELECT COUNT(*) FROM desk.decision").await, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn decisions_gate_failure_rejects_and_abstains(pool: PgPool) {
    let d = desk(pool).await;
    let run = d.run(d.t.ids.mandate, 2001).await;
    let proposal = d.proposal(run).await;
    d.sql("UPDATE desk.mandate SET paused = true").await;
    let out = d.submit_as(proposal, None).await.unwrap();
    assert_eq!(out.status, DecisionStatus::Rejected);
    assert_eq!(out.run_status, RunStatus::Abstained);
    assert_eq!(out.gate_message.as_deref(), Some("Mandate is paused."));
    assert_eq!(
        d.text("SELECT terminal_reason_code || '|' || reason FROM desk.workflow_run")
            .await,
        "MANDATE_PAUSED|Mandate is paused."
    );
    assert_eq!(
        d.text(
            "SELECT display_title || '|' || display_detail || '|' || display_bar
                  FROM desk.trace_event WHERE event_type = 'run.abstained' AND tape"
        )
        .await,
        "Entry blocked|Mandate is paused.|6"
    );
    assert_eq!(
        d.text("SELECT bar || ':' || terminal FROM desk.run_clock")
            .await,
        "6:true"
    );
    assert_eq!(
        d.count("SELECT COUNT(*) FROM desk.receipt_revision").await,
        1
    );
    assert_eq!(d.count(INTENTS).await, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn decisions_research_only_authority_abstains(pool: PgPool) {
    let d = desk(pool).await;
    d.sql("UPDATE desk.mandate_version SET authority = 'research_only'")
        .await;
    let run = d.run(d.t.ids.mandate, 2001).await;
    let proposal = d.proposal(run).await;
    let out = d.submit_as(proposal, None).await.unwrap();
    assert_eq!(out.authority, DecisionAuthority::ResearchOnly);
    assert_eq!(out.status, DecisionStatus::Rejected);
    assert_eq!(out.run_status, RunStatus::Abstained);
    assert_eq!(out.gate_message.as_deref(), Some("Research-only mandate."));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn decisions_mandate_authority_admits_without_moving_the_clock(pool: PgPool) {
    let d = desk(pool).await;
    let run = d.run(d.t.ids.mandate, 2001).await;
    let proposal = d.proposal(run).await;
    let out = d
        .submit_as(proposal.clone(), Some(Authority::AutoPaper))
        .await
        .unwrap();
    assert_eq!(out.authority, DecisionAuthority::MandateAuthorized);
    assert_eq!(out.status, DecisionStatus::AutoAuthorized);
    assert_eq!(out.run_status, RunStatus::Researching);
    assert_eq!(d.count(INTENTS).await, 1);
    assert_eq!(d.count(RESUMES).await, 0, "the graph never interrupted");
    assert_eq!(
        d.text("SELECT disposition || ':' || (actor_user_id IS NULL) FROM desk.approval")
            .await,
        "mandate_authorized:true"
    );
    assert_eq!(
        d.text("SELECT bar || ':' || COALESCE(awaiting, '-') FROM desk.run_clock")
            .await,
        "0:-"
    );
    let again = d
        .submit_as(proposal, Some(Authority::AutoPaper))
        .await
        .unwrap();
    assert_eq!(again.decision_id, out.decision_id);
    assert_eq!(d.count(INTENTS).await, 1);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn decisions_refused_mandate_authority_abstains(pool: PgPool) {
    let d = desk(pool).await;
    let run = d.run(d.t.ids.mandate, 2001).await;
    let proposal = d.proposal(run).await;
    d.sql("UPDATE desk.account SET egress_enabled = false")
        .await;
    let out = d
        .submit_as(proposal, Some(Authority::AutoPaper))
        .await
        .unwrap();
    assert_eq!(out.status, DecisionStatus::Rejected);
    assert_eq!(out.run_status, RunStatus::Abstained);
    assert!(out.gate_message.is_some());
    assert_eq!(d.count(INTENTS).await, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn decisions_gate_message_is_re_evaluated_on_read(pool: PgPool) {
    let d = desk(pool).await;
    let (_, input) = d.pending(2001).await;
    d.sql("UPDATE desk.account SET paused = true").await;
    assert_eq!(
        d.decision(input.decision_id).await.gate_message.as_deref(),
        Some("Account is paused. New exposure is blocked.")
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn decisions_decline_ends_the_run_once(pool: PgPool) {
    let d = desk(pool).await;
    let (_, input) = d.pending(2001).await;
    let id = input.decision_id;
    let out = decisions::decline(&d.api, &d.who(), id, "decline-1", Some("no".into()))
        .await
        .unwrap();
    assert_eq!(out.disposition, DispositionKind::Declined);
    assert_eq!(out.run_status, RunStatus::Declined);
    assert!(!out.replayed);
    for key in ["decline-1", "decline-2"] {
        let reason = (key == "decline-1").then(|| "no".to_string());
        let again = decisions::decline(&d.api, &d.who(), id, key, reason)
            .await
            .unwrap();
        assert!(again.replayed, "{key}");
    }
    assert_eq!(d.decision(id).await.status, DecisionStatus::Declined);
    assert_eq!(
        d.text("SELECT bar || ':' || terminal FROM desk.run_clock")
            .await,
        "10:true"
    );
    assert_eq!(
        d.text(
            "SELECT display_title || '|' || display_bar FROM desk.trace_event
                 WHERE event_type = 'approval.declined' AND tape"
        )
        .await,
        "Proposal declined|10"
    );
    assert_eq!(
        d.count(
            "SELECT COUNT(*) FROM desk.activity
                  WHERE kind = 'Execution' AND message = 'R-2001 · Declined'"
        )
        .await,
        1
    );
    assert_eq!(
        d.text("SELECT body->>'receipt_kind' FROM desk.receipt_revision")
            .await,
        "declined"
    );
    assert_eq!(
        d.text("SELECT payload->>'disposition' FROM desk.research_job")
            .await,
        "declined"
    );
    assert_eq!(d.count(RESUMES).await, 1);
    assert_eq!(refused(d.approve(input).await).code, ErrorCode::Conflict);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn decisions_requote_supersedes_an_expired_decision(pool: PgPool) {
    let d = desk(pool).await;
    let (_, input) = d.pending(2001).await;
    let old = input.decision_id;
    d.sql("UPDATE desk.run_clock SET bar = 12").await;
    assert_eq!(
        refused(d.approve(input.clone()).await).code,
        ErrorCode::Expired
    );

    let new = decisions::requote(&d.api, &d.who(), old, "requote-1", &repo("fixtures"))
        .await
        .unwrap();
    assert_ne!(new.decision_id, old);
    assert_ne!(new.proposal_digest, input.proposal_digest);
    assert_eq!(new.status, DecisionStatus::PendingApproval);
    assert_eq!(
        new.proposal.decided_at,
        d.data.fx.session_start + Duration::minutes(12)
    );
    assert_eq!(
        new.expires_at,
        d.data.fx.session_start + Duration::minutes(13)
    );
    assert_eq!(new.proposal_digest, canonical_digest(&new.proposal));
    // Ennead_8 A §5.4.1: the requote's snapshot pins only the fixture's own three versions, even
    // with event-continuation@5 loaded as a fourth fixture manifest.
    let pinned = d
        .text(&format!(
            "SELECT string_agg(v->>0, ',' ORDER BY v->>0) FROM desk.snapshot s,
                    jsonb_array_elements(s.manifest->'strategy_versions') v
              WHERE s.snapshot_id = '{}'",
            new.proposal.snapshot_id
        ))
        .await;
    assert_eq!(
        pinned,
        "event-continuation@3,range-breakout@2,trend-following@4"
    );
    assert_eq!(
        d.count("SELECT count(*) FROM desk.strategy_version WHERE strategy_version_id = 'event-continuation@5'")
            .await,
        1
    );
    assert_eq!(d.decision(old).await.status, DecisionStatus::Superseded);
    let replayed = decisions::requote(&d.api, &d.who(), old, "requote-1", &repo("fixtures"))
        .await
        .unwrap();
    assert_eq!(replayed, new);

    let approved = d
        .approve(ApproveInput {
            decision_id: new.decision_id,
            proposal_digest: new.proposal_digest,
            expires_at: new.expires_at,
            idem_key: "approve-new".into(),
            ..input
        })
        .await
        .unwrap();
    assert_eq!(approved.run_status, RunStatus::Accepted);
    assert_eq!(
        d.text("SELECT bar::text FROM desk.run_clock").await,
        "12",
        "the clock never moves back"
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn decisions_requote_at_the_same_instant_has_a_new_digest(pool: PgPool) {
    let d = desk(pool).await;
    let (_, input) = d.pending(2001).await;
    let new = decisions::requote(
        &d.api,
        &d.who(),
        input.decision_id,
        "requote-1",
        &repo("fixtures"),
    )
    .await
    .unwrap();
    assert_ne!(new.proposal_digest, input.proposal_digest);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn decisions_requote_with_a_failing_gate_keeps_the_original(pool: PgPool) {
    let d = desk(pool).await;
    let (_, input) = d.pending(2001).await;
    d.sql("UPDATE desk.mandate SET paused = true").await;
    let result = decisions::requote(
        &d.api,
        &d.who(),
        input.decision_id,
        "requote-1",
        &repo("fixtures"),
    )
    .await;
    let e = refused(result);
    assert_eq!(e.code, ErrorCode::PolicyRejected);
    assert_eq!(e.message, "Mandate is paused.");
    assert_eq!(
        d.decision(input.decision_id).await.status,
        DecisionStatus::PendingApproval
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn decisions_abstain_releases_model_budget_and_repeats_safely(pool: PgPool) {
    let d = desk(pool).await;
    let run = d.run(d.t.ids.mandate, 2001).await;
    storage::usage::reserve(
        &d.api,
        d.t.ids.tenant,
        storage::usage::ReserveRequest {
            run_id: run,
            role: domain::enums::RoleKey::Challenger,
            logical_invocation: "challenge:1".into(),
            max_cost: dec!(0.08),
        },
    )
    .await
    .unwrap();
    for _ in 0..2 {
        decisions::abstain(
            &d.api,
            d.t.ids.tenant,
            run,
            "HARD_OBJECTION",
            "The challenger raised a hard objection.",
            6,
            5,
        )
        .await
        .unwrap();
    }
    assert_eq!(
        d.text("SELECT status || ':' || terminal_reason_code FROM desk.workflow_run")
            .await,
        "Abstained:HARD_OBJECTION"
    );
    assert_eq!(
        d.count("SELECT COUNT(*) FROM desk.trace_event WHERE event_type = 'run.abstained'")
            .await,
        1
    );
    assert_eq!(
        d.count("SELECT COUNT(*) FROM desk.usage_reservation WHERE state = 'released'")
            .await,
        1
    );
    assert_eq!(
        d.count("SELECT COUNT(*) FROM desk.usage_budget WHERE reserved_usd = 0")
            .await,
        2
    );
    assert_eq!(
        d.count("SELECT COUNT(*) FROM desk.receipt_revision").await,
        1
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn decisions_abstain_cannot_undo_an_admitted_order(pool: PgPool) {
    let d = desk(pool).await;
    let (run, input) = d.pending(2001).await;
    d.approve(input).await.unwrap();
    let result = decisions::abstain(&d.api, d.t.ids.tenant, run, "DEADLINE", "late", 6, 2).await;
    assert_eq!(refused(result).code, ErrorCode::Conflict);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn decisions_abstain_ends_a_run_whose_entry_died_unfilled(pool: PgPool) {
    let d = desk(pool).await;
    let (run, input) = d.pending(2001).await;
    d.approve(input).await.unwrap();
    d.sql("UPDATE desk.order_intent SET state = 'expired', leaves_qty = 0")
        .await;
    let reason = "Entry expired before dispatch.";
    decisions::abstain(&d.api, d.t.ids.tenant, run, "EXPIRED", reason, 11, -1)
        .await
        .unwrap();
    assert_eq!(
        d.text("SELECT status || '|' || reason FROM desk.workflow_run")
            .await,
        "Abstained|Entry expired before dispatch."
    );
}

// ----- T1 -------------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn admission_two_mandates_cannot_both_take_the_last_thousand(pool: PgPool) {
    let d = desk(pool).await;
    d.sql("UPDATE desk.account SET available_usd = 1000 WHERE environment = 'paper'")
        .await;
    d.capital(d.t.ids.mandate, dec!(802)).await;
    let other = d.second_mandate(dec!(802)).await;
    let (_, a) = d.pending(2001).await;
    let run = d.run(other, 2002).await;
    let (_, b) = d.pending_for(run, "approve-2002").await;

    let (first, second) = tokio::join!(d.approve(a), d.approve(b));
    let results = [first, second];
    assert_eq!(
        results.iter().filter(|r| r.is_ok()).count(),
        1,
        "{results:?}"
    );
    let loser = results.into_iter().find_map(Result::err).unwrap();
    assert_eq!(ApiError::from(loser).code, ErrorCode::PolicyRejected);
    assert_eq!(d.count(INTENTS).await, 1);
    assert_eq!(
        d.text(
            "SELECT available_usd::numeric(10,2) || ':' || reserved_usd::numeric(10,2)
                  FROM desk.account WHERE environment = 'paper'"
        )
        .await,
        "198.20:801.80"
    );
}

/// A shared paper venue dates fills in wall time, after the run's session clock. A loss booked
/// there still counts against the mandate's limits.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn admission_counts_losses_dated_after_the_run_clock(pool: PgPool) {
    let d = desk(pool).await;
    let (run, input) = d.pending(2001).await;
    let at: chrono::DateTime<Utc> = "2026-12-02T15:00:00Z".parse().unwrap();
    let worker = role_pool(&d.owner, "desk_worker").await;
    let mut t = tx::scoped(&worker, d.t.ids.tenant).await.unwrap();
    for (id, side, price) in [("L1", Side::Buy, dec!(500)), ("L2", Side::Sell, dec!(1))] {
        storage::ledger::post_execution(
            &mut t,
            d.t.ids.tenant,
            d.t.ids.paper_account,
            Environment::Paper,
            &ExecutionFact {
                execution_id: id.into(),
                instrument_id: "SYN:KITE".into(),
                side,
                qty: 1,
                price,
                fee: dec!(0),
                at,
                mandate_id: d.t.ids.mandate,
                run_id: Some(run),
            },
        )
        .await
        .unwrap();
    }
    t.commit().await.unwrap();

    let mut t = tx::scoped_snapshot(&d.api, d.t.ids.tenant).await.unwrap();
    let loss = storage::limits::account_loss_headroom(
        &mut t,
        d.t.ids.paper_account,
        Environment::Paper,
        d.data.fx.session_start,
    )
    .await
    .unwrap()
    .unwrap();
    drop(t);
    assert_eq!(loss.daily_loss_used, dec!(499));

    let error = refused(d.approve(input).await);
    assert_eq!(error.code, ErrorCode::PolicyRejected, "{error:?}");
    assert!(
        format!("{error:?}").to_lowercase().contains("loss"),
        "{error:?}"
    );
    assert_eq!(d.count(INTENTS).await, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn admission_approval_reserves_cash_and_replays(pool: PgPool) {
    let d = desk(pool).await;
    let (_, input) = d.pending(2001).await;
    let out = d.approve(input.clone()).await.unwrap();
    assert_eq!(out.disposition, DispositionKind::Approved);
    assert_eq!(out.run_status, RunStatus::Accepted);
    assert!(!out.replayed);
    let intent = out.intent_id.expect("intent");
    // The same request, and a second tab with another key, see the prior disposition.
    for key in [input.idem_key.clone(), "another-tab".into()] {
        let again = d
            .approve(ApproveInput {
                idem_key: key,
                ..input.clone()
            })
            .await
            .unwrap();
        assert!(again.replayed);
        assert_eq!(again.intent_id, Some(intent));
    }
    assert_eq!(d.count(INTENTS).await, 1);
    assert_eq!(d.count(RESUMES).await, 1);
    assert_eq!(
        d.text("SELECT payload::text FROM desk.research_job").await,
        r#"{"disposition": "approved"}"#
    );
    assert_eq!(
        d.text(
            "SELECT bar || ':' || pace_mode || ':' || COALESCE(awaiting, '-')
                  FROM desk.run_clock"
        )
        .await,
        "11:stream:-"
    );
    assert_eq!(
        d.text(
            "SELECT string_agg(event_type, ',' ORDER BY seq) FROM desk.trace_event
                 WHERE event_type <> 'approval.requested'"
        )
        .await,
        "approval.granted,risk.reserved"
    );
    assert_eq!(
        d.count("SELECT COUNT(*) FROM desk.activity WHERE kind = 'Paper trace'")
            .await,
        0
    );
    assert_eq!(
        d.text(
            "SELECT state || ':' || event_type FROM desk.order_intent
                  JOIN desk.outbox USING (tenant_id, intent_id)"
        )
        .await,
        "ready:entry.ready"
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn admission_uses_a_wall_clock_intent_expiry(pool: PgPool) {
    // The fixture decision expires at 15:11:00 simulated time, long before or after today; the
    // intent expiry passed to `reserve_entry` must still be in the wall-clock future.
    let d = desk(pool).await;
    let (_, input) = d.pending(2001).await;
    d.approve(input).await.unwrap();
    let expiry: chrono::DateTime<Utc> =
        sqlx::query_scalar("SELECT expires_at FROM desk.order_intent")
            .fetch_one(&d.owner)
            .await
            .unwrap();
    let left = expiry - Utc::now();
    assert!(
        left > Duration::hours(23) && left <= Duration::hours(24),
        "{left}"
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn admission_expired_decision_is_gone(pool: PgPool) {
    let d = desk(pool).await;
    let (_, input) = d.pending(2001).await;
    d.sql("UPDATE desk.run_clock SET bar = 11").await;
    for _ in 0..2 {
        let e = refused(d.approve(input.clone()).await);
        assert_eq!((e.code, e.http_status()), (ErrorCode::Expired, 410));
    }
    assert_eq!(
        d.decision(input.decision_id).await.status,
        DecisionStatus::Expired
    );
    assert_eq!(d.count(INTENTS).await, 0);
    assert_eq!(
        d.count("SELECT COUNT(*) FROM desk.trace_event WHERE event_type = 'approval.expired'")
            .await,
        1
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn admission_mandate_revision_change_requires_a_requote(pool: PgPool) {
    let d = desk(pool).await;
    let (_, input) = d.pending(2001).await;
    d.sql(
        "INSERT INTO desk.mandate_version
           SELECT (jsonb_populate_record(v, jsonb_build_object('revision', 2))).*
             FROM desk.mandate_version v;
         UPDATE desk.mandate SET current_revision = 2, active_revision = 2;",
    )
    .await;
    let e = refused(d.approve(input.clone()).await);
    assert_eq!((e.code, e.http_status()), (ErrorCode::RequoteRequired, 409));
    let current = e.current.expect("preview");
    assert_eq!(current["proposal"]["mandate_revision"], 2);
    assert_eq!(d.count(INTENTS).await, 0);
    assert_eq!(
        d.decision(input.decision_id).await.status,
        DecisionStatus::PendingApproval
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn admission_changed_size_requires_a_requote(pool: PgPool) {
    let d = desk(pool).await;
    let (_, input) = d.pending(2001).await;
    d.sql("UPDATE desk.mandate_allocation SET available_usd = 1000")
        .await;
    let e = refused(d.approve(input).await);
    assert_eq!(e.code, ErrorCode::RequoteRequired);
    assert_eq!(d.count(INTENTS).await, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn admission_paused_mandate_and_account_block_entry(pool: PgPool) {
    let d = desk(pool).await;
    let (_, input) = d.pending(2001).await;
    d.sql("UPDATE desk.mandate SET paused = true").await;
    let e = refused(d.approve(input.clone()).await);
    assert_eq!(
        (e.code, e.message.as_str()),
        (ErrorCode::PolicyRejected, "Mandate is paused.")
    );
    d.sql("UPDATE desk.mandate SET paused = false; UPDATE desk.account SET paused = true")
        .await;
    let e = refused(d.approve(input).await);
    assert_eq!((e.code, e.http_status()), (ErrorCode::Paused, 409));
    assert_eq!(d.count(INTENTS).await, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn admission_outstanding_order_blocks_a_second_entry(pool: PgPool) {
    let d = desk(pool).await;
    d.capital(d.t.ids.mandate, dec!(802)).await;
    let (_, a) = d.pending(2001).await;
    let (_, b) = d.pending(2002).await;
    d.approve(a).await.unwrap();
    let e = refused(d.approve(b).await);
    assert_eq!(e.message, "This mandate has an outstanding order.");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn admission_critical_break_or_disabled_egress_blocks_entry(pool: PgPool) {
    let d = desk(pool).await;
    let (_, input) = d.pending(2001).await;
    d.sql("UPDATE desk.account SET egress_enabled = false")
        .await;
    assert_eq!(
        refused(d.approve(input.clone()).await).code,
        ErrorCode::Paused
    );
    d.sql("UPDATE desk.account SET egress_enabled = true").await;
    d.critical_break().await;
    let e = refused(d.approve(input).await);
    assert_eq!(e.code, ErrorCode::Paused);
    assert_eq!(e.retry_class, domain::error::RetryClass::AfterReconcile);
    assert_eq!(d.count(INTENTS).await, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn admission_live_and_mismatched_requests_are_refused(pool: PgPool) {
    let d = desk(pool).await;
    let (_, input) = d.pending(2001).await;
    let e = refused(
        d.approve(ApproveInput {
            environment: Environment::Live,
            ..input.clone()
        })
        .await,
    );
    assert_eq!((e.code, e.http_status()), (ErrorCode::LiveDisabled, 403));
    for wrong in [
        ApproveInput {
            proposal_digest: format!("sha256:{}", "0".repeat(64)),
            ..input.clone()
        },
        ApproveInput {
            account_id: d.t.ids.live_account,
            ..input.clone()
        },
        ApproveInput {
            expires_at: input.expires_at + Duration::seconds(1),
            ..input.clone()
        },
    ] {
        assert_eq!(refused(d.approve(wrong).await).code, ErrorCode::Conflict);
    }
    d.approve(input.clone()).await.unwrap();
    let reused = ApproveInput {
        proposal_digest: "sha256:other".into(),
        ..input
    };
    assert_eq!(
        refused(d.approve(reused).await).code,
        ErrorCode::IdempotencyConflict
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn admission_is_isolated_between_tenants(pool: PgPool) {
    let d = desk(pool).await;
    let (_, input) = d.pending(2001).await;
    let other = second_tenant(&d.owner).await;
    let intruder = PrincipalCtx {
        tenant: other.ids.tenant,
        user: Some(other.ids.user),
    };
    let e = refused(accept(&d.api, &intruder, input.clone(), false).await);
    assert_eq!(e.code, ErrorCode::NotFound);
    let declined =
        decisions::decline(&d.api, &intruder, input.decision_id, "intruder-1", None).await;
    assert_eq!(refused(declined).code, ErrorCode::NotFound);
    let book = {
        let mut t = tx::scoped_snapshot(&d.api, other.ids.tenant).await.unwrap();
        orders::journal(&mut t, d.t.ids.paper_account).await
    };
    assert_eq!(refused(book).code, ErrorCode::NotFound);
}

// ----- journal, pause, cancel, flatten --------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn orders_journal_shows_the_admitted_entry(pool: PgPool) {
    let d = desk(pool).await;
    let (run, input) = d.pending(2001).await;
    let account = d.t.ids.paper_account;
    let read = || async {
        let mut t = tx::scoped_snapshot(&d.api, d.t.ids.tenant).await.unwrap();
        orders::journal(&mut t, account).await.unwrap()
    };
    let empty = read().await;
    assert!(empty.items.is_empty());
    assert_eq!(empty.broker_read_at, None);
    d.approve(input).await.unwrap();
    let book = read().await;
    let item = &book.items[0];
    assert_eq!(
        (
            item.run_id,
            item.display_id.as_str(),
            item.instrument.as_str()
        ),
        (run, "R-2001", "KITE")
    );
    assert_eq!((item.status, item.shares_held), (RunStatus::Accepted, 0));
    assert_eq!(item.reservation.reserved, dec!(2003));
    assert_eq!(item.reservation.state, "held");
    let order = &item.orders[0];
    assert_eq!(
        (order.state, order.quantity, order.leaves_qty),
        (OrderState::Ready, 40, 40)
    );
    assert!(order.cancelable);
    assert_eq!(order.limit_price, Some(dec!(50.05)));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn orders_pause_and_resume_the_account(pool: PgPool) {
    let d = desk(pool).await;
    let account = d.t.ids.paper_account;
    let (_, input) = d.pending(2001).await;
    d.approve(input).await.unwrap();
    d.sql("UPDATE desk.order_intent SET state = 'acknowledged'")
        .await;
    let who = d.who();
    let paused = orders::pause_account(&d.api, &who, account, "stop", "pause-001", true)
        .await
        .unwrap();
    assert_eq!(
        (paused.paused, paused.pause_epoch, paused.in_flight),
        (true, 1, 1)
    );
    let again = orders::pause_account(&d.api, &who, account, "stop", "pause-001", true)
        .await
        .unwrap();
    assert_eq!(again, paused);
    let still = orders::pause_account(&d.api, &who, account, "stop", "pause-002", true)
        .await
        .unwrap();
    assert_eq!(still.pause_epoch, 1);
    d.critical_break().await;
    let blocked = orders::pause_account(&d.api, &who, account, "go", "resume-001", false).await;
    assert_eq!(refused(blocked).http_status(), 409);
    d.sql(
        "UPDATE desk.reconciliation_break SET status = 'resolved';
           UPDATE desk.account SET egress_enabled = false",
    )
    .await;
    let blocked = orders::pause_account(&d.api, &who, account, "go", "resume-002", false).await;
    assert_eq!(refused(blocked).http_status(), 409);
    d.sql("UPDATE desk.account SET egress_enabled = true").await;
    let resumed = orders::pause_account(&d.api, &who, account, "go", "resume-003", false)
        .await
        .unwrap();
    assert_eq!((resumed.paused, resumed.pause_epoch), (false, 2));
    assert_eq!(d.count("SELECT COUNT(*) FROM desk.pause_event").await, 2);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn orders_cancel_queues_the_request_for_the_worker(pool: PgPool) {
    let d = desk(pool).await;
    let (_, input) = d.pending(2001).await;
    let intent = d.approve(input).await.unwrap().intent_id.unwrap();
    let who = d.who();
    let out = orders::request_cancel(&d.api, &who, intent, "cancel-001")
        .await
        .unwrap();
    assert_eq!(out.state, OrderState::CancelPending);
    assert!(!out.cancelable);
    for key in ["cancel-001", "cancel-002"] {
        let again = orders::request_cancel(&d.api, &who, intent, key)
            .await
            .unwrap();
        assert_eq!(again.state, OrderState::CancelPending);
    }
    assert_eq!(
        d.text(
            "SELECT string_agg(event_type, ',' ORDER BY seq) FROM desk.outbox
                 WHERE published_at IS NULL"
        )
        .await,
        "entry.ready,cancel.requested"
    );
    // The money stays reserved until the worker resolves the cancel.
    assert_eq!(
        d.count("SELECT COUNT(*) FROM desk.risk_reservation WHERE state = 'held'")
            .await,
        1
    );
    assert_eq!(
        d.count(
            "SELECT COUNT(*) FROM desk.trace_event
                  WHERE event_type = 'order.cancel_requested'"
        )
        .await,
        1
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn orders_cancel_refuses_unresolved_and_terminal_orders(pool: PgPool) {
    let d = desk(pool).await;
    let (_, input) = d.pending(2001).await;
    let intent = d.approve(input).await.unwrap().intent_id.unwrap();
    for (n, state) in ["submitting", "submission_unknown", "filled"]
        .iter()
        .enumerate()
    {
        d.sql(&format!("UPDATE desk.order_intent SET state = '{state}'"))
            .await;
        let key = format!("cancel-10{n}");
        let result = orders::request_cancel(&d.api, &d.who(), intent, &key).await;
        assert_eq!(refused(result).code, ErrorCode::Conflict, "{state}");
    }
    let missing = domain::ids::IntentId::new_v4();
    let result = orders::request_cancel(&d.api, &d.who(), missing, "cancel-200").await;
    assert_eq!(refused(result).code, ErrorCode::NotFound);
}
