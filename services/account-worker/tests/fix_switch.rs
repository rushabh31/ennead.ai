//! Switching a paper account's routing: what stops it, and how the workers pick it up.
#[path = "../../../crates/storage/tests/b1/support.rs"]
mod support;

use domain::enums::GatewayKind;
use domain::ids::ConnectionId;
use sqlx::PgPool;
use storage::connections::{switch_routing, SwitchInput};
use storage::testkit::role_pool;
use support::*;
use uuid::Uuid;

async fn sql(w: &World, text: &str) {
    sqlx::raw_sql(text).execute(&w.owner).await.expect(text);
}

async fn tile(w: &World, broker: &str) -> ConnectionId {
    let id: Uuid = sqlx::query_scalar(
        "SELECT connection_id FROM desk.broker_connection
          WHERE broker = $1 AND environment = 'paper'",
    )
    .bind(broker)
    .fetch_one(&w.owner)
    .await
    .expect("connection");
    ConnectionId::from_uuid(id)
}

/// The switch as the API calls it, with a saved Alpaca setup.
async fn switch(w: &World, broker: &str) -> Result<bool, String> {
    sql(
        w,
        r#"UPDATE desk.broker_connection SET config = jsonb_set(config, '{draft}',
             '{"environment":"Paper","alias":"a","ref":"vault:x",
               "endpoint":"https://paper-api.alpaca.markets"}')
           WHERE broker = 'alpaca'"#,
    )
    .await;
    let api = role_pool(&w.owner, "desk_api").await;
    let key = Uuid::new_v4().to_string();
    let input = SwitchInput {
        connection: tile(w, broker).await,
        reason: "Switching the venue.".into(),
        user: w.seed.ids.user,
        request_hash: key.clone(),
        fresh_read: true,
        idempotency_key: key,
    };
    switch_routing(&api, w.tenant(), input)
        .await
        .map(|s| {
            assert_eq!(
                s.gateway,
                if broker == "alpaca" {
                    GatewayKind::AlpacaPaper
                } else {
                    GatewayKind::Simulator
                }
            );
            s.changed
        })
        .map_err(|e| e.to_string())
}

/// `blocker` (with its undo) makes the switch a conflict naming `named`, in both directions.
async fn refused(w: &World, blocker: &str, undo: &str, named: &str) {
    sql(w, blocker).await;
    let error = switch(w, "alpaca").await.expect_err(named);
    assert!(error.contains(named), "{named}: {error}");
    assert_eq!(
        w.count("SELECT count(*) FROM desk.broker_connection WHERE support_status = 'withdrawn'")
            .await,
        0
    );
    sql(w, undo).await;
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn open_state_refuses_the_switch(owner: PgPool) {
    let w = world(owner).await;
    let run = w.run(2001, 11, "approved").await;
    w.entry(&run).await;
    // Each kind of open state alone: the others of the admitted entry are settled first.
    let settle = "UPDATE desk.order_intent SET state = 'canceled', leaves_qty = 0;
                  UPDATE desk.outbox SET published_at = now();
                  UPDATE desk.risk_reservation SET state = 'released', remaining_usd = 0";
    sql(&w, settle).await;

    for state in ["ready", "acknowledged", "submission_unknown"] {
        refused(
            &w,
            &format!("UPDATE desk.order_intent SET state = '{state}'"),
            settle,
            "working or unsent order",
        )
        .await;
    }
    refused(
        &w,
        "UPDATE desk.outbox SET published_at = NULL",
        settle,
        "working or unsent order",
    )
    .await;
    refused(
        &w,
        "UPDATE desk.risk_reservation SET state = 'held'",
        settle,
        "open reservation",
    )
    .await;
    refused(
        &w,
        &format!(
            "INSERT INTO desk.position_episode (tenant_id, episode_id, account_id, environment,
                mandate_id, run_id, instrument_id, strategy_version_id, exit_policy, held_qty,
                desired_protective_qty, confirmed_protective_qty, state, opened_at)
             SELECT tenant_id, gen_random_uuid(), account_id, environment, mandate_id, run_id,
                    'SYN:KITE', 'event-continuation@3', '{{}}', 5, 5, 0, 'open', now()
               FROM desk.workflow_run WHERE run_id = '{}'",
            run.id
        ),
        "DELETE FROM desk.position_episode",
        "open position",
    )
    .await;
    refused(
        &w,
        &format!(
            "INSERT INTO desk.reconciliation_break
                (tenant_id, break_id, account_id, environment, kind, severity, details)
             VALUES ('{}', gen_random_uuid(), '{}', 'paper', 'cash_mismatch', 'critical', '{{}}')",
            w.tenant(),
            w.account()
        ),
        "UPDATE desk.reconciliation_break SET status = 'resolved'",
        "open critical break",
    )
    .await;
    // A written-off difference of a session still to be compared again by the venue it left.
    refused(
        &w,
        &format!(
            "INSERT INTO desk.dispatch_attempt (tenant_id, account_id, environment, intent_id,
                event_type, attempt_no, worker_id, writer_epoch, client_order_id, outcome)
             SELECT tenant_id, account_id, environment, intent_id, 'entry.ready', 1, 'w', 1,
                    client_order_id, 'accepted' FROM desk.order_intent;
             UPDATE desk.reconciliation_break SET resolved_by = '{}', resolved_at = now(),
                disposition = 'written_off: reviewed', details = '{{\"ref\":\"venue:{}\"}}'",
            w.seed.ids.user, run.id
        ),
        "UPDATE desk.reconciliation_break SET details = details || '{\"rechecked_at\":1}'",
        "compared again",
    )
    .await;

    // Warnings do not block, and with nothing open the switch goes both ways.
    sql(
        &w,
        "UPDATE desk.reconciliation_break SET status = 'open', severity = 'warning'",
    )
    .await;
    assert_eq!(switch(&w, "alpaca").await, Ok(true));
    assert_eq!(switch(&w, "simulator").await, Ok(true));
}
