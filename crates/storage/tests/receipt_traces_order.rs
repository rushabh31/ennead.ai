//! Receipt export orders the minute-labelled `traces` by display bar, then group (pre-trade
//! research, account side, post-trade research), then seq. Only research rows race against
//! account rows; each side is seq-ordered within itself (the research graph posts roles
//! sequentially in a fixed order), so seq is the true order inside a group.
use chrono::{TimeZone, Utc};
use domain::enums::{Environment, TapeKind};
use domain::events::{EventType, TapeDisplay};
use domain::ids::RunId;
use serde_json::json;
use sqlx::PgPool;
use storage::testkit::{role_pool, seeded, SeededTenant};
use storage::trace::{self, NewEvent};
use storage::{receipts, tx};

fn tape_event(t: &SeededTenant, run: RunId, key: &str, bar: u32) -> NewEvent {
    tape_event_by(t, run, "test", key, bar)
}

fn tape_event_by(t: &SeededTenant, run: RunId, producer: &str, key: &str, bar: u32) -> NewEvent {
    NewEvent {
        run_id: run,
        account_id: t.ids.paper_account,
        environment: Environment::Paper,
        decision_id: None,
        event_type: EventType::SnapshotPinned,
        producer: producer.into(),
        producer_key: key.into(),
        occurred_at: Utc.with_ymd_and_hms(2026, 11, 20, 15, 2, 0).unwrap(),
        parent_event_ids: vec![],
        causation_id: None,
        strategy_version: None,
        evidence_refs: vec![],
        summary: "s".into(),
        payload: json!({}),
        display: Some(TapeDisplay {
            bar,
            role: 0,
            kind: TapeKind::Observe,
            title: key.into(),
            detail: "d".into(),
            qty: 0,
            price: "0".parse().unwrap(),
        }),
        tape: true,
    }
}

async fn open_run(
    pool: &PgPool,
    t: &SeededTenant,
) -> (domain::ids::TenantId, RunId, tx::Tx<'static>) {
    let (tenant, run) = (t.ids.tenant, RunId::new_v4());
    let mut w = tx::scoped(pool, tenant).await.unwrap();
    sqlx::query(
        "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment, mandate_id,
           mandate_revision, variant, fixture, trigger, status, profile_pins, idempotency_key, request_hash, created_at)
         VALUES ($1,$2,'R-2001',$3,'paper',$4,1,'full_team','earnings-session','manual','Closed','[]',$5,'h',now())",
    )
    .bind(tenant.as_uuid())
    .bind(run.as_uuid())
    .bind(t.ids.paper_account.as_uuid())
    .bind(t.ids.mandate.as_uuid())
    .bind(run.to_string())
    .execute(&mut *w)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO desk.run_clock (tenant_id, run_id, clock_kind, session_start, bar, pace_mode)
         VALUES ($1,$2,'simulated','2026-11-20T15:00:00Z',23,'instant')",
    )
    .bind(tenant.as_uuid())
    .bind(run.as_uuid())
    .execute(&mut *w)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO desk.receipt_revision (tenant_id, run_id, revision, status, body, journal_watermark, usage_watermark)
         VALUES ($1,$2,1,'final','{}','j','u')",
    )
    .bind(tenant.as_uuid())
    .bind(run.as_uuid())
    .execute(&mut *w)
    .await
    .unwrap();
    (tenant, run, w)
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn receipt_export_orders_traces_by_bar_then_seq(pool: PgPool) {
    let t = seeded(&pool).await;
    let api = role_pool(&pool, "desk_api").await;
    let (tenant, run, mut w) = open_run(&pool, &t).await;
    // seq order: bar 16 first (lower seq), then two bar 13 events.
    for (key, bar) in [("late-16", 16), ("early-13a", 13), ("early-13b", 13)] {
        trace::append(&mut w, tenant, tape_event(&t, run, key, bar))
            .await
            .unwrap();
    }
    // Same bar, two producers: research appended first (lower seq), supervisor second.
    for (producer, key) in [
        ("research.analyst", "reviewed"),
        ("account.supervisor", "scale_out"),
    ] {
        trace::append(&mut w, tenant, tape_event_by(&t, run, producer, key, 15))
            .await
            .unwrap();
    }
    w.commit().await.unwrap();

    let mut r = tx::scoped(&api, tenant).await.unwrap();
    let (_, body) = receipts::export(&mut r, run).await.unwrap().unwrap();
    let events: Vec<&str> = body["traces"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["event"].as_str().unwrap())
        .collect();
    // Bars ascend regardless of seq; within bar 15, research precedes the account side.
    assert_eq!(
        events,
        ["early-13a", "early-13b", "reviewed", "scale_out", "late-16"]
    );
}

/// A real same-bar chain, in seq order: research reviews, the API approves, the gateway fills.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn receipt_export_orders_same_bar_traces_causally(pool: PgPool) {
    let got = export_titles(
        &pool,
        &[
            (15, "research.analyst", "reviewed".into()),
            (15, "api", "approval".into()),
            (15, "account.gateway", "fill".into()),
        ],
    )
    .await;
    assert_eq!(got, ["reviewed", "approval", "fill"]);
}

