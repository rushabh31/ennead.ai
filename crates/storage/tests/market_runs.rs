//! Task BE-MARKET (Phase 2): the persisted run source in the live gate, automatic live entries
//! through the gated accept, and live-access limits bounding a live mandate. Handlers run as
//! `desk_api`.
//!
//! TEST SETUP ONLY: no product path creates a Market run that reaches a decision yet (Market runs
//! have no calibrated scoring source and abstain), so these tests insert a run row with
//! `run_source = 'market'` as the owner and price it from the earnings fixture. They prove the
//! gate plumbing, not market behaviour.
use chrono::{DateTime, Utc};
use domain::enums::{FixtureId, RunVariant};
use domain::ids::{MandateId, RunId};
use domain::live::{ExpiryChoice, LiveAuthority, LiveLimits};
use domain::proposal::Proposal;
use domain::time::FixedClock;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use std::path::PathBuf;
use storage::admission::{accept_gated, ApproveInput, LiveGate};
use storage::decisions::{self, DecisionStatus, PrincipalCtx, SubmitContext};
use storage::live_access::{self, BrokerInput, BrokerReading, LiveBroker};
use storage::research::{self, ResearchData};
use storage::testkit::{role_pool, seeded, SeededTenant};
use storage::tx;
use uuid::Uuid;

fn repo(dir: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(dir)
}

/// Far ahead of the database clock, as in BE-LIVE's tests (authority must not expire).
fn now() -> DateTime<Utc> {
    "2036-12-01T15:00:00Z".parse().unwrap()
}

