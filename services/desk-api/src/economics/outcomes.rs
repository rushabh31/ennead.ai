//! G1: `getOutcomes` (Rust design §17, report only). Golden values from
//! contracts/test-vectors/rust-design.json#win_rate.
use crate::testkit::TestApp;
use axum::http::StatusCode;
use rust_decimal::Decimal;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::str::FromStr;
use storage::summary::outcome_stats;
use uuid::Uuid;

fn vector() -> Value {
    let v: Value = serde_json::from_str(include_str!(
        "../../../../contracts/test-vectors/rust-design.json"
    ))
    .unwrap();
    v["win_rate"].clone()
}

fn dec(v: &Value) -> Decimal {
    Decimal::from_str(v.as_str().expect("decimal string")).unwrap()
}

#[test]
fn economics_outcomes_match_the_win_rate_vector() {
    let v = vector();
    let c = &v[0];
    let (wins, closed) = (c["wins"].as_u64().unwrap(), c["closed"].as_u64().unwrap());
    let nets: Vec<Decimal> = (0..closed)
        .map(|i| {
            if i < wins {
                Decimal::ONE
            } else {
                -Decimal::ONE
            }
        })
        .collect();
    let s = outcome_stats(None, &nets, closed as u32, closed as u32, 0, Decimal::ZERO);
    assert_eq!((s.wins, s.closed_positions), (wins as i64, closed as i64));
    assert_eq!(
        dec(&json!(s.win_rate.clone().unwrap())),
        dec(&c["expect"]["rate"])
    );
    assert_eq!(
        s.win_rate_lower_bound.as_deref(),
        c["expect"]["wilson_lower_bound_6dp"].as_str()
    );
    assert_eq!(s.above_half, c["expect"]["above_half"].as_bool());
    assert_eq!(s.fill_rate.as_deref(), Some("1.000000"));
    assert_eq!(s.abstention_rate.as_deref(), Some("0.000000"));

    // Nine small wins and one large loss: a 90% win rate that loses money.
    let c = &v[1];
    let mut nets = vec![Decimal::ONE; 9];
    nets.push(Decimal::new(-1500, 2));
    let s = outcome_stats(None, &nets, 10, 10, 0, Decimal::ZERO);
    assert_eq!(s.closed_positions, c["closed"].as_i64().unwrap());
    assert_eq!(s.wins, c["wins"].as_i64().unwrap());
    assert_eq!(
        dec(&json!(s.win_rate.clone().unwrap())),
        dec(&c["expect"]["rate"])
    );
    assert_eq!(s.net, dec(&c["expect"]["net"]));
    assert_eq!(serde_json::to_value(&s).unwrap()["net"], c["expect"]["net"]);

    // No closed trade and no opportunity: nulls, never a division by zero.
    let s = serde_json::to_value(outcome_stats(None, &[], 0, 0, 0, Decimal::ZERO)).unwrap();
    for key in [
        "win_rate",
        "win_rate_lower_bound",
        "above_half",
        "fill_rate",
        "abstention_rate",
        "net_per_opportunity",
    ] {
        assert_eq!(s[key], Value::Null, "{key}");
    }
    assert_eq!(s["net"], "0.00");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn economics_outcomes_report_nulls_without_closed_trades(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let ids = &app.seeded.ids;
    let (status, body) = app
        .get(&format!("/v1/accounts/{}/outcomes", ids.paper_account))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["environment"], "paper");
    assert_eq!(body["z_one_sided"], "1.64485363");
    let mandate = body["by_mandate"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["mandate_id"] == json!(ids.mandate.to_string()))
        .expect("the seeded mandate is listed")
        .clone();
    for stats in [&body["total"], &mandate] {
        assert_eq!(stats["closed_positions"], 0);
        assert_eq!(stats["eligible"], 0);
        assert_eq!(stats["net"], "0.00");
        assert_eq!(stats["win_rate"], Value::Null);
        assert_eq!(stats["win_rate_lower_bound"], Value::Null);
        assert_eq!(stats["fill_rate"], Value::Null);
        assert_eq!(stats["abstention_rate"], Value::Null);
    }
    let (status, live) = app
        .get(&format!("/v1/accounts/{}/outcomes", ids.live_account))
        .await;
    assert_eq!(status, StatusCode::OK, "{live}");
    assert_eq!(live["environment"], "live");
    assert_eq!(live["total"]["closed_positions"], 0);
}

