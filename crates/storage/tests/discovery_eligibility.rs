//! Real desk C4 (design 5.6): a Market run accepts the crew's shortlist for a mandate that follows
//! it, through `discovery::mandate_symbols`. Scans, candidates and follow rows are seeded with SQL
//! (as the owner); every handler runs as `desk_api`, market data is written as `desk_worker`.
use chrono::{DateTime, Duration, Utc};
use domain::error::{ApiError, ErrorCode};
use domain::ids::{ConnectionId, MandateId};
use market::discovery::DiscoveryPolicy;
use market::session::TradingSession;
use market::source::{MarketBar, MarketQuote};
use market::Universe;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use std::path::PathBuf;
use std::sync::Arc;
use storage::live_access::{self, BrokerInput, LiveBroker};
use storage::market_data as md;
use storage::market_runs::{start_market_run, MarketRunStart, StartMarketRunInput};
use storage::scoring::{Calibration, ScoringSource};
use storage::testkit::{role_pool, seeded, SeededTenant};
use storage::{tx, StorageError};
use uuid::Uuid;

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
    now: DateTime<Utc>,
}

/// Fresh AAPL data in an open session on `connection` (range-breakout@3 signals at minute 29).
async fn market_data(d: &Desk, connection: ConnectionId) {
    let mut w = tx::scoped(&d.api, d.t.ids.tenant).await.unwrap();
    md::set_universe(&mut w, connection, &Universe::new(["AAPL"]).unwrap(), None)
        .await
        .unwrap();
    w.commit().await.unwrap();
    let worker = role_pool(&d.owner, "desk_worker").await;
    let open = d.now - Duration::minutes(30);
    let mut w = tx::scoped(&worker, d.t.ids.tenant).await.unwrap();
    md::record_sessions(
        &mut w,
        connection,
        &[TradingSession {
            date: d.now.date_naive(),
            open_at: open,
            close_at: d.now + Duration::hours(6),
        }],
        d.now,
    )
    .await
    .unwrap();
    let ts = d.now - Duration::seconds(1);
    md::record_quotes(
        &mut w,
        connection,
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
    md::record_bars(&mut w, connection, &bars, d.now)
        .await
        .unwrap();
    w.commit().await.unwrap();
}

/// The seeded paper mandate on Alpaca paper, pinning the market versions, with `allowed`.
async fn paper_desk(owner: PgPool, allowed: &str) -> Desk {
    let t = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let d = Desk {
        owner,
        api,
        t,
        now: "2026-12-01T15:00:00Z".parse().unwrap(),
    };
    market_data(&d, d.t.ids.connections[1]).await;
    d.sql(
        "UPDATE desk.broker_connection SET support_status = 'withdrawn' WHERE broker = 'simulator'",
    )
    .await;
    d.sql(&format!(
        "UPDATE desk.mandate_version SET strategy_version_ids =
           ARRAY['event-continuation@4','range-breakout@3','trend-following@5'],
           policy = jsonb_set(policy, '{{allowed_symbols}}', '{allowed}')"
    ))
    .await;
    d
}

impl Desk {
    async fn sql(&self, sql: &str) {
        sqlx::raw_sql(sql).execute(&self.owner).await.unwrap();
    }

    async fn follow(&self, mandate: MandateId) {
        self.sql(&format!(
            "INSERT INTO desk.mandate_discovery (tenant_id, mandate_id, follow_discovery)
             VALUES ('{}', '{}', true)",
            self.t.ids.tenant,
            mandate.as_uuid()
        ))
        .await;
    }

    /// One finished scan of today on `connection` holding `rows` (symbol, state, valid_until),
    /// and the connection's discovery policy with `excludes`.
    async fn shortlist(
        &self,
        connection: ConnectionId,
        rows: &[(&str, &str, DateTime<Utc>)],
        excludes: &[&str],
    ) {
        let tenant = self.t.ids.tenant;
        let c = connection.as_uuid();
        let policy = serde_json::to_string(&DiscoveryPolicy {
            excludes: excludes.iter().map(|s| (*s).into()).collect(),
            ..DiscoveryPolicy::default()
        })
        .unwrap();
        let scan = Uuid::new_v4();
        let date = self.now.date_naive();
        self.sql(&format!(
            "INSERT INTO desk.discovery_policy (tenant_id, connection_id, policy)
             VALUES ('{tenant}', '{c}', '{policy}');
             INSERT INTO desk.discovery_scan (tenant_id, scan_id, connection_id, session_date,
               policy_revision, policy, source_status, considered, passed_filter, calibrated,
               with_edge, digest, finished_at)
             VALUES ('{tenant}', '{scan}', '{c}', '{date}', 1, '{policy}', '{{}}', 1, 1, 1, 1,
               'sha256:test', '{}')",
            self.now - Duration::hours(1)
        ))
        .await;
        for (rank, (symbol, state, valid_until)) in rows.iter().enumerate() {
            self.sql(&format!(
                "INSERT INTO desk.discovery_candidate (tenant_id, scan_id, symbol, origins, rank,
                   state, strategy_version_id, valid_until)
                 VALUES ('{tenant}', '{scan}', '{symbol}', ARRAY['base'], {}, '{state}',
                   'range-breakout@3', '{valid_until}')",
                rank + 1
            ))
            .await;
        }
    }

    async fn start(
        &self,
        mandate: MandateId,
        key: &str,
        live_trading: bool,
    ) -> Result<MarketRunStart, StorageError> {
        start_market_run(
            &self.api,
            self.t.ids.tenant,
            StartMarketRunInput {
                mandate_id: mandate,
                symbol: "AAPL".into(),
                trigger: "manual".into(),
                idempotency_key: key.into(),
            },
            &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../strategies"),
            Arc::new(TestCalibration),
            self.now,
            live_trading,
        )
        .await
    }

    fn later(&self) -> DateTime<Utc> {
        self.now + Duration::hours(4)
    }
}

