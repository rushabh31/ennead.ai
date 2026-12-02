//! Live-readiness P7a: the whole live journey in process, against the Alpaca LIVE stub, with the
//! operator flag ON for the API and the worker of this binary (passed as a value, never through
//! `DESK_LIVE_TRADING`). The five live-access steps and GO LIVE run over HTTP against the real
//! router (as `desk_api`); the stub is read through the testkit stub variables, which are
//! process-global, so GO LIVE over HTTP takes a lock (`harness::ENV`).
//!
//! The Market calibration is TEST-ONLY and covers `range-breakout@3`. `event-continuation@6`, the
//! version that carries Target 2, abstains on Market runs (`feature_unavailable:event_surprise`),
//! so its entry signal cannot fire here: the lifecycle runs on `range-breakout@3` and Target 2 is
//! given to the pinned episode policy exactly as `crates/storage/tests/final_target.rs` does.
//!
//! Alpaca live has never been exercised against the real service; nothing here contacts it. All
//! hosts are loopback stubs, the stub's request log is the only venue traffic there is, and the
//! PAPER stub (a second loopback host) must see no order write.
#[path = "../src/live_harness.rs"]
mod harness;

use harness::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::time::Duration;

const ENTRY_ACKED: &str = "SELECT count(*) FROM desk.order_intent
   WHERE kind = 'entry' AND environment = 'live' AND gateway = 'alpaca_live'
     AND state = 'acknowledged'";

const CLOSED: &str =
    "SELECT count(*) FROM desk.position_episode WHERE environment = 'live' AND state <> 'closed'";

fn two_dp(v: &Value) -> bool {
    let Some(text) = v.as_str() else { return false };
    let digits = text.strip_prefix('-').unwrap_or(text);
    match digits.split_once('.') {
        Some((whole, cents)) => {
            !whole.is_empty()
                && whole.bytes().all(|b| b.is_ascii_digit())
                && cents.len() == 2
                && cents.bytes().all(|b| b.is_ascii_digit())
        }
        None => false,
    }
}

