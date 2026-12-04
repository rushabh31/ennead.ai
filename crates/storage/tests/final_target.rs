//! Ennead_8 Target 2 (A §5.2, §5.4): the supervisor's final target on a paper Market run, whose
//! closes come from the DB (`market_tape`), not a fixture file. No fixture reaches 51.10, so the
//! server path is proven here. Handlers run as `desk_api` / `desk_worker`; the owner pool only
//! seeds, plays the venue (order states) and inspects.
//!
//! event-continuation@6 never produces a Market proposal today (it needs `event_surprise`, which
//! has no real source, so it abstains with `feature_unavailable:event_surprise`). The run is
//! therefore a range-breakout@3 Market run (as in `fix_mkt1.rs`) whose pinned episode policy is
//! given @6's final target, resolved the same way (`level(anchor, offset, tick)`).
use chrono::{DateTime, Duration, Utc};
use domain::ids::RunId;
use market::session::TradingSession;
use market::source::{MarketBar, MarketQuote};
use market::Universe;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use std::path::PathBuf;
use std::sync::Arc;
use storage::market_data as md;
use storage::market_runs::{start_market_run, StartMarketRunInput};
use storage::scoring::{Calibration, ScoringSource};
use storage::testkit::{role_pool, seeded, SeededTenant};
use storage::{tx, StorageError};

fn open() -> DateTime<Utc> {
    "2026-12-01T14:30:00Z".parse().unwrap()
}

fn at_bar(bar: i64, secs: i64) -> DateTime<Utc> {
    open() + Duration::minutes(bar) + Duration::seconds(secs)
}

