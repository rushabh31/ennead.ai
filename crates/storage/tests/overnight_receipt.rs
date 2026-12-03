//! Overnight-paper design 11 (slice N-H): the receipt of a paper run that holds overnight carries
//! one optional `overnight` object (entry and exit dates, sessions held, exit rule, entry against
//! the official open); every intraday receipt has no such key. The export keeps day 1's tape after
//! the clock rolls to day 2. Reads run as `desk_worker` / `desk_api`, never the superuser.
//! Alpaca paper overnight holds and gtc stops were never exercised against the real service.
use chrono::{DateTime, Utc};
use domain::enums::{Environment, TapeKind};
use domain::events::{EventType, TapeDisplay};
use domain::ids::RunId;
use serde_json::{json, Value};
use sqlx::PgPool;
use storage::testkit::{role_pool, seeded, SeededTenant};
use storage::trace::{self, NewEvent};
use storage::{receipts, settlement, tx};

fn at(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

/// A paper Market run on AAPL; `overnight` sets `hold_overnight`. `sessions` run_session rows
/// (dated from 2026-12-01) are recorded.
async fn market_run(owner: &PgPool, t: &SeededTenant, overnight: bool, sessions: u32) -> RunId {
    let run = RunId::new_v4();
    let mut w = owner.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
           mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
           idempotency_key, request_hash, created_at, run_source, market_symbol,
           market_connection_id, hold_overnight)
         VALUES ($1,$2,'R-' || (3000 + (random() * 900)::int),$3,'paper',$4,1,'full_team',NULL,
                 'manual','Closed','[]',$5,'h',now(),'market','AAPL',$6,$7)",
    )
    .bind(t.ids.tenant.as_uuid())
    .bind(run.as_uuid())
    .bind(t.ids.paper_account.as_uuid())
    .bind(t.ids.mandate.as_uuid())
    .bind(run.to_string())
    .bind(t.ids.connections[1].as_uuid())
    .bind(overnight)
    .execute(&mut *w)
    .await
    .unwrap();
    // After a roll the clock is at bar 0 of the latest session.
    sqlx::query(
        "INSERT INTO desk.run_clock (tenant_id, run_id, clock_kind, session_start, bar, last_bar,
           pace_mode)
         VALUES ($1,$2,'wall','2026-12-03T14:30:00Z',0,389,'stream')",
    )
    .bind(t.ids.tenant.as_uuid())
    .bind(run.as_uuid())
    .execute(&mut *w)
    .await
    .unwrap();
    for n in 0..sessions {
        sqlx::query(
            "INSERT INTO desk.run_session (tenant_id, run_id, environment, session_no,
               session_date, session_start, last_bar)
             VALUES ($1,$2,'paper',$3,DATE '2026-12-01' + $3,
                     TIMESTAMPTZ '2026-12-01T14:30:00Z' + make_interval(days => $3),389)",
        )
        .bind(t.ids.tenant.as_uuid())
        .bind(run.as_uuid())
        .bind(n as i32)
        .execute(&mut *w)
        .await
        .unwrap();
    }
    w.commit().await.unwrap();
    run
}

