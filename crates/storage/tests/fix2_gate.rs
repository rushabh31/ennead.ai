//! FIX2-GATE (fix round 2): V-2 (a withdrawn or digest-voided strategy approval stops live
//! entries already admitted), V-8 (approval names the reviewed digest), V-9 (a Market intent
//! lives only the remainder of its decision). A live Market entry is admitted for real (T1 as
//! `desk_api`) and claimed by the worker role; nothing contacts a venue.
use chrono::{DateTime, Duration, Utc};
use domain::error::{ApiError, ErrorCode};
use domain::live::{ExpiryChoice, LiveAction, LiveAuthority, LiveLimits, RunSource};
use market::session::TradingSession;
use market::source::{MarketBar, MarketQuote};
use market::Universe;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use std::path::PathBuf;
use std::sync::Arc;
use storage::admission::{accept_gated, ApproveInput, LiveGate};
use storage::decisions::PrincipalCtx;
use storage::live_access::{self, BrokerInput, BrokerReading, LiveBroker};
use storage::market_data as md;
use storage::market_runs::{start_market_run, MarketRunStart, StartMarketRunInput};
use storage::scoring::{Calibration, ScoringSource};
use storage::strategy_approval::{self as sa, ApproveStrategyInput};
use storage::testkit::{role_pool, seeded, SeededTenant};
use storage::{tx, StorageError};
use uuid::Uuid;

const VERSION: &str = "range-breakout@3";

/// Years ahead of the database clock; a Monday, 10:00 New York time.
fn now() -> DateTime<Utc> {
    "2036-12-01T15:00:00Z".parse().unwrap()
}

/// TEST-ONLY calibration; production never loads one.
struct TestCalibration;

impl ScoringSource for TestCalibration {
    fn label(&self) -> &str {
        "TEST-ONLY calibration"
    }

    fn calibration(&self, _: &str, version: &str) -> Option<Calibration> {
        (version == VERSION).then_some(Calibration {
            ev_net: Some(dec!(12.00)),
            lower_bound: Some(dec!(3.00)),
            es95: Some(dec!(20.00)),
            model_support: true,
            capacity_ok: true,
            stress_ok: true,
            lambda: dec!(0.10),
            reserved_capital: dec!(1000),
        })
    }
}

fn api_error<T: std::fmt::Debug>(result: Result<T, StorageError>) -> ApiError {
    match result {
        Err(e) => e.into(),
        Ok(v) => panic!("expected a refusal, got {v:?}"),
    }
}

struct Desk {
    owner: PgPool,
    api: PgPool,
    worker: PgPool,
    t: SeededTenant,
    mandate: domain::ids::MandateId,
}

async fn desk(owner: PgPool) -> Desk {
    let t = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let worker = role_pool(&owner, "desk_worker").await;
    let mandate = Uuid::new_v4();
    let (tenant, paper, live) = (t.ids.tenant, t.ids.mandate, t.ids.live_account);
    for sql in [
        format!(
            "INSERT INTO desk.mandate (tenant_id, mandate_id, account_id, environment,
               current_revision, active_revision)
             VALUES ('{tenant}', '{mandate}', '{live}', 'live', 1, 1)"
        ),
        format!(
            "INSERT INTO desk.mandate_version (tenant_id, mandate_id, revision, status, name,
               capital_usd, planned_loss_usd, stress_limit_usd, daily_loss_usd,
               daily_model_budget_usd, authority, strategy_version_ids, policy, policy_digest)
             SELECT tenant_id, '{mandate}', 1, 'active', 'Live market', capital_usd,
               planned_loss_usd, stress_limit_usd, daily_loss_usd, daily_model_budget_usd,
               'review', ARRAY['event-continuation@4','range-breakout@3','trend-following@5'],
               jsonb_set(policy, '{{allowed_symbols}}', '[\"AAPL\"]'), policy_digest
               FROM desk.mandate_version WHERE mandate_id = '{paper}' AND revision = 1"
        ),
        format!(
            "INSERT INTO desk.mandate_allocation (tenant_id, mandate_id, available_usd)
             VALUES ('{tenant}', '{mandate}', 2050)"
        ),
    ] {
        sqlx::query(&sql).execute(&owner).await.unwrap();
    }
    let d = Desk {
        owner,
        api,
        worker,
        t,
        mandate: domain::ids::MandateId::from_uuid(mandate),
    };
    d.all_steps().await;
    d
}

