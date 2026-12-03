//! Finding edge slice L (live parity): a Market run builds the same context inputs as the
//! calibration engine from stored bars and `news_item`: the prior close is the last close of the
//! calendar session right before (no further look-back), and news stamps are clustered, usable
//! from the first item's `published_at + 120 s` rounded up to a bar close, with `cluster_size`
//! counting only items usable by then. Runs as `desk_worker` / `desk_api`, never the superuser.
//! Alpaca news history was never exercised against the real service.
use chrono::{DateTime, Duration, Utc};
use features::context::{add_context, DayContext, NewsStamp, NEWS_USABLE_DELAY_SECS};
use market::news::{NewsItem, Verification};
use market::session::TradingSession;
use market::source::MarketBar;
use market::Universe;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use storage::market_data as md;
use storage::market_runs::{context_inputs, news_stamps};
use storage::testkit::{role_pool, seeded};
use storage::tx;

fn at(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

fn now() -> DateTime<Utc> {
    at("2026-12-01T15:10:00Z")
}

fn session(date: &str, open: &str, close: &str) -> TradingSession {
    TradingSession {
        date: date.parse().unwrap(),
        open_at: at(open),
        close_at: at(close),
    }
}

fn today() -> TradingSession {
    session("2026-12-01", "2026-12-01T14:30:00Z", "2026-12-01T21:00:00Z")
}

fn bar(start: DateTime<Utc>, close: Decimal, volume: Decimal) -> MarketBar {
    MarketBar {
        symbol: "AAPL".into(),
        start,
        open: close,
        high: close + dec!(0.05),
        low: close - dec!(0.05),
        close,
        volume,
        trade_count: Some(10),
        vwap: Some(close),
        received_at: start + Duration::minutes(1),
        feed: "iex".into(),
    }
}

fn item(id: &str, published: &str, headline: &str) -> NewsItem {
    let p = at(published);
    NewsItem {
        venue_id: id.into(),
        published_at: p,
        updated_at: p,
        received_at: p + Duration::minutes(1),
        headline: headline.into(),
        source: "benzinga".into(),
        url: None,
        symbols: vec!["AAPL".into()],
        verification: Verification::VendorReported,
    }
}

fn stamp(usable_at: &str, venue_id: &str, cluster_size: u32) -> NewsStamp {
    NewsStamp {
        usable_at: at(usable_at),
        venue_id: venue_id.into(),
        cluster_size,
    }
}

/// Seeds AAPL with sessions 11-27, 11-30 and 12-01; `prior_bars` decides whether 11-30 has bars.
async fn desk(owner: &PgPool, prior_bars: bool) -> (PgPool, storage::testkit::SeededTenant) {
    let t = seeded(owner).await;
    let api = role_pool(owner, "desk_api").await;
    let worker = role_pool(owner, "desk_worker").await;
    let c = t.ids.connections[1];
    let mut w = tx::scoped(&api, t.ids.tenant).await.unwrap();
    md::set_universe(&mut w, c, &Universe::new(["AAPL"]).unwrap(), None)
        .await
        .unwrap();
    w.commit().await.unwrap();
    let mut w = tx::scoped(&worker, t.ids.tenant).await.unwrap();
    md::record_sessions(
        &mut w,
        c,
        &[
            session("2026-11-27", "2026-11-27T14:30:00Z", "2026-11-27T18:00:00Z"),
            session("2026-11-30", "2026-11-30T14:30:00Z", "2026-11-30T21:00:00Z"),
            today(),
        ],
        now(),
    )
    .await
    .unwrap();
    // An earlier session's close (100) must never stand in for a missing prior session.
    let mut bars = vec![bar(at("2026-11-27T17:59:00Z"), dec!(100.00), dec!(500))];
    if prior_bars {
        bars.extend([
            bar(at("2026-11-30T20:57:00Z"), dec!(101.00), dec!(500)),
            bar(at("2026-11-30T20:58:00Z"), dec!(101.10), dec!(500)),
            bar(at("2026-11-30T20:59:00Z"), dec!(101.23), dec!(500)),
        ]);
    }
    let open = today().open_at;
    bars.extend((0..40).map(|i| {
        let volume = if i >= 28 { dec!(3000) } else { dec!(1000) };
        bar(
            open + Duration::minutes(i),
            dec!(102.00) + Decimal::from(i) * dec!(0.01),
            volume,
        )
    }));
    md::record_bars(&mut w, c, &bars, now()).await.unwrap();
    md::record_news(
        &mut w,
        c,
        &[
            item(
                "o1",
                "2026-11-30T16:00:00Z",
                "Apple old story about suppliers",
            ),
            item("a1", "2026-12-01T14:55:30Z", "Apple unveils new chip"),
            // Same story, usable 14:58 like the anchor: counts.
            item("a3", "2026-12-01T14:55:50Z", "Apple unveils new chip today"),
            // Same story, usable only at 14:59: never counts back into the 14:58 stamp.
            item("a2", "2026-12-01T14:56:10Z", "Apple Unveils New Chip"),
            // Usable at 15:11, after the run.
            item(
                "b1",
                "2026-12-01T15:09:00Z",
                "Apple recalls phones in Europe",
            ),
        ],
    )
    .await
    .unwrap();
    w.commit().await.unwrap();
    (worker, t)
}

fn context_values(set: &features::FeatureSet) -> Vec<(String, Decimal)> {
    set.values
        .iter()
        .filter(|v| features::context::CONTEXT_FEATURES.contains(&v.name.as_str()))
        .map(|v| (v.name.clone(), v.value))
        .collect()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_market_run_builds_the_engines_context_from_stored_rows(owner: PgPool) {
    let (worker, t) = desk(&owner, true).await;
    let c = t.ids.connections[1];
    let mut r = tx::scoped(&worker, t.ids.tenant).await.unwrap();
    let (prev_close, stamps) = context_inputs(&mut r, c, "AAPL", &today(), now())
        .await
        .unwrap();
    let stored = md::bars_between(&mut r, c, "AAPL", today().open_at, now())
        .await
        .unwrap();
    r.commit().await.unwrap();

    assert_eq!(prev_close, Some(dec!(101.23)));
    assert_eq!(
        stamps,
        vec![
            stamp("2026-11-30T16:02:00Z", "o1", 1),
            stamp("2026-12-01T14:58:00Z", "a1", 2),
            stamp("2026-12-01T15:11:00Z", "b1", 1),
        ]
    );

    // The engine feeds `add_context` the prior close from its map and only the stamps usable by
    // the bar close; the run passes the same inputs, so the features match.
    let bars = market::session::session_bars(&stored, "AAPL", &today(), now()).unwrap();
    let mut live = features::compute_from_bars("market", "AAPL", &bars, None, now()).unwrap();
    add_context(
        &mut live,
        &bars,
        &DayContext {
            prev_close,
            news: &stamps,
        },
        now(),
    );
    let mut engine =
        features::compute_from_bars("calibration", "AAPL", &bars, None, now()).unwrap();
    let usable = &stamps[..stamps.partition_point(|s| s.usable_at <= now())];
    add_context(
        &mut engine,
        &bars,
        &DayContext {
            prev_close: Some(dec!(101.23)),
            news: usable,
        },
        now(),
    );
    let got = context_values(&live);
    assert_eq!(got, context_values(&engine));
    let names: Vec<&str> = got.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        features::context::CONTEXT_FEATURES.to_vec(),
        "every context feature is computable here"
    );
    assert!(got.contains(&("news_age_min".into(), dec!(12))));
    assert!(got.contains(&("news_cluster_size".into(), dec!(2))));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_prior_session_without_bars_gives_no_prev_close(owner: PgPool) {
    let (worker, t) = desk(&owner, false).await;
    let mut r = tx::scoped(&worker, t.ids.tenant).await.unwrap();
    let (prev_close, _) = context_inputs(&mut r, t.ids.connections[1], "AAPL", &today(), now())
        .await
        .unwrap();
    r.commit().await.unwrap();
    assert_eq!(prev_close, None, "never the 11-27 close");
}

#[test]
fn stamps_never_use_received_at_and_sort_by_usable_at_then_venue() {
    let mut late = item("z9", "2026-12-01T14:00:00Z", "Apple story one");
    late.received_at = at("2026-12-01T15:05:00Z"); // backfilled: still usable from published + 120 s
    let items = [
        late,
        item("a0", "2026-12-01T14:00:00Z", "Unrelated tale of supply"),
    ];
    let stamps = news_stamps(&items, "AAPL", now(), NEWS_USABLE_DELAY_SECS).unwrap();
    assert_eq!(
        stamps,
        vec![
            stamp("2026-12-01T14:02:00Z", "a0", 1),
            stamp("2026-12-01T14:02:00Z", "z9", 1),
        ]
    );
}
