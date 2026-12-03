//! Overnight-paper design 4, 6, 8, 10 (slice N-E): the gates of an overnight entry and its lock
//! points in storage. One test per refusal (mandate flag off, live account, no daily bar, no daily
//! calibration, ex-date in the hold, stale corporate-action read, exploration lane, entry window,
//! too little history for the gap), T1 `OVERNIGHT_NOT_PAPER`, and `check_strategy`. Handlers run
//! as `desk_api` / `desk_worker`, never the superuser. Alpaca paper overnight, `gtc` stops and
//! corporate actions were never exercised against the real service; nothing here talks to it.
use brokers::alpaca_corporate_actions::CorporateAction;
use chrono::{DateTime, Duration, NaiveDate, Utc};
use domain::enums::{CorporateActionKind, Environment, GateCode};
use domain::error::{ApiError, ErrorCode};
use domain::ids::MandateId;
use market::session::TradingSession;
use market::source::{MarketBar, MarketQuote};
use market::Universe;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use std::path::PathBuf;
use std::sync::Arc;
use storage::decisions::DecisionStatus;
use storage::live_access;
use storage::market_data as md;
use storage::market_runs::{start_market_run, MarketRunStart, StartMarketRunInput};
use storage::scoring::{Calibration, ScoringSource, StoredOrNone};
use storage::testkit::{role_pool, seeded, SeededTenant};
use storage::{tx, StorageError};

const VERSION: &str = "daily-reversal@1";

fn open() -> DateTime<Utc> {
    "2026-12-01T14:30:00Z".parse().unwrap()
}

/// Five minutes after the open: inside the 2..=15 minute entry window.
fn now() -> DateTime<Utc> {
    open() + Duration::minutes(5)
}

fn day(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

fn strategies() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../strategies")
}

/// TEST-ONLY calibration for the overnight version; production never loads one.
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

struct Desk {
    owner: PgPool,
    api: PgPool,
    worker: PgPool,
    t: SeededTenant,
}

/// `n` daily bars of AAPL ending on `last` (one per calendar day): a steady uptrend, then two
/// down days, so daily-reversal@1 (close above its 200-session average, RSI(2) below 10) enters.
fn daily(n: usize, last: NaiveDate) -> Vec<MarketBar> {
    (0..n)
        .map(|i| {
            let date = last - Duration::days((n - 1 - i) as i64);
            let up = |k: usize| dec!(100.00) + Decimal::from(k) * dec!(0.10);
            let close = if i + 2 >= n {
                up(n - 3) - Decimal::from(i + 3 - n) * dec!(0.50)
            } else {
                up(i)
            };
            let start = date.and_hms_opt(0, 0, 0).unwrap().and_utc();
            MarketBar {
                symbol: "AAPL".into(),
                start,
                open: close,
                high: close + dec!(0.50),
                low: close - dec!(0.50),
                close,
                volume: dec!(1000000),
                trade_count: Some(1000),
                vwap: Some(close),
                received_at: start + Duration::days(1),
                feed: "iex".into(),
            }
        })
        .collect()
}

fn session(date: &str) -> TradingSession {
    let d = day(date);
    TradingSession {
        date: d,
        open_at: d.and_hms_opt(14, 30, 0).unwrap().and_utc(),
        close_at: d.and_hms_opt(21, 0, 0).unwrap().and_utc(),
    }
}

/// A paper desk on Alpaca paper with AAPL near 128, whose mandate pins only daily-reversal@1 with
/// `overnight_exposure` on, 300 stored daily bars through the prior session (2026-11-30) and the
/// calendar two weeks ahead. No corporate-action read is stored (`read_clean` adds one).
async fn desk(owner: PgPool) -> Desk {
    desk_with(owner, 300, day("2026-11-30")).await
}

