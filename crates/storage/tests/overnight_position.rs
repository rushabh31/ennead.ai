//! Overnight-paper slice N-F (design sections 5, 6, 8, 9): the supervisor and the reconciler of a
//! position held across sessions on a paper account. Data is written straight into the tables as
//! the owner; handlers run as `desk_api` / `desk_worker`, never the owner.
//!
//! Not verified: no overnight position has ever been held by this desk on any venue. How Alpaca
//! paper treats a resting `gtc` stop over a gap, how long it lives, and the corporate-actions path
//! were never exercised against the real service.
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
use storage::reconcile::{SharedVenueReading, StopRead, VenueChecks};
use storage::scoring::{Calibration, ScoringSource};
use storage::testkit::{role_pool, seeded, SeededTenant};
use storage::tx;

/// The entry session's open (2026-12-01, a Tuesday).
fn open() -> DateTime<Utc> {
    "2026-12-01T14:30:00Z".parse().unwrap()
}

/// The open of the session `days` after the entry session (all weekdays here).
fn open_on(days: i64) -> DateTime<Utc> {
    open() + Duration::days(days)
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
    worker: PgPool,
    t: SeededTenant,
}

/// The `fix_mkt1.rs` desk (Alpaca paper connection, AAPL, range-breakout@3) with three stored
/// sessions: the entry session and the two after it.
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
    let mut w = tx::scoped(&worker, t.ids.tenant).await.unwrap();
    let sessions: Vec<TradingSession> = (0..3)
        .map(|d| TradingSession {
            date: open_on(d).date_naive(),
            open_at: open_on(d),
            close_at: open_on(d) + Duration::minutes(390),
        })
        .collect();
    md::record_sessions(&mut w, c, &sessions, now())
        .await
        .unwrap();
    md::record_quotes(
        &mut w,
        c,
        &[quote(
            dec!(189.30),
            dec!(189.37),
            now() - Duration::seconds(1),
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
    md::record_bars(&mut w, c, &bars, now()).await.unwrap();
    w.commit().await.unwrap();
    sqlx::query(
        "UPDATE desk.broker_connection SET support_status = 'withdrawn' WHERE broker = 'simulator'",
    )
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE desk.mandate_version SET capital_usd = 5000, strategy_version_ids =
           ARRAY['event-continuation@4','range-breakout@3','trend-following@5'],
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

impl Desk {
    async fn exec(&self, sql: &str) {
        sqlx::raw_sql(sql).execute(&self.owner).await.unwrap();
    }

    async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(&self.owner)
            .await
            .unwrap()
    }

    /// An approved entry the venue acknowledged and filled 10 @ 189.30 at minute 31. With
    /// `overnight` the run is flagged `hold_overnight` and its entry session (row 0) is recorded;
    /// either way the pinned episode policy carries a two-session time stop.
    async fn held(&self, key: &str, overnight: bool) -> RunId {
        let out = start_market_run(
            &self.api,
            self.t.ids.tenant,
            StartMarketRunInput {
                mandate_id: self.t.ids.mandate,
                symbol: "AAPL".into(),
                trigger: "manual".into(),
                idempotency_key: key.into(),
            },
            &strategies(),
            Arc::new(TestCalibration),
            now(),
            false,
        )
        .await
        .unwrap();
        let approve_at = now() + Duration::seconds(5);
        let mut w = tx::scoped(&self.worker, self.t.ids.tenant).await.unwrap();
        md::record_quotes(
            &mut w,
            self.t.ids.connections[1],
            &[quote(
                dec!(189.30),
                dec!(189.37),
                approve_at - Duration::seconds(1),
            )],
        )
        .await
        .unwrap();
        w.commit().await.unwrap();
        let id = out.decision_id.expect("a decision");
        let mut t = tx::scoped_read(&self.api, self.t.ids.tenant).await.unwrap();
        let dto = storage::decisions::get_decision(&mut t, id).await.unwrap();
        drop(t);
        storage::admission::accept_gated(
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
                idem_key: format!("approve-{key}"),
            },
            false,
            storage::admission::LiveGate {
                operator_enabled: false,
                now: approve_at,
            },
        )
        .await
        .unwrap();
        let run = out.run_id;
        if overnight {
            // Row 0 of `run_session` is written by the first roll, at the next open.
            self.exec(&format!(
                "UPDATE desk.workflow_run SET hold_overnight = true WHERE run_id = '{run}'"
            ))
            .await;
        }
        let client: String = sqlx::query_scalar(
            "UPDATE desk.order_intent SET state = 'acknowledged', broker_order_id = 'B-1'
              WHERE kind = 'entry' AND run_id = $1 RETURNING client_order_id",
        )
        .bind(run.as_uuid())
        .fetch_one(&self.owner)
        .await
        .unwrap();
        self.fill(
            &client,
            "E1",
            execution::Side::Buy,
            dec!(189.30),
            at_bar(31, 10),
        )
        .await;
        self.exec(&format!(
            "UPDATE desk.position_episode
                SET exit_policy = jsonb_set(exit_policy, '{{time_stop_session}}', '2')
              WHERE run_id = '{run}'"
        ))
        .await;
        run
    }

    async fn fill(
        &self,
        client: &str,
        execution: &str,
        side: execution::Side,
        price: Decimal,
        at: DateTime<Utc>,
    ) {
        let fill = brokers::BrokerFill {
            execution_id: execution.into(),
            client_order_id: Some(client.into()),
            side,
            qty: 10,
            price,
            fee: dec!(0.00),
            venue_time: at,
            raw_digest: "sha256:raw".into(),
            symbol: Some("AAPL".into()),
        };
        // A repeated fill is a no-op or a refusal; either way it is never booked twice.
        let _ = storage::booking::book_execution(
            &self.worker,
            self.t.ids.tenant,
            self.t.ids.paper_account,
            domain::enums::Environment::Paper,
            &fill,
            None,
        )
        .await;
    }

    /// Places the protective stop and has the venue work it; returns its client order id.
    async fn working_stop(&self, run: RunId) -> String {
        storage::positions::supervise_wall(&self.worker, self.t.ids.tenant, run, None, now())
            .await
            .unwrap();
        let client: String = sqlx::query_scalar(
            "UPDATE desk.order_intent SET state = 'acknowledged', broker_order_id = 'B-STOP'
              WHERE kind = 'protective' AND run_id = $1 RETURNING client_order_id",
        )
        .bind(run.as_uuid())
        .fetch_one(&self.owner)
        .await
        .unwrap();
        self.exec("UPDATE desk.outbox SET published_at = now()")
            .await;
        client
    }

    /// The run rolls into the session `days` after entry (N-D's roll, written here as rows).
    async fn roll(&self, run: RunId, days: i64) {
        self.exec(&format!(
            "INSERT INTO desk.run_session (tenant_id, run_id, environment, session_no,
               session_date, session_start, last_bar)
             VALUES ('{0}', '{run}', 'paper', 0, '2026-12-01', '{3}', 389)
             ON CONFLICT DO NOTHING;
             INSERT INTO desk.run_session (tenant_id, run_id, environment, session_no,
               session_date, session_start, last_bar)
             VALUES ('{0}', '{run}', 'paper', {days}, '{1}', '{2}', 389);
             UPDATE desk.run_clock SET session_start = '{2}', bar = 0, last_bar = 389
              WHERE run_id = '{run}';",
            self.t.ids.tenant,
            open_on(days).date_naive(),
            open_on(days).to_rfc3339(),
            open().to_rfc3339(),
        ))
        .await;
    }

    async fn supervise_at(&self, run: RunId, closed: u32, at: DateTime<Utc>) {
        storage::positions::supervise_at(&self.worker, self.t.ids.tenant, run, Some(closed), at)
            .await
            .unwrap();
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

    async fn after_close_breaks(&self, run: RunId) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT status FROM desk.reconciliation_break
              WHERE kind = 'position_mismatch' AND details->>'ref' = $1 ORDER BY created_at",
        )
        .bind(format!("market_close:{run}"))
        .fetch_all(&self.owner)
        .await
        .unwrap()
    }
}

