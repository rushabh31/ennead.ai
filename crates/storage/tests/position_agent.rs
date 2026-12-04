//! The paper position agent (plan 2026-12-04 D2 b, P1): on a paper Market run on Automatic
//! execution the agent sends exit intents naming a registered policy id and the frame's
//! generation; Rust computes every level and quantity and only ever reduces. Handlers run as
//! `desk_api` / `desk_worker`; the owner pool only seeds, plays the venue and inspects.
//!
//! The run is a range-breakout@3 Market run on a TEST-ONLY calibration (as in
//! `chandelier_trail.rs`), entered with 10 shares at 189.30.
use chrono::{DateTime, Duration, Utc};
use domain::enums::{Controller, OperatorAction};
use domain::error::ErrorCode;
use domain::ids::{EpisodeId, RunId};
use execution::exit_registry::PolicyId;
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
use storage::position_agent::{self as agent, IntentInput, IntentReceipt};
use storage::scoring::{Calibration, ScoringSource};
use storage::testkit::{role_pool, seeded, SeededTenant};
use storage::{tx, StorageError};
use uuid::Uuid;

fn open() -> DateTime<Utc> {
    "2026-12-01T14:30:00Z".parse().unwrap()
}

fn at_bar(bar: i64, secs: i64) -> DateTime<Utc> {
    open() + Duration::minutes(bar) + Duration::seconds(secs)
}

fn now() -> DateTime<Utc> {
    at_bar(30, 0)
}