/// Universe, calendar, a fresh quote, minute bars and `days` daily bars of AAPL on `c`.
async fn feed(
    api: &PgPool,
    worker: &PgPool,
    tenant: domain::ids::TenantId,
    c: domain::ids::ConnectionId,
    days: usize,
    last: NaiveDate,
) {
    let mut w = tx::scoped(api, tenant).await.unwrap();
    md::set_universe(&mut w, c, &Universe::new(["AAPL"]).unwrap(), None)
        .await
        .unwrap();
    w.commit().await.unwrap();
    let mut w = tx::scoped(worker, tenant).await.unwrap();
    let calendar: Vec<TradingSession> = [
        "2026-11-27",
        "2026-11-30",
        "2026-12-01",
        "2026-12-02",
        "2026-12-03",
        "2026-12-04",
        "2026-12-07",
        "2026-12-08",
        "2026-12-09",
        "2026-12-10",
        "2026-12-11",
    ]
    .iter()
    .map(|d| session(d))
    .collect();
    md::record_sessions(&mut w, c, &calendar, now())
        .await
        .unwrap();
    let ts = now() - Duration::seconds(1);
    md::record_quotes(
        &mut w,
        c,
        &[MarketQuote {
            symbol: "AAPL".into(),
            bid: dec!(127.98),
            ask: dec!(128.00),
            bid_size: dec!(2),
            ask_size: dec!(3),
            venue_ts: ts,
            received_at: ts,
            feed: "iex".into(),
        }],
    )
    .await
    .unwrap();
    let bars: Vec<MarketBar> = (0..5)
        .map(|i| {
            let start = open() + Duration::minutes(i);
            MarketBar {
                symbol: "AAPL".into(),
                start,
                open: dec!(128.00),
                high: dec!(128.10),
                low: dec!(127.90),
                close: dec!(128.00),
                volume: dec!(1000),
                trade_count: Some(10),
                vwap: Some(dec!(128.00)),
                received_at: start + Duration::minutes(1),
                feed: "iex".into(),
            }
        })
        .collect();
    md::record_bars(&mut w, c, &bars, now()).await.unwrap();
    storage::daily_bars::record(&mut w, c, &daily(days, last))
        .await
        .unwrap();
    w.commit().await.unwrap();
}

async fn desk_with(owner: PgPool, days: usize, last: NaiveDate) -> Desk {
    let t = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let worker = role_pool(&owner, "desk_worker").await;
    feed(
        &api,
        &worker,
        t.ids.tenant,
        t.ids.connections[1],
        days,
        last,
    )
    .await;
    sqlx::query(
        "UPDATE desk.broker_connection SET support_status = 'withdrawn' WHERE broker = 'simulator'",
    )
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE desk.mandate_version SET strategy_version_ids = ARRAY['daily-reversal@1'],
           policy = jsonb_set(jsonb_set(policy, '{allowed_symbols}', '[\"AAPL\"]'),
                              '{overnight_exposure}', 'true')",
    )
    .execute(&owner)
    .await
    .unwrap();
    Desk {
        owner,
        api,
        worker,
        t,
    }
}

fn code(e: StorageError) -> ApiError {
    ApiError::from(e)
}

impl Desk {
    async fn start_as(
        &self,
        mandate: MandateId,
        key: &str,
        trigger: &str,
        scoring: Arc<dyn ScoringSource>,
        at: DateTime<Utc>,
    ) -> Result<MarketRunStart, StorageError> {
        start_market_run(
            &self.api,
            self.t.ids.tenant,
            StartMarketRunInput {
                mandate_id: mandate,
                symbol: "AAPL".into(),
                trigger: trigger.into(),
                idempotency_key: key.into(),
            },
            &strategies(),
            scoring,
            at,
            false,
        )
        .await
    }

    async fn start(&self, key: &str) -> MarketRunStart {
        self.start_as(
            self.t.ids.mandate,
            key,
            "manual",
            Arc::new(TestCalibration),
            now(),
        )
        .await
        .unwrap()
    }

    async fn sql(&self, sql: &str) {
        sqlx::query(sql).execute(&self.owner).await.unwrap();
    }

