//! Venue fees tied to no run: journalled once at account level, dated by the venue activity.
#[path = "b1/support.rs"]
mod support;

use brokers::{BrokerFeeCorrection, BrokerFill};
use chrono::{DateTime, Utc};
use domain::enums::GatewayKind;
use execution::Side;
use rust_decimal::Decimal;
use sqlx::PgPool;
use storage::lease::{try_acquire, Acquire};
use storage::StorageError;
use support::*;

const JOURNALS: &str = "SELECT count(*) FROM desk.journal_transaction
                         WHERE source_key LIKE 'venue_fee:%'";
const EXPENSE: &str = "SELECT COALESCE(SUM(amount), 0)::numeric(24,2)::text FROM desk.posting
                        WHERE ledger_account = 'expense:broker_fees'";
const UNBALANCED: &str = "SELECT count(*) FROM (SELECT journal_id FROM desk.posting
                           GROUP BY journal_id, currency HAVING SUM(amount) <> 0) x";

async fn opened(owner: PgPool) -> (World, i64) {
    let w = world(owner).await;
    // 2026-11-01 in New York, although already the 2nd in UTC.
    sqlx::query("UPDATE desk.account SET created_at = '2026-11-02T02:00:00Z'")
        .execute(&w.owner)
        .await
        .expect("opened");
    let epoch = match try_acquire(
        &w.pool,
        w.tenant(),
        w.account(),
        World::ENV,
        "a",
        GatewayKind::Simulator,
    )
    .await
    .expect("lease")
    {
        Acquire::Acquired(epoch) => epoch,
        busy => panic!("{busy:?}"),
    };
    (w, epoch)
}

/// An Alpaca activity id: the activity date, then a unique part.
fn activity(day: &str, n: u32) -> String {
    format!("{day}000000000::00000000-0000-4000-8000-{n:012}")
}

fn fee(execution: &str, id: &str, amount: &str) -> BrokerFeeCorrection {
    BrokerFeeCorrection {
        execution_id: execution.into(),
        fee: dec(amount),
        correction_id: Some(id.into()),
        ..BrokerFeeCorrection::default()
    }
}

async fn note(w: &World, epoch: i64, c: &BrokerFeeCorrection) -> bool {
    storage::booking::note_unattributed_fee_fenced(
        &w.pool,
        w.tenant(),
        w.account(),
        World::ENV,
        c,
        epoch,
    )
    .await
    .expect("note")
}

