//! Spec ch.17 tests 1-7, 9 and 10 and the ch.19.10 drills, across processes. Spec ch.17 test 8
//! (global cell capacity) belongs to gate F and has no component in this release.
mod common;

use common::*;
use futures::StreamExt;
use reqwest::Method;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

#[test]
fn worker_process() {
    common::worker_process();
}

/// A model-free run whose decision exists as soon as it is started, awaiting approval.
async fn proposal(desk: &Desk, mandate: &str) -> (String, Value) {
    let run = desk
        .start_run(
            mandate,
            json!({"fixture": "earnings-session", "variant": "baseline", "pace_mode": "instant"}),
        )
        .await;
    let run = run["run_id"].as_str().unwrap().to_string();
    let decision = desk.decision_of(&run).await;
    assert_eq!(decision["status"], "pending_approval", "{decision}");
    (run, decision)
}

async fn approved(desk: &Desk) -> String {
    let (run, decision) = proposal(desk, &desk.mandate()).await;
    let (status, body) = desk.approve(&decision).await;
    assert_eq!(status, 200, "{body}");
    run
}

async fn events(desk: &Desk, run: &str, kind: &str) -> Vec<Value> {
    desk.get(&format!("/v1/runs/{run}/events?format=json"))
        .await["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["type"] == kind)
        .cloned()
        .collect()
}

async fn summary(desk: &Desk) -> Value {
    desk.get(&format!("/v1/accounts/{}/summary", desk.account()))
        .await
}

async fn journal(desk: &Desk, run: &str) -> Value {
    let orders = desk
        .get(&format!("/v1/accounts/{}/orders", desk.account()))
        .await;
    orders["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["run_id"] == run)
        .unwrap_or_else(|| panic!("no journal for {run}: {orders}"))
        .clone()
}

/// A second review mandate on the paper account.
async fn second_mandate(desk: &Desk) -> String {
    let current = desk.get(&format!("/v1/mandates/{}", desk.mandate())).await;
    let mut input = json!({});
    for field in [
        "capital",
        "planned_loss",
        "stress_limit",
        "daily_loss",
        "daily_model_budget",
        "strategy",
        "authority",
    ] {
        input[field] = current[field].clone();
    }
    input["name"] = json!("Second desk");
    let (status, created) = desk
        .post(
            &format!("/v1/accounts/{}/mandates", desk.account()),
            Some(input),
        )
        .await;
    assert!(status == 200 || status == 201, "{status} {created}");
    let id = created["mandate_id"].as_str().unwrap().to_string();
    let revision = created["current_revision"]
        .as_i64()
        .or_else(|| created["revision"].as_i64())
        .unwrap();
    let (status, active) = desk
        .send(
            Method::POST,
            &format!("/v1/mandates/{id}/activate"),
            Some(json!({"policy_digest": created["policy_digest"]})),
            &[
                ("If-Match", &revision.to_string()),
                ("Idempotency-Key", "activate-second"),
            ],
        )
        .await;
    assert_eq!(status, 200, "{active}");
    id
}

/// Net shares of every execution, and the booked cash against the account's.
async fn assert_closed_and_balanced(desk: &Desk, cash: &str) {
    assert_eq!(
        desk.count(
            "SELECT COALESCE(SUM(CASE side WHEN 'buy' THEN quantity ELSE -quantity END), 0)::bigint
               FROM desk.execution"
        )
        .await,
        0
    );
    let summary = summary(desk).await;
    assert_eq!(summary["cash"], cash, "{summary}");
    let (status, report) = desk
        .post(
            &format!("/v1/admin/accounts/{}/reconcile", desk.account()),
            None,
        )
        .await;
    assert_eq!(status, 200, "{report}");
    assert_eq!(report["balanced"], true, "{report}");
}

/// ch.17 test 1: two concurrent mandates, cash for only one of the two entries.
#[tokio::test(flavor = "multi_thread")]
async fn t17_01_concurrent_mandates_cannot_both_reserve_the_last_cash() {
    let desk = Desk::start().await;
    let second = second_mandate(&desk).await;
    // One $2,003 entry fits, two do not. Set before the opening journal exists.
    desk.execute(
        "UPDATE desk.account SET opening_cash_usd = 3000, available_usd = 3000
           WHERE environment = 'paper'",
    )
    .await;
    let (_, a) = proposal(&desk, &desk.mandate()).await;
    let (_, b) = proposal(&desk, &second).await;
    let (first, other) = tokio::join!(desk.approve(&a), desk.approve(&b));
    let statuses = [first.0, other.0];
    assert_eq!(
        statuses.iter().filter(|s| **s == 200).count(),
        1,
        "{first:?} {other:?}"
    );
    assert!(
        statuses.iter().any(|s| *s == 409 || *s == 422),
        "{statuses:?}"
    );
    assert_eq!(
        desk.count("SELECT count(*) FROM desk.risk_reservation WHERE state = 'held'")
            .await,
        1
    );
    assert_eq!(
        desk.count("SELECT count(*) FROM desk.order_intent").await,
        1
    );
    let summary = summary(&desk).await;
    assert_eq!(summary["reserved"], "2003.00", "{summary}");
    assert_eq!(summary["available"], "997.00", "{summary}");
}

/// ch.17 test 2 and the withheld-confirmation drill: the venue accepts, the answer is lost and
/// the worker process is killed.
#[tokio::test(flavor = "multi_thread")]
async fn t17_02_a_killed_worker_with_a_lost_ack_submits_once() {
    let mut desk = Desk::start().await;
    let (run, decision) = proposal(&desk, &desk.mandate()).await;
    assert_eq!(desk.approve(&decision).await.0, 200);
    desk.start_worker(&[
        ("DESK_SIM_FAULTS", "drop_ack_once"),
        ("DESK_RECONCILE_SECS", "600"),
    ]);
    desk.wait_count(
        "SELECT count(*) FROM desk.order_intent WHERE state = 'submission_unknown'",
        1,
        20,
    )
    .await;
    desk.kill_worker().await;

    // The confirmation is withheld and no dispatcher runs: the capital stays reserved.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        desk.count(
            "SELECT count(*) FROM desk.risk_reservation WHERE state = 'held' AND remaining_usd = 2003"
        )
        .await,
        1
    );
    assert_eq!(summary(&desk).await["reserved"], "2003.00");
    assert_eq!(journal(&desk, &run).await["unknown_submissions"], 1);

    // The restarted worker has a new random id: it takes over only once the dead one's lease has
    // lapsed. Let it lapse now instead of waiting out its 30 s.
    desk.execute(
        "UPDATE desk.account_writer_lease SET lease_expires_at = now() - interval '1 second'",
    )
    .await;
    desk.start_worker(&[("DESK_SIM_FAULTS", "drop_ack_once")]);
    desk.wait_count(
        "SELECT count(*) FROM desk.order_intent WHERE state = 'submission_unknown'",
        0,
        20,
    )
    .await;
    desk.wait_status(&run, "Closed", 30).await;
    assert_eq!(
        desk.count("SELECT count(*) FROM desk.dispatch_attempt WHERE event_type = 'entry.ready'")
            .await,
        1,
        "the entry left the desk once"
    );
    let client = desk
        .text("SELECT client_order_id FROM desk.order_intent WHERE kind = 'entry'")
        .await;
    let venue: Value = serde_json::from_str(
        &std::fs::read_to_string(desk.dir.path().join(format!("sim/{run}.json"))).unwrap(),
    )
    .unwrap();
    assert_eq!(
        venue_orders(&venue, &client),
        1,
        "one broker order: {venue}"
    );
    assert_eq!(
        desk.count("SELECT SUM(quantity)::bigint FROM desk.execution WHERE side = 'buy'")
            .await,
        40
    );
    assert_closed_and_balanced(&desk, "25912.00").await;
}