    async fn text(&self, sql: &str) -> String {
        sqlx::query_scalar::<_, Option<String>>(sql)
            .fetch_one(&self.owner)
            .await
            .unwrap()
            .unwrap_or_default()
    }

    /// A corporate-action read of AAPL today (the worker's path), with `actions`.
    async fn read(&self, actions: &[CorporateAction]) {
        let mut w = tx::scoped(&self.worker, self.t.ids.tenant).await.unwrap();
        storage::corporate_actions::record_read(
            &mut w,
            self.t.ids.connections[1],
            &["AAPL".to_string()],
            now() - Duration::minutes(10),
            actions,
        )
        .await
        .unwrap();
        w.commit().await.unwrap();
    }

    async fn decision(&self, out: &MarketRunStart) -> storage::decisions::DecisionDto {
        let id = out.decision_id.unwrap_or_else(|| panic!("{out:?}"));
        let mut t = tx::scoped_read(&self.api, self.t.ids.tenant).await.unwrap();
        storage::decisions::get_decision(&mut t, id).await.unwrap()
    }

    async fn approve(
        &self,
        out: &MarketRunStart,
        key: &str,
        environment: Environment,
    ) -> Result<storage::decisions::DispositionDto, StorageError> {
        let dto = self.decision(out).await;
        storage::admission::accept_gated(
            &self.api,
            &storage::decisions::PrincipalCtx {
                tenant: self.t.ids.tenant,
                user: Some(self.t.ids.user),
            },
            storage::admission::ApproveInput {
                decision_id: dto.decision_id,
                proposal_digest: dto.proposal_digest.clone(),
                account_id: dto.proposal.account_id,
                environment,
                expires_at: dto.expires_at,
                idem_key: key.into(),
            },
            false,
            storage::admission::LiveGate {
                // The operator flag on: the overnight refusal does not rest on it.
                operator_enabled: true,
                now: now() + Duration::seconds(2),
            },
        )
        .await
    }

    /// A live copy of the seeded mandate, on the seeded live account.
    async fn live_mandate(&self) -> MandateId {
        let id = uuid::Uuid::new_v4();
        sqlx::query(
            "INSERT INTO desk.mandate (tenant_id, mandate_id, account_id, environment,
               current_revision, active_revision, paused)
             SELECT tenant_id, $2, $3, 'live', current_revision, active_revision, paused
               FROM desk.mandate WHERE mandate_id = $1",
        )
        .bind(self.t.ids.mandate.as_uuid())
        .bind(id)
        .bind(self.t.ids.live_account.as_uuid())
        .execute(&self.owner)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO desk.mandate_version
             SELECT (jsonb_populate_record(NULL::desk.mandate_version,
                       to_jsonb(v) || jsonb_build_object('mandate_id', $2::uuid))).*
               FROM desk.mandate_version v WHERE v.mandate_id = $1",
        )
        .bind(self.t.ids.mandate.as_uuid())
        .bind(id)
        .execute(&self.owner)
        .await
        .unwrap();
        MandateId::from_uuid(id)
    }

    async fn reason(&self, out: &MarketRunStart) -> String {
        out.reason_code.clone().unwrap_or_default()
    }
}

mod trading_overnight_gates {
    use super::*;

