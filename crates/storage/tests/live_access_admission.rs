//! Task BE-LIVE: the T1 live gate (`storage::admission::accept_gated`). Every handler call runs as
//! `desk_api`. The research and proposal helpers mirror `admission_trading.rs`; a pending paper
//! decision is moved onto the live account by the owner to reach the gate, because no product path
//! can create a live decision (every run is a fixture session).
use chrono::{DateTime, Duration, Utc};
use domain::enums::{Environment, FixtureId, RunVariant};
use domain::error::{ApiError, ErrorCode};
use domain::ids::{MandateId, RunId};
use domain::live::{session_close_after, ExpiryChoice, LiveAuthority, LiveLimits, LiveRefusal};
use domain::proposal::Proposal;
use domain::time::SystemClock;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use std::path::PathBuf;
use storage::admission::{accept_gated, ApproveInput, LiveGate};
use storage::decisions::{self, DecisionStatus, PrincipalCtx, SubmitContext};
use storage::live_access::{self, BrokerInput, BrokerReading, LiveBroker};
use storage::research::{self, ResearchData};
use storage::testkit::{role_pool, seeded, SeededTenant};
use storage::{tx, StorageError};

fn repo(dir: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(dir)
}

/// Wall-clock "now" of the requests, years ahead of the database clock: the unlock trigger reads
/// the database's own `now()`, the gate takes this one, and a fixed date must not expire.
fn now() -> DateTime<Utc> {
    "2036-12-01T15:00:00Z".parse().unwrap()
}

fn on(at: DateTime<Utc>) -> LiveGate {
    LiveGate {
        operator_enabled: true,
        now: at,
    }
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

    /// A pending decision on the paper account and its approval request.
    async fn pending(&self, number: u32) -> (RunId, ApproveInput) {
        let run = self.run(self.t.ids.mandate, number).await;
        let proposal = self.proposal(run).await;
        let account = proposal.account_id;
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
        assert_eq!(out.status, DecisionStatus::PendingApproval);
        let input = ApproveInput {
            decision_id: out.decision_id,
            proposal_digest: out.proposal_digest,
            account_id: account,
            environment: Environment::Paper,
            expires_at: out.expires_at,
            idem_key: format!("approve-{number}"),
        };
        (run, input)
    }

    /// The same decision, moved onto the live account.
    async fn pending_live(&self, number: u32) -> ApproveInput {
        let (run, input) = self.pending(number).await;
        let live = self.t.ids.live_account;
        self.sql(&format!(
            "UPDATE desk.workflow_run SET account_id = '{live}', environment = 'live'
              WHERE run_id = '{run}';
             UPDATE desk.decision SET account_id = '{live}', environment = 'live'
              WHERE decision_id = '{}';",
            input.decision_id
        ))
        .await;
        ApproveInput {
            account_id: live,
            environment: Environment::Live,
            ..input
        }
    }

    async fn approve(
        &self,
        input: ApproveInput,
        gate: LiveGate,
        automatic: bool,
    ) -> Result<decisions::DispositionDto, StorageError> {
        accept_gated(&self.api, &self.who(), input, automatic, gate).await
    }

    async fn paper_proof(&self) {
        let (tenant, account, mandate) = (
            self.t.ids.tenant,
            self.t.ids.paper_account,
            self.t.ids.mandate,
        );
        self.sql(&format!(
            "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
               mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
               idempotency_key, request_hash, created_at)
             VALUES ('{tenant}', '00000000-0000-4000-8000-0000000000a1', 'R-3001', '{account}',
               'paper', '{mandate}', 1, 'full_team', 'earnings-session', 'test', 'Closed', '[]',
               'proof-run', 'h', now());
             INSERT INTO desk.receipt_revision (tenant_id, run_id, revision, trade_id, status, body,
               journal_watermark, usage_watermark)
             VALUES ('{tenant}', '00000000-0000-4000-8000-0000000000a1', 1, gen_random_uuid(),
               'final', '{{\"net_contribution\":\"26.40\",\"open_quantity\":0,
                          \"reconciled_at\":\"2026-11-20T16:00:00Z\"}}', 'j', 'u');"
        ))
        .await;
    }

    async fn broker(&self, broker: LiveBroker) {
        let input = BrokerInput {
            broker,
            alias: "Main".into(),
            credential_ref: "vault:live-key".into(),
        };
        live_access::save_broker(
            &self.api,
            self.t.ids.tenant,
            self.t.ids.user,
            input,
            true,
            now(),
        )
        .await
        .unwrap();
    }

    async fn limits(&self) {
        let limits = LiveLimits {
            capital: dec!(2050),
            planned_loss: dec!(25),
            stress_limit: dec!(55),
            daily_loss: dec!(100),
        };
        live_access::save_limits(
            &self.api,
            self.t.ids.tenant,
            self.t.ids.user,
            limits,
            true,
            now(),
        )
        .await
        .unwrap();
    }

    async fn authority(&self, authority: LiveAuthority) {
        live_access::save_authority(
            &self.api,
            self.t.ids.tenant,
            self.t.ids.user,
            authority,
            ExpiryChoice::Session,
            true,
            now(),
        )
        .await
        .unwrap();
    }

    async fn unlock(&self) {
        let reading = BrokerReading {
            broker_account_ref: "LIVE-1".into(),
            cash: dec!(5000),
            positions: Vec::new(),
        };
        live_access::unlock(
            &self.api,
            self.t.ids.tenant,
            self.t.ids.user,
            "GO LIVE",
            reading,
            true,
            now(),
        )
        .await
        .unwrap();
    }

    async fn all_steps(&self, authority: LiveAuthority) {
        self.broker(LiveBroker::Alpaca).await;
        self.paper_proof().await;
        self.limits().await;
        self.authority(authority).await;
        self.unlock().await;
    }
}

