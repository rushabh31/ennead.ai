//! Market calibration C2: the Market run loads stored calibrations (`StoredOrNone`), pins them in
//! its snapshot, records their use, and T1 re-checks the pin. Handlers run as `desk_api`.
//! Uses `calibration::{load_for_run, check_pinned, record_use}` (package C1).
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
use storage::market_runs::{start_market_run, would_qualify, StartMarketRunInput};
use storage::scoring::{NoCalibration, ScoringSource, StoredOrNone};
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

fn code(e: StorageError) -> ErrorCode {
    domain::error::ApiError::from(e).code
}

impl Desk {
    /// A stored calibration of range-breakout@3 on AAPL, as C1's `insert` would write it.
    async fn calibration(&self, digest_byte: &str) -> uuid::Uuid {
        let digest = format!("sha256:{}", digest_byte.repeat(64));
        sqlx::query_scalar(
            "INSERT INTO desk.calibration (tenant_id, digest, label, connection_id, symbol,
               strategy_version_id, manifest_digest, method_version, params, cost_model, seed, feed,
               universe_size, data_from, data_to, selection_from, selection_to, evaluation_from,
               evaluation_to, data_digest, family_size, signals, unfilled, selection_trades,
               sample_size, trade_sessions, ev_net, lower_bound, es95, stdev, stress_ratio,
               model_support, capacity_ok, lambda, reserved_capital, valid_until)
             SELECT $1, $2, 'cal-' || substr($2, 8, 8), $3, 'AAPL', sv.strategy_version_id,
                    sv.content_digest, 'calib@2', '{}'::jsonb, '{}'::jsonb, 42, 'iex', 10,
                    '2026-08-01', '2026-11-28', '2026-08-01', '2026-10-15', '2026-10-16',
                    '2026-11-28', 'sha256:' || repeat('d', 64), 1, 120, 10, 60, 84, 40,
                    12.0, 3.0, 20.0, 5.0, 2.0, true, true, 0.1, 1000, $4
               FROM desk.strategy_version sv WHERE sv.strategy_version_id = 'range-breakout@3'
             RETURNING calibration_id",
        )
        .bind(self.t.ids.tenant.as_uuid())
        .bind(&digest)
        .bind(self.t.ids.connections[1].as_uuid())
        .bind(now() + Duration::days(5))
        .fetch_one(&self.owner)
        .await
        .unwrap()
    }

    async fn count(&self, sql: &str) -> String {
        self.text(sql).await
    }
}

mod calibrated_market_run {
    use super::*;

    /// With an injected source nothing about the snapshot changes: no `calibrations` key, and the
    /// source label is the injected one (so every existing snapshot keeps its bytes and digest).
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_injected_source_leaves_the_snapshot_without_calibrations(pool: PgPool) {
        let d = desk(pool, Duration::seconds(1)).await;
        assert!(!NoCalibration.defers_to_stored());
        let out = d
            .start(
                "calib-inj-0001",
                "manual",
                "AAPL",
                Arc::new(NoCalibration),
                now(),
            )
            .await
            .unwrap();
        assert_eq!(out.status, "Abstained");
        assert_eq!(out.scoring_source, "no calibration");
        assert_eq!(
            d.text(
                "SELECT (payload->'snapshot' ? 'calibrations')::text FROM desk.trace_event
                  WHERE event_type = 'run.created'"
            )
            .await,
            "false"
        );
        assert_eq!(
            d.count("SELECT count(*)::text FROM desk.calibration_use")
                .await,
            "0"
        );
    }

    #[test]
    fn stored_or_none_defers_to_stored_and_labels_no_calibration() {
        assert!(StoredOrNone.defers_to_stored());
        assert_eq!(StoredOrNone.label(), "no calibration");
        assert!(StoredOrNone
            .calibration("AAPL", "range-breakout@3")
            .is_none());
    }

