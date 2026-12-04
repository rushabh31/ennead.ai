//! FIX-MKT2: market mark, Market runs in the read models, the Market run snapshot.
//! Handlers run as `desk_api` / `desk_worker` (row-level security is real).
use chrono::{DateTime, Duration, Utc};
use domain::ids::{ConnectionId, TenantId};
use market::source::{MarketBar, MarketQuote, MarketTrade};
use market::Universe;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use storage::market_data::{self as md, MarkSource};
use storage::testkit::{role_pool, second_tenant, seeded, SeededTenant};
use storage::tx;

fn now() -> DateTime<Utc> {
    "2026-12-01T15:00:00Z".parse().unwrap()
}

fn alpaca(t: &SeededTenant) -> ConnectionId {
    t.ids.connections[1]
}

async fn list(api: &PgPool, tenant: TenantId, c: ConnectionId, symbols: &[&str], age: Option<i32>) {
    let mut t = tx::scoped(api, tenant).await.unwrap();
    md::set_universe(
        &mut t,
        c,
        &Universe::new(symbols.iter().copied()).unwrap(),
        age,
    )
    .await
    .unwrap();
    t.commit().await.unwrap();
}

fn quote(ts: DateTime<Utc>, bid: rust_decimal::Decimal) -> MarketQuote {
    MarketQuote {
        symbol: "AAPL".into(),
        bid,
        ask: bid + dec!(0.05),
        bid_size: dec!(1),
        ask_size: dec!(1),
        venue_ts: ts,
        received_at: ts,
        feed: "iex".into(),
    }
}

