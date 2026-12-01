//! Fix wave batch CLN: clock holds, deterministic settlement time, real equity history, derived
//! candidate text, one outstanding entry per mandate, and the application invariants.
#[path = "b1/support.rs"]
mod support;

use brokers::BrokerFill;
use chrono::{DateTime, Utc};
use domain::enums::{Environment, FixtureId, RunVariant};
use domain::error::{ApiError, ErrorCode};
use domain::events::EventType;
use domain::ids::{MandateId, RunId};
use domain::time::SystemClock;
use ledger::invariants;
use ledger::ExecutionFact;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::path::PathBuf;
use storage::admission::{accept, ApproveInput};
use storage::booking::{book_execution, BookOutcome};
use storage::clock::{self, ClockAction};
use storage::decisions::{self, PrincipalCtx, SubmitContext};
use storage::research::{self, ResearchData, StartRunInput};
use storage::testkit::{role_pool, seeded, SeededTenant};
use storage::trace::{self, NewEvent};
use storage::{limits, settlement, summary, tx, StorageError};
use strategy::{ScreenPolicy, ScreenRow};
use support::{at, dec as d, world, World};

fn repo(dir: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(dir)
}

async fn sql(pool: &PgPool, statement: &str) {
    sqlx::raw_sql(statement).execute(pool).await.expect("sql");
}

// ----- B-L1: manual advance respects the barriers and the egress hold --------------------------

async fn bar_of(w: &World, run: RunId) -> i64 {
    w.count(&format!(
        "SELECT bar::bigint FROM desk.run_clock WHERE run_id = '{}'",
        run.as_uuid()
    ))
    .await
}

