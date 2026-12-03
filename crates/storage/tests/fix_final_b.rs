//! Final fix round, batch B: behaviour fixes, as `desk_api` / `desk_worker`.
//! Harness copied from `fix_mnd1.rs`.
use chrono::{Duration, SecondsFormat, SubsecRound};
use domain::enums::{Authority, Environment, FixtureId, GatewayKind, RoleKey, RunVariant};
use domain::error::{ApiError, ErrorCode, RetryClass};
use domain::ids::{MandateId, RunId};
use domain::proposal::Proposal;
use domain::time::SystemClock;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use std::path::PathBuf;
use storage::admission::{accept, ApproveInput};
use storage::decisions::{self, DecisionStatus, PrincipalCtx, SubmitContext};
use storage::reconcile::{self, DisposeInput, Disposition};
use storage::research::{self, ResearchData};
use storage::testkit::{role_pool, seeded, SeededTenant};
use storage::usage::{self, ReserveRequest};
use storage::{connections, orders};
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

    async fn decision(&self, id: domain::ids::DecisionId) -> decisions::DecisionDto {
        let mut t = tx::scoped_snapshot(&self.api, self.t.ids.tenant)
            .await
            .unwrap();
        decisions::get_decision(&mut t, id).await.unwrap()
    }

    async fn requote(
        &self,
        id: domain::ids::DecisionId,
    ) -> Result<decisions::DecisionDto, StorageError> {
        decisions::requote(&self.api, &self.who(), id, "requote-1", &repo("fixtures")).await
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
}

const INTENTS: &str = "SELECT COUNT(*) FROM desk.order_intent";
const NATIVE: &str = "Broker lacks required native protection.";
const STALE: &str = "Quote is older than the mandate allows.";

// ---- 1. quote age of a wall-clock approval ------------------------------------------------------