/// The refusal R-E 2 raises for a symbol the mandate may not trade.
fn not_in_universe(result: Result<MarketRunStart, StorageError>) {
    let api = ApiError::from(result.unwrap_err());
    assert_eq!(api.code, ErrorCode::PolicyRejected, "{api:?}");
    assert!(api.message.contains("NOT_IN_UNIVERSE"), "{}", api.message);
}

mod research_discovery_eligibility {
    use super::*;

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_followed_eligible_symbol_is_accepted_with_no_allowed_symbols(pool: PgPool) {
        let d = paper_desk(pool, "[]").await;
        d.follow(d.t.ids.mandate).await;
        d.shortlist(
            d.t.ids.connections[1],
            &[("AAPL", "eligible", d.later())],
            &[],
        )
        .await;
        let out = d
            .start(d.t.ids.mandate, "follow-elig-1", false)
            .await
            .unwrap();
        assert_ne!(out.status, "Abstained", "{out:?}");
        assert!(out.decision_id.is_some(), "{out:?}");
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_skipped_symbol_is_refused(pool: PgPool) {
        let d = paper_desk(pool, "[]").await;
        d.follow(d.t.ids.mandate).await;
        d.shortlist(
            d.t.ids.connections[1],
            &[("AAPL", "skipped", d.later())],
            &[],
        )
        .await;
        not_in_universe(d.start(d.t.ids.mandate, "follow-skip-1", false).await);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_expired_candidate_is_refused(pool: PgPool) {
        let d = paper_desk(pool, "[]").await;
        d.follow(d.t.ids.mandate).await;
        // valid_until == now is expired (`valid_until <= now`).
        d.shortlist(d.t.ids.connections[1], &[("AAPL", "eligible", d.now)], &[])
            .await;
        not_in_universe(d.start(d.t.ids.mandate, "follow-exp-1", false).await);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_excluded_symbol_is_refused_even_when_allowed_symbols_names_it(pool: PgPool) {
        let d = paper_desk(pool, "[\"AAPL\"]").await;
        d.follow(d.t.ids.mandate).await;
        d.shortlist(
            d.t.ids.connections[1],
            &[("AAPL", "eligible", d.later())],
            &["AAPL"],
        )
        .await;
        not_in_universe(d.start(d.t.ids.mandate, "follow-excl-1", false).await);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_mandate_that_does_not_follow_ignores_the_shortlist(pool: PgPool) {
        let d = paper_desk(pool, "[]").await;
        d.shortlist(
            d.t.ids.connections[1],
            &[("AAPL", "eligible", d.later())],
            &[],
        )
        .await;
        not_in_universe(d.start(d.t.ids.mandate, "nofollow-1", false).await);
    }
}

mod trading_discovery_eligibility_live {
    use super::*;

    /// A live mandate that follows the shortlist, with AAPL eligible on the live Alpaca
    /// connection: the shortlist widens nothing on the live gate. Without the five steps (flag on)
    /// and with the flag off, the run fails closed with LIVE_DISABLED.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_followed_symbol_on_a_live_mandate_still_fails_closed(pool: PgPool) {
        let t = seeded(&pool).await;
        let api = role_pool(&pool, "desk_api").await;
        let d = Desk {
            owner: pool,
            api,
            t,
            // Years ahead of the database clock (live triggers read `now()`); a Monday, 10:00 NY.
            now: "2036-12-01T15:00:00Z".parse().unwrap(),
        };
        let (tenant, paper, live) = (d.t.ids.tenant, d.t.ids.mandate, d.t.ids.live_account);
        let mandate = Uuid::new_v4();
        d.sql(&format!(
            "INSERT INTO desk.mandate (tenant_id, mandate_id, account_id, environment,
               current_revision, active_revision)
             VALUES ('{tenant}', '{mandate}', '{live}', 'live', 1, 1);
             INSERT INTO desk.mandate_version (tenant_id, mandate_id, revision, status, name,
               capital_usd, planned_loss_usd, stress_limit_usd, daily_loss_usd,
               daily_model_budget_usd, authority, strategy_version_ids, policy, policy_digest)
             SELECT tenant_id, '{mandate}', 1, 'active', 'Live market', capital_usd,
               planned_loss_usd, stress_limit_usd, daily_loss_usd, daily_model_budget_usd,
               'review', ARRAY['event-continuation@4','range-breakout@3','trend-following@5'],
               jsonb_set(policy, '{{allowed_symbols}}', '[]'), policy_digest
               FROM desk.mandate_version WHERE mandate_id = '{paper}' AND revision = 1;
             INSERT INTO desk.mandate_allocation (tenant_id, mandate_id, available_usd)
             VALUES ('{tenant}', '{mandate}', 2050);"
        ))
        .await;
        let mandate = MandateId::from_uuid(mandate);
        live_access::save_broker(
            &d.api,
            tenant,
            d.t.ids.user,
            BrokerInput {
                broker: LiveBroker::Alpaca,
                alias: "Main".into(),
                credential_ref: "vault:live-key".into(),
            },
            true,
            d.now,
        )
        .await
        .unwrap();
        let c: Uuid = sqlx::query_scalar(&format!(
            "SELECT connection_id FROM desk.broker_connection
              WHERE account_id = '{live}' AND broker = 'alpaca'"
        ))
        .fetch_one(&d.owner)
        .await
        .unwrap();
        let c = ConnectionId::from_uuid(c);
        market_data(&d, c).await;
        d.follow(mandate).await;
        d.shortlist(c, &[("AAPL", "eligible", d.later())], &[])
            .await;
        for (key, flag) in [("live-follow-on-1", true), ("live-follow-off-1", false)] {
            let out = d.start(mandate, key, flag).await.unwrap();
            assert_eq!(out.status, "Abstained", "{out:?}");
            assert_eq!(out.reason_code.as_deref(), Some("LIVE_DISABLED"), "{out:?}");
        }
        let intents: i64 =
            sqlx::query_scalar("SELECT count(*) FROM desk.order_intent WHERE environment = 'live'")
                .fetch_one(&d.owner)
                .await
                .unwrap();
        assert_eq!(intents, 0);
    }
}