fn now() -> DateTime<Utc> {
    at_bar(30, 0)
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

fn bar(minute: i64, close: Decimal) -> MarketBar {
    let start = open() + Duration::minutes(minute);
    MarketBar {
        symbol: "AAPL".into(),
        start,
        open: close,
        high: close + dec!(0.05),
        low: close - dec!(0.05),
        close,
        volume: dec!(1000),
        trade_count: Some(10),
        vwap: Some(close),
        received_at: start + Duration::minutes(1),
        feed: "iex".into(),
    }
}

fn quote(bid: Decimal, ask: Decimal, ts: DateTime<Utc>) -> MarketQuote {
    MarketQuote {
        symbol: "AAPL".into(),
        bid,
        ask,
        bid_size: dec!(2),
        ask_size: dec!(3),
        venue_ts: ts,
        received_at: ts,
        feed: "iex".into(),
    }
}

async fn desk(owner: PgPool) -> Desk {
    let start = now();
    let t = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let worker = role_pool(&owner, "desk_worker").await;
    let c = t.ids.connections[1];
    let mut w = tx::scoped(&api, t.ids.tenant).await.unwrap();
    md::set_universe(&mut w, c, &Universe::new(["AAPL"]).unwrap(), None)
        .await
        .unwrap();
    w.commit().await.unwrap();
    let mut w = tx::scoped(&worker, t.ids.tenant).await.unwrap();
    md::record_sessions(
        &mut w,
        c,
        &[TradingSession {
            date: "2026-12-01".parse().unwrap(),
            open_at: open(),
            close_at: "2026-12-01T21:00:00Z".parse().unwrap(),
        }],
        start,
    )
    .await
    .unwrap();
    md::record_quotes(
        &mut w,
        c,
        &[quote(
            dec!(189.30),
            dec!(189.37),
            start - Duration::seconds(1),
        )],
    )
    .await
    .unwrap();
    let bars: Vec<MarketBar> = (0..30)
        .map(|i| {
            let px = dec!(189.00) + Decimal::from(i) * dec!(0.01);
            let mut b = bar(i, px);
            if i == 29 {
                (b.close, b.high) = (dec!(189.50), dec!(189.55));
            }
            b
        })
        .collect();
    md::record_bars(&mut w, c, &bars, start).await.unwrap();
    w.commit().await.unwrap();
    sqlx::query(
        "UPDATE desk.broker_connection SET support_status = 'withdrawn' WHERE broker = 'simulator'",
    )
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE desk.mandate_version SET capital_usd = 5000, strategy_version_ids =
           ARRAY['event-continuation@6','range-breakout@3','trend-following@5'],
           policy = jsonb_set(policy, '{allowed_symbols}', '[\"AAPL\",\"MSFT\"]')",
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

impl Desk {
    async fn record(&self, bars: &[MarketBar], q: MarketQuote, at: DateTime<Utc>) {
        let mut w = tx::scoped(&self.worker, self.t.ids.tenant).await.unwrap();
        let c = self.t.ids.connections[1];
        md::record_quotes(&mut w, c, &[q]).await.unwrap();
        if !bars.is_empty() {
            md::record_bars(&mut w, c, bars, at).await.unwrap();
        }
        w.commit().await.unwrap();
    }

    /// An approved entry that the venue acknowledged; returns (run, client order id).
    async fn working_entry(&self) -> (RunId, String) {
        self.working_entry_moved(0).await
    }

    /// [`Self::working_entry`] approved with the stop moved `steps` grid steps from the crew's
    /// (0 = no override), through `accept_with_plan` and the plan options grid.
    async fn working_entry_moved(&self, steps: i64) -> (RunId, String) {
        let out = start_market_run(
            &self.api,
            self.t.ids.tenant,
            StartMarketRunInput {
                mandate_id: self.t.ids.mandate,
                symbol: "AAPL".into(),
                trigger: "manual".into(),
                idempotency_key: "final-target-run".into(),
            },
            &strategies(),
            Arc::new(TestCalibration),
            now(),
            false,
        )
        .await
        .unwrap();
        let approve_at = now() + Duration::seconds(5);
        self.record(
            &[],
            quote(
                dec!(189.30),
                dec!(189.37),
                approve_at - Duration::seconds(1),
            ),
            approve_at,
        )
        .await;
        let id = out.decision_id.expect("a decision");
        let mut t = tx::scoped_read(&self.api, self.t.ids.tenant).await.unwrap();
        let dto = storage::decisions::get_decision(&mut t, id).await.unwrap();
        let plan = if steps == 0 {
            None
        } else {
            let o = storage::plan_options::get(&mut t, id, approve_at)
                .await
                .unwrap();
            let stop = dto.proposal.stop_trigger + Decimal::from(steps) * o.bounds.stop.step;
            let point = o
                .points
                .iter()
                .find(|p| p.terms.stop_trigger == stop)
                .unwrap_or_else(|| panic!("no grid point at {stop}: {:?}", o.bounds));
            assert!(!point.terms.blocking, "{:?}", point.terms.issues);
            Some(storage::plan_options::PlanOverride {
                stop_trigger: stop,
                target2: None,
                terms_digest: point.terms_digest.clone(),
            })
        };
        drop(t);
        storage::admission::accept_with_plan(
            &self.api,
            &storage::decisions::PrincipalCtx {
                tenant: self.t.ids.tenant,
                user: Some(self.t.ids.user),
            },
            storage::admission::ApproveInput {
                decision_id: id,
                proposal_digest: dto.proposal_digest.clone(),
                account_id: dto.proposal.account_id,
                environment: dto.proposal.environment,
                expires_at: dto.expires_at,
                idem_key: "approve-final-target".into(),
            },
            storage::admission::LiveGate {
                operator_enabled: false,
                now: approve_at,
            },
            false,
            plan,
        )
        .await
        .unwrap();
        let client = self.acknowledge("entry").await;
        (out.run_id, client)
    }

    /// The venue acknowledges the newest `kind` order; returns its client order id.
    async fn acknowledge(&self, kind: &str) -> String {
        sqlx::query_scalar(
            "UPDATE desk.order_intent SET state = 'acknowledged',
                    broker_order_id = 'B-' || left(intent_id::text, 8)
              WHERE intent_id = (SELECT intent_id FROM desk.order_intent WHERE kind = $1
                                  ORDER BY created_at DESC LIMIT 1)
             RETURNING client_order_id",
        )
        .bind(kind)
        .fetch_one(&self.owner)
        .await
        .unwrap()
    }

    #[allow(clippy::too_many_arguments)]
    async fn book(
        &self,
        client: &str,
        execution: &str,
        side: execution::Side,
        qty: i64,
        price: Decimal,
        at: DateTime<Utc>,
    ) -> Result<(), StorageError> {
        let fill = brokers::BrokerFill {
            execution_id: execution.into(),
            client_order_id: Some(client.into()),
            side,
            qty,
            price,
            fee: dec!(0.00),
            venue_time: at,
            raw_digest: "sha256:raw".into(),
            symbol: Some("AAPL".into()),
        };
        storage::booking::book_execution(
            &self.worker,
            self.t.ids.tenant,
            self.t.ids.paper_account,
            domain::enums::Environment::Paper,
            &fill,
            None,
        )
        .await
        .map(|_| ())
    }

    async fn policy(&self) -> domain::proposal::ExitPolicy {
        let v: serde_json::Value =
            sqlx::query_scalar("SELECT exit_policy FROM desk.position_episode")
                .fetch_one(&self.owner)
                .await
                .unwrap();
        serde_json::from_value(v).unwrap()
    }

    /// (quantity, rule) of each exit order, oldest first.
    async fn exits(&self) -> Vec<(i64, String)> {
        sqlx::query_as(
            "SELECT i.quantity, t.payload->>'rule' FROM desk.order_intent i
               JOIN desk.trace_event t ON t.event_type = 'exit.triggered'
                AND t.payload->>'intent_id' = i.intent_id::text
              WHERE i.kind = 'exit' ORDER BY i.created_at",
        )
        .fetch_all(&self.owner)
        .await
        .unwrap()
    }

    async fn supervise_at(&self, run: RunId, closed: u32, at: DateTime<Utc>) {
        storage::positions::supervise_at(&self.worker, self.t.ids.tenant, run, Some(closed), at)
            .await
            .unwrap();
    }

    async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(&self.owner)
            .await
            .unwrap()
    }

    /// The bar `minute` closes at `close` (stored a few seconds after it ends), with a fresh
    /// quote at the same price.
    async fn close_at(&self, minute: i64, close: Decimal) {
        let at = at_bar(minute + 1, 2);
        self.record(
            &[bar(minute, close)],
            quote(close, close + dec!(0.07), at),
            at,
        )
        .await;
    }
}

mod trading_final_target {
    use super::*;

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn target_2_sells_the_rest_only_after_the_scale_out_fills_and_books_once(pool: PgPool) {
        let d = desk(pool).await;
        let (run, entry) = d.working_entry().await;
        d.book(
            &entry,
            "E1",
            execution::Side::Buy,
            10,
            dec!(189.30),
            at_bar(31, 10),
        )
        .await
        .unwrap();
        storage::positions::supervise_wall(
            &d.worker,
            d.t.ids.tenant,
            run,
            None,
            chrono::Utc::now(),
        )
        .await
        .unwrap();
        // event-continuation@6's final target, resolved at this run's anchor like its other levels
        // (+213.87 bp of the 189.30 anchor, rounded to the 0.01 tick).
        let t2 = dec!(193.35); // 189.30 * (1 + 213.87 / 10000) = 193.3486 -> 193.35
        sqlx::query(
            "UPDATE desk.position_episode SET exit_policy = jsonb_set(exit_policy, '{final_target}',
                    jsonb_build_object('trigger_close_gte', $1::text))",
        )
        .bind(t2.to_string())
        .execute(&d.owner)
        .await
        .unwrap();
        let p = d.policy().await;
        let (t1, scale) = (p.scale_out.trigger_close_gte, p.scale_out.quantity);
        assert!(t1 < t2 && scale < 10, "{p:?}");
        let rest = 10 - scale;

        // Minute 32 closes at T1: the scale-out is submitted.
        d.close_at(32, t1).await;
        d.supervise_at(run, 32, at_bar(33, 5)).await;
        assert_eq!(d.exits().await, vec![(scale, "scale_out".to_string())]);
        let scale_client = d.acknowledge("exit").await;

        // Minute 33 closes above T2 while the scale-out is still working: nothing is sold.
        d.close_at(33, t2 + dec!(0.05)).await;
        d.supervise_at(run, 33, at_bar(34, 5)).await;
        assert_eq!(d.exits().await.len(), 1, "T2 waits for the scale-out fill");

        // The scale-out fills.
        d.book(
            &scale_client,
            "X1",
            execution::Side::Sell,
            scale,
            t1,
            at_bar(34, 20),
        )
        .await
        .unwrap();

        // Minute 34 closes at T2: Target 2 sells exactly the remainder.
        d.close_at(34, t2).await;
        d.supervise_at(run, 34, at_bar(35, 5)).await;
        assert_eq!(
            d.exits().await,
            vec![
                (scale, "scale_out".to_string()),
                (rest, "final_target".to_string())
            ]
        );
        // The monitor row: role 7, kind Decision, the exit.final_target template.
        let display: (i32, String, String, String) = sqlx::query_as(
            "SELECT display_role::int, display_kind, display_title, display_detail
               FROM desk.trace_event
              WHERE event_type = 'exit.triggered' AND payload->>'rule' = 'final_target'",
        )
        .fetch_one(&d.owner)
        .await
        .unwrap();
        assert_eq!(
            display,
            (
                7,
                "Decision".to_string(),
                "Target 2 reached".to_string(),
                format!(
                    "The close of ${t2} reached ${t2}. Selling the last {rest} shares at market."
                )
            )
        );
        let t2_client = d.acknowledge("exit").await;
        d.book(
            &t2_client,
            "X2",
            execution::Side::Sell,
            rest,
            t2,
            at_bar(35, 20),
        )
        .await
        .unwrap();
        // A re-delivery of the same execution is a duplicate: booked once.
        d.book(
            &t2_client,
            "X2",
            execution::Side::Sell,
            rest,
            t2,
            at_bar(35, 20),
        )
        .await
        .unwrap();
        assert_eq!(
            d.count("SELECT count(*) FROM desk.execution WHERE broker_execution_id = 'X2'")
                .await,
            1
        );
        assert_eq!(
            d.count(
                "SELECT count(*) FROM desk.journal_transaction
                  WHERE kind = 'exit_fill' AND source_key LIKE '%X2%'"
            )
            .await,
            1
        );
        // #4: a market exit is modelled at its rule's trigger price, so its slippage is measured.
        let quality: Vec<(String, String, Decimal, Decimal)> = sqlx::query_as(
            "SELECT broker_execution_id, order_type, modelled_usd, slippage_bp
               FROM desk.fill_quality WHERE kind = 'exit' ORDER BY venue_time",
        )
        .fetch_all(&d.owner)
        .await
        .unwrap();
        assert_eq!(
            quality,
            vec![
                ("X1".to_string(), "market".to_string(), t1, Decimal::ZERO),
                ("X2".to_string(), "market".to_string(), t2, Decimal::ZERO),
            ]
        );
        // The episode closes and the receipt is final.
        assert_eq!(
            d.count("SELECT count(*) FROM desk.position_episode WHERE state = 'closed' AND held_qty = 0")
                .await,
            1
        );
        let receipt: serde_json::Value = sqlx::query_scalar(
            "SELECT body FROM desk.receipt_revision ORDER BY revision DESC LIMIT 1",
        )
        .fetch_one(&d.owner)
        .await
        .unwrap();
        assert_eq!(receipt["open_quantity"], 0, "{receipt}");
        assert_eq!(receipt["unique_executions"], 3, "{receipt}");
        // Nothing more is sold once flat.
        d.close_at(35, t2 + dec!(0.10)).await;
        d.supervise_at(run, 35, at_bar(36, 5)).await;
        assert_eq!(d.exits().await.len(), 2);
    }

    async fn amended_stop(d: &Desk) -> Decimal {
        sqlx::query_scalar("SELECT stop_trigger FROM desk.decision_amendment")
            .fetch_one(&d.owner)
            .await
            .unwrap()
    }

    async fn venue_stop(d: &Desk) -> Option<Decimal> {
        sqlx::query_scalar(
            "SELECT stop_usd FROM desk.order_intent WHERE kind = 'protective'
              ORDER BY created_at DESC LIMIT 1",
        )
        .fetch_optional(&d.owner)
        .await
        .unwrap()
    }

    /// A first fill at or below the person's (raised) amended stop is exited at once: it is never
    /// given the looser stop resolved from the fills, so the loss stays within what T1 checked.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_first_fill_under_the_amended_stop_exits_at_once(pool: PgPool) {
        let d = desk(pool).await;
        let (run, entry) = d.working_entry_moved(2).await;
        let stop = amended_stop(&d).await;
        let fill = stop - dec!(0.05);
        d.book(&entry, "E1", execution::Side::Buy, 10, fill, at_bar(31, 10))
            .await
            .unwrap();
        // The pinned stop is never looser than the amended one.
        assert!(d.policy().await.protective_stop.trigger >= stop);
        d.close_at(31, fill).await;
        d.supervise_at(run, 31, at_bar(32, 5)).await;
        assert_eq!(d.exits().await, vec![(10, "stop_breached".to_string())]);
        if let Some(v) = venue_stop(&d).await {
            assert!(v >= stop, "venue stop {v} looser than the amended {stop}");
        }
    }

    /// A lowered amended stop is the venue stop (the fills resolve a looser one), so the decision's
    /// effective terms and the venue agree.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_lowered_amended_stop_is_the_venue_stop(pool: PgPool) {
        let d = desk(pool).await;
        let (run, entry) = d.working_entry_moved(-1).await;
        let stop = amended_stop(&d).await;
        // A fill well under the proposal's anchor resolves a looser stop than the amended one.
        d.book(
            &entry,
            "E1",
            execution::Side::Buy,
            10,
            dec!(189.00),
            at_bar(31, 10),
        )
        .await
        .unwrap();
        assert_eq!(d.policy().await.protective_stop.trigger, stop);
        storage::positions::supervise_wall(
            &d.worker,
            d.t.ids.tenant,
            run,
            None,
            chrono::Utc::now(),
        )
        .await
        .unwrap();
        assert_eq!(venue_stop(&d).await, Some(stop));
        let mut t = tx::scoped_read(&d.api, d.t.ids.tenant).await.unwrap();
        let id: uuid::Uuid = sqlx::query_scalar("SELECT decision_id FROM desk.decision_amendment")
            .fetch_one(&d.owner)
            .await
            .unwrap();
        let dto = storage::decisions::get_decision(&mut t, domain::ids::DecisionId::from_uuid(id))
            .await
            .unwrap();
        assert_eq!(dto.effective.unwrap().stop_trigger, stop);
        assert!(d.exits().await.is_empty());
    }

    /// Review item 8: on a Market run the person's Target 2 is kept only while it still fits the
    /// resolved exits (`strategy::check_final_target`); otherwise the resolved Target 2 stays and
    /// the reason is traced. (No Market strategy can propose a Target 2 today, so the setup gives
    /// range-breakout@3 a relative final target and the decision an amendment.) Returns the pinned
    /// Target 2 and the count of `final_target_kept` trace events.
    async fn amended_t2_case(pool: PgPool, amended: Decimal) -> (Decimal, i64) {
        let d = desk(pool).await;
        let (run, entry) = d.working_entry().await;
        let (decision, stop): (uuid::Uuid, Decimal) = sqlx::query_as(
            "SELECT decision_id, (proposal->>'stop_trigger')::numeric FROM desk.decision
              WHERE run_id = $1",
        )
        .bind(run.as_uuid())
        .fetch_one(&d.owner)
        .await
        .unwrap();
        sqlx::raw_sql(&format!(
            "UPDATE desk.strategy_version
                SET manifest = jsonb_set(manifest, '{{relative_exit,final_target}}',
                                         '{{\"trigger_offset_bp\": \"300.00\"}}')
              WHERE strategy_version_id = 'range-breakout@3';
             INSERT INTO desk.decision_amendment (tenant_id, decision_id, crew_stop,
               stop_trigger, crew_target2, target2, stress_exit_price, planned_loss,
               stress_loss, terms_digest, actor_user_id, created_at)
             VALUES ('{}', '{decision}', {stop}, {stop}, 195.00, {amended}, {stop} - 1,
               20.00, 30.00, 'sha256:test', '{}', now());",
            d.t.ids.tenant, d.t.ids.user
        ))
        .execute(&d.owner)
        .await
        .unwrap();
        d.book(
            &entry,
            "E1",
            execution::Side::Buy,
            10,
            dec!(189.30),
            at_bar(31, 10),
        )
        .await
        .unwrap();
        let t2 = d
            .policy()
            .await
            .final_target
            .expect("a resolved Target 2")
            .trigger_close_gte;
        let kept: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM desk.trace_event WHERE payload->>'kind' = 'final_target_kept'",
        )
        .fetch_one(&d.owner)
        .await
        .unwrap();
        (t2, kept)
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_amended_target_2_below_the_scale_out_keeps_the_resolved_one(pool: PgPool) {
        // 189.30 x (1 + 300 bp) = 194.979 -> 194.98; the amended 150.00 is under the scale-out.
        assert_eq!(amended_t2_case(pool, dec!(150.00)).await, (dec!(194.98), 1));
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_amended_target_2_that_fits_is_kept(pool: PgPool) {
        assert_eq!(amended_t2_case(pool, dec!(196.00)).await, (dec!(196.00), 0));
    }
}
