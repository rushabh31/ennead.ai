//! Finding edge 7 (owner decision X-1): the paper-only exploration lane. The four lock points that
//! live in storage and the database (DB CHECK, T1 gate EXPLORATION_NOT_PAPER, the API's 403 in
//! `mandates::set_exploration`), the lane's limits, and "never evidence". Handlers run as
//! `desk_api` / `desk_worker`, never the superuser.
use chrono::{DateTime, Duration, Utc};
use domain::enums::{Environment, GateCode};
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
use storage::admission::exploration;
use storage::mandates::{self, ExplorationInput};
use storage::market_data as md;
use storage::market_runs::{start_market_run, would_qualify, MarketRunStart, StartMarketRunInput};
use storage::scoring::StoredOrNone;
use storage::testkit::{role_pool, seeded, SeededTenant};
use storage::{tx, StorageError};

fn now() -> DateTime<Utc> {
    "2026-12-01T15:00:00Z".parse().unwrap()
}

fn strategies() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../strategies")
}

struct Desk {
    owner: PgPool,
    api: PgPool,
    worker: PgPool,
    t: SeededTenant,
}

/// A paper desk on Alpaca paper with AAPL (priced near 39 so a 200.00 entry can still scale
/// out), whose range-breakout@3 signal asks to enter at 15:00
/// and for which no calibration exists (so every pair is NO_MODEL_SUPPORT).
async fn desk(owner: PgPool) -> Desk {
    let t = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let worker = role_pool(&owner, "desk_worker").await;
    let c = t.ids.connections[1];
    let mut w = tx::scoped(&api, t.ids.tenant).await.unwrap();
    md::set_universe(&mut w, c, &Universe::new(["AAPL"]).unwrap(), None)
        .await
        .unwrap();
    w.commit().await.unwrap();
    let open: DateTime<Utc> = "2026-12-01T14:30:00Z".parse().unwrap();
    let mut w = tx::scoped(&worker, t.ids.tenant).await.unwrap();
    md::record_sessions(
        &mut w,
        c,
        &[TradingSession {
            date: "2026-12-01".parse().unwrap(),
            open_at: open,
            close_at: "2026-12-01T21:00:00Z".parse().unwrap(),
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
            bid: dec!(39.33),
            ask: dec!(39.35),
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
            let px = dec!(39.00) + Decimal::from(i) * dec!(0.01);
            let (close, high) = if i == 29 {
                (dec!(39.50), dec!(39.55))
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
    sqlx::query(
        "UPDATE desk.broker_connection SET support_status = 'withdrawn' WHERE broker = 'simulator'",
    )
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE desk.mandate_version SET strategy_version_ids =
           ARRAY['event-continuation@4','range-breakout@3','trend-following@5'],
           policy = jsonb_set(policy, '{allowed_symbols}', '[\"AAPL\"]')",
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
    async fn start(&self, key: &str, trigger: &str) -> Result<MarketRunStart, StorageError> {
        start_market_run(
            &self.api,
            self.t.ids.tenant,
            StartMarketRunInput {
                mandate_id: self.t.ids.mandate,
                symbol: "AAPL".into(),
                trigger: trigger.into(),
                idempotency_key: key.into(),
            },
            &strategies(),
            Arc::new(StoredOrNone),
            now(),
            false,
        )
        .await
    }

    async fn set(
        &self,
        mandate: MandateId,
        enabled: bool,
        confirmation: Option<&str>,
    ) -> Result<mandates::MandateDto, StorageError> {
        let mut t = tx::scoped(&self.api, self.t.ids.tenant).await.unwrap();
        let out = mandates::set_exploration(
            &mut t,
            self.t.ids.tenant,
            self.t.ids.user,
            mandate,
            &ExplorationInput {
                enabled,
                confirmation: confirmation.map(str::to_string),
            },
            now(),
        )
        .await;
        if out.is_ok() {
            t.commit().await.unwrap();
        }
        out
    }

    async fn on(&self) {
        self.set(self.t.ids.mandate, true, Some(exploration::CONFIRMATION))
            .await
            .unwrap();
    }

    async fn text(&self, sql: &str) -> String {
        sqlx::query_scalar::<_, Option<String>>(sql)
            .fetch_one(&self.owner)
            .await
            .unwrap()
            .unwrap_or_default()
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

    async fn approve(
        &self,
        out: &MarketRunStart,
        key: &str,
        environment: Environment,
    ) -> Result<storage::decisions::DispositionDto, StorageError> {
        let decision = out.decision_id.expect("a decision");
        let mut t = tx::scoped_read(&self.api, self.t.ids.tenant).await.unwrap();
        let dto = storage::decisions::get_decision(&mut t, decision)
            .await
            .unwrap();
        drop(t);
        storage::admission::accept_gated(
            &self.api,
            &storage::decisions::PrincipalCtx {
                tenant: self.t.ids.tenant,
                user: Some(self.t.ids.user),
            },
            storage::admission::ApproveInput {
                decision_id: decision,
                proposal_digest: dto.proposal_digest.clone(),
                account_id: dto.proposal.account_id,
                environment,
                expires_at: dto.expires_at,
                idem_key: key.into(),
            },
            false,
            storage::admission::LiveGate {
                operator_enabled: false,
                now: now() + Duration::seconds(2),
            },
        )
        .await
    }
}

mod exploration_lane {
    use super::*;

    /// Lock point 1: the database refuses the flag or the lane on anything live.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_database_refuses_exploration_on_live(pool: PgPool) {
        let d = desk(pool).await;
        let live = d.live_mandate().await;
        let mut t = tx::scoped(&d.api, d.t.ids.tenant).await.unwrap();
        let err = sqlx::query(
            "UPDATE desk.mandate SET exploration = true
              WHERE tenant_id = desk.current_tenant() AND mandate_id = $1",
        )
        .bind(live.as_uuid())
        .execute(&mut *t)
        .await
        .unwrap_err();
        assert!(
            err.to_string().contains("mandate_exploration_paper"),
            "{err}"
        );
        drop(t);
        // A run, and its order intent, can never be both live and in the exploration lane.
        let run = d.start("explore-db-0001", "manual").await.unwrap();
        let mut t = tx::scoped(&d.worker, d.t.ids.tenant).await.unwrap();
        let err = sqlx::query(
            "UPDATE desk.workflow_run SET environment = 'live', account_id = $2,
                    lane = 'exploration'
              WHERE tenant_id = desk.current_tenant() AND run_id = $1",
        )
        .bind(run.run_id.as_uuid())
        .bind(d.t.ids.live_account.as_uuid())
        .execute(&mut *t)
        .await
        .unwrap_err();
        // 0040's lane freeze now refuses the relabel first; the CHECK stays (counted below).
        let err = err.to_string();
        assert!(
            err.contains("workflow_run_exploration_paper") || err.contains("lane is fixed"),
            "{err}"
        );
        drop(t);
        let named: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_constraint WHERE conname IN
               ('mandate_exploration_paper','workflow_run_exploration_paper',
                'order_intent_exploration_paper')",
        )
        .fetch_one(&d.owner)
        .await
        .unwrap();
        assert_eq!(named, 3);
    }

    /// Lock point 3 (the API's storage half): 403 EXPLORATION_NOT_PAPER on a live mandate,
    /// whatever the confirmation; a paper mandate needs the exact typed confirmation.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn turning_it_on_is_paper_only_and_typed(pool: PgPool) {
        let d = desk(pool).await;
        let live = d.live_mandate().await;
        let e = code(
            d.set(live, true, Some(exploration::CONFIRMATION))
                .await
                .unwrap_err(),
        );
        assert_eq!(e.code, ErrorCode::Forbidden);
        assert_eq!(e.http_status(), 403);
        assert_eq!(e.gate, Some(GateCode::ExplorationNotPaper));
        let e = code(
            d.set(d.t.ids.mandate, true, Some("explore paper"))
                .await
                .unwrap_err(),
        );
        assert_eq!(e.code, ErrorCode::Validation);
        let e = code(d.set(d.t.ids.mandate, true, None).await.unwrap_err());
        assert_eq!(e.code, ErrorCode::Validation);
        let dto = d
            .set(d.t.ids.mandate, true, Some(exploration::CONFIRMATION))
            .await
            .unwrap();
        let x = dto.exploration.unwrap();
        assert!(x.enabled);
        assert_eq!((x.entries_used, x.entries_limit), (0, 20));
        assert_eq!(x.notional_cap, "200.00");
        // Off needs no confirmation.
        let dto = d.set(d.t.ids.mandate, false, None).await.unwrap();
        assert!(!dto.exploration.unwrap().enabled);
        assert_eq!(
            d.text("SELECT string_agg(message, '|' ORDER BY activity_id) FROM desk.activity")
                .await
                .matches("Exploration")
                .count(),
            2
        );
    }

    /// Off: no model support means no trade. On: the scan's run trades the eligible pair in the
    /// exploration lane, sized within 200.00, and records no calibration use. A manual start
    /// never explores.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_scan_explores_only_when_the_lane_is_on(pool: PgPool) {
        let d = desk(pool).await;
        let off = d.start("explore-off-0001", "scan").await.unwrap();
        assert_eq!(off.status, "Abstained");
        assert_eq!(off.reason_code.as_deref(), Some("NO_MODEL_SUPPORT"));
        d.on().await;
        let manual = d.start("explore-man-0001", "manual").await.unwrap();
        assert_eq!(manual.reason_code.as_deref(), Some("NO_MODEL_SUPPORT"));
        assert!(would_qualify(
            &d.api,
            d.t.ids.tenant,
            d.t.ids.mandate,
            "AAPL",
            &strategies(),
            now()
        )
        .await
        .unwrap());
        let out = d.start("explore-on-0001", "scan").await.unwrap();
        let decision = out.decision_id.unwrap_or_else(|| panic!("{out:?}"));
        assert_eq!(
            d.text(&format!(
                "SELECT lane FROM desk.workflow_run WHERE run_id = '{}'",
                out.run_id.as_uuid()
            ))
            .await,
            "exploration"
        );
        assert_eq!(
            d.text(&format!(
                "SELECT payload->'snapshot'->>'lane' FROM desk.trace_event
                  WHERE event_type = 'run.created' AND run_id = '{}'",
                out.run_id.as_uuid()
            ))
            .await,
            "exploration"
        );
        // Standard runs keep their snapshot bytes: no lane key.
        assert_eq!(
            d.text(&format!(
                "SELECT (payload->'snapshot' ? 'lane')::text FROM desk.trace_event
                  WHERE event_type = 'run.created' AND run_id = '{}'",
                off.run_id.as_uuid()
            ))
            .await,
            "false"
        );
        let mut t = tx::scoped_read(&d.api, d.t.ids.tenant).await.unwrap();
        let dto = storage::decisions::get_decision(&mut t, decision)
            .await
            .unwrap();
        let run = storage::runs_read::get(&mut t, out.run_id, Environment::Paper)
            .await
            .unwrap();
        let standard = storage::runs_read::get(&mut t, off.run_id, Environment::Paper)
            .await
            .unwrap();
        drop(t);
        assert_eq!(run.lane.as_deref(), Some("exploration"));
        assert_eq!(standard.lane, None);
        let json = serde_json::to_value(&standard).unwrap();
        assert!(json.get("lane").is_none());
        let notional = Decimal::from(dto.proposal.quantity) * dto.proposal.limit_price;
        assert!(notional <= dec!(200.00), "{notional}");
        assert!(dto.proposal.quantity >= 1);
        assert_eq!(
            d.text("SELECT count(*)::text FROM desk.calibration_use")
                .await,
            "0"
        );
    }

    /// Lock point 2: T1 refuses an exploration decision approved as live with
    /// EXPLORATION_NOT_PAPER before the live gate is read; a second entry the same day is refused
    /// with the same gate; the admitted one stamps its order intent with the lane.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn t1_holds_the_lane_to_paper_and_its_limits(pool: PgPool) {
        let d = desk(pool).await;
        d.on().await;
        let out = d.start("explore-t1-0001", "scan").await.unwrap();
        let e = code(
            d.approve(&out, "approve-x-live-01", Environment::Live)
                .await
                .unwrap_err(),
        );
        assert_eq!(e.gate, Some(GateCode::ExplorationNotPaper), "{e:?}");
        d.approve(&out, "approve-x-paper-01", Environment::Paper)
            .await
            .unwrap();
        assert_eq!(
            d.text("SELECT string_agg(DISTINCT lane, ',') FROM desk.order_intent")
                .await,
            "exploration"
        );
        // 0040: the run's lane is fixed; relabelling it 'standard' would make it paper proof.
        let mut w = tx::scoped(&d.worker, d.t.ids.tenant).await.unwrap();
        let relabel = sqlx::query(
            "UPDATE desk.workflow_run SET lane = 'standard' WHERE lane = 'exploration'",
        )
        .execute(&mut *w)
        .await
        .unwrap_err();
        assert!(relabel.to_string().contains("lane is fixed"), "{relabel}");
        drop(w);
        // The first entry is still open: a second exploration run is refused at T1.
        sqlx::query("UPDATE desk.workflow_run SET status = 'Closed' WHERE lane = 'exploration'")
            .execute(&d.owner)
            .await
            .unwrap();
        let second = d.start("explore-t1-0002", "scan").await.unwrap();
        // The scan's own pre-check already declines a second entry the same day.
        assert!(second.decision_id.is_none(), "{second:?}");
        let mut t = tx::scoped_read(&d.api, d.t.ids.tenant).await.unwrap();
        let facts = exploration::facts(&mut t, d.t.ids.mandate, now(), None)
            .await
            .unwrap();
        drop(t);
        assert_eq!((facts.entries_today, facts.entries_total), (1, 1));
        assert!(exploration::refusal(&facts, None).is_some());
    }

    /// T1 refuses when the lane was turned off between the decision and the approval.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn turning_the_lane_off_refuses_a_pending_entry(pool: PgPool) {
        let d = desk(pool).await;
        d.on().await;
        let out = d.start("explore-t1-0003", "scan").await.unwrap();
        d.set(d.t.ids.mandate, false, None).await.unwrap();
        let e = code(
            d.approve(&out, "approve-x-off-001", Environment::Paper)
                .await
                .unwrap_err(),
        );
        assert_eq!(e.gate, Some(GateCode::ExplorationNotPaper));
        assert_eq!(
            d.text("SELECT count(*)::text FROM desk.order_intent").await,
            "0"
        );
    }

    /// The 20th entry turns the lane off; turning it on again is refused.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_twentieth_entry_turns_the_lane_off(pool: PgPool) {
        let d = desk(pool).await;
        d.on().await;
        let out = d.start("explore-t1-0004", "scan").await.unwrap();
        // 19 earlier exploration entries of the account, on earlier days, all closed.
        sqlx::query(
            "WITH src AS (SELECT * FROM desk.workflow_run WHERE run_id = $1),
             ins AS (INSERT INTO desk.workflow_run
             SELECT (jsonb_populate_record(NULL::desk.workflow_run, to_jsonb(src)
                      || jsonb_build_object('run_id', gen_random_uuid(),
                           'display_id', 'R-' || (900 + g),
                           'idempotency_key', 'old-explore-' || g,
                           'trigger', 'old-' || g,
                           'status', 'Closed',
                           'created_at', src.created_at - make_interval(days => g)))).*
               FROM src, generate_series(1, 19) g
             RETURNING run_id)
             INSERT INTO desk.run_clock
             SELECT (jsonb_populate_record(NULL::desk.run_clock,
                       to_jsonb(c) || jsonb_build_object('run_id', ins.run_id))).*
               FROM ins, desk.run_clock c WHERE c.run_id = $1",
        )
        .bind(out.run_id.as_uuid())
        .execute(&d.owner)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO desk.order_intent (tenant_id, account_id, environment, intent_id,
               client_order_id, kind, side, order_type, run_id, mandate_id, decision_digest,
               strategy_digest, instrument_id, quantity, limit_usd, fee_cap_usd, expires_at,
               state, filled_qty, leaves_qty, gateway, created_at)
             SELECT r.tenant_id, r.account_id, r.environment, gen_random_uuid(),
                    'old-' || r.display_id, 'entry', 'buy', 'limit', r.run_id, r.mandate_id,
                    'sha256:x', 'sha256:x', 'AAPL', 1, 39.35, 1, now(), 'filled', 1, 0,
                    'alpaca_paper', r.created_at
               FROM desk.workflow_run r WHERE r.trigger LIKE 'old-%'",
        )
        .execute(&d.owner)
        .await
        .unwrap();
        d.approve(&out, "approve-x-twenty", Environment::Paper)
            .await
            .unwrap();
        let mut t = tx::scoped_read(&d.api, d.t.ids.tenant).await.unwrap();
        let dto = mandates::get(&mut t, d.t.ids.mandate).await.unwrap();
        drop(t);
        let x = dto.exploration.unwrap();
        assert!(!x.enabled);
        assert_eq!(x.entries_used, 20);
        let e = code(
            d.set(d.t.ids.mandate, true, Some(exploration::CONFIRMATION))
                .await
                .unwrap_err(),
        );
        assert_eq!(e.code, ErrorCode::Conflict);
    }

    /// Never evidence: a closed exploration run is not a calibration's paper trade and not a
    /// live-access step-2 trade.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn exploration_runs_are_never_evidence(pool: PgPool) {
        let d = desk(pool).await;
        d.on().await;
        let out = d.start("explore-ev-0001", "scan").await.unwrap();
        // A final, flat, reconciled trade receipt on Alpaca paper, as step 2 counts it.
        let body = serde_json::json!({
            "receipt_kind": "trade", "execution_source": "alpaca_paper",
            "reconciled_at": "2026-12-01T20:00:00Z", "open_quantity": 0,
            "net_contribution": "-0.22", "lane": "exploration"
        });
        sqlx::query("UPDATE desk.workflow_run SET status = 'Closed' WHERE run_id = $1")
            .bind(out.run_id.as_uuid())
            .execute(&d.owner)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO desk.receipt_revision (tenant_id, run_id, revision, trade_id, status,
               body, journal_watermark, usage_watermark)
             VALUES ($1, $2, 99, gen_random_uuid(), 'final', $3, 'w', 'w')",
        )
        .bind(d.t.ids.tenant.as_uuid())
        .bind(out.run_id.as_uuid())
        .bind(&body)
        .execute(&d.owner)
        .await
        .unwrap();
        assert_eq!(
            d.text("SELECT lane FROM desk.receipt_revision WHERE revision = 99")
                .await,
            "exploration"
        );
        // A calibration use on the run (an exploration start records none; this one is forced)
        // still does not make it a paper trade of the calibration.
        let calibration: uuid::Uuid = sqlx::query_scalar(
            "INSERT INTO desk.calibration (tenant_id, digest, label, connection_id, symbol,
               strategy_version_id, manifest_digest, method_version, params, cost_model, seed, feed,
               universe_size, data_from, data_to, selection_from, selection_to, evaluation_from,
               evaluation_to, data_digest, family_size, signals, unfilled, selection_trades,
               sample_size, trade_sessions, ev_net, lower_bound, es95, stdev, stress_ratio,
               model_support, capacity_ok, lambda, reserved_capital, valid_until)
             SELECT $1, 'sha256:' || repeat('e', 64), 'cal-x', $2, 'AAPL', sv.strategy_version_id,
                    sv.content_digest, 'calib@2', '{}'::jsonb, '{}'::jsonb, 42, 'iex', 10,
                    '2026-08-01', '2026-11-28', '2026-08-01', '2026-10-15', '2026-10-16',
                    '2026-11-28', 'sha256:' || repeat('d', 64), 1, 120, 10, 60, 84, 40,
                    12.0, 3.0, 20.0, 5.0, 2.0, true, true, 0.1, 1000, $3
               FROM desk.strategy_version sv WHERE sv.strategy_version_id = 'range-breakout@3'
             RETURNING calibration_id",
        )
        .bind(d.t.ids.tenant.as_uuid())
        .bind(d.t.ids.connections[1].as_uuid())
        .bind(now() + Duration::days(5))
        .fetch_one(&d.owner)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO desk.calibration_use (tenant_id, run_id, calibration_id,
               calibration_digest, symbol, strategy_version_id, environment, used_at)
             VALUES ($1, $2, $3, 'sha256:' || repeat('e', 64), 'AAPL', 'range-breakout@3',
                     'paper', $4)",
        )
        .bind(d.t.ids.tenant.as_uuid())
        .bind(out.run_id.as_uuid())
        .bind(calibration)
        .bind(now())
        .execute(&d.owner)
        .await
        .unwrap();
        // An entry that filled, so the run is a trade by the monitor's reading.
        sqlx::query(
            "WITH i AS (
               INSERT INTO desk.order_intent (tenant_id, account_id, environment, intent_id,
                 client_order_id, kind, side, order_type, run_id, mandate_id, decision_digest,
                 strategy_digest, instrument_id, quantity, limit_usd, fee_cap_usd, expires_at,
                 state, filled_qty, leaves_qty, gateway)
               SELECT r.tenant_id, r.account_id, r.environment, gen_random_uuid(), 'ev-entry',
                      'entry', 'buy', 'limit', r.run_id, r.mandate_id, 'sha256:x', 'sha256:x',
                      'AAPL', 5, 39.35, 1, now(), 'filled', 5, 0, 'alpaca_paper'
                 FROM desk.workflow_run r WHERE r.run_id = $1
               RETURNING *)
             INSERT INTO desk.execution (tenant_id, account_id, environment, broker_execution_id,
               intent_id, side, instrument_id, quantity, price_usd, venue_time, source,
               payload_digest)
             SELECT tenant_id, account_id, environment, 'ev-fill-1', intent_id, 'buy', 'AAPL', 5,
                    39.35, now(), 'alpaca_paper', 'sha256:x' FROM i",
        )
        .bind(out.run_id.as_uuid())
        .execute(&d.owner)
        .await
        .unwrap();
        let mut t = tx::scoped_read(&d.api, d.t.ids.tenant).await.unwrap();
        let proof = storage::live_access::paper_proof(&mut t).await.unwrap();
        let record = storage::calibration_monitor::paper_record(&mut t, calibration)
            .await
            .unwrap();
        drop(t);
        assert_eq!(proof.closed_trades, 0);
        assert!(record.is_empty());
        // The same run in the standard lane would count (the filter is the lane, nothing else).
        sqlx::query("ALTER TABLE desk.workflow_run DISABLE TRIGGER ALL")
            .execute(&d.owner)
            .await
            .unwrap();
        sqlx::query("UPDATE desk.workflow_run SET lane = 'standard' WHERE run_id = $1")
            .bind(out.run_id.as_uuid())
            .execute(&d.owner)
            .await
            .unwrap();
        let mut t = tx::scoped_read(&d.api, d.t.ids.tenant).await.unwrap();
        let proof = storage::live_access::paper_proof(&mut t).await.unwrap();
        let record = storage::calibration_monitor::paper_record(&mut t, calibration)
            .await
            .unwrap();
        drop(t);
        let row = d
            .text(&format!(
                "SELECT w.lane || w.status || coalesce(w.run_source, '-') FROM desk.workflow_run w
                  WHERE w.run_id = '{}'",
                out.run_id.as_uuid()
            ))
            .await;
        assert_eq!(proof.closed_trades, 1, "{row}");
        assert_eq!(record.len(), 1);
    }

    /// The receipt of an exploration run says so; a standard run's receipt has no `lane` key.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn only_an_exploration_receipt_names_the_lane(pool: PgPool) {
        let d = desk(pool).await;
        let standard = d.start("explore-rc-0001", "scan").await.unwrap();
        d.on().await;
        let out = d.start("explore-rc-0002", "scan").await.unwrap();
        sqlx::query(
            "UPDATE desk.workflow_run SET status = 'Declined', reason = 'test' WHERE run_id = $1",
        )
        .bind(out.run_id.as_uuid())
        .execute(&d.owner)
        .await
        .unwrap();
        let mut t = tx::scoped(&d.worker, d.t.ids.tenant).await.unwrap();
        storage::settlement::settle_receipt(&mut t, d.t.ids.tenant, out.run_id)
            .await
            .unwrap();
        t.commit().await.unwrap();
        let lane = |run: domain::ids::RunId| {
            format!(
                "SELECT coalesce(body->>'lane', '-') || '/' || lane FROM desk.receipt_revision
                  WHERE run_id = '{}' ORDER BY revision DESC LIMIT 1",
                run.as_uuid()
            )
        };
        assert_eq!(d.text(&lane(out.run_id)).await, "exploration/exploration");
        assert_eq!(d.text(&lane(standard.run_id)).await, "-/standard");
    }
}