/// One filled intent of `kind` with one execution at `venue_time`; returns the intent id.
#[allow(clippy::too_many_arguments)]
async fn fill(
    owner: &PgPool,
    run: RunId,
    key: &str,
    kind: &str,
    side: &str,
    qty: i64,
    price: &str,
    venue_time: &str,
) -> uuid::Uuid {
    let order_type = if kind == "protective" {
        "stop"
    } else {
        "market"
    };
    sqlx::query_scalar(
        "WITH i AS (
           INSERT INTO desk.order_intent (tenant_id, account_id, environment, intent_id,
             client_order_id, kind, side, order_type, run_id, mandate_id, decision_digest,
             strategy_digest, instrument_id, quantity, stop_usd, fee_cap_usd, expires_at,
             state, filled_qty, leaves_qty, gateway)
           SELECT r.tenant_id, r.account_id, r.environment, gen_random_uuid(), $2, $3, $4, $5,
                  r.run_id, r.mandate_id, 'sha256:x', 'sha256:x', 'AAPL', $6,
                  CASE WHEN $5 = 'stop' THEN $7::numeric END, 1, now() + interval '7 days',
                  'filled', $6, 0, 'alpaca_paper'
             FROM desk.workflow_run r WHERE r.run_id = $1
           RETURNING *),
         e AS (
           INSERT INTO desk.execution (tenant_id, account_id, environment, broker_execution_id,
             intent_id, side, instrument_id, quantity, price_usd, venue_time, source,
             payload_digest)
           SELECT tenant_id, account_id, environment, $2 || '-fill', intent_id, side, 'AAPL', $6,
                  $7::numeric, $8::timestamptz, 'alpaca_paper', 'sha256:x' FROM i)
         SELECT intent_id FROM i",
    )
    .bind(run.as_uuid())
    .bind(key)
    .bind(kind)
    .bind(side)
    .bind(order_type)
    .bind(qty)
    .bind(price)
    .bind(venue_time)
    .fetch_one(owner)
    .await
    .unwrap()
}

async fn daily_open(owner: &PgPool, t: &SeededTenant, date: &str, open: &str) {
    sqlx::query(
        "INSERT INTO desk.calibration_bar_daily (tenant_id, connection_id, symbol, feed,
           session_date, open, high, low, close, volume, received_at)
         VALUES ($1,$2,'AAPL','iex',$3::date,$4::numeric,$4::numeric + 1,$4::numeric - 1,
                 $4::numeric,1000,now())",
    )
    .bind(t.ids.tenant.as_uuid())
    .bind(t.ids.connections[1].as_uuid())
    .bind(date)
    .bind(open)
    .execute(owner)
    .await
    .unwrap();
}

fn event(t: &SeededTenant, run: RunId, key: &str, at: DateTime<Utc>) -> NewEvent {
    NewEvent {
        run_id: run,
        account_id: t.ids.paper_account,
        environment: Environment::Paper,
        decision_id: None,
        event_type: EventType::ExitTriggered,
        producer: "account.supervisor".into(),
        producer_key: key.into(),
        occurred_at: at,
        parent_event_ids: vec![],
        causation_id: None,
        strategy_version: None,
        evidence_refs: vec![],
        summary: "s".into(),
        payload: json!({}),
        display: None,
        tape: false,
    }
}

async fn exit_triggered(
    worker: &PgPool,
    t: &SeededTenant,
    run: RunId,
    rule: &str,
    intent: uuid::Uuid,
) {
    let mut w = tx::scoped(worker, t.ids.tenant).await.unwrap();
    let mut ev = event(
        t,
        run,
        &format!("exit.{rule}:{intent}"),
        at("2026-12-03T14:31:00Z"),
    );
    ev.payload = json!({ "rule": rule, "quantity": 5, "intent_id": intent });
    trace::append(&mut w, t.ids.tenant, ev).await.unwrap();
    w.commit().await.unwrap();
}

async fn fact(worker: &PgPool, t: &SeededTenant, run: RunId, closed: bool) -> Option<Value> {
    let mut w = tx::scoped(worker, t.ids.tenant).await.unwrap();
    settlement::overnight_fact(&mut w, run, closed)
        .await
        .unwrap()
}

