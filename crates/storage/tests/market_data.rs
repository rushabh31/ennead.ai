//! BE-MARKET: market data and news storage on the app roles (row-level security is real).
use chrono::{DateTime, Duration, Utc};
use domain::ids::{AccountId, ConnectionId, TenantId};
use market::news::{NewsItem, Verification};
use market::session::{SessionState, TradingSession};
use market::source::{MarketBar, MarketQuote, MarketTrade};
use market::{Freshness, Universe};
use rust_decimal_macros::dec;
use sqlx::PgPool;
use storage::market_data as md;
use storage::testkit::{role_pool, second_tenant, seeded, SeededTenant};
use storage::tx;

const NOW: &str = "2026-12-01T15:00:00Z";

fn now() -> DateTime<Utc> {
    NOW.parse().unwrap()
}

fn alpaca(t: &SeededTenant) -> ConnectionId {
    t.ids.connections[1]
}

struct Pools {
    api: PgPool,
    worker: PgPool,
    research: PgPool,
}

async fn setup(owner: &PgPool) -> (Pools, SeededTenant, SeededTenant) {
    let first = seeded(owner).await;
    let second = second_tenant(owner).await;
    let pools = Pools {
        api: role_pool(owner, "desk_api").await,
        worker: role_pool(owner, "desk_worker").await,
        research: role_pool(owner, "desk_research").await,
    };
    (pools, first, second)
}

async fn list(api: &PgPool, tenant: TenantId, c: ConnectionId, symbols: &[&str], age: Option<i32>) {
    let mut t = tx::scoped(api, tenant).await.unwrap();
    md::set_universe(
        &mut t,
        c,
        &Universe::new(symbols.iter().copied()).unwrap(),
        age,
    )
    .await
    .unwrap();
    t.commit().await.unwrap();
}

fn quote(symbol: &str, ts: DateTime<Utc>) -> MarketQuote {
    MarketQuote {
        symbol: symbol.into(),
        bid: dec!(189.30),
        ask: dec!(189.37),
        bid_size: dec!(1.5),
        ask_size: dec!(3),
        venue_ts: ts,
        received_at: ts + Duration::milliseconds(40),
        feed: "iex".into(),
    }
}

fn bar(symbol: &str, start: DateTime<Utc>) -> MarketBar {
    MarketBar {
        symbol: symbol.into(),
        start,
        open: dec!(189.1),
        high: dec!(189.5),
        low: dec!(189.0),
        close: dec!(189.37),
        volume: dec!(1200),
        trade_count: Some(14),
        vwap: Some(dec!(189.2)),
        received_at: start + Duration::seconds(61),
        feed: "iex".into(),
    }
}

fn news(id: &str, symbols: &[&str]) -> NewsItem {
    NewsItem {
        venue_id: id.into(),
        published_at: now() - Duration::minutes(30),
        updated_at: now() - Duration::minutes(30),
        received_at: now() - Duration::minutes(29),
        headline: "Apple beats estimates".into(),
        source: "benzinga".into(),
        url: Some("https://www.benzinga.com/news/1".into()),
        symbols: symbols.iter().map(|s| s.to_string()).collect(),
        verification: Verification::VendorReported,
    }
}

async fn worker_tx(worker: &PgPool, tenant: TenantId) -> tx::Tx<'static> {
    tx::scoped(worker, tenant).await.unwrap()
}

