//! Firm review #4: `desk.fill_quality` gets one row per booked execution (modelled versus realized
//! price, signed slippage, filled fraction), exactly once, append-only, tenant scoped; the measured
//! slippage reader skips simulator fills and fills without a modelled price.
//! Writes use the `desk_worker` role.
#[path = "b1/support.rs"]
mod support;

use brokers::{BrokerFill, CommandOutcome};
use execution::Side;
use sqlx::PgPool;
use storage::booking::BookOutcome;
use storage::testkit::{role_pool, second_tenant};
use support::*;

fn fill(client: &str, id: &str, qty: i64, price: &str, bar: u32) -> BrokerFill {
    BrokerFill {
        execution_id: id.into(),
        client_order_id: Some(client.into()),
        side: Side::Buy,
        qty,
        price: dec(price),
        fee: dec("0.10"),
        venue_time: at(bar),
        raw_digest: "sha256:raw".into(),
        symbol: None,
    }
}

async fn book(w: &World, f: &BrokerFill) -> BookOutcome {
    storage::booking::book_execution(&w.pool, w.tenant(), w.account(), World::ENV, f, None)
        .await
        .expect("book")
}

/// An acknowledged 40 share entry limited at 50.05 (simulator).
async fn acknowledged(w: &World) -> Entry {
    let epoch = storage::lease::acquire(&w.pool, w.tenant(), w.account(), World::ENV, "w1")
        .await
        .expect("lease");
    let run = w.run(2001, 11, "approved").await;
    let entry = w.entry(&run).await;
    let claimed = storage::dispatch::claim_next(&w.pool, w.tenant(), w.account(), "w1", epoch)
        .await
        .expect("claim")
        .expect("entry claim");
    let outcome = CommandOutcome::Accepted {
        broker_order_id: "SIM-1".into(),
        native_status: "accepted".into(),
        response_digest: "sha256:r".into(),
    };
    storage::dispatch::record_outcome(&w.pool, w.tenant(), &claimed, &outcome)
        .await
        .expect("record");
    entry
}

async fn rows(w: &World) -> Vec<(String, String, String, String, String, String, String)> {
    sqlx::query_as(
        "SELECT source_key, kind || '/' || order_type, modelled_usd::text, realized_usd::text,
                slippage_bp::text, (fill_qty || '/' || intent_filled_qty || '/' || intent_qty),
                filled_fraction::text
           FROM desk.fill_quality ORDER BY venue_time",
    )
    .fetch_all(&w.owner)
    .await
    .expect("rows")
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn each_booked_fill_is_recorded_once_with_its_slippage_and_fraction(owner: PgPool) {
    let w = world(owner).await;
    let entry = acknowledged(&w).await;
    let first = fill(&entry.client, "E1", 16, "50.00", 12);
    assert_eq!(book(&w, &first).await, BookOutcome::Booked);
    assert_eq!(
        book(&w, &fill(&entry.client, "E2", 4, "50.05", 13)).await,
        BookOutcome::Booked
    );
    // Redelivered: a duplicate, never a second row.
    assert_eq!(book(&w, &first).await, BookOutcome::Duplicate);
    // Buy: (realized - limit) / limit x 10000; below the limit is negative (better than modelled).
    assert_eq!(
        rows(&w).await,
        vec![
            (
                "exec:E1".into(),
                "entry/limit".into(),
                "50.05000000".into(),
                "50.00000000".into(),
                "-9.99000999".into(),
                "16/16/40".into(),
                "0.40000000".into()
            ),
            (
                "exec:E2".into(),
                "entry/limit".into(),
                "50.05000000".into(),
                "50.05000000".into(),
                "0.00000000".into(),
                "4/20/40".into(),
                "0.50000000".into()
            ),
        ]
    );

    // Append-only for the app roles.
    for role in ["desk_worker", "desk_api"] {
        let pool = role_pool(&w.owner, role).await;
        let mut tx = storage::tx::scoped(&pool, w.tenant()).await.expect("tx");
        let refused = sqlx::query("UPDATE desk.fill_quality SET slippage_bp = 0")
            .execute(&mut *tx)
            .await;
        assert!(refused.is_err(), "{role} may update");
    }

    // Another tenant sees nothing.
    let other = second_tenant(&w.owner).await;
    let mut tx = storage::tx::scoped(&w.pool, other.ids.tenant)
        .await
        .expect("tx");
    let seen: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.fill_quality")
        .fetch_one(&mut *tx)
        .await
        .expect("count");
    assert_eq!(seen, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn measured_slippage_skips_simulator_fills(owner: PgPool) {
    let w = world(owner).await;
    let entry = acknowledged(&w).await;
    book(&w, &fill(&entry.client, "E1", 16, "50.00", 12)).await;
    book(&w, &fill(&entry.client, "E2", 4, "50.05", 13)).await;
    let measured = |w: &World| {
        let (pool, tenant, account) = (w.pool.clone(), w.tenant(), w.account());
        async move {
            let mut tx = storage::tx::scoped(&pool, tenant).await.expect("tx");
            storage::fill_quality::measured_slippage(&mut tx, account, World::ENV, "limit", 50)
                .await
                .expect("measured")
        }
    };
    // Simulator fills (fixture runs) never move the cost model.
    assert_eq!(measured(&w).await, None);
    // As venue fills (relabelled by the superuser only for this test): the mean of both.
    sqlx::query("UPDATE desk.fill_quality SET gateway = 'alpaca_paper'")
        .execute(&w.owner)
        .await
        .expect("relabel");
    let m = measured(&w).await.expect("measured");
    assert_eq!(m.fills, 2);
    assert_eq!(m.mean_bp.round_dp(6), dec("-4.995005"));
}