/// Every key the contract allows, the required ones present, the rule in its enum.
fn conforms(fact: &Value) {
    let schema: Value =
        serde_json::from_str(include_str!("../../../contracts/schemas/receipt.v1.json")).unwrap();
    let s = &schema["properties"]["overnight"];
    let o = fact.as_object().unwrap();
    for k in o.keys() {
        assert!(
            s["properties"].get(k).is_some(),
            "{k} is not in the contract"
        );
    }
    for k in s["required"].as_array().unwrap() {
        assert!(o.contains_key(k.as_str().unwrap()), "{k} is required");
    }
    if let Some(rule) = o.get("exit_rule") {
        assert!(s["properties"]["exit_rule"]["enum"]
            .as_array()
            .unwrap()
            .contains(rule));
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_overnight_receipt_carries_dates_sessions_rule_and_open_gap(pool: PgPool) {
    let t = seeded(&pool).await;
    let worker = role_pool(&pool, "desk_worker").await;
    let run = market_run(&pool, &t, true, 3).await;
    // 09:35 New York on 2026-12-01; two fills average 39.35.
    fill(
        &pool,
        run,
        "on-entry-1",
        "entry",
        "buy",
        2,
        "39.30",
        "2026-12-01T14:35:00Z",
    )
    .await;
    fill(
        &pool,
        run,
        "on-entry-2",
        "entry",
        "buy",
        2,
        "39.40",
        "2026-12-01T14:36:00Z",
    )
    .await;
    daily_open(&pool, &t, "2026-12-01", "39.00").await;
    // The resting stop fills at the open two sessions later: 09:30 New York on 2026-12-03.
    fill(
        &pool,
        run,
        "on-stop",
        "protective",
        "sell",
        4,
        "37.10",
        "2026-12-03T14:30:00Z",
    )
    .await;

    let held = fact(&worker, &t, run, false).await.unwrap();
    conforms(&held);
    // (39.35 - 39.00) / 39.00 x 10000 = 89.7435... -> 89.74
    assert_eq!(
        held,
        json!({ "entry_date": "2026-12-01", "sessions_held": 2, "entry_vs_open_bp": "89.74" })
    );
    let closed = fact(&worker, &t, run, true).await.unwrap();
    conforms(&closed);
    assert_eq!(
        closed,
        json!({ "entry_date": "2026-12-01", "sessions_held": 2, "entry_vs_open_bp": "89.74",
                "exit_date": "2026-12-03", "exit_rule": "stop" })
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_exit_rule_comes_from_the_trigger_and_is_never_invented(pool: PgPool) {
    let t = seeded(&pool).await;
    let worker = role_pool(&pool, "desk_worker").await;
    // A New York evening fill date: 23:30 UTC on 12-01 is still 12-01 in New York.
    let run = market_run(&pool, &t, true, 2).await;
    fill(
        &pool,
        run,
        "ts-entry",
        "entry",
        "buy",
        5,
        "39.35",
        "2026-12-01T14:35:00Z",
    )
    .await;
    let exit = fill(
        &pool,
        run,
        "ts-exit",
        "exit",
        "sell",
        5,
        "40.00",
        "2026-12-02T14:31:00Z",
    )
    .await;
    exit_triggered(&worker, &t, run, "time_stop", exit).await;
    let f = fact(&worker, &t, run, true).await.unwrap();
    conforms(&f);
    // No daily bar stored: the open gap is omitted, never zero.
    assert_eq!(
        f,
        json!({ "entry_date": "2026-12-01", "sessions_held": 1, "exit_date": "2026-12-02",
                "exit_rule": "time_stop" })
    );

    let breached = market_run(&pool, &t, true, 1).await;
    fill(
        &pool,
        breached,
        "sb-entry",
        "entry",
        "buy",
        5,
        "39.35",
        "2026-12-01T14:35:00Z",
    )
    .await;
    let exit = fill(
        &pool,
        breached,
        "sb-exit",
        "exit",
        "sell",
        5,
        "38.00",
        "2026-12-01T20:00:00Z",
    )
    .await;
    exit_triggered(&worker, &t, breached, "stop_breached", exit).await;
    assert_eq!(
        fact(&worker, &t, breached, true).await.unwrap()["exit_rule"],
        "stop"
    );

    // A person's flatten has no contract value: the rule is omitted.
    let flat = market_run(&pool, &t, true, 1).await;
    fill(
        &pool,
        flat,
        "fl-entry",
        "entry",
        "buy",
        5,
        "39.35",
        "2026-12-01T14:35:00Z",
    )
    .await;
    fill(
        &pool,
        flat,
        "fl-exit",
        "flatten",
        "sell",
        5,
        "39.00",
        "2026-12-01T23:30:00Z",
    )
    .await;
    let f = fact(&worker, &t, flat, true).await.unwrap();
    conforms(&f);
    assert_eq!(f["exit_date"], "2026-12-01");
    assert!(f.get("exit_rule").is_none());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn intraday_runs_and_runs_without_an_entry_have_no_overnight_fact(pool: PgPool) {
    let t = seeded(&pool).await;
    let worker = role_pool(&pool, "desk_worker").await;
    let intraday = market_run(&pool, &t, false, 1).await;
    fill(
        &pool,
        intraday,
        "in-entry",
        "entry",
        "buy",
        5,
        "39.35",
        "2026-12-01T14:35:00Z",
    )
    .await;
    fill(
        &pool,
        intraday,
        "in-exit",
        "exit",
        "sell",
        5,
        "39.40",
        "2026-12-01T20:58:00Z",
    )
    .await;
    assert_eq!(fact(&worker, &t, intraday, true).await, None);
    let unfilled = market_run(&pool, &t, true, 0).await;
    assert_eq!(fact(&worker, &t, unfilled, false).await, None);

    // A declined run of either kind settles without an `overnight` key.
    for run in [intraday, unfilled] {
        sqlx::query(
            "UPDATE desk.workflow_run SET status = 'Declined', reason = 'test' WHERE run_id = $1",
        )
        .bind(run.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
        let mut w = tx::scoped(&worker, t.ids.tenant).await.unwrap();
        settlement::settle_receipt(&mut w, t.ids.tenant, run)
            .await
            .unwrap();
        w.commit().await.unwrap();
        let mut r = tx::scoped_read(&worker, t.ids.tenant).await.unwrap();
        let body = receipts::latest(&mut r, run)
            .await
            .unwrap()
            .expect("a receipt");
        assert!(body.get("overnight").is_none(), "{body}");
    }
}

/// After the roll the clock is at bar 0 of day 2: day 1's later rows stay in the export, day 1
/// sorts first, and each minute carries its New York date. An intraday export is unchanged.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_export_keeps_both_days_in_order_with_dates(pool: PgPool) {
    let t = seeded(&pool).await;
    let worker = role_pool(&pool, "desk_worker").await;
    let api = role_pool(&pool, "desk_api").await;
    let tape = |run: RunId, key: &str, bar: u32, at: DateTime<Utc>| {
        let mut ev = event(&t, run, key, at);
        ev.event_type = EventType::SnapshotPinned;
        ev.producer = "test".into();
        ev.display = Some(TapeDisplay {
            bar,
            role: 0,
            kind: TapeKind::Observe,
            title: key.into(),
            detail: "d".into(),
            qty: 0,
            price: "0".parse().unwrap(),
        });
        ev.tape = true;
        ev
    };
    for (overnight, expect) in [
        (
            true,
            vec!["2026-12-01 09:35", "2026-12-01 15:58", "2026-12-02 09:32"],
        ),
        (false, vec![]),
    ] {
        let run = market_run(&pool, &t, overnight, if overnight { 2 } else { 1 }).await;
        let mut w = tx::scoped(&worker, t.ids.tenant).await.unwrap();
        for ev in [
            tape(run, "day2", 2, at("2026-12-02T14:32:00Z")),
            tape(run, "day1-late", 388, at("2026-12-01T20:58:00Z")),
            tape(run, "day1", 5, at("2026-12-01T14:35:00Z")),
        ] {
            trace::append(&mut w, t.ids.tenant, ev).await.unwrap();
        }
        w.commit().await.unwrap();
        sqlx::query(
            "INSERT INTO desk.receipt_revision (tenant_id, run_id, revision, status, body,
               journal_watermark, usage_watermark)
             VALUES ($1,$2,1,'final','{}','j','u')",
        )
        .bind(t.ids.tenant.as_uuid())
        .bind(run.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
        let mut r = tx::scoped_read(&api, t.ids.tenant).await.unwrap();
        let (_, body) = receipts::export(&mut r, run).await.unwrap().unwrap();
        let minutes: Vec<&str> = body["traces"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["minute_et"].as_str().unwrap())
            .collect();
        // Intraday: the clock at bar 0 bounds the tape as before (no row past it).
        assert_eq!(minutes, expect, "overnight = {overnight}");
    }
}
