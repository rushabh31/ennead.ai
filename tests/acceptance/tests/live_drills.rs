//! Live-readiness P7a: drills of the live path through the real account worker (as `desk_worker`),
//! the real API (as `desk_api`) and Postgres, against loopback Alpaca LIVE and PAPER stubs. The
//! operator flag is a value per process object (`ApiConfig`, `WorkerConfig`), so flag-on and
//! flag-off cases share this binary. Every refusal drill shows a positive control: the same worker
//! reached the stub (an account or clock read, or an order that did go out when the condition
//! lifted), so "no order POST" is never the result of a worker that did not run.
//!
//! Market calibration is TEST-ONLY (`TestCalibration`). Alpaca live has never been exercised
//! against the real service; nothing here contacts it.
#[path = "../src/live_harness.rs"]
mod harness;

use chrono::Utc;
use harness::*;
use rust_decimal_macros::dec;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::time::Duration;

const ENTRY_ACKED: &str = "SELECT count(*) FROM desk.order_intent
   WHERE kind = 'entry' AND environment = 'live' AND gateway = 'alpaca_live'
     AND state = 'acknowledged'";

/// A live desk, unlocked, strategy approved by a person, market data fresh.
async fn desk(owner: PgPool) -> Live {
    let mut d = Live::new(owner, true).await;
    d.go_live_storage().await;
    d.start_market().await;
    d.approve_strategy_http("range-breakout@3").await;
    d
}

/// 5 shares held and protected by a resting stop at the stub.
async fn protected_position(d: &Live, worker: &Worker) -> String {
    let _ = worker;
    let (_run, _decision) = d.approved_entry().await;
    d.eventually("live entry acknowledged", ENTRY_ACKED, 1)
        .await;
    d.stream_up().await;
    let entry = client_of(&d.w, "entry", 5).await;
    fill(&d.venue, &entry, 2, "189.37");
    d.eventually("first fill", "SELECT count(*) FROM desk.execution", 1)
        .await;
    fill(&d.venue, &entry, 3, "189.37");
    d.eventually("second fill", "SELECT count(*) FROM desk.execution", 2)
        .await;
    d.eventually(
        "5 live shares protected",
        "SELECT count(*) FROM desk.position_episode
          WHERE environment = 'live' AND held_qty = 5 AND confirmed_protective_qty = 5",
        1,
    )
    .await;
    entry
}

