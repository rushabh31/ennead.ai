//! Every loss breaker latched: protective and risk-reducing orders keep working.
//! Helpers copied from `fix_sup.rs`.
#[path = "b1/support.rs"]
mod support;

use brokers::{BrokerFill, CommandOutcome};
use domain::ids::UserId;
use execution::Side;
use sqlx::PgPool;
use storage::decisions::PrincipalCtx;
use storage::dispatch::ClaimedIntent;
use storage::limits::loss_state;
use storage::testkit::role_pool;
use support::*;

fn fill(client: &str, id: &str, side: Side, qty: i64, bar: u32) -> BrokerFill {
    BrokerFill {
        execution_id: id.into(),
        client_order_id: Some(client.into()),
        side,
        qty,
        price: dec("50.00"),
        fee: dec("0.10"),
        venue_time: at(bar),
        raw_digest: "sha256:raw".into(),
        symbol: None,
    }
}

async fn book(w: &World, f: &BrokerFill) {
    let outcome =
        storage::booking::book_execution(&w.pool, w.tenant(), w.account(), World::ENV, f, None)
            .await
            .expect("book");
    assert_eq!(outcome, storage::booking::BookOutcome::Booked);
}

async fn claim(w: &World, epoch: i64) -> Option<ClaimedIntent> {
    storage::dispatch::claim_next(&w.pool, w.tenant(), w.account(), "w1", epoch)
        .await
        .expect("claim")
}

async fn accept(w: &World, c: &ClaimedIntent, venue_id: &str) {
    let outcome = CommandOutcome::Accepted {
        broker_order_id: venue_id.into(),
        native_status: "accepted".into(),
        response_digest: "sha256:r".into(),
    };
    storage::dispatch::record_outcome(&w.pool, w.tenant(), c, &outcome)
        .await
        .expect("record")
}

async fn send_all(w: &World, epoch: i64) -> Vec<(String, i64)> {
    let mut sent = Vec::new();
    while let Some(c) = claim(w, epoch).await {
        sent.push((c.event_type.clone(), c.request.qty));
        accept(w, &c, &format!("V-{}", c.intent_id)).await;
        assert!(sent.len() < 10);
    }
    sent
}

async fn supervise(w: &World, run: &Run) {
    storage::positions::supervise(&w.pool, w.tenant(), run.id, None)
        .await
        .expect("supervise");
}

/// Latches all three breakers of every mandate and checks that they are in force.
async fn latch_everything(w: &World) {
    sqlx::query(
        "INSERT INTO desk.mandate_risk_state (tenant_id, mandate_id, latched_at,
           drawdown_latched_at, cooldown_latched_at)
         SELECT tenant_id, mandate_id, $1, $1, $1 FROM desk.mandate
         ON CONFLICT (tenant_id, mandate_id) DO UPDATE SET
           latched_at = $1, drawdown_latched_at = $1, cooldown_latched_at = $1",
    )
    .bind(at(0))
    .execute(&w.owner)
    .await
    .unwrap();
    let mut t = storage::tx::scoped(&w.pool, w.tenant()).await.unwrap();
    let s = loss_state(&mut t, w.seed.ids.mandate, at(12))
        .await
        .unwrap();
    assert!(s.latched && s.drawdown_breached && s.cooldown_active);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn protection_and_flatten_work_while_every_breaker_is_latched(owner: PgPool) {
    let w = world(owner).await;
    let epoch = storage::lease::acquire(&w.pool, w.tenant(), w.account(), World::ENV, "w1")
        .await
        .expect("lease");
    let run = w.run(2001, 11, "approved").await;
    let entry = w.entry(&run).await;
    let claimed = claim(&w, epoch).await.expect("entry claim");
    accept(&w, &claimed, "SIM-1").await;
    book(&w, &fill(&entry.client, "E1", Side::Buy, 10, 12)).await;
    latch_everything(&w).await;

    // The protective stop is still planned and sent.
    supervise(&w, &run).await;
    assert_eq!(
        send_all(&w, epoch).await,
        vec![("protective.ready".into(), 10)]
    );

    // So is a flatten: it cancels the working orders, then sells the position.
    let api = role_pool(&w.owner, "desk_api").await;
    let who = PrincipalCtx {
        tenant: w.tenant(),
        user: Some::<UserId>(w.seed.ids.user),
    };
    let plan = storage::orders::preview_flatten(&api, w.tenant(), w.account(), None)
        .await
        .expect("preview");
    storage::orders::execute_flatten(
        &api,
        &who,
        w.account(),
        &plan.plan_digest,
        "risk off",
        "flatten-001",
    )
    .await
    .expect("flatten");
    // The unfilled entry (40) and the stop (10) are canceled, in either order, before the sell.
    let mut sent = send_all(&w, epoch).await;
    assert_eq!(sent.pop(), Some(("flatten.ready".into(), 10)));
    sent.sort();
    assert_eq!(
        sent,
        vec![
            ("cancel.requested".into(), 10),
            ("cancel.requested".into(), 40),
        ]
    );
}

/// A fill that breaches the daily limit latches it at once, before any decision looks at it.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_booked_fill_latches_a_breached_limit(owner: PgPool) {
    let w = world(owner).await;
    let run = w.run(2001, 11, "approved").await;
    let entry = w.entry(&run).await;
    sqlx::query("UPDATE desk.mandate_version SET planned_loss_usd = 0.01, daily_loss_usd = 0.05")
        .execute(&w.owner)
        .await
        .unwrap();
    // The 0.10 fee alone is past the limit.
    book(&w, &fill(&entry.client, "E1", Side::Buy, 10, 12)).await;
    let latched: Vec<Option<chrono::DateTime<chrono::Utc>>> =
        sqlx::query_scalar("SELECT latched_at FROM desk.mandate_risk_state")
            .fetch_all(&w.owner)
            .await
            .unwrap();
    assert_eq!(latched, vec![Some(at(12))]);
}