const LIVE_MANDATE: &str = "00000000-0000-4000-8000-0000000000b1";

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

    async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(&self.owner)
            .await
            .unwrap()
    }

    /// A mandate on the live account: a copy of the seeded paper mandate with `authority`.
    async fn live_mandate(&self, authority: &str) -> MandateId {
        let (live, paper) = (self.t.ids.live_account, self.t.ids.mandate);
        self.sql(&format!(
            "INSERT INTO desk.mandate (tenant_id, mandate_id, account_id, environment,
               current_revision, active_revision, paused)
             SELECT tenant_id, '{LIVE_MANDATE}', '{live}', 'live', current_revision,
                    active_revision, false
               FROM desk.mandate WHERE mandate_id = '{paper}';
             INSERT INTO desk.mandate_version (tenant_id, mandate_id, revision, status, name,
               capital_usd, planned_loss_usd, stress_limit_usd, daily_loss_usd,
               daily_model_budget_usd, authority, strategy_version_ids, policy, policy_digest)
             SELECT tenant_id, '{LIVE_MANDATE}', revision, status, name, capital_usd,
                    planned_loss_usd, stress_limit_usd, daily_loss_usd, daily_model_budget_usd,
                    '{authority}', strategy_version_ids, policy, policy_digest
               FROM desk.mandate_version WHERE mandate_id = '{paper}';
             INSERT INTO desk.mandate_allocation (tenant_id, mandate_id, available_usd)
             SELECT tenant_id, '{LIVE_MANDATE}', available_usd
               FROM desk.mandate_allocation WHERE mandate_id = '{paper}';"
        ))
        .await;
        MandateId::from_uuid(LIVE_MANDATE.parse::<Uuid>().unwrap())
    }

    /// A run on the live account with the given persisted run source (test setup, see above).
    /// A fixture run on the live account.
    async fn live_run(&self, mandate: MandateId, number: u32) -> RunId {
        self.try_run(
            mandate,
            number,
            "fixture",
            Some("earnings-session"),
            "simulated",
        )
        .await
        .unwrap()
    }

    /// Inserts a run and its clock in one transaction (the 0015 wall-clock check runs at commit).
    async fn try_run(
        &self,
        mandate: MandateId,
        number: u32,
        source: &str,
        fixture: Option<&str>,
        clock: &str,
    ) -> Result<RunId, sqlx::Error> {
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
        .await?;
        let market = source == "market";
        let run = RunId::new_v4();
        let mut tx = self.owner.begin().await?;
        sqlx::query(
            "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
               mandate_id, mandate_revision, variant, fixture, trigger, snapshot_id, status,
               profile_pins, idempotency_key, request_hash, created_at, run_source,
               market_symbol, market_connection_id)
             VALUES ($1,$2,$3,$4,'live',$5,1,'full_team',$8,'test',$6,
               'Researching','[]',$3,'h',now(),$7,$9,$10)",
        )
        .bind(self.t.ids.tenant.as_uuid())
        .bind(run.as_uuid())
        .bind(format!("R-{number}"))
        .bind(self.t.ids.live_account.as_uuid())
        .bind(mandate.as_uuid())
        .bind(&snapshot.snapshot_id)
        .bind(source)
        .bind(fixture)
        .bind(market.then_some("AAPL"))
        .bind(market.then(|| self.t.ids.connections[1].as_uuid()))
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO desk.run_clock (tenant_id, run_id, clock_kind, session_start, pace_mode,
               awaiting)
             VALUES ($1,$2,$4,$3,'stream','decision')",
        )
        .bind(self.t.ids.tenant.as_uuid())
        .bind(run.as_uuid())
        .bind(self.data.fx.session_start)
        .bind(clock)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(run)
    }

    async fn mandate_state(&self, mandate: MandateId) -> research::MandateState {
        let mut t = tx::scoped_read(&self.api, self.t.ids.tenant).await.unwrap();
        research::mandate_state(&mut t, mandate, None, None)
            .await
            .unwrap()
    }

    async fn proposal(&self, run: RunId) -> Option<Proposal> {
        let mut t = tx::scoped_read(&self.api, self.t.ids.tenant).await.unwrap();
        let record = research::run_record(&mut t, run).await.unwrap();
        let m = research::mandate_state(&mut t, record.mandate_id, None, Some(run))
            .await
            .unwrap();
        let (screen, ranking, _) = self.data.rank(&m.policy);
        let assessment =
            research::assess(&self.data, &screen, &ranking, &m, RunVariant::FullTeam).unwrap();
        let (_, sizing) = assessment.sizing?;
        let selected = ranking.selected.as_ref().unwrap();
        let manifest = self
            .data
            .manifest(&selected.input.strategy_version)
            .unwrap();
        Some(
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
            .unwrap(),
        )
    }

    async fn submit(&self, run: RunId, live_trading: bool) -> decisions::ProposalOutcomeDto {
        let mut proposal = self.proposal(run).await.expect("sized");
        // The baseline builder fills in the paper environment; these runs are on the live account.
        proposal.environment = domain::enums::Environment::Live;
        decisions::submit_proposal_gated(
            &self.api,
            self.t.ids.tenant,
            run,
            proposal,
            SubmitContext::default(),
            &FixedClock(now()),
            live_trading,
        )
        .await
        .unwrap()
    }

    async fn all_steps(&self, authority: LiveAuthority, limits: LiveLimits) {
        let (api, tenant, user) = (&self.api, self.t.ids.tenant, self.t.ids.user);
        let broker = BrokerInput {
            broker: LiveBroker::Alpaca,
            alias: "Main".into(),
            credential_ref: "vault:live-key".into(),
        };
        live_access::save_broker(api, tenant, user, broker, true, now())
            .await
            .unwrap();
        self.paper_proof().await;
        live_access::save_limits(api, tenant, user, limits, true, now())
            .await
            .unwrap();
        live_access::save_authority(
            api,
            tenant,
            user,
            authority,
            ExpiryChoice::Session,
            true,
            now(),
        )
        .await
        .unwrap();
        let reading = BrokerReading {
            broker_account_ref: "LIVE-1".into(),
            cash: dec!(5000),
            positions: Vec::new(),
        };
        live_access::unlock(api, tenant, user, "GO LIVE", reading, true, now())
            .await
            .unwrap();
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
}

fn wide() -> LiveLimits {
    LiveLimits {
        capital: dec!(2050),
        planned_loss: dec!(25),
        stress_limit: dec!(55),
        daily_loss: dec!(100),
    }
}

fn gate() -> LiveGate {
    LiveGate {
        operator_enabled: true,
        now: now(),
    }
}

const INTENTS: &str = "SELECT COUNT(*) FROM desk.order_intent";