async fn advance(w: &World, api: &PgPool, run: RunId) -> Result<u32, ErrorCode> {
    clock::control(api, w.tenant(), run, ClockAction::Advance)
        .await
        .map(|c| c.bar)
        .map_err(|e| ApiError::from(e).code)
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn advance_stops_at_the_decision_and_approval_barriers(owner: PgPool) {
    let w = world(owner).await;
    let api = role_pool(&w.owner, "desk_api").await;
    let undecided = w.run(2001, 8, "").await;
    assert_eq!(advance(&w, &api, undecided.id).await, Ok(9));
    assert_eq!(
        advance(&w, &api, undecided.id).await,
        Err(ErrorCode::Conflict)
    );
    assert_eq!(bar_of(&w, undecided.id).await, 9);

    let pending = w.run(2002, 9, "pending_approval").await;
    assert_eq!(advance(&w, &api, pending.id).await, Ok(10));
    assert_eq!(
        advance(&w, &api, pending.id).await,
        Err(ErrorCode::Conflict)
    );
    // A decision that no longer awaits approval lets the clock pass; a pause does not stop a step.
    sql(
        &w.owner,
        "UPDATE desk.decision SET status = 'approved'; UPDATE desk.run_clock SET paused = true",
    )
    .await;
    assert_eq!(advance(&w, &api, pending.id).await, Ok(11));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn advance_is_refused_while_egress_is_disabled(owner: PgPool) {
    let w = world(owner).await;
    let api = role_pool(&w.owner, "desk_api").await;
    let run = w.run(2001, 3, "").await;
    sql(&w.owner, "UPDATE desk.account SET egress_enabled = false").await;
    assert_eq!(advance(&w, &api, run.id).await, Err(ErrorCode::Conflict));
    assert_eq!(bar_of(&w, run.id).await, 3);
    // Pause still works during the hold.
    clock::control(&api, w.tenant(), run.id, ClockAction::Pause)
        .await
        .expect("pause");
}

// ----- B-L2: late settlement is stamped with the run's close time ------------------------------

async fn settle(w: &World, api: &PgPool, run: RunId) {
    let mut t = tx::scoped(api, w.tenant()).await.expect("tx");
    settlement::settle_receipt(&mut t, w.tenant(), run)
        .await
        .expect("settle")
        .expect("a revision");
    t.commit().await.expect("commit");
}

/// (journal times, receipt event times, reconciled_at) of a run.
async fn stamps(w: &World, run: RunId) -> (Vec<DateTime<Utc>>, Vec<DateTime<Utc>>, Value) {
    let journals = sqlx::query_scalar(
        "SELECT occurred_at FROM desk.journal_transaction WHERE run_id = $1 ORDER BY occurred_at",
    )
    .bind(run.as_uuid())
    .fetch_all(&w.owner)
    .await
    .expect("journals");
    let events = sqlx::query_scalar(
        "SELECT occurred_at FROM desk.trace_event
          WHERE run_id = $1 AND event_type = 'receipt.published' ORDER BY seq",
    )
    .bind(run.as_uuid())
    .fetch_all(&w.owner)
    .await
    .expect("events");
    let reconciled = sqlx::query_scalar(
        "SELECT body->'reconciled_at' FROM desk.receipt_revision
          WHERE run_id = $1 ORDER BY revision DESC LIMIT 1",
    )
    .bind(run.as_uuid())
    .fetch_one(&w.owner)
    .await
    .expect("receipt");
    (journals, events, reconciled)
}

/// A closed baseline trade (position closed at bar 20) settled when the clock shows `clock_bar`.
async fn closed_trade_settled_at(w: &World, api: &PgPool, number: u32, clock_bar: u32) -> RunId {
    let run = w.run(number, clock_bar, "approved").await;
    sql(
        &w.owner,
        &format!(
            "UPDATE desk.workflow_run SET status = 'Closed', variant = 'baseline'
              WHERE run_id = '{0}';
             INSERT INTO desk.position_episode (tenant_id, episode_id, account_id, environment,
               mandate_id, run_id, instrument_id, strategy_version_id, exit_policy, held_qty,
               desired_protective_qty, confirmed_protective_qty, state, opened_at, closed_at)
             SELECT tenant_id, gen_random_uuid(), account_id, environment, mandate_id, run_id,
               'SYN:KITE', 'event-continuation@3', '{{}}', 0, 0, 0, 'closed',
               '2026-11-20T15:12:00Z', '2026-11-20T15:20:00Z'
               FROM desk.workflow_run WHERE run_id = '{0}'",
            run.id.as_uuid()
        ),
    )
    .await;
    settle(w, api, run.id).await;
    run.id
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn late_settlement_of_a_trade_ignores_the_clock_bar(owner: PgPool) {
    let w = world(owner).await;
    let api = role_pool(&w.owner, "desk_api").await;
    let early = closed_trade_settled_at(&w, &api, 2001, 21).await;
    let late = closed_trade_settled_at(&w, &api, 2002, 23).await;
    let (early, late) = (stamps(&w, early).await, stamps(&w, late).await);
    assert!(!early.0.is_empty(), "allocation journals");
    assert_eq!(early, late);
    assert!(early.0.iter().chain(&early.1).all(|t| *t == at(20)));
    assert_eq!(early.2, json!("2026-11-20T15:20:00Z"));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn late_settlement_of_an_abstention_uses_the_abstention_time(owner: PgPool) {
    let w = world(owner).await;
    let api = role_pool(&w.owner, "desk_api").await;
    let run = w.run(2001, 12, "").await;
    sql(
        &w.owner,
        "UPDATE desk.workflow_run SET status = 'Abstained'",
    )
    .await;
    let mut t = tx::scoped(&api, w.tenant()).await.expect("tx");
    trace::append(
        &mut t,
        w.tenant(),
        NewEvent {
            run_id: run.id,
            account_id: w.account(),
            environment: Environment::Paper,
            decision_id: None,
            event_type: EventType::RunAbstained,
            producer: "test".into(),
            producer_key: "abstain".into(),
            occurred_at: at(6),
            parent_event_ids: Vec::new(),
            causation_id: None,
            strategy_version: None,
            evidence_refs: Vec::new(),
            summary: "Abstained.".into(),
            payload: json!({}),
            display: None,
            tape: false,
        },
    )
    .await
    .expect("event");
    t.commit().await.expect("commit");
    settle(&w, &api, run.id).await;
    let (_, events, reconciled) = stamps(&w, run.id).await;
    assert_eq!(events, vec![at(6)]);
    assert_eq!(reconciled, json!("2026-11-20T15:06:00Z"));
}

// ----- B-L3 / CA-29: equity history is the ledger, marked --------------------------------------

async fn history(api: &PgPool, t: &SeededTenant, range: &str) -> summary::EquityHistoryDto {
    let mut tx = tx::scoped_read(api, t.ids.tenant).await.expect("tx");
    summary::equity_history(&mut tx, t.ids.paper_account, range)
        .await
        .expect("history")
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn equity_history_is_flat_at_opening_cash_before_any_trade(owner: PgPool) {
    let t = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    for (range, n, labels) in [
        ("1W", 7, ["Nov 14", "Nov 17", "Nov 20"]),
        ("1M", 30, ["Oct 22", "Nov 05", "Nov 20"]),
        ("3M", 65, ["Sep 17", "Oct 19", "Nov 20"]),
    ] {
        let h = history(&api, &t, range).await;
        assert_eq!(h.points, vec![dec!(25884.60); n], "{range}");
        assert_eq!(h.end, dec!(25884.60));
        assert_eq!(h.axis_labels, labels);
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn equity_history_follows_journals_and_marks(owner: PgPool) {
    let t = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let mut tx = tx::scoped(&api, t.ids.tenant).await.expect("tx");
    for (id, side, price, when) in [
        ("H1", execution::Side::Buy, dec!(50), "2026-11-16T15:00:00Z"),
        (
            "H2",
            execution::Side::Sell,
            dec!(55),
            "2026-11-18T15:00:00Z",
        ),
    ] {
        let fact = ExecutionFact {
            execution_id: id.into(),
            instrument_id: "SYN:KITE".into(),
            side,
            qty: 10,
            price,
            fee: dec!(0.10),
            at: when.parse().expect("time"),
            mandate_id: t.ids.mandate,
            run_id: None,
        };
        storage::ledger::post_execution(
            &mut tx,
            t.ids.tenant,
            t.ids.paper_account,
            Environment::Paper,
            &fact,
        )
        .await
        .expect("post");
    }
    tx.commit().await.expect("commit");
    let h = history(&api, &t, "1W").await;
    // Nov 14, 15: untouched. Nov 16, 17: the open lot at cost, less the fee. From Nov 18: closed.
    let (flat, open, closed) = (dec!(25884.60), dec!(25884.50), dec!(25934.40));
    assert_eq!(h.points, [flat, flat, open, open, closed, closed, closed]);
    assert_eq!(h.end, closed);
    let wire = serde_json::to_value(&h).expect("json");
    assert_eq!(wire["points"][2], "25884.500000");
    // The series is the ledger's, and says so.
    assert_eq!(wire["illustrative"], false);
}

/// A past day's point must not use a mark that the owning run's clock has not reached.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn equity_history_past_points_stop_at_the_run_clock(owner: PgPool) {
    let w = world(owner).await;
    let api = role_pool(&w.owner, "desk_api").await;
    let run = w.run(2001, 12, "").await;
    let mut tx = tx::scoped(&api, w.tenant()).await.expect("tx");
    // The second fill is dated three days later, so that Nov 20 is a past point.
    for (id, instrument, price, when, run_id) in [
        (
            "C1",
            "SYN:KITE",
            dec!(50),
            "2026-11-20T15:12:00Z",
            Some(run.id),
        ),
        ("C2", "SYN:ORLN", dec!(20), "2026-11-23T15:00:00Z", None),
    ] {
        let fact = ExecutionFact {
            execution_id: id.into(),
            instrument_id: instrument.into(),
            side: execution::Side::Buy,
            qty: 10,
            price,
            fee: Decimal::ZERO,
            at: when.parse().expect("time"),
            mandate_id: w.seed.ids.mandate,
            run_id,
        };
        storage::ledger::post_execution(
            &mut tx,
            w.tenant(),
            w.account(),
            Environment::Paper,
            &fact,
        )
        .await
        .expect("post");
    }
    tx.commit().await.expect("commit");
    let mark = |bar: i32| {
        let pool = w.owner.clone();
        async move {
            sqlx::query_scalar::<_, Decimal>(
                "SELECT price_usd FROM desk.mark WHERE session_id = 'earnings-session-v1'
                    AND instrument_id = 'SYN:KITE' AND bar = $1",
            )
            .bind(bar)
            .fetch_one(&pool)
            .await
            .expect("mark")
        }
    };
    let (reached, last) = (mark(12).await, mark(23).await);
    assert_ne!(reached, last, "the fixture must tell the two marks apart");
    let h = history(&api, &w.seed, "1W").await;
    assert_eq!(h.axis_labels[2], "Nov 23");
    // Nov 20 is the fourth of Nov 17..=23: cash after the first fill plus 10 shares at bar 12.
    assert_eq!(h.points[3], dec!(25384.60) + dec!(10) * reached);
}

// ----- CA-30: daily-loss headroom --------------------------------------------------------------

async fn summary_value(api: &PgPool, t: &SeededTenant) -> Value {
    let mut tx = tx::scoped(api, t.ids.tenant).await.expect("tx");
    let s = summary::account_summary(&mut tx, t.ids.paper_account)
        .await
        .expect("summary");
    tx.commit().await.expect("commit");
    serde_json::to_value(s).expect("json")
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn summary_has_a_null_daily_loss_without_an_active_mandate(owner: PgPool) {
    let t = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    sql(&owner, "UPDATE desk.mandate SET active_revision = NULL").await;
    let s = summary_value(&api, &t).await;
    assert_eq!(s.get("daily_loss"), Some(&Value::Null));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn summary_reports_the_daily_loss_headroom(owner: PgPool) {
    let w = world(owner).await;
    let api = role_pool(&w.owner, "desk_api").await;
    w.run(2001, 12, "").await;
    let s = summary_value(&api, &w.seed).await;
    let mut tx = tx::scoped(&api, w.tenant()).await.expect("tx");
    let state = limits::account_loss_headroom(&mut tx, w.account(), Environment::Paper, at(12))
        .await
        .expect("loss state")
        .expect("an active mandate");
    assert_eq!(s["daily_loss"]["limit"], "100.00");
    assert_eq!(s["daily_loss"]["latched"], false);
    assert_eq!(
        s["daily_loss"]["used"],
        domain::money::fmt2(state.daily_loss_used)
    );
    assert_eq!(
        s["daily_loss"]["headroom"],
        domain::money::fmt2(state.daily_headroom)
    );
}

/// Simulated losses count up to the latest simulated time of any run, never the wall clock and
/// never only up to an older run that is still waiting.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn summary_daily_loss_is_read_at_the_latest_simulated_time(owner: PgPool) {
    let w = world(owner).await;
    let api = role_pool(&w.owner, "desk_api").await;
    w.run(2001, 10, "").await;
    let closed = w.run(2002, 23, "").await;
    sql(
        &w.owner,
        &format!(
            "UPDATE desk.workflow_run SET status = 'Closed' WHERE run_id = '{}'",
            closed.id.as_uuid()
        ),
    )
    .await;
    let mut tx = tx::scoped(&api, w.tenant()).await.expect("tx");
    for (id, side, price, bar) in [
        ("L1", execution::Side::Buy, dec!(50), 12),
        ("L2", execution::Side::Sell, dec!(45), 20),
    ] {
        let fact = ExecutionFact {
            execution_id: id.into(),
            instrument_id: "SYN:KITE".into(),
            side,
            qty: 10,
            price,
            fee: dec!(0.10),
            at: at(bar),
            mandate_id: w.seed.ids.mandate,
            run_id: Some(closed.id),
        };
        storage::ledger::post_execution(
            &mut tx,
            w.tenant(),
            w.account(),
            Environment::Paper,
            &fact,
        )
        .await
        .expect("post");
    }
    tx.commit().await.expect("commit");
    let loss = summary_value(&api, &w.seed).await["daily_loss"].clone();
    assert_eq!(
        loss,
        json!({"used": "50.20", "limit": "100.00", "headroom": "49.80", "latched": false,
               "reset_label": "00:00 ET"})
    );
}

// ----- CA-28: candidate text states the gate outcomes ------------------------------------------

fn data(fixture: FixtureId) -> ResearchData {
    ResearchData::load(&repo("fixtures"), &repo("strategies"), fixture).expect("research data")
}

/// (instrument, why) of every instrument's best pair under `max_spread_bp`.
fn whys(data: &ResearchData, max_spread_bp: Decimal) -> Vec<(String, String)> {
    let policy = ScreenPolicy {
        max_spread_bp,
        allowed_symbols: ["KITE", "ORLN", "VLTA", "MRDN"].map(String::from).to_vec(),
        top_k: data.fx.screen.top_k,
    };
    let approved: Vec<String> = data
        .manifests
        .iter()
        .map(|m| m.strategy_version_id.clone())
        .collect();
    let screen: Vec<ScreenRow> = strategy::screen(&data.fx, &policy);
    let ranking = strategy::rank(&data.fx, &screen, &policy, &approved);
    let mut out: Vec<(String, String)> = Vec::new();
    for pair in &ranking.pairs {
        if out.iter().all(|(id, _)| *id != pair.input.instrument_id) {
            out.push((
                pair.input.instrument_id.clone(),
                strategy::why_for(&data.fx, &ranking, pair),
            ));
        }
    }
    out
}

const EARNINGS_WHY: [(&str, &str); 4] = [
    (
        "SYN:KITE",
        "A confirmed issuer release and executable spread cleared the strategy gates.",
    ),
    (
        "SYN:ORLN",
        "Volume confirmed the breakout. A smaller conservative payoff places it second.",
    ),
    (
        "SYN:VLTA",
        "Tail-loss penalty exceeds the lower bound on mean payoff.",
    ),
    (
        "SYN:MRDN",
        "Observed spread of 24 bp exceeds the 15 bp mandate limit.",
    ),
];

fn owned(rows: &[(&str, &str)]) -> Vec<(String, String)> {
    rows.iter()
        .map(|(a, b)| ((*a).to_string(), (*b).to_string()))
        .collect()
}

#[test]
fn earnings_candidate_text_is_derived_and_unchanged() {
    let mut earnings = data(FixtureId::EarningsSession);
    // The text must come from the gates, not from the fixture's copy.
    earnings.fx.candidate_copy = Default::default();
    assert_eq!(whys(&earnings, dec!(15)), owned(&EARNINGS_WHY));
}

#[test]
fn wide_spread_candidate_text_quotes_the_users_limit() {
    let wide = data(FixtureId::WideSpreadSession);
    let expected = |limit: &str| -> Vec<(String, String)> {
        [
            ("SYN:KITE", "24"),
            ("SYN:ORLN", "25"),
            ("SYN:VLTA", "33.33"),
            ("SYN:MRDN", "40"),
        ]
        .iter()
        .map(|(id, spread)| {
            (
                (*id).to_string(),
                format!("Observed spread of {spread} bp exceeds the {limit} bp mandate limit."),
            )
        })
        .collect()
    };
    assert_eq!(whys(&wide, dec!(15)), expected("15"));
    assert_eq!(whys(&wide, dec!(20.5)), expected("20.5"));
    for (id, why) in expected("15") {
        assert_eq!(strategy::candidate_why(&wide.fx, &id), why, "fixture copy");
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn stored_candidates_carry_the_derived_text(owner: PgPool) {
    let t = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let out = research::start_run(
        &api,
        t.ids.tenant,
        &repo("fixtures"),
        &repo("strategies"),
        StartRunInput {
            mandate_id: t.ids.mandate,
            fixture: FixtureId::EarningsSession,
            variant: RunVariant::FullTeam,
            pace_mode: domain::enums::PaceMode::Instant,
            trigger: "test".into(),
            seed: 42,
            idempotency_key: "fix-cln-candidates".into(),
            request_hash: "h".into(),
            evaluation: None,
        },
        &SystemClock,
    )
    .await
    .expect("run");
    let mut tx = tx::scoped_read(&api, t.ids.tenant).await.expect("tx");
    let rows: Vec<(String, String)> = research::read_candidates(&mut tx, out.run_id)
        .await
        .expect("candidates")
        .into_iter()
        .map(|c| (c.instrument_id, c.why))
        .collect();
    assert_eq!(rows, owned(&EARNINGS_WHY));
}

// ----- B-L9: one mandate cannot hold two runs on one instrument --------------------------------

/// A full-team run awaiting approval, made as `start_run` and the research worker make it.
async fn pending(
    api: &PgPool,
    t: &SeededTenant,
    mandate: MandateId,
    key: &str,
) -> (RunId, ApproveInput) {
    let data = data(FixtureId::EarningsSession);
    let run = research::start_run(
        api,
        t.ids.tenant,
        &repo("fixtures"),
        &repo("strategies"),
        StartRunInput {
            mandate_id: mandate,
            fixture: FixtureId::EarningsSession,
            variant: RunVariant::FullTeam,
            pace_mode: domain::enums::PaceMode::Stream,
            trigger: "test".into(),
            seed: 42,
            idempotency_key: key.into(),
            request_hash: key.into(),
            evaluation: None,
        },
        &SystemClock,
    )
    .await
    .expect("run")
    .run_id;
    let mut tx = tx::scoped_read(api, t.ids.tenant).await.expect("tx");
    let record = research::run_record(&mut tx, run).await.expect("record");
    let m = research::mandate_state(&mut tx, mandate, None, Some(run))
        .await
        .expect("mandate");
    drop(tx);
    let (screen, ranking, _) = data.rank(&m.policy);
    let assessment =
        research::assess(&data, &screen, &ranking, &m, RunVariant::FullTeam).expect("assessment");
    let (_, sizing) = assessment.sizing.expect("sized");
    let selected = ranking.selected.as_ref().expect("selected");
    let manifest = data
        .manifest(&selected.input.strategy_version)
        .expect("manifest");
    let proposal = strategy::build_proposal(&strategy::BaselineContext {
        fx: &data.fx,
        manifest: &manifest,
        ranking: &ranking,
        sizing: &sizing,
        run_id: run,
        account_id: record.account_id,
        mandate_id: record.mandate_id,
        mandate_revision: record.mandate_revision,
        policy_digest: m.policy_digest.clone(),
        snapshot: &record.snapshot,
        variant: RunVariant::FullTeam,
        expected_model_cost: data.expected_model_cost(RunVariant::FullTeam),
    })
    .expect("proposal");
    let account_id = proposal.account_id;
    let out = decisions::submit_proposal(
        api,
        t.ids.tenant,
        run,
        proposal,
        SubmitContext::default(),
        &SystemClock,
    )
    .await
    .expect("submit");
    let input = ApproveInput {
        decision_id: out.decision_id,
        proposal_digest: out.proposal_digest,
        account_id,
        environment: Environment::Paper,
        expires_at: out.expires_at,
        idem_key: format!("approve-{key}"),
    };
    (run, input)
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn concurrent_approvals_cannot_put_two_runs_on_one_instrument(owner: PgPool) {
    let t = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    // Enough capital for two entries, so only the outstanding-order gate can refuse the second.
    sql(
        &owner,
        "UPDATE desk.mandate_version SET capital_usd = 10000;
         UPDATE desk.mandate_allocation SET available_usd = 10000",
    )
    .await;
    let (_, a) = pending(&api, &t, t.ids.mandate, "fix-cln-b-l9-a").await;
    let (_, b) = pending(&api, &t, t.ids.mandate, "fix-cln-b-l9-b").await;
    let who = PrincipalCtx {
        tenant: t.ids.tenant,
        user: Some(t.ids.user),
    };
    let (a, b) = tokio::join!(accept(&api, &who, a, false), accept(&api, &who, b, false));
    let results = [a, b];
    assert_eq!(
        results.iter().filter(|r| r.is_ok()).count(),
        1,
        "{results:?}"
    );
    let refused: Vec<String> = results
        .into_iter()
        .filter_map(Result::err)
        .map(|e: StorageError| ApiError::from(e).message)
        .collect();
    assert_eq!(refused, ["This mandate has an outstanding order."]);
    let intents: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.order_intent")
        .fetch_one(&owner)
        .await
        .expect("count");
    assert_eq!(intents, 1);
}

// ----- CA-35: application invariants -----------------------------------------------------------

#[test]
fn filled_quantity_must_equal_the_active_executions() {
    assert!(invariants::check_filled_matches_executions(40, &[16, 24]).is_ok());
    assert!(invariants::check_filled_matches_executions(0, &[]).is_ok());
    assert!(invariants::check_filled_matches_executions(40, &[16]).is_err());
}

#[test]
fn filled_plus_leaves_stays_within_the_order_unless_quarantined() {
    assert!(invariants::check_fill_bounds(40, 16, 24, false).is_ok());
    assert!(invariants::check_fill_bounds(40, 16, 0, false).is_ok());
    assert!(invariants::check_fill_bounds(40, 30, 11, false).is_err());
    assert!(invariants::check_fill_bounds(40, 41, 0, true).is_ok());
    assert!(invariants::check_fill_bounds(40, -1, 0, false).is_err());
}

#[test]
fn mandate_reservations_stay_within_the_account_authorisation() {
    assert!(invariants::check_mandate_reservations(&[dec!(10), dec!(5)], dec!(15)).is_ok());
    assert!(invariants::check_mandate_reservations(&[], Decimal::ZERO).is_ok());
    assert!(invariants::check_mandate_reservations(&[dec!(10), dec!(5.01)], dec!(15)).is_err());
}

#[test]
fn protection_never_exceeds_the_confirmed_exposure() {
    assert!(invariants::check_protection_coverage(16, 16, false).is_ok());
    assert!(invariants::check_protection_coverage(17, 16, false).is_err());
    assert!(invariants::check_protection_coverage(17, 16, true).is_ok());
}

#[test]
fn an_unrecognised_execution_must_be_in_the_external_workflow() {
    assert!(invariants::check_execution_attributed("E1", true, false).is_ok());
    assert!(invariants::check_execution_attributed("E1", false, true).is_ok());
    assert!(invariants::check_execution_attributed("E1", false, false).is_err());
}

/// Every ch.18 invariant against the stored state.
async fn check_all(w: &World) {
    let orders: Vec<(i64, i64, i64, Vec<i64>)> = sqlx::query_as(
        "SELECT i.quantity, i.filled_qty, i.leaves_qty,
                ARRAY(SELECT e.quantity FROM desk.execution e
                       WHERE e.tenant_id = i.tenant_id AND e.intent_id = i.intent_id
                         AND e.status <> 'busted')
           FROM desk.order_intent i",
    )
    .fetch_all(&w.owner)
    .await
    .expect("orders");
    for (qty, filled, leaves, executions) in orders {
        invariants::check_filled_matches_executions(filled, &executions).expect("filled");
        invariants::check_fill_bounds(qty, filled, leaves, false).expect("bounds");
    }
    let (available, reserved) = w.cash().await;
    let mandates: Vec<Decimal> =
        sqlx::query_scalar("SELECT reserved_usd FROM desk.mandate_allocation")
            .fetch_all(&w.owner)
            .await
            .expect("allocations");
    invariants::check_mandate_reservations(&mandates, reserved).expect("reservations");
    let cash: Decimal = sqlx::query_scalar(
        "SELECT COALESCE(SUM(amount), 0) FROM desk.posting WHERE ledger_account = $1",
    )
    .bind(ledger::CASH_TRADE_DATE)
    .fetch_one(&w.owner)
    .await
    .expect("cash");
    invariants::check_balanced_cash(available, reserved, cash).expect("cash");
    let episodes: Vec<(i64, i64)> =
        sqlx::query_as("SELECT held_qty, confirmed_protective_qty FROM desk.position_episode")
            .fetch_all(&w.owner)
            .await
            .expect("episodes");
    for (held, protected) in &episodes {
        invariants::check_protection_coverage(*protected, *held, false).expect("coverage");
    }
    let lots: i64 = w
        .count("SELECT COALESCE(SUM(quantity_open), 0)::bigint FROM desk.lot")
        .await;
    assert_eq!(lots, episodes.iter().map(|e| e.0).sum::<i64>(), "lots");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn invariants_hold_after_every_booking(owner: PgPool) {
    let w = world(owner).await;
    // The opening journal exists before any fill in a running desk.
    let api = role_pool(&w.owner, "desk_api").await;
    summary_value(&api, &w.seed).await;
    let run = w.run(2001, 12, "approved").await;
    let entry = w.entry(&run).await;
    check_all(&w).await;
    let fill = |client: Option<&str>, id: &str, qty, price: &str| BrokerFill {
        execution_id: id.into(),
        client_order_id: client.map(str::to_owned),
        side: execution::Side::Buy,
        qty,
        price: d(price),
        fee: d("0.10"),
        venue_time: at(12),
        raw_digest: format!("sha256:{id}"),
        symbol: Some("KITE".into()),
    };
    for (id, qty, price, expected) in [
        ("E1", 16, "50.00", false),
        ("E1", 16, "50.00", true),
        ("E2", 24, "50.05", false),
    ] {
        let outcome = book_execution(
            &w.pool,
            w.tenant(),
            w.account(),
            World::ENV,
            &fill(Some(&entry.client), id, qty, price),
            Some(12),
        )
        .await
        .expect("book");
        assert_eq!(matches!(outcome, BookOutcome::Duplicate), expected, "{id}");
        check_all(&w).await;
    }
    // An execution with no local intent enters the external-activity workflow.
    book_execution(
        &w.pool,
        w.tenant(),
        w.account(),
        World::ENV,
        &fill(None, "M1", 1, "10.00"),
        None,
    )
    .await
    .expect("external");
    let local = w
        .count("SELECT count(*) FROM desk.execution WHERE broker_execution_id = 'M1' AND intent_id IS NOT NULL")
        .await;
    let external = w
        .count("SELECT count(*) FROM desk.journal_transaction WHERE kind = 'external_activity'")
        .await;
    invariants::check_execution_attributed("M1", local > 0, external > 0).expect("attributed");
    assert_eq!(external, 1);
}