impl Desk {
    async fn sql(&self, sql: &str) {
        sqlx::raw_sql(sql).execute(&self.owner).await.unwrap();
    }

    async fn scalar<T>(&self, sql: &str) -> T
    where
        T: for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres> + Send + Unpin,
    {
        sqlx::query_scalar(sql)
            .fetch_one(&self.owner)
            .await
            .unwrap()
    }

    /// The five live-access steps (review authority, live capital 1,000) and fresh AAPL data.
    async fn all_steps(&self) {
        let (tenant, user) = (self.t.ids.tenant, self.t.ids.user);
        live_access::save_broker(
            &self.api,
            tenant,
            user,
            BrokerInput {
                broker: LiveBroker::Alpaca,
                alias: "Main".into(),
                credential_ref: "vault:live-key".into(),
            },
            true,
            now(),
        )
        .await
        .unwrap();
        let (account, mandate) = (self.t.ids.paper_account, self.t.ids.mandate);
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
        let limits = LiveLimits {
            capital: dec!(1000),
            planned_loss: dec!(25),
            stress_limit: dec!(55),
            daily_loss: dec!(100),
        };
        live_access::save_limits(&self.api, tenant, user, limits, true, now())
            .await
            .unwrap();
        live_access::save_authority(
            &self.api,
            tenant,
            user,
            LiveAuthority::Review,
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
        live_access::unlock(&self.api, tenant, user, "GO LIVE", reading, true, now())
            .await
            .unwrap();
        self.market_data().await;
    }

    async fn market_data(&self) {
        let c: Uuid = self
            .scalar(&format!(
                "SELECT connection_id FROM desk.broker_connection
                  WHERE account_id = '{}' AND broker = 'alpaca'",
                self.t.ids.live_account
            ))
            .await;
        let c = domain::ids::ConnectionId::from_uuid(c);
        let mut w = tx::scoped(&self.api, self.t.ids.tenant).await.unwrap();
        md::set_universe(&mut w, c, &Universe::new(["AAPL"]).unwrap(), None)
            .await
            .unwrap();
        w.commit().await.unwrap();
        let open: DateTime<Utc> = "2036-12-01T14:30:00Z".parse().unwrap();
        let mut w = tx::scoped(&self.worker, self.t.ids.tenant).await.unwrap();
        md::record_sessions(
            &mut w,
            c,
            &[TradingSession {
                date: "2036-12-01".parse().unwrap(),
                open_at: open,
                close_at: "2036-12-01T21:00:00Z".parse().unwrap(),
            }],
            now(),
        )
        .await
        .unwrap();
        let ts = now() - Duration::seconds(1);
        md::record_quotes(
            &mut w,
            c,
            &[MarketQuote {
                symbol: "AAPL".into(),
                bid: dec!(189.30),
                ask: dec!(189.37),
                bid_size: dec!(2),
                ask_size: dec!(3),
                venue_ts: ts,
                received_at: ts,
                feed: "iex".into(),
            }],
        )
        .await
        .unwrap();
        let bars: Vec<MarketBar> = (0..30)
            .map(|i| {
                let start = open + Duration::minutes(i);
                let px = dec!(189.00) + rust_decimal::Decimal::from(i) * dec!(0.01);
                let (close, high) = if i == 29 {
                    (dec!(189.50), dec!(189.55))
                } else {
                    (px, px + dec!(0.05))
                };
                MarketBar {
                    symbol: "AAPL".into(),
                    start,
                    open: px,
                    high,
                    low: px - dec!(0.05),
                    close,
                    volume: dec!(1000),
                    trade_count: Some(10),
                    vwap: Some(px),
                    received_at: start + Duration::minutes(1),
                    feed: "iex".into(),
                }
            })
            .collect();
        md::record_bars(&mut w, c, &bars, now()).await.unwrap();
        w.commit().await.unwrap();
    }

    async fn digest(&self) -> String {
        self.scalar(&format!(
            "SELECT content_digest FROM desk.strategy_version
              WHERE strategy_version_id = '{VERSION}'"
        ))
        .await
    }

    async fn approve_strategy(&self) {
        sa::approve(
            &self.api,
            self.t.ids.tenant,
            self.t.ids.user,
            VERSION,
            ApproveStrategyInput {
                confirm: sa::approve_phrase(VERSION),
                content_digest: self.digest().await,
                note: None,
            },
            Some(format!("approve-strategy-{}", Uuid::new_v4().simple())),
            now(),
        )
        .await
        .unwrap();
    }

    async fn withdraw_strategy(&self) {
        sa::withdraw(
            &self.api,
            self.t.ids.tenant,
            self.t.ids.user,
            VERSION,
            "pulled",
            Some(format!("withdraw-strategy-{}", Uuid::new_v4().simple())),
            now(),
        )
        .await
        .unwrap();
    }

    async fn start(&self, key: &str) -> MarketRunStart {
        start_market_run(
            &self.api,
            self.t.ids.tenant,
            StartMarketRunInput {
                mandate_id: self.mandate,
                symbol: "AAPL".into(),
                trigger: "manual".into(),
                idempotency_key: key.into(),
            },
            &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../strategies"),
            Arc::new(TestCalibration),
            now(),
            true,
        )
        .await
        .unwrap()
    }

    /// A person approves the run's decision at run-clock `at`.
    async fn approve(&self, out: &MarketRunStart, key: &str, at: DateTime<Utc>) {
        sqlx::query(
            "INSERT INTO desk.market_observation (tenant_id, connection_id, symbol, kind, venue_ts,
                       received_at, feed, bid, ask, bid_size, ask_size)
                     SELECT tenant_id, connection_id, symbol, kind, $1, $1, feed, bid, ask, bid_size,
                            ask_size
                       FROM desk.market_observation WHERE kind = 'quote'
                      ORDER BY venue_ts DESC LIMIT 1
                     ON CONFLICT DO NOTHING",
        )
        .bind(at - Duration::seconds(1))
        .execute(&self.owner)
        .await
        .unwrap();
        let id = out.decision_id.expect("a decision");
        let mut t = tx::scoped_read(&self.api, self.t.ids.tenant).await.unwrap();
        let d = storage::decisions::get_decision(&mut t, id).await.unwrap();
        drop(t);
        let who = PrincipalCtx {
            tenant: self.t.ids.tenant,
            user: Some(self.t.ids.user),
        };
        let disposition = accept_gated(
            &self.api,
            &who,
            ApproveInput {
                decision_id: id,
                proposal_digest: d.proposal_digest,
                account_id: d.proposal.account_id,
                environment: d.proposal.environment,
                expires_at: d.expires_at,
                idem_key: key.into(),
            },
            false,
            LiveGate {
                operator_enabled: true,
                now: at,
            },
        )
        .await
        .unwrap();
        assert_eq!(disposition.run_status.as_str(), "Accepted");
    }