/// The gateway writes before and after a trigger on one bar; seq decides, not producer name.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn receipt_export_keeps_gateway_rows_either_side_of_a_trigger_in_seq_order(pool: PgPool) {
    let got = export_titles(
        &pool,
        &[
            (23, "account.gateway", "Entry filled".into()),
            (23, "account.supervisor", "Stop triggered".into()),
            (23, "account.gateway", "Position closed".into()),
        ],
    )
    .await;
    assert_eq!(got, ["Entry filled", "Stop triggered", "Position closed"]);
}

/// Pre-trade research roles on one bar keep seq order even when their names sort the other way.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn receipt_export_keeps_pre_trade_research_in_seq_order(pool: PgPool) {
    let got = export_titles(
        &pool,
        &[
            (15, "research.technical_analyst", "Technical read".into()),
            (15, "research.challenger", "Challenge".into()),
        ],
    )
    .await;
    assert_eq!(got, ["Technical read", "Challenge"]);
}

/// Bar 23: the outcome reviewer (a research producer) writes after the trade it reviews, so its
/// "Receipt reconciled" follows the gateway's "Position closed" even though it is a research role.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn receipt_export_puts_post_trade_research_after_the_trade(pool: PgPool) {
    let t = seeded(&pool).await;
    let api = role_pool(&pool, "desk_api").await;
    let (tenant, run, mut w) = open_run(&pool, &t).await;
    for (producer, key) in [
        ("research.outcome_reviewer", "Receipt reconciled"),
        ("account.gateway", "Position closed"),
    ] {
        trace::append(&mut w, tenant, tape_event_by(&t, run, producer, key, 23))
            .await
            .unwrap();
    }
    w.commit().await.unwrap();
    let mut r = tx::scoped(&api, tenant).await.unwrap();
    let (_, body) = receipts::export(&mut r, run).await.unwrap().unwrap();
    let events: Vec<&str> = body["traces"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["event"].as_str().unwrap())
        .collect();
    assert_eq!(events, ["Position closed", "Receipt reconciled"]);
}

/// The producer that writes each expected-tape row: gateway rows have role -1, the exit triggers
/// ("Target 1 reached", "Stop triggered") are written by the supervisor, the rest are research.
fn tape_producer(role: i64, title: &str) -> &'static str {
    match (role, title) {
        (-1, _) => "account.gateway",
        (7, "Position under watch") => "research.position_monitor",
        (7, _) => "account.supervisor",
        (8, _) => "research.outcome_reviewer",
        _ => "research.analyst",
    }
}

fn expected_tape(fixture: &str) -> Vec<(u32, i64, String)> {
    let path = format!(
        "{}/../../fixtures/{fixture}/session.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let session: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    session["expected_tape"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e[0].as_u64().unwrap() as u32,
                e[1].as_i64().unwrap(),
                e[3].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

async fn export_titles(pool: &PgPool, rows: &[(u32, &str, String)]) -> Vec<String> {
    let t = seeded(pool).await;
    let api = role_pool(pool, "desk_api").await;
    let (tenant, run, mut w) = open_run(pool, &t).await;
    for (bar, producer, title) in rows {
        trace::append(
            &mut w,
            tenant,
            tape_event_by(&t, run, producer, title, *bar),
        )
        .await
        .unwrap();
    }
    w.commit().await.unwrap();
    let mut r = tx::scoped(&api, tenant).await.unwrap();
    let (_, body) = receipts::export(&mut r, run).await.unwrap().unwrap();
    body["traces"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["event"].as_str().unwrap().to_string())
        .collect()
}

async fn assert_fixture_tape(pool: &PgPool, fixture: &str) {
    let tape = expected_tape(fixture);
    // Worst case across the race: post-trade research lands first, pre-trade research last, and
    // each group is in its own causal (tape) order.
    let mut rows: Vec<(u32, &str, String)> = tape
        .iter()
        .map(|(b, r, t)| (*b, tape_producer(*r, t), t.clone()))
        .collect();
    rows.sort_by_key(|(_, p, _)| match *p {
        "research.position_monitor" | "research.outcome_reviewer" => 0,
        p if p.starts_with("research.") => 2,
        _ => 1,
    });
    let got = export_titles(pool, &rows).await;
    let want: Vec<String> = tape.iter().map(|(_, _, t)| t.clone()).collect();
    assert_eq!(got, want, "{fixture}");
}

/// Every fixture's expected tape, appended with research rows racing the account rows (each
/// group in its own order), exports in the tape's order.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn receipt_export_reproduces_earnings_session_tape(pool: PgPool) {
    assert_fixture_tape(&pool, "earnings-session").await;
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn receipt_export_reproduces_earnings_session_t2_tape(pool: PgPool) {
    assert_fixture_tape(&pool, "earnings-session-t2").await;
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn receipt_export_reproduces_wide_spread_session_tape(pool: PgPool) {
    assert_fixture_tape(&pool, "wide-spread-session").await;
}

/// A Market run stamps the trigger and its fill with the run's current bar: when they share a bar
/// the trigger (supervisor) reads before the fill (gateway), and the reviewer still comes last.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn receipt_export_puts_exit_trigger_before_its_fill_on_the_same_bar(pool: PgPool) {
    let rows = vec![
        (
            23,
            "research.outcome_reviewer",
            "Receipt reconciled".to_string(),
        ),
        (23, "account.supervisor", "account.supervisor".to_string()),
        (23, "account.gateway", "account.gateway".to_string()),
    ];
    let got = export_titles(&pool, &rows).await;
    assert_eq!(
        got,
        [
            "account.supervisor",
            "account.gateway",
            "Receipt reconciled"
        ]
    );
}