/// Objects of the simulator state that are an order with this client id.
fn venue_orders(value: &Value, client: &str) -> usize {
    match value {
        Value::Object(map) => {
            // A `sim::SimOrder` as the exchange holds it.
            let own = map.get("client_order_id").is_some_and(|c| c == client)
                && map.contains_key("kind")
                && map.contains_key("role");
            usize::from(own) + map.values().map(|v| venue_orders(v, client)).sum::<usize>()
        }
        Value::Array(items) => items.iter().map(|v| venue_orders(v, client)).sum(),
        _ => 0,
    }
}

/// ch.17 test 3: fills arriving after a cancel request.
#[tokio::test(flavor = "multi_thread")]
async fn t17_03_a_fill_after_a_cancel_request_is_counted_once() {
    let mut desk = Desk::start().await;
    let (run, decision) = proposal(&desk, &desk.mandate()).await;
    assert_eq!(desk.approve(&decision).await.0, 200);
    desk.start_worker(&[("DESK_SIM_FAULTS", "fill_after_cancel")]);
    desk.wait_count(
        "SELECT count(*) FROM desk.order_intent WHERE kind = 'entry' AND state = 'acknowledged'",
        1,
        20,
    )
    .await;
    let intent = desk
        .text("SELECT intent_id::text FROM desk.order_intent WHERE kind = 'entry'")
        .await;
    let (status, body) = desk
        .post(&format!("/v1/orders/{intent}/cancel"), None)
        .await;
    assert!(status == 200 || status == 202, "{status} {body}");
    desk.wait_count(
        "SELECT count(*) FROM desk.risk_reservation WHERE state = 'released' AND remaining_usd = 0",
        1,
        20,
    )
    .await;
    let filled = desk
        .count("SELECT filled_qty FROM desk.order_intent WHERE kind = 'entry'")
        .await;
    assert!(filled > 0, "the racing fill is booked");
    desk.wait_count(
        "SELECT confirmed_protective_qty FROM desk.position_episode",
        filled,
        20,
    )
    .await;
    let view = journal(&desk, &run).await;
    assert_eq!(view["shares_held"], filled, "{view}");
    assert_eq!(view["protection"]["confirmed_qty"], filled, "{view}");
    assert_eq!(view["protection"]["uncovered_qty"], 0, "{view}");
    assert_eq!(view["reservation"]["state"], "released", "{view}");
    let entry = view["orders"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["intent_id"] == intent.as_str())
        .unwrap_or_else(|| panic!("{view}"));
    assert_eq!(entry["filled_qty"], filled, "{entry}");
    println!("cancel disposition shown for the entry: {entry}");
    assert!(
        !events(&desk, &run, "order.cancel_requested")
            .await
            .is_empty(),
        "the cancel request is on the trace"
    );
    desk.wait_status(&run, "Closed", 30).await;
    assert_eq!(
        desk.count("SELECT count(*) - count(DISTINCT broker_execution_id) FROM desk.execution")
            .await,
        0
    );
    assert!(
        desk.open_breaks().await.is_empty(),
        "{:?}",
        desk.open_breaks().await
    );
}

