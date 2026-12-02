//! Final review, major 3: a flatten goes to the venue that holds the position, whatever the
//! account's connection says now.
#[path = "b1/support.rs"]
mod support;

use brokers::{BrokerFill, CommandOutcome};
use domain::ids::UserId;
use execution::Side;
use sqlx::PgPool;
use storage::decisions::PrincipalCtx;
use storage::dispatch::ClaimedIntent;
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

fn accepted(id: &str) -> CommandOutcome {
    CommandOutcome::Accepted {
        broker_order_id: id.into(),
        native_status: "accepted".into(),
        response_digest: "sha256:r".into(),
    }
}

async fn writer(w: &World) -> i64 {
    storage::lease::acquire(&w.pool, w.tenant(), w.account(), World::ENV, "w1")
        .await
        .expect("lease")
}

async fn claim(w: &World, epoch: i64) -> Option<ClaimedIntent> {
    storage::dispatch::claim_next(&w.pool, w.tenant(), w.account(), "w1", epoch)
        .await
        .expect("claim")
}

async fn record(w: &World, c: &ClaimedIntent, o: CommandOutcome) {
    storage::dispatch::record_outcome(&w.pool, w.tenant(), c, &o)
        .await
        .expect("record")
}

async fn bought(w: &World, qty: i64) -> (Run, Entry, i64) {
    let epoch = writer(w).await;
    let run = w.run(2001, 11, "approved").await;
    let entry = w.entry(&run).await;
    let claimed = claim(w, epoch).await.expect("entry claim");
    record(w, &claimed, accepted("SIM-1")).await;
    book(w, &fill(&entry.client, "E1", Side::Buy, qty, 12)).await;
    (run, entry, epoch)
}

async fn flatten(w: &World, key: &str) {
    let api = role_pool(&w.owner, "desk_api").await;
    let who = PrincipalCtx {
        tenant: w.tenant(),
        user: Some::<UserId>(w.seed.ids.user),
    };
    let plan = storage::orders::preview_flatten(&api, w.tenant(), w.account(), None)
        .await
        .expect("preview");
    storage::orders::execute_flatten(&api, &who, w.account(), &plan.plan_digest, "risk off", key)
        .await
        .expect("flatten");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_flatten_uses_the_gateway_that_holds_the_position(owner: PgPool) {
    let w = world(owner).await;
    bought(&w, 10).await;
    // The binding is switched (SQL only) while the simulator position is open.
    sqlx::query(
        "UPDATE desk.broker_connection SET support_status = 'withdrawn'
          WHERE broker = 'simulator'",
    )
    .execute(&w.owner)
    .await
    .expect("switch");
    flatten(&w, "flatten-001").await;
    assert_eq!(
        w.text("SELECT gateway FROM desk.order_intent WHERE kind = 'flatten'")
            .await,
        "simulator"
    );
}

/// R-D 6: a flatten is risk-reducing and is never blocked by a run's own clock when the position
/// is on a real venue. A simulator position still reads "Market is closed" once its run's clock
/// has reached its last bar (the simulated session is over); the venue keeps its own hours.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_flatten_on_a_real_venue_is_not_blocked_by_the_runs_last_bar(owner: PgPool) {
    let w = world(owner).await;
    bought(&w, 10).await;
    sqlx::query("UPDATE desk.run_clock SET bar = last_bar")
        .execute(&w.owner)
        .await
        .expect("end the clock");
    let api = role_pool(&w.owner, "desk_api").await;
    let preview = || async {
        storage::orders::preview_flatten(&api, w.tenant(), w.account(), None)
            .await
            .expect("preview")
    };
    let blocked = |p: &storage::orders::FlattenPlanDto| p.blocked_reasons.clone();
    // Simulator: unchanged.
    assert_eq!(
        blocked(&preview().await),
        vec!["Market is closed.".to_string()]
    );
    // The same position held at a real venue: accepted and queued.
    sqlx::query("UPDATE desk.order_intent SET gateway = 'alpaca_paper'")
        .execute(&w.owner)
        .await
        .expect("venue");
    let p = preview().await;
    assert!(blocked(&p).is_empty(), "{:?}", blocked(&p));
    let who = PrincipalCtx {
        tenant: w.tenant(),
        user: Some::<UserId>(w.seed.ids.user),
    };
    storage::orders::execute_flatten(
        &api,
        &who,
        w.account(),
        &p.plan_digest,
        "risk off",
        "flatten-r3",
    )
    .await
    .expect("flatten is queued");
    assert_eq!(
        w.text("SELECT gateway FROM desk.order_intent WHERE kind = 'flatten'")
            .await,
        "alpaca_paper"
    );
}
