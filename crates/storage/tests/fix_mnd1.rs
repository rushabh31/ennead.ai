//! MND-1: mandate policy gates through submit, read, T1 and requote, as `desk_api`.
//! Harness copied from `admission_trading.rs` (read-only for this batch).
use domain::enums::{Authority, Environment, FixtureId, RunStatus, RunVariant};
use domain::error::{ApiError, ErrorCode};
use domain::ids::{MandateId, RunId};
use domain::proposal::Proposal;
use domain::time::SystemClock;
use sqlx::PgPool;
use std::path::PathBuf;
use storage::admission::{accept, ApproveInput};
use storage::decisions::{self, DecisionStatus, PrincipalCtx, SubmitContext};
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

    async fn requote(
        &self,
        id: domain::ids::DecisionId,
    ) -> Result<decisions::DecisionDto, StorageError> {
        decisions::requote(&self.api, &self.who(), id, "requote-1", &repo("fixtures")).await
    }

    async fn decision(&self, id: domain::ids::DecisionId) -> decisions::DecisionDto {
        let mut t = tx::scoped_snapshot(&self.api, self.t.ids.tenant)
            .await
            .unwrap();
        decisions::get_decision(&mut t, id).await.unwrap()
    }
}

fn refused<T: std::fmt::Debug>(result: Result<T, StorageError>) -> ApiError {
    match result {
        Err(e) => e.into(),
        Ok(v) => panic!("expected a refusal, got {v:?}"),
    }
}

impl Desk {
    /// Merges `patch` into the active mandate policy.
    async fn policy(&self, patch: &str) {
        self.sql(&format!(
            "UPDATE desk.mandate_version SET policy = policy || '{patch}'::jsonb"
        ))
        .await;
    }

    /// An open lot of the seeded mandate, as an earlier fill would leave it.
    async fn open_lot(&self, instrument: &str, quantity: i64, unit_cost: &str) {
        self.sql(&format!(
            "INSERT INTO desk.lot (tenant_id, lot_id, account_id, environment, mandate_id,
               instrument_id, open_execution_id, opened_at, quantity_initial, quantity_open,
               unit_cost_usd)
             VALUES ('{}', gen_random_uuid(), '{}', 'paper', '{}', '{instrument}', 'X-{instrument}',
               now(), {quantity}, {quantity}, {unit_cost})",
            self.t.ids.tenant, self.t.ids.paper_account, self.t.ids.mandate
        ))
        .await;
    }

    /// Submits a proposal under `patch` and returns the gate message that rejected it.
    async fn rejected_by(&self, patch: &str) -> String {
        self.policy(patch).await;
        let run = self.run(self.t.ids.mandate, 2001).await;
        let proposal = self.proposal(run).await;
        let out = self.submit_as(proposal, None).await.unwrap();
        assert_eq!(out.status, DecisionStatus::Rejected, "{patch}");
        assert_eq!(out.run_status, RunStatus::Abstained);
        out.gate_message.unwrap()
    }
}

const INTENTS: &str = "SELECT COUNT(*) FROM desk.order_intent";
const NATIVE: &str = "Broker lacks required native protection.";

macro_rules! rejects {
    ($($name:ident: $patch:expr => $message:expr;)*) => {$(
        #[sqlx::test(migrator = "storage::MIGRATOR")]
        async fn $name(pool: PgPool) {
            let d = desk(pool).await;
            assert_eq!(d.rejected_by($patch).await, $message);
        }
    )*};
}

rejects! {
    submit_rejects_expired_authority:
        r#"{"authority_expires_at":"2026-11-20T15:10:00Z"}"#
        => "Mandate authority has expired.";
    submit_rejects_outside_the_trading_window:
        r#"{"trading_window":{"start_et":"11:00","end_et":"15:45"}}"#
        => "Outside the mandate trading window.";
    submit_rejects_a_stale_quote:
        r#"{"max_quote_age_ms":399}"# => "Quote is older than the mandate allows.";
    submit_rejects_a_disallowed_protective_order_type:
        r#"{"allowed_order_types":["limit","market"]}"#
        => "Order type is not allowed by the mandate.";
    submit_rejects_when_no_position_is_allowed:
        r#"{"max_active_positions":0}"# => "Maximum active positions reached.";
    submit_rejects_when_no_order_is_allowed:
        r#"{"max_orders_per_day":0}"# => "Daily order limit reached.";
    submit_rejects_excess_gross_exposure:
        r#"{"max_gross_exposure":"2001.99"}"#
        => "Proposed exposure exceeds a portfolio limit.";
    submit_rejects_excess_issuer_concentration:
        r#"{"max_issuer_concentration_pct":"97"}"#
        => "Proposed exposure exceeds a portfolio limit.";
    submit_rejects_excess_slippage:
        r#"{"max_slippage_bp":"9"}"# => "Expected slippage exceeds the mandate limit.";
    submit_rejects_excess_participation:
        r#"{"max_participation_pct":"0.1"}"#
        => "Order size exceeds the participation limit.";
}