fn bar(start: DateTime<Utc>, close: rust_decimal::Decimal) -> MarketBar {
    MarketBar {
        symbol: "AAPL".into(),
        start,
        open: close,
        high: close,
        low: close,
        close,
        volume: dec!(100),
        trade_count: Some(1),
        vwap: None,
        received_at: start + Duration::seconds(61),
        feed: "iex".into(),
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn mark_is_the_newest_fresh_observation_at_or_before_at(owner: PgPool) {
    let a = seeded(&owner).await;
    let b = second_tenant(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let worker = role_pool(&owner, "desk_worker").await;
    let c = alpaca(&a);
    let account = a.ids.paper_account;
    let read = |at: DateTime<Utc>| {
        let api = api.clone();
        async move {
            let mut t = tx::scoped_read(&api, a.ids.tenant).await.unwrap();
            md::mark(&mut t, account, "AAPL", at).await.unwrap()
        }
    };
    // Not listed: no mark.
    assert_eq!(read(now()).await, None);
    list(&api, a.ids.tenant, c, &["AAPL"], Some(60_000)).await;
    // Listed but nothing ingested: no mark.
    assert_eq!(read(now()).await, None);

    let mut t = tx::scoped(&worker, a.ids.tenant).await.unwrap();
    md::record_bars(
        &mut t,
        c,
        &[bar(now() - Duration::minutes(2), dec!(101))],
        now(),
    )
    .await
    .unwrap();
    md::record_quotes(
        &mut t,
        c,
        &[quote(now() - Duration::seconds(30), dec!(100))],
    )
    .await
    .unwrap();
    // A quote after `at` must never be used for a mark at `at`.
    md::record_quotes(&mut t, c, &[quote(now() + Duration::seconds(5), dec!(150))])
        .await
        .unwrap();
    t.commit().await.unwrap();

    let m = read(now()).await.expect("a fresh quote exists");
    assert_eq!(m.price, dec!(100));
    assert_eq!(m.source, MarkSource::QuoteBid);
    assert_eq!(m.connection_id, c);
    assert_eq!(m.age_ms, 30_000);

    // 70 s later both quotes (now-30s, now+5s) and the bar are older than 60 s: no mark.
    assert_eq!(read(now() + Duration::seconds(70)).await, None);

    // Before the quote existed, the closed bar (ended at now-1m) is the mark.
    let m = read(now() - Duration::seconds(40)).await.unwrap();
    assert_eq!(m.source, MarkSource::BarClose);
    assert_eq!(m.price, dec!(101));
    assert_eq!(m.observed_at, now() - Duration::minutes(1));

    // A trade is used when it is the only fresh thing.
    let mut t = tx::scoped(&worker, a.ids.tenant).await.unwrap();
    md::record_trades(
        &mut t,
        c,
        &[MarketTrade {
            symbol: "AAPL".into(),
            price: dec!(99.5),
            size: dec!(10),
            venue_ts: now() + Duration::seconds(40),
            received_at: now() + Duration::seconds(40),
            feed: "iex".into(),
        }],
    )
    .await
    .unwrap();
    t.commit().await.unwrap();
    let m = read(now() + Duration::seconds(70)).await.unwrap();
    assert_eq!((m.source, m.price), (MarkSource::Trade, dec!(99.5)));

    // Another tenant sees nothing (row-level security).
    let mut t = tx::scoped_read(&api, b.ids.tenant).await.unwrap();
    assert_eq!(
        md::mark(&mut t, account, "AAPL", now()).await.unwrap(),
        None
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_universe_may_not_allow_quotes_older_than_a_minute(owner: PgPool) {
    let a = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let mut t = tx::scoped(&api, a.ids.tenant).await.unwrap();
    let u = Universe::new(["AAPL"]).unwrap();
    assert!(md::set_universe(&mut t, alpaca(&a), &u, Some(3_600_000))
        .await
        .is_err());
    assert!(md::set_universe(&mut t, alpaca(&a), &u, Some(60_001))
        .await
        .is_err());
    md::set_universe(&mut t, alpaca(&a), &u, Some(60_000))
        .await
        .unwrap();
}

/// R-E 8: a symbol added after the feed was chosen takes the connection's feed.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_symbol_added_later_takes_the_connections_feed(owner: PgPool) {
    let a = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let mut t = tx::scoped(&api, a.ids.tenant).await.unwrap();
    let one = Universe::new(["MSFT"]).unwrap();
    md::set_universe(&mut t, alpaca(&a), &one, None)
        .await
        .unwrap();
    md::set_universe_feed(&mut t, alpaca(&a), "sip")
        .await
        .unwrap();
    let two = Universe::new(["AAPL", "MSFT"]).unwrap();
    md::set_universe(&mut t, alpaca(&a), &two, None)
        .await
        .unwrap();
    let feeds: Vec<String> = sqlx::query_scalar(
        "SELECT feed FROM desk.market_universe WHERE connection_id = $1 AND enabled ORDER BY symbol",
    )
    .bind(alpaca(&a).as_uuid())
    .fetch_all(&mut *t)
    .await
    .unwrap();
    assert_eq!(feeds, ["sip", "sip"]);
    assert_eq!(md::universe_feed(&mut t, alpaca(&a)).await.unwrap(), "sip");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn bar_resume_and_the_latest_bar_at_or_before(owner: PgPool) {
    let a = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let worker = role_pool(&owner, "desk_worker").await;
    let c = alpaca(&a);
    list(&api, a.ids.tenant, c, &["AAPL", "MSFT"], None).await;
    let mut t = tx::scoped(&worker, a.ids.tenant).await.unwrap();
    // MSFT has no bar yet: resume from the cap.
    assert_eq!(md::bar_resume_from(&mut t, c).await.unwrap(), None);
    let mut msft = bar(now() - Duration::minutes(40), dec!(400));
    msft.symbol = "MSFT".into();
    md::record_bars(
        &mut t,
        c,
        &[bar(now() - Duration::minutes(5), dec!(101)), msft],
        now(),
    )
    .await
    .unwrap();
    // The furthest-behind symbol decides where the next poll resumes.
    assert_eq!(
        md::bar_resume_from(&mut t, c).await.unwrap(),
        Some(now() - Duration::minutes(40))
    );
    // Minute now-2 has no bar: the exit rule reads the newest closed one before it.
    let b = md::latest_bar_at_or_before(&mut t, c, "AAPL", now() - Duration::minutes(1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (b.start, b.close),
        (now() - Duration::minutes(5), dec!(101))
    );
    // A bar still open at `at` is not returned.
    assert!(
        md::latest_bar_at_or_before(&mut t, c, "AAPL", now() - Duration::minutes(5))
            .await
            .unwrap()
            .is_none()
    );
}

/// Lead follow-up 2: a symbol serves a book only from that book's own Alpaca connection; on the
/// live book only from the connection live access chose.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn each_book_reads_only_its_own_connections_universe(owner: PgPool) {
    use storage::live_access::{self, BrokerInput, LiveBroker};
    let a = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    live_access::save_broker(
        &api,
        a.ids.tenant,
        a.ids.user,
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
    let chosen: uuid::Uuid = sqlx::query_scalar("SELECT connection_id FROM desk.live_access")
        .fetch_one(&owner)
        .await
        .unwrap();
    let chosen = ConnectionId::from_uuid(chosen);
    // A second live Alpaca connection that live access did not choose.
    let other = ConnectionId::from_uuid(uuid::Uuid::new_v4());
    sqlx::query(
        "INSERT INTO desk.broker_connection (tenant_id, connection_id, account_id, environment,
           broker, display_name, external_account_ref, support_status)
         VALUES ($1, $2, $3, 'live', 'alpaca', 'Other', 'other-live-ref', 'proposed')",
    )
    .bind(a.ids.tenant.as_uuid())
    .bind(other.as_uuid())
    .bind(a.ids.live_account.as_uuid())
    .execute(&owner)
    .await
    .unwrap();
    let serves = |account: domain::ids::AccountId| {
        let api = api.clone();
        async move {
            let mut t = tx::scoped_read(&api, a.ids.tenant).await.unwrap();
            md::symbol_connection(&mut t, account, "AAPL")
                .await
                .unwrap()
                .map(|(c, _)| c)
        }
    };
    // Listed only on the paper connection: the paper book, never the live one.
    list(&api, a.ids.tenant, alpaca(&a), &["AAPL"], None).await;
    assert_eq!(serves(a.ids.paper_account).await, Some(alpaca(&a)));
    assert_eq!(serves(a.ids.live_account).await, None);
    // Listed on a live connection live access did not choose: still not the live book.
    list(&api, a.ids.tenant, other, &["AAPL"], None).await;
    assert_eq!(serves(a.ids.live_account).await, None);
    // Listed on the chosen live connection: the live book; the paper book keeps its own.
    list(&api, a.ids.tenant, chosen, &["AAPL"], None).await;
    assert_eq!(serves(a.ids.live_account).await, Some(chosen));
    list(&api, a.ids.tenant, alpaca(&a), &["MSFT"], None).await;
    assert_eq!(serves(a.ids.paper_account).await, None);
}

#[test]
fn a_running_market_runs_stream_ticks_each_wall_minute() {
    let clock = |kind: &str, now: &str, bar: u32, terminal: bool| {
        serde_json::from_value::<storage::clock::RunClockDto>(serde_json::json!({
            "clock_kind": kind, "bar": bar, "last_bar": 389,
            "session_start": "2026-12-01T14:30:00Z", "now": now, "pace_mode": "stream",
            "pace_ms": 0, "speed": 1, "paused": false, "awaiting": null, "terminal": terminal,
        }))
        .unwrap()
    };
    use storage::runs_read::stream_clock_key as key;
    // Wall clock, running: the key moves with the wall minute although the stored bar does not.
    let a = key(&clock("wall", "2026-12-01T15:00:10Z", 30, false));
    let b = key(&clock("wall", "2026-12-01T15:00:50Z", 30, false));
    let c = key(&clock("wall", "2026-12-01T15:01:05Z", 30, false));
    assert_eq!((a, b, c), (30, 30, 31));
    // Terminal wall run and simulated runs: the stored bar, as before.
    assert_eq!(key(&clock("wall", "2026-12-01T15:09:00Z", 30, true)), 30);
    assert_eq!(
        key(&clock("simulated", "2026-11-20T15:09:00Z", 7, false)),
        7
    );
}

#[test]
fn choose_mark_prefers_a_fresh_bid_and_refuses_stale_data() {
    let at = now();
    let old = Some((dec!(10), at - Duration::seconds(120)));
    let fresh_bar = Some((dec!(11), at - Duration::seconds(10)));
    let fresh_trade = Some((dec!(12), at - Duration::seconds(5)));
    assert_eq!(md::choose_mark(old, old, old, at, 60_000), None);
    assert_eq!(
        md::choose_mark(None, fresh_bar, fresh_trade, at, 60_000).map(|m| m.1),
        Some(MarkSource::Trade)
    );
    assert_eq!(
        md::choose_mark(Some((dec!(9), at)), fresh_bar, fresh_trade, at, 60_000).map(|m| m.0),
        Some(dec!(9))
    );
    // Future observations are never fresh.
    assert_eq!(
        md::choose_mark(
            Some((dec!(9), at + Duration::seconds(1))),
            None,
            None,
            at,
            60_000
        ),
        None
    );
}

// ---------- Market runs in the read models (R5-1, R5-6, R4-5, R5-2 server side) ----------

mod market_reads {
    use super::*;
    use std::path::PathBuf;
    use std::sync::Arc;
    use storage::market_runs::{start_market_run, MarketRunStart, StartMarketRunInput};
    use storage::scoring::{Calibration, NoCalibration, ScoringSource};

    fn strategies() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../strategies")
    }

    fn open() -> DateTime<Utc> {
        "2026-12-01T14:30:00Z".parse().unwrap()
    }

    pub struct Desk {
        pub owner: PgPool,
        pub api: PgPool,
        pub worker: PgPool,
        pub t: SeededTenant,
    }

    /// The setup of `market_run_start.rs`: AAPL listed on the paper Alpaca connection, today's
    /// session, a quote 1 s old (bid 189.30), 30 closed bars, the mandate pinning market versions.
    pub async fn desk(owner: PgPool) -> Desk {
        let t = seeded(&owner).await;
        let api = role_pool(&owner, "desk_api").await;
        let worker = role_pool(&owner, "desk_worker").await;
        let c = alpaca(&t);
        list(&api, t.ids.tenant, c, &["AAPL"], None).await;
        let mut w = tx::scoped(&worker, t.ids.tenant).await.unwrap();
        md::record_sessions(
            &mut w,
            c,
            &[market::session::TradingSession {
                date: "2026-12-01".parse().unwrap(),
                open_at: open(),
                close_at: "2026-12-01T21:00:00Z".parse().unwrap(),
            }],
            now(),
        )
        .await
        .unwrap();
        let mut q = quote(now() - Duration::seconds(1), dec!(189.30));
        q.ask = dec!(189.37);
        md::record_quotes(&mut w, c, &[q]).await.unwrap();
        let bars: Vec<MarketBar> = (0..30)
            .map(|i| {
                let px = dec!(189.00) + rust_decimal::Decimal::from(i) * dec!(0.01);
                let mut b = bar(open() + Duration::minutes(i), px);
                b.high = px + dec!(0.05);
                b.low = px - dec!(0.05);
                b.volume = dec!(1000);
                // Minute 29 breaks out above the previous five highs: range-breakout@3's own
                // signal (R3-5) asks to enter.
                if i == 29 {
                    b.close = dec!(189.50);
                    b.high = dec!(189.55);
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

    /// TEST-ONLY calibration (as in `market_run_start.rs`); production never loads one.
    pub struct TestCalibration;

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
        pub async fn start(&self, key: &str, scoring: Arc<dyn ScoringSource>) -> MarketRunStart {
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
                scoring,
                now(),
                false,
            )
            .await
            .unwrap()
        }

        /// A qualifying run approved, its entry acknowledged and 4 shares bought at 189.30.
        pub async fn open_position(&self) -> MarketRunStart {
            let out = self
                .start("market-read-0002", Arc::new(TestCalibration))
                .await;
            let id = out.decision_id.expect("a decision");
            let mut t = tx::scoped_read(&self.api, self.t.ids.tenant).await.unwrap();
            let dto = storage::decisions::get_decision(&mut t, id).await.unwrap();
            drop(t);
            let principal = storage::decisions::PrincipalCtx {
                tenant: self.t.ids.tenant,
                user: Some(self.t.ids.user),
            };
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
            .execute(&self.owner)
            .await
            .unwrap();
            storage::admission::accept_gated(
                &self.api,
                &principal,
                storage::admission::ApproveInput {
                    decision_id: id,
                    proposal_digest: dto.proposal_digest.clone(),
                    account_id: dto.proposal.account_id,
                    environment: dto.proposal.environment,
                    expires_at: dto.expires_at,
                    idem_key: "approve-market-read".into(),
                },
                false,
                storage::admission::LiveGate {
                    operator_enabled: false,
                    now: now() + Duration::seconds(5),
                },
            )
            .await
            .unwrap();
            let client: String = sqlx::query_scalar(
                "UPDATE desk.order_intent SET state = 'acknowledged', broker_order_id = 'B-1'
                  WHERE kind = 'entry' RETURNING client_order_id",
            )
            .fetch_one(&self.owner)
            .await
            .unwrap();
            let fill = brokers::BrokerFill {
                execution_id: "E1".into(),
                client_order_id: Some(client),
                side: execution::Side::Buy,
                qty: 4,
                price: dec!(189.30),
                fee: dec!(0.00),
                venue_time: "2026-12-01T15:00:10Z".parse().unwrap(),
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
            .unwrap();
            out
        }

        /// Every account read the web app polls must answer (R5-1).
        pub async fn reads_answer(&self, at: DateTime<Utc>) -> Reads {
            let (tenant, account) = (self.t.ids.tenant, self.t.ids.paper_account);
            let mut t = tx::scoped(&self.api, tenant).await.unwrap();
            let summary = storage::summary::account_summary_at(&mut t, account, at)
                .await
                .expect("account summary");
            let equity = storage::summary::equity_history_at(&mut t, account, "1W", None, at)
                .await
                .expect("equity history");
            let journal = storage::orders_read::journal_at(&mut t, account, at)
                .await
                .expect("order journal");
            t.commit().await.unwrap();
            let flatten =
                storage::orders_read::preview_flatten_at(&self.api, tenant, account, None, at)
                    .await
                    .expect("flatten preview");
            Reads {
                summary,
                equity,
                journal,
                flatten,
            }
        }
    }

    pub struct Reads {
        pub summary: storage::summary::AccountSummaryDto,
        pub equity: storage::summary::EquityHistoryDto,
        pub journal: storage::orders_read::OrderJournalReadDto,
        pub flatten: storage::orders_read::FlattenPlanReadDto,
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn reads_answer_after_an_abstained_market_run(owner: PgPool) {
        let d = desk(owner).await;
        let out = d.start("market-read-0001", Arc::new(NoCalibration)).await;
        assert_eq!(out.status, "Abstained");
        let r = d.reads_answer(now()).await;
        assert!(
            r.summary.session_label.contains("Market session"),
            "{}",
            r.summary.session_label
        );
        assert!(!r.summary.session_label.contains("Synthetic"));
        assert_eq!(r.summary.open_shares, 0);
        assert!(r.equity.points.len() > 1);
        assert!(r.flatten.estimated_price.is_none());
        let item = r.journal.items.iter().find(|i| i.run.run_id == out.run_id);
        if let Some(item) = item {
            assert_eq!(item.mark_price, None);
        }
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn reads_answer_and_mark_from_market_data_while_a_market_position_is_open(owner: PgPool) {
        let d = desk(owner).await;
        let out = d.open_position().await;
        // 10 s after the start the quote (bid 189.30, 11 s old) is fresh.
        let at = now() + Duration::seconds(10);
        let r = d.reads_answer(at).await;
        assert_eq!(r.summary.open_shares, 4);
        // A Market book inside the real session says so (not "synthetic").
        assert_eq!(
            r.summary.market_session,
            storage::summary::MarketSession::Regular
        );
        assert_eq!(
            r.flatten.market_session,
            storage::summary::MarketSession::Regular
        );
        let item = r
            .journal
            .items
            .iter()
            .find(|i| i.run.run_id == out.run_id)
            .expect("the Market run is in the journal");
        assert_eq!(item.avg_entry_price.as_deref(), Some("189.30"));
        assert_eq!(item.mark_price.as_deref(), Some("189.30"));
        assert_eq!(item.market_pnl.as_deref(), Some("0.00"));
        assert_eq!(r.flatten.estimated_price.as_deref(), Some("189.30"));
        let v = r
            .summary
            .market_valuation
            .expect("Market lots are reported");
        assert_eq!((v.open_lots, v.marked_lots, v.at_cost_lots), (1, 1, 0));

        // Two minutes later nothing is fresh: no mark is invented, the lot is carried at cost
        // and the summary says so.
        let late = now() + Duration::minutes(3);
        let r = d.reads_answer(late).await;
        let item = r
            .journal
            .items
            .iter()
            .find(|i| i.run.run_id == out.run_id)
            .unwrap();
        assert_eq!(item.mark_price, None);
        assert_eq!(item.market_pnl, None);
        assert_eq!(r.flatten.estimated_price, None);
        let v = r.summary.market_valuation.unwrap();
        assert_eq!((v.open_lots, v.marked_lots, v.at_cost_lots), (1, 0, 1));
        assert!(r.summary.data_age_ms > 60_000, "{}", r.summary.data_age_ms);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_book_without_market_runs_has_no_market_valuation(owner: PgPool) {
        // The seeded paper book has no Market runs: no market valuation block at all.
        let d = desk(owner).await;
        let r = d.reads_answer(now()).await;
        assert!(r.summary.market_valuation.is_none());
    }

    async fn snapshot(d: &Desk, run: domain::ids::RunId, at: DateTime<Utc>) -> serde_json::Value {
        let mut t = tx::scoped_snapshot(&d.api, d.t.ids.tenant).await.unwrap();
        let dto = storage::runs_read::get(&mut t, run, domain::enums::Environment::Paper)
            .await
            .unwrap();
        assert!(dto.fixture.is_none());
        let snap = storage::runs_read::market_snapshot(&mut t, dto, at, false)
            .await
            .expect("a Market run has a snapshot");
        serde_json::to_value(snap).unwrap()
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_abstained_market_run_has_a_snapshot(owner: PgPool) {
        let d = desk(owner).await;
        let out = d.start("market-read-0003", Arc::new(NoCalibration)).await;
        let s = snapshot(&d, out.run_id, now()).await;
        assert_eq!(s["run_source"], "market");
        assert_eq!(s["run"]["market_symbol"], "AAPL");
        assert_eq!(s["instrument"]["symbol"], "AAPL");
        assert!(s["session_label"]
            .as_str()
            .unwrap()
            .contains("Market session · AAPL"));
        // Clock at minute 30: bars 0..=30, all from the venue (30 closed bars, minute 30 open).
        assert_eq!(s["clock"]["clock_kind"], "wall");
        assert_eq!(s["bars"].as_array().unwrap().len(), 31);
        assert_eq!(s["market"]["bars_from_venue"], 30);
        assert_eq!(s["market"]["last_bar"], 389);
        assert_eq!(s["market"]["quote"]["bid"], "189.30");
        assert_eq!(s["market"]["quote"]["freshness"], "fresh");
        assert_eq!(s["market"]["mark"]["source"], "quote_bid");
        assert_eq!(s["market"]["decision_expires_at"], serde_json::Value::Null);
        assert_eq!(s["market"]["scoring_source"], "no calibration");
        assert_eq!(s["live_authority"], false);
        // No fixture narrative on a real run: the News analyst's line is its own, and no role
        // is "Illustrative fixture".
        let roles = s["role_states"].as_array().unwrap();
        assert_eq!(roles.len(), 9);
        // Every lane of an abstained Market run is skipped and shows the role's own newest line
        // (FIX3-NEWS): the News analyst's vendor-news line, every other role's no-model-call
        // reason; never fixture text.
        assert_eq!(roles[1]["one_line"], "AAPL: no fresh vendor news.");
        assert!(roles
            .iter()
            .filter(|r| r["role"] != "news_analyst")
            .all(|r| r["one_line"]
                .as_str()
                .unwrap()
                .starts_with("No model call: ")));
        assert!(roles
            .iter()
            .all(|r| r["usage_source"] != "Illustrative fixture" && r["source"] == ""));
        // The per-bar series are as long as the bars.
        assert_eq!(s["quote_by_bar"].as_array().unwrap().len(), 31);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_market_run_with_a_decision_and_a_position_has_a_snapshot(owner: PgPool) {
        let d = desk(owner).await;
        let out = d.open_position().await;
        let s = snapshot(&d, out.run_id, now() + Duration::seconds(10)).await;
        assert_eq!(
            s["market"]["decision_expires_at"],
            serde_json::json!(now() + Duration::seconds(60))
        );
        assert_eq!(s["market"]["decision_seconds_left"], 50);
        assert_eq!(s["position"]["held_qty"], 4);
        assert_eq!(s["position"]["avg_entry_price"], "189.30");
        assert_eq!(s["trade"]["entry_qty"], 4);
        assert!(s["decision"]["proposal"]["limit_price"].is_string());
        assert!(!s["plan"].is_null(), "the trade plan is projected");
        // The News analyst's lane shows its own line from this run, not fixture copy.
        assert_eq!(
            s["role_states"][1]["one_line"],
            "AAPL: no fresh vendor news."
        );
    }

    async fn book(
        d: &Desk,
        execution: &str,
        client: &str,
        side: execution::Side,
        qty: i64,
        price: rust_decimal::Decimal,
        at: &str,
    ) {
        let fill = brokers::BrokerFill {
            execution_id: execution.into(),
            client_order_id: Some(client.into()),
            side,
            qty,
            price,
            fee: dec!(0.02),
            venue_time: at.parse().unwrap(),
            raw_digest: "sha256:raw".into(),
            symbol: Some("AAPL".into()),
        };
        storage::booking::book_execution(
            &d.worker,
            d.t.ids.tenant,
            d.t.ids.paper_account,
            domain::enums::Environment::Paper,
            &fill,
            None,
        )
        .await
        .unwrap();
    }

    /// R4-6: a closed Market trade gets a receipt from its own facts (no fixture), final without
    /// an outcome review, and an abstained Market run gets an abstained receipt.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn market_runs_get_receipts(owner: PgPool) {
        let d = desk(owner).await;
        let abstained = d.start("market-read-0004", Arc::new(NoCalibration)).await;
        let body: serde_json::Value = sqlx::query_scalar(
            "SELECT body FROM desk.receipt_revision WHERE run_id = $1 ORDER BY revision DESC LIMIT 1",
        )
        .bind(abstained.run_id.as_uuid())
        .fetch_one(&d.owner)
        .await
        .expect("an abstained Market run has a receipt");
        assert_eq!(body["receipt_kind"], "abstained");
        assert_eq!(
            body["simulation_label"],
            "Paper receipt · Real market data · No order was submitted"
        );

        let out = d.open_position().await;
        let entry: String = sqlx::query_scalar(
            "SELECT client_order_id FROM desk.order_intent WHERE kind = 'entry' AND run_id = $1",
        )
        .bind(out.run_id.as_uuid())
        .fetch_one(&d.owner)
        .await
        .unwrap();
        book(
            &d,
            "E2",
            &entry,
            execution::Side::Buy,
            6,
            dec!(189.37),
            "2026-12-01T15:02:00Z",
        )
        .await;
        // Closes from ingested bars: minute 33 at 192.10 (scale-out 6), minute 34 at 191.40
        // (trailing exit of the rest).
        let mut w = tx::scoped(&d.worker, d.t.ids.tenant).await.unwrap();
        md::record_bars(
            &mut w,
            alpaca(&d.t),
            &[
                bar(open() + Duration::minutes(33), dec!(192.10)),
                bar(open() + Duration::minutes(34), dec!(191.40)),
            ],
            "2026-12-01T15:05:00Z".parse().unwrap(),
        )
        .await
        .unwrap();
        w.commit().await.unwrap();
        for minute in [33, 34] {
            storage::positions::supervise_wall(
                &d.worker,
                d.t.ids.tenant,
                out.run_id,
                Some(minute),
                chrono::Utc::now(),
            )
            .await
            .unwrap();
        }
        let exits: Vec<(String, i64)> = sqlx::query_as(
            "UPDATE desk.order_intent SET state = 'acknowledged', broker_order_id = 'X-' || quantity
              WHERE kind = 'exit' AND run_id = $1 RETURNING client_order_id, quantity",
        )
        .bind(out.run_id.as_uuid())
        .fetch_all(&d.owner)
        .await
        .unwrap();
        assert_eq!(exits.iter().map(|e| e.1).sum::<i64>(), 10, "{exits:?}");
        for (i, (client, qty)) in exits.iter().enumerate() {
            book(
                &d,
                &format!("S{i}"),
                client,
                execution::Side::Sell,
                *qty,
                dec!(191.50),
                "2026-12-01T15:06:00Z",
            )
            .await;
        }
        let body: serde_json::Value = sqlx::query_scalar(
            "SELECT body FROM desk.receipt_revision WHERE run_id = $1 ORDER BY revision DESC LIMIT 1",
        )
        .bind(out.run_id.as_uuid())
        .fetch_one(&d.owner)
        .await
        .expect("a closed Market trade has a receipt");
        assert_eq!(body["receipt_kind"], "trade");
        assert_eq!(body["status"], "final");
        assert_eq!(
            body["simulation_label"],
            "Paper receipt · Alpaca paper execution · Real market data"
        );
        assert_eq!(body["execution_source"], "alpaca_paper");
        assert_eq!(body["unique_executions"], 2 + exits.len());
        assert_eq!(body["open_quantity"], 0);
        // 10 bought (4 @ 189.30 fee 0, 6 @ 189.37 fee 0.02), 10 sold @ 191.50 (fees 0.02 each).
        assert_eq!(body["entry_basis"], "1893.42");
        assert_eq!(body["exit_proceeds"], "1915.00");
        // No model ran and no allocation exists outside fixture sessions: net = cash change.
        assert_eq!(body["llm_total"], "0.00");
        // No allocation pool exists outside fixture sessions: the receipt says so, not "0.00".
        assert!(body.get("llm_allocated").is_none() && body.get("other_allocated").is_none());
        assert_eq!(
            body["allocation_note"],
            storage::settlement::MARKET_ALLOCATION_NOTE
        );
        let r = d.reads_answer(now() + Duration::minutes(10)).await;
        assert_eq!(
            r.summary.net_trade_contribution,
            body["net_contribution"]
                .as_str()
                .unwrap()
                .parse::<rust_decimal::Decimal>()
                .unwrap()
        );
        let v = r.summary.market_valuation.unwrap();
        assert_eq!((v.open_lots, v.trades_without_final_receipt), (0, 0));
        // The other receipt readers take Market receipts too.
        let mut t = tx::scoped(&d.api, d.t.ids.tenant).await.unwrap();
        let list = storage::summary::receipts_list(&mut t, d.t.ids.paper_account)
            .await
            .expect("receipts list");
        assert!(serde_json::to_string(&list)
            .unwrap()
            .contains(&out.run_id.to_string()));
        storage::summary::performance(&mut t, d.t.ids.paper_account)
            .await
            .expect("performance");
        drop(t);
        // Paper proof (lead decision 3): the closed Market trade on Alpaca paper counts; the same
        // receipt marked as a simulator fill, or an abstained Market run, never does.
        let proof = || async {
            let mut t = tx::scoped_read(&d.api, d.t.ids.tenant).await.unwrap();
            storage::live_access::paper_proof(&mut t)
                .await
                .unwrap()
                .closed_trades
        };
        let with_market = proof().await;
        assert!(with_market >= 1);
        sqlx::query(
            "UPDATE desk.receipt_revision
                SET body = jsonb_set(body, '{execution_source}', '\"simulation\"')
              WHERE run_id = $1",
        )
        .bind(out.run_id.as_uuid())
        .execute(&d.owner)
        .await
        .unwrap();
        assert_eq!(
            proof().await,
            with_market - 1,
            "a Market simulator fill is no proof"
        );
        // The body conforms to receipt.v1.json (checked by the repo's validator).
        let dir = std::env::temp_dir().join(format!("fix-mkt2-receipt-{}", out.run_id));
        std::fs::write(&dir, serde_json::to_vec(&body).unwrap()).unwrap();
        let ok = std::process::Command::new("python3")
            .arg("-c")
            .arg(
                "import json,sys,jsonschema,pathlib;\
                 root=pathlib.Path(sys.argv[1]);\
                 s=json.loads((root/'contracts/schemas/receipt.v1.json').read_text());\
                 d=json.loads((root/'contracts/schemas/defs.v1.json').read_text());\
                 r=jsonschema.RefResolver(base_uri=(root/'contracts/schemas/').as_uri()+'/',referrer=s,store={'defs.v1.json':d});\
                 jsonschema.validate(json.loads(pathlib.Path(sys.argv[2]).read_text()),s,resolver=r)",
            )
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
            .arg(&dir)
            .status();
        if let Ok(status) = ok {
            assert!(
                status.success(),
                "the Market receipt must match receipt.v1.json"
            );
        }
    }

    /// R3-11: an expired Market decision is requoted from the newest observation: a new run,
    /// snapshot and decision through the same gates, never the old quote; once only.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_expired_market_decision_is_requoted_from_fresh_data(owner: PgPool) {
        let d = desk(owner).await;
        let first = d
            .start("market-requote-01", Arc::new(TestCalibration))
            .await;
        assert_eq!(first.status, "Review ready", "{first:?}");
        let requote = |key: &'static str, at: DateTime<Utc>| {
            let d = &d;
            async move {
                storage::market_runs::requote_market_run(
                    &d.api,
                    d.t.ids.tenant,
                    first.run_id,
                    key.into(),
                    &strategies(),
                    Arc::new(TestCalibration),
                    at,
                    false,
                )
                .await
            }
        };
        // Still inside its 60 s: not requoted.
        let early = requote("market-requote-02", now() + Duration::seconds(30))
            .await
            .unwrap_err();
        assert_eq!(
            domain::error::ApiError::from(early).code,
            domain::error::ErrorCode::Conflict
        );
        // 90 s later the market has moved: a fresh quote, ask 189.60.
        let later = now() + Duration::seconds(90);
        let mut w = tx::scoped(&d.worker, d.t.ids.tenant).await.unwrap();
        let mut q = quote(later - Duration::seconds(1), dec!(189.55));
        q.ask = dec!(189.60);
        md::record_quotes(&mut w, alpaca(&d.t), &[q]).await.unwrap();
        w.commit().await.unwrap();
        // Even a mandate that authorises entries itself gets a person's approval on a requote.
        sqlx::query("UPDATE desk.mandate_version SET authority = 'auto_paper'")
            .execute(&d.owner)
            .await
            .unwrap();
        let next = requote("market-requote-03", later).await.unwrap();
        assert_ne!(next.run_id, first.run_id);
        assert_eq!(next.status, "Review ready", "{next:?}");
        let mut t = tx::scoped_read(&d.api, d.t.ids.tenant).await.unwrap();
        let dto = storage::decisions::get_decision(&mut t, next.decision_id.unwrap())
            .await
            .unwrap();
        drop(t);
        assert_eq!(
            dto.proposal.limit_price,
            dec!(189.60),
            "the new quote, not the old one"
        );
        assert_eq!(dto.expires_at, later + Duration::seconds(60));
        assert_eq!(dto.authority.as_str(), "approval_required");
        let of: Option<String> = sqlx::query_scalar(
            "SELECT payload->>'requote_of' FROM desk.trace_event
              WHERE run_id = $1 AND event_type = 'run.created'",
        )
        .bind(next.run_id.as_uuid())
        .fetch_one(&d.owner)
        .await
        .unwrap();
        assert_eq!(of, Some(first.run_id.to_string()));
        // Idempotent on the key; a second requote of the same run under another key is refused.
        let again = requote("market-requote-03", later).await.unwrap();
        assert_eq!(again.run_id, next.run_id);
        let twice = requote("market-requote-04", later).await.unwrap_err();
        assert_eq!(
            domain::error::ApiError::from(twice).code,
            domain::error::ErrorCode::Conflict
        );
    }

    /// Follow-up b: a minute without a stored bar is evaluated on the newest closed bar before
    /// it (`market_data::latest_bar_at_or_before`), so sparse IEX bars never skip an exit.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn exits_read_the_latest_bar_when_the_minute_has_none(owner: PgPool) {
        let d = desk(owner).await;
        let out = d.open_position().await;
        let entry: String = sqlx::query_scalar(
            "SELECT client_order_id FROM desk.order_intent WHERE kind = 'entry' AND run_id = $1",
        )
        .bind(out.run_id.as_uuid())
        .fetch_one(&d.owner)
        .await
        .unwrap();
        book(
            &d,
            "E2",
            &entry,
            execution::Side::Buy,
            6,
            dec!(189.37),
            "2026-12-01T15:02:00Z",
        )
        .await;
        let mut w = tx::scoped(&d.worker, d.t.ids.tenant).await.unwrap();
        md::record_bars(
            &mut w,
            alpaca(&d.t),
            &[bar(open() + Duration::minutes(33), dec!(192.10))],
            "2026-12-01T15:06:00Z".parse().unwrap(),
        )
        .await
        .unwrap();
        w.commit().await.unwrap();
        // Minutes 34 and 35 have no bar: minute 35 still sees 192.10 and scales out.
        storage::positions::supervise_wall(
            &d.worker,
            d.t.ids.tenant,
            out.run_id,
            Some(35),
            chrono::Utc::now(),
        )
        .await
        .unwrap();
        let exits: Vec<i64> = sqlx::query_scalar(
            "SELECT quantity FROM desk.order_intent WHERE kind = 'exit' AND run_id = $1",
        )
        .bind(out.run_id.as_uuid())
        .fetch_all(&d.owner)
        .await
        .unwrap();
        assert_eq!(exits, vec![6]);
    }

    /// Follow-up c: after a one-sided quote there is no executable price; approval (T1) must
    /// refuse, also with the stale-data guard switched off.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn approval_refuses_after_a_one_sided_quote(owner: PgPool) {
        let d = desk(owner).await;
        let out = d
            .start("market-onesided-1", Arc::new(TestCalibration))
            .await;
        let id = out.decision_id.expect("a decision");
        let mut w = tx::scoped(&d.worker, d.t.ids.tenant).await.unwrap();
        let mut q = quote(now() + Duration::seconds(4), dec!(0));
        q.ask = dec!(189.37);
        md::record_quotes(&mut w, alpaca(&d.t), &[q]).await.unwrap();
        w.commit().await.unwrap();
        let mut t = tx::scoped_read(&d.api, d.t.ids.tenant).await.unwrap();
        assert_eq!(
            md::latest_quote(&mut t, d.t.ids.paper_account, "AAPL")
                .await
                .unwrap(),
            None
        );
        let dto = storage::decisions::get_decision(&mut t, id).await.unwrap();
        drop(t);
        for guard_off in [false, true] {
            if guard_off {
                sqlx::query(
                    "INSERT INTO desk.account_guard (tenant_id, account_id, environment, stale_data)
                     VALUES ($1, $2, 'paper', false)
                     ON CONFLICT (tenant_id, account_id) DO UPDATE SET stale_data = false",
                )
                .bind(d.t.ids.tenant.as_uuid())
                .bind(d.t.ids.paper_account.as_uuid())
                .execute(&d.owner)
                .await
                .unwrap();
            }
            let r = storage::admission::accept_gated(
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
                    idem_key: format!("approve-onesided-{guard_off}"),
                },
                false,
                storage::admission::LiveGate {
                    operator_enabled: false,
                    now: now() + Duration::seconds(5),
                },
            )
            .await;
            let e = r.expect_err("no executable quote: refused");
            eprintln!(
                "guard off {guard_off}: {:?}",
                domain::error::ApiError::from(e)
            );
        }
        let entries: i64 =
            sqlx::query_scalar("SELECT count(*) FROM desk.order_intent WHERE kind = 'entry'")
                .fetch_one(&d.owner)
                .await
                .unwrap();
        assert_eq!(entries, 0, "no entry reserved without an executable quote");
    }

    /// Follow-up d: a connection's feed defaults to IEX, whose quote is indicative: 7 s after
    /// its venue time it no longer prices an entry (mandate quote age 5 s).
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_indicative_iex_quote_must_be_fresh_to_price_an_entry(owner: PgPool) {
        let d = desk(owner).await;
        let approve = |key: &'static str, at: DateTime<Utc>| {
            let d = &d;
            async move {
                let out = d.start(key, Arc::new(TestCalibration)).await;
                let id = out.decision_id.expect("a decision");
                let mut t = tx::scoped_read(&d.api, d.t.ids.tenant).await.unwrap();
                let dto = storage::decisions::get_decision(&mut t, id).await.unwrap();
                drop(t);
                storage::admission::accept_gated(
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
                        idem_key: format!("approve-{key}"),
                    },
                    false,
                    storage::admission::LiveGate {
                        operator_enabled: false,
                        now: at,
                    },
                )
                .await
            }
        };
        let mut t = tx::scoped_read(&d.api, d.t.ids.tenant).await.unwrap();
        assert_eq!(
            md::universe_feed(&mut t, alpaca(&d.t)).await.unwrap(),
            "iex"
        );
        drop(t);
        let e = approve("market-iex-00001", now() + Duration::seconds(6))
            .await
            .unwrap_err();
        let e = domain::error::ApiError::from(e);
        assert!(e.message.contains("indicative"), "{e:?}");
    }
}
