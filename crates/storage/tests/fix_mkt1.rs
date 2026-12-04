//! FIX-MKT1: Market positions (R3-1, R3-2, R3-4, R3-8, R3-11, R2-11, R2-12 positions side).
//! Data is written straight into the 0013 tables as the worker role; handlers run as
//! `desk_api` / `desk_worker`, never the owner.
use chrono::{DateTime, Duration, Utc};
use domain::error::ErrorCode;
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

/// The wall clock at session minute `bar` (+ `secs`).
fn at_bar(bar: i64, secs: i64) -> DateTime<Utc> {
    open() + Duration::minutes(bar) + Duration::seconds(secs)
}

/// Bar 30, as in `market_run_start.rs`.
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

/// The `market_run_start.rs` desk with its data as of `start` (quote one second old, the thirty
/// bars before it).
async fn desk(owner: PgPool, start: DateTime<Utc>) -> Desk {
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
    let ts = start - Duration::seconds(1);
    md::record_quotes(&mut w, c, &[quote(dec!(189.30), dec!(189.37), ts)])
        .await
        .unwrap();
    let first = (start - open()).num_minutes() - 30;
    // As in `market_run_start.rs` (FIX-MKT2, R3-5): the last minute breaks out above the previous
    // highs, so range-breakout@3's own signal asks to enter.
    let bars: Vec<MarketBar> = (0..30)
        .map(|i| {
            let px = dec!(189.00) + Decimal::from(i) * dec!(0.01);
            let mut b = bar(first + i, px);
            if i == 29 {
                (b.close, b.high) = (dec!(189.50), dec!(189.55));
            }
            b
        })
        .collect();
    md::record_bars(&mut w, c, &bars, start).await.unwrap();
    let item = |id: &str, mins: i64, headline: &str| market::news::NewsItem {
        venue_id: id.into(),
        published_at: start - Duration::minutes(mins),
        updated_at: start - Duration::minutes(mins),
        received_at: start - Duration::minutes(mins - 1),
        headline: headline.into(),
        source: "benzinga".into(),
        url: None,
        symbols: vec!["AAPL".into()],
        verification: market::news::Verification::VendorReported,
    };
    md::record_news(
        &mut w,
        c,
        &[
            item("1", 40, "Apple beats estimates"),
            item("2", 38, "Apple Beats Estimates"),
        ],
    )
    .await
    .unwrap();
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

fn code(e: StorageError) -> ErrorCode {
    domain::error::ApiError::from(e).code
}

impl Desk {
    async fn start(
        &self,
        key: &str,
        at: DateTime<Utc>,
    ) -> Result<storage::market_runs::MarketRunStart, StorageError> {
        start_market_run(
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
            at,
            false,
        )
        .await
    }

    async fn record_quote(&self, q: MarketQuote) {
        let mut w = tx::scoped(&self.worker, self.t.ids.tenant).await.unwrap();
        md::record_quotes(&mut w, self.t.ids.connections[1], &[q])
            .await
            .unwrap();
        w.commit().await.unwrap();
    }

    /// Starts a run at [`now`] and approves it at `approve_at`.
    async fn approved(
        &self,
        key: &str,
        approve_at: DateTime<Utc>,
        newer: Option<MarketQuote>,
    ) -> (
        RunId,
        Result<storage::decisions::DispositionDto, StorageError>,
    ) {
        let out = self.start(key, now()).await.unwrap();
        // FIX-MKT2 (R3-10): an IEX quote is indicative and prices an entry only while it is
        // at most the mandate's quote age old, so the person approves on a fresh quote.
        let fresh = quote(
            dec!(189.30),
            dec!(189.37),
            approve_at - Duration::seconds(1),
        );
        self.record_quote(newer.unwrap_or(fresh)).await;
        let id = out.decision_id.expect("a decision");
        let mut t = tx::scoped_read(&self.api, self.t.ids.tenant).await.unwrap();
        let dto = storage::decisions::get_decision(&mut t, id).await.unwrap();
        drop(t);
        let result = storage::admission::accept_gated(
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
        .await;
        (out.run_id, result)
    }

    /// An approved 10-share entry that the venue acknowledged; returns (run, client order id).
    async fn working_entry(&self, key: &str) -> (RunId, String) {
        let (run, result) = self.approved(key, now() + Duration::seconds(5), None).await;
        result.unwrap();
        let client: String = sqlx::query_scalar(
            "UPDATE desk.order_intent SET state = 'acknowledged', broker_order_id = 'B-1'
              WHERE kind = 'entry' RETURNING client_order_id",
        )
        .fetch_one(&self.owner)
        .await
        .unwrap();
        (run, client)
    }

    async fn book(
        &self,
        client: &str,
        execution: &str,
        qty: i64,
        price: Decimal,
        at: DateTime<Utc>,
    ) -> Result<(), StorageError> {
        let fill = brokers::BrokerFill {
            execution_id: execution.into(),
            client_order_id: Some(client.into()),
            side: execution::Side::Buy,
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

    async fn held(&self) -> i64 {
        sqlx::query_scalar("SELECT held_qty FROM desk.position_episode")
            .fetch_one(&self.owner)
            .await
            .unwrap()
    }

    /// (stop_usd, quantity, state, time_in_force) of the newest protective order.
    async fn stop(&self) -> Option<(Decimal, i64, String, String)> {
        sqlx::query_as(
            "SELECT stop_usd, quantity, state, time_in_force FROM desk.order_intent
              WHERE kind = 'protective' ORDER BY created_at DESC LIMIT 1",
        )
        .fetch_optional(&self.owner)
        .await
        .unwrap()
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

    async fn supervise_at(&self, run: RunId, closed: u32, at: DateTime<Utc>) -> usize {
        storage::positions::supervise_at(&self.worker, self.t.ids.tenant, run, Some(closed), at)
            .await
            .unwrap()
    }

    async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(&self.owner)
            .await
            .unwrap()
    }
}

mod trading_fix_mkt1 {
    use super::*;

    /// R3-1: a 1-share first partial fill of the entry (0.625 of 1 share is below one lot) used to
    /// roll the whole booking back, leaving real shares unbooked and unprotected. It books, the
    /// scale-out falls back to the approved quantity's share capped at what is held, the stop is
    /// placed, and the next fill books too.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_one_share_first_fill_books_and_is_protected(pool: PgPool) {
        let d = desk(pool, now()).await;
        let (run, client) = d.working_entry("mkt1-r31").await;
        d.book(&client, "E1", 1, dec!(189.30), at_bar(31, 10))
            .await
            .expect("a 1-share first fill books");
        assert_eq!(d.held().await, 1);
        let p = d.policy().await;
        assert_eq!(p.scale_out.quantity, 1);
        // 1 @ 189.30 resolves the stop to 187.29; the approved 187.36 is kept (never lowered).
        assert_eq!(p.protective_stop.trigger, dec!(187.36));
        storage::positions::supervise_wall(
            &d.worker,
            d.t.ids.tenant,
            run,
            None,
            chrono::Utc::now(),
        )
        .await
        .unwrap();
        let (stop, qty, _, _) = d.stop().await.expect("a protective stop");
        assert_eq!((stop, qty), (dec!(187.36), 1));
        d.book(&client, "E2", 1, dec!(189.30), at_bar(31, 20))
            .await
            .expect("the next fill books");
        assert_eq!(d.held().await, 2);
        assert_eq!(d.policy().await.scale_out.quantity, 1);
        assert_eq!(
            d.count("SELECT count(*) FROM desk.execution WHERE status = 'active'")
                .await,
            2
        );
    }

    /// R3-4 (fill side): the first fill lands below the approved stop (the market fell through it
    /// between the snapshot and the fill). The approved 187.36 is not kept above what was paid:
    /// the stop is resolved from the fills alone, below the fill.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_first_fill_below_the_approved_stop_takes_the_fills_own_stop(pool: PgPool) {
        let d = desk(pool, now()).await;
        let (_, client) = d.working_entry("mkt1-r34a").await;
        d.book(&client, "E1", 4, dec!(187.00), at_bar(31, 10))
            .await
            .unwrap();
        let p = d.policy().await;
        // 187.00 * (1 - 105.94 bp) = 185.0189 -> 185.02; targets from the same anchor.
        assert_eq!(p.protective_stop.trigger, dec!(185.02));
        assert!(p.protective_stop.trigger < dec!(187.00));
        assert_eq!(p.scale_out.trigger_close_gte, dec!(189.69));
        assert_eq!(p.trailing_exit.trigger_close_lte, dec!(189.13));
        assert_eq!(p.scale_out.quantity, 2);
    }

    /// R3-4 (T1 side): the newest ingested bid is at or below the proposal's stop: approving would
    /// buy below the entry's own stop. Refused, nothing reserved.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn approval_is_refused_when_the_market_fell_through_the_stop(pool: PgPool) {
        let d = desk(pool, now()).await;
        let (_, result) = d
            .approved(
                "mkt1-r34b",
                now() + Duration::seconds(5),
                Some(quote(
                    dec!(187.30),
                    dec!(187.36),
                    now() + Duration::seconds(3),
                )),
            )
            .await;
        let err = result.expect_err("refused");
        let message = format!("{err:?}");
        assert!(message.contains("gate: Some(SlippageLimit)"), "{message}");
        assert_eq!(d.count("SELECT count(*) FROM desk.order_intent").await, 0);
    }

    /// R3-4 (T1 side): the market moved up beyond the mandate's 20 bp slippage limit since the
    /// snapshot; the limit is measured against the newest quote, not the snapshot's.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn approval_is_refused_when_the_quote_drifted_past_the_slippage_limit(pool: PgPool) {
        let d = desk(pool, now()).await;
        let (_, result) = d
            .approved(
                "mkt1-r34c",
                now() + Duration::seconds(5),
                Some(quote(
                    dec!(191.20),
                    dec!(191.30),
                    now() + Duration::seconds(3),
                )),
            )
            .await;
        let message = format!("{:?}", result.expect_err("refused"));
        assert!(message.contains("gate: Some(SlippageLimit)"), "{message}");
        assert_eq!(d.count("SELECT count(*) FROM desk.order_intent").await, 0);
    }

    /// R3-11: the reviewer read a Market decision as unapprovable after about five seconds. The
    /// quote age is fixed when the desk accepts the decision; with fresh ingested data a person
    /// approving 55 s later (inside the 60 s decision expiry) is admitted.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_market_decision_is_approvable_until_its_expiry(pool: PgPool) {
        let d = desk(pool, now()).await;
        let (_, result) = d
            .approved(
                "mkt1-r311",
                now() + Duration::seconds(55),
                Some(quote(
                    dec!(189.31),
                    dec!(189.37),
                    now() + Duration::seconds(54),
                )),
            )
            .await;
        let disposition = result.expect("admitted");
        assert_eq!(disposition.run_status.as_str(), "Accepted");
        assert_eq!(
            d.count("SELECT count(*) FROM desk.order_intent WHERE kind = 'entry'")
                .await,
            1
        );
    }

    /// R3-2: a Market entry whose time stop (entry minute + 11) would pass the last full bar (388)
    /// is refused whatever the mandate allows: a Market position is never carried overnight.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_late_session_market_entry_is_refused(pool: PgPool) {
        let late = at_bar(385, 0);
        let d = desk(pool, late).await;
        // Even a mandate that allows overnight exposure (and trades until the close) does not
        // hold a Market position.
        sqlx::query(
            "UPDATE desk.mandate_version
                SET policy = jsonb_set(jsonb_set(policy, '{overnight_exposure}', 'true'::jsonb),
                                       '{trading_window,end_et}', '\"16:00\"'::jsonb)",
        )
        .execute(&d.owner)
        .await
        .unwrap();
        let out = d.start("mkt1-r32a", late).await.unwrap();

        assert_eq!(out.status, "Abstained", "{out:?}");
        assert_eq!(
            out.reason_code.as_deref(),
            Some("OVERNIGHT_EXPOSURE"),
            "{out:?}"
        );
        assert_eq!(d.count("SELECT count(*) FROM desk.order_intent").await, 0);
    }

    /// The same session, early enough: minute 377 + 11 = 388, the last full bar, is allowed.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_entry_whose_time_stop_is_the_last_full_bar_is_allowed(pool: PgPool) {
        let early = at_bar(377, 0);
        let d = desk(pool, early).await;
        sqlx::query(
            "UPDATE desk.mandate_version
                SET policy = jsonb_set(policy, '{trading_window,end_et}', '\"16:00\"'::jsonb)",
        )
        .execute(&d.owner)
        .await
        .unwrap();
        let out = d.start("mkt1-r32b", early).await.unwrap();
        assert_eq!(out.status, "Review ready", "{out:?}");
    }

    /// R3-8: an acknowledged Market entry past its wall-clock intent expiry is cancelled by the
    /// supervisor (a resting limit must not fill hours later).
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_working_market_entry_is_cancelled_at_its_intent_expiry(pool: PgPool) {
        let d = desk(pool, now()).await;
        let (run, _) = d.working_entry("mkt1-r38").await;
        let expiry: DateTime<Utc> =
            sqlx::query_scalar("SELECT expires_at FROM desk.order_intent WHERE kind = 'entry'")
                .fetch_one(&d.owner)
                .await
                .unwrap();
        // Before the expiry nothing happens.
        d.supervise_at(run, 30, expiry - Duration::seconds(1)).await;
        assert_eq!(
            d.count("SELECT count(*) FROM desk.order_intent WHERE state = 'acknowledged'")
                .await,
            1
        );
        assert!(d.supervise_at(run, 31, expiry).await >= 1);
        assert_eq!(
            d.count("SELECT count(*) FROM desk.order_intent WHERE kind = 'entry' AND state = 'cancel_pending'")
                .await,
            1
        );
        assert_eq!(
            d.count("SELECT count(*) FROM desk.outbox WHERE event_type = 'cancel.requested'")
                .await,
            1
        );
    }

    /// R3-2 / R2-11: the protective stop of a Market position is good-till-cancelled; every held
    /// position is flattened two minutes before the close on the wall clock, with no bar data
    /// for those minutes; a refused flatten is tried again the next minute, also after the close.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_held_market_position_is_flattened_before_the_close(pool: PgPool) {
        let d = desk(pool, now()).await;
        let (run, client) = d.working_entry("mkt1-r32c").await;
        d.book(&client, "E1", 10, dec!(189.30), at_bar(31, 10))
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
        let (_, qty, _, tif) = d.stop().await.unwrap();
        assert_eq!((qty, tif.as_str()), (10, "gtc"));
        // The time stop is at minute 42; pretend the position was kept (e.g. time stop refused):
        // a pinned time stop past the flatten bar must not matter.
        sqlx::query(
            "UPDATE desk.position_episode SET exit_policy = jsonb_set(exit_policy, '{time_stop_bar}', '389')",
        )
        .execute(&d.owner)
        .await
        .unwrap();
        // 15:57 (minute 387): not yet.
        d.supervise_at(run, 386, at_bar(387, 10)).await;
        assert!(d.exits().await.is_empty());
        // 15:58 (minute 388): flattened, though no bar after minute 29 was ever stored.
        d.supervise_at(run, 387, at_bar(388, 5)).await;
        assert_eq!(d.exits().await, vec![(10, "session_close".to_string())]);
        // Same minute: no second order.
        d.supervise_at(run, 387, at_bar(388, 30)).await;
        assert_eq!(d.exits().await.len(), 1);
        // The venue refuses it; the next minute (after the close, the bar no longer moves) the
        // flatten is asked again.
        sqlx::query(
            "UPDATE desk.order_intent SET state = 'rejected', leaves_qty = 0 WHERE kind = 'exit'",
        )
        .execute(&d.owner)
        .await
        .unwrap();
        d.supervise_at(run, 388, at_bar(395, 0)).await;
        assert_eq!(
            d.exits().await,
            vec![
                (10, "session_close".to_string()),
                (10, "session_close".to_string())
            ]
        );
    }

    /// R2-11: the time stop is due on the wall clock even when the minute has no stored bar (the
    /// latest bar of the session is used for the close).
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_time_stop_fires_without_a_bar_for_its_minute(pool: PgPool) {
        let d = desk(pool, now()).await;
        let (run, client) = d.working_entry("mkt1-r211").await;
        d.book(&client, "E1", 10, dec!(189.30), at_bar(31, 10))
            .await
            .unwrap();
        assert_eq!(d.policy().await.time_stop_bar, 42);
        d.supervise_at(run, 41, at_bar(42, 5)).await;
        assert!(d.exits().await.is_empty());
        d.supervise_at(run, 42, at_bar(43, 5)).await;
        assert_eq!(d.exits().await, vec![(10, "time_stop".to_string())]);
    }

    /// R2-12 (positions side): a later entry fill raises the stop. A working stop is replaced at
    /// the venue with the raised trigger (dispatch builds the replace from the row); a raise the
    /// venue refused is not asked again in a loop.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_raised_stop_is_sent_to_the_broker(pool: PgPool) {
        let d = desk(pool, now()).await;
        let (tenant, account) = (d.t.ids.tenant, d.t.ids.paper_account);
        let (run, client) = d.working_entry("mkt1-r212").await;
        d.book(&client, "E1", 4, dec!(189.30), at_bar(31, 10))
            .await
            .unwrap();
        let supervise =
            || storage::positions::supervise_wall(&d.worker, tenant, run, None, chrono::Utc::now());
        supervise().await.unwrap();
        assert_eq!(d.stop().await.unwrap().0, dec!(187.36));
        // The venue works the stop; nothing else is waiting to be sent.
        sqlx::query(
            "UPDATE desk.order_intent SET state = 'acknowledged', broker_order_id = 'B-2'
              WHERE kind = 'protective'",
        )
        .execute(&d.owner)
        .await
        .unwrap();
        sqlx::query("UPDATE desk.outbox SET published_at = now()")
            .execute(&d.owner)
            .await
            .unwrap();
        // 6 more @ 192.00: average 190.92, stop 188.90 (raised); the stop also grows 4 -> 10.
        d.book(&client, "E2", 6, dec!(192.00), at_bar(32, 0))
            .await
            .unwrap();
        assert_eq!(d.policy().await.protective_stop.trigger, dec!(188.90));
        supervise().await.unwrap();
        let (stop, _, state, _) = d.stop().await.unwrap();
        assert_eq!((stop, state.as_str()), (dec!(188.90), "replace_pending"));
        // What dispatch claims for the venue carries the raised trigger.
        let epoch = storage::lease::acquire(
            &d.worker,
            tenant,
            account,
            domain::enums::Environment::Paper,
            "w1",
        )
        .await
        .unwrap();
        let claimed = storage::dispatch::claim_next(&d.worker, tenant, account, "w1", epoch)
            .await
            .unwrap()
            .expect("the replace");
        assert_eq!(claimed.event_type, "replace.requested");
        assert_eq!(claimed.request.stop_price, Some(dec!(188.90)));
        assert_eq!(claimed.request.qty, 10);
        // Say the venue refused it and dispatch put the row back to what the venue works.
        sqlx::query(
            "UPDATE desk.order_intent SET state = 'acknowledged', stop_usd = 187.36
              WHERE kind = 'protective'",
        )
        .execute(&d.owner)
        .await
        .unwrap();
        sqlx::query("UPDATE desk.outbox SET published_at = now()")
            .execute(&d.owner)
            .await
            .unwrap();
        supervise().await.unwrap();
        let (stop, _, _, _) = d.stop().await.unwrap();
        assert_eq!(stop, dec!(187.36), "the row keeps what the venue works");
        assert_eq!(
            d.count(
                "SELECT count(*) FROM desk.outbox
                  WHERE event_type = 'replace.requested' AND published_at IS NULL"
            )
            .await,
            0,
            "the refused raise is not asked again"
        );
    }

    /// R2-12: an unsent stop is repriced in place.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_unsent_stop_takes_the_raised_trigger_in_place(pool: PgPool) {
        let d = desk(pool, now()).await;
        let (run, client) = d.working_entry("mkt1-r212b").await;
        d.book(&client, "E1", 4, dec!(189.30), at_bar(31, 10))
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
        d.book(&client, "E2", 6, dec!(192.00), at_bar(32, 0))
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
        let (stop, qty, state, _) = d.stop().await.unwrap();
        assert_eq!((stop, qty, state.as_str()), (dec!(188.90), 10, "ready"));
    }

    #[test]
    fn the_flatten_bar_is_the_last_full_bar() {
        assert_eq!(storage::positions::market_flatten_bar(389), 388);
        let _ = code;
    }
}