mod trading_market_runs {
    use super::*;

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_market_run_is_wall_clock_market_data_by_construction(pool: PgPool) {
        let d = desk(pool).await;
        let mandate = d.live_mandate("review").await;
        // A market run with a fixture, or on a simulated clock, is refused by the database.
        assert!(d
            .try_run(mandate, 4001, "market", Some("earnings-session"), "wall")
            .await
            .is_err());
        assert!(d
            .try_run(mandate, 4002, "market", None, "simulated")
            .await
            .is_err());
        // A fixture run without its fixture is refused too.
        assert!(d
            .try_run(mandate, 4003, "fixture", None, "simulated")
            .await
            .is_err());
        let run = d
            .try_run(mandate, 4004, "market", None, "wall")
            .await
            .unwrap();
        // Operations that still need a fixture session refuse a Market run precisely.
        let mut t = tx::scoped_read(&d.api, d.t.ids.tenant).await.unwrap();
        let e = research::run_record(&mut t, run).await.unwrap_err();
        assert!(e.to_string().contains("is a Market run"), "{e}");
        drop(t);
        let mut t = tx::scoped_read(&d.api, d.t.ids.tenant).await.unwrap();
        let listed = storage::runs_read::get(&mut t, run, domain::enums::Environment::Live)
            .await
            .unwrap();
        assert_eq!(listed.fixture, None);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_fixture_run_never_opens_live_risk(pool: PgPool) {
        let d = desk(pool).await;
        let mandate = d.live_mandate("review").await;
        d.all_steps(LiveAuthority::Review, wide()).await;
        let who = PrincipalCtx {
            tenant: d.t.ids.tenant,
            user: Some(d.t.ids.user),
        };
        let run = d.live_run(mandate, 4101).await;
        let out = d.submit(run, true).await;
        assert_eq!(out.status, DecisionStatus::Rejected);
        let input = ApproveInput {
            decision_id: out.decision_id,
            proposal_digest: out.proposal_digest,
            account_id: d.t.ids.live_account,
            environment: domain::enums::Environment::Live,
            expires_at: out.expires_at,
            idem_key: "approve-4101".into(),
        };
        assert!(accept_gated(&d.api, &who, input, false, gate())
            .await
            .is_err());
        assert_eq!(d.count(INTENTS).await, 0);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn automatic_live_entries_go_through_the_live_gate(pool: PgPool) {
        let d = desk(pool).await;
        let mandate = d.live_mandate("auto_paper").await;
        d.all_steps(LiveAuthority::Auto, wide()).await;
        for live_trading in [false, true] {
            let run = d.live_run(mandate, 4201 + u32::from(live_trading)).await;
            let out = d.submit(run, live_trading).await;
            assert_eq!(out.status, DecisionStatus::Rejected, "{out:?}");
        }
        assert_eq!(d.count(INTENTS).await, 0);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn live_limits_bound_sizing_and_the_daily_ceiling(pool: PgPool) {
        let d = desk(pool).await;
        let mandate = d.live_mandate("review").await;
        let paper = d.mandate_state(d.t.ids.mandate).await;

        // No limits saved: nothing can be sized on the live mandate.
        let none = d.mandate_state(mandate).await;
        assert_eq!(
            (
                none.capital,
                none.planned_loss,
                none.stress_limit,
                none.daily_loss
            ),
            (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, Decimal::ZERO)
        );
        let run = d.live_run(mandate, 4301).await;
        assert!(
            d.proposal(run).await.is_none(),
            "zero allocation sizes nothing"
        );

        let tight = LiveLimits {
            capital: dec!(600),
            planned_loss: dec!(5),
            stress_limit: dec!(12),
            daily_loss: dec!(20),
        };
        d.all_steps(LiveAuthority::Review, tight).await;
        let m = d.mandate_state(mandate).await;
        assert_eq!(m.capital, tight.capital.min(paper.capital));
        assert_eq!(m.planned_loss, tight.planned_loss.min(paper.planned_loss));
        assert_eq!(m.stress_limit, tight.stress_limit.min(paper.stress_limit));
        assert_eq!(m.daily_loss, tight.daily_loss.min(paper.daily_loss));
        assert!(m.allocation_available <= m.capital);
        assert_eq!(
            d.mandate_state(d.t.ids.mandate).await.capital,
            paper.capital
        );

        let run = d.live_run(mandate, 4302).await;
        if let Some(p) = d.proposal(run).await {
            let v = serde_json::to_value(&p).unwrap();
            let money = |k: &str| -> Decimal {
                v["sizing"][k]
                    .as_str()
                    .or_else(|| v[k].as_str())
                    .map(|s| s.parse().unwrap())
                    .unwrap_or_default()
            };
            assert!(money("cash_reservation") <= tight.capital, "{v}");
            assert!(money("planned_loss_at_stop") <= tight.planned_loss, "{v}");
            assert!(money("stress_loss") <= tight.stress_limit, "{v}");
        }
        let mut t = tx::scoped(&d.api, d.t.ids.tenant).await.unwrap();
        let loss = storage::limits::loss_state(&mut t, mandate, now())
            .await
            .unwrap();
        assert_eq!(
            loss.daily_loss_limit,
            tight.daily_loss.min(paper.daily_loss)
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_run_source_is_frozen_after_start(pool: PgPool) {
        let d = desk(pool).await;
        let mandate = d.live_mandate("review").await;
        let run = d.live_run(mandate, 4401).await;
        for source in ["market", "other"] {
            let r = sqlx::query("UPDATE desk.workflow_run SET run_source = $2 WHERE run_id = $1")
                .bind(run.as_uuid())
                .bind(source)
                .execute(&d.owner)
                .await;
            assert!(r.is_err(), "{source}");
        }
    }
}
