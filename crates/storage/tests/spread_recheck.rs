//! Intraday spread re-check (spec 2026-12-04-intraday-spread-recheck-design): the append-only
//! `desk.discovery_spread_recheck` rows. Handlers run as `desk_worker` / `desk_api`; the owner pool
//! only seeds.
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use storage::discovery::{self as disc, RecheckRow};
use storage::testkit::{role_pool, second_tenant, seeded};
use storage::tx;

fn day(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

fn at(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

fn row(symbol: &str, spread: Option<Decimal>, passed: bool) -> RecheckRow {
    RecheckRow {
        symbol: symbol.into(),
        spread_bp: spread,
        samples: if spread.is_some() { 12 } else { 3 },
        passed,
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn rechecks_are_append_only_tenant_scoped_and_the_scan_reads_the_newest_of_the_last_day(
    owner: PgPool,
) {
    let t = seeded(&owner).await;
    let worker = role_pool(&owner, "desk_worker").await;
    let api = role_pool(&owner, "desk_api").await;
    let c = t.ids.connections[1];
    let tenant = t.ids.tenant;

    let mut w = tx::scoped(&worker, tenant).await.unwrap();
    // Monday: AAA tight at 10:30 then wide at 14:30 (newest wins: not lifted); BBB tight; CCC no data.
    let mon = day("2026-11-30");
    disc::record_rechecks(
        &mut w,
        c,
        mon,
        630,
        at("2026-11-30T15:30:00Z"),
        &[
            row("AAA", Some(dec!(8)), true),
            row("BBB", Some(dec!(40)), false),
        ],
    )
    .await
    .unwrap();
    disc::record_rechecks(
        &mut w,
        c,
        mon,
        870,
        at("2026-11-30T19:30:00Z"),
        &[
            row("AAA", Some(dec!(30)), false),
            row("BBB", Some(dec!(6)), true),
            row("CCC", None, false),
        ],
    )
    .await
    .unwrap();
    // A repeated slot keeps the first rows.
    let again = disc::record_rechecks(
        &mut w,
        c,
        mon,
        870,
        at("2026-11-30T19:31:00Z"),
        &[row("BBB", Some(dec!(99)), false)],
    )
    .await
    .unwrap();
    assert_eq!(again, 0);
    // An older day is never read once a newer one exists.
    disc::record_rechecks(
        &mut w,
        c,
        day("2026-11-27"),
        630,
        at("2026-11-27T15:30:00Z"),
        &[row("OLD", Some(dec!(5)), true)],
    )
    .await
    .unwrap();
    assert!(disc::recheck_slot_done(&mut w, c, mon, 870).await.unwrap());
    assert!(!disc::recheck_slot_done(&mut w, c, mon, 750).await.unwrap());
    assert_eq!(
        disc::passed_rechecks_on(&mut w, c, mon)
            .await
            .unwrap()
            .into_iter()
            .collect::<Vec<_>>(),
        ["AAA", "BBB"]
    );
    w.commit().await.unwrap();

    // Tuesday's scan reads Monday's newest measurement per symbol, as the API role too.
    let mut a = tx::scoped(&api, tenant).await.unwrap();
    let read = disc::recheck_spreads_before(&mut a, c, day("2026-12-01"))
        .await
        .unwrap();
    assert_eq!(
        read.into_iter().collect::<Vec<_>>(),
        [("AAA".to_string(), dec!(30)), ("BBB".to_string(), dec!(6))]
    );
    // A scan on Monday itself reads only earlier days.
    let read = disc::recheck_spreads_before(&mut a, c, mon).await.unwrap();
    assert_eq!(read.keys().collect::<Vec<_>>(), ["OLD"]);
    a.commit().await.unwrap();

    // Append-only: neither app role may update or delete.
    for pool in [&worker, &api] {
        let mut x = tx::scoped(pool, tenant).await.unwrap();
        let update = sqlx::query("UPDATE desk.discovery_spread_recheck SET passed = true")
            .execute(&mut *x)
            .await;
        assert!(update.is_err(), "UPDATE must be refused");
        drop(x);
        let mut x = tx::scoped(pool, tenant).await.unwrap();
        let delete = sqlx::query("DELETE FROM desk.discovery_spread_recheck")
            .execute(&mut *x)
            .await;
        assert!(delete.is_err(), "DELETE must be refused");
    }
    // The API role reads but never writes.
    let mut x = tx::scoped(&api, tenant).await.unwrap();
    assert!(disc::record_rechecks(
        &mut x,
        c,
        mon,
        900,
        at("2026-11-30T20:00:00Z"),
        &[row("DDD", Some(dec!(1)), true)]
    )
    .await
    .is_err());
    drop(x);

    // Another tenant sees nothing.
    let other = second_tenant(&owner).await;
    let mut o = tx::scoped(&api, other.ids.tenant).await.unwrap();
    let seen: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.discovery_spread_recheck")
        .fetch_one(&mut *o)
        .await
        .unwrap();
    assert_eq!(seen, 0);
}
