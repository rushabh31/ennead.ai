//! BE-MARKET4: a Market run on the live account. Nothing refuses it up front: its server-built
//! proposal goes through the live gate where the decision is created and again in T1 (operator
//! flag, the five steps and the typed unlock, unexpired and unrevoked authority, the Alpaca live
//! connection, human approval unless the authority is "auto", a Market run source). Every
//! handler runs as `desk_api`; market data is written as `desk_worker`; no venue is contacted.
use chrono::{DateTime, Duration, Utc};
use domain::error::{ApiError, ErrorCode};
use domain::live::{ExpiryChoice, LiveAuthority, LiveLimits};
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
use storage::testkit::{role_pool, seeded, SeededTenant};
use storage::{tx, StorageError};
use uuid::Uuid;

/// Years ahead of the database clock (the unlock trigger reads the database's own `now()`); a
/// Monday, 10:00 New York time.
fn now() -> DateTime<Utc> {
    "2036-12-01T15:00:00Z".parse().unwrap()
}

/// TEST-ONLY calibration, built here; production never loads one.
struct TestCalibration;

impl ScoringSource for TestCalibration {
    fn label(&self) -> &str {
        "TEST-ONLY calibration"
    }

    fn calibration(&self, _: &str, version: &str) -> Option<Calibration> {
        (version == "range-breakout@3").then_some(Calibration {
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

struct Desk {
    owner: PgPool,
    api: PgPool,
    t: SeededTenant,
    /// A mandate of the live account (a copy of the seeded paper mandate).
    mandate: domain::ids::MandateId,
}

async fn desk(owner: PgPool) -> Desk {
    let t = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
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
    Desk {
        owner,
        api,
        t,
        mandate: domain::ids::MandateId::from_uuid(mandate),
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

    /// The five live-access steps with the given authority and live limits.
    async fn all_steps(&self, authority: LiveAuthority, capital: rust_decimal::Decimal) {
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
        live_access::save_limits(
            &self.api,
            tenant,
            user,
            LiveLimits {
                capital,
                planned_loss: dec!(25),
                stress_limit: dec!(55),
                daily_loss: dec!(100),
            },
            true,
            now(),
        )
        .await
        .unwrap();
        live_access::save_authority(
            &self.api,
            tenant,
            user,
            authority,
            ExpiryChoice::Session,
            true,
            now(),
        )
        .await
        .unwrap();
        live_access::unlock(
            &self.api,
            tenant,
            user,
            "GO LIVE",
            BrokerReading {
                broker_account_ref: "LIVE-1".into(),
                cash: dec!(5000),
                positions: Vec::new(),
            },
            true,
            now(),
        )
        .await
        .unwrap();
        self.market_data().await;
    }

    /// Fresh AAPL data on the live account's Alpaca connection, in an open session.
    async fn market_data(&self) {
        let c: Uuid = sqlx::query_scalar(&format!(
            "SELECT connection_id FROM desk.broker_connection
              WHERE account_id = '{}' AND broker = 'alpaca'",
            self.t.ids.live_account
        ))
        .fetch_one(&self.owner)
        .await
        .unwrap();
        let c = domain::ids::ConnectionId::from_uuid(c);
        let mut w = tx::scoped(&self.api, self.t.ids.tenant).await.unwrap();
        md::set_universe(&mut w, c, &Universe::new(["AAPL"]).unwrap(), None)
            .await
            .unwrap();
        w.commit().await.unwrap();
        let worker = role_pool(&self.owner, "desk_worker").await;
        let open: DateTime<Utc> = "2036-12-01T14:30:00Z".parse().unwrap();
        let mut w = tx::scoped(&worker, self.t.ids.tenant).await.unwrap();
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
                // FIX-MKT2 (R3-5): minute 29 breaks out above the previous highs, so
                // range-breakout@3's own signal asks to enter (closes elsewhere unchanged).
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

    /// A person of the tenant approves the market strategy version for live entries (0018):
    /// every strategies/market manifest is draft / unreviewed, which the R3-6 gate refuses.
    async fn approve_strategy(&self) {
        let version = "range-breakout@3";
        storage::strategy_approval::approve(
            &self.api,
            self.t.ids.tenant,
            self.t.ids.user,
            version,
            storage::strategy_approval::ApproveStrategyInput {
                confirm: storage::strategy_approval::approve_phrase(version),
                // V-8: an approval names the digest the person reviewed.
                content_digest: sqlx::query_scalar(
                    "SELECT content_digest FROM desk.strategy_version
                      WHERE strategy_version_id = $1",
                )
                .bind(version)
                .fetch_one(&self.owner)
                .await
                .unwrap(),
                note: None,
            },
            Some(format!("approve-strategy-{version}")),
            now(),
        )
        .await
        .unwrap();
    }

    async fn start(&self, key: &str, live_trading: bool) -> Result<MarketRunStart, StorageError> {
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
            live_trading,
        )
        .await
    }

    async fn approve(
        &self,
        out: &MarketRunStart,
        key: &str,
        gate: LiveGate,
    ) -> Result<storage::decisions::DispositionDto, StorageError> {
        // FIX-MKT2 (R3-10): an indicative IEX quote prices an entry only while fresh: the
        // same quote, re-observed just before the approval.
        sqlx::query(
            "INSERT INTO desk.market_observation (tenant_id, connection_id, symbol, kind, venue_ts,
                       received_at, feed, bid, ask, bid_size, ask_size)
                     SELECT tenant_id, connection_id, symbol, kind, $1, $1, feed, bid, ask, bid_size,
                            ask_size
                       FROM desk.market_observation WHERE kind = 'quote'
                      ORDER BY venue_ts DESC LIMIT 1
                     ON CONFLICT DO NOTHING",
        )
        .bind(gate.now - Duration::seconds(1))
        .execute(&self.owner)
        .await
        .unwrap();
        let id = out.decision_id.expect("a decision");
        let mut t = tx::scoped_read(&self.api, self.t.ids.tenant).await.unwrap();
        let d = storage::decisions::get_decision(&mut t, id).await.unwrap();
        drop(t);
        accept_gated(
            &self.api,
            &self.who(),
            ApproveInput {
                decision_id: id,
                proposal_digest: d.proposal_digest,
                account_id: d.proposal.account_id,
                environment: d.proposal.environment,
                expires_at: d.expires_at,
                idem_key: key.into(),
            },
            false,
            gate,
        )
        .await
    }
}

fn on(at: DateTime<Utc>) -> LiveGate {
    LiveGate {
        operator_enabled: true,
        now: at,
    }
}

fn code<T: std::fmt::Debug>(result: Result<T, StorageError>) -> ErrorCode {
    match result {
        Err(e) => ApiError::from(e).code,
        Ok(v) => panic!("expected a refusal, got {v:?}"),
    }
}

const LIVE_INTENTS: &str =
    "SELECT count(*) FROM desk.order_intent WHERE environment = 'live' AND gateway = 'alpaca_live'";

mod trading_market_live {
    use super::*;

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn with_the_flag_off_a_live_market_run_is_rejected_live_disabled(pool: PgPool) {
        let d = desk(pool).await;
        d.all_steps(LiveAuthority::Review, dec!(2050)).await;
        let out = d.start("live-market-0001", false).await.unwrap();
        assert_eq!(out.status, "Abstained", "{out:?}");
        assert_eq!(out.reason_code.as_deref(), Some("LIVE_DISABLED"));
        let rejected = d
            .count("SELECT count(*) FROM desk.decision WHERE status = 'rejected'")
            .await;
        assert_eq!(rejected, 1);
        assert_eq!(d.count(LIVE_INTENTS).await, 0);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn without_the_five_steps_a_live_market_run_is_rejected(pool: PgPool) {
        let d = desk(pool).await;
        // Market data on a live Alpaca connection, but no limits, authority or unlock.
        live_access::save_broker(
            &d.api,
            d.t.ids.tenant,
            d.t.ids.user,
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
        d.market_data().await;
        let out = d.start("live-market-0002", true).await.unwrap();
        assert_eq!(out.status, "Abstained", "{out:?}");
        assert_eq!(out.reason_code.as_deref(), Some("LIVE_DISABLED"));
        assert_eq!(d.count(LIVE_INTENTS).await, 0);
    }

    /// Review authority: a person approves; the entry is sized within the saved live limits and
    /// reserved for the Alpaca live gateway. Revoking first refuses the approval.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_reviewed_live_market_entry_is_sized_within_the_live_limits(pool: PgPool) {
        let d = desk(pool).await;
        // Live capital 1,000 (the mandate allows 2,050): cash (1000 - 1) / 189.37 -> 5, sector room
        // 40% of 1,000 = 400 / 189.37 -> 2 shares.
        d.all_steps(LiveAuthority::Review, dec!(1000)).await;
        // Without a person's approval of the draft, unreviewed version the proposal is refused.
        let refused = d.start("live-market-0003a", true).await.unwrap();
        assert_eq!(refused.status, "Abstained", "{refused:?}");
        assert_eq!(refused.reason_code.as_deref(), Some("LIVE_DISABLED"));
        let message: String =
            sqlx::query_scalar("SELECT gate_message FROM desk.decision WHERE status = 'rejected'")
                .fetch_one(&d.owner)
                .await
                .unwrap();
        assert_eq!(message, live_access::STRATEGY_NOT_APPROVED);
        d.approve_strategy().await;
        let out = d.start("live-market-0003", true).await.unwrap();
        assert_eq!(out.status, "Review ready", "{out:?}");
        let quantity: i64 = sqlx::query_scalar(
            "SELECT (proposal->>'quantity')::bigint FROM desk.decision WHERE status = 'pending_approval'",
        )
        .fetch_one(&d.owner)
        .await
        .unwrap();
        assert_eq!(quantity, 2);
        let disposition = d
            .approve(&out, "approve-live-0003", on(now() + Duration::seconds(10)))
            .await
            .unwrap();
        assert_eq!(disposition.run_status.as_str(), "Accepted");
        assert_eq!(d.count(LIVE_INTENTS).await, 1);
        assert_eq!(
            d.count("SELECT count(*) FROM desk.order_intent WHERE gateway = 'alpaca_paper'")
                .await,
            0
        );
    }

    /// D10 (a) on live: a 10-share proposal built while the live mandate held 5,000 (sector room
    /// 2,000) meets the gate at 2,050 (room 820) in T1 and is refused `EXPOSURE_LIMIT`.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_live_entry_over_the_sector_cap_is_refused_exposure_limit(pool: PgPool) {
        let d = desk(pool).await;
        let set_capital = |c: i64| {
            format!(
                "UPDATE desk.mandate_version SET capital_usd = {c} WHERE mandate_id = '{}'",
                d.mandate
            )
        };
        d.sql(&set_capital(5000)).await;
        d.all_steps(LiveAuthority::Review, dec!(5000)).await;
        d.approve_strategy().await;
        let out = d.start("live-market-sector", true).await.unwrap();
        assert_eq!(out.status, "Review ready", "{out:?}");
        let quantity: i64 = sqlx::query_scalar(
            "SELECT (proposal->>'quantity')::bigint FROM desk.decision WHERE status = 'pending_approval'",
        )
        .fetch_one(&d.owner)
        .await
        .unwrap();
        assert_eq!(quantity, 10);
        d.sql(&set_capital(2050)).await;
        let e = match d
            .approve(
                &out,
                "approve-live-sector",
                on(now() + Duration::seconds(10)),
            )
            .await
        {
            Err(e) => ApiError::from(e),
            Ok(v) => panic!("expected a refusal, got {v:?}"),
        };
        assert_eq!(
            e.gate,
            Some(domain::enums::GateCode::ExposureLimit),
            "{e:?}"
        );
        assert_eq!(d.count(LIVE_INTENTS).await, 0);
    }

    /// M1 (round-4 invariants review): on a live account every foreign open order at the venue
    /// is a critical break, also one on a symbol the desk neither holds nor works (the paper
    /// rule makes that a warning: `fix_r3_dsp::foreign_orders`), and the break refuses the live
    /// entry. The control without the foreign order is the test above, which is admitted.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_foreign_order_on_an_unrelated_symbol_is_critical_and_refuses_the_live_entry(
        pool: PgPool,
    ) {
        use storage::reconcile::{compare_shared_venue_with, SharedVenueReading};
        let d = desk(pool).await;
        d.all_steps(LiveAuthority::Review, dec!(1000)).await;
        d.approve_strategy().await;
        let out = d.start("live-market-m1", true).await.unwrap();
        assert_eq!(out.status, "Review ready", "{out:?}");
        let worker = role_pool(&d.owner, "desk_worker").await;
        let reading = SharedVenueReading {
            cash: dec!(5000),
            positions: vec![],
            open_orders: vec!["manual-1".into()],
        };
        let symbols = vec![("manual-1".to_string(), "ZZZZ".to_string())];
        // Two readings: a break opens only when the previous comparison saw the order too.
        for _ in 0..2 {
            compare_shared_venue_with(
                &worker,
                d.t.ids.tenant,
                d.t.ids.live_account,
                &reading,
                &symbols,
            )
            .await
            .unwrap();
        }
        let breaks: Vec<(String, String)> = sqlx::query_as(
            "SELECT kind, severity FROM desk.reconciliation_break
              WHERE environment = 'live' AND status = 'open'",
        )
        .fetch_all(&d.owner)
        .await
        .unwrap();
        assert_eq!(
            breaks,
            vec![("external_activity".to_string(), "critical".to_string())]
        );
        let refused = d
            .approve(&out, "approve-live-m1", on(now() + Duration::seconds(10)))
            .await;
        let e = match refused {
            Err(e) => ApiError::from(e),
            Ok(v) => panic!("expected a refusal, got {v:?}"),
        };
        assert_eq!(e.code, ErrorCode::Paused, "{e:?}");
        assert_eq!(
            e.message,
            "A critical reconciliation break is open. New exposure is blocked."
        );
        assert_eq!(d.count(LIVE_INTENTS).await, 0);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_revoked_or_expired_live_authority_refuses_the_approval(pool: PgPool) {
        let d = desk(pool).await;
        d.all_steps(LiveAuthority::Review, dec!(2050)).await;
        d.approve_strategy().await;
        let out = d.start("live-market-0004", true).await.unwrap();
        assert_eq!(out.status, "Review ready", "{out:?}");
        // The flag off at approval time.
        let off = LiveGate {
            operator_enabled: false,
            now: now() + Duration::seconds(5),
        };
        assert_eq!(
            code(d.approve(&out, "approve-live-0004a", off).await),
            ErrorCode::LiveDisabled
        );
        // Past the authority expiry (the session close) the gate refuses before anything else.
        let late = "2036-12-01T21:01:00Z".parse().unwrap();
        assert_eq!(
            code(d.approve(&out, "approve-live-0004b", on(late)).await),
            ErrorCode::LiveDisabled
        );
        // Revoked.
        live_access::revoke(
            &d.api,
            d.t.ids.tenant,
            d.t.ids.user,
            "test revoke",
            true,
            now(),
        )
        .await
        .unwrap();
        assert_eq!(
            code(
                d.approve(
                    &out,
                    "approve-live-0004c",
                    on(now() + Duration::seconds(10))
                )
                .await
            ),
            ErrorCode::LiveDisabled
        );
        assert_eq!(d.count(LIVE_INTENTS).await, 0);
    }

    /// An automatic (mandate-authorised) live entry needs live authority "auto".
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_automatic_live_market_entry_needs_auto_authority(pool: PgPool) {
        let d = desk(pool).await;
        d.all_steps(LiveAuthority::Review, dec!(2050)).await;
        d.sql(
            "UPDATE desk.mandate_version SET authority = 'auto_paper' WHERE name = 'Live market'",
        )
        .await;
        let out = d.start("live-market-0005", true).await.unwrap();
        assert_eq!(out.status, "Abstained", "{out:?}");
        assert_eq!(out.reason_code.as_deref(), Some("LIVE_DISABLED"));
        assert_eq!(d.count(LIVE_INTENTS).await, 0);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn with_auto_authority_an_automatic_live_market_entry_is_admitted(pool: PgPool) {
        let d = desk(pool).await;
        d.all_steps(LiveAuthority::Auto, dec!(2050)).await;
        d.sql(
            "UPDATE desk.mandate_version SET authority = 'auto_paper' WHERE name = 'Live market'",
        )
        .await;
        d.approve_strategy().await;
        let out = d.start("live-market-0006", true).await.unwrap();
        assert_eq!(out.status, "Accepted", "{out:?}");
        assert_eq!(d.count(LIVE_INTENTS).await, 1);
        let auto = d
            .count("SELECT count(*) FROM desk.decision WHERE status = 'auto_authorized'")
            .await;
        assert_eq!(auto, 1);
    }

    /// Review E, positive control: the send-time check passes the claimed, approved live Market
    /// entry on its own decision's strategy approval, and refuses it once that approval is
    /// withdrawn. Exits never read it.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_send_check_passes_an_approved_claimed_entry_until_its_strategy_is_withdrawn(
        pool: PgPool,
    ) {
        use domain::live::{LiveAction, RunSource};
        let d = desk(pool).await;
        d.all_steps(LiveAuthority::Review, dec!(1000)).await;
        d.approve_strategy().await;
        let out = d.start("live-market-send-0001", true).await.unwrap();
        assert_eq!(out.status, "Review ready", "{out:?}");
        let disposition = d
            .approve(
                &out,
                "approve-live-send-0001",
                on(now() + Duration::seconds(10)),
            )
            .await
            .unwrap();
        assert_eq!(disposition.run_status.as_str(), "Accepted");
        let (tenant, live) = (d.t.ids.tenant, d.t.ids.live_account);
        let worker = role_pool(&d.owner, "desk_worker").await;
        let epoch = storage::lease::acquire(
            &worker,
            tenant,
            live,
            domain::enums::Environment::Live,
            "w1",
        )
        .await
        .unwrap();
        let claimed = storage::dispatch::claim_next(&worker, tenant, live, "w1", epoch)
            .await
            .unwrap()
            .expect("the entry's submit");
        assert_eq!(claimed.kind, "entry");
        let entry = LiveAction::Entry {
            run_source: RunSource::Market,
            automatic: false,
        };
        let send = |action: LiveAction| {
            live_access::check_send_intent(
                &worker,
                tenant,
                live,
                claimed.intent_id,
                true,
                now() + Duration::seconds(20),
                action,
            )
        };
        send(entry)
            .await
            .expect("an approved claimed entry may go out");
        storage::strategy_approval::withdraw(
            &d.api,
            tenant,
            d.t.ids.user,
            "range-breakout@3",
            "No longer approved for live.",
            Some("withdraw-live-send-0001".into()),
            now() + Duration::seconds(15),
        )
        .await
        .unwrap();
        let refused = send(entry).await;
        assert_eq!(code(refused), ErrorCode::LiveDisabled);
        send(LiveAction::Exit).await.expect("exits never read it");
    }

    /// Review item 2: a live Market approval with a plan override (operator flag ON, all five
    /// steps) refused late in T1 leaves no amendment and no order. Returns (start, override).
    async fn live_override(
        d: &Desk,
        key: &str,
    ) -> (MarketRunStart, storage::plan_options::PlanOverride) {
        d.all_steps(LiveAuthority::Review, dec!(2050)).await;
        d.approve_strategy().await;
        let out = d.start(key, true).await.unwrap();
        assert_eq!(out.status, "Review ready", "{out:?}");
        let id = out.decision_id.unwrap();
        let mut t = tx::scoped_read(&d.api, d.t.ids.tenant).await.unwrap();
        let o = storage::plan_options::get(&mut t, id, now()).await.unwrap();
        let stop = o.crew.terms.stop_trigger + o.bounds.stop.step;
        let p = o
            .points
            .iter()
            .find(|p| p.terms.stop_trigger == stop)
            .expect("a tighter stop on the grid");
        assert!(!p.terms.blocking);
        let plan = storage::plan_options::PlanOverride {
            stop_trigger: stop,
            target2: None,
            terms_digest: p.terms_digest.clone(),
        };
        (out, plan)
    }

    async fn approve_with(
        d: &Desk,
        out: &MarketRunStart,
        plan: storage::plan_options::PlanOverride,
        at: DateTime<Utc>,
    ) -> Result<storage::decisions::DispositionDto, StorageError> {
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
        .execute(&d.owner)
        .await
        .unwrap();
        let id = out.decision_id.unwrap();
        let mut t = tx::scoped_read(&d.api, d.t.ids.tenant).await.unwrap();
        let dto = storage::decisions::get_decision(&mut t, id).await.unwrap();
        drop(t);
        storage::admission::accept_with_plan(
            &d.api,
            &d.who(),
            ApproveInput {
                decision_id: id,
                proposal_digest: dto.proposal_digest,
                account_id: dto.proposal.account_id,
                environment: dto.proposal.environment,
                expires_at: dto.expires_at,
                idem_key: format!("approve-{id}"),
            },
            on(at),
            true,
            Some(plan),
        )
        .await
    }

    const AMENDMENTS: &str = "SELECT count(*) FROM desk.decision_amendment";

    /// (b) The strategy's live approval is withdrawn before T1: `check_strategy` refuses.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_live_override_refused_by_check_strategy_leaves_nothing(pool: PgPool) {
        let d = desk(pool).await;
        let (out, plan) = live_override(&d, "live-override-strategy").await;
        storage::strategy_approval::withdraw(
            &d.api,
            d.t.ids.tenant,
            d.t.ids.user,
            "range-breakout@3",
            "Review item 2",
            Some("withdraw-rb3".into()),
            now(),
        )
        .await
        .unwrap();
        let r = approve_with(&d, &out, plan, now() + Duration::seconds(10)).await;
        let e = ApiError::from(r.unwrap_err());
        assert_eq!(e.code, ErrorCode::LiveDisabled, "{e:?}");
        assert_eq!(e.message, live_access::STRATEGY_NOT_APPROVED);
        assert_eq!(d.count(AMENDMENTS).await, 0);
        assert_eq!(d.count(LIVE_INTENTS).await, 0);
    }

    /// (c) The override passes the grid, but the account's live daily ceiling is already used by
    /// another mandate's losses: `check_live_account` refuses.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_live_override_refused_by_check_live_account_leaves_nothing(pool: PgPool) {
        let d = desk(pool).await;
        let (out, plan) = live_override(&d, "live-override-account").await;
        let at = now() + Duration::seconds(10);
        // A second live mandate of the account whose realized loss fills the account ceiling.
        let other = Uuid::new_v4();
        let (tenant, live, mine) = (d.t.ids.tenant, d.t.ids.live_account, d.mandate);
        sqlx::raw_sql(&format!(
            "INSERT INTO desk.mandate (tenant_id, mandate_id, account_id, environment,
               current_revision, active_revision)
             VALUES ('{tenant}', '{other}', '{live}', 'live', 1, 1);
             INSERT INTO desk.mandate_version
               SELECT (jsonb_populate_record(v, jsonb_build_object('mandate_id', '{other}'))).*
                 FROM desk.mandate_version v WHERE mandate_id = '{mine}';"
        ))
        .execute(&d.owner)
        .await
        .unwrap();
        let worker = role_pool(&d.owner, "desk_worker").await;
        let mut t = tx::scoped(&worker, d.t.ids.tenant).await.unwrap();
        for (id, side, price) in [
            ("L1", execution::Side::Buy, dec!(500)),
            ("L2", execution::Side::Sell, dec!(1)),
        ] {
            storage::ledger::post_execution(
                &mut t,
                d.t.ids.tenant,
                d.t.ids.live_account,
                domain::enums::Environment::Live,
                &ledger::ExecutionFact {
                    execution_id: id.into(),
                    instrument_id: "SYN:KITE".into(),
                    side,
                    qty: 1,
                    price,
                    fee: dec!(0),
                    at: at - Duration::minutes(5),
                    mandate_id: domain::ids::MandateId::from_uuid(other),
                    run_id: None,
                },
            )
            .await
            .unwrap();
        }
        t.commit().await.unwrap();
        let r = approve_with(&d, &out, plan, at).await;
        let e = ApiError::from(r.unwrap_err());
        assert_eq!(e.code, ErrorCode::PolicyRejected, "{e:?}");
        assert!(e.message.contains("live ceiling"), "{e:?}");
        assert_eq!(d.count(AMENDMENTS).await, 0);
        assert_eq!(d.count(LIVE_INTENTS).await, 0);
    }
}