async fn balanced(w: &World) {
    let report = storage::reconcile::sweep(&w.pool, w.tenant(), w.account())
        .await
        .expect("sweep");
    assert!(report.balanced, "{report:?}");
    assert_eq!(report.cash_ledger, report.cash_account);
    assert_eq!(w.count(UNBALANCED).await, 0);
    assert!(
        w.open_breaks().await.is_empty(),
        "{:?}",
        w.open_breaks().await
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_fee_tied_to_no_execution_is_journalled_once(owner: PgPool) {
    let (w, epoch) = opened(owner).await;
    let before = w.cash().await.0;
    let allocation = w.allocation().await;
    let id = activity("20261120", 1);
    let c = fee("", &id, "0.02");
    assert!(note(&w, epoch, &c).await);
    assert!(!note(&w, epoch, &c).await);
    assert_eq!(w.cash().await.0, before - dec("0.02"));
    assert_eq!(w.allocation().await, allocation, "no mandate is charged");
    assert_eq!(w.count(JOURNALS).await, 1);
    assert_eq!(w.text(EXPENSE).await, "0.02");
    let (key, kind, at, run, mandate): (String, String, DateTime<Utc>, bool, bool) =
        sqlx::query_as(
            "SELECT source_key, kind, occurred_at, run_id IS NULL, mandate_id IS NULL
               FROM desk.journal_transaction WHERE source_key LIKE 'venue_fee:%'",
        )
        .fetch_one(&w.owner)
        .await
        .expect("journal");
    assert_eq!(key, format!("venue_fee:{}:{id}", w.account()));
    assert_eq!(kind, "fee");
    assert_eq!(at, "2026-11-20T12:00:00Z".parse::<DateTime<Utc>>().unwrap());
    assert!(run && mandate);
    let attributed: i64 = w
        .count(
            "SELECT count(*) FROM desk.posting
              WHERE ledger_account = 'expense:broker_fees' AND mandate_id IS NOT NULL",
        )
        .await;
    assert_eq!(attributed, 0);
    balanced(&w).await;
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_rebate_returns_cash(owner: PgPool) {
    let (w, epoch) = opened(owner).await;
    let before = w.cash().await.0;
    assert!(note(&w, epoch, &fee("", &activity("20261120", 2), "-0.30")).await);
    assert_eq!(w.cash().await.0, before + dec("0.30"));
    assert_eq!(w.text(EXPENSE).await, "-0.30");
    balanced(&w).await;
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_fee_dated_before_the_account_is_part_of_the_opening_cash(owner: PgPool) {
    let (w, epoch) = opened(owner).await;
    let before = w.cash().await.0;
    let c = fee("", &activity("20261031", 3), "0.02");
    assert!(!note(&w, epoch, &c).await);
    assert!(!note(&w, epoch, &c).await);
    assert_eq!(w.cash().await.0, before);
    assert_eq!(w.count(JOURNALS).await, 0);
    balanced(&w).await;
}

/// A date alone cannot place a fee before or after the opening on the opening day itself.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_opening_day_or_undated_fee_is_only_flagged(owner: PgPool) {
    let (w, epoch) = opened(owner).await;
    let before = w.cash().await.0;
    for id in [activity("20261101", 4), "FEE-1".into()] {
        assert!(note(&w, epoch, &fee("", &id, "0.02")).await);
        assert!(!note(&w, epoch, &fee("", &id, "0.02")).await);
    }
    assert_eq!(w.cash().await.0, before);
    assert_eq!(w.count(JOURNALS).await, 0);
    assert_eq!(w.open_breaks().await.len(), 2);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_fee_flagged_earlier_is_journalled_and_its_break_resolves(owner: PgPool) {
    let (w, epoch) = opened(owner).await;
    let before = w.cash().await.0;
    let id = activity("20261120", 5);
    // What the previous version left behind.
    let key = format!("{}:fee:{id}", w.account());
    sqlx::query(
        "INSERT INTO desk.inbox (tenant_id, consumer, message_key, payload_digest, disposition)
         VALUES ($1, 'broker.fee_corrections', $2, 'sha256:old', '{\"outcome\":\"unattributed\"}')",
    )
    .bind(w.tenant().as_uuid())
    .bind(&key)
    .execute(&w.owner)
    .await
    .expect("inbox");
    sqlx::query(
        "INSERT INTO desk.reconciliation_break
           (tenant_id, break_id, account_id, environment, kind, severity, details)
         VALUES ($1, gen_random_uuid(), $2, 'paper', 'external_activity', 'warning',
                 jsonb_build_object('ref', $3::text))",
    )
    .bind(w.tenant().as_uuid())
    .bind(w.account().as_uuid())
    .bind(&key)
    .execute(&w.owner)
    .await
    .expect("break");
    let c = fee("", &id, "0.02");
    assert!(note(&w, epoch, &c).await);
    assert!(!note(&w, epoch, &c).await);
    assert_eq!(w.cash().await.0, before - dec("0.02"));
    balanced(&w).await;
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_fee_of_an_external_execution_is_charged_to_the_account(owner: PgPool) {
    let (w, epoch) = opened(owner).await;
    let external = BrokerFill {
        execution_id: "M1".into(),
        client_order_id: Some("manual".into()),
        side: Side::Buy,
        qty: 3,
        price: dec("40.00"),
        fee: Decimal::ZERO,
        venue_time: at(12),
        raw_digest: "sha256:r".into(),
        symbol: Some("KITE".into()),
    };
    storage::booking::book_execution_fenced(
        &w.pool,
        w.tenant(),
        w.account(),
        World::ENV,
        &external,
        None,
        epoch,
    )
    .await
    .expect("external");
    let before = w.cash().await.0;
    let c = fee("M1", &activity("20261120", 6), "0.02");
    assert!(note(&w, epoch, &c).await);
    assert!(!note(&w, epoch, &c).await);
    assert_eq!(w.cash().await.0, before - dec("0.02"));
    assert_eq!(w.count(JOURNALS).await, 1);
}

/// The venue may name the execution of an activity in one listing and not in another.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_activity_is_counted_once_however_it_is_listed(owner: PgPool) {
    let (w, epoch) = opened(owner).await;
    let run = w.run(2001, 12, "approved").await;
    let entry = w.entry(&run).await;
    let fill = BrokerFill {
        execution_id: "E1".into(),
        client_order_id: Some(entry.client.clone()),
        side: Side::Buy,
        qty: 16,
        price: dec("50.00"),
        fee: Decimal::ZERO,
        venue_time: at(12),
        raw_digest: "sha256:r".into(),
        symbol: Some("KITE".into()),
    };
    storage::booking::book_execution_fenced(
        &w.pool,
        w.tenant(),
        w.account(),
        World::ENV,
        &fill,
        None,
        epoch,
    )
    .await
    .expect("fill");
    let before = w.cash().await.0;
    let attributed = |c: BrokerFeeCorrection| {
        let w = &w;
        async move {
            storage::booking::book_fee_correction_fenced(&w.pool, w.tenant(), run.id, &c, epoch)
                .await
                .expect("attributed")
        }
    };

    // Attributed first.
    let first = activity("20261120", 7);
    assert!(attributed(fee("E1", &first, "0.50")).await);
    assert!(!note(&w, epoch, &fee("", &first, "0.50")).await);
    assert_eq!(w.cash().await.0, before - dec("0.50"));
    assert_eq!(w.count(JOURNALS).await, 0);

    // Unattributed first.
    let second = activity("20261120", 8);
    assert!(note(&w, epoch, &fee("", &second, "0.25")).await);
    assert!(!attributed(fee("E1", &second, "0.25")).await);
    assert_eq!(w.cash().await.0, before - dec("0.75"));
    assert_eq!(w.count(JOURNALS).await, 1);
    assert_eq!(w.text(EXPENSE).await, "0.75");
    balanced(&w).await;
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_fenced_writer_journals_no_fee(owner: PgPool) {
    let (w, epoch) = opened(owner).await;
    let before = w.cash().await.0;
    let refused = storage::booking::note_unattributed_fee_fenced(
        &w.pool,
        w.tenant(),
        w.account(),
        World::ENV,
        &fee("", &activity("20261120", 9), "0.02"),
        epoch - 1,
    )
    .await;
    assert!(matches!(refused, Err(StorageError::Fenced)), "{refused:?}");
    assert_eq!(w.cash().await.0, before);
    assert_eq!(w.count(JOURNALS).await, 0);
}
