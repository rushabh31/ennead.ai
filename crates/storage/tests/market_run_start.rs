//! BE-MARKET: starting a Market run from ingested data (mock-free: data is written straight into
//! the 0013 tables as the worker role). Handlers run as `desk_api`.
use chrono::{DateTime, Duration, Utc};
use domain::error::ErrorCode;
use market::news::{NewsItem, Verification};
use market::session::TradingSession;
use market::source::{MarketBar, MarketQuote};
use market::Universe;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use std::path::PathBuf;
use std::sync::Arc;
use storage::market_data as md;
use storage::market_runs::{start_market_run, StartMarketRunInput};
use storage::scoring::{Calibration, NoCalibration, ScoringSource};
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
    t: SeededTenant,
}

async fn desk(owner: PgPool, quote_age: Duration) -> Desk {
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
    let ts = now() - quote_age;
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
    let item = |id: &str, mins: i64, headline: &str| NewsItem {
        venue_id: id.into(),
        published_at: now() - Duration::minutes(mins),
        updated_at: now() - Duration::minutes(mins),
        received_at: now() - Duration::minutes(mins - 1),
        headline: headline.into(),
        source: "benzinga".into(),
        url: None,
        symbols: vec!["AAPL".into()],
        verification: Verification::VendorReported,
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
    // Market runs route to Alpaca, never to the fixture simulator.
    sqlx::query(
        "UPDATE desk.broker_connection SET support_status = 'withdrawn' WHERE broker = 'simulator'",
    )
    .execute(&owner)
    .await
    .unwrap();
    // The seeded mandate pins only fixture versions; this one pins the three market versions.
    // R-E 2: a Market run also needs the symbol in the mandate's own `allowed_symbols`.
    sqlx::query(
        "UPDATE desk.mandate_version SET capital_usd = 5000, strategy_version_ids =
           ARRAY['event-continuation@4','range-breakout@3','trend-following@5'],
           policy = jsonb_set(policy, '{allowed_symbols}', '[\"AAPL\"]')",
    )
    .execute(&owner)
    .await
    .unwrap();
    Desk { owner, api, t }
}

impl Desk {
    async fn start(
        &self,
        key: &str,
        trigger: &str,
        symbol: &str,
        scoring: Arc<dyn ScoringSource>,
        at: DateTime<Utc>,
    ) -> Result<storage::market_runs::MarketRunStart, StorageError> {
        start_market_run(
            &self.api,
            self.t.ids.tenant,
            StartMarketRunInput {
                mandate_id: self.t.ids.mandate,
                symbol: symbol.into(),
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

    async fn text(&self, sql: &str) -> String {
        sqlx::query_scalar::<_, Option<String>>(sql)
            .fetch_one(&self.owner)
            .await
            .unwrap()
            .unwrap_or_default()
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

mod research_market_run_start {
    use super::*;

    /// R-E 2: the mandate's `allowed_symbols` bound a Market run. Fail closed: a symbol the mandate
    /// does not list (the fixture default list names KITE, ORLN, VLTA, MRDN) is refused before any
    /// data is read, however well the connection's market universe lists it.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_symbol_outside_the_mandates_allowed_symbols_is_refused(pool: PgPool) {
        let d = desk(pool, Duration::seconds(1)).await;
        sqlx::query(
            "UPDATE desk.mandate_version
                SET policy = jsonb_set(policy, '{allowed_symbols}', '[\"KITE\",\"MSFT\"]')",
        )
        .execute(&d.owner)
        .await
        .unwrap();
        let err = d
            .start(
                "market-run-notin1",
                "manual",
                "AAPL",
                Arc::new(NoCalibration),
                now(),
            )
            .await
            .unwrap_err();
        let api = domain::error::ApiError::from(err);
        assert_eq!(api.code, ErrorCode::PolicyRejected);
        assert!(api.message.contains("NOT_IN_UNIVERSE"), "{}", api.message);
        assert_eq!(
            d.text("SELECT count(*)::text FROM desk.workflow_run WHERE run_source = 'market'")
                .await,
            "0"
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn without_calibration_a_market_run_abstains_visibly(pool: PgPool) {
        let d = desk(pool, Duration::seconds(1)).await;
        let out = d
            .start(
                "market-run-0001",
                "manual",
                "AAPL",
                Arc::new(NoCalibration),
                now(),
            )
            .await
            .unwrap();
        assert_eq!(out.status, "Abstained");
        assert_eq!(
            out.reason_code.as_deref(),
            Some("NO_MODEL_SUPPORT"),
            "{out:?}"
        );
        assert!(out.reason.unwrap().contains("no calibration"));
        // The run row: a Market run, no fixture, wall clock, minute 30 of the session.
        assert_eq!(
            d.text(
                "SELECT run_source || '/' || market_symbol || '/' || COALESCE(fixture, 'none')
                      FROM desk.workflow_run WHERE run_source = 'market'"
            )
            .await,
            "market/AAPL/none"
        );
        assert_eq!(
            d.text(
                "SELECT clock_kind || '/' || bar FROM desk.run_clock c
                      JOIN desk.workflow_run r USING (tenant_id, run_id)
                     WHERE r.run_source = 'market'"
            )
            .await,
            "wall/30"
        );
        // The transcript: vendor-reported news counted once, then the abstention with its pairs.
        let news = d
            .text(
                "SELECT summary FROM desk.trace_event WHERE display_role = 1
                    ORDER BY seq DESC LIMIT 1",
            )
            .await;
        assert!(
            news.contains("vendor-reported") && news.contains("2 headlines, counted once"),
            "{news}"
        );
        let pairs = d
            .text(
                "SELECT payload->>'pairs' FROM desk.trace_event WHERE event_type = 'run.abstained'",
            )
            .await;
        assert!(
            pairs.contains("feature_unavailable:event_surprise"),
            "{pairs}"
        );
        assert!(pairs.contains("NO_MODEL_SUPPORT"), "{pairs}");
        // The tenant-private snapshot is not in the global snapshot table.
        assert_eq!(
            d.text(
                "SELECT COALESCE(snapshot_id, 'none') FROM desk.workflow_run
                     WHERE run_source = 'market'"
            )
            .await,
            "none"
        );
        let snapshot = d
            .text(
                "SELECT payload->'snapshot'->>'symbol' FROM desk.trace_event
                    WHERE event_type = 'run.created'",
            )
            .await;
        assert_eq!(snapshot, "AAPL");
        // The same key with another symbol is a conflict, not a replay.
        let other = d
            .start(
                "market-run-0001",
                "manual",
                "MSFT",
                Arc::new(NoCalibration),
                now(),
            )
            .await
            .unwrap_err();
        assert_eq!(code(other), ErrorCode::IdempotencyConflict);
        // Idempotent on the key.
        let again = d
            .start(
                "market-run-0001",
                "manual",
                "AAPL",
                Arc::new(NoCalibration),
                now(),
            )
            .await
            .unwrap();
        assert_eq!(again.run_id, out.run_id);
    }

    /// The proposal of a qualifying pair (TEST-ONLY calibration of range-breakout@3), priced from
    /// the run's own snapshot: AAPL ask 189.37, seeded mandate (capital raised to 5,000 here, planned loss 25,
    /// fee buffer 1.00), last closed bar volume 1,000.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_qualifying_test_calibration_gets_a_real_market_proposal(pool: PgPool) {
        let d = desk(pool, Duration::seconds(1)).await;
        let out = d
            .start(
                "market-run-0002",
                "manual",
                "AAPL",
                Arc::new(TestCalibration),
                now(),
            )
            .await
            .unwrap();
        assert_eq!(out.status, "Review ready", "{out:?}");
        assert_eq!(out.reason_code, None);
        let id = out.decision_id.expect("a decision");
        let mut t = tx::scoped_read(&d.api, d.t.ids.tenant).await.unwrap();
        let dto = storage::decisions::get_decision(&mut t, id).await.unwrap();
        drop(t);
        let p = &dto.proposal;
        assert_eq!(dto.status.as_str(), "pending_approval");
        assert_eq!(dto.authority.as_str(), "approval_required");
        assert_eq!(
            (p.instrument_id.as_str(), p.symbol.as_str()),
            ("AAPL", "AAPL")
        );
        assert_eq!(p.strategy_version, "range-breakout@3");
        assert_eq!(p.snapshot_id, format!("market:{}", out.run_id));
        // Entry limit = the snapshot's ask; stop = 189.37 * (1 - 105.94 bp), half-even to a cent.
        assert_eq!(p.limit_price, dec!(189.37));
        assert_eq!(p.stop_trigger, dec!(187.36));
        // Loss/share 189.37 - 187.36 + 0.07 = 2.08 -> 12; cash (5000 - 1) / 189.37 -> 26;
        // liquidity 5% of 1,000 = 50; sector room 40% of 5,000 = 2,000 / 189.37 -> 10: 10 shares.
        assert_eq!(p.quantity, 10);
        assert_eq!(p.cash_reservation, dec!(1894.70));
        assert_eq!(p.planned_loss, dec!(20.80));
        // One more stop distance below the stop.
        assert_eq!(p.stress_exit_price, dec!(185.35));
        // Exits resolved at the intended limit for the sized quantity.
        let x = &p.exit_policy;
        assert_eq!(x.protective_stop.trigger, dec!(187.36));
        assert_eq!(x.scale_out.trigger_close_gte, dec!(192.10));
        assert_eq!(x.scale_out.quantity, 6);
        assert_eq!(x.trailing_exit.trigger_close_lte, dec!(191.53));
        // Bar 30 (15:00Z, open 14:30Z) + 11 minutes; the session closes at bar 389.
        assert_eq!(x.time_stop_bar, 41);
        // Wall-clock decision time and expiry (plan §0.3).
        assert_eq!(p.decided_at, now());
        assert_eq!(p.expires_at, now() + Duration::seconds(60));
        assert_eq!(dto.expires_at, p.expires_at);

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
        .bind(now() + Duration::seconds(9))
        .execute(&d.owner)
        .await
        .unwrap();
        // A person approves within the expiry: T1 reserves the entry at the proposed terms.
        let principal = storage::decisions::PrincipalCtx {
            tenant: d.t.ids.tenant,
            user: Some(d.t.ids.user),
        };
        let approve = |at: DateTime<Utc>, key: &str| {
            storage::admission::accept_gated(
                &d.api,
                &principal,
                storage::admission::ApproveInput {
                    decision_id: id,
                    proposal_digest: dto.proposal_digest.clone(),
                    account_id: p.account_id,
                    environment: p.environment,
                    expires_at: dto.expires_at,
                    idem_key: key.into(),
                },
                false,
                storage::admission::LiveGate {
                    operator_enabled: false,
                    now: at,
                },
            )
        };
        let disposition = approve(now() + Duration::seconds(10), "approve-market-0001")
            .await
            .unwrap();
        assert_eq!(disposition.run_status.as_str(), "Accepted");
        let (qty, limit, instrument): (i64, rust_decimal::Decimal, String) = sqlx::query_as(
            "SELECT quantity, limit_usd, instrument_id FROM desk.order_intent
              WHERE run_id = $1 AND kind = 'entry'",
        )
        .bind(out.run_id.as_uuid())
        .fetch_one(&d.owner)
        .await
        .unwrap();
        assert_eq!(
            (qty, limit, instrument.as_str()),
            (10, dec!(189.37), "AAPL")
        );
        assert_eq!(
            d.text(&format!(
                "SELECT status FROM desk.workflow_run WHERE run_id = '{}'",
                out.run_id
            ))
            .await,
            "Accepted"
        );
    }

    /// Relative exits through the position's life: resolved from the actual entry fills (the
    /// approved stop is never lowered), protected at once, then scale-out and trailing exit on
    /// ingested bar closes.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_market_position_resolves_its_exits_from_its_fills(pool: PgPool) {
        let d = desk(pool, Duration::seconds(1)).await;
        let out = d
            .start(
                "market-run-0009",
                "manual",
                "AAPL",
                Arc::new(TestCalibration),
                now(),
            )
            .await
            .unwrap();
        let id = out.decision_id.expect("a decision");
        let mut t = tx::scoped_read(&d.api, d.t.ids.tenant).await.unwrap();
        let dto = storage::decisions::get_decision(&mut t, id).await.unwrap();
        drop(t);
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
        .bind(now() + Duration::seconds(4))
        .execute(&d.owner)
        .await
        .unwrap();
        let principal = storage::decisions::PrincipalCtx {
            tenant: d.t.ids.tenant,
            user: Some(d.t.ids.user),
        };
        storage::admission::accept_gated(
            &d.api,
            &principal,
            storage::admission::ApproveInput {
                decision_id: id,
                proposal_digest: dto.proposal_digest.clone(),
                account_id: dto.proposal.account_id,
                environment: dto.proposal.environment,
                expires_at: dto.expires_at,
                idem_key: "approve-market-0009".into(),
            },
            false,
            storage::admission::LiveGate {
                operator_enabled: false,
                now: now() + Duration::seconds(5),
            },
        )
        .await
        .unwrap();
        // The venue acknowledged the entry (dispatch is covered by its own tests).
        let client: String = sqlx::query_scalar(
            "UPDATE desk.order_intent SET state = 'acknowledged', broker_order_id = 'B-1'
              WHERE kind = 'entry' RETURNING client_order_id",
        )
        .fetch_one(&d.owner)
        .await
        .unwrap();
        let worker = role_pool(&d.owner, "desk_worker").await;
        let (tenant, account) = (d.t.ids.tenant, d.t.ids.paper_account);
        let book = |execution: &str, qty: i64, price: rust_decimal::Decimal, at: &str| {
            let fill = brokers::BrokerFill {
                execution_id: execution.into(),
                client_order_id: Some(client.clone()),
                side: execution::Side::Buy,
                qty,
                price,
                fee: dec!(0.00),
                venue_time: at.parse().unwrap(),
                raw_digest: "sha256:raw".into(),
                symbol: Some("AAPL".into()),
            };
            let worker = worker.clone();
            async move {
                storage::booking::book_execution(
                    &worker,
                    tenant,
                    account,
                    domain::enums::Environment::Paper,
                    &fill,
                    None,
                )
                .await
                .unwrap()
            }
        };
        let policy = || async {
            let v: serde_json::Value =
                sqlx::query_scalar("SELECT exit_policy FROM desk.position_episode")
                    .fetch_one(&d.owner)
                    .await
                    .unwrap();
            serde_json::from_value::<domain::proposal::ExitPolicy>(v).unwrap()
        };
        let stops = || async {
            sqlx::query_as::<_, (rust_decimal::Decimal, i64)>(
                "SELECT stop_usd, quantity FROM desk.order_intent
                  WHERE kind = 'protective' AND state NOT IN ('canceled','rejected','expired')
                  ORDER BY created_at DESC LIMIT 1",
            )
            .fetch_optional(&d.owner)
            .await
            .unwrap()
        };

        // First partial fill: 4 @ 189.30 at session minute 31. Resolved from it: stop 187.29
        // (kept at the approved 187.36), scale-out 192.02 for 2, trailing 191.46, time stop 42.
        book("E1", 4, dec!(189.30), "2026-12-01T15:01:10Z").await;
        let p = policy().await;
        assert_eq!(p.protective_stop.trigger, dec!(187.36));
        assert_eq!(p.scale_out.trigger_close_gte, dec!(192.02));
        assert_eq!(p.scale_out.quantity, 2);
        assert_eq!(p.trailing_exit.trigger_close_lte, dec!(191.46));
        assert_eq!(p.time_stop_bar, 42);
        storage::positions::supervise_wall(&worker, tenant, out.run_id, None, chrono::Utc::now())
            .await
            .unwrap();
        assert_eq!(stops().await, Some((dec!(187.36), 4)));

        // Entry complete: 6 @ 189.37. Average 189.342: stop 187.34 (stop stays 187.36), scale-out
        // 192.07 for 6 of 10, trailing 191.50; the time stop keeps the first fill's minute.
        book("E2", 6, dec!(189.37), "2026-12-01T15:02:00Z").await;
        let p = policy().await;
        assert_eq!(p.protective_stop.trigger, dec!(187.36));
        assert_eq!(p.scale_out.trigger_close_gte, dec!(192.07));
        assert_eq!(p.scale_out.quantity, 6);
        assert_eq!(p.trailing_exit.trigger_close_lte, dec!(191.50));
        assert_eq!(p.time_stop_bar, 42);

        // Closes from ingested bars: minute 33 closes at 192.10 (scale-out), minute 34 at
        // 191.40 (trailing exit of the rest).
        let c = d.t.ids.connections[1];
        let bar = |minute: i64, close: rust_decimal::Decimal| {
            let start = "2026-12-01T14:30:00Z".parse::<DateTime<Utc>>().unwrap()
                + Duration::minutes(minute);
            MarketBar {
                symbol: "AAPL".into(),
                start,
                open: close,
                high: close,
                low: close,
                close,
                volume: dec!(1000),
                trade_count: Some(10),
                vwap: Some(close),
                // A closed bar is received after its minute ends.
                received_at: start + Duration::minutes(1),
                feed: "iex".into(),
            }
        };
        let mut w = tx::scoped(&worker, tenant).await.unwrap();
        let later = "2026-12-01T15:05:00Z".parse().unwrap();
        md::record_bars(
            &mut w,
            c,
            &[bar(33, dec!(192.10)), bar(34, dec!(191.40))],
            later,
        )
        .await
        .unwrap();
        w.commit().await.unwrap();
        storage::positions::supervise_wall(
            &worker,
            tenant,
            out.run_id,
            Some(33),
            chrono::Utc::now(),
        )
        .await
        .unwrap();
        let exits = || async {
            sqlx::query_scalar::<_, i64>(
                "SELECT quantity FROM desk.order_intent WHERE kind = 'exit' ORDER BY created_at",
            )
            .fetch_all(&d.owner)
            .await
            .unwrap()
        };
        assert_eq!(exits().await, vec![6]);
        storage::positions::supervise_wall(
            &worker,
            tenant,
            out.run_id,
            Some(34),
            chrono::Utc::now(),
        )
        .await
        .unwrap();
        assert_eq!(exits().await, vec![6, 4]);
    }

    /// A Market run trades a real symbol: never through the fixture simulator.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_market_run_never_routes_to_the_simulator(pool: PgPool) {
        let d = desk(pool, Duration::seconds(1)).await;
        sqlx::query("UPDATE desk.broker_connection SET support_status = 'paper_tested' WHERE broker = 'simulator'")
            .execute(&d.owner)
            .await
            .unwrap();
        let err = d
            .start(
                "market-run-0010",
                "manual",
                "AAPL",
                Arc::new(TestCalibration),
                now(),
            )
            .await
            .unwrap_err();
        assert_eq!(code(err), ErrorCode::PolicyRejected);
        let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.workflow_run")
            .fetch_one(&d.owner)
            .await
            .unwrap();
        assert_eq!(runs, 0);
    }

    /// The wall-clock driver's tick: the bar is the session minute; a decision nobody approved
    /// expires on the wall clock and the run abstains, ending its clock.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_wall_clock_tick_moves_the_bar_and_expires_an_unapproved_decision(pool: PgPool) {
        let d = desk(pool, Duration::seconds(1)).await;
        let out = d
            .start(
                "market-run-0011",
                "manual",
                "AAPL",
                Arc::new(TestCalibration),
                now(),
            )
            .await
            .unwrap();
        assert_eq!(out.status, "Review ready");
        let worker = role_pool(&d.owner, "desk_worker").await;
        let tick = storage::clock::market_tick(
            &worker,
            d.t.ids.tenant,
            out.run_id,
            now() + Duration::seconds(90) - Duration::seconds(45),
        )
        .await
        .unwrap();
        assert_eq!(
            (tick.bar, tick.closed_bar, tick.last_bar, tick.terminal),
            (30, Some(29), 389, false)
        );
        let tick = storage::clock::market_tick(
            &worker,
            d.t.ids.tenant,
            out.run_id,
            now() + Duration::seconds(61),
        )
        .await
        .unwrap();
        assert_eq!((tick.bar, tick.terminal), (31, true));
        assert_eq!(
            d.text(&format!(
                "SELECT status || ':' || terminal_reason_code FROM desk.workflow_run WHERE run_id = '{}'",
                out.run_id
            ))
            .await,
            "Abstained:EXPIRED"
        );
        assert_eq!(d.text("SELECT status FROM desk.decision").await, "expired");
        // Fixture runs are not driven by the wall clock.
        assert!(storage::clock::market_tick(
            &worker,
            d.t.ids.tenant,
            domain::ids::RunId::new_v4(),
            now()
        )
        .await
        .is_err());
    }

    /// A Market decision expires on the wall clock: approving after it is refused.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_market_decision_expires_on_the_wall_clock(pool: PgPool) {
        let d = desk(pool, Duration::seconds(1)).await;
        let out = d
            .start(
                "market-run-0007",
                "manual",
                "AAPL",
                Arc::new(TestCalibration),
                now(),
            )
            .await
            .unwrap();
        let id = out.decision_id.expect("a decision");
        let mut t = tx::scoped_read(&d.api, d.t.ids.tenant).await.unwrap();
        let dto = storage::decisions::get_decision(&mut t, id).await.unwrap();
        drop(t);
        let err = storage::admission::accept_gated(
            &d.api,
            &storage::decisions::PrincipalCtx {
                tenant: d.t.ids.tenant,
                user: Some(d.t.ids.user),
            },
            storage::admission::ApproveInput {
                decision_id: id,
                proposal_digest: dto.proposal_digest.clone(),
                account_id: dto.proposal.account_id,
                environment: dto.proposal.environment,
                expires_at: dto.expires_at,
                idem_key: "approve-market-0002".into(),
            },
            false,
            storage::admission::LiveGate {
                operator_enabled: false,
                now: now() + Duration::seconds(61),
            },
        )
        .await
        .unwrap_err();
        assert_eq!(code(err), ErrorCode::Expired);
        let intents: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.order_intent")
            .fetch_one(&d.owner)
            .await
            .unwrap();
        assert_eq!(intents, 0);
    }

    /// A proposal that cannot be priced (a quote off the cent grid) abstains with its reason.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_unpriceable_quote_abstains_with_its_reason(pool: PgPool) {
        let d = desk(pool, Duration::seconds(1)).await;
        sqlx::query("UPDATE desk.market_observation SET ask = 189.375 WHERE kind = 'quote'")
            .execute(&d.owner)
            .await
            .unwrap();
        let out = d
            .start(
                "market-run-0008",
                "manual",
                "AAPL",
                Arc::new(TestCalibration),
                now(),
            )
            .await
            .unwrap();
        assert_eq!(out.status, "Abstained", "{out:?}");
        assert_eq!(out.reason_code.as_deref(), Some("NO_EXECUTABLE_QUOTE"));
        assert_eq!(out.decision_id, None);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_market_run_needs_the_session_fresh_data_and_a_listed_symbol(pool: PgPool) {
        let d = desk(pool, Duration::seconds(1)).await;
        let none = || Arc::new(NoCalibration) as Arc<dyn ScoringSource>;
        let after_close: DateTime<Utc> = "2026-12-01T21:30:00Z".parse().unwrap();
        assert_eq!(
            code(
                d.start("market-run-0003", "manual", "AAPL", none(), after_close)
                    .await
                    .unwrap_err()
            ),
            ErrorCode::PolicyRejected
        );
        assert_eq!(
            code(
                d.start("market-run-0004", "manual", "MSFT", none(), now())
                    .await
                    .unwrap_err()
            ),
            ErrorCode::Validation
        );
        assert_eq!(
            code(
                d.start("market-run-0005", "replay", "AAPL", none(), now())
                    .await
                    .unwrap_err()
            ),
            ErrorCode::PolicyRejected
        );
        // Two minutes later nothing new arrived: stale.
        let later = now() + Duration::minutes(2);
        assert_eq!(
            code(
                d.start("market-run-0006", "manual", "AAPL", none(), later)
                    .await
                    .unwrap_err()
            ),
            ErrorCode::PolicyRejected
        );
        let runs: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM desk.workflow_run WHERE run_source = 'market'",
        )
        .fetch_one(&d.owner)
        .await
        .unwrap();
        assert_eq!(runs, 0);
    }
}
