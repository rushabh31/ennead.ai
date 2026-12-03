//! Finding edge slice C: `desk.spread_sample` storage (design 3.1, TDD note C). Handlers run as
//! `desk_worker` / `desk_api`, never the superuser; the owner pool only seeds and inserts quotes.
use calibration::cost::{SampleSource, SpreadSample};
use chrono::{DateTime, NaiveDate, Utc};
use domain::ids::ConnectionId;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use storage::spread::{self, SpreadSampleRow};
use storage::testkit::{role_pool, second_tenant, seeded};
use storage::tx;

fn day(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

fn at(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

fn row(
    symbol: &str,
    session: &str,
    instant_min: u16,
    bp: Decimal,
    source: &str,
) -> SpreadSampleRow {
    SpreadSampleRow {
        symbol: symbol.into(),
        session_date: day(session),
        instant_min,
        sampled_at: at("2026-11-20T14:35:00Z"),
        half_spread_bp: bp,
        quotes: 7,
        source: source.into(),
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_worker_records_once_and_the_api_reads_by_session(owner: PgPool) {
    let t = seeded(&owner).await;
    let worker = role_pool(&owner, "desk_worker").await;
    let api = role_pool(&owner, "desk_api").await;
    let conn: ConnectionId = t.ids.connections[1];
    let rows = vec![
        row("AAPL", "2026-11-19", 575, dec!(1.25), "history"),
        row("AAPL", "2026-11-20", 720, dec!(0.5), "history"),
        row("AAPL", "2026-11-21", 575, dec!(9), "history"), // outside the read range
        row("MSFT", "2026-11-20", 575, dec!(7), "history"),
    ];

    let mut w = tx::scoped(&worker, t.ids.tenant).await.unwrap();
    assert_eq!(
        spread::record_samples(&mut w, conn, "iex", &rows)
            .await
            .unwrap(),
        4
    );
    // idempotent on the key: a second write stores nothing and keeps the first value
    let again = vec![row("AAPL", "2026-11-19", 575, dec!(99), "history")];
    assert_eq!(
        spread::record_samples(&mut w, conn, "iex", &again)
            .await
            .unwrap(),
        0
    );
    // the same instant on another feed is another row
    let sip = vec![row("AAPL", "2026-11-20", 630, dec!(0.75), "history")];
    assert_eq!(
        spread::record_samples(&mut w, conn, "sip", &sip)
            .await
            .unwrap(),
        1
    );
    let stored = vec![row("AAPL", "2026-11-20", 900, dec!(2), "stored")];
    assert_eq!(
        spread::record_samples(&mut w, conn, "iex", &stored)
            .await
            .unwrap(),
        1
    );
    w.commit().await.unwrap();

    let mut r = tx::scoped(&api, t.ids.tenant).await.unwrap();
    let got = spread::samples(&mut r, conn, "AAPL", day("2026-11-19"), day("2026-11-20"))
        .await
        .unwrap();
    let s = |session: &str, instant_min: u16, bp: Decimal, source: SampleSource| SpreadSample {
        session: day(session),
        instant_min,
        half_spread_bp: bp,
        source,
    };
    assert_eq!(
        got,
        vec![
            s("2026-11-19", 575, dec!(1.25), SampleSource::HistoryIex),
            s("2026-11-20", 630, dec!(0.75), SampleSource::HistorySip),
            s("2026-11-20", 720, dec!(0.5), SampleSource::HistoryIex),
            s("2026-11-20", 900, dec!(2), SampleSource::StoredIex),
        ]
    );
    // the API cannot write
    assert!(spread::record_samples(&mut r, conn, "iex", &rows)
        .await
        .is_err());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn another_tenant_sees_no_rows(owner: PgPool) {
    let t = seeded(&owner).await;
    let b = second_tenant(&owner).await;
    let worker = role_pool(&owner, "desk_worker").await;
    let api = role_pool(&owner, "desk_api").await;
    let conn = t.ids.connections[1];
    let mut w = tx::scoped(&worker, t.ids.tenant).await.unwrap();
    let rows = vec![row("AAPL", "2026-11-20", 575, dec!(1), "history")];
    spread::record_samples(&mut w, conn, "iex", &rows)
        .await
        .unwrap();
    w.commit().await.unwrap();

    for pool in [&api, &worker] {
        let mut r = tx::scoped(pool, b.ids.tenant).await.unwrap();
        let got = spread::samples(&mut r, conn, "AAPL", day("2026-11-01"), day("2026-11-30"))
            .await
            .unwrap();
        assert!(got.is_empty());
    }
    // B cannot write rows for A's connection
    let mut w = tx::scoped(&worker, b.ids.tenant).await.unwrap();
    assert!(spread::record_samples(&mut w, conn, "iex", &rows)
        .await
        .is_err());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn stored_quotes_give_the_lower_median_per_instant(owner: PgPool) {
    let t = seeded(&owner).await;
    let worker = role_pool(&owner, "desk_worker").await;
    let conn = t.ids.connections[1];
    let quote = |ts: &str, bid: Decimal, ask: Decimal, feed: &str, executable: bool| {
        let owner = owner.clone();
        let (ts, feed) = (at(ts), feed.to_owned());
        async move {
            sqlx::query(
                "INSERT INTO desk.market_observation (tenant_id, connection_id, symbol, kind,
                    venue_ts, received_at, feed, bid, ask, bid_size, ask_size, executable)
                 VALUES ($1,$2,'AAPL','quote',$3,$3,$4,$5,$6,100,100,$7)",
            )
            .bind(t.ids.tenant.as_uuid())
            .bind(conn.as_uuid())
            .bind(ts)
            .bind(feed)
            .bind(bid)
            .bind(ask)
            .bind(executable)
            .execute(&owner)
            .await
            .unwrap();
        }
    };
    // 2026-11-20 is a Friday in EST: 09:35 New York = 14:35Z. Half spreads 1, 2, 3, 4 bp.
    quote(
        "2026-11-20T14:35:00Z",
        dec!(99.99),
        dec!(100.01),
        "iex",
        true,
    )
    .await;
    quote(
        "2026-11-20T14:35:10Z",
        dec!(99.98),
        dec!(100.02),
        "iex",
        true,
    )
    .await;
    quote(
        "2026-11-20T14:35:20Z",
        dec!(99.97),
        dec!(100.03),
        "iex",
        true,
    )
    .await;
    quote(
        "2026-11-20T14:35:59Z",
        dec!(99.96),
        dec!(100.04),
        "iex",
        true,
    )
    .await;
    // excluded: before the window, at T + 60 s, locked, not executable, another feed
    quote("2026-11-20T14:34:59Z", dec!(90), dec!(110), "iex", true).await;
    quote("2026-11-20T14:36:00Z", dec!(90), dec!(110), "iex", true).await;
    quote("2026-11-20T14:35:30Z", dec!(100), dec!(100), "iex", true).await;
    quote("2026-11-20T14:35:31Z", dec!(101), dec!(100), "iex", false).await;
    quote("2026-11-20T14:35:32Z", dec!(90), dec!(110), "sip", true).await;
    // 12:00 New York = 17:00Z: one quote, half spread 5 bp
    quote(
        "2026-11-20T17:00:30Z",
        dec!(99.95),
        dec!(100.05),
        "iex",
        true,
    )
    .await;
    // a minute that is not a sample instant
    quote("2026-11-20T16:00:00Z", dec!(90), dec!(110), "iex", true).await;
    // outside [from, to]
    quote("2026-11-23T14:35:00Z", dec!(90), dec!(110), "iex", true).await;

    let mut r = tx::scoped(&worker, t.ids.tenant).await.unwrap();
    let got =
        spread::stored_quote_samples(&mut r, conn, "AAPL", day("2026-11-19"), day("2026-11-22"))
            .await
            .unwrap();
    assert_eq!(
        got,
        vec![
            SpreadSample {
                session: day("2026-11-20"),
                instant_min: 575,
                half_spread_bp: dec!(2),
                source: SampleSource::StoredIex,
            },
            SpreadSample {
                session: day("2026-11-20"),
                instant_min: 720,
                half_spread_bp: dec!(5),
                source: SampleSource::StoredIex,
            },
        ]
    );
    assert!(spread::stored_quote_samples(
        &mut r,
        conn,
        "MSFT",
        day("2026-11-19"),
        day("2026-11-22")
    )
    .await
    .unwrap()
    .is_empty());
}
