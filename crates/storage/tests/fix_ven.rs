//! Fix wave batch VEN: writer fencing, lease takeover, fee correction keys, Alpaca binding.
#[path = "b1/support.rs"]
mod support;

use brokers::{BrokerFeeCorrection, BrokerFill};
use domain::enums::GatewayKind;
use execution::Side;
use sqlx::PgPool;
use storage::booking::BookOutcome;
use storage::lease::{try_acquire, Acquire};
use storage::testkit::second_tenant;
use storage::StorageError;
use support::*;

async fn ask(w: &World, worker: &str, gateway: GatewayKind) -> Acquire {
    try_acquire(
        &w.pool,
        w.tenant(),
        w.account(),
        World::ENV,
        worker,
        gateway,
    )
    .await
    .expect("lease")
}

async fn take(w: &World, worker: &str) -> i64 {
    match ask(w, worker, GatewayKind::Simulator).await {
        Acquire::Acquired(epoch) => epoch,
        busy => panic!("{busy:?}"),
    }
}

async fn expire(w: &World) {
    sqlx::query("UPDATE desk.account_writer_lease SET lease_expires_at = now() - interval '1 h'")
        .execute(&w.owner)
        .await
        .expect("expire");
}

fn fill(client: &str, id: &str) -> BrokerFill {
    BrokerFill {
        execution_id: id.into(),
        client_order_id: Some(client.into()),
        side: Side::Buy,
        qty: 16,
        price: dec("50.00"),
        fee: dec("0.00"),
        venue_time: at(12),
        raw_digest: "sha256:r".into(),
        symbol: Some("KITE".into()),
    }
}