    /// An approved strategy, a reviewed live Market entry admitted at `now() + 10 s`; its id.
    async fn admitted(&self, key: &str) -> Uuid {
        self.approve_strategy().await;
        let out = self.start(key).await;
        assert_eq!(out.status, "Review ready", "{out:?}");
        self.approve(
            &out,
            &format!("{key}-approve"),
            now() + Duration::seconds(10),
        )
        .await;
        self.scalar(
            "SELECT intent_id FROM desk.order_intent
              WHERE environment = 'live' AND kind = 'entry' AND gateway = 'alpaca_live'",
        )
        .await
    }

    /// The live worker claims the next command (the entry's submit).
    async fn claim(&self) -> storage::dispatch::ClaimedIntent {
        let (tenant, account) = (self.t.ids.tenant, self.t.ids.live_account);
        let epoch = storage::lease::acquire(
            &self.worker,
            tenant,
            account,
            domain::enums::Environment::Live,
            "w1",
        )
        .await
        .unwrap();
        storage::dispatch::claim_next(&self.worker, tenant, account, "w1", epoch)
            .await
            .unwrap()
            .expect("the entry's submit")
    }

    /// The send-time check of the claimed live entry (its own decision's strategy, review E).
    async fn send(&self, action: LiveAction) -> Result<(), StorageError> {
        let intent: Uuid = self
            .scalar(
                "SELECT intent_id FROM desk.order_intent
                  WHERE environment = 'live' AND kind = 'entry' AND gateway = 'alpaca_live'
                  ORDER BY created_at LIMIT 1",
            )
            .await;
        live_access::check_send_intent(
            &self.worker,
            self.t.ids.tenant,
            self.t.ids.live_account,
            domain::ids::IntentId::from_uuid(intent),
            true,
            now() + Duration::seconds(20),
            action,
        )
        .await
    }

    async fn state_of(&self, intent: Uuid) -> String {
        self.scalar(&format!(
            "SELECT state FROM desk.order_intent WHERE intent_id = '{intent}'"
        ))
        .await
    }