/// ch.17 test 4: knowledge time. The decision keeps what it knew; the monitor sees the correction.
#[tokio::test(flavor = "multi_thread")]
async fn t17_04_a_correction_after_the_decision_invalidates_without_rewriting() {
    let mut desk = Desk::start().await;
    let (run, decision) = proposal(&desk, &desk.mandate()).await;
    let snapshot = decision["proposal"]["snapshot_id"]
        .as_str()
        .unwrap()
        .to_string();
    let evidence = |desk: &Desk| {
        desk.http
            .get(format!(
                "{}/internal/v1/snapshots/{snapshot}/evidence",
                desk.base
            ))
            .bearer_auth("acceptance-service-token")
            .header("x-desk-tenant", desk.ids.tenant.to_string())
            .send()
    };
    let refs = |body: &Value| -> Vec<String> {
        body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["ref"].as_str().unwrap().to_string())
            .collect()
    };
    let before: Value = evidence(&desk).await.unwrap().json().await.unwrap();
    assert!(refs(&before).contains(&"E-14@1".to_string()), "{before}");
    assert!(!refs(&before).contains(&"E-14@2".to_string()), "{before}");
    // A later cutoff reads the corrected release. No route starts a run at another cutoff, so
    // this half is checked on the point-in-time reader itself.
    let fx = market::load_session(&repo("fixtures/earnings-session")).unwrap();
    let at = |time: &str| market::primary_source_versions_at(&fx, time.parse().unwrap());
    assert_eq!(at("2026-11-20T15:10:00Z"), ["release-v1"]);
    assert_eq!(at("2026-11-20T15:12:00Z"), ["release-v2"]);

    assert_eq!(desk.approve(&decision).await.0, 200);
    desk.start_worker(&[]);
    desk.wait_status(&run, "Closed", 30).await;
    let opened = events(&desk, &run, "invalidation.opened").await;
    assert_eq!(opened.len(), 1, "{opened:?}");
    assert_eq!(opened[0]["payload"]["evidence_ref"], "E-14@2");
    assert_eq!(opened[0]["occurred_at"], "2026-11-20T15:12:00Z");
    let after: Value = evidence(&desk).await.unwrap().json().await.unwrap();
    assert_eq!(refs(&after), refs(&before), "the replay is unchanged");
    let kept = desk.decision_of(&run).await;
    assert_eq!(kept["proposal"]["evidence_refs"], json!(["E-14@1"]));
}