    /// The structural live rule gains one condition: an overnight version is never live, however
    /// it was approved; a malformed flag counts as overnight; an intraday version still passes.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn check_strategy_never_admits_an_overnight_version(pool: PgPool) {
        let d = desk(pool).await;
        d.sql(
            "UPDATE desk.strategy_version SET status = 'approved',
                    manifest = jsonb_set(manifest, '{reviewer}', '\"risk-review\"')
              WHERE strategy_version_id IN ('daily-reversal@1', 'range-breakout@3')",
        )
        .await;
        let mut t = tx::scoped(&d.api, d.t.ids.tenant).await.unwrap();
        live_access::check_strategy(&mut t, "range-breakout@3")
            .await
            .unwrap();
        let e = code(
            live_access::check_strategy(&mut t, VERSION)
                .await
                .unwrap_err(),
        );
        assert_eq!(e.code, ErrorCode::LiveDisabled);
        drop(t);
        d.sql(
            "UPDATE desk.strategy_version
                SET manifest = jsonb_set(manifest, '{session_rules,hold_overnight}', '\"yes\"')
              WHERE strategy_version_id = 'range-breakout@3'",
        )
        .await;
        let mut t = tx::scoped(&d.api, d.t.ids.tenant).await.unwrap();
        assert!(live_access::check_strategy(&mut t, "range-breakout@3")
            .await
            .is_err());
    }

    /// The paper path: the run holds overnight (0039 stamps the flag on its order intent), the
    /// snapshot carries the hold and the gap (10% floor), the stress exit is the gap's, and the
    /// person's approval opens an overnight paper intent.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_supported_pair_enters_overnight_on_paper(pool: PgPool) {
        let d = desk(pool).await;
        d.read(&[]).await;
        let out = d.start("night-paper-0001").await;
        let dto = d.decision(&out).await;
        assert_eq!(dto.status, DecisionStatus::PendingApproval, "{dto:?}");
        assert_eq!(dto.proposal.exit_policy.time_stop_session, Some(5));
        // 10% below the 128.00 entry, lower than one more stop distance below the stop.
        assert_eq!(dto.proposal.stress_exit_price, dec!(115.20));
        let limit: Decimal = sqlx::query_scalar(
            "SELECT stress_limit_usd FROM desk.mandate_version WHERE mandate_id = $1",
        )
        .bind(d.t.ids.mandate.as_uuid())
        .fetch_one(&d.owner)
        .await
        .unwrap();
        assert!(
            dto.proposal.stress_loss <= limit,
            "{}",
            dto.proposal.stress_loss
        );
        assert!(dto.proposal.quantity >= 1);
        let run = out.run_id.as_uuid();
        assert_eq!(
            d.text(&format!(
                "SELECT hold_overnight::text FROM desk.workflow_run WHERE run_id = '{run}'"
            ))
            .await,
            "true"
        );
        assert_eq!(
            d.text(&format!(
                "SELECT payload->'snapshot'->'terms'->>'hold_sessions' FROM desk.trace_event
                  WHERE event_type = 'run.created' AND run_id = '{run}'"
            ))
            .await,
            "5"
        );
        d.approve(&out, "night-approve-0001", Environment::Paper)
            .await
            .unwrap();
        assert_eq!(
            d.text("SELECT string_agg(DISTINCT hold_overnight::text, ',') FROM desk.order_intent")
                .await,
            "true"
        );
    }

    /// Lock point 2: T1 refuses an overnight decision approved as live with OVERNIGHT_NOT_PAPER,
    /// the operator flag on, before any reservation; nothing is written.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn t1_refuses_an_overnight_decision_on_live(pool: PgPool) {
        let d = desk(pool).await;
        d.read(&[]).await;
        let out = d.start("night-t1-00001").await;
        let e = code(
            d.approve(&out, "night-live-0001", Environment::Live)
                .await
                .unwrap_err(),
        );
        assert_eq!(e.gate, Some(GateCode::OvernightNotPaper), "{e:?}");
        assert_eq!(
            d.text("SELECT count(*)::text FROM desk.order_intent").await,
            "0"
        );
        assert_eq!(
            d.text("SELECT count(*)::text FROM desk.risk_reservation")
                .await,
            "0"
        );
    }

    /// T1 also refuses on the run's flag alone, whatever the version says (any carrier counts).
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn t1_refuses_live_on_the_run_flag_alone(pool: PgPool) {
        let d = desk(pool).await;
        d.read(&[]).await;
        let out = d.start("night-t1-00002").await;
        // Only the run's flag is left: the proposal's session time stop and the manifest's
        // fields are removed.
        d.sql(&format!(
            "UPDATE desk.decision
                SET proposal = proposal #- '{{exit_policy,time_stop_session}}'
              WHERE decision_id = '{}'",
            out.decision_id.unwrap()
        ))
        .await;
        assert!(d
            .decision(&out)
            .await
            .proposal
            .exit_policy
            .time_stop_session
            .is_none());
        d.sql(
            "UPDATE desk.strategy_version
                SET manifest = manifest #- '{session_rules,hold_overnight}'
                                        #- '{relative_exit,time_stop_after_entry_sessions}'
              WHERE strategy_version_id = 'daily-reversal@1'",
        )
        .await;
        let e = code(
            d.approve(&out, "night-live-0002", Environment::Live)
                .await
                .unwrap_err(),
        );
        assert_eq!(e.gate, Some(GateCode::OvernightNotPaper), "{e:?}");
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_mandate_flag_off_refuses(pool: PgPool) {
        let d = desk(pool).await;
        d.read(&[]).await;
        d.sql(
            "UPDATE desk.mandate_version
                SET policy = jsonb_set(policy, '{overnight_exposure}', 'false')",
        )
        .await;
        let out = d.start("night-flag-0001").await;
        assert_eq!(out.status, "Abstained");
        assert_eq!(d.reason(&out).await, "OVERNIGHT_EXPOSURE");
    }

    /// A live mandate never starts an overnight run (and the DB CHECK would refuse the flag).
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_live_account_refuses(pool: PgPool) {
        let d = desk(pool).await;
        d.read(&[]).await;
        let live = d.live_mandate().await;
        // An Alpaca connection on the live account (copied from the paper one) so the run reads
        // data; nothing routes (the live gate is closed).
        let c = uuid::Uuid::new_v4();
        sqlx::query(
            "INSERT INTO desk.broker_connection
             SELECT (jsonb_populate_record(NULL::desk.broker_connection,
                       to_jsonb(b) || jsonb_build_object('connection_id', $2::uuid,
                         'account_id', $3::uuid, 'environment', 'live'))).*
               FROM desk.broker_connection b WHERE b.connection_id = $1",
        )
        .bind(d.t.ids.connections[1].as_uuid())
        .bind(c)
        .bind(d.t.ids.live_account.as_uuid())
        .execute(&d.owner)
        .await
        .unwrap();
        // Step 1 of live access only (the connection chosen); never unlocked.
        sqlx::query(
            "INSERT INTO desk.live_access (tenant_id, account_id, connection_id, broker_saved_at)
             VALUES ($1, $2, $3, now())
             ON CONFLICT (tenant_id, account_id) DO UPDATE SET connection_id = $3",
        )
        .bind(d.t.ids.tenant.as_uuid())
        .bind(d.t.ids.live_account.as_uuid())
        .bind(c)
        .execute(&d.owner)
        .await
        .unwrap();
        let c = domain::ids::ConnectionId::from_uuid(c);
        feed(&d.api, &d.worker, d.t.ids.tenant, c, 300, day("2026-11-30")).await;
        let out = d
            .start_as(
                live,
                "night-live-0003",
                "manual",
                Arc::new(TestCalibration),
                now(),
            )
            .await;
        let out = out.unwrap();
        assert!(out.decision_id.is_none(), "{out:?}");
        assert_eq!(d.reason(&out).await, "OVERNIGHT_NOT_PAPER");
        assert_eq!(
            d.text("SELECT count(*)::text FROM desk.workflow_run WHERE hold_overnight")
                .await,
            "0"
        );
    }

    /// The prior session's daily bar is not stored: the signal abstains.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn no_daily_bar_for_the_prior_session_refuses(pool: PgPool) {
        let d = desk_with(pool, 300, day("2026-11-27")).await;
        d.read(&[]).await;
        let out = d.start("night-bar-00001").await;
        assert_eq!(out.status, "Abstained");
        assert_eq!(d.reason(&out).await, "feature_unavailable:daily_bar");
    }

    /// No daily calibration: the production source scores nothing for an overnight version.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn no_daily_calibration_refuses(pool: PgPool) {
        let d = desk(pool).await;
        d.read(&[]).await;
        // A usable intraday-method (`calib@2`) row for the overnight version never scores it.
        sqlx::query(
            "INSERT INTO desk.calibration (tenant_id, digest, label, connection_id, symbol,
               strategy_version_id, manifest_digest, method_version, params, cost_model, seed, feed,
               universe_size, data_from, data_to, selection_from, selection_to, evaluation_from,
               evaluation_to, data_digest, family_size, signals, unfilled, selection_trades,
               sample_size, trade_sessions, ev_net, lower_bound, es95, stdev, stress_ratio,
               model_support, capacity_ok, lambda, reserved_capital, valid_until)
             SELECT $1, 'sha256:' || repeat('e', 64), 'cal-night', $2, 'AAPL',
                    sv.strategy_version_id, sv.content_digest, 'calib@2', '{}'::jsonb,
                    '{}'::jsonb, 42, 'iex', 10, '2026-08-01', '2026-11-28', '2026-08-01',
                    '2026-10-15', '2026-10-16', '2026-11-28', 'sha256:' || repeat('d', 64), 1,
                    120, 10, 60, 84, 40, 12.0, 3.0, 20.0, 5.0, 2.0, true, true, 0.1, 1000, $3
               FROM desk.strategy_version sv WHERE sv.strategy_version_id = 'daily-reversal@1'",
        )
        .bind(d.t.ids.tenant.as_uuid())
        .bind(d.t.ids.connections[1].as_uuid())
        .bind(now() + Duration::days(5))
        .execute(&d.owner)
        .await
        .unwrap();
        let out = d
            .start_as(
                d.t.ids.mandate,
                "night-cal-00001",
                "manual",
                Arc::new(StoredOrNone),
                now(),
            )
            .await
            .unwrap();
        assert_eq!(d.reason(&out).await, "NO_MODEL_SUPPORT");
    }

    /// A cash dividend with its ex-date inside the hold refuses the entry (owner decision ON-1).
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_ex_date_in_the_hold_refuses(pool: PgPool) {
        let d = desk(pool).await;
        d.read(&[CorporateAction {
            symbol: "AAPL".into(),
            kind: CorporateActionKind::CashDividend,
            ex_date: day("2026-12-08"),
        }])
        .await;
        let out = d.start("night-exd-00001").await;
        let dto = d.decision(&out).await;
        assert_eq!(dto.status, DecisionStatus::Rejected, "{dto:?}");
        assert_eq!(
            dto.gate_message.as_deref(),
            Some(GateCode::CorporateAction.message(None, None).as_str())
        );
    }

    /// The gate covers the hold (5 sessions) plus one: from 2026-12-01 that is through 2026-12-09.
    /// An ex-date on 2026-12-09 refuses; one on 2026-12-10 admits.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_hold_plus_one_session_is_the_boundary(pool: PgPool) {
        let d = desk(pool).await;
        d.read(&[CorporateAction {
            symbol: "AAPL".into(),
            kind: CorporateActionKind::Split,
            ex_date: day("2026-12-10"),
        }])
        .await;
        let out = d.start("night-edge-0001").await;
        assert_eq!(
            d.decision(&out).await.status,
            DecisionStatus::PendingApproval
        );
        d.read(&[CorporateAction {
            symbol: "AAPL".into(),
            kind: CorporateActionKind::CashDividend,
            ex_date: day("2026-12-09"),
        }])
        .await;
        let out = d.start("night-edge-0002").await;
        assert_eq!(d.decision(&out).await.status, DecisionStatus::Rejected);
    }

    /// A calendar too short to name the last session of the hold plus one refuses.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_short_calendar_refuses(pool: PgPool) {
        let d = desk(pool).await;
        d.read(&[]).await;
        d.sql("DELETE FROM desk.market_session WHERE session_date >= '2026-12-09'")
            .await;
        let out = d.start("night-cal-short1").await;
        let dto = d.decision(&out).await;
        assert_eq!(dto.status, DecisionStatus::Rejected, "{dto:?}");
        assert_eq!(
            dto.gate_message.as_deref(),
            Some(GateCode::CorporateAction.message(None, None).as_str())
        );
    }

    /// No corporate-action read today: unknown fails closed.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_stale_corporate_action_read_refuses(pool: PgPool) {
        let d = desk(pool).await;
        let out = d.start("night-stale-0001").await;
        let dto = d.decision(&out).await;
        assert_eq!(dto.status, DecisionStatus::Rejected, "{dto:?}");
        assert_eq!(
            dto.gate_message.as_deref(),
            Some(GateCode::CorporateAction.message(None, None).as_str())
        );
    }

    /// An exploration run never holds overnight: with the lane on and no support, the overnight
    /// pair is not explored.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_exploration_lane_never_explores_overnight(pool: PgPool) {
        let d = desk(pool).await;
        d.read(&[]).await;
        let mut t = tx::scoped(&d.api, d.t.ids.tenant).await.unwrap();
        storage::mandates::set_exploration(
            &mut t,
            d.t.ids.tenant,
            d.t.ids.user,
            d.t.ids.mandate,
            &storage::mandates::ExplorationInput {
                enabled: true,
                confirmation: Some(storage::admission::exploration::CONFIRMATION.into()),
            },
            now(),
        )
        .await
        .unwrap();
        t.commit().await.unwrap();
        let out = d
            .start_as(
                d.t.ids.mandate,
                "night-explore-01",
                "scan",
                Arc::new(StoredOrNone),
                now(),
            )
            .await
            .unwrap();
        assert!(out.decision_id.is_none(), "{out:?}");
        assert_eq!(d.reason(&out).await, "NO_MODEL_SUPPORT");
        assert_eq!(
            d.text("SELECT string_agg(lane, ',') FROM desk.workflow_run")
                .await,
            "standard"
        );
    }

    /// The entry window is 2 to 15 minutes after the open, on the wall clock.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn outside_the_entry_window_refuses(pool: PgPool) {
        let d = desk(pool).await;
        d.read(&[]).await;
        // Sixteen minutes after the open, with fresh data then.
        let late = open() + Duration::minutes(16);
        let mut w = tx::scoped(&d.worker, d.t.ids.tenant).await.unwrap();
        let ts = late - Duration::seconds(1);
        md::record_quotes(
            &mut w,
            d.t.ids.connections[1],
            &[MarketQuote {
                symbol: "AAPL".into(),
                bid: dec!(127.98),
                ask: dec!(128.00),
                bid_size: dec!(2),
                ask_size: dec!(3),
                venue_ts: ts,
                received_at: ts,
                feed: "iex".into(),
            }],
        )
        .await
        .unwrap();
        let bars: Vec<MarketBar> = (5..16)
            .map(|i| {
                let start = open() + Duration::minutes(i);
                MarketBar {
                    symbol: "AAPL".into(),
                    start,
                    open: dec!(128.00),
                    high: dec!(128.10),
                    low: dec!(127.90),
                    close: dec!(128.00),
                    volume: dec!(1000),
                    trade_count: Some(10),
                    vwap: Some(dec!(128.00)),
                    received_at: start + Duration::minutes(1),
                    feed: "iex".into(),
                }
            })
            .collect();
        md::record_bars(&mut w, d.t.ids.connections[1], &bars, late)
            .await
            .unwrap();
        w.commit().await.unwrap();
        let out = d
            .start_as(
                d.t.ids.mandate,
                "night-window-001",
                "manual",
                Arc::new(TestCalibration),
                late,
            )
            .await
            .unwrap();
        assert_eq!(d.reason(&out).await, "outside_entry_window");
    }

    /// 249 sessions of daily history cannot measure the gap: the proposal is unpriced.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn too_little_history_for_the_gap_refuses(pool: PgPool) {
        let d = desk_with(pool, 249, day("2026-11-30")).await;
        d.read(&[]).await;
        let out = d.start("night-gap-00001").await;
        assert!(out.decision_id.is_none(), "{out:?}");
        assert_eq!(d.reason(&out).await, "feature_unavailable:gap_stress");
    }
}