async fn staleness_at(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    symbol: &str,
    at: DateTime<Utc>,
) -> md::MarketStaleness {
    let mut t = tx::scoped_read(pool, tenant).await.unwrap();
    md::staleness(&mut t, account, symbol, at).await.unwrap()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn ingest_is_idempotent_and_only_for_listed_symbols(owner: PgPool) {
    let (p, a, _) = setup(&owner).await;
    let c = alpaca(&a);
    list(&p.api, a.ids.tenant, c, &["AAPL"], None).await;
    let mut t = worker_tx(&p.worker, a.ids.tenant).await;
    let q = [quote("AAPL", now()), quote("MSFT", now())];
    assert_eq!(
        md::record_quotes(&mut t, c, &q).await.unwrap(),
        1,
        "MSFT is not listed"
    );
    assert_eq!(md::record_quotes(&mut t, c, &q).await.unwrap(), 0);
    let trade = MarketTrade {
        symbol: "AAPL".into(),
        price: dec!(189.355),
        size: dec!(100),
        venue_ts: now(),
        received_at: now(),
        feed: "iex".into(),
    };
    assert_eq!(
        md::record_trades(&mut t, c, std::slice::from_ref(&trade))
            .await
            .unwrap(),
        1
    );
    assert_eq!(md::record_trades(&mut t, c, &[trade]).await.unwrap(), 0);
    // The minute that is still open is never stored; a closed one is stored once.
    let open = bar("AAPL", now() - Duration::seconds(30));
    let closed = bar("AAPL", now() - Duration::seconds(90));
    let bars = [open.clone(), closed.clone()];
    assert_eq!(md::record_bars(&mut t, c, &bars, now()).await.unwrap(), 1);
    assert_eq!(md::record_bars(&mut t, c, &bars, now()).await.unwrap(), 0);
    let stored = md::bars_between(&mut t, c, "AAPL", now() - Duration::hours(1), now())
        .await
        .unwrap();
    assert_eq!(stored, [closed]);
    // A disabled symbol stops ingesting.
    t.commit().await.unwrap();
    list(&p.api, a.ids.tenant, c, &["MSFT"], None).await;
    let mut t = worker_tx(&p.worker, a.ids.tenant).await;
    let later = [quote("AAPL", now() + Duration::seconds(1))];
    assert_eq!(md::record_quotes(&mut t, c, &later).await.unwrap(), 0);
    assert_eq!(md::universe(&mut t, c).await.unwrap().symbols(), ["MSFT"]);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn staleness_fails_closed_and_ages_in_wall_time(owner: PgPool) {
    let (p, a, _) = setup(&owner).await;
    let (c, account) = (alpaca(&a), a.ids.paper_account);
    let tenant = a.ids.tenant;
    // Nothing listed: not allowed. Fixture ids are never allowed.
    for s in ["AAPL", "SYN:KITE"] {
        let st = staleness_at(&p.worker, tenant, account, s, now()).await;
        assert_eq!(st.freshness, Freshness::NotAllowed, "{s}");
        assert!(st.blocks_entry());
    }
    list(&p.api, tenant, c, &["AAPL"], Some(5_000)).await;
    let st = staleness_at(&p.worker, tenant, account, "AAPL", now()).await;
    assert_eq!(st.freshness, Freshness::NoData);
    assert_eq!(st.connection_id, Some(c));
    let mut t = worker_tx(&p.worker, tenant).await;
    md::record_quotes(&mut t, c, &[quote("AAPL", now() - Duration::seconds(4))])
        .await
        .unwrap();
    t.commit().await.unwrap();
    let st = staleness_at(&p.api, tenant, account, "AAPL", now()).await;
    assert_eq!(st.freshness, Freshness::Fresh { age_ms: 4_000 });
    assert_eq!(st.max_age_ms, 5_000);
    // Nobody wrote anything: two seconds later it is stale on its own.
    let st = staleness_at(
        &p.api,
        tenant,
        account,
        "AAPL",
        now() + Duration::seconds(2),
    )
    .await;
    assert_eq!(st.freshness, Freshness::Stale { age_ms: 6_000 });
    // The latest quote is readable for the run snapshot.
    let mut t = tx::scoped_read(&p.api, tenant).await.unwrap();
    let q = md::latest_quote(&mut t, account, "AAPL")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(q.ask, dec!(189.37));
    drop(t);
    // A withdrawn connection lists nothing.
    sqlx::query(
        "UPDATE desk.broker_connection SET support_status = 'withdrawn' WHERE connection_id = $1",
    )
    .bind(c.as_uuid())
    .execute(&owner)
    .await
    .unwrap();
    let st = staleness_at(&p.api, tenant, account, "AAPL", now()).await;
    assert_eq!(st.freshness, Freshness::NotAllowed);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn tenants_cannot_see_each_others_market_data(owner: PgPool) {
    let (p, a, b) = setup(&owner).await;
    list(&p.api, a.ids.tenant, alpaca(&a), &["AAPL"], None).await;
    let mut t = worker_tx(&p.worker, a.ids.tenant).await;
    md::record_quotes(&mut t, alpaca(&a), &[quote("AAPL", now())])
        .await
        .unwrap();
    md::record_news(&mut t, alpaca(&a), &[news("1", &["AAPL"])])
        .await
        .unwrap();
    t.commit().await.unwrap();
    for table in ["market_universe", "market_observation", "news_item"] {
        let mut t = tx::scoped_read(&p.api, b.ids.tenant).await.unwrap();
        let n: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM desk.{table}"))
            .fetch_one(&mut *t)
            .await
            .unwrap();
        assert_eq!(n, 0, "{table}");
    }
    // Tenant B cannot read A's symbol through its own account, nor write into A's connection.
    let st = staleness_at(&p.api, b.ids.tenant, a.ids.paper_account, "AAPL", now()).await;
    assert_eq!(st.freshness, Freshness::NotAllowed);
    let mut t = worker_tx(&p.worker, b.ids.tenant).await;
    assert!(md::record_quotes(
        &mut t,
        alpaca(&a),
        &[quote("AAPL", now() + Duration::seconds(1))]
    )
    .await
    .map(|n| n == 0)
    .unwrap_or(true));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn role_grants_are_minimal(owner: PgPool) {
    let (p, a, _) = setup(&owner).await;
    let c = alpaca(&a);
    list(&p.api, a.ids.tenant, c, &["AAPL"], None).await;
    let mut t = worker_tx(&p.worker, a.ids.tenant).await;
    md::record_quotes(&mut t, c, &[quote("AAPL", now())])
        .await
        .unwrap();
    t.commit().await.unwrap();
    let denied = |r: Result<sqlx::postgres::PgQueryResult, sqlx::Error>| match r {
        Err(sqlx::Error::Database(e)) => e.code().as_deref() == Some("42501"),
        _ => false,
    };
    // Append-only: the worker cannot rewrite an observation; the API cannot invent one.
    let mut t = worker_tx(&p.worker, a.ids.tenant).await;
    assert!(denied(
        sqlx::query("UPDATE desk.market_observation SET bid = 1")
            .execute(&mut *t)
            .await
    ));
    let mut t = worker_tx(&p.worker, a.ids.tenant).await;
    assert!(denied(
        sqlx::query("DELETE FROM desk.news_item")
            .execute(&mut *t)
            .await
    ));
    let mut t = worker_tx(&p.worker, a.ids.tenant).await;
    assert!(denied(
        sqlx::query("UPDATE desk.market_universe SET enabled = true")
            .execute(&mut *t)
            .await
    ));
    let mut t = tx::scoped(&p.api, a.ids.tenant).await.unwrap();
    let by_api = md::record_quotes(&mut t, c, &[quote("AAPL", now() + Duration::seconds(1))]).await;
    assert!(by_api.is_err(), "the API role cannot ingest");
    // Research sees nothing at all.
    for table in [
        "market_universe",
        "market_observation",
        "market_session",
        "market_feed_status",
        "news_item",
    ] {
        let mut t = tx::scoped_read(&p.research, a.ids.tenant).await.unwrap();
        let r = sqlx::query(&format!("SELECT 1 FROM desk.{table}"))
            .execute(&mut *t)
            .await;
        assert!(denied(r), "{table}");
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_database_refuses_fixture_symbols_and_issuer_confirmation(owner: PgPool) {
    let (p, a, _) = setup(&owner).await;
    let c = alpaca(&a);
    let mut t = tx::scoped(&p.api, a.ids.tenant).await.unwrap();
    let r = sqlx::query(
        "INSERT INTO desk.market_universe (tenant_id, connection_id, symbol)
         VALUES (desk.current_tenant(), $1, 'SYN:KITE')",
    )
    .bind(c.as_uuid())
    .execute(&mut *t)
    .await;
    assert!(r.is_err());
    drop(t);
    list(&p.api, a.ids.tenant, c, &["AAPL"], None).await;
    let mut t = worker_tx(&p.worker, a.ids.tenant).await;
    let r = sqlx::query(
        "INSERT INTO desk.news_item (tenant_id, connection_id, venue_id, published_at, updated_at,
           received_at, headline, source, symbols, verification)
         VALUES (desk.current_tenant(), $1, 'x', now(), now(), now(), 'h', 's', ARRAY['AAPL'],
                 'issuer_confirmed')",
    )
    .bind(c.as_uuid())
    .execute(&mut *t)
    .await;
    assert!(r.is_err(), "no source can justify issuer confirmation");
    drop(t);
    let mut t = worker_tx(&p.worker, a.ids.tenant).await;
    let mut confirmed = news("2", &["AAPL"]);
    confirmed.verification = Verification::IssuerConfirmed;
    assert!(md::record_news(&mut t, c, &[confirmed]).await.is_err());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn news_is_idempotent_on_the_vendor_id_and_point_in_time(owner: PgPool) {
    let (p, a, _) = setup(&owner).await;
    let c = alpaca(&a);
    list(&p.api, a.ids.tenant, c, &["AAPL"], None).await;
    let mut t = worker_tx(&p.worker, a.ids.tenant).await;
    let items = [news("1", &["AAPL", "TSLA"]), news("2", &["TSLA"])];
    assert_eq!(
        md::record_news(&mut t, c, &items).await.unwrap(),
        1,
        "TSLA is not listed"
    );
    let mut revised = items[0].clone();
    revised.headline = "Apple beats estimates (updated)".into();
    revised.updated_at = now();
    assert_eq!(md::record_news(&mut t, c, &[revised]).await.unwrap(), 0);
    let from = now() - Duration::hours(4);
    let stored = md::news_between(&mut t, c, from, now(), now())
        .await
        .unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].symbols, ["AAPL"]);
    assert_eq!(stored[0].headline, "Apple beats estimates");
    assert_eq!(stored[0].verification, Verification::VendorReported);
    // Not yet received at that knowledge time.
    let early = now() - Duration::minutes(29) - Duration::seconds(1);
    assert!(md::news_between(&mut t, c, from, now(), early)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        md::latest_news_at(&mut t, c).await.unwrap(),
        Some(now() - Duration::minutes(30))
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn sessions_and_feed_status(owner: PgPool) {
    let (p, a, _) = setup(&owner).await;
    let c = alpaca(&a);
    list(&p.api, a.ids.tenant, c, &["AAPL"], None).await;
    let s = TradingSession {
        date: "2026-12-01".parse().unwrap(),
        open_at: "2026-12-01T14:30:00Z".parse().unwrap(),
        close_at: "2026-12-01T21:00:00Z".parse().unwrap(),
    };
    let mut t = worker_tx(&p.worker, a.ids.tenant).await;
    md::record_sessions(&mut t, c, &[s], now()).await.unwrap();
    md::record_sessions(&mut t, c, &[s], now()).await.unwrap();
    md::record_feed_attempt(&mut t, c, md::FeedKind::Quotes, now(), None)
        .await
        .unwrap();
    md::record_feed_attempt(
        &mut t,
        c,
        md::FeedKind::Quotes,
        now() + Duration::seconds(5),
        Some("throttled"),
    )
    .await
    .unwrap();
    md::record_feed_attempt(
        &mut t,
        c,
        md::FeedKind::Quotes,
        now() + Duration::seconds(10),
        Some("throttled"),
    )
    .await
    .unwrap();
    let status = md::feed_status(&mut t, c).await.unwrap();
    assert_eq!(status[0].consecutive_failures, 2);
    assert_eq!(status[0].last_success_at, Some(now()));
    t.commit().await.unwrap();
    let mut t = tx::scoped_read(&p.api, a.ids.tenant).await.unwrap();
    let account = a.ids.paper_account;
    assert_eq!(
        md::session_state(&mut t, account, "AAPL", now())
            .await
            .unwrap(),
        SessionState::Open { session: s }
    );
    assert_eq!(
        md::session_state(
            &mut t,
            account,
            "AAPL",
            "2026-12-01T21:30:00Z".parse().unwrap()
        )
        .await
        .unwrap(),
        SessionState::AfterClose { session: s }
    );
    // The live account has no market connection: no session, entries refused.
    assert_eq!(
        md::session_state(&mut t, a.ids.live_account, "AAPL", now())
            .await
            .unwrap(),
        SessionState::NoSession
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn unusable_rows_never_make_a_symbol_tradable(owner: PgPool) {
    let (p, a, _) = setup(&owner).await;
    let c = alpaca(&a);
    list(&p.api, a.ids.tenant, c, &["AAPL"], None).await;
    let mut t = worker_tx(&p.worker, a.ids.tenant).await;
    let mut one_sided = quote("AAPL", now());
    one_sided.bid = dec!(0);
    let mut crossed = quote("AAPL", now() - Duration::seconds(1));
    crossed.bid = dec!(190);
    // FIX-MKT2 (R3-10): one-sided and crossed quotes are stored as not executable, so they
    // supersede the last good quote instead of leaving it fresh through a halt.
    assert_eq!(
        md::record_quotes(&mut t, c, &[one_sided, crossed])
            .await
            .unwrap(),
        2
    );
    let mut bad_bar = bar("AAPL", now() - Duration::minutes(5));
    bad_bar.low = dec!(200);
    assert_eq!(
        md::record_bars(&mut t, c, &[bad_bar], now()).await.unwrap(),
        0
    );
    t.commit().await.unwrap();
    // A one-sided book never makes the symbol tradable: fresh, but not executable.
    let st = staleness_at(&p.worker, a.ids.tenant, a.ids.paper_account, "AAPL", now()).await;
    assert!(matches!(st.freshness, Freshness::Fresh { .. }));
    assert!(!st.executable && st.blocks_entry());
    // And the database refuses one marked executable even if a caller skips the check.
    let mut t = worker_tx(&p.worker, a.ids.tenant).await;
    let r = sqlx::query(
        "INSERT INTO desk.market_observation (tenant_id, connection_id, symbol, kind, venue_ts,
           received_at, feed, bid, ask, bid_size, ask_size)
         VALUES (desk.current_tenant(), $1, 'AAPL', 'quote', now(), now(), 'iex', 0, 1, 0, 1)",
    )
    .bind(c.as_uuid())
    .execute(&mut *t)
    .await;
    assert!(r.is_err());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_guard_and_the_price_read_the_same_connection(owner: PgPool) {
    let (p, a, _) = setup(&owner).await;
    let first = alpaca(&a);
    // A second Alpaca connection on the same account, with a higher id than the first.
    let second = loop {
        let id = ConnectionId::new_v4();
        if id > first {
            break id;
        }
    };
    sqlx::query(
        "INSERT INTO desk.broker_connection (tenant_id, connection_id, account_id, environment,
           broker, display_name, external_account_ref, support_status)
         VALUES ($1, $2, $3, 'paper', 'alpaca', 'Alpaca 2', $4, 'proposed')",
    )
    .bind(a.ids.tenant.as_uuid())
    .bind(second.as_uuid())
    .bind(a.ids.paper_account.as_uuid())
    .bind(format!("second:{}", a.ids.tenant))
    .execute(&owner)
    .await
    .unwrap();
    list(&p.api, a.ids.tenant, first, &["AAPL"], None).await;
    list(&p.api, a.ids.tenant, second, &["AAPL"], None).await;
    let mut t = worker_tx(&p.worker, a.ids.tenant).await;
    // The first connection's feed stopped long ago; the second is fresh.
    md::record_quotes(&mut t, first, &[quote("AAPL", now() - Duration::hours(3))])
        .await
        .unwrap();
    let mut fresh = quote("AAPL", now());
    fresh.ask = dec!(199);
    fresh.bid = dec!(198);
    md::record_quotes(&mut t, second, &[fresh]).await.unwrap();
    t.commit().await.unwrap();
    let st = staleness_at(&p.api, a.ids.tenant, a.ids.paper_account, "AAPL", now()).await;
    let mut t = tx::scoped_read(&p.api, a.ids.tenant).await.unwrap();
    let q = md::latest_quote(&mut t, a.ids.paper_account, "AAPL")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(st.connection_id, Some(first));
    assert!(st.blocks_entry(), "the quote that would be used is stale");
    assert_eq!(
        q.ask,
        dec!(189.37),
        "the price comes from the same connection"
    );
}

/// R-E 4: an unchanged quote inserts nothing, but a poll that returns it again confirms it, so a
/// quiet symbol with a healthy poller stays fresh; a dead poller still ages into stale.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_repolled_unchanged_quote_stays_fresh_until_the_poller_stops(owner: PgPool) {
    let (p, a, _) = setup(&owner).await;
    let (c, account) = (alpaca(&a), a.ids.paper_account);
    let tenant = a.ids.tenant;
    list(&p.api, tenant, c, &["AAPL"], Some(5_000)).await;
    let quiet = now() - Duration::seconds(30);
    let record = |q: MarketQuote| {
        let worker = p.worker.clone();
        async move {
            let mut t = worker_tx(&worker, tenant).await;
            let n = md::record_quotes(&mut t, c, &[q]).await.unwrap();
            t.commit().await.unwrap();
            n
        }
    };
    assert_eq!(record(quote("AAPL", quiet)).await, 1);
    assert_eq!(
        staleness_at(&p.api, tenant, account, "AAPL", now())
            .await
            .freshness,
        Freshness::Stale { age_ms: 30_000 }
    );
    // The next poll returns the same quote: nothing is inserted, the symbol is confirmed.
    let mut again = quote("AAPL", quiet);
    again.received_at = now() - Duration::seconds(1);
    assert_eq!(record(again.clone()).await, 0);
    let st = staleness_at(&p.api, tenant, account, "AAPL", now()).await;
    assert_eq!(st.freshness, Freshness::Fresh { age_ms: 1_000 }, "{st:?}");
    assert_eq!(st.latest_venue_ts, Some(quiet));
    // Poller dies: the confirmation ages like any quote.
    let st = staleness_at(
        &p.api,
        tenant,
        account,
        "AAPL",
        now() + Duration::seconds(10),
    )
    .await;
    assert_eq!(st.freshness, Freshness::Stale { age_ms: 11_000 });
    // An older confirmation never replaces a newer one.
    let mut older = quote("AAPL", quiet);
    older.received_at = now() - Duration::seconds(20);
    record(older).await;
    assert_eq!(
        staleness_at(&p.api, tenant, account, "AAPL", now())
            .await
            .freshness,
        Freshness::Fresh { age_ms: 1_000 }
    );
    // A confirmation stamped from the future is a clock fault: ignored, so it fails closed.
    let mut future = quote("AAPL", quiet);
    future.received_at = now() + Duration::minutes(10);
    record(future).await;
    assert_eq!(
        staleness_at(&p.api, tenant, account, "AAPL", now())
            .await
            .freshness,
        Freshness::Stale { age_ms: 30_000 }
    );
    // A newer quote supersedes: confirmations of the older quote no longer count.
    let newer = now() - Duration::seconds(3);
    assert_eq!(record(quote("AAPL", newer)).await, 1);
    assert_eq!(
        staleness_at(&p.api, tenant, account, "AAPL", now())
            .await
            .freshness,
        Freshness::Fresh { age_ms: 3_000 }
    );
    // The API role cannot write confirmations, and research sees nothing.
    let mut t = tx::scoped(&p.api, tenant).await.unwrap();
    let r = sqlx::query("UPDATE desk.market_quote_confirmation SET confirmed_at = now()")
        .execute(&mut *t)
        .await;
    assert!(matches!(r, Err(sqlx::Error::Database(ref e)) if e.code().as_deref() == Some("42501")));
    let mut t = tx::scoped_read(&p.research, tenant).await.unwrap();
    let r = sqlx::query("SELECT 1 FROM desk.market_quote_confirmation")
        .execute(&mut *t)
        .await;
    assert!(matches!(r, Err(sqlx::Error::Database(ref e)) if e.code().as_deref() == Some("42501")));
}

/// R-E 8 (fix2): a stored row carries the feed of the request that fetched it, and a batch from
/// any other feed than the connection's current one is discarded (so a late poll of the old feed
/// never lands under the new label, and never confirms a quote).
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn stored_rows_carry_the_requests_feed_and_other_feeds_are_discarded(owner: PgPool) {
    let (p, a, _) = setup(&owner).await;
    let (c, tenant) = (alpaca(&a), a.ids.tenant);
    list(&p.api, tenant, c, &["AAPL"], None).await;
    let mut t = tx::scoped(&p.api, tenant).await.unwrap();
    md::set_universe_feed(&mut t, c, "sip").await.unwrap();
    t.commit().await.unwrap();
    let mut t = worker_tx(&p.worker, tenant).await;
    // The poll that named iex is a batch of the old feed: nothing is stored, nothing confirmed.
    let old = quote("AAPL", now());
    assert_eq!(
        md::record_quotes(&mut t, c, std::slice::from_ref(&old))
            .await
            .unwrap(),
        0
    );
    let mut sip = quote("AAPL", now());
    sip.feed = "sip".into();
    assert_eq!(
        md::record_quotes(&mut t, c, &[sip.clone()]).await.unwrap(),
        1
    );
    // The same quote again from the old feed must not confirm the stored one.
    assert_eq!(md::record_quotes(&mut t, c, &[old]).await.unwrap(), 0);
    let trade = |feed: &str| MarketTrade {
        symbol: "AAPL".into(),
        price: dec!(189.3),
        size: dec!(10),
        venue_ts: now(),
        received_at: now(),
        feed: feed.into(),
    };
    assert_eq!(
        md::record_trades(&mut t, c, &[trade("iex")]).await.unwrap(),
        0
    );
    assert_eq!(
        md::record_trades(&mut t, c, &[trade("sip")]).await.unwrap(),
        1
    );
    let mut old_bar = bar("AAPL", now() - Duration::minutes(5));
    let mut new_bar = old_bar.clone();
    new_bar.feed = "sip".into();
    old_bar.feed = "iex".into();
    assert_eq!(
        md::record_bars(&mut t, c, &[old_bar], now()).await.unwrap(),
        0
    );
    assert_eq!(
        md::record_bars(&mut t, c, &[new_bar], now()).await.unwrap(),
        1
    );
    t.commit().await.unwrap();
    let feeds: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT feed FROM desk.market_observation WHERE connection_id = $1",
    )
    .bind(c.as_uuid())
    .fetch_all(&owner)
    .await
    .unwrap();
    assert_eq!(feeds, vec!["sip".to_string()]);
    let confirmations: i64 =
        sqlx::query_scalar("SELECT count(*) FROM desk.market_quote_confirmation")
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!(confirmations, 0, "a discarded batch confirms nothing");
}

/// Fix2 item 4: a confirmation keeps a quote fresh only while the quote is younger than a hard
/// ceiling of 10 x the universe's max age (capped at 15 minutes); beyond it the symbol is stale
/// whatever the poller says.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_confirmed_frozen_quote_goes_stale_at_the_ceiling(owner: PgPool) {
    let (p, a, _) = setup(&owner).await;
    let (c, account, tenant) = (alpaca(&a), a.ids.paper_account, a.ids.tenant);
    list(&p.api, tenant, c, &["AAPL", "MSFT"], Some(5_000)).await;
    assert_eq!(md::confirmation_ceiling_ms(5_000), 50_000);
    assert_eq!(md::confirmation_ceiling_ms(60_000), 600_000);
    assert_eq!(
        md::confirmation_ceiling_ms(200_000),
        900_000,
        "capped at 15 minutes"
    );
    let confirm = |symbol: &'static str, ts: DateTime<Utc>| {
        let worker = p.worker.clone();
        async move {
            let mut t = worker_tx(&worker, tenant).await;
            md::record_quotes(&mut t, c, &[quote(symbol, ts)])
                .await
                .unwrap();
            let mut again = quote(symbol, ts);
            again.received_at = now() - Duration::seconds(1);
            md::record_quotes(&mut t, c, &[again]).await.unwrap();
            t.commit().await.unwrap();
        }
    };
    // 45 s old, inside the 50 s ceiling: the confirmation keeps it fresh.
    confirm("AAPL", now() - Duration::seconds(45)).await;
    assert_eq!(
        staleness_at(&p.api, tenant, account, "AAPL", now())
            .await
            .freshness,
        Freshness::Fresh { age_ms: 1_000 }
    );
    // The feed keeps answering the same quote: 55 s old, beyond the ceiling, it is stale.
    confirm("MSFT", now() - Duration::seconds(55)).await;
    let later = staleness_at(&p.api, tenant, account, "MSFT", now()).await;
    assert_eq!(
        later.freshness,
        Freshness::Stale { age_ms: 55_000 },
        "{later:?}"
    );
}