/// ch.17 test 5: the $0.0157 example, a pending interrupted attempt, a no-trade run in overhead.
#[tokio::test(flavor = "multi_thread")]
async fn t17_05_usage_is_priced_pending_stays_pending_and_no_trade_is_overhead() {
    let vector = read_json("contracts/test-vectors/numeric.json")["usage_cost"].clone();
    let tariff: ledger::Tariff = serde_json::from_value({
        let mut t = vector["tariff"].clone();
        t["reasoning_per_million"] = Value::Null;
        t
    })
    .unwrap();
    let mut normalized = vector["normalized"].clone();
    normalized["reasoning"] = normalized["reasoning_subset"].clone();
    normalized["reasoning_billing"] = json!("subset");
    let usage: ledger::NormalizedUsage = serde_json::from_value(normalized).unwrap();
    assert_eq!(
        ledger::usage_cost(&usage, &tariff).to_string(),
        vector["expect_cost"].as_str().unwrap()
    );

    let mut desk = Desk::start().await;
    desk.start_worker(&[]);
    desk.start_research(&[("DESK_FIXTURE_FAULTS", "challenger=hard_objection")]);
    let blocked = desk
        .start_run(
            &desk.mandate(),
            json!({"fixture": "earnings-session", "pace_mode": "instant"}),
        )
        .await;
    let blocked = blocked["run_id"].as_str().unwrap().to_string();
    desk.wait_status(&blocked, "Abstained", 30).await;
    let performance = desk
        .get(&format!("/v1/accounts/{}/performance", desk.account()))
        .await;
    assert_eq!(performance["closed_trades"], 0, "{performance}");
    assert_ne!(performance["unallocated_research"], "0.00", "{performance}");
    desk.stop_research().await;

    desk.start_research(&[("DESK_FIXTURE_FAULTS", "news_analyst=timeout")]);
    let second = desk
        .start_run(
            &desk.mandate(),
            json!({"fixture": "earnings-session", "pace_mode": "instant"}),
        )
        .await;
    let second = second["run_id"].as_str().unwrap().to_string();
    desk.wait_status(&second, "Review ready", 30).await;
    desk.wait_count(
        "SELECT count(*) FROM desk.usage_attempt WHERE finality = 'pending'",
        1,
        20,
    )
    .await;
    // Pending usage is neither zero nor released.
    assert!(
        desk.count(
            "SELECT count(*) FROM desk.usage_reservation WHERE state = 'pending_reconciliation'
                AND logical_invocation LIKE 'news_analyst:%'"
        )
        .await
            >= 1
    );
    let performance = desk
        .get(&format!("/v1/accounts/{}/performance", desk.account()))
        .await;
    assert_eq!(performance["pending_cost_attempts"], 1, "{performance}");
    // The receipt of a declined run with unknown billing stays provisional.
    let decision = desk.decision_of(&second).await;
    let (status, body) = desk
        .post(
            &format!(
                "/v1/decisions/{}/decline",
                decision["decision_id"].as_str().unwrap()
            ),
            None,
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let receipt = desk.get(&format!("/v1/runs/{second}/receipt")).await;
    assert_eq!(receipt["status"], "provisional", "{receipt}");
}

/// ch.17 test 6: a limit tightened during approval, and a stream reconnected in another mode.
#[tokio::test(flavor = "multi_thread")]
async fn t17_06_a_tightened_limit_rejects_the_old_digest_and_modes_do_not_leak() {
    let desk = Desk::start().await;
    let mandate = desk.mandate();
    let (run, decision) = proposal(&desk, &mandate).await;
    let current = desk.get(&format!("/v1/mandates/{mandate}")).await;
    let mut input = json!({});
    for field in [
        "name",
        "capital",
        "stress_limit",
        "daily_loss",
        "daily_model_budget",
        "strategy",
        "authority",
    ] {
        input[field] = current[field].clone();
    }
    input["planned_loss"] = json!("10.00");
    let revision = current["current_revision"]
        .as_i64()
        .or_else(|| current["revision"].as_i64())
        .unwrap();
    let (status, draft) = desk
        .send(
            Method::PATCH,
            &format!("/v1/mandates/{mandate}"),
            Some(input),
            &[("If-Match", &revision.to_string())],
        )
        .await;
    assert_eq!(status, 200, "{draft}");
    // A change without a policy keeps the current one.
    assert_eq!(draft["policy"], current["policy"], "{draft}");
    let next = draft["current_revision"]
        .as_i64()
        .or_else(|| draft["revision"].as_i64())
        .unwrap();
    let (status, active) = desk
        .send(
            Method::POST,
            &format!("/v1/mandates/{mandate}/activate"),
            Some(json!({"policy_digest": draft["policy_digest"]})),
            &[
                ("If-Match", &next.to_string()),
                ("Idempotency-Key", "activate-tighter"),
            ],
        )
        .await;
    assert_eq!(status, 200, "{active}");
    let (status, refused) = desk.approve(&decision).await;
    assert_eq!(status, 409, "{refused}");
    assert_eq!(
        desk.count("SELECT count(*) FROM desk.risk_reservation")
            .await,
        0
    );

    let shutdown = tokio_util::sync::CancellationToken::new();
    let live = start_api(
        &desk.database,
        domain::enums::Environment::Live,
        shutdown.clone(),
    )
    .await;
    // B1: one API reads both books. Without `environment` a run read uses the API's own mode, so
    // the paper run is not found in the live-mode API; naming the book finds it in either API,
    // and naming the other book never does.
    for (base, query, expected) in [
        (&live, "", 404),
        (&desk.base, "", 200),
        (&live, "?environment=paper", 200),
        (&desk.base, "?environment=paper", 200),
        (&live, "?environment=live", 404),
        (&desk.base, "?environment=live", 404),
    ] {
        let response = desk
            .http
            .get(format!("{base}/v1/runs/{run}/events{query}"))
            .bearer_auth(&desk.token)
            .header("Last-Event-ID", "1")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), expected, "{base}{query}");
    }
    shutdown.cancel();
}

