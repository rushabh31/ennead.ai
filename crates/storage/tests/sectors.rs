//! `desk.sector_map` (0048) and `storage::sectors`, read as `desk_worker`.
use domain::ids::RunId;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use std::collections::BTreeSet;
use storage::sectors::{sector_exposure, sector_of};
use storage::testkit::{role_pool, second_tenant, seeded, SeededTenant};
use storage::tx;

async fn lot(owner: &PgPool, t: &SeededTenant, instrument: &str, quantity: i64, cost: &str) {
    sqlx::query(&format!(
        "INSERT INTO desk.lot (tenant_id, lot_id, account_id, environment, mandate_id,
           instrument_id, open_execution_id, opened_at, quantity_initial, quantity_open,
           unit_cost_usd)
         VALUES ('{}', gen_random_uuid(), '{}', 'paper', gen_random_uuid(), '{instrument}',
           'X-' || gen_random_uuid(), now(), {quantity}, {quantity}, {cost})",
        t.ids.tenant, t.ids.paper_account
    ))
    .execute(owner)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn sectors_map_covers_the_base_list_as_an_unreviewed_draft(owner: PgPool) {
    let rows: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT symbol, reviewed_by FROM desk.sector_map")
            .fetch_all(&owner)
            .await
            .unwrap();
    let symbols: BTreeSet<&str> = rows.iter().map(|(s, _)| s.as_str()).collect();
    let base: BTreeSet<&str> = market::discovery::BASE_UNIVERSE.iter().copied().collect();
    assert_eq!(symbols, base);
    assert!(rows.iter().all(|(_, by)| by.is_none()));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn sectors_are_read_only_to_the_worker(owner: PgPool) {
    let a = seeded(&owner).await;
    let worker = role_pool(&owner, "desk_worker").await;
    let mut t = tx::scoped(&worker, a.ids.tenant).await.unwrap();
    assert_eq!(
        sector_of(&mut t, "AAPL").await.unwrap().as_deref(),
        Some("Information Technology")
    );
    assert_eq!(sector_of(&mut t, "SYN:KITE").await.unwrap(), None);
    t.commit().await.unwrap();
    for sql in [
        "UPDATE desk.sector_map SET reviewed_by = 'x'",
        "INSERT INTO desk.sector_map VALUES ('ZZZ', 'Energy', 'x', NULL)",
        "DELETE FROM desk.sector_map",
    ] {
        let err = sqlx::query(sql).execute(&worker).await.unwrap_err();
        assert_eq!(
            err.as_database_error().and_then(|d| d.code()).as_deref(),
            Some("42501"),
            "{sql}: {err}"
        );
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn sectors_exposure_sums_the_account_book_by_sector(owner: PgPool) {
    let a = seeded(&owner).await;
    let b = second_tenant(&owner).await;
    lot(&owner, &a, "AAPL", 2, "100.50").await;
    lot(&owner, &a, "MSFT", 1, "300").await;
    lot(&owner, &a, "JPM", 3, "10").await;
    lot(&owner, &a, "SYN:KITE", 4, "50").await;
    lot(&owner, &b, "NVDA", 9, "1000").await; // another tenant: invisible
    let worker = role_pool(&owner, "desk_worker").await;
    let mut t = tx::scoped(&worker, a.ids.tenant).await.unwrap();
    let acct = a.ids.paper_account;
    let run = RunId::new_v4();
    assert_eq!(
        sector_exposure(&mut t, acct, run, "Information Technology")
            .await
            .unwrap(),
        dec!(501.00)
    );
    assert_eq!(
        sector_exposure(&mut t, acct, run, "Financials")
            .await
            .unwrap(),
        dec!(30)
    );
    // Unmapped: its own sector, keyed by the instrument.
    assert_eq!(
        sector_exposure(&mut t, acct, run, "SYN:KITE")
            .await
            .unwrap(),
        dec!(200)
    );
    assert_eq!(
        sector_exposure(&mut t, acct, run, "Energy").await.unwrap(),
        Decimal::ZERO
    );
}

/// A working entry of another run counts at its unfilled part; the asking run's own entry and a
/// filled or cancelled one do not.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn sectors_exposure_counts_working_entries_of_other_runs_only(owner: PgPool) {
    let a = seeded(&owner).await;
    let (other, own) = (RunId::new_v4(), RunId::new_v4());
    for (run, qty, filled, state) in [
        (other, 5, 2, "acknowledged"),
        (own, 7, 0, "ready"),
        (other, 4, 0, "canceled"),
        (other, 3, 3, "filled"),
    ] {
        sqlx::query(
            "INSERT INTO desk.order_intent (tenant_id, account_id, environment, intent_id,
               client_order_id, kind, side, order_type, run_id, decision_digest, strategy_digest,
               instrument_id, quantity, limit_usd, fee_cap_usd, expires_at, state, filled_qty,
               leaves_qty, gateway)
             VALUES ($1, $2, 'paper', gen_random_uuid(), 'desk-' || gen_random_uuid(), 'entry',
               'buy', 'limit', $3, 'sha256:d', 'sha256:s', 'NVDA', $4, 100.00, 1,
               now() + interval '1 day', $5, $6, $4 - $6, 'alpaca_paper')",
        )
        .bind(a.ids.tenant.as_uuid())
        .bind(a.ids.paper_account.as_uuid())
        .bind(run.as_uuid())
        .bind(qty)
        .bind(state)
        .bind(filled)
        .execute(&owner)
        .await
        .unwrap();
    }
    let worker = role_pool(&owner, "desk_worker").await;
    let mut t = tx::scoped(&worker, a.ids.tenant).await.unwrap();
    let it = "Information Technology";
    let acct = a.ids.paper_account;
    assert_eq!(
        sector_exposure(&mut t, acct, own, it).await.unwrap(),
        dec!(300.00)
    );
    assert_eq!(
        sector_exposure(&mut t, acct, other, it).await.unwrap(),
        dec!(700.00)
    );
}

/// D10 (a) wiring: a Market AAPL desk (ask 189.37) on the seeded mandate (capital 2,050, so the
/// sector cap is 820), handlers as `desk_api`, market data as `desk_worker`.
mod trading_sector_cap {
    use super::*;
    use chrono::{DateTime, Duration, Utc};
    use domain::enums::GateCode;
    use domain::error::{ApiError, ErrorCode};
    use market::session::TradingSession;
    use market::source::{MarketBar, MarketQuote};
    use market::Universe;
    use std::path::PathBuf;
    use std::sync::Arc;
    use storage::market_data as md;
    use storage::market_runs::{start_market_run, MarketRunStart, StartMarketRunInput};
    use storage::scoring::{Calibration, ScoringSource};

    fn now() -> DateTime<Utc> {
        "2026-12-01T15:00:00Z".parse().unwrap()
    }

    fn strategies() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../strategies")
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
    }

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
                let px = dec!(189.00) + Decimal::from(i) * dec!(0.01);
                // Minute 29 breaks out, so range-breakout@3's own signal asks to enter.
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
        sqlx::query(
            "UPDATE desk.broker_connection SET support_status = 'withdrawn'
              WHERE broker = 'simulator'",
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
        Desk { owner, api, t }
    }

    impl Desk {
        async fn start(&self, key: &str) -> MarketRunStart {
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
                now(),
                false,
            )
            .await
            .unwrap()
        }

        /// (quantity, binding) of the run's latest risk decision.
        async fn risk(&self, out: &MarketRunStart) -> (i64, Option<String>) {
            sqlx::query_as(
                "SELECT quantity, binding FROM desk.risk_decision WHERE run_id = $1
                  ORDER BY as_of DESC LIMIT 1",
            )
            .bind(out.run_id.as_uuid())
            .fetch_one(&self.owner)
            .await
            .unwrap()
        }

        async fn proposed_qty(&self, out: &MarketRunStart) -> i64 {
            sqlx::query_scalar(
                "SELECT (proposal->>'quantity')::bigint FROM desk.decision WHERE run_id = $1",
            )
            .bind(out.run_id.as_uuid())
            .fetch_one(&self.owner)
            .await
            .unwrap()
        }

        async fn approve(&self, out: &MarketRunStart, key: &str) -> Result<(), ApiError> {
            let at = now() + Duration::seconds(10);
            // An indicative IEX quote prices an entry only while fresh: re-observe it.
            sqlx::query(
                "INSERT INTO desk.market_observation (tenant_id, connection_id, symbol, kind,
                   venue_ts, received_at, feed, bid, ask, bid_size, ask_size)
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
            storage::admission::accept_gated(
                &self.api,
                &storage::decisions::PrincipalCtx {
                    tenant: self.t.ids.tenant,
                    user: Some(self.t.ids.user),
                },
                storage::admission::ApproveInput {
                    decision_id: id,
                    proposal_digest: d.proposal_digest,
                    account_id: d.proposal.account_id,
                    environment: d.proposal.environment,
                    expires_at: d.expires_at,
                    idem_key: key.into(),
                },
                false,
                storage::admission::LiveGate {
                    operator_enabled: false,
                    now: at,
                },
            )
            .await
            .map(|_| ())
            .map_err(ApiError::from)
        }

        async fn sql(&self, sql: &str) {
            sqlx::raw_sql(sql).execute(&self.owner).await.unwrap();
        }
    }

    /// Cash would allow 10 shares (1,893.70); the 820 sector room allows floor(820 / 189.37) = 4.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn sectors_cap_sizes_aapl_to_four_shares(owner: PgPool) {
        let d = desk(owner).await;
        let out = d.start("sector-cap-1").await;
        assert_eq!(out.status, "Review ready", "{out:?}");
        assert_eq!(d.proposed_qty(&out).await, 4);
        assert_eq!(d.risk(&out).await, (4, Some("exposure".into())));
        d.approve(&out, "sector-cap-1-approve").await.unwrap();
    }

    /// An MSFT lot of 700 (same sector) leaves 120 of room: no AAPL share fits, the run abstains.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn sectors_full_room_sizes_to_zero_and_refuses(owner: PgPool) {
        let d = desk(owner).await;
        lot(&d.owner, &d.t, "MSFT", 7, "100").await;
        let out = d.start("sector-cap-2").await;
        assert_eq!(out.status, "Abstained", "{out:?}");
        assert_eq!(out.decision_id, None);
        assert_eq!(d.risk(&out).await, (0, Some("exposure".into())));
    }

    /// Room that shrinks between the proposal (4 shares, 757.48) and T1 (an MSFT lot of 700 lands)
    /// is refused by the gate before any order is reserved.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn sectors_room_that_shrinks_before_t1_is_refused(owner: PgPool) {
        let d = desk(owner).await;
        let out = d.start("sector-cap-3").await;
        assert_eq!(d.proposed_qty(&out).await, 4);
        lot(&d.owner, &d.t, "MSFT", 7, "100").await;
        let e = d.approve(&out, "sector-cap-3-approve").await.unwrap_err();
        assert_eq!(e.code, ErrorCode::PolicyRejected, "{e:?}");
        assert_eq!(e.gate, Some(GateCode::ExposureLimit), "{e:?}");
        let intents: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.order_intent")
            .fetch_one(&d.owner)
            .await
            .unwrap();
        assert_eq!(intents, 0);
    }

    /// A 10-share proposal (built while the mandate held 5,000: sector room 2,000) meets the gate
    /// at 2,050: 1,893.70 > 820 refuses `EXPOSURE_LIMIT` at T1 (paper).
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn sectors_a_ten_share_proposal_is_refused_by_the_gate_on_paper(owner: PgPool) {
        let d = desk(owner).await;
        d.sql("UPDATE desk.mandate_version SET capital_usd = 5000")
            .await;
        let out = d.start("sector-cap-4").await;
        assert_eq!(d.proposed_qty(&out).await, 10);
        d.sql("UPDATE desk.mandate_version SET capital_usd = 2050")
            .await;
        let e = d.approve(&out, "sector-cap-4-approve").await.unwrap_err();
        assert_eq!(e.gate, Some(GateCode::ExposureLimit), "{e:?}");
    }

    /// A fixture instrument (`SYN:`) keeps its issuer-only exposure cap whatever its sector holds;
    /// a real symbol with no room sizes to zero.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn sectors_a_syn_instrument_is_unchanged(owner: PgPool) {
        let d = desk(owner).await;
        let manifest = strategy::load_manifests_for(&strategies(), domain::live::RunSource::Market)
            .unwrap()
            .into_iter()
            .find(|m| m.strategy_version_id == "range-breakout@3")
            .unwrap();
        let mut t = tx::scoped_read(&d.api, d.t.ids.tenant).await.unwrap();
        let m = storage::research::mandate_state(&mut t, d.t.ids.mandate, None, None)
            .await
            .unwrap();
        drop(t);
        let terms = |symbol: &str| storage::market_proposal::MarketTerms {
            symbol: symbol.into(),
            bid: dec!(189.30),
            ask: dec!(189.37),
            quote_venue_ts: now(),
            as_of: now(),
            last_volume: Some(1000),
            entry_bar: 30,
            session_close_bar: 389,
            selected: None,
            hold_sessions: None,
            gap: None,
            atr_stop_bp: None,
        };
        let cap = |symbol: &str, held: Decimal| {
            storage::market_proposal::sizing_input(&terms(symbol), &manifest, &m, held)
                .unwrap()
                .exposure_cap_qty
        };
        // Issuer cap only: 2,050 / 189.37 -> 10.
        assert_eq!(cap("SYN:KITE", Decimal::ZERO), 10);
        assert_eq!(cap("SYN:KITE", dec!(100000)), 10);
        assert_eq!(cap("AAPL", Decimal::ZERO), 4);
        assert_eq!(cap("AAPL", dec!(700)), 0);
        assert_eq!(cap("AAPL", dec!(100000)), 0);
    }
}