// ---------------------------------------------------------------------------------------------
// The nine drills of the L4 plan
// ---------------------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_stream_disconnect_mid_fill_backfills_once(owner: PgPool) {
    let d = desk(owner).await;
    d.approved_entry().await;
    let worker = d.spawn_live_worker_cfg("w-disconnect", true, |c| {
        c.reconcile_interval = Duration::from_secs(2)
    });
    d.eventually("entry acknowledged", ENTRY_ACKED, 1).await;
    d.stream_up().await;
    let entry = client_of(&d.w, "entry", 5).await;
    fill(&d.venue, &entry, 2, "189.37");
    d.eventually("first fill", "SELECT count(*) FROM desk.execution", 1)
        .await;

    // The stream drops; the rest fills at the venue while no stream is up (only the activities
    // endpoint knows), then the worker finds it again.
    d.venue.drop_streams();
    fill_unsent(&d.venue, &entry, 3, "189.37");
    d.eventually(
        "the backfilled fill",
        "SELECT count(*) FROM desk.execution",
        2,
    )
    .await;
    d.eventually(
        "5 shares protected",
        "SELECT count(*) FROM desk.position_episode
          WHERE environment = 'live' AND held_qty = 5 AND confirmed_protective_qty = 5",
        1,
    )
    .await;
    // Booked once: more reconcile rounds change nothing.
    tokio::time::sleep(Duration::from_secs(5)).await;
    d.assert_books(2).await;
    d.assert_no_rejections().await;
    d.assert_paper_untouched();
    worker.stop().await.unwrap();
    d.finish().await;
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_broker_reject_releases_reservation_no_journal(owner: PgPool) {
    let d = desk(owner).await;
    // The venue refuses the entry (insufficient buying power).
    d.venue.venue.lock().unwrap().refuse_next_post =
        Some((403, 40310000, "insufficient buying power".into()));
    d.approved_entry().await;
    let worker = d.spawn_live_worker("w-reject", true);
    d.eventually(
        "the entry is rejected",
        "SELECT count(*) FROM desk.order_intent WHERE kind = 'entry' AND state = 'rejected'",
        1,
    )
    .await;
    assert_eq!(
        entry_posts(&d.venue).len(),
        1,
        "the entry went out once and was refused"
    );
    // The reservation is released, nothing is held, no execution and no journal appeared.
    d.eventually(
        "no reservation is held",
        "SELECT count(*) FROM desk.risk_reservation WHERE state = 'held'",
        0,
    )
    .await;
    assert_eq!(d.w.count("SELECT count(*) FROM desk.execution").await, 0);
    assert_eq!(
        d.w.count(
            "SELECT count(*) FROM desk.journal_transaction
              WHERE kind IN ('entry_fill','exit_fill','fee','external_activity')"
        )
        .await,
        0,
        "a refused entry booked a trade"
    );
    // Not resent behind our back.
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(entry_posts(&d.venue).len(), 1);
    assert!(
        d.live_breaks().await.is_empty(),
        "{:?}",
        d.live_breaks().await
    );
    d.assert_paper_untouched();
    worker.stop().await.unwrap();
    d.finish().await;
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_429_storm_backs_off_and_submits_once(owner: PgPool) {
    let d = desk(owner).await;
    d.venue.venue.lock().unwrap().throttle_writes = 3;
    d.approved_entry().await;
    let worker = d.spawn_live_worker("w-429", true);
    d.eventually("entry acknowledged", ENTRY_ACKED, 1).await;
    let orders = d
        .venue
        .venue
        .lock()
        .unwrap()
        .orders
        .iter()
        .filter(|o| o["side"] == "buy")
        .count();
    assert_eq!(orders, 1, "the venue holds exactly one entry order");
    let reqs = requests(&d.venue);
    let attempts = reqs
        .iter()
        .filter(|r| r.starts_with("POST /v2/orders"))
        .count();
    assert!(
        attempts >= 4,
        "three throttled writes, then the one that went through: {reqs:?}"
    );
    assert_eq!(d.venue.venue.lock().unwrap().throttle_writes, 0);
    d.assert_no_rejections().await;
    worker.stop().await.unwrap();
    d.finish().await;
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_worker_killed_between_submit_and_ack_submits_once(owner: PgPool) {
    let d = desk(owner).await;
    // The venue takes the order but the answer is lost; the worker then dies.
    d.venue.venue.lock().unwrap().lose_next_write = true;
    d.approved_entry().await;
    let first = d.spawn_live_worker("w-killed-1", true);
    until("the order reached the venue", || {
        d.venue
            .venue
            .lock()
            .unwrap()
            .orders
            .iter()
            .any(|o| o["side"] == "buy")
    })
    .await;
    first.kill().await;

    // A successor takes the lease once the first one lapses (up to 30 s) and finds the order by
    // its client order id: the entry is acknowledged, and no second order is ever sent.
    let second = d.spawn_live_worker("w-killed-2", true);
    for _ in 0..1000 {
        let acked = d.w.count(ENTRY_ACKED).await;
        if acked == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    d.eventually("entry resolved by lookup", ENTRY_ACKED, 1)
        .await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let buys = d
        .venue
        .venue
        .lock()
        .unwrap()
        .orders
        .iter()
        .filter(|o| o["side"] == "buy")
        .count();
    assert_eq!(buys, 1, "submitted once");
    assert_eq!(entry_posts(&d.venue).len(), 1, "one POST for the entry");
    d.assert_no_rejections().await;
    d.assert_paper_untouched();
    second.stop().await.unwrap();
    d.finish().await;
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_revoke_mid_position_exits_still_route(owner: PgPool) {
    let d = desk(owner).await;
    let worker = d.spawn_live_worker("w-revoke", true);
    let _entry = protected_position(&d, &worker).await;
    // Revoke over HTTP: a new entry is refused, the position is not sold.
    let (status, view) = d
        .http(
            "POST",
            "/v1/live-access/revoke",
            json!({"reason": "drill: revoke"}),
        )
        .await;
    assert_eq!(status, 200, "{view}");
    assert_eq!(view["live_ready"], false, "{view}");
    let (status, run) = d.start_run_http().await;
    assert_eq!(status, 202, "{run}");
    assert_eq!(run["status"], "Abstained", "{run}");
    assert_eq!(run["terminal_reason_code"], "LIVE_DISABLED", "{run}");
    assert_eq!(
        d.working_stops().len(),
        1,
        "the stop still rests at the venue"
    );

    // The exit still routes after the revoke: a user flatten sells the 5 shares at the stub
    // (against the resting stop, which the desk has to take down first).
    let (client, qty) = d.flatten("drill-revoke-flatten").await;
    assert_eq!(qty, 5);
    until("the flatten sell reached the venue", || {
        posts(&d.venue)
            .iter()
            .any(|p| p["side"] == "sell" && p["type"] != "stop" && p["qty"] == "5")
    })
    .await;
    fill(&d.venue, &client, 5, "190.00");
    d.eventually(
        "the position is closed",
        "SELECT count(*) FROM desk.position_episode WHERE environment = 'live' AND state <> 'closed'",
        0,
    )
    .await;
    d.assert_books(3).await;
    d.assert_no_rejections().await;
    nothing_open(&d.venue, "revoke drill").await;
    d.assert_paper_untouched();
    worker.stop().await.unwrap();
    d.finish().await;
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_authority_expired_blocks_entry_keeps_exits(owner: PgPool) {
    let d = desk(owner).await;
    let worker = d.spawn_live_worker("w-expiry", true);
    let _entry = protected_position(&d, &worker).await;
    // An approved second entry waits (the position exists, the symbol is busy, so make it a
    // fresh approval after the clock passes the authority).
    sqlx::query(
        "UPDATE desk.live_access SET authority_expires_at = now() - interval '1 minute'
          WHERE unlocked_at IS NOT NULL",
    )
    .execute(&d.w.owner)
    .await
    .unwrap();
    // The next read downgrades the account to locked.
    let (status, view) = d.http("GET", "/v1/live-access", Value::Null).await;
    assert_eq!(status, 200, "{view}");
    assert_eq!(view["unlocked"], false, "{view}");
    assert_eq!(view["live_ready"], false, "{view}");
    let (status, run) = d.start_run_http().await;
    assert_eq!(status, 202, "{run}");
    assert_eq!(run["status"], "Abstained", "{run}");
    assert_eq!(run["terminal_reason_code"], "LIVE_DISABLED", "{run}");

    // Exits keep routing: the flatten sells and the position closes.
    let (client, qty) = d.flatten("drill-expiry-flatten").await;
    until("the flatten sell reached the venue", || {
        posts(&d.venue)
            .iter()
            .any(|p| p["side"] == "sell" && p["type"] != "stop")
    })
    .await;
    fill(&d.venue, &client, qty, "190.00");
    d.eventually(
        "the position is closed",
        "SELECT count(*) FROM desk.position_episode WHERE environment = 'live' AND state <> 'closed'",
        0,
    )
    .await;
    assert_eq!(
        d.w.count("SELECT count(*) FROM desk.live_access_event WHERE step = 'expire'")
            .await,
        1
    );
    d.assert_books(3).await;
    d.assert_no_rejections().await;
    worker.stop().await.unwrap();
    d.finish().await;
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_approved_entry_is_withdrawn_when_the_authority_expires(owner: PgPool) {
    let d = desk(owner).await;
    // Approved while live, not yet sent (no worker), then the authority expires.
    d.approved_entry().await;
    sqlx::query(
        "UPDATE desk.live_access SET authority_expires_at = now() - interval '1 minute'
          WHERE unlocked_at IS NOT NULL",
    )
    .execute(&d.w.owner)
    .await
    .unwrap();
    let (_, view) = d.http("GET", "/v1/live-access", Value::Null).await;
    assert_eq!(view["unlocked"], false, "{view}");
    let worker = d.spawn_live_worker("w-withdrawn", true);
    tokio::time::sleep(Duration::from_secs(4)).await;
    d.assert_stub_was_reached();
    assert!(entry_posts(&d.venue).is_empty(), "{:?}", posts(&d.venue));
    assert_eq!(
        d.w.count("SELECT count(*) FROM desk.order_intent WHERE state = 'acknowledged'")
            .await,
        0
    );
    worker.stop().await.unwrap();
    d.finish().await;
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_venue_key_auth_expired_fails_closed(owner: PgPool) {
    let d = desk(owner).await;
    d.venue.venue.lock().unwrap().auth_expired = true;
    d.approved_entry().await;
    let worker = d.spawn_live_worker_cfg("w-auth", true, |c| {
        c.reconcile_interval = Duration::from_secs(2)
    });
    tokio::time::sleep(Duration::from_secs(5)).await;
    // The worker did reach the stub (and was refused), and no order left.
    assert!(
        !requests(&d.venue).is_empty(),
        "the worker never reached the stub"
    );
    assert!(entry_posts(&d.venue).is_empty(), "{:?}", posts(&d.venue));
    assert_eq!(d.w.count(ENTRY_ACKED).await, 0);
    // Positive control: with the key valid again the same worker sends the entry.
    d.venue.venue.lock().unwrap().auth_expired = false;
    d.eventually(
        "the entry goes out once the venue reads again",
        ENTRY_ACKED,
        1,
    )
    .await;
    worker.stop().await.unwrap();
    d.finish().await;
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_no_shorting_off_at_sweep_blocks_entries(owner: PgPool) {
    let d = desk(owner).await;
    // The account allows short sales at the venue: the worker refuses to serve new exposure.
    d.venue.venue.lock().unwrap().shorting_allowed = true;
    d.approved_entry().await;
    let worker = d.spawn_live_worker("w-shorting", true);
    tokio::time::sleep(Duration::from_secs(5)).await;
    let reqs = requests(&d.venue);
    assert!(
        reqs.iter()
            .any(|r| r.starts_with("GET /v2/account/configurations")),
        "the worker never read the configuration: {reqs:?}"
    );
    assert!(entry_posts(&d.venue).is_empty(), "{:?}", posts(&d.venue));
    assert_eq!(d.w.count(ENTRY_ACKED).await, 0);
    assert!(
        d.live_breaks()
            .await
            .iter()
            .any(|(_, r)| r.contains("live_venue")),
        "{:?}",
        d.live_breaks().await
    );
    worker.stop().await.unwrap();
    d.finish().await;
}

// ---------------------------------------------------------------------------------------------
// Drain-level drills (the operator flag and the venue clock, end to end through the worker)
// ---------------------------------------------------------------------------------------------

/// (a) The venue clock reads closed: an entry is refused (held) and an exit routes.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_venue_closed_refuses_an_entry_and_routes_an_exit(owner: PgPool) {
    let d = desk(owner).await;
    d.venue.venue.lock().unwrap().market_closed = true;
    d.approved_entry().await;
    let worker = d.spawn_live_worker("w-closed", true);
    tokio::time::sleep(Duration::from_secs(5)).await;
    // The worker read the clock and held the entry back.
    assert!(
        requests(&d.venue)
            .iter()
            .any(|r| r.starts_with("GET /v2/clock")),
        "{:?}",
        requests(&d.venue)
    );
    assert!(entry_posts(&d.venue).is_empty(), "{:?}", posts(&d.venue));
    // Positive control: the venue opens and the very same entry goes out.
    d.venue.venue.lock().unwrap().market_closed = false;
    d.eventually(
        "the held entry goes out when the venue opens",
        ENTRY_ACKED,
        1,
    )
    .await;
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

    // The venue closes again: an exit (the user's flatten) still routes.
    d.venue.venue.lock().unwrap().market_closed = true;
    let (client, qty) = d.flatten("drill-closed-flatten").await;
    until("the flatten sell reached the closed venue", || {
        posts(&d.venue)
            .iter()
            .any(|p| p["side"] == "sell" && p["type"] != "stop")
    })
    .await;
    fill(&d.venue, &client, qty, "190.00");
    d.eventually(
        "the position is closed",
        "SELECT count(*) FROM desk.position_episode WHERE environment = 'live' AND state <> 'closed'",
        0,
    )
    .await;
    d.assert_books(2).await;
    d.assert_no_rejections().await;
    worker.stop().await.unwrap();
    d.finish().await;
}

/// (b) Flag off with live exposure: a stop routes and an entry is refused.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_flag_off_with_exposure_routes_a_stop_and_refuses_an_entry(owner: PgPool) {
    let d = desk(owner).await;
    d.approved_entry().await;
    let on = d.spawn_live_worker("w-flag-on", true);
    d.eventually("entry acknowledged", ENTRY_ACKED, 1).await;
    d.stream_up().await;
    let entry = client_of(&d.w, "entry", 5).await;
    fill(&d.venue, &entry, 2, "189.37");
    d.eventually("partial fill", "SELECT count(*) FROM desk.execution", 1)
        .await;
    // The operator turns the flag off and the flag-on worker dies (no clean stop, so nothing
    // cancels the entry on its way out): 2 shares are held, the rest of the entry still works at
    // the venue, and the flag-off successor must deal with it.
    assert!(
        d.venue.open_orders().iter().any(|o| o["side"] == "buy"),
        "the entry still works at the venue"
    );
    on.kill().await;
    let off = d.spawn_live_worker_cfg("w-flag-off", false, |c| {
        c.reconcile_interval = Duration::from_secs(2)
    });
    // Exits-only: the working entry is withdrawn and the held shares get their stop.
    d.eventually_within(
        "2 live shares protected by a stop",
        "SELECT count(*) FROM desk.position_episode
          WHERE environment = 'live' AND held_qty = 2 AND confirmed_protective_qty = 2",
        1,
        90,
    )
    .await;
    assert_eq!(
        d.working_stops(),
        vec![("2".to_string(), "187.36".to_string())]
    );
    // The entry is refused for good: the desk's entry order ended (cancelled at the venue), no
    // other buy was ever sent, and nothing new can start (the held shares are still an
    // outstanding order of the mandate).
    assert_eq!(entry_posts(&d.venue).len(), 1, "{:?}", posts(&d.venue));
    d.eventually(
        "the entry ended",
        "SELECT count(*) FROM desk.order_intent WHERE kind = 'entry' AND state = 'canceled'",
        1,
    )
    .await;
    // The flag-off worker took the entry down at the venue (a DELETE) before the stop went up.
    let reqs = requests(&d.venue);
    let delete = reqs
        .iter()
        .position(|r| r.starts_with("DELETE /v2/orders/"));
    let stop_at = {
        let mut seen = 0;
        reqs.iter().position(|r| {
            seen += usize::from(r.starts_with("POST /v2/orders"));
            seen == 2
        })
    };
    assert!(
        matches!((delete, stop_at), (Some(a), Some(b)) if a < b),
        "the entry is cancelled before the stop is placed: {reqs:?}"
    );
    assert!(
        !d.venue.open_orders().iter().any(|o| o["side"] == "buy"),
        "no buy works at the venue"
    );
    // A new run cannot start while the desk holds shares of the mandate: OUTSTANDING_ORDER, not
    // the flag. (A freshly queued entry therefore cannot reach a flag-off worker that holds a
    // position; the entry-refusal of an approved, unsent entry is the drill below and P3's unit
    // test `an_exits_only_worker_sends_exits_within_the_position_and_never_entries`.)
    let (_, run) = d.start_run_http().await;
    assert_eq!(run["status"], "Abstained", "{run}");
    // Either refusal is fail-closed. The immediate first sweep (LS2-3) may have opened a break at
    // takeover, and the operator-flag refusal (LIVE_DISABLED) comes first in the gate order.
    assert!(
        matches!(
            run["terminal_reason_code"].as_str(),
            Some("OUTSTANDING_ORDER" | "LIVE_DISABLED")
        ),
        "{run}"
    );
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(entry_posts(&d.venue).len(), 1);
    d.assert_no_rejections().await;
    d.assert_paper_untouched();
    off.stop().await.unwrap();
    d.finish().await;
}

/// (c) Flag off without exposure: nothing is sent. An approved entry is exposure the flag-off
/// worker withdraws once it looks again (an idle worker looks every 30 s), and never sends.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_flag_off_without_exposure_sends_nothing(owner: PgPool) {
    let d = desk(owner).await;
    let before = requests(&d.venue).len();
    let worker = d.spawn_live_worker("w-idle", false);
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(!worker.ended(), "the exits-only worker is up");
    assert_eq!(
        requests(&d.venue).len(),
        before,
        "an idle exits-only worker sent: {:?}",
        requests(&d.venue)
    );
    // An approved entry is exposure: the worker finds it at its next look, withdraws it and
    // routes nothing.
    d.approved_entry().await;
    let mut state = String::new();
    for _ in 0..1400 {
        state =
            d.w.text("SELECT state FROM desk.order_intent WHERE kind = 'entry'")
                .await;
        if state != "ready" && state != "risk_accepted" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        !matches!(state.as_str(), "ready" | "risk_accepted"),
        "the flag-off worker never dealt with the approved entry ({state}):\n{}",
        d.dump().await
    );
    assert!(entry_posts(&d.venue).is_empty(), "{:?}", posts(&d.venue));
    assert!(writes(&d.venue).is_empty(), "{:?}", writes(&d.venue));
    assert_ne!(state, "acknowledged");
    // Positive control: the worker did look at the venue once the entry existed.
    d.assert_stub_was_reached();
    d.assert_paper_untouched();
    worker.stop().await.unwrap();
    d.finish().await;
}

/// (d) A killed worker's successor re-places a missing stop.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_killed_worker_successor_replaces_a_missing_stop(owner: PgPool) {
    let d = desk(owner).await;
    let first = d.spawn_live_worker_cfg("w-stop-1", true, |c| {
        c.reconcile_interval = Duration::from_secs(2)
    });
    let _entry = protected_position(&d, &first).await;
    assert_eq!(d.working_stops().len(), 1);
    first.kill().await;
    // While nobody serves the account the stop disappears at the venue.
    assert_eq!(d.cancel_stop_at_venue(), 1);
    assert!(d.working_stops().is_empty());
    let stops_before = posts(&d.venue)
        .iter()
        .filter(|p| p["type"] == "stop")
        .count();
    let second = d.spawn_live_worker_cfg("w-stop-2", true, |c| {
        c.reconcile_interval = Duration::from_secs(2)
    });
    // The successor (after the lease lapses) finds 5 shares and no stop, and places one again.
    for _ in 0..1200 {
        if !d.working_stops().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let stops = d.working_stops();
    let stop_posts = posts(&d.venue)
        .iter()
        .filter(|p| p["type"] == "stop")
        .count();
    assert_eq!(
        stops,
        vec![("5".to_string(), "187.36".to_string())],
        "the successor did not re-place the stop (posts before {stops_before}, after {stop_posts}); breaks {:?}",
        d.live_breaks().await
    );
    assert!(stop_posts > stops_before);
    second.stop().await.unwrap();
    d.finish().await;
}

/// R4-B: a resting stop that vanishes at the venue (the listing lacks it and the point read by
/// client order id answers 404 too) is written off only after two readings, and the desk places
/// exactly one new stop.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_a_vanished_stop_is_replaced_by_exactly_one_new_stop(owner: PgPool) {
    let d = desk(owner).await;
    let worker = d.spawn_live_worker_cfg("w-vanish", true, |c| {
        c.reconcile_interval = Duration::from_secs(1)
    });
    let _entry = protected_position(&d, &worker).await;
    assert_eq!(d.working_stops().len(), 1);
    let stop_posts = || {
        posts(&d.venue)
            .iter()
            .filter(|p| p["type"] == "stop")
            .count()
    };
    let before = stop_posts();
    // The stop vanishes: no order of that id is left to list or to read by client order id.
    {
        let mut v = d.venue.venue.lock().unwrap();
        v.orders.retain(|o| o["type"] != "stop");
    }
    assert!(d.working_stops().is_empty());
    for _ in 0..1200 {
        if !d.working_stops().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        d.working_stops(),
        vec![("5".to_string(), "187.36".to_string())],
        "the vanished stop was not replaced (posts before {before}, after {}); breaks {:?}\n{}",
        stop_posts(),
        d.live_breaks().await,
        d.dump().await
    );
    // Several more sweeps: never a second new stop.
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(stop_posts(), before + 1, "exactly one new stop POST");
    assert_eq!(d.working_stops().len(), 1);
    d.assert_no_rejections().await;
    worker.stop().await.unwrap();
    d.finish().await;
}

// ---------------------------------------------------------------------------------------------
// Held quantity, Target 2 and fees
// ---------------------------------------------------------------------------------------------

/// A flatten of a position whose full quantity rests in a stop is never rejected for quantity: the
/// desk takes the stop down first (the venue refuses a sell for shares a stop holds).
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_flatten_after_stop_never_rejected_insufficient_qty(owner: PgPool) {
    let d = desk(owner).await;
    let worker = d.spawn_live_worker("w-flatten", true);
    let _entry = protected_position(&d, &worker).await;
    assert_eq!(
        d.working_stops(),
        vec![("5".to_string(), "187.36".to_string())]
    );
    // The venue refuses to oversell (its default): the mock would answer 403 "insufficient qty".
    assert!(!d.venue.venue.lock().unwrap().allow_oversell);
    let (client, qty) = d.flatten("drill-flatten-after-stop").await;
    until("the flatten sell was accepted", || {
        d.venue
            .venue
            .lock()
            .unwrap()
            .orders
            .iter()
            .any(|o| o["side"] == "sell" && o["type"] != "stop")
    })
    .await;
    fill(&d.venue, &client, qty, "190.00");
    d.eventually(
        "the position is closed",
        "SELECT count(*) FROM desk.position_episode WHERE environment = 'live' AND state <> 'closed'",
        0,
    )
    .await;
    d.assert_no_rejections().await;
    nothing_open(&d.venue, "flatten after stop").await;
    d.assert_books(3).await;
    worker.stop().await.unwrap();
    d.finish().await;
}

/// Target 1 then Target 2 against a venue that refuses oversells: neither exit is rejected for
/// quantity. event-continuation@6 (the version that carries Target 2) abstains on Market runs with
/// `feature_unavailable:event_surprise`, so the run is range-breakout@3 whose pinned episode
/// policy is given @6's final target, exactly as `crates/storage/tests/final_target.rs` does. Each
/// exit needs its own wall-clock minute close, so this takes about two minutes.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_target2_and_flatten_after_stop_never_rejected_insufficient_qty(owner: PgPool) {
    let d = desk(owner).await;
    let worker = d.spawn_live_worker("w-target2", true);
    let _entry = protected_position(&d, &worker).await;
    sqlx::query(
        "UPDATE desk.position_episode SET exit_policy = jsonb_set(exit_policy, '{final_target}',
                jsonb_build_object('trigger_close_gte', '193.35'))
          WHERE environment = 'live'",
    )
    .execute(&d.w.owner)
    .await
    .unwrap();

    // Target 1 on a real bar close.
    let t1 = d.close_bar(dec!(192.10)).await;
    d.eventually(
        "scale-out sent",
        "SELECT count(*) FROM desk.order_intent
          WHERE kind = 'exit' AND environment = 'live' AND state = 'acknowledged'",
        1,
    )
    .await;
    let (scale_client, scale_qty): (String, i64) = sqlx::query_as(
        "SELECT client_order_id, quantity::bigint FROM desk.order_intent
          WHERE kind = 'exit' AND environment = 'live' ORDER BY created_at LIMIT 1",
    )
    .fetch_one(&d.w.owner)
    .await
    .unwrap();
    assert_eq!(scale_qty, 3);
    fill(&d.venue, &scale_client, scale_qty, "192.10");
    d.eventually("scale-out fill", "SELECT count(*) FROM desk.execution", 3)
        .await;

    // Target 2 on the next bar close: the rest is sold at market.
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
    d.eventually(
        "the position is closed",
        "SELECT count(*) FROM desk.position_episode WHERE environment = 'live' AND state <> 'closed'",
        0,
    )
    .await;
    assert_eq!(
        d.w.count(
            "SELECT count(*) FROM desk.trace_event
              WHERE event_type = 'exit.triggered' AND payload->>'rule' = 'final_target'"
        )
        .await,
        1
    );
    d.assert_no_rejections().await;
    nothing_open(&d.venue, "target 2").await;
    d.assert_books(4).await;
    d.assert_paper_untouched();
    worker.stop().await.unwrap();
    d.finish().await;
}

/// A FEE activity at the venue is booked once, as the account's broker fee.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_fee_activity_is_booked_once(owner: PgPool) {
    let d = desk(owner).await;
    let worker = d.spawn_live_worker_cfg("w-fee", true, |c| {
        c.reconcile_interval = Duration::from_secs(1)
    });
    let _entry = protected_position(&d, &worker).await;
    let (client, qty) = d.flatten("drill-fee-flatten").await;
    until("the flatten sell reached the venue", || {
        posts(&d.venue)
            .iter()
            .any(|p| p["side"] == "sell" && p["type"] != "stop")
    })
    .await;
    fill(&d.venue, &client, qty, "190.00");
    d.eventually(
        "the position is closed",
        "SELECT count(*) FROM desk.position_episode WHERE environment = 'live' AND state <> 'closed'",
        0,
    )
    .await;
    // The venue charges a regulatory fee for the sale.
    let today = Utc::now().format("%Y-%m-%d").to_string();
    let id = d
        .venue
        .venue
        .lock()
        .unwrap()
        .charge_fee(&today, "AAPL", "0.04");
    d.eventually(
        "the fee is journalled",
        "SELECT count(*) FROM desk.journal_transaction WHERE source_key LIKE '%fee%'",
        1,
    )
    .await;
    // More reconcile rounds see the same activity: still booked once.
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(
        d.w.count("SELECT count(*) FROM desk.journal_transaction WHERE source_key LIKE '%fee%'")
            .await,
        1,
        "fee {id} booked more than once"
    );
    let fees: rust_decimal::Decimal = sqlx::query_scalar(
        "SELECT coalesce(sum(p.amount), 0) FROM desk.posting p
           WHERE p.ledger_account = 'expense:broker_fees'",
    )
    .fetch_one(&d.w.owner)
    .await
    .unwrap();
    assert_eq!(fees.abs(), dec!(0.04), "{fees}");
    d.assert_no_rejections().await;
    worker.stop().await.unwrap();
    d.finish().await;
}

fn msft_position() -> Value {
    json!([{"asset_id": "904837e3-3b76-47ec-b432-046db621571b", "symbol": "MSFT",
            "exchange": "NASDAQ", "asset_class": "us_equity", "avg_entry_price": "400.00",
            "qty": "3", "side": "long", "market_value": "1200.00", "cost_basis": "1200.00",
            "unrealized_pl": "0", "unrealized_plpc": "0", "current_price": "400.00",
            "lastday_price": "400.00", "change_today": "0", "qty_available": "3"}])
}

/// A baseline drift: the venue holds a position that neither the GO LIVE reading nor the desk's
/// books explain. The reconciler opens a critical `live_baseline_drift` break, and a new entry is
/// refused behind it; the position goes away, the break resolves and the same entry goes out.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_baseline_drift_opens_a_break_and_blocks_new_exposure(owner: PgPool) {
    let d = desk(owner).await;
    assert_eq!(
        d.w.count("SELECT count(*) FROM desk.live_baseline").await,
        1,
        "the unlock wrote one baseline"
    );
    {
        // The venue is closed, so the approved entry waits while the account is swept; and it
        // holds a position the baseline does not.
        let mut v = d.venue.venue.lock().unwrap();
        v.market_closed = true;
        v.positions_body = Some(msft_position());
    }
    d.approved_entry().await;
    let worker = d.spawn_live_worker_cfg("w-baseline", true, |c| {
        c.reconcile_interval = Duration::from_secs(1);
        if let Some(a) = c.alpaca.as_mut() {
            a.symbol_map.insert("MSFT".to_string(), "MSFT".to_string());
        }
    });
    let mut breaks = Vec::new();
    for _ in 0..600 {
        breaks = d.live_breaks().await;
        if breaks.iter().any(|(k, _)| k == "live_baseline_drift") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        breaks.iter().any(|(k, _)| k == "live_baseline_drift"),
        "a position outside the baseline opened no break: {breaks:?}\n{}",
        d.dump().await
    );
    // The venue opens, and the entry is still held back while the break is open ...
    d.venue.venue.lock().unwrap().market_closed = false;
    tokio::time::sleep(Duration::from_secs(8)).await;
    assert!(entry_posts(&d.venue).is_empty(), "{:?}", posts(&d.venue));
    d.assert_stub_was_reached();
    // ... and goes out once the venue matches the baseline again.
    d.venue.venue.lock().unwrap().positions_body = Some(json!([]));
    d.eventually_within(
        "the entry goes out when the drift is gone",
        ENTRY_ACKED,
        1,
        40,
    )
    .await;
    assert!(d
        .live_breaks()
        .await
        .iter()
        .all(|(k, _)| k != "live_baseline_drift"));
    worker.stop().await.unwrap();
    d.finish().await;
}