/// ch.17 test 7: the native stop is rejected after a partial fill.
#[tokio::test(flavor = "multi_thread")]
async fn t17_07_a_rejected_native_stop_is_shown_uncovered_and_pages() {
    let mut desk = Desk::start().await;
    let run = approved(&desk).await;
    desk.hold_at_bar(12).await;
    desk.start_worker(&[("DESK_SIM_FAULTS", "reject_stop_after_partial")]);
    desk.wait_count(
        "SELECT count(*) FROM desk.reconciliation_break
          WHERE kind = 'uncovered_quantity' AND severity = 'critical' AND status = 'open'",
        1,
        20,
    )
    .await;
    let view = journal(&desk, &run).await;
    assert_eq!(view["protection"]["uncovered_qty"], 16, "{view}");
    assert_eq!(view["protection"]["confirmed_qty"], 0, "{view}");
    assert!(!events(&desk, &run, "protection.uncovered").await.is_empty());
    // Only the preauthorized response: the stop and one retry. The break can open before the retry
    // is dispatched, so wait for it, then check that no third attempt follows.
    let attempts = "SELECT count(*) FROM desk.dispatch_attempt a
               JOIN desk.order_intent i USING (tenant_id, intent_id) WHERE i.kind = 'protective'";
    desk.wait_count(attempts, 2, 20).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(desk.count(attempts).await, 2);
    desk.release_hold().await;
    desk.wait_status(&run, "Closed", 30).await;
    assert_closed_and_balanced(&desk, "25912.00").await;
}