/// The seeded policy sits exactly on none of the limits: the earnings journey is unchanged.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_seeded_policy_admits_the_earnings_proposal(pool: PgPool) {
    let d = desk(pool).await;
    let (_, input) = d.pending(2001).await;
    assert_eq!(d.decision(input.decision_id).await.gate_message, None);
    let done = d.approve(input).await.unwrap();
    assert_eq!(done.run_status, RunStatus::Accepted);
    assert_eq!(d.count(INTENTS).await, 1);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn limits_equal_to_the_proposal_still_admit_it(pool: PgPool) {
    let d = desk(pool).await;
    d.policy(
        r#"{"max_quote_age_ms":400,"max_slippage_bp":"10","max_gross_exposure":"2002",
            "authority_expires_at":"2026-11-20T15:10:01Z",
            "trading_window":{"start_et":"10:10","end_et":"10:10"}}"#,
    )
    .await;
    let (_, input) = d.pending(2001).await;
    d.approve(input).await.unwrap();
}

/// A mandate-authorised entry passes the same gates in T1.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn auto_authority_is_admitted_under_the_seeded_policy(pool: PgPool) {
    let d = desk(pool).await;
    let run = d.run(d.t.ids.mandate, 2001).await;
    let proposal = d.proposal(run).await;
    let out = d
        .submit_as(proposal, Some(Authority::AutoPaper))
        .await
        .unwrap();
    assert_eq!(out.status, DecisionStatus::AutoAuthorized);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn t1_regates_and_the_read_shows_why(pool: PgPool) {
    let d = desk(pool).await;
    let (_, input) = d.pending(2001).await;
    d.policy(r#"{"max_slippage_bp":"9"}"#).await;
    let message = "Expected slippage exceeds the mandate limit.";
    let shown = d.decision(input.decision_id).await.gate_message;
    assert_eq!(shown.as_deref(), Some(message));
    let e = refused(d.approve(input).await);
    assert_eq!(
        (e.code, e.message.as_str()),
        (ErrorCode::PolicyRejected, message)
    );
    assert_eq!(d.count(INTENTS).await, 0);
}

/// An expired decision is reported as expired, not as a stale quote.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_expired_decision_reads_without_a_quote_gate(pool: PgPool) {
    let d = desk(pool).await;
    let (_, input) = d.pending(2001).await;
    d.sql("UPDATE desk.run_clock SET bar = 12").await;
    assert_eq!(d.decision(input.decision_id).await.gate_message, None);
    assert_eq!(refused(d.approve(input).await).code, ErrorCode::Expired);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn requote_applies_the_policy_gates(pool: PgPool) {
    let d = desk(pool).await;
    let (_, input) = d.pending(2001).await;
    d.policy(r#"{"trading_window":{"start_et":"09:35","end_et":"10:11"}}"#)
        .await;
    d.sql("UPDATE desk.run_clock SET bar = 12").await;
    let e = refused(d.requote(input.decision_id).await);
    assert_eq!(
        (e.code, e.message.as_str()),
        (
            ErrorCode::PolicyRejected,
            "Outside the mandate trading window."
        )
    );
    assert_eq!(
        d.decision(input.decision_id).await.status,
        DecisionStatus::PendingApproval
    );
}

/// Open lots count toward positions and exposure.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_open_position_in_another_instrument_uses_the_position_limit(pool: PgPool) {
    let d = desk(pool).await;
    d.open_lot("SYN:ORLN", 1, "40").await;
    assert_eq!(
        d.rejected_by("{}").await,
        "Maximum active positions reached."
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn open_exposure_adds_to_the_new_entry(pool: PgPool) {
    let d = desk(pool).await;
    d.open_lot("SYN:KITE", 1, "49").await;
    assert_eq!(
        d.rejected_by("{}").await,
        "Proposed exposure exceeds a portfolio limit."
    );
}

/// The day of a simulated run is its session day, whatever the wall clock says.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn orders_of_the_session_day_count_toward_the_limit(pool: PgPool) {
    let d = desk(pool).await;
    let (_, input) = d.pending(2001).await;
    d.approve(input).await.unwrap();
    d.sql(
        "UPDATE desk.order_intent SET state = 'canceled', leaves_qty = 0,
                created_at = now() - interval '400 days';
         UPDATE desk.workflow_run SET status = 'Abstained';
         UPDATE desk.mandate_allocation SET available_usd = 2050, reserved_usd = 0;",
    )
    .await;
    d.policy(r#"{"max_orders_per_day":1}"#).await;
    let run = d.run(d.t.ids.mandate, 2002).await;
    let proposal = d.proposal(run).await;
    let out = d.submit_as(proposal, None).await.unwrap();
    assert_eq!(
        out.gate_message.as_deref(),
        Some("Daily order limit reached.")
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn t1_refuses_a_stop_type_the_gateway_lacks(pool: PgPool) {
    let d = desk(pool).await;
    let (_, input) = d.pending(2001).await;
    d.policy(r#"{"stop_type":"native_bracket"}"#).await;
    let e = refused(d.approve(input.clone()).await);
    assert_eq!(
        (e.code, e.message.as_str()),
        (ErrorCode::PolicyRejected, NATIVE)
    );
    let e = refused(d.requote(input.decision_id).await);
    assert_eq!(e.message, NATIVE);
    assert_eq!(d.count(INTENTS).await, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_auto_entry_with_an_unsupported_stop_type_abstains(pool: PgPool) {
    let d = desk(pool).await;
    d.policy(r#"{"stop_type":"native_bracket"}"#).await;
    let run = d.run(d.t.ids.mandate, 2001).await;
    let proposal = d.proposal(run).await;
    let out = d
        .submit_as(proposal, Some(Authority::AutoPaper))
        .await
        .unwrap();
    assert_eq!(out.run_status, RunStatus::Abstained);
    assert_eq!(out.gate_message.as_deref(), Some(NATIVE));
    assert_eq!(d.count(INTENTS).await, 0);
}

/// #10: an open lot of another mandate of the same account counts against this mandate's
/// capital (2050): 2002 proposed plus 100 held elsewhere is refused at submission.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn submit_rejects_when_the_account_gross_exceeds_capital(pool: PgPool) {
    let d = desk(pool).await;
    d.sql(&format!(
        "INSERT INTO desk.lot (tenant_id, lot_id, account_id, environment, mandate_id,
           instrument_id, open_execution_id, opened_at, quantity_initial, quantity_open,
           unit_cost_usd)
         VALUES ('{}', gen_random_uuid(), '{}', 'paper', gen_random_uuid(), 'OTHER', 'X-OTHER',
           now(), 1, 1, 100)",
        d.t.ids.tenant, d.t.ids.paper_account
    ))
    .await;
    let run = d.run(d.t.ids.mandate, 2001).await;
    let out = d.submit_as(d.proposal(run).await, None).await.unwrap();
    assert_eq!(out.status, DecisionStatus::Rejected);
    assert_eq!(
        out.gate_message.as_deref(),
        Some("Proposed exposure exceeds a portfolio limit.")
    );
}

/// #10: from half the drawdown limit (200) on, the proposal is sized on half the planned loss
/// (25); just below it the seeded size stands. The proposal is still admitted.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn half_the_drawdown_limit_halves_the_planned_loss_of_sizing(pool: PgPool) {
    let d = desk(pool).await;
    let sized = |hwm: &'static str, number: u32| {
        let d = &d;
        async move {
            d.sql(&format!(
                "INSERT INTO desk.mandate_risk_state (tenant_id, mandate_id, high_water_mark)
                 VALUES ('{}', '{}', {hwm}) ON CONFLICT (tenant_id, mandate_id)
                 DO UPDATE SET high_water_mark = EXCLUDED.high_water_mark",
                d.t.ids.tenant, d.t.ids.mandate
            ))
            .await;
            let run = d.run(d.t.ids.mandate, number).await;
            let p = d.proposal(run).await;
            (run, p)
        }
    };
    let (_, below) = sized("99.99", 2001).await;
    assert_eq!(below.quantity, 40);
    let (_, p) = sized("100", 2002).await;
    assert!(p.quantity < 40, "quantity {}", p.quantity);
    assert!(
        p.planned_loss <= rust_decimal::Decimal::new(1250, 2),
        "{}",
        p.planned_loss
    );
    let out = d.submit_as(p, None).await.unwrap();
    assert_eq!(
        out.status,
        DecisionStatus::PendingApproval,
        "{:?}",
        out.gate_message
    );
}