impl Desk {
    /// Turns a pending decision into a wall-clock one, proposed `proposed_ago` seconds ago and
    /// accepted by the desk `priced_ago` seconds ago. Its 60 s decision TTL runs on the wall clock.
    async fn on_the_wall_clock(
        &self,
        run: RunId,
        input: &mut ApproveInput,
        proposed_ago: i64,
        priced_ago: i64,
    ) {
        let now = chrono::Utc::now().trunc_subsecs(0);
        let decided = now - Duration::seconds(proposed_ago);
        let expires = decided + Duration::seconds(60);
        self.policy(r#"{"trading_window":{"start_et":"00:00","end_et":"23:59"}}"#)
            .await;
        self.sql(&format!(
            "UPDATE desk.run_clock SET clock_kind = 'wall' WHERE run_id = '{run}';
             UPDATE desk.decision SET expires_at = '{e}',
                    created_at = '{c}',
                    proposal = proposal || jsonb_build_object('decided_at', '{d}', 'expires_at', '{e}')
              WHERE run_id = '{run}'",
            c = (now - Duration::seconds(priced_ago)).to_rfc3339(),
            d = decided.to_rfc3339_opts(SecondsFormat::Secs, true),
            e = expires.to_rfc3339_opts(SecondsFormat::Secs, true),
        ))
        .await;
        input.expires_at = expires;
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_wall_clock_approval_within_the_decision_ttl_is_admitted(pool: PgPool) {
    let d = desk(pool).await;
    let (run, mut input) = d.pending(2001).await;
    d.on_the_wall_clock(run, &mut input, 20, 20).await;
    assert_eq!(d.decision(input.decision_id).await.gate_message, None);
    d.approve(input).await.unwrap();
    assert_eq!(d.count(INTENTS).await, 1);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_proposal_priced_on_an_old_quote_stays_stale(pool: PgPool) {
    let d = desk(pool).await;
    let (run, mut input) = d.pending(2001).await;
    // Ten seconds passed between the proposal's quote and the desk accepting it.
    d.on_the_wall_clock(run, &mut input, 20, 10).await;
    assert_eq!(
        d.decision(input.decision_id).await.gate_message.as_deref(),
        Some(STALE)
    );
    assert_eq!(refused(d.approve(input).await).message, STALE);
    assert_eq!(d.count(INTENTS).await, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_wall_clock_approval_after_the_ttl_has_expired(pool: PgPool) {
    let d = desk(pool).await;
    let (run, mut input) = d.pending(2001).await;
    d.on_the_wall_clock(run, &mut input, 61, 61).await;
    assert_eq!(refused(d.approve(input).await).code, ErrorCode::Expired);
    assert_eq!(d.count(INTENTS).await, 0);
}

// ---- 2. the daily-loss latch survives a refused T1 ----------------------------------------------

impl Desk {
    /// A booked broker fee of `usd` on the seeded mandate during the session day.
    async fn fee(&self, usd: &str) {
        let (tenant, account, mandate) = (
            self.t.ids.tenant,
            self.t.ids.paper_account,
            self.t.ids.mandate,
        );
        self.sql(&format!(
            "BEGIN;
             INSERT INTO desk.journal_transaction (tenant_id, journal_id, account_id, environment,
               source_key, kind, mandate_id, occurred_at)
             VALUES ('{tenant}', '00000000-0000-4000-8000-0000000fee01', '{account}', 'paper',
               'fee:final-b', 'fee', '{mandate}', '2026-11-20T15:05:00Z');
             INSERT INTO desk.posting (tenant_id, journal_id, line, ledger_account, currency,
               amount, mandate_id)
             VALUES ('{tenant}', '00000000-0000-4000-8000-0000000fee01', 1, '{fees}', 'USD',
               {usd}, '{mandate}'),
                    ('{tenant}', '00000000-0000-4000-8000-0000000fee01', 2, '{cash}', 'USD',
               -{usd}, '{mandate}');
             COMMIT;",
            fees = ledger::BROKER_FEES,
            cash = ledger::CASH_TRADE_DATE,
        ))
        .await;
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_refused_t1_keeps_the_daily_loss_latch(pool: PgPool) {
    let d = desk(pool).await;
    let (_, input) = d.pending(2001).await;
    // A 60 loss against a 50 daily limit: under half the 200 drawdown limit, so the #10 throttle
    // stays off and the refusal below can only be the latch.
    d.sql("UPDATE desk.mandate_version SET daily_loss_usd = 50")
        .await;
    d.fee("60").await;
    refused(d.approve(input.clone()).await);
    assert_eq!(
        d.count("SELECT COUNT(*) FROM desk.mandate_risk_state WHERE latched_at IS NOT NULL")
            .await,
        1
    );
    // The loss no longer reaches the limit, but the breach stays latched.
    d.sql("UPDATE desk.mandate_version SET daily_loss_usd = 1000")
        .await;
    let e = refused(d.approve(input).await);
    assert_eq!(
        e.message,
        "Daily loss limit reached. New entries are blocked until reset."
    );
    assert_eq!(d.count(INTENTS).await, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_refused_requote_keeps_the_daily_loss_latch(pool: PgPool) {
    let d = desk(pool).await;
    let (_, input) = d.pending(2001).await;
    d.fee("150").await;
    refused(d.requote(input.decision_id).await);
    assert_eq!(
        d.count("SELECT COUNT(*) FROM desk.mandate_risk_state WHERE latched_at IS NOT NULL")
            .await,
        1
    );
}

// ---- 7. the gate checks what protection can place -----------------------------------------------

macro_rules! unplaceable_stop {
    ($($name:ident: $patch:expr;)*) => {$(
        #[sqlx::test(migrator = "storage::MIGRATOR")]
        async fn $name(pool: PgPool) {
            let d = desk(pool).await;
            let (_, input) = d.pending(2001).await;
            d.policy($patch).await;
            let e = refused(d.approve(input.clone()).await);
            assert_eq!(
                (e.code, e.message.as_str()),
                (ErrorCode::PolicyRejected, NATIVE)
            );
            assert_eq!(refused(d.requote(input.decision_id).await).message, NATIVE);
            assert_eq!(d.count(INTENTS).await, 0);
        }
    )*};
}

unplaceable_stop! {
    t1_refuses_a_bid_triggered_stop: r#"{"trigger_reference":"bid"}"#;
    t1_refuses_a_trailing_stop: r#"{"trailing_distance":"0.50"}"#;
    t1_refuses_an_offset_without_a_valid_limit: r#"{"protective_limit_offset":"1000"}"#;
}

// ---- 3. fixture role budgets of independent replays ---------------------------------------------

const ROLE: &str = "coordinator";

impl Desk {
    /// A second paper mandate, as `deskctl replay` creates one per replay.
    async fn replay_mandate(&self) -> MandateId {
        let id = MandateId::new_v4();
        let source = self.t.ids.mandate;
        self.sql(&format!(
            "INSERT INTO desk.mandate (tenant_id, mandate_id, account_id, environment,
               current_revision, active_revision)
             SELECT tenant_id, '{id}', account_id, environment, 1, 1 FROM desk.mandate
              WHERE mandate_id = '{source}';
             INSERT INTO desk.mandate_version (tenant_id, mandate_id, revision, status, name,
               capital_usd, planned_loss_usd, stress_limit_usd, daily_loss_usd,
               daily_model_budget_usd, authority, strategy_version_ids, policy, policy_digest)
             SELECT tenant_id, '{id}', 1, status, 'Replay', capital_usd, planned_loss_usd,
               stress_limit_usd, daily_loss_usd, daily_model_budget_usd, authority,
               strategy_version_ids, policy, policy_digest
               FROM desk.mandate_version WHERE mandate_id = '{source}' AND revision = 1"
        ))
        .await;
        id
    }

    /// A simulated run of the fixture session day that pins the seeded coordinator profile.
    async fn pinned_run(&self, mandate: MandateId, number: u32) -> RunId {
        let run = self.run(mandate, number).await;
        self.sql(&format!(
            "UPDATE desk.workflow_run SET profile_pins =
               '[{{\"role\":\"{ROLE}\",\"profile_id\":\"paper.coordinator\",\"revision\":1}}]'
              WHERE run_id = '{run}'"
        ))
        .await;
        run
    }

    async fn reserve(&self, run: RunId, usd: Decimal) -> Result<(), StorageError> {
        usage::reserve(
            &self.api,
            self.t.ids.tenant,
            ReserveRequest {
                run_id: run,
                role: RoleKey::Coordinator,
                logical_invocation: "coordinator:1".into(),
                max_cost: usd,
            },
        )
        .await
        .map(|_| ())
    }

    async fn role_cap(&self, usd: &str) {
        self.sql(&format!(
            "UPDATE desk.model_profile_version SET max_cost_call_usd = 0.01, max_day_usd = {usd}
              WHERE profile_id = 'paper.coordinator'"
        ))
        .await;
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn fixture_replays_on_their_own_mandates_have_their_own_role_budget(pool: PgPool) {
    let d = desk(pool).await;
    d.role_cap("0.20").await;
    let first = d.pinned_run(d.t.ids.mandate, 2001).await;
    let other = d.pinned_run(d.replay_mandate().await, 2002).await;
    let same = d.pinned_run(d.t.ids.mandate, 2003).await;
    d.reserve(first, dec!(0.15)).await.unwrap();
    d.reserve(other, dec!(0.15)).await.unwrap();
    // One mandate still shares its cap within the day.
    let e = refused(d.reserve(same, dec!(0.10)).await);
    assert_eq!(e.code, ErrorCode::BudgetExhausted);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_fixture_role_budget_renews_the_next_day(pool: PgPool) {
    let d = desk(pool).await;
    d.role_cap("0.20").await;
    let first = d.pinned_run(d.t.ids.mandate, 2001).await;
    let later = d.pinned_run(d.t.ids.mandate, 2002).await;
    d.reserve(first, dec!(0.15)).await.unwrap();
    d.sql("UPDATE desk.usage_reservation SET created_at = now() - interval '3 days'")
        .await;
    d.reserve(later, dec!(0.15)).await.unwrap();
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_paid_provider_keeps_one_role_budget_across_mandates(pool: PgPool) {
    let d = desk(pool).await;
    d.role_cap("0.20").await;
    d.sql("UPDATE desk.model_provider SET credential_method = 'session'")
        .await;
    let first = d.pinned_run(d.t.ids.mandate, 2001).await;
    let other = d.pinned_run(d.replay_mandate().await, 2002).await;
    d.reserve(first, dec!(0.15)).await.unwrap();
    d.sql("UPDATE desk.usage_reservation SET created_at = now() - interval '3 days'")
        .await;
    let e = refused(d.reserve(other, dec!(0.15)).await);
    assert_eq!(e.code, ErrorCode::BudgetExhausted);
}

// ---- 4. the worker's venue read answers a connection test ---------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn only_a_recent_worker_read_counts_for_a_connection(pool: PgPool) {
    let d = desk(pool).await;
    let id: uuid::Uuid = sqlx::query_scalar(
        "SELECT connection_id FROM desk.broker_connection WHERE broker = 'alpaca'",
    )
    .fetch_one(&d.owner)
    .await
    .unwrap();
    let read = || async {
        let mut t = tx::scoped_read(&d.api, d.t.ids.tenant).await.unwrap();
        connections::worker_read_since(&mut t, id, 120)
            .await
            .unwrap()
    };
    assert_eq!(read().await, None);
    let worker = role_pool(&d.owner, "desk_worker").await;
    reconcile::record_broker_read(
        &worker,
        d.t.ids.tenant,
        d.t.ids.paper_account,
        GatewayKind::AlpacaPaper,
    )
    .await
    .unwrap();
    assert!(read().await.is_some());
    d.sql("UPDATE desk.broker_cursor SET updated_at = now() - interval '10 minutes'")
        .await;
    assert_eq!(read().await, None);
}

// ---- 5. a written-off venue break is compared again before resume -------------------------------

impl Desk {
    /// An admitted entry that was sent to the venue, then a critical venue break of its run,
    /// written off by the operator.
    async fn written_off_venue_break(&self) -> RunId {
        let (run, input) = self.pending(2001).await;
        self.approve(input).await.unwrap();
        self.sql(
            "INSERT INTO desk.dispatch_attempt (tenant_id, account_id, environment, intent_id,
               event_type, attempt_no, worker_id, writer_epoch, client_order_id, outcome)
             SELECT tenant_id, account_id, environment, intent_id, 'entry.ready', 1, 'w', 1,
                    client_order_id, 'rejected' FROM desk.order_intent;
             UPDATE desk.order_intent SET state = 'rejected', leaves_qty = 0;
             UPDATE desk.mandate_allocation SET available_usd = 2050, reserved_usd = 0;
             UPDATE desk.account SET available_usd = available_usd + reserved_usd, reserved_usd = 0",
        )
        .await;
        // The venue shows cash the books do not.
        assert!(!self.compare(run, dec!(5)).await);
        let id: uuid::Uuid = sqlx::query_scalar(
            "SELECT break_id FROM desk.reconciliation_break WHERE kind = 'cash_mismatch'",
        )
        .fetch_one(&self.owner)
        .await
        .unwrap();
        reconcile::dispose_break(
            &self.api,
            self.t.ids.tenant,
            self.t.ids.paper_account,
            id,
            DisposeInput {
                disposition: Disposition::WrittenOff,
                reason: "Written off after review.".into(),
                user: self.t.ids.user,
                idempotency_key: "dispose-0001".into(),
                request_hash: "h".into(),
            },
        )
        .await
        .unwrap();
        run
    }

    async fn compare(&self, run: RunId, venue_change: Decimal) -> bool {
        let worker = role_pool(&self.owner, "desk_worker").await;
        let opening = dec!(10000);
        reconcile::compare_venue(
            &worker,
            self.t.ids.tenant,
            self.t.ids.paper_account,
            run,
            opening,
            opening + venue_change,
            &[],
        )
        .await
        .unwrap()
    }

    async fn resume(&self, key: &str) -> Result<(), StorageError> {
        orders::pause_account(
            &self.api,
            &self.who(),
            self.t.ids.paper_account,
            "Books checked.",
            key,
            false,
        )
        .await
        .map(|_| ())
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn resume_waits_for_a_new_venue_comparison(pool: PgPool) {
    let d = desk(pool).await;
    let run = d.written_off_venue_break().await;
    let e = refused(d.resume("resume-0001").await);
    assert_eq!(
        (e.code, e.retry_class),
        (ErrorCode::Paused, RetryClass::AfterReconcile)
    );
    assert!(d.compare(run, dec!(0)).await);
    d.resume("resume-0002").await.unwrap();
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_difference_that_persists_after_a_write_off_blocks_resume(pool: PgPool) {
    let d = desk(pool).await;
    let run = d.written_off_venue_break().await;
    assert!(!d.compare(run, dec!(5)).await);
    let e = refused(d.resume("resume-0001").await);
    assert_eq!(e.code, ErrorCode::Paused);
    assert_eq!(
        d.count("SELECT COUNT(*) FROM desk.reconciliation_break WHERE status = 'open'")
            .await,
        1
    );
}