    /// `NoCalibration` fallback: with `StoredOrNone` and no rows a Market run abstains
    /// `NO_MODEL_SUPPORT`, label `no calibration`, as today.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn stored_or_none_without_rows_abstains_as_today(pool: PgPool) {
        let d = desk(pool, Duration::seconds(1)).await;
        let out = d
            .start(
                "calib-none-0001",
                "manual",
                "AAPL",
                Arc::new(StoredOrNone),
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
        assert_eq!(
            d.text(
                "SELECT (payload->'snapshot' ? 'calibrations')::text FROM desk.trace_event
                  WHERE event_type = 'run.created'"
            )
            .await,
            "false"
        );
    }

    /// A draft scores a paper run; the snapshot pins id and digest; a use row is written;
    /// `would_qualify` agrees and writes nothing.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_draft_scores_a_paper_run_and_is_pinned(pool: PgPool) {
        let d = desk(pool, Duration::seconds(1)).await;
        let id = d.calibration("a").await;
        let before = d
            .count("SELECT count(*)::text FROM desk.workflow_run")
            .await;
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
        assert_eq!(
            d.count("SELECT count(*)::text FROM desk.workflow_run")
                .await,
            before
        );
        let out = d
            .start(
                "calib-pin-0001",
                "scan",
                "AAPL",
                Arc::new(StoredOrNone),
                now(),
            )
            .await
            .unwrap();
        assert_eq!(out.status, "Review ready", "{out:?}");
        assert!(
            out.scoring_source.starts_with("calibration cal-aaaaaaaa"),
            "{out:?}"
        );
        let pinned = d
            .text(
                "SELECT payload->'snapshot'->'calibrations'->0->>'calibration_id' || '/' ||
                        (payload->'snapshot'->'calibrations'->0->>'digest')
                   FROM desk.trace_event WHERE event_type = 'run.created'",
            )
            .await;
        assert_eq!(pinned, format!("{id}/sha256:{}", "a".repeat(64)));
        assert_eq!(
            d.text("SELECT calibration_id::text || '/' || strategy_version_id || '/' || environment::text FROM desk.calibration_use")
                .await,
            format!("{id}/range-breakout@3/paper")
        );
    }

    /// Revoking the calibration between the decision and T1 refuses the entry.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn revoking_between_the_decision_and_t1_refuses_the_entry(pool: PgPool) {
        let d = desk(pool, Duration::seconds(1)).await;
        let id = d.calibration("b").await;
        let out = d
            .start(
                "calib-t1-0001",
                "manual",
                "AAPL",
                Arc::new(StoredOrNone),
                now(),
            )
            .await
            .unwrap();
        let decision = out.decision_id.expect("a decision");
        let mut t = tx::scoped_read(&d.api, d.t.ids.tenant).await.unwrap();
        let dto = storage::decisions::get_decision(&mut t, decision)
            .await
            .unwrap();
        drop(t);
        sqlx::query(
            "INSERT INTO desk.calibration_event (tenant_id, calibration_id, action, actor_user_id)
             VALUES ($1, $2, 'revoke', $3)",
        )
        .bind(d.t.ids.tenant.as_uuid())
        .bind(id)
        .bind(d.t.ids.user.as_uuid())
        .execute(&d.owner)
        .await
        .unwrap();
        let principal = storage::decisions::PrincipalCtx {
            tenant: d.t.ids.tenant,
            user: Some(d.t.ids.user),
        };
        let err = storage::admission::accept_gated(
            &d.api,
            &principal,
            storage::admission::ApproveInput {
                decision_id: decision,
                proposal_digest: dto.proposal_digest.clone(),
                account_id: dto.proposal.account_id,
                environment: dto.proposal.environment,
                expires_at: dto.expires_at,
                idem_key: "approve-calib-0001".into(),
            },
            false,
            storage::admission::LiveGate {
                operator_enabled: false,
                now: now() + Duration::seconds(10),
            },
        )
        .await
        .unwrap_err();
        assert_eq!(code(err), ErrorCode::PolicyRejected);
        assert_eq!(
            d.count("SELECT count(*)::text FROM desk.order_intent")
                .await,
            "0"
        );
    }

    /// CS8 (design 11.6): the receipt of a run scored from a calibration names its label and
    /// digest; a run scored without one has no such key.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_receipt_names_the_calibration_only_when_one_was_used(pool: PgPool) {
        let d = desk(pool, Duration::seconds(1)).await;
        let id = d.calibration("a").await;
        let out = d
            .start(
                "calib-rcpt-0001",
                "scan",
                "AAPL",
                Arc::new(StoredOrNone),
                now(),
            )
            .await
            .unwrap();
        let worker = role_pool(&d.owner, "desk_worker").await;
        let settle = |run: domain::ids::RunId| {
            let (pool, tenant) = (worker.clone(), d.t.ids.tenant);
            async move {
                tx::with_retry(&pool, tenant, |t| {
                    Box::pin(
                        async move { storage::settlement::settle_receipt(t, tenant, run).await },
                    )
                })
                .await
                .unwrap()
            }
        };
        let latest = |run: domain::ids::RunId| {
            let owner = d.owner.clone();
            async move {
                sqlx::query_scalar::<_, serde_json::Value>(
                    "SELECT body FROM desk.receipt_revision WHERE run_id = $1
                      ORDER BY revision DESC LIMIT 1",
                )
                .bind(run.as_uuid())
                .fetch_one(&owner)
                .await
                .unwrap()
            }
        };
        sqlx::query("UPDATE desk.workflow_run SET status = 'Abstained' WHERE run_id = $1")
            .bind(out.run_id.as_uuid())
            .execute(&d.owner)
            .await
            .unwrap();
        assert!(settle(out.run_id).await.is_some());
        let body = latest(out.run_id).await;
        assert_eq!(body["calibration"]["label"], "cal-aaaaaaaa");
        assert_eq!(
            body["calibration"]["digest"],
            format!("sha256:{}", "a".repeat(64))
        );
        let _ = id;

        // a run scored without a calibration omits the key
        let none = d
            .start(
                "calib-rcpt-0002",
                "scan",
                "AAPL",
                Arc::new(NoCalibration),
                now(),
            )
            .await
            .unwrap();
        sqlx::query("UPDATE desk.workflow_run SET status = 'Abstained' WHERE run_id = $1")
            .bind(none.run_id.as_uuid())
            .execute(&d.owner)
            .await
            .unwrap();
        settle(none.run_id).await;
        assert!(latest(none.run_id).await.get("calibration").is_none());
    }

    /// CS3: on live, a missing pin refuses only a run scored by a stored source (its snapshot has
    /// `calibrations`); a run scored by an injected source keeps its old behaviour.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_live_check_refuses_a_stored_scored_run_without_its_use_row_only(pool: PgPool) {
        let d = desk(pool, Duration::seconds(1)).await;
        d.calibration("a").await;
        let stored = d
            .start(
                "calib-live-0001",
                "scan",
                "AAPL",
                Arc::new(StoredOrNone),
                now(),
            )
            .await
            .unwrap();
        let injected = d
            .start(
                "calib-live-0002",
                "manual",
                "AAPL",
                Arc::new(NoCalibration),
                now(),
            )
            .await
            .unwrap();
        sqlx::query("DELETE FROM desk.calibration_use")
            .execute(&d.owner)
            .await
            .unwrap();
        let worker = role_pool(&d.owner, "desk_worker").await;
        let check = |run: domain::ids::RunId| {
            let (pool, tenant) = (worker.clone(), d.t.ids.tenant);
            async move {
                let mut t = tx::scoped(&pool, tenant).await.unwrap();
                storage::calibration::check_pinned(
                    &mut t,
                    run,
                    domain::enums::Environment::Live,
                    now(),
                )
                .await
            }
        };
        assert_eq!(
            code(check(stored.run_id).await.unwrap_err()),
            ErrorCode::LiveDisabled
        );
        check(injected.run_id).await.unwrap();
    }
}
