//! Finding edge SW1: `desk.calibration_bar_daily` as the worker and API roles (never the superuser).
use chrono::{DateTime, Utc};
use market::source::MarketBar;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use storage::daily_bars;
use storage::testkit::{role_pool, second_tenant, seeded};
use storage::tx;

fn bar(symbol: &str, t: &str) -> MarketBar {
    let t: DateTime<Utc> = t.parse().unwrap();
    MarketBar {
        symbol: symbol.into(),
        start: t,
        open: dec!(100.5),
        high: dec!(101),
        low: dec!(99.75),
        close: dec!(100.25),
        volume: dec!(1234567),
        trade_count: None,
        vwap: None,
        received_at: t,
        feed: "iex".into(),
    }
}

fn d(s: &str) -> chrono::NaiveDate {
    s.parse().unwrap()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn worker_stores_once_api_reads_and_another_tenant_sees_nothing(owner: PgPool) {
    let a = seeded(&owner).await;
    let b = second_tenant(&owner).await;
    let connection = a.ids.connections[1];
    let worker = role_pool(&owner, "desk_worker").await;
    let api = role_pool(&owner, "desk_api").await;
    // New York midnight stamps: the session date is the UTC date.
    let bars = [
        bar("SPY", "2026-11-30T05:00:00Z"),
        bar("SPY", "2026-12-01T05:00:00Z"),
        bar("XLK", "2026-12-01T05:00:00Z"),
    ];

    let mut t = tx::scoped(&worker, a.ids.tenant).await.unwrap();
    assert_eq!(
        daily_bars::record(&mut t, connection, &bars).await.unwrap(),
        3
    );
    assert_eq!(
        daily_bars::record(&mut t, connection, &bars).await.unwrap(),
        0
    );
    t.commit().await.unwrap();

    let mut t = tx::scoped_read(&api, a.ids.tenant).await.unwrap();
    let spy = daily_bars::between(
        &mut t,
        connection,
        "SPY",
        "iex",
        d("2026-11-01"),
        d("2026-12-01"),
    )
    .await
    .unwrap();
    t.commit().await.unwrap();
    assert_eq!(spy.len(), 2);
    assert_eq!(spy[1].start.date_naive(), d("2026-12-01"));
    assert_eq!(
        (spy[1].bar, spy[1].close, spy[1].volume),
        (1, dec!(100.25), 1234567)
    );

    // The API role cannot write.
    let mut t = tx::scoped(&api, a.ids.tenant).await.unwrap();
    assert!(daily_bars::record(&mut t, connection, &bars[..1])
        .await
        .is_err());
    drop(t);

    // Another tenant sees no rows, even for the same connection id.
    let mut t = tx::scoped_read(&worker, b.ids.tenant).await.unwrap();
    let none = daily_bars::between(
        &mut t,
        connection,
        "SPY",
        "iex",
        d("2026-11-01"),
        d("2026-12-31"),
    )
    .await
    .unwrap();
    t.commit().await.unwrap();
    assert!(none.is_empty());
}