/// ch.17 test 9: a revoked profile and a model outage while a position is open.
#[tokio::test(flavor = "multi_thread")]
async fn t17_09_revocation_and_outage_block_decisions_while_the_monitor_continues() {
    let mut desk = Desk::start().await;
    let second = second_mandate(&desk).await;
    let run = approved(&desk).await;
    desk.hold_at_bar(13).await;
    desk.start_worker(&[]);
    desk.wait_count(
        "SELECT count(*) FROM desk.position_episode WHERE state = 'open' AND held_qty = 40",
        1,
        20,
    )
    .await;

    let full_team = json!({"fixture": "earnings-session", "pace_mode": "instant"});
    let revoked = desk.start_run(&second, full_team.clone()).await;
    let revoked = revoked["run_id"].as_str().unwrap().to_string();
    desk.execute(
        "UPDATE desk.model_profile_version SET status = 'revoked'
          WHERE profile_id = 'paper.coordinator' AND status = 'published'",
    )
    .await;
    desk.start_research(&[]);
    let body = desk.wait_status(&revoked, "Abstained", 30).await;
    assert_eq!(
        events(&desk, &revoked, "run.abstained").await[0]["payload"]["reason_code"],
        "PROFILE_REVOKED",
        "{body}"
    );
    desk.stop_research().await;
    desk.execute(
        "UPDATE desk.model_profile_version SET status = 'published' WHERE status = 'revoked'",
    )
    .await;

    desk.start_research(&[("DESK_FIXTURE_FAULTS", "*=outage")]);
    let outage = desk.start_run(&second, full_team).await;
    let outage = outage["run_id"].as_str().unwrap().to_string();
    desk.wait_status(&outage, "Abstained", 30).await;
    assert_eq!(
        events(&desk, &outage, "run.abstained").await[0]["payload"]["reason_code"],
        "PROVIDER_OUTAGE"
    );
    assert_eq!(desk.count("SELECT count(*) FROM desk.decision").await, 1);

    desk.release_hold().await;
    desk.wait_status(&run, "Closed", 30).await;
    assert!(!events(&desk, &run, "exit.triggered").await.is_empty());
    assert_closed_and_balanced(&desk, "25912.00").await;
}

/// ch.17 test 10: after a restore, egress stays disabled until the writer is fenced, the books
/// balance and an operator confirms.
#[tokio::test(flavor = "multi_thread")]
async fn t17_10_disabled_egress_blocks_admission_and_dispatch_until_confirmed() {
    let mut desk = Desk::start().await;
    let egress = format!("/v1/admin/accounts/{}/egress", desk.account());
    let enable = json!({"enable": true, "disposition": "Restore reviewed."});
    let restore = "UPDATE desk.account SET egress_enabled = false WHERE environment = 'paper'";
    let (run, decision) = proposal(&desk, &desk.mandate()).await;

    // T1 refuses.
    desk.execute(restore).await;
    let (status, refused) = desk.approve(&decision).await;
    assert_eq!(status, 409, "{refused}");
    // No writer has taken over yet: the operator cannot enable.
    let (status, refused) = desk.post(&egress, Some(enable.clone())).await;
    assert_eq!(status, 409, "{refused}");

    // T2 refuses: an entry admitted before the restore is not sent.
    desk.execute("UPDATE desk.account SET egress_enabled = true WHERE environment = 'paper'")
        .await;
    assert_eq!(desk.approve(&decision).await.0, 200);
    desk.execute(restore).await;
    desk.start_worker(&[]);
    desk.wait_count(
        "SELECT count(*) FROM desk.account WHERE environment = 'paper' AND writer_epoch > 1",
        1,
        20,
    )
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(
        desk.count("SELECT count(*) FROM desk.dispatch_attempt")
            .await,
        0
    );
    assert_eq!(
        desk.count("SELECT count(*) FROM desk.order_intent WHERE state = 'ready'")
            .await,
        1
    );

    let (status, report) = desk
        .post(
            &format!("/v1/admin/accounts/{}/reconcile", desk.account()),
            None,
        )
        .await;
    assert_eq!(status, 200, "{report}");
    assert_eq!(report["balanced"], true, "{report}");
    assert_eq!(report["egress_enabled"], false, "{report}");
    let bar = desk.count("SELECT bar::bigint FROM desk.run_clock").await;
    // Approval moved the session to bar 11; at stream pace it would be past that by now.
    assert_eq!(bar, 11, "the session stands still while egress is disabled");
    // A restored lease that has lapsed is not a running writer, whatever the epoch says.
    desk.kill_worker().await;
    desk.execute(
        "UPDATE desk.account_writer_lease SET lease_expires_at = now() - interval '1 hour'",
    )
    .await;
    let (status, refused) = desk.post(&egress, Some(enable.clone())).await;
    assert_eq!(status, 409, "{refused}");
    desk.start_worker(&[]);
    desk.wait_count(
        "SELECT count(*) FROM desk.account_writer_lease WHERE lease_expires_at > clock_timestamp()",
        1,
        20,
    )
    .await;
    let (status, enabled) = desk.post(&egress, Some(enable)).await;
    assert_eq!(status, 200, "{enabled}");
    desk.wait_status(&run, "Closed", 30).await;
    assert_closed_and_balanced(&desk, "25912.00").await;
}