    async fn cancel_queued(&self, intent: Uuid) -> bool {
        self.scalar(&format!(
            "SELECT EXISTS (SELECT 1 FROM desk.outbox WHERE intent_id = '{intent}'
               AND event_type = 'cancel.requested' AND published_at IS NULL)"
        ))
        .await
    }

    async fn void_digest(&self) {
        self.sql(&format!(
            "UPDATE desk.strategy_version SET content_digest = 'sha256:changed'
              WHERE strategy_version_id = '{VERSION}'"
        ))
        .await;
    }
}

const ENTRY: LiveAction = LiveAction::Entry {
    run_source: RunSource::Market,
    automatic: false,
};

mod trading_fix2_gate {
    use super::*;

    // ---- V-2 ---------------------------------------------------------------------------------

    /// The send-time gate reads the strategy approval of the entry being sent.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_voided_strategy_approval_refuses_the_send_of_an_admitted_live_entry(owner: PgPool) {
        let d = desk(owner).await;
        let intent = d.admitted("v2-send-0001").await;
        let claimed = d.claim().await;
        assert_eq!(claimed.intent_id.as_uuid(), intent);
        assert!(
            claimed.event_type.ends_with(".ready"),
            "{}",
            claimed.event_type
        );
        // Approved: the entry may go out.
        d.send(ENTRY).await.unwrap();
        // The manifest changes under the approval: the claimed entry is refused LIVE_DISABLED.
        d.void_digest().await;
        let e = api_error(d.send(ENTRY).await);
        assert_eq!(e.code, ErrorCode::LiveDisabled);
        assert_eq!(e.message, live_access::STRATEGY_NOT_APPROVED);
        // Exits, protective orders, cancels and flatten never read it.
        d.send(LiveAction::Exit).await.unwrap();
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_withdrawn_strategy_refuses_the_send_of_a_claimed_live_entry(owner: PgPool) {
        let d = desk(owner).await;
        d.admitted("v2-send-0002").await;
        d.claim().await;
        d.withdraw_strategy().await;
        let e = api_error(d.send(ENTRY).await);
        assert_eq!(e.code, ErrorCode::LiveDisabled);
        d.send(LiveAction::Exit).await.unwrap();
    }

