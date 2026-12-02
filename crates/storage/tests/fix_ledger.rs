//! Round 3, reviewer R-C: lots are matched to their own run first (1), a fill that fails its
//! booking checks still moves the ledger's cash (3), a fee on the opening day is booked when it is
//! dated after the account opened (5), and the books that must be append-only are (6).
//! Writes use the `desk_worker` role.
#[path = "b1/support.rs"]
mod support;

use brokers::{BrokerFeeCorrection, BrokerFill, CommandOutcome};
use domain::ids::RunId;
use execution::Side;
use ledger::ExecutionFact;
use sqlx::PgPool;
use storage::booking::BookOutcome;
use storage::StorageError;
use support::*;

const KITE: &str = "SYN:KITE";

async fn post(w: &World, run: RunId, id: &str, side: Side, qty: i64, price: &str, bar: u32) {
    let mut tx = storage::tx::scoped(&w.pool, w.tenant()).await.expect("tx");
    storage::ledger::post_execution(
        &mut tx,
        w.tenant(),
        w.account(),
        World::ENV,
        &ExecutionFact {
            execution_id: id.into(),
            instrument_id: KITE.into(),
            side,
            qty,
            price: dec(price),
            fee: dec("0"),
            at: at(bar),
            mandate_id: w.seed.ids.mandate,
            run_id: Some(run),
        },
    )
    .await
    .expect("post");
    tx.commit().await.expect("commit");
}

/// `(opening execution of the lot, quantity, realized)` of what the sell `id` closed.
async fn closed(w: &World, id: &str) -> Vec<(String, i64, String)> {
    sqlx::query_as(
        "SELECT l.open_execution_id, m.quantity, m.realized_usd::numeric(24,2)::text
           FROM desk.lot_match m JOIN desk.lot l USING (tenant_id, lot_id)
          WHERE m.close_execution_id = $1 ORDER BY l.opened_at",
    )
    .bind(id)
    .fetch_all(&w.owner)
    .await
    .expect("matches")
}

