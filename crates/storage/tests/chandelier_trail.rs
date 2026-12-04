//! The ATR chandelier trail on a paper Market run (`relative_exit.chandelier`): at each bar close
//! the supervisor raises the pinned trailing level to `highest close since entry - mult * ATR`,
//! never lowers it, and the trailing exit sells the position on the first close at or below it,
//! so a rally that turns is closed with most of the gain kept. Closes come from the DB
//! (`market_tape`). Handlers run as `desk_api` / `desk_worker`; the owner pool only seeds, plays
//! the venue and inspects.
//!
//! The library versions never produce a Market proposal without a calibration, so the run is a
//! range-breakout@3 Market run (as in `final_target.rs`) whose stored manifest is given a
//! chandelier trail that protects from entry (`after_scale_out: false`).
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
                idempotency_key: "chandelier-run".into(),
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
                idem_key: "approve-chandelier".into(),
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

mod trading_chandelier {
    use super::*;

    /// Gives range-breakout@3's stored manifest a trail that protects from entry (-60 bp), a
    /// time stop far enough away for the test, and, with `chandelier`, a 3 x ATR(14) chandelier.
    async fn configure(d: &Desk, chandelier: bool) {
        let ch = if chandelier {
            r#", "chandelier": {"atr_period": 14, "atr_mult": "3"}"#
        } else {
            ""
        };
        sqlx::query(&format!(
            r#"UPDATE desk.strategy_version
                  SET manifest = jsonb_set(manifest, '{{relative_exit}}',
                        (manifest->'relative_exit') || '{{"trailing_exit": {{"after_scale_out": false,
                          "trigger_offset_bp": "-60.00"}}, "time_stop_after_entry_minutes": 60{ch}}}')
                WHERE strategy_version_id = 'range-breakout@3'"#
        ))
        .execute(&d.owner)
        .await
        .unwrap();
    }

    /// Entry of 10 @ 189.30 at minute 31 on a run configured by [`configure`].
    async fn held(pool: PgPool, chandelier: bool) -> (Desk, RunId) {
        held_qty(pool, chandelier, 10).await
    }

    /// [`held`] with the first entry fill of `qty` shares (of the 10 approved).
    async fn held_qty(pool: PgPool, chandelier: bool, qty: i64) -> (Desk, RunId) {
        let d = desk(pool).await;
        let (run, entry) = d.working_entry().await;
        configure(&d, chandelier).await;
        d.close_at(30, dec!(189.30)).await;
        d.book(
            &entry,
            "E1",
            execution::Side::Buy,
            qty,
            dec!(189.30),
            at_bar(31, 10),
        )
        .await
        .unwrap();
        d.close_at(31, dec!(189.30)).await;
        d.supervise_at(run, 31, at_bar(32, 5)).await;
        (d, run)
    }

    fn trail(p: &domain::proposal::ExitPolicy) -> Decimal {
        p.trailing_exit.trigger_close_lte
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_trail_follows_a_rally_up_and_sells_the_pullback_above_the_entry(pool: PgPool) {
        let (d, run) = held(pool, true).await;
        let entry = dec!(189.30);
        let start = trail(&d.policy().await);
        assert!(start < entry, "the trail starts below the entry: {start}");
        // A steady rally to 190.20 (below the 192.02 scale-out): no exit, the trail only rises.
        let mut last = start;
        for (i, minute) in (32..=40).enumerate() {
            let close = dec!(189.40) + Decimal::from(i as i64) * dec!(0.10);
            d.close_at(minute, close).await;
            d.supervise_at(run, minute as u32, at_bar(minute + 1, 5))
                .await;
            let now = trail(&d.policy().await);
            assert!(
                now >= last,
                "minute {minute}: the trail fell from {last} to {now}"
            );
            last = now;
        }
        assert!(d.exits().await.is_empty(), "{:?}", d.exits().await);
        assert!(
            last > entry,
            "after the rally the trail locks in a gain: {last}"
        );
        // The pullback: each close 0.20 lower until the trail sells.
        let mut sold_at = None;
        for (i, minute) in (41..=50).enumerate() {
            let close = dec!(190.00) - Decimal::from(i as i64) * dec!(0.20);
            d.close_at(minute, close).await;
            d.supervise_at(run, minute as u32, at_bar(minute + 1, 5))
                .await;
            let now = trail(&d.policy().await);
            assert!(
                now >= last,
                "minute {minute}: the trail fell from {last} to {now}"
            );
            last = now;
            if !d.exits().await.is_empty() {
                sold_at = Some(close);
                break;
            }
        }
        let close = sold_at.expect("the trail never sold");
        assert_eq!(d.exits().await, vec![(10, "trailing".to_string())]);
        assert!(
            close <= last && close > entry,
            "sold at {close}, trail {last}"
        );
        // Every raise is on the trace, each starting where the last one ended.
        let raises: Vec<(String, String)> = sqlx::query_as(
            "SELECT payload->>'from', payload->>'to' FROM desk.trace_event
              WHERE payload->>'kind' = 'trail_raised' ORDER BY seq",
        )
        .fetch_all(&d.owner)
        .await
        .unwrap();
        assert!(!raises.is_empty());
        assert_eq!(raises.last().unwrap().1, format!("{last:.2}"));
        assert!(raises.windows(2).all(|w| w[0].1 == w[1].0), "{raises:?}");
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_later_entry_fill_never_lowers_a_raised_trail(pool: PgPool) {
        let (d, run) = held_qty(pool, true, 6).await;
        for (i, minute) in (32..=40).enumerate() {
            let close = dec!(189.40) + Decimal::from(i as i64) * dec!(0.10);
            d.close_at(minute, close).await;
            d.supervise_at(run, minute as u32, at_bar(minute + 1, 5))
                .await;
        }
        let raised = trail(&d.policy().await);
        assert!(raised > dec!(189.30), "{raised}");
        // A wide bar widens ATR, so the chandelier recomputed now sits below the raised level.
        let mut wide = bar(41, dec!(190.10));
        (wide.high, wide.low) = (dec!(191.60), dec!(189.95));
        let at = at_bar(42, 2);
        d.record(&[wide], quote(dec!(190.10), dec!(190.17), at), at)
            .await;
        // A second part of the working entry fills: the exits are re-resolved from both fills,
        // which puts the fill-relative trail back below the entry; the raised level is kept.
        let client: String = sqlx::query_scalar(
            "SELECT client_order_id FROM desk.order_intent WHERE kind = 'entry'",
        )
        .fetch_one(&d.owner)
        .await
        .unwrap();
        d.book(
            &client,
            "E2",
            execution::Side::Buy,
            4,
            dec!(190.20),
            at_bar(42, 10),
        )
        .await
        .unwrap();
        let (held, qty): (i32, i64) = sqlx::query_as(
            "SELECT e.held_qty::int, (SELECT quantity FROM desk.order_intent WHERE kind = 'entry')
               FROM desk.position_episode e",
        )
        .fetch_one(&d.owner)
        .await
        .unwrap();
        assert_eq!(held, 10, "the second fill is booked (entry quantity {qty})");
        assert_eq!(trail(&d.policy().await), raised, "after the fill");
        d.supervise_at(run, 41, at_bar(42, 30)).await;
        assert_eq!(trail(&d.policy().await), raised, "after the next close");
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn without_a_chandelier_the_trailing_level_never_moves(pool: PgPool) {
        let (d, run) = held(pool, false).await;
        let start = trail(&d.policy().await);
        for (i, minute) in (32..=40).enumerate() {
            let close = dec!(189.40) + Decimal::from(i as i64) * dec!(0.10);
            d.close_at(minute, close).await;
            d.supervise_at(run, minute as u32, at_bar(minute + 1, 5))
                .await;
        }
        assert_eq!(trail(&d.policy().await), start);
        assert!(d.exits().await.is_empty());
    }
}