const INTENTS: &str = "SELECT COUNT(*) FROM desk.order_intent";

fn live_disabled<T: std::fmt::Debug>(result: Result<T, StorageError>) -> String {
    let e: ApiError = match result {
        Err(e) => e.into(),
        Ok(v) => panic!("expected LIVE_DISABLED, got {v:?}"),
    };
    assert_eq!(
        (e.code, e.http_status()),
        (ErrorCode::LiveDisabled, 403),
        "{e:?}"
    );
    assert_eq!(e.gate, Some(domain::enums::GateCode::LiveDisabled));
    e.message
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn admission_live_flag_off_is_refused_as_before(pool: PgPool) {
    let d = desk(pool).await;
    let input = d.pending_live(2001).await;
    d.all_steps(LiveAuthority::Review).await;
    // Everything else is in place: the operator flag alone keeps live off.
    let message = live_disabled(d.approve(input.clone(), LiveGate::off(), false).await);
    assert_eq!(
        message,
        "Live trading is turned off by the operator. Nothing can be sent to a live broker."
    );
    // The frozen entry point is the flag-off gate.
    let e: ApiError = storage::admission::accept(&d.api, &d.who(), input, false)
        .await
        .unwrap_err()
        .into();
    assert_eq!(
        e.message,
        "Live trading is turned off by the operator. Nothing can be sent to a live broker."
    );
    assert_eq!(d.count(INTENTS).await, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn admission_live_flag_on_refuses_each_missing_step(pool: PgPool) {
    let d = desk(pool).await;
    let input = d.pending_live(2001).await;
    let refused = || async { live_disabled(d.approve(input.clone(), on(now()), false).await) };
    assert_eq!(refused().await, LiveRefusal::NoConnection.message());
    d.broker(LiveBroker::Alpaca).await;
    assert_eq!(refused().await, LiveRefusal::NoPaperProof.message());
    d.paper_proof().await;
    assert_eq!(refused().await, LiveRefusal::NoLimits.message());
    d.limits().await;
    assert_eq!(refused().await, LiveRefusal::NoAuthority.message());
    d.authority(LiveAuthority::Review).await;
    assert_eq!(refused().await, LiveRefusal::NotUnlocked.message());
    d.unlock().await;
    // All five steps, flag on, unexpired: the run is a fixture session, so still refused.
    assert_eq!(refused().await, "Live entries need a real market-data run.");
    assert_eq!(d.count(INTENTS).await, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn admission_live_expired_and_revoked_are_refused(pool: PgPool) {
    let d = desk(pool).await;
    let input = d.pending_live(2001).await;
    d.all_steps(LiveAuthority::Review).await;
    let expiry = session_close_after(now());
    let message = live_disabled(d.approve(input.clone(), on(expiry), false).await);
    assert_eq!(message, LiveRefusal::AuthorityExpired.message());
    let message = live_disabled(
        d.approve(input.clone(), on(expiry + Duration::days(3)), false)
            .await,
    );
    assert_eq!(message, LiveRefusal::AuthorityExpired.message());
    live_access::revoke(
        &d.api,
        d.t.ids.tenant,
        d.t.ids.user,
        "stop now",
        true,
        now(),
    )
    .await
    .unwrap();
    let message = live_disabled(d.approve(input, on(now()), false).await);
    assert_eq!(message, LiveRefusal::Revoked.message());
    assert_eq!(d.count(INTENTS).await, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn admission_live_review_authority_refuses_automatic_entries(pool: PgPool) {
    let d = desk(pool).await;
    let input = d.pending_live(2001).await;
    d.all_steps(LiveAuthority::Review).await;
    let message = live_disabled(d.approve(input, on(now()), true).await);
    assert_eq!(message, LiveRefusal::ReviewRequired.message());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn admission_live_robinhood_is_refused(pool: PgPool) {
    let d = desk(pool).await;
    let input = d.pending_live(2001).await;
    d.all_steps(LiveAuthority::Review).await;
    d.broker(LiveBroker::RobinhoodMcp).await;
    let message = live_disabled(d.approve(input, on(now()), false).await);
    assert_eq!(message, "Robinhood live is not supported.");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn admission_live_access_does_not_change_paper(pool: PgPool) {
    let d = desk(pool).await;
    let (_, paper) = d.pending(2001).await;
    // A fully unlocked live account with an Alpaca live connection beside the paper account.
    d.all_steps(LiveAuthority::Auto).await;
    // A paper request naming the live account, or a live request for a paper decision, is refused.
    let wrong = ApproveInput {
        environment: Environment::Live,
        ..paper.clone()
    };
    assert_eq!(
        live_disabled(d.approve(wrong, on(now()), false).await),
        "Live trading is turned off by the operator. Nothing can be sent to a live broker."
    );
    // The paper approval goes to the paper venue as before.
    let out = d.approve(paper, on(now()), false).await.unwrap();
    assert!(out.intent_id.is_some());
    let gateway: String = sqlx::query_scalar("SELECT gateway FROM desk.order_intent")
        .fetch_one(&d.owner)
        .await
        .unwrap();
    assert_eq!(gateway, "simulator");
}