/// A paper run of the seeded mandate; with `episode` a position episode in that state and,
/// with a nonzero `pnl`, a balanced realized P&L journal.
async fn run(app: &TestApp, n: u32, status: &str, episode: Option<&str>, pnl: i64) {
    let ids = &app.seeded.ids;
    let (t, a, m) = (ids.tenant, ids.paper_account, ids.mandate);
    let run = Uuid::from_u128(0x1000 + n as u128);
    let mut sql = format!(
        "BEGIN;
         INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
           mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
           idempotency_key, request_hash, created_at)
         VALUES ('{t}','{run}','R-{d}','{a}','paper','{m}',1,'full_team','earnings-session',
           'manual','{status}','[]','g1-{n}','h','2026-11-20T15:10:00Z');",
        d = 9000 + n
    );
    if let Some(state) = episode {
        sql += &format!(
            "INSERT INTO desk.position_episode (tenant_id, episode_id, account_id, environment,
               mandate_id, run_id, instrument_id, strategy_version_id, exit_policy, held_qty,
               desired_protective_qty, confirmed_protective_qty, state, opened_at, closed_at)
             VALUES ('{t}','{}','{a}','paper','{m}','{run}','KITE','event-continuation@3','{{}}',
               0,0,0,'{state}',now(),now());",
            Uuid::from_u128(0x2000 + n as u128)
        );
    }
    if pnl != 0 {
        let j = Uuid::from_u128(0x3000 + n as u128);
        sql += &format!(
            "INSERT INTO desk.journal_transaction (tenant_id, journal_id, account_id, environment,
               source_key, kind, mandate_id, run_id, occurred_at)
             VALUES ('{t}','{j}','{a}','paper','exec:g1-{n}','exit_fill','{m}','{run}',
               '2026-11-20T15:30:00Z');
             INSERT INTO desk.posting (tenant_id, journal_id, line, ledger_account, currency,
               amount, mandate_id)
             VALUES ('{t}','{j}',1,'{pnl_acct}','USD',{neg},'{m}'),
                    ('{t}','{j}',2,'{cash}','USD',{pnl},'{m}');",
            pnl_acct = ledger::REALIZED_PNL,
            cash = ledger::CASH_TRADE_DATE,
            neg = -pnl,
        );
    }
    sql += "COMMIT;";
    sqlx::raw_sql(&sql).execute(&app.pool).await.unwrap();
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn economics_outcomes_count_breakevens_and_abstentions(pool: PgPool) {
    let app = TestApp::new(pool).await;
    run(&app, 1, "Closed", Some("closed"), 10).await; // win
    run(&app, 2, "Closed", Some("closed"), 0).await; // breakeven: in the denominator, not a win
    run(&app, 3, "Closed", Some("closed"), -4).await; // loss
    run(&app, 4, "Abstained", None, 0).await;
    run(&app, 5, "Closed", None, 0).await; // entry never filled
    let (status, body) = app
        .get(&format!(
            "/v1/accounts/{}/outcomes",
            app.seeded.ids.paper_account
        ))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let t = &body["total"];
    assert_eq!(
        (&t["closed_positions"], &t["wins"], &t["net"]),
        (&json!(3), &json!(1), &json!("6.00"))
    );
    assert_eq!(t["win_rate"], "0.333333");
    assert!(t["win_rate_lower_bound"].is_string(), "{t}");
    assert_eq!(t["above_half"], false);
    assert_eq!(
        (&t["eligible"], &t["filled"], &t["abstained"]),
        (&json!(5), &json!(3), &json!(1))
    );
    assert_eq!(t["fill_rate"], "0.600000");
    assert_eq!(t["abstention_rate"], "0.200000");
    assert_eq!(t["net_per_opportunity"], "1.20");
    let m = &body["by_mandate"][0];
    assert_eq!(m["mandate_id"], json!(app.seeded.ids.mandate.to_string()));
    assert_eq!(m["closed_positions"], 3);
    // The live book does not see the paper runs.
    let (_, live) = app
        .get(&format!(
            "/v1/accounts/{}/outcomes",
            app.seeded.ids.live_account
        ))
        .await;
    assert_eq!(live["total"]["eligible"], 0);
}

/// A balanced model charge booked to run `n`.
async fn model_charge(app: &TestApp, n: u32, amount: &str) {
    let ids = &app.seeded.ids;
    let (t, a, m) = (ids.tenant, ids.paper_account, ids.mandate);
    let (run, j) = (
        Uuid::from_u128(0x1000 + n as u128),
        Uuid::from_u128(0x4000 + n as u128),
    );
    sqlx::raw_sql(&format!(
        "BEGIN;
         INSERT INTO desk.journal_transaction (tenant_id, journal_id, account_id, environment,
           source_key, kind, mandate_id, run_id, occurred_at)
         VALUES ('{t}','{j}','{a}','paper','model:g1-{n}','model_charge','{m}','{run}',
           '2026-11-20T15:20:00Z');
         INSERT INTO desk.posting (tenant_id, journal_id, line, ledger_account, currency,
           amount, mandate_id)
         VALUES ('{t}','{j}',1,'{llm}','USD',{amount},'{m}'),
                ('{t}','{j}',2,'{payable}','USD',-{amount},'{m}');
         COMMIT;",
        llm = ledger::LLM_EXPENSE,
        payable = ledger::PAYABLE_PROVIDER,
    ))
    .execute(&app.pool)
    .await
    .unwrap();
}

/// Net per opportunity counts every eligible run's net, so model spend on an abstention lowers it.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn economics_outcomes_net_per_opportunity_counts_abstained_model_spend(pool: PgPool) {
    let app = TestApp::new(pool).await;
    run(&app, 1, "Closed", Some("closed"), 10).await;
    run(&app, 2, "Abstained", None, 0).await;
    model_charge(&app, 2, "3.00").await;
    let (status, body) = app
        .get(&format!(
            "/v1/accounts/{}/outcomes",
            app.seeded.ids.paper_account
        ))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let t = &body["total"];
    assert_eq!((&t["net"], &t["eligible"]), (&json!("10.00"), &json!(2)));
    // (10.00 - 3.00) / 2, not the closed-position net 10.00 / 2.
    assert_eq!(t["net_per_opportunity"], "3.50");
    assert_eq!(body["by_mandate"][0]["net_per_opportunity"], "3.50");
}