/// ch.19.10 drill E2: one execution id, two payloads.
#[tokio::test(flavor = "multi_thread")]
async fn drill_a_conflicting_execution_opens_a_break_and_blocks_new_exposure() {
    let mut desk = Desk::start().await;
    let second = second_mandate(&desk).await;
    let run = approved(&desk).await;
    desk.start_worker(&[("DESK_SIM_FAULTS", "conflicting_duplicate")]);
    desk.wait_status(&run, "Closed", 30).await;
    assert_eq!(events(&desk, &run, "fill.conflict").await.len(), 1);
    assert_eq!(
        desk.open_breaks().await,
        [("conflicting_execution".to_string(), "critical".to_string())]
    );
    assert_eq!(summary(&desk).await["cash"], "25912.00");
    let (_, decision) = proposal(&desk, &second).await;
    let (status, refused) = desk.approve(&decision).await;
    assert_eq!(status, 409, "{refused}");
}

/// ch.19.10 drill: pause while a decision waits.
#[tokio::test(flavor = "multi_thread")]
async fn drill_pause_during_approval_leaves_zero_exposure() {
    let desk = Desk::start().await;
    let (_, decision) = proposal(&desk, &desk.mandate()).await;
    let (status, paused) = desk
        .post(
            &format!("/v1/accounts/{}/pause", desk.account()),
            Some(json!({"reason": "drill"})),
        )
        .await;
    assert_eq!(status, 200, "{paused}");
    let (status, refused) = desk.approve(&decision).await;
    assert!(status == 409 || status == 423, "{status} {refused}");
    for table in ["order_intent", "risk_reservation", "outbox"] {
        assert_eq!(
            desk.count(&format!("SELECT count(*) FROM desk.{table}"))
                .await,
            0,
            "{table}"
        );
    }
    let summary = summary(&desk).await;
    assert_eq!(summary["reserved"], "0.00", "{summary}");
    assert_eq!(summary["open_shares"], 0, "{summary}");
}

/// Reads the event stream from `after`, until `done` or the timeout: (last event id, fill ids).
async fn read_stream(
    desk: &Desk,
    run: &str,
    after: i64,
    fills: &mut BTreeSet<String>,
    wanted: usize,
) -> i64 {
    let response = desk
        .http
        .get(format!("{}/v1/runs/{run}/events", desk.base))
        .bearer_auth(&desk.token)
        .header("Last-Event-ID", after.to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let mut stream = response.bytes_stream();
    let mut buffer = String::new();
    let mut last = after;
    let deadline = Instant::now() + Duration::from_secs(30);
    while fills.len() < wanted {
        let left = deadline.saturating_duration_since(Instant::now());
        let chunk = tokio::time::timeout(left, stream.next())
            .await
            .unwrap_or_else(|_| panic!("stream stalled with {fills:?}"))
            .expect("stream open")
            .expect("chunk");
        buffer.push_str(std::str::from_utf8(&chunk).unwrap());
        while let Some(end) = buffer.find("\n\n") {
            let block: String = buffer.drain(..end + 2).collect();
            let field = |name: &str| {
                block
                    .lines()
                    .find_map(|l| l.strip_prefix(name))
                    .map(str::trim)
            };
            if let Some(id) = field("id:") {
                let id: i64 = id.parse().unwrap();
                assert!(id > last, "ids increase: {id} after {last}");
                last = id;
            }
            if let Some(data) = field("data:") {
                let event: Value = serde_json::from_str(data).unwrap();
                if event["type"] == "fill.booked" {
                    fills.insert(event["payload"]["execution_id"].as_str().unwrap().into());
                }
            }
            if fills.len() >= wanted {
                break;
            }
        }
    }
    last
}

/// ch.19.10 drill: the stream drops between the two exits and resumes.
#[tokio::test(flavor = "multi_thread")]
async fn drill_a_stream_reconnected_between_exits_shows_all_four_fills() {
    let mut desk = Desk::start().await;
    let run = approved(&desk).await;
    desk.hold_at_bar(21).await;
    desk.start_worker(&[]);
    let mut fills = BTreeSet::new();
    // Two entry fills and the first exit; then the connection is dropped.
    let last = read_stream(&desk, &run, 0, &mut fills, 3).await;
    desk.release_hold().await;
    desk.wait_status(&run, "Closed", 30).await;
    read_stream(&desk, &run, last, &mut fills, 4).await;
    assert_eq!(
        fills.into_iter().collect::<Vec<_>>(),
        ["E1", "E2", "X1", "X2"]
    );
}