/// Every string in `v` that sits under a key that names money must be exactly 2 dp.
fn assert_money_2dp(v: &Value, path: &str) {
    match v {
        Value::Object(map) => {
            for (k, child) in map {
                let money = matches!(
                    k.as_str(),
                    "net_contribution"
                        | "broker_cash_after_fills"
                        | "broker_cash_change"
                        | "broker_fees"
                        | "entry_basis"
                        | "entry_reservation"
                        | "exit_proceeds"
                        | "cash_reservation"
                        | "planned_loss"
                        | "stress_loss"
                        | "fee_reserve"
                        | "expected_model_cost"
                );
                if money && child.is_string() {
                    assert!(two_dp(child), "{path}.{k} is not 2 dp: {child}");
                }
                assert_money_2dp(child, &format!("{path}.{k}"));
            }
        }
        Value::Array(items) => items
            .iter()
            .enumerate()
            .for_each(|(i, c)| assert_money_2dp(c, &format!("{path}[{i}]"))),
        _ => {}
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_trade_full_lifecycle_via_api(owner: PgPool) {
    let mut d = Live::new(owner, true).await;
    let (status, health) = d.http("GET", "/v1/health", Value::Null).await;
    assert_eq!(status, 200, "{health}");

    // Steps 1 to 5 over HTTP; GO LIVE reads the stub's account, configuration and positions.
    assert_eq!(
        d.w.count("SELECT count(*) FROM desk.live_baseline").await,
        0,
        "no baseline before GO LIVE"
    );
    d.go_live().await;
    let (_, view) = d.http("GET", "/v1/live-access", Value::Null).await;
    assert_eq!(view["unlocked"], true, "{view}");
    assert_eq!(view["live_ready"], true, "{view}");
    assert!(
        view["baseline"].is_object(),
        "the view carries the baseline: {view}"
    );
    assert_eq!(
        d.w.count("SELECT count(*) FROM desk.live_baseline").await,
        1,
        "GO LIVE wrote exactly one baseline"
    );
    let reqs = requests(&d.venue);
    for read in [
        "GET /v2/account",
        "GET /v2/account/configurations",
        "GET /v2/positions",
    ] {
        assert!(
            reqs.iter().any(|r| r == read),
            "GO LIVE never read {read}: {reqs:?}"
        );
    }
    assert!(writes(&d.venue).is_empty(), "GO LIVE wrote to the venue");

    // A person approves the Market strategy version; the live mandate is active.
    d.start_market().await;
    d.approve_strategy_http("range-breakout@3").await;

    // The workers: Alpaca live, and Alpaca paper (which must write nothing to its own stub).
    let live_worker = d.spawn_live_worker("lifecycle-live", true);
    d.route_paper_to_alpaca().await;
    let paper_worker = d.spawn_paper_worker("lifecycle-paper");

    // A Market run over HTTP; the approval needs the real-money acknowledgement (422 without).
    let (run_id, decision) = d.review_ready_run().await;
    let (status, refused) = d.approve_http(&decision, false).await;
    assert_eq!(status, 422, "{refused}");
    assert_eq!(d.w.count("SELECT count(*) FROM desk.order_intent").await, 0);
    let (status, approved) = d.approve_http(&decision, true).await;
    assert_eq!(status, 200, "{approved}");
    assert_eq!(approved["disposition"], "approved", "{approved}");

    // The entry reaches the LIVE stub, sized within the live limits.
    d.eventually("live entry acknowledged", ENTRY_ACKED, 1)
        .await;
    let entry_post = entry_posts(&d.venue)
        .into_iter()
        .next()
        .expect("an entry POST");
    assert_eq!(entry_post["qty"], json!("5"), "{entry_post}");
    assert_eq!(entry_post["symbol"], json!("AAPL"));
    d.stream_up().await;

    // Partial fill, then full: no stop while the entry works (the venue calls it a wash trade),
    // then one stop for all 5 shares.
    let entry = client_of(&d.w, "entry", 5).await;
    fill(&d.venue, &entry, 2, "189.37");
    d.eventually("first fill", "SELECT count(*) FROM desk.execution", 1)
        .await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(
        posts(&d.venue).iter().all(|p| p["type"] != "stop"),
        "no stop while the entry works: {:?}",
        posts(&d.venue)
    );
    fill(&d.venue, &entry, 3, "189.37");
    d.eventually("second fill", "SELECT count(*) FROM desk.execution", 2)
        .await;
    d.eventually(
        "5 shares protected",
        "SELECT count(*) FROM desk.position_episode
          WHERE environment = 'live' AND held_qty = 5 AND confirmed_protective_qty = 5",
        1,
    )
    .await;
    assert_eq!(
        d.working_stops(),
        vec![("5".to_string(), "187.36".to_string())]
    );

    // Target 2 (event-continuation@6's final target) on the pinned episode policy.
    sqlx::query(
        "UPDATE desk.position_episode SET exit_policy = jsonb_set(exit_policy, '{final_target}',
                jsonb_build_object('trigger_close_gte', '193.35'))
          WHERE environment = 'live'",
    )
    .execute(&d.w.owner)
    .await
    .unwrap();

    // Target 1: the scale-out of 3 on a real bar close, filled at a price with a third decimal.
    let t1 = d.close_bar(dec!(192.10)).await;
    d.eventually(
        "scale-out sent",
        "SELECT count(*) FROM desk.order_intent
          WHERE kind = 'exit' AND environment = 'live' AND quantity = 3 AND state = 'acknowledged'",
        1,
    )
    .await;
    let scale = client_of(&d.w, "exit", 3).await;
    fill(&d.venue, &scale, 3, "192.105");
    d.eventually("scale-out fill", "SELECT count(*) FROM desk.execution", 3)
        .await;

    // Target 2 on the next bar close: the rest is sold at market; the stop goes once.
    d.next_minute(t1).await;
    d.close_bar(dec!(193.40)).await;
    d.eventually(
        "Target 2 sent",
        "SELECT count(*) FROM desk.order_intent
          WHERE kind = 'exit' AND environment = 'live' AND quantity = 2 AND state = 'acknowledged'",
        1,
    )
    .await;
    let rest = client_of(&d.w, "exit", 2).await;
    fill(&d.venue, &rest, 2, "193.40");
    d.eventually("Target 2 fill", "SELECT count(*) FROM desk.execution", 4)
        .await;
    d.eventually("the position is flat", CLOSED, 0).await;
    d.eventually(
        "run closed",
        &format!(
            "SELECT count(*) FROM desk.workflow_run WHERE run_id = '{run_id}' AND status = 'Closed'"
        ),
        1,
    )
    .await;
    nothing_open(&d.venue, "lifecycle").await;
    d.assert_no_rejections().await;

    // Books: 4 fills, one journal transaction per fill, every journal balanced per currency.
    d.assert_books(4).await;
    assert_eq!(
        d.w.count(
            "SELECT count(*) FROM desk.journal_transaction
              WHERE kind IN ('entry_fill','exit_fill')"
        )
        .await,
        4,
        "one journal transaction per fill"
    );
    // Target 2 fired once, from the final-target rule.
    assert_eq!(
        d.w.count(
            "SELECT count(*) FROM desk.trace_event
              WHERE event_type = 'exit.triggered' AND payload->>'rule' = 'final_target'"
        )
        .await,
        1
    );
    // The stop was taken down once for the shares (never cancelled twice), and never rejected.
    let stop_ids: Vec<String> = d
        .venue
        .venue
        .lock()
        .unwrap()
        .orders
        .iter()
        .filter(|o| o["type"] == "stop")
        .map(|o| o["id"].as_str().unwrap_or_default().to_owned())
        .collect();
    let deletes = |id: &str| {
        requests(&d.venue)
            .iter()
            .filter(|r| r.starts_with(&format!("DELETE /v2/orders/{id}")))
            .count()
    };
    assert!(!stop_ids.is_empty(), "the stop was placed");
    assert!(
        stop_ids.iter().all(|id| deletes(id) <= 1)
            && stop_ids.iter().map(|id| deletes(id)).sum::<usize>() <= stop_ids.len(),
        "a stop was cancelled twice: {:?}",
        requests(&d.venue)
    );

    // The final receipt: 2 dp, half-even. Fills: 5 @ 189.37 in; 3 @ 192.105 and 2 @ 193.40 out.
    // Net before costs 576.315 + 386.80 - 946.85 = 16.265 -> 16.26 half-even (16.27 half-up).
    let (status, receipt) = d
        .http(
            "GET",
            &format!("/v1/runs/{run_id}/receipt?environment=live"),
            Value::Null,
        )
        .await;
    assert_eq!(status, 200, "{receipt}");
    assert_money_2dp(&receipt, "receipt");
    let body = receipt
        .get("receipt")
        .cloned()
        .unwrap_or_else(|| receipt.clone());
    assert_eq!(body["status"], "final", "{receipt}");
    let net = receipt_net(&body);
    assert_eq!(net, Some(dec!(16.26)), "{receipt}");

    // Nothing reached the paper stub; every live request came from the loopback stub itself.
    d.assert_paper_untouched();
    live_worker.stop().await.unwrap();
    paper_worker.stop().await.unwrap();
    d.finish().await;
}

/// The final receipt's net result, wherever the DTO keeps it.
fn receipt_net(body: &Value) -> Option<Decimal> {
    ["net_contribution", "net_pnl", "net_result"]
        .iter()
        .find_map(|k| {
            body.get(*k)
                .or_else(|| body["totals"].get(*k))
                .or_else(|| body["result"].get(*k))
                .and_then(Value::as_str)
                .and_then(|s| s.parse().ok())
        })
}

/// A part-filled live entry: after the stale-protection window the rest of the entry is
/// cancelled and the stop rests for exactly the filled quantity.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_partial_fill_resizes_stop_to_filled_qty(owner: PgPool) {
    let mut d = Live::new(owner, true).await;
    d.go_live().await;
    d.start_market().await;
    d.approve_strategy_http("range-breakout@3").await;
    let worker = d.spawn_live_worker("partial-live", true);
    d.approved_entry().await;
    d.eventually("entry acknowledged", ENTRY_ACKED, 1).await;
    d.stream_up().await;
    let entry = client_of(&d.w, "entry", 5).await;
    fill(&d.venue, &entry, 2, "189.37");
    d.eventually("first fill", "SELECT count(*) FROM desk.execution", 1)
        .await;
    // No stop while the entry works; after the 30 s rule the rest is cancelled and 2 shares are
    // protected by a stop for exactly 2.
    d.eventually_within(
        "2 shares protected",
        "SELECT count(*) FROM desk.position_episode
          WHERE environment = 'live' AND held_qty = 2 AND confirmed_protective_qty = 2",
        1,
        70,
    )
    .await;
    assert_eq!(
        d.working_stops(),
        vec![("2".to_string(), "187.36".to_string())]
    );
    let buys: Vec<Value> = d
        .venue
        .venue
        .lock()
        .unwrap()
        .orders
        .iter()
        .filter(|o| o["side"] == "buy")
        .cloned()
        .collect();
    assert_eq!(buys.len(), 1);
    assert!(
        !brokers::testkit::alpaca::OPEN.contains(&buys[0]["status"].as_str().unwrap_or("")),
        "the rest of the entry no longer works: {buys:?}"
    );
    d.assert_no_rejections().await;
    d.assert_paper_untouched();
    worker.stop().await.unwrap();
    d.finish().await;
}