/// The venue holds fewer shares than the books (a desk instrument): the reconciler shrinks the
/// stop to what the venue holds and opens critical breaks, and the desk never sells shares it
/// does not hold. (Venue holding MORE than the books for an instrument that is not in the GO LIVE
/// baseline opens no break: reported as an observation, see the report.)
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_reconciler_drift_opens_break_and_shrinks_the_stop(owner: PgPool) {
    let d = desk(owner).await;
    let worker = d.spawn_live_worker_cfg("w-drift", true, |c| {
        c.reconcile_interval = Duration::from_secs(1)
    });
    let _entry = protected_position(&d, &worker).await;
    assert!(
        d.live_breaks().await.is_empty(),
        "{:?}",
        d.live_breaks().await
    );
    // The venue reports 3 shares where the desk holds 5.
    {
        let mut v = d.venue.venue.lock().unwrap();
        let mut p = json!([{"asset_id": "904837e3-3b76-47ec-b432-046db621571b",
            "symbol": "AAPL", "exchange": "NASDAQ", "asset_class": "us_equity",
            "avg_entry_price": "189.37", "qty": "3", "side": "long", "qty_available": "3",
            "market_value": "0", "cost_basis": "0", "unrealized_pl": "0",
            "unrealized_plpc": "0", "current_price": "189.37", "lastday_price": "189.00",
            "change_today": "0"}]);
        v.positions_body = Some(p.take());
    }
    let mut kinds = Vec::new();
    for _ in 0..600 {
        kinds = d.live_breaks().await;
        if kinds.iter().any(|(k, _)| {
            matches!(
                k.as_str(),
                "position_mismatch" | "unprotected_position" | "live_baseline_drift"
            )
        }) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        kinds.iter().any(|(k, _)| matches!(
            k.as_str(),
            "position_mismatch" | "unprotected_position" | "live_baseline_drift"
        )),
        "no critical break opened for a venue short of the books: {kinds:?}\n{}",
        d.dump().await
    );
    // The stop is shrunk to the shares the venue holds (never a sell for shares it lacks).
    for _ in 0..400 {
        if d.working_stops()
            .iter()
            .map(|(q, _)| q.as_str())
            .collect::<Vec<_>>()
            == ["3"]
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        d.working_stops(),
        vec![("3".to_string(), "187.36".to_string())],
        "{}",
        d.dump().await
    );
    d.assert_no_rejections().await;
    worker.stop().await.unwrap();
    d.finish().await;
}
