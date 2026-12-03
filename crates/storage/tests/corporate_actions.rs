//! Overnight paper N-C: `desk.corporate_action` / `desk.corporate_action_read` (migration 0039) as
//! the worker and API roles, never the superuser. Owner decision ON-1: never hold through an
//! ex-date; an unread symbol fails closed. The Alpaca corporate-actions path was never exercised
//! against the real service.
use brokers::alpaca_corporate_actions::CorporateAction;
use chrono::{DateTime, NaiveDate, Utc};
use domain::enums::{CorporateActionKind as K, GateCode};
use sqlx::PgPool;
use storage::corporate_actions::{entry_gate, ex_date_on, record_read};
use storage::testkit::{role_pool, second_tenant, seeded};
use storage::tx;

fn d(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

fn at(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

fn action(symbol: &str, kind: K, ex: &str) -> CorporateAction {
    CorporateAction {
        symbol: symbol.into(),
        kind,
        ex_date: d(ex),
    }
}

fn syms(s: &[&str]) -> Vec<String> {
    s.iter().map(|s| s.to_string()).collect()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_read_gates_entries_and_unknown_fails_closed(owner: PgPool) {
    let a = seeded(&owner).await;
    let b = second_tenant(&owner).await;
    let connection = a.ids.connections[1];
    let worker = role_pool(&owner, "desk_worker").await;
    let api = role_pool(&owner, "desk_api").await;
    let actions = [
        action("AAPL", K::CashDividend, "2026-12-10"),
        action("AAPL", K::Merger, "2026-12-17"),
    ];
    // 2026-12-04T03:00Z is 2026-12-03 22:00 in New York: the read is of the 3rd.
    let read_at = at("2026-12-04T03:00:00Z");

    let mut t = tx::scoped(&worker, a.ids.tenant).await.unwrap();
    let symbols = syms(&["AAPL", "SPY"]);
    assert_eq!(
        record_read(&mut t, connection, &symbols, read_at, &actions)
            .await
            .unwrap(),
        2
    );
    // A second read the same day stores nothing new (append-only, no update).
    assert_eq!(
        record_read(&mut t, connection, &symbols, read_at, &actions)
            .await
            .unwrap(),
        0
    );
    t.commit().await.unwrap();

    let mut t = tx::scoped_read(&api, a.ids.tenant).await.unwrap();
    let gate = |symbol: &'static str, today: &'static str, through: &'static str| {
        (symbol, d(today), d(through))
    };
    for ((symbol, today, through), want) in [
        // Read today, ex-date inside the hold plus one session.
        (
            gate("AAPL", "2026-12-03", "2026-12-10"),
            Some(GateCode::CorporateAction),
        ),
        // Read today, the ex-date is after the hold.
        (gate("AAPL", "2026-12-03", "2026-12-09"), None),
        // Read today, nothing announced: a clean read.
        (gate("SPY", "2026-12-03", "2026-12-31"), None),
        // Not read today (the read was the day before): unknown fails closed.
        (
            gate("SPY", "2026-12-04", "2026-12-05"),
            Some(GateCode::CorporateAction),
        ),
        // Never read at all.
        (
            gate("QQQ", "2026-12-03", "2026-12-05"),
            Some(GateCode::CorporateAction),
        ),
    ] {
        assert_eq!(
            entry_gate(&mut t, connection, symbol, today, through)
                .await
                .unwrap(),
            want,
            "{symbol} {today}..{through}"
        );
    }
    assert_eq!(
        ex_date_on(&mut t, connection, "AAPL", d("2026-12-17"))
            .await
            .unwrap(),
        vec![action("AAPL", K::Merger, "2026-12-17")]
    );
    assert!(ex_date_on(&mut t, connection, "AAPL", d("2026-12-11"))
        .await
        .unwrap()
        .is_empty());
    t.commit().await.unwrap();

    // The API role cannot write.
    let mut t = tx::scoped(&api, a.ids.tenant).await.unwrap();
    assert!(
        record_read(&mut t, connection, &syms(&["MSFT"]), read_at, &[])
            .await
            .is_err()
    );
    drop(t);

    // Another tenant sees no read and no action, even for the same connection id.
    let mut t = tx::scoped_read(&worker, b.ids.tenant).await.unwrap();
    assert_eq!(
        entry_gate(&mut t, connection, "SPY", d("2026-12-03"), d("2026-12-31"))
            .await
            .unwrap(),
        Some(GateCode::CorporateAction)
    );
    assert!(ex_date_on(&mut t, connection, "AAPL", d("2026-12-17"))
        .await
        .unwrap()
        .is_empty());
    t.commit().await.unwrap();
}