/// A flatten of the 5 shares at `price` through a live worker; returns the final receipt.
async fn flatten_receipt(owner: PgPool, price: &str) -> (Value, Live) {
    let mut d = Live::new(owner, true).await;
    d.go_live().await;
    d.start_market().await;
    d.approve_strategy_http("range-breakout@3").await;
    let worker = d.spawn_live_worker("receipt-live", true);
    let (run_id, _) = d.approved_entry().await;
    d.eventually("entry acknowledged", ENTRY_ACKED, 1).await;
    d.stream_up().await;
    let entry = client_of(&d.w, "entry", 5).await;
    fill(&d.venue, &entry, 5, "189.37");
    d.eventually(
        "5 shares protected",
        "SELECT count(*) FROM desk.position_episode
          WHERE environment = 'live' AND held_qty = 5 AND confirmed_protective_qty = 5",
        1,
    )
    .await;
    let (client, qty) = d.flatten("receipt-flatten").await;
    d.exit_reaches_venue("the flatten sell reached the venue", 20)
        .await;
    fill(&d.venue, &client, qty, price);
    d.eventually("the position is flat", CLOSED, 0).await;
    d.eventually(
        "run closed",
        &format!(
            "SELECT count(*) FROM desk.workflow_run WHERE run_id = '{run_id}' AND status = 'Closed'"
        ),
        1,
    )
    .await;
    let mut receipt = Value::Null;
    for _ in 0..200 {
        let (status, r) = d
            .http(
                "GET",
                &format!("/v1/runs/{run_id}/receipt?environment=live"),
                Value::Null,
            )
            .await;
        if status == 200 && r.to_string().contains("final") {
            receipt = r;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(!receipt.is_null(), "no final receipt");
    eprintln!("RECEIPT {receipt}");
    assert_money_2dp(&receipt, "receipt");
    d.assert_books(2).await;
    worker.stop().await.unwrap();
    (receipt, d)
}

/// A final live receipt rounds money to 2 dp half-even, not by truncation and not half-up. 5 x
/// 190.003 = 950.015, less 946.85 is 3.165: half-even 3.16 (half-up would say 3.17).
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_receipt_money_is_2dp_half_even(owner: PgPool) {
    let (receipt, d) = flatten_receipt(owner, "190.003").await;
    let body = receipt
        .get("receipt")
        .cloned()
        .unwrap_or_else(|| receipt.clone());
    assert_eq!(receipt_net(&body), Some(dec!(3.16)), "{receipt}");
    d.finish().await;
}

/// ... and the other way: 5 x 190.005 = 950.025, less 946.85 is 3.175: half-even 3.18 (truncation
/// would say 3.17).
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_receipt_money_rounds_up_to_even(owner: PgPool) {
    let (receipt, d) = flatten_receipt(owner, "190.005").await;
    let body = receipt
        .get("receipt")
        .cloned()
        .unwrap_or_else(|| receipt.clone());
    assert_eq!(receipt_net(&body), Some(dec!(3.18)), "{receipt}");
    d.finish().await;
}

/// Revoke and expiry over HTTP: each locks entries at once, neither sells anything, and a new GO
/// LIVE (after the five steps are done again) lifts a revoke.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_revoke_then_expiry_over_http(owner: PgPool) {
    let mut d = Live::new(owner, true).await;
    d.go_live().await;
    d.start_market().await;
    d.approve_strategy_http("range-breakout@3").await;

    // Revoke: locked at once, entries refused, nothing sent.
    let (status, view) = d
        .http(
            "POST",
            "/v1/live-access/revoke",
            json!({"reason": "e2e: revoke"}),
        )
        .await;
    assert_eq!(status, 200, "{view}");
    assert_eq!(view["unlocked"], false, "{view}");
    assert_eq!(view["live_ready"], false, "{view}");
    assert!(view["revoked_at"].is_string(), "{view}");
    let (status, run) = d.start_run_http().await;
    assert_eq!(status, 202, "{run}");
    assert_eq!(run["status"], "Abstained", "{run}");
    assert_eq!(run["terminal_reason_code"], "LIVE_DISABLED", "{run}");
    assert!(writes(&d.venue).is_empty());

    // A new GO LIVE lifts the revoke; a run is review-ready again.
    d.go_live().await;
    let (_run, _decision) = d.review_ready_run().await;

    // Expiry: the authority runs out, the next read downgrades the account, entries are refused.
    sqlx::query(
        "UPDATE desk.live_access SET authority_expires_at = now() - interval '1 minute'
          WHERE unlocked_at IS NOT NULL",
    )
    .execute(&d.w.owner)
    .await
    .unwrap();
    let (_, view) = d.http("GET", "/v1/live-access", Value::Null).await;
    assert_eq!(view["unlocked"], false, "{view}");
    assert_eq!(view["live_ready"], false, "{view}");
    let (_, run) = d.start_run_http().await;
    assert_eq!(run["status"], "Abstained", "{run}");
    assert_eq!(run["terminal_reason_code"], "LIVE_DISABLED", "{run}");
    assert_eq!(
        d.w.count("SELECT count(*) FROM desk.live_access_event WHERE step = 'expire'")
            .await,
        1
    );
    assert!(writes(&d.venue).is_empty());
    d.finish().await;
}

/// A restart with the operator flag off after a live trade: the position's exit still routes (the
/// user's flatten), an entry never does (the API refuses the approval, the worker would not send
/// it), and the books balance.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_restart_with_the_flag_off_routes_an_exit_and_refuses_an_entry(owner: PgPool) {
    let mut d = Live::new(owner, true).await;
    d.go_live().await;
    d.start_market().await;
    d.approve_strategy_http("range-breakout@3").await;
    let on = d.spawn_live_worker("restart-on", true);
    let (_run, _decision) = d.approved_entry().await;
    d.eventually("entry acknowledged", ENTRY_ACKED, 1).await;
    d.stream_up().await;
    let entry = client_of(&d.w, "entry", 5).await;
    fill(&d.venue, &entry, 5, "189.37");
    d.eventually(
        "5 shares protected",
        "SELECT count(*) FROM desk.position_episode
          WHERE environment = 'live' AND held_qty = 5 AND confirmed_protective_qty = 5",
        1,
    )
    .await;
    on.stop().await.unwrap();

    // The operator turns the flag off and restarts both: a new GO LIVE and any approval are 403.
    let off_api = d.router_for(false);
    let (status, body) = d.unlock_http_on(&off_api).await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["code"], "LIVE_DISABLED", "{body}");
    let off = d.spawn_live_worker("restart-off", false);
    // The flatten (an exit) routes through the flag-off worker once it holds the lease.
    let (client, qty) = d.flatten("restart-flatten").await;
    d.exit_reaches_venue("the flatten sell reached the venue with the flag off", 90)
        .await;
    fill(&d.venue, &client, qty, "190.00");
    d.eventually_within("the position is flat", CLOSED, 0, 90)
        .await;
    // An entry never routes: a new run can start on the flag-on API, but its approval is refused
    // by the flag-off API, and the flag-off worker sends no entry.
    let before = entry_posts(&d.venue).len();
    let (_, decision) = d.review_ready_run().await;
    let (_, view) = d
        .http_on(
            &off_api,
            "GET",
            &format!("/v1/decisions/{decision}"),
            Value::Null,
        )
        .await;
    let (status, refused) = d
        .http_on(
            &off_api,
            "POST",
            &format!("/v1/decisions/{decision}/approve"),
            json!({"proposal_digest": view["proposal_digest"],
                   "account_id": view["proposal"]["account_id"], "environment": "live",
                   "expires_at": view["expires_at"], "live_acknowledged": true}),
        )
        .await;
    assert_eq!(status, 403, "{refused}");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(
        entry_posts(&d.venue).len(),
        before,
        "an entry left with the flag off"
    );
    d.assert_books(2).await;
    d.assert_no_rejections().await;
    d.assert_paper_untouched();
    off.stop().await.unwrap();
    d.finish().await;
}