    /// Withdrawing queues the cancel of the version's unsent and working live entries, as a
    /// revoke does; protective orders stay.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn withdrawing_a_strategy_cancels_its_unsent_and_working_live_entries(owner: PgPool) {
        let d = desk(owner).await;
        let entry = d.admitted("v2-withdraw-0001").await;
        let unsent = d.state_of(entry).await;
        assert!(
            ["ready", "risk_accepted"].contains(&unsent.as_str()),
            "{unsent}"
        );
        // A working copy at the venue and a protective stop of the same run.
        let working = Uuid::new_v4();
        let stop = Uuid::new_v4();
        d.sql(&format!(
            "INSERT INTO desk.order_intent (tenant_id, account_id, environment, intent_id,
               client_order_id, kind, side, order_type, run_id, decision_id, decision_digest,
               strategy_digest, instrument_id, quantity, limit_usd, stop_usd, fee_cap_usd,
               expires_at, state, leaves_qty, gateway)
             SELECT tenant_id, account_id, environment, '{working}', 'desk-{w}', 'entry', 'buy',
                    'limit', run_id, decision_id, decision_digest, strategy_digest, instrument_id,
                    quantity, limit_usd, NULL, fee_cap_usd, expires_at, 'acknowledged',
                    leaves_qty, gateway
               FROM desk.order_intent WHERE intent_id = '{entry}';
             INSERT INTO desk.order_intent (tenant_id, account_id, environment, intent_id,
               client_order_id, kind, side, order_type, run_id, decision_id, decision_digest,
               strategy_digest, instrument_id, quantity, limit_usd, stop_usd, fee_cap_usd,
               expires_at, state, leaves_qty, gateway)
             SELECT tenant_id, account_id, environment, '{stop}', 'desk-{s}', 'protective',
                    'sell', 'stop', run_id, decision_id, decision_digest, strategy_digest,
                    instrument_id, quantity, NULL, 187.00, fee_cap_usd, expires_at,
                    'acknowledged', leaves_qty, gateway
               FROM desk.order_intent WHERE intent_id = '{entry}'",
            w = working.simple(),
            s = stop.simple(),
        ))
        .await;
        d.withdraw_strategy().await;
        for intent in [entry, working] {
            assert_eq!(d.state_of(intent).await, "cancel_pending");
            assert!(d.cancel_queued(intent).await);
        }
        assert_eq!(d.state_of(stop).await, "acknowledged");
        assert!(!d.cancel_queued(stop).await);
        let traced: i64 = d
            .scalar(
                "SELECT count(*) FROM desk.trace_event
                  WHERE event_type = 'order.cancel_requested'
                    AND payload->>'reason' = 'strategy approval withdrawn'",
            )
            .await;
        assert_eq!(traced, 2);
    }

    /// A manifest-approved version stays eligible after a person's approval is withdrawn: its
    /// entries are not cancelled.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn withdrawing_leaves_entries_of_a_manifest_approved_version(owner: PgPool) {
        let d = desk(owner).await;
        let entry = d.admitted("v2-withdraw-0002").await;
        let before = d.state_of(entry).await;
        d.sql(&format!(
            "UPDATE desk.strategy_version
                SET status = 'approved',
                    manifest = jsonb_set(manifest, '{{reviewer}}', '\"risk desk\"')
              WHERE strategy_version_id = '{VERSION}'"
        ))
        .await;
        d.withdraw_strategy().await;
        assert_eq!(d.state_of(entry).await, before);
        assert!(!d.cancel_queued(entry).await);
    }

    /// A digest change voids the approval without anyone withdrawing it: the worker's sweep
    /// queues the cancel of that version's live entries.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_worker_sweep_cancels_live_entries_of_a_voided_approval(owner: PgPool) {
        let d = desk(owner).await;
        let entry = d.admitted("v2-sweep-0001").await;
        let (tenant, account) = (d.t.ids.tenant, d.t.ids.live_account);
        // Still approved: nothing to do.
        let n = live_access::withdraw_expired_entries(&d.worker, tenant, account, now())
            .await
            .unwrap();
        assert_eq!(n, 0);
        d.void_digest().await;
        let n = live_access::withdraw_expired_entries(&d.worker, tenant, account, now())
            .await
            .unwrap();
        assert_eq!(n, 1);
        assert_eq!(d.state_of(entry).await, "cancel_pending");
        assert!(d.cancel_queued(entry).await);
    }

    // ---- V-8 ---------------------------------------------------------------------------------

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_approval_must_name_the_current_digest(owner: PgPool) {
        let d = desk(owner).await;
        for wrong in ["", "sha256:stale"] {
            let e = api_error(
                sa::approve(
                    &d.api,
                    d.t.ids.tenant,
                    d.t.ids.user,
                    VERSION,
                    ApproveStrategyInput {
                        confirm: sa::approve_phrase(VERSION),
                        content_digest: wrong.into(),
                        note: None,
                    },
                    Some(format!("approve-wrong-{}", Uuid::new_v4().simple())),
                    now(),
                )
                .await,
            );
            assert_eq!(e.code, ErrorCode::Conflict, "{wrong:?}");
            assert_eq!(e.message, sa::DIGEST_CHANGED);
        }
        let rows: i64 = d
            .scalar("SELECT count(*) FROM desk.strategy_approval")
            .await;
        assert_eq!(rows, 0);
    }

    // ---- V-9 ---------------------------------------------------------------------------------

    /// A Market intent's wall-clock expiry is what is left of the decision's lifetime at the
    /// approval, not a full lifetime from it.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_market_intent_lives_only_the_rest_of_its_decision(owner: PgPool) {
        let d = desk(owner).await;
        d.approve_strategy().await;
        let out = d.start("v9-expiry-0001").await;
        let decision_expiry: DateTime<Utc> = d
            .scalar("SELECT expires_at FROM desk.decision WHERE status = 'pending_approval'")
            .await;
        let at = now() + Duration::seconds(40);
        let remainder = decision_expiry - at;
        assert!(remainder > Duration::zero() && remainder < Duration::seconds(30));
        let before = Utc::now();
        d.approve(&out, "v9-expiry-0001-approve", at).await;
        let after = Utc::now();
        let expiry: DateTime<Utc> = d
            .scalar("SELECT expires_at FROM desk.order_intent WHERE kind = 'entry'")
            .await;
        assert!(
            expiry >= before + remainder && expiry <= after + remainder,
            "intent expiry {expiry} not within [{}, {}]",
            before + remainder,
            after + remainder
        );
    }
}