mod trading_fix2_exec {
    use super::*;

    async fn after_close_breaks(d: &Desk, run: RunId) -> Vec<(String, String)> {
        sqlx::query_as(
            "SELECT severity, status FROM desk.reconciliation_break
              WHERE kind = 'position_mismatch' AND details->>'ref' = $1 ORDER BY created_at",
        )
        .bind(format!("market_close:{run}"))
        .fetch_all(&d.owner)
        .await
        .unwrap()
    }

    /// V-13 (FIX2-EXEC): a Market position still held at the regular close opens a critical break
    /// (new exposure blocked, operator paged) while the flatten keeps being asked every minute; the
    /// break resolves once nothing is held.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_market_position_held_after_the_close_opens_a_critical_break(pool: PgPool) {
        let d = desk(pool, now()).await;
        let (run, client) = d.working_entry("fix2-v13").await;
        d.book(&client, "E1", 10, dec!(189.30), at_bar(31, 10))
            .await
            .unwrap();
        // 15:59: flattened, not yet closed.
        d.supervise_at(run, 388, at_bar(389, 5)).await;
        assert_eq!(d.exits().await.len(), 1);
        assert!(after_close_breaks(&d, run).await.is_empty());
        // The venue refuses the flatten; at 16:00 the position is still held.
        sqlx::query(
            "UPDATE desk.order_intent SET state = 'rejected', leaves_qty = 0 WHERE kind = 'exit'",
        )
        .execute(&d.owner)
        .await
        .unwrap();
        d.supervise_at(run, 389, at_bar(390, 5)).await;
        assert_eq!(
            after_close_breaks(&d, run).await,
            vec![("critical".to_string(), "open".to_string())]
        );
        assert_eq!(d.exits().await.len(), 2, "the flatten is asked again");
        // A minute later: still one break, the flatten asked once more.
        sqlx::query(
            "UPDATE desk.order_intent SET state = 'rejected', leaves_qty = 0 WHERE kind = 'exit'",
        )
        .execute(&d.owner)
        .await
        .unwrap();
        d.supervise_at(run, 389, at_bar(391, 5)).await;
        assert_eq!(after_close_breaks(&d, run).await.len(), 1);
        assert_eq!(d.exits().await.len(), 3);
        // Sold at last: the break resolves.
        sqlx::query(
            "UPDATE desk.position_episode SET held_qty = 0, desired_protective_qty = 0,
                    confirmed_protective_qty = 0",
        )
        .execute(&d.owner)
        .await
        .unwrap();
        d.supervise_at(run, 389, at_bar(392, 5)).await;
        assert_eq!(
            after_close_breaks(&d, run).await,
            vec![("critical".to_string(), "resolved".to_string())]
        );
    }
}