/// When the agent acts: a few seconds after the bar-31 close and its quote.
fn acting() -> DateTime<Utc> {
    at_bar(32, 5)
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
    run: RunId,
    entry: String,
    episode: EpisodeId,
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

    async fn book(&self, execution: &str, qty: i64, at: DateTime<Utc>) {
        let fill = brokers::BrokerFill {
            execution_id: execution.into(),
            client_order_id: Some(self.entry.clone()),
            side: execution::Side::Buy,
            qty,
            price: dec!(189.30),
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
        .unwrap();
    }

    async fn authority(&self, authority: &str) {
        sqlx::query("UPDATE desk.mandate_version SET authority = $1")
            .bind(authority)
            .execute(&self.owner)
            .await
            .unwrap();
    }

    async fn frame(&self) -> agent::FrameDto {
        agent::frame(&self.worker, self.t.ids.tenant, self.run, acting())
            .await
            .unwrap()
    }

    async fn send(
        &self,
        policy: PolicyId,
        fraction_bp: Option<i64>,
        generation: i64,
        key: &str,
    ) -> Result<IntentReceipt, StorageError> {
        agent::submit(
            &self.api,
            self.t.ids.tenant,
            self.episode,
            IntentInput {
                policy,
                fraction_bp,
                position_generation: generation,
                key: key.into(),
                reason: "momentum fading".into(),
            },
            acting(),
        )
        .await
    }

    /// (quantity, state) of each `exit` order, oldest first.
    async fn exits(&self) -> Vec<(i64, String)> {
        sqlx::query_as(
            "SELECT quantity, state FROM desk.order_intent WHERE kind = 'exit'
              ORDER BY created_at, intent_id",
        )
        .fetch_all(&self.owner)
        .await
        .unwrap()
    }

    async fn stop(&self) -> Decimal {
        let v: serde_json::Value =
            sqlx::query_scalar("SELECT exit_policy FROM desk.position_episode")
                .fetch_one(&self.owner)
                .await
                .unwrap();
        let p: domain::proposal::ExitPolicy = serde_json::from_value(v).unwrap();
        p.protective_stop.trigger
    }
}

/// A paper Market run holding `qty` of its 10 approved shares at 189.30, protected by its stop,
/// on a mandate on Automatic execution.
async fn held(owner: PgPool, qty: i64) -> Desk {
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
    for sql in [
        "UPDATE desk.broker_connection SET support_status = 'withdrawn' WHERE broker = 'simulator'",
        "UPDATE desk.mandate_version SET capital_usd = 5000, strategy_version_ids =
           ARRAY['event-continuation@6','range-breakout@3','trend-following@5'],
           policy = jsonb_set(policy, '{allowed_symbols}', '[\"AAPL\",\"MSFT\"]')",
    ] {
        sqlx::query(sql).execute(&owner).await.unwrap();
    }
    let out = start_market_run(
        &api,
        t.ids.tenant,
        StartMarketRunInput {
            mandate_id: t.ids.mandate,
            symbol: "AAPL".into(),
            trigger: "manual".into(),
            idempotency_key: "agent-run".into(),
        },
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../strategies"),
        Arc::new(TestCalibration),
        now(),
        false,
    )
    .await
    .unwrap();
    let approve_at = now() + Duration::seconds(5);
    let mut w = tx::scoped(&worker, t.ids.tenant).await.unwrap();
    md::record_quotes(
        &mut w,
        c,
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
    let mut r = tx::scoped_read(&api, t.ids.tenant).await.unwrap();
    let dto = storage::decisions::get_decision(&mut r, id).await.unwrap();
    drop(r);
    storage::admission::accept_with_plan(
        &api,
        &storage::decisions::PrincipalCtx {
            tenant: t.ids.tenant,
            user: Some(t.ids.user),
        },
        storage::admission::ApproveInput {
            decision_id: id,
            proposal_digest: dto.proposal_digest.clone(),
            account_id: dto.proposal.account_id,
            environment: dto.proposal.environment,
            expires_at: dto.expires_at,
            idem_key: "approve-agent".into(),
        },
        storage::admission::LiveGate {
            operator_enabled: false,
            now: approve_at,
        },
        false,
        None,
    )
    .await
    .unwrap();
    let entry: String = sqlx::query_scalar(
        "UPDATE desk.order_intent SET state = 'acknowledged',
                broker_order_id = 'B-' || left(intent_id::text, 8)
          WHERE kind = 'entry' RETURNING client_order_id",
    )
    .fetch_one(&owner)
    .await
    .unwrap();
    let mut d = Desk {
        owner,
        api,
        worker,
        t,
        run: out.run_id,
        entry,
        episode: EpisodeId::from_uuid(Uuid::nil()),
    };
    let close = dec!(189.30);
    d.record(
        &[bar(30, close)],
        quote(close, close + dec!(0.07), at_bar(31, 2)),
        at_bar(31, 2),
    )
    .await;
    d.book("E1", qty, at_bar(31, 10)).await;
    d.record(
        &[bar(31, close)],
        quote(close, close + dec!(0.07), at_bar(32, 2)),
        at_bar(32, 2),
    )
    .await;
    storage::positions::supervise_at(&d.worker, d.t.ids.tenant, d.run, Some(31), at_bar(32, 5))
        .await
        .unwrap();
    d.authority("auto_paper").await;
    d.episode = EpisodeId::from_uuid(
        sqlx::query_scalar("SELECT episode_id FROM desk.position_episode")
            .fetch_one(&d.owner)
            .await
            .unwrap(),
    );
    d
}

fn conflict(e: StorageError) -> String {
    match e {
        StorageError::Conflict(m) => m,
        other => panic!("expected a conflict, got {other:?}"),
    }
}

/// Named so that `cargo test -p storage position_agent` selects every test here.
mod position_agent {
    use super::*;

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_frame_shows_the_position_its_stop_its_mark_and_its_generation(pool: PgPool) {
        let d = held(pool, 10).await;
        let f = d.frame().await;
        assert_eq!(f.episode_id, d.episode);
        assert_eq!(f.controller, "agent");
        assert_eq!(f.frame.held_qty, 10);
        assert_eq!(f.frame.avg_cost, dec!(189.30));
        assert_eq!(f.frame.stop, d.stop().await);
        assert!(f.frame.stop < dec!(189.30));
        assert_eq!(f.frame.mark, Some(dec!(189.30)));
        assert_eq!(f.frame.tick, dec!(0.01));
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn several_trims_sell_only_what_is_free_and_a_repeat_returns_the_same_receipt(
        pool: PgPool,
    ) {
        let d = held(pool, 10).await;
        let g = d.frame().await.frame.position_generation;
        let first = d.send(PolicyId::Trim, Some(5000), g, "k1").await.unwrap();
        assert_eq!((first.status.as_str(), first.quantity), ("Queued", Some(5)));
        let again = d.send(PolicyId::Trim, Some(5000), g, "k1").await.unwrap();
        assert_eq!(again, first, "a repeat returns the stored receipt");
        assert_eq!(d.exits().await.len(), 1, "and queues nothing");
        // Queuing an exit is not a new generation, so a frame read before it would still pass:
        // every new intent waits until the agent's own exit is done (Fable P1 review #6).
        let g2 = d.frame().await.frame.position_generation;
        assert_eq!(g2, g);
        let busy = d
            .send(PolicyId::Trim, Some(7500), g, "k2")
            .await
            .unwrap_err();
        assert!(conflict(busy).starts_with("EXIT_WORKING"));
        let busy = d
            .send(PolicyId::TightenToBreakeven, None, g, "k2t")
            .await
            .unwrap_err();
        assert!(conflict(busy).starts_with("EXIT_WORKING"));
        // A refusal stores nothing: its key is judged afresh, and still refused.
        let replay = d
            .send(PolicyId::Trim, Some(7500), g, "k2")
            .await
            .unwrap_err();
        assert!(conflict(replay).starts_with("EXIT_WORKING"));
        // Once that exit is done, a second intent on the same frame is allowed again.
        sqlx::query("UPDATE desk.order_intent SET state = 'canceled' WHERE kind = 'exit'")
            .execute(&d.owner)
            .await
            .unwrap();
        let second = d.send(PolicyId::Trim, Some(7500), g, "k2").await.unwrap();
        assert_eq!(second.quantity, Some(7), "7500 bp of 10 held");
        // Another body under a used key conflicts.
        match d.send(PolicyId::ExitAll, None, g, "k1").await.unwrap_err() {
            StorageError::Api(e) => assert_eq!(e.code, ErrorCode::IdempotencyConflict),
            other => panic!("{other:?}"),
        }
        let events: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM desk.trace_event WHERE producer_key LIKE 'agent_exit:%'",
        )
        .fetch_one(&d.owner)
        .await
        .unwrap();
        assert_eq!(events, 2);
        let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.position_agent_intent")
            .fetch_one(&d.owner)
            .await
            .unwrap();
        assert_eq!(stored, 2, "refusals store nothing");
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_operator_take_profit_nets_the_agents_working_exit(pool: PgPool) {
        let d = held(pool, 10).await;
        let g = d.frame().await.frame.position_generation;
        d.send(PolicyId::Trim, Some(5000), g, "k1").await.unwrap();
        // Take profit 8 of 10: the agent's 5 already being sold count, so 3 more are queued.
        storage::position_commands::submit(
            &d.api,
            d.t.ids.tenant,
            d.t.ids.user,
            d.episode,
            storage::position_commands::CommandInput {
                action: OperatorAction::TakeProfitQty,
                quantity: Some(8),
                percent_bp: None,
                expected_held_qty: 10,
                remainder_owner: Controller::Agent,
                idempotency_key: "tp8".into(),
                request_hash: "h-tp8".into(),
            },
            acting(),
        )
        .await
        .unwrap();
        let qty: Vec<i64> = d.exits().await.into_iter().map(|(q, _)| q).collect();
        assert_eq!(qty, vec![5, 3]);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_fill_after_the_frame_makes_it_stale(pool: PgPool) {
        let d = held(pool, 5).await;
        let g = d.frame().await.frame.position_generation;
        d.book("E2", 5, at_bar(32, 3)).await;
        match d
            .send(PolicyId::ExitAll, None, g, "stale")
            .await
            .unwrap_err()
        {
            StorageError::Api(e) => {
                assert_eq!(e.code, ErrorCode::Conflict);
                let current = e.current.expect("the current frame");
                assert_eq!(current["held_qty"], 10);
                assert_eq!(
                    current["episode_id"],
                    d.episode.to_string(),
                    "the whole frame"
                );
                assert!(current["position_generation"].as_i64().unwrap() > g);
            }
            other => panic!("{other:?}"),
        }
        assert!(d.exits().await.is_empty(), "nothing queued");
        let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.position_agent_intent")
            .fetch_one(&d.owner)
            .await
            .unwrap();
        assert_eq!(stored, 0, "a stale frame stores nothing");
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn tighten_raises_the_stop_to_breakeven_only_below_the_bid(pool: PgPool) {
        let d = held(pool, 5).await;
        let g = d.frame().await.frame.position_generation;
        let before = d.stop().await;
        // At a bid of 189.30 a breakeven stop would sit at the market: refused.
        let at_market = d
            .send(PolicyId::TightenToBreakeven, None, g, "t1")
            .await
            .unwrap_err();
        assert!(conflict(at_market).starts_with("AT_OR_ABOVE_MARK"));
        d.record(
            &[],
            quote(dec!(189.80), dec!(189.85), at_bar(32, 4)),
            at_bar(32, 4),
        )
        .await;
        let raised = d
            .send(PolicyId::TightenToBreakeven, None, g, "t2")
            .await
            .unwrap();
        assert_eq!(raised.status, "StopRaised");
        assert_eq!(raised.stop_from, Some(before));
        assert_eq!(raised.stop_to, Some(dec!(189.30)));
        assert_eq!(d.stop().await, dec!(189.30));
        let working: Option<Decimal> = sqlx::query_scalar(
            "SELECT stop_usd FROM desk.order_intent WHERE kind = 'protective'
              ORDER BY created_at DESC LIMIT 1",
        )
        .fetch_one(&d.owner)
        .await
        .unwrap();
        assert_eq!(
            working,
            Some(dec!(189.30)),
            "the working stop takes the raised trigger"
        );
        // The raise is a new generation; once there, it is never tighter again.
        let g2 = d.frame().await.frame.position_generation;
        assert!(g2 > g);
        let again = d
            .send(PolicyId::TightenToBreakeven, None, g2, "t3")
            .await
            .unwrap_err();
        assert!(conflict(again).starts_with("NOT_TIGHTER"));
        // A later entry fill re-resolves the exits but never lowers the raised stop.
        d.book("E2", 5, at_bar(32, 6)).await;
        assert_eq!(d.stop().await, dec!(189.30));
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn review_authority_and_human_control_refuse(pool: PgPool) {
        let d = held(pool, 10).await;
        let g = d.frame().await.frame.position_generation;
        d.authority("review").await;
        let review = d.send(PolicyId::ExitAll, None, g, "r1").await.unwrap_err();
        assert!(conflict(review).starts_with("REVIEW_REQUIRED"));
        d.authority("auto_paper").await;
        storage::position_commands::submit(
            &d.api,
            d.t.ids.tenant,
            d.t.ids.user,
            d.episode,
            storage::position_commands::CommandInput {
                action: OperatorAction::TakeControl,
                quantity: None,
                percent_bp: None,
                expected_held_qty: 10,
                remainder_owner: Controller::Human,
                idempotency_key: "take".into(),
                request_hash: "h-take".into(),
            },
            acting(),
        )
        .await
        .unwrap();
        let g = d.frame().await.frame.position_generation;
        let human = d.send(PolicyId::ExitAll, None, g, "h1").await.unwrap_err();
        assert!(conflict(human).starts_with("HUMAN_CONTROL"));
        assert!(d.exits().await.is_empty());
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_expired_command_cancels_its_own_working_exit(pool: PgPool) {
        let d = held(pool, 10).await;
        let input = |action, quantity, key: &str| storage::position_commands::CommandInput {
            action,
            quantity,
            percent_bp: None,
            expected_held_qty: 10,
            remainder_owner: Controller::Agent,
            idempotency_key: key.into(),
            request_hash: format!("h-{key}"),
        };
        for c in [
            input(OperatorAction::TakeProfitQty, Some(4), "tp"),
            input(OperatorAction::TakeControl, None, "take"),
        ] {
            storage::position_commands::submit(
                &d.api,
                d.t.ids.tenant,
                d.t.ids.user,
                d.episode,
                c,
                acting(),
            )
            .await
            .unwrap();
        }
        assert_eq!(d.exits().await, vec![(4, "ready".to_string())]);
        storage::position_commands::advance(&d.worker, d.t.ids.tenant, d.run)
            .await
            .unwrap();
        assert_eq!(d.exits().await, vec![(4, "cancel_pending".to_string())]);
        // A Market run's command events carry the wall-clock minute, not the session bar time.
        let at: DateTime<Utc> = sqlx::query_scalar(
            "SELECT at FROM desk.position_command_event WHERE status = 'Expired'",
        )
        .fetch_one(&d.owner)
        .await
        .unwrap();
        assert_eq!(at.timestamp() % 60, 0);
        assert!(
            at > open() + Duration::days(1),
            "wall clock, not the 2026-12-01 bar time"
        );
    }

    /// P1b: the position job is woken on a paper Market run once the review bar after the fill
    /// passes (it was only woken on simulated runs before).
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_market_runs_watch_job_wakes_after_the_review_bar(pool: PgPool) {
        let d = held(pool, 10).await;
        let waiting = || async {
            let w: bool = sqlx::query_scalar(
                "SELECT next_attempt_at = 'infinity' FROM desk.research_job
                  WHERE kind = 'run.watch' AND status = 'pending'",
            )
            .fetch_one(&d.owner)
            .await
            .unwrap();
            w
        };
        // Filled in bar 31: the job is not leasable yet.
        assert!(waiting().await);
        let later = at_bar(34, 5);
        storage::clock::market_tick(&d.worker, d.t.ids.tenant, d.run, later)
            .await
            .unwrap();
        storage::positions::supervise_at(&d.worker, d.t.ids.tenant, d.run, Some(33), later)
            .await
            .unwrap();
        assert!(!waiting().await, "woken after bar 31 + 2");
    }

    /// Fable P1 review #8: a retried job whose model words the reason differently replays.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_repeat_with_another_reason_replays_the_receipt(pool: PgPool) {
        let d = held(pool, 10).await;
        let g = d.frame().await.frame.position_generation;
        let first = d.send(PolicyId::Trim, Some(5000), g, "r1").await.unwrap();
        let again = agent::submit(
            &d.api,
            d.t.ids.tenant,
            d.episode,
            IntentInput {
                policy: PolicyId::Trim,
                fraction_bp: Some(5000),
                position_generation: g,
                key: "r1".into(),
                reason: "worded differently on the retry".into(),
            },
            acting(),
        )
        .await
        .unwrap();
        assert_eq!(again, first);
        assert_eq!(d.exits().await.len(), 1, "and queues nothing");
    }

    /// Fable P1 review #10: an agent-raised stop is never moved down when a later entry fill
    /// re-resolves the Market exit policy (`market_exit_policy` keeps the higher stop).
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_agent_raised_stop_survives_a_later_entry_fill(pool: PgPool) {
        let d = held(pool, 5).await;
        d.record(
            &[],
            quote(dec!(189.80), dec!(189.85), at_bar(32, 4)),
            at_bar(32, 4),
        )
        .await;
        let g = d.frame().await.frame.position_generation;
        let raised = d
            .send(PolicyId::TightenToBreakeven, None, g, "keep")
            .await
            .unwrap();
        assert_eq!(raised.stop_to, Some(dec!(189.30)));
        let g_raised = d.frame().await.frame.position_generation;
        d.book("E2", 5, at_bar(32, 6)).await;
        let f = d.frame().await.frame;
        assert_eq!(f.held_qty, 10, "the later fill was booked");
        assert!(
            f.position_generation > g_raised,
            "and re-resolved the exits"
        );
        assert_eq!(d.stop().await, dec!(189.30), "never lowered");
    }
}