fn correction(execution: &str, id: &str) -> BrokerFeeCorrection {
    BrokerFeeCorrection {
        execution_id: execution.into(),
        fee: dec("0.50"),
        correction_id: Some(id.into()),
        ..BrokerFeeCorrection::default()
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_unexpired_lease_cannot_be_stolen(owner: PgPool) {
    let w = world(owner).await;
    let first = take(&w, "a").await;
    let refused = ask(&w, "b", GatewayKind::Simulator).await;
    assert!(
        matches!(&refused, Acquire::Busy { owner, .. } if owner == "a"),
        "{refused:?}"
    );
    assert_eq!(w.epoch().await, first);
    let legacy = storage::lease::acquire(&w.pool, w.tenant(), w.account(), World::ENV, "b").await;
    assert!(
        matches!(&legacy, Err(StorageError::Conflict(m)) if m == "writer lease busy"),
        "{legacy:?}"
    );
    assert_eq!(w.epoch().await, first);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_owner_or_an_expired_lease_can_be_taken_and_records_the_gateway(owner: PgPool) {
    let w = world(owner).await;
    let first = take(&w, "a").await;
    let gateway = "SELECT gateway FROM desk.account_writer_lease";
    assert_eq!(w.text(gateway).await, "simulator");
    assert_eq!(take(&w, "a").await, first + 1);
    expire(&w).await;
    assert_eq!(
        ask(&w, "b", GatewayKind::AlpacaPaper).await,
        Acquire::Acquired(first + 2)
    );
    assert_eq!(w.text(gateway).await, "alpaca_paper");
    assert_eq!(
        w.text("SELECT owner_id FROM desk.account_writer_lease")
            .await,
        "b"
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_fenced_writer_books_nothing(owner: PgPool) {
    let w = world(owner).await;
    let run = w.run(2001, 12, "approved").await;
    let entry = w.entry(&run).await;
    let stale = take(&w, "a").await;
    expire(&w).await;
    let current = take(&w, "b").await;
    let cash = w.cash().await;
    let report = fill(&entry.client, "E1");
    let book = |epoch| {
        storage::booking::book_execution_fenced(
            &w.pool,
            w.tenant(),
            w.account(),
            World::ENV,
            &report,
            None,
            epoch,
        )
    };
    let refused = book(stale).await;
    assert!(matches!(refused, Err(StorageError::Fenced)), "{refused:?}");
    assert_eq!(w.count("SELECT count(*) FROM desk.execution").await, 0);
    assert_eq!(w.count("SELECT count(*) FROM desk.inbox").await, 0);
    assert_eq!(w.cash().await, cash);
    assert_eq!(book(current).await.unwrap(), BookOutcome::Booked);

    let late = correction("E1", "E1:fee:1");
    let refused =
        storage::booking::book_fee_correction_fenced(&w.pool, w.tenant(), run.id, &late, stale)
            .await;
    assert!(matches!(refused, Err(StorageError::Fenced)), "{refused:?}");
    let unattributed = correction("", "FEE-1");
    let refused = storage::booking::note_unattributed_fee_fenced(
        &w.pool,
        w.tenant(),
        w.account(),
        World::ENV,
        &unattributed,
        stale,
    )
    .await;
    assert!(matches!(refused, Err(StorageError::Fenced)), "{refused:?}");
    assert!(w.open_breaks().await.is_empty());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn corrections_are_deduplicated_by_their_id_not_their_amount(owner: PgPool) {
    let w = world(owner).await;
    let run = w.run(2001, 12, "approved").await;
    let entry = w.entry(&run).await;
    let epoch = take(&w, "a").await;
    storage::booking::book_execution_fenced(
        &w.pool,
        w.tenant(),
        w.account(),
        World::ENV,
        &fill(&entry.client, "E1"),
        None,
        epoch,
    )
    .await
    .unwrap();
    let before = (w.cash().await.0, w.allocation().await.0);
    for (id, booked) in [
        ("E1:fee:1", true),
        ("E1:fee:2", true),
        ("E1:fee:1", false),
        ("E1:fee:2", false),
    ] {
        let c = correction("E1", id);
        assert_eq!(
            storage::booking::book_fee_correction_fenced(&w.pool, w.tenant(), run.id, &c, epoch)
                .await
                .unwrap(),
            booked,
            "{id}"
        );
    }
    assert_eq!(w.cash().await.0, before.0 - dec("1.00"));
    assert_eq!(w.allocation().await.0, before.1 - dec("1.00"));
    assert!(
        w.open_breaks().await.is_empty(),
        "{:?}",
        w.open_breaks().await
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_unattributed_fee_is_flagged_once_and_an_unbooked_one_waits(owner: PgPool) {
    let w = world(owner).await;
    let epoch = take(&w, "a").await;
    let note = |c: BrokerFeeCorrection| {
        let w = &w;
        async move {
            storage::booking::note_unattributed_fee_fenced(
                &w.pool,
                w.tenant(),
                w.account(),
                World::ENV,
                &c,
                epoch,
            )
            .await
            .unwrap()
        }
    };
    // Its execution may still be booked later: leave it for the next sync.
    assert!(!note(correction("E9", "FEE-9")).await);
    assert!(w.open_breaks().await.is_empty());
    assert!(note(correction("", "FEE-1")).await);
    assert!(!note(correction("", "FEE-1")).await);
    assert_eq!(
        w.open_breaks().await,
        vec![("external_activity".into(), "warning".into())]
    );
    // Dispositioned, it stays dispositioned.
    sqlx::query("UPDATE desk.reconciliation_break SET status = 'resolved'")
        .execute(&w.owner)
        .await
        .unwrap();
    assert!(!note(correction("", "FEE-1")).await);
    assert!(w.open_breaks().await.is_empty());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_shared_fill_belongs_only_to_the_single_alpaca_binding(owner: PgPool) {
    let a = world(owner).await;
    let b = World {
        owner: a.owner.clone(),
        pool: a.pool.clone(),
        seed: second_tenant(&a.owner).await,
    };
    sqlx::query("UPDATE desk.account SET created_at = '2026-11-01T00:00:00Z'")
        .execute(&a.owner)
        .await
        .unwrap();
    // Both tenants route to an Alpaca paper connection naming a real broker account (seeded
    // `local:` placeholders bind nothing, FIX-EXEC2).
    sqlx::raw_sql(
        "UPDATE desk.broker_connection SET external_account_ref = 'PA-' || tenant_id::text
          WHERE broker = 'alpaca' AND environment = 'paper';
         UPDATE desk.broker_connection SET support_status = 'withdrawn' WHERE broker = 'simulator'",
    )
    .execute(&a.owner)
    .await
    .unwrap();
    let mut shared = fill("someone-else", "M1");
    shared.venue_time = at(12);
    let belongs = |w: &World| {
        let (pool, tenant, account, f) = (w.pool.clone(), w.tenant(), w.account(), shared.clone());
        async move {
            storage::booking::belongs_to_account(&pool, tenant, account, &f)
                .await
                .unwrap()
        }
    };
    // Two bindings: fail closed.
    let refused = storage::booking::alpaca_paper_binding(&a.pool).await;
    assert!(
        matches!(&refused, Err(StorageError::Conflict(m)) if m.contains("found 2")),
        "{refused:?}"
    );
    assert!(!belongs(&a).await && !belongs(&b).await);

    sqlx::query(
        "UPDATE desk.broker_connection SET support_status = 'withdrawn'
          WHERE tenant_id = $1 AND broker = 'alpaca'",
    )
    .bind(b.tenant().as_uuid())
    .execute(&a.owner)
    .await
    .unwrap();
    assert_eq!(
        storage::booking::alpaca_paper_binding(&a.pool)
            .await
            .unwrap(),
        (a.tenant(), a.account())
    );
    assert!(belongs(&a).await);
    assert!(!belongs(&b).await);
    // Even an order of its own does not make an unbound account a venue of the shared fill.
    let run = b.run(2001, 11, "approved").await;
    let entry = b.entry(&run).await;
    let own = fill(&entry.client, "M2");
    assert!(
        !storage::booking::belongs_to_account(&b.pool, b.tenant(), b.account(), &own)
            .await
            .unwrap()
    );

    sqlx::query("UPDATE desk.broker_connection SET support_status = 'withdrawn'")
        .execute(&a.owner)
        .await
        .unwrap();
    let none = storage::booking::alpaca_paper_binding(&a.pool).await;
    assert!(
        matches!(&none, Err(StorageError::Conflict(m)) if m.contains("found 0")),
        "{none:?}"
    );
}