mod trading_overnight_position {
    use super::*;

    /// Design 5 / 9: no flatten at the last full bar for an overnight run. After the close the
    /// position rests on its working stop: no exit, no V-13 break. A stop that stops working
    /// opens the break (and is re-placed); cover again resolves it.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_overnight_position_is_carried_past_the_close_on_its_stop(pool: PgPool) {
        let d = desk(pool).await;
        let run = d.held("on-carry", true).await;
        d.working_stop(run).await;
        d.supervise_at(run, 387, at_bar(388, 5)).await;
        d.supervise_at(run, 388, at_bar(389, 5)).await;
        assert!(d.exits().await.is_empty(), "no flatten before the close");
        d.supervise_at(run, 389, at_bar(390, 5)).await;
        d.supervise_at(run, 389, at_bar(600, 5)).await;
        assert!(d.exits().await.is_empty(), "no order outside the session");
        assert!(d.after_close_breaks(run).await.is_empty());
        // The venue drops the stop overnight: the break opens and a new stop is placed.
        d.exec("UPDATE desk.order_intent SET state = 'canceled', leaves_qty = 0 WHERE kind = 'protective'")
            .await;
        d.supervise_at(run, 389, at_bar(610, 5)).await;
        assert_eq!(d.after_close_breaks(run).await, vec!["open".to_string()]);
        assert_eq!(
            d.count("SELECT count(*) FROM desk.order_intent WHERE kind = 'protective' AND state = 'ready'")
                .await,
            1,
            "a fresh stop is queued"
        );
        d.exec("UPDATE desk.order_intent SET state = 'acknowledged' WHERE kind = 'protective' AND state = 'ready'")
            .await;
        d.supervise_at(run, 389, at_bar(620, 5)).await;
        assert_eq!(
            d.after_close_breaks(run).await,
            vec!["resolved".to_string()]
        );
        assert!(d.exits().await.is_empty());
    }

    /// The same position without the run's `hold_overnight` flag is intraday: it is flattened
    /// from the last full bar, whatever the pinned policy says (fail closed).
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_intraday_position_is_still_flattened_before_the_close(pool: PgPool) {
        let d = desk(pool).await;
        let run = d.held("on-intraday", false).await;
        d.working_stop(run).await;
        d.exec("UPDATE desk.position_episode SET exit_policy = jsonb_set(exit_policy, '{time_stop_bar}', '389')")
            .await;
        d.supervise_at(run, 387, at_bar(388, 5)).await;
        assert_eq!(d.exits().await, vec![(10, "session_close".to_string())]);
    }

    /// Design 5 / 6: the time stop counts recorded sessions (entry session 0) and is sent in the
    /// session once two are held; the minute time stop of the entry session never fires. The
    /// resting `gtc` stop is not expired a day later: its intent expiry covers the whole hold.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_session_time_stop_sells_after_two_sessions_and_the_stop_outlives_a_day(
        pool: PgPool,
    ) {
        let d = desk(pool).await;
        let run = d.held("overnight-time", true).await;
        d.working_stop(run).await;
        // time_stop_session 2: the intent expiry is 2 * 2 + 8 = 12 days after it was written.
        assert_eq!(
            d.count(
                "SELECT count(*) FROM desk.order_intent WHERE kind = 'protective'
                   AND time_in_force = 'gtc' AND hold_overnight
                   AND expires_at >= created_at + interval '12 days'"
            )
            .await,
            1
        );
        // The pinned minute time stop (bar 42) passes on day 0: nothing.
        d.supervise_at(run, 50, at_bar(51, 5)).await;
        assert!(d.exits().await.is_empty());
        // Day 1, one session held: nothing, and the stop written a day earlier still works.
        d.roll(run, 1).await;
        d.exec("UPDATE desk.order_intent SET created_at = created_at - interval '30 hours' WHERE kind = 'protective'")
            .await;
        d.supervise_at(run, 1, open_on(1) + Duration::minutes(2))
            .await;
        assert!(d.exits().await.is_empty());
        assert_eq!(
            d.count("SELECT count(*) FROM desk.order_intent WHERE kind = 'protective'")
                .await,
            1
        );
        assert_eq!(
            d.count("SELECT count(*) FROM desk.order_intent WHERE kind = 'protective' AND state = 'acknowledged'")
                .await,
            1,
            "a working stop older than 24 hours is not expired"
        );
        // Day 2, two sessions held: the time stop sells in the first minutes.
        d.roll(run, 2).await;
        d.supervise_at(run, 1, open_on(2) + Duration::minutes(2))
            .await;
        assert_eq!(d.exits().await, vec![(10, "time_stop".to_string())]);
    }

    /// Design 8 / ON-1: an ex-date on the next session sells the position from the last full bar
    /// of today, rule `corporate_action`; earlier in the session nothing happens.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_ex_date_on_the_next_session_sells_from_the_last_full_bar(pool: PgPool) {
        let d = desk(pool).await;
        let run = d.held("overnight-ca", true).await;
        d.working_stop(run).await;
        d.exec(&format!(
            "INSERT INTO desk.corporate_action (tenant_id, connection_id, symbol, kind, ex_date, read_at)
             VALUES ('{}', '{}', 'AAPL', 'cash_dividend', '2026-12-02', now())",
            d.t.ids.tenant, d.t.ids.connections[1]
        ))
        .await;
        d.supervise_at(run, 300, at_bar(301, 5)).await;
        assert!(d.exits().await.is_empty());
        d.supervise_at(run, 387, at_bar(388, 5)).await;
        assert_eq!(d.exits().await, vec![(10, "corporate_action".to_string())]);
    }

    /// Design 9: a stop the venue filled while the worker was down is booked once, however often
    /// the restarted worker's sweep reports it.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_stop_filled_while_the_worker_was_down_is_booked_once(pool: PgPool) {
        let d = desk(pool).await;
        let run = d.held("overnight-gap", true).await;
        let stop = d.working_stop(run).await;
        let gap = open_on(1) + Duration::seconds(1);
        d.fill(&stop, "S1", execution::Side::Sell, dec!(180.00), gap)
            .await;
        d.fill(&stop, "S1", execution::Side::Sell, dec!(180.00), gap)
            .await;
        assert_eq!(
            d.count("SELECT count(*) FROM desk.execution WHERE side = 'sell'")
                .await,
            1
        );
        assert_eq!(
            d.count("SELECT held_qty FROM desk.position_episode").await,
            0
        );
    }

    /// Design 6: the reconciler checks the stop of a paper overnight position at any hour. A
    /// stop the venue no longer lists and a point read finds gone, on two readings in a row,
    /// opens the critical `unprotected_position` break (entries blocked) and is written off, so
    /// the supervisor re-places it. An intraday paper position is not checked (unchanged).
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_missing_stop_at_the_open_is_replaced_and_opens_a_break(pool: PgPool) {
        let d = desk(pool).await;
        let run = d.held("on-missing", true).await;
        let stop = d.working_stop(run).await;
        let (tenant, account) = (d.t.ids.tenant, d.t.ids.paper_account);
        assert_eq!(
            storage::reconcile::missing_stops(&d.worker, tenant, account, &[])
                .await
                .unwrap(),
            vec![stop.clone()]
        );
        let reading = SharedVenueReading {
            cash: dec!(100000.00),
            positions: vec![("AAPL".into(), 10)],
            open_orders: Vec::new(),
        };
        let checks = VenueChecks {
            listing_complete: true,
            stops: [(stop.clone(), StopRead::Gone)].into_iter().collect(),
        };
        let none = std::collections::BTreeMap::new();
        let compare = || {
            storage::reconcile::compare_shared_venue_checked(
                &d.worker,
                tenant,
                account,
                &reading,
                &[],
                &none,
                &checks,
            )
        };
        let unprotected = || {
            d.count(
                "SELECT count(*) FROM desk.reconciliation_break
                  WHERE kind = 'unprotected_position' AND status = 'open' AND environment = 'paper'",
            )
        };
        compare().await.unwrap();
        assert_eq!(unprotected().await, 0, "one reading proves nothing");
        compare().await.unwrap();
        assert_eq!(unprotected().await, 1);
        assert_eq!(
            d.count("SELECT count(*) FROM desk.order_intent WHERE kind = 'protective' AND native_status = 'lost_at_venue'")
                .await,
            1
        );
        // At the next open the supervisor places a fresh stop for the full held quantity.
        d.roll(run, 1).await;
        d.supervise_at(run, 0, open_on(1) + Duration::seconds(65))
            .await;
        assert_eq!(
            d.count("SELECT count(*) FROM desk.order_intent WHERE kind = 'protective' AND state = 'ready' AND quantity = 10")
                .await,
            1
        );
        // Covered again at the venue: the break resolves.
        let fresh: String = sqlx::query_scalar(
            "UPDATE desk.order_intent SET state = 'acknowledged' WHERE kind = 'protective'
               AND state = 'ready' RETURNING client_order_id",
        )
        .fetch_one(&d.owner)
        .await
        .unwrap();
        let covered = SharedVenueReading {
            open_orders: vec![fresh],
            ..reading.clone()
        };
        storage::reconcile::compare_shared_venue_checked(
            &d.worker,
            tenant,
            account,
            &covered,
            &[],
            &Default::default(),
            &VenueChecks::default(),
        )
        .await
        .unwrap();
        assert_eq!(unprotected().await, 0);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_intraday_paper_stop_is_not_checked_by_the_reconciler(pool: PgPool) {
        let d = desk(pool).await;
        let run = d.held("on-intra-rec", false).await;
        d.working_stop(run).await;
        assert!(storage::reconcile::missing_stops(
            &d.worker,
            d.t.ids.tenant,
            d.t.ids.paper_account,
            &[]
        )
        .await
        .unwrap()
        .is_empty());
    }
}