// ---- R-C 1 ---------------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_sell_closes_the_lots_of_its_own_run_first(owner: PgPool) {
    let w = world(owner).await;
    let (a, b) = (w.run(2001, 12, "").await, w.run(2002, 12, "").await);
    post(&w, a.id, "A1", Side::Buy, 10, "50.00", 1).await;
    post(&w, b.id, "B1", Side::Buy, 10, "60.00", 2).await;
    // Run B sells: its own lot, not the older lot of run A.
    post(&w, b.id, "XB", Side::Sell, 10, "70.00", 3).await;
    assert_eq!(
        closed(&w, "XB").await,
        vec![("B1".into(), 10, "100.00".into())]
    );
    post(&w, a.id, "XA", Side::Sell, 10, "40.00", 4).await;
    assert_eq!(
        closed(&w, "XA").await,
        vec![("A1".into(), 10, "-100.00".into())]
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_sell_beyond_its_own_lots_falls_back_to_the_mandate_fifo(owner: PgPool) {
    let w = world(owner).await;
    let (a, b) = (w.run(2001, 12, "").await, w.run(2002, 12, "").await);
    post(&w, a.id, "A1", Side::Buy, 10, "50.00", 1).await;
    post(&w, b.id, "B1", Side::Buy, 4, "60.00", 2).await;
    post(&w, b.id, "XB", Side::Sell, 6, "70.00", 3).await;
    assert_eq!(
        closed(&w, "XB").await,
        vec![
            ("A1".into(), 2, "40.00".into()),
            ("B1".into(), 4, "40.00".into())
        ]
    );
}

// ---- R-C 3 ---------------------------------------------------------------------------------------

fn fill(client: &str, id: &str, side: Side, qty: i64, price: &str, bar: u32) -> BrokerFill {
    BrokerFill {
        execution_id: id.into(),
        client_order_id: Some(client.into()),
        side,
        qty,
        price: dec(price),
        fee: dec("0.10"),
        venue_time: at(bar),
        raw_digest: "sha256:raw".into(),
        symbol: None,
    }
}

async fn book(w: &World, f: &BrokerFill) -> Result<BookOutcome, StorageError> {
    storage::booking::book_execution(&w.pool, w.tenant(), w.account(), World::ENV, f, None).await
}

async fn acknowledged(w: &World, number: u32) -> Entry {
    let epoch = storage::lease::acquire(&w.pool, w.tenant(), w.account(), World::ENV, "w1")
        .await
        .expect("lease");
    let run = w.run(number, 11, "approved").await;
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

async fn balanced(w: &World) {
    let report = storage::reconcile::sweep(&w.pool, w.tenant(), w.account())
        .await
        .expect("sweep");
    assert!(report.balanced, "{report:?}");
    assert_eq!(report.cash_ledger, report.cash_account);
    let unbalanced = w
        .count(
            "SELECT count(*) FROM (SELECT journal_id FROM desk.posting
              GROUP BY journal_id, currency HAVING SUM(amount) <> 0) x",
        )
        .await;
    assert_eq!(unbalanced, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_quarantined_fill_still_moves_the_ledger_cash(owner: PgPool) {
    let w = world(owner).await;
    let entry = acknowledged(&w, 2001).await;
    let before = w.cash().await.0;
    // 41 shares on a 40 share order: an overfill.
    let over = fill(&entry.client, "E9", Side::Buy, 41, "50.00", 12);
    assert_eq!(book(&w, &over).await.expect("book"), BookOutcome::Conflict);
    // The venue moved 41 x 50.00 + 0.10 of real cash.
    assert_eq!(w.cash().await.0, before - dec("2050.10"));
    assert_eq!(
        w.count("SELECT count(*) FROM desk.journal_transaction WHERE kind = 'external_activity'")
            .await,
        1
    );
    assert_eq!(w.count("SELECT count(*) FROM desk.execution").await, 0);
    assert!(w
        .open_breaks()
        .await
        .contains(&("position_mismatch".into(), "critical".into())));
    balanced(&w).await;
    // Offered again: a duplicate, never journalled twice.
    assert_eq!(book(&w, &over).await.expect("book"), BookOutcome::Duplicate);
    assert_eq!(
        w.count("SELECT count(*) FROM desk.journal_transaction WHERE kind = 'external_activity'")
            .await,
        1
    );
    assert_eq!(w.cash().await.0, before - dec("2050.10"));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_oversold_fill_is_journalled_and_a_sell_before_its_episode_waits(owner: PgPool) {
    let w = world(owner).await;
    let entry = acknowledged(&w, 2001).await;
    // No episode yet: nothing is received or booked, so the next sync offers it again.
    let early = fill(&entry.client, "S1", Side::Sell, 5, "50.00", 12);
    let refused = book(&w, &early).await;
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(w.count("SELECT count(*) FROM desk.inbox").await, 0);
    assert_eq!(
        w.count("SELECT count(*) FROM desk.journal_transaction")
            .await,
        0
    );
    // The entry fills and the episode opens: a sell beyond what is held is quarantined, with cash.
    let entry_fill = fill(&entry.client, "E1", Side::Buy, 40, "50.00", 13);
    assert_eq!(
        book(&w, &entry_fill).await.expect("book"),
        BookOutcome::Booked
    );
    let before = w.cash().await.0;
    let oversold = fill(&entry.client, "S2", Side::Sell, 50, "51.00", 14);
    assert_eq!(
        book(&w, &oversold).await.expect("book"),
        BookOutcome::Conflict
    );
    assert_eq!(w.cash().await.0, before + dec("2550.00") - dec("0.10"));
    balanced(&w).await;
}

// ---- R-C 5 ---------------------------------------------------------------------------------------

fn fee(id: &str, amount: &str) -> BrokerFeeCorrection {
    BrokerFeeCorrection {
        execution_id: String::new(),
        fee: dec(amount),
        correction_id: Some(id.into()),
        ..BrokerFeeCorrection::default()
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_opening_day_fee_dated_after_the_opening_is_booked(owner: PgPool) {
    let w = world(owner).await;
    // Opened at 12:00 UTC on 2026-11-01 = 07:00 EST (the 1st in New York too). Activity ids carry
    // New York wall time (Fix2: NEEDS VERIFICATION against the real API).
    sqlx::query("UPDATE desk.account SET created_at = '2026-11-01T12:00:00Z'")
        .execute(&w.owner)
        .await
        .expect("opened");
    let epoch = storage::lease::acquire(&w.pool, w.tenant(), w.account(), World::ENV, "a")
        .await
        .expect("lease");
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
            .expect("note")
        }
    };
    let before = w.cash().await.0;
    // Before the opening instant: part of the opening cash, still flagged.
    let early = fee(
        "20261101060000000::00000000-0000-4000-8000-000000000001",
        "0.02",
    );
    assert!(note(early).await);
    assert_eq!(w.cash().await.0, before);
    // After it: booked, once.
    let late = fee(
        "20261101100000000::00000000-0000-4000-8000-000000000002",
        "0.03",
    );
    assert!(note(late.clone()).await);
    assert!(!note(late).await);
    assert_eq!(w.cash().await.0, before - dec("0.03"));
    assert_eq!(
        w.count(
            "SELECT count(*) FROM desk.journal_transaction WHERE source_key LIKE 'venue_fee:%'"
        )
        .await,
        1
    );
    balanced(&w).await;
}

// ---- R-C 6 ---------------------------------------------------------------------------------------

async fn rejected(w: &World, sql: &str) {
    let mut tx = storage::tx::scoped(&w.pool, w.tenant()).await.expect("tx");
    let result = sqlx::query(sql).execute(&mut *tx).await;
    let error = result.expect_err(sql).to_string();
    assert!(error.contains("permission denied"), "{sql}: {error}");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_books_that_must_be_append_only_refuse_updates(owner: PgPool) {
    let w = world(owner).await;
    for sql in [
        "UPDATE desk.receipt_revision SET status = status",
        "UPDATE desk.execution SET status = status",
        "UPDATE desk.approval SET disposition = disposition",
        "UPDATE desk.inbox SET disposition = disposition",
        // A dispatch attempt keeps its identity and only records its outcome.
        "UPDATE desk.dispatch_attempt SET worker_id = worker_id",
        "UPDATE desk.dispatch_attempt SET client_order_id = client_order_id",
    ] {
        rejected(&w, sql).await;
    }
    // Its outcome fields are the one thing it may still change.
    acknowledged(&w, 2001).await;
    let mut tx = storage::tx::scoped(&w.pool, w.tenant()).await.expect("tx");
    sqlx::query("UPDATE desk.dispatch_attempt SET outcome = outcome, completed_at = now()")
        .execute(&mut *tx)
        .await
        .expect("outcome");
}
