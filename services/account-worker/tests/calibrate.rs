//! Market calibration package D: the backfill and the calibrate job against a local mock of the
//! Alpaca data host (no real service is ever called) and a fresh database as the worker role.
use account_worker::calibrate::{
    measured_cost, median_close, news_stamps, own_sessions, prev_closes, run, run_measured,
    sample_instant, sampled_sessions, score_bp, us_eastern_offset, CalibrateArgs, CalibrateReport,
};
use brokers::alpaca_data::{AlpacaDataClient, AlpacaDataConfig, AlpacaDataVenue};
use chrono::NaiveDate;
use domain::time::SystemClock;
use market::Universe;
use rust_decimal_macros::dec;
use serde_json::json;
use sqlx::PgPool;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use storage::market_data as md;
use storage::testkit::{role_pool, seeded};
use storage::tx;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

fn d(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

fn strategies() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../strategies")
}

#[test]
fn the_us_eastern_offset_follows_the_dst_rule() {
    let hours = |s: &str| us_eastern_offset(d(s)).local_minus_utc() / 3600;
    assert_eq!(
        hours("2026-03-07"),
        -5,
        "the day before the second Sunday of March"
    );
    assert_eq!(hours("2026-03-08"), -4, "the second Sunday of March");
    assert_eq!(hours("2026-07-24"), -4);
    assert_eq!(
        hours("2026-10-31"),
        -4,
        "the day before the first Sunday of November"
    );
    assert_eq!(hours("2026-11-01"), -5, "the first Sunday of November");
    assert_eq!(hours("2026-12-01"), -5);
    assert_eq!(hours("2027-01-15"), -5);
}

fn session(date: &str, close_h: u32) -> market::TradingSession {
    use chrono::TimeZone;
    let day = d(date);
    let off = us_eastern_offset(day);
    let at = |h, m| {
        off.from_local_datetime(&day.and_hms_opt(h, m, 0).unwrap())
            .unwrap()
            .with_timezone(&chrono::Utc)
    };
    market::TradingSession {
        date: day,
        open_at: at(9, 30),
        close_at: at(close_h, 0),
    }
}

#[test]
fn sample_instants_lie_inside_the_regular_session() {
    let full = session("2026-11-23", 16);
    assert_eq!(
        sample_instant(&full, 575).unwrap().to_rfc3339(),
        "2026-11-23T14:35:00+00:00"
    );
    // 15:55 + 60 s still ends by the 16:00 close
    assert!(sample_instant(&full, 955).is_some());
    // an early close (13:00) drops the afternoon instants
    let early = session("2026-11-27", 13);
    assert!(sample_instant(&early, 720).is_some());
    assert!(sample_instant(&early, 810).is_none());
    assert!(sample_instant(&early, 955).is_none());
}

#[test]
fn every_fifth_session_and_the_last_five_are_sampled() {
    let window: Vec<_> = (0..12)
        .map(|i| session(&(d("2026-11-02") + chrono::Days::new(i)).to_string(), 16))
        .collect();
    let picked: Vec<usize> = sampled_sessions(&window)
        .iter()
        .map(|s| window.iter().position(|w| w.date == s.date).unwrap())
        .collect();
    assert_eq!(picked, [0, 5, 7, 8, 9, 10, 11]);
}

fn sample(
    day: NaiveDate,
    instant: u16,
    bp: rust_decimal::Decimal,
    source: calibration::cost::SampleSource,
) -> calibration::cost::SpreadSample {
    calibration::cost::SpreadSample {
        session: day,
        instant_min: instant,
        half_spread_bp: bp,
        source,
    }
}

#[test]
fn the_cost_model_takes_measured_samples_of_the_feed_and_window_only() {
    use calibration::cost::SampleSource::*;
    let window: Vec<_> = (0..14)
        .map(|i| session(&(d("2026-11-02") + chrono::Days::new(i)).to_string(), 16))
        .collect();
    let instants = [575u16, 630, 720, 810, 900];
    let grid = |bp, src| -> Vec<_> {
        window
            .iter()
            .flat_map(|w| instants.map(|m| sample(w.date, m, bp, src)))
            .collect()
    };
    // 70 history samples over 14 sessions: measured, p75 rounded up
    let m = measured_cost(
        &grid(dec!(1.234), HistoryIex),
        &[],
        &window,
        "iex",
        dec!(100),
        dec!(0.10),
    );
    assert_eq!(m.half_spread_source, "history_iex");
    assert_eq!(m.half_spread_bp, dec!(1.24));
    assert_eq!((m.half_spread_samples, m.half_spread_sessions), (70, 14));
    assert_eq!(m.fee_per_execution, dec!(0.10));
    // sip history on an iex job does not count; stored quotes are the fallback
    let s = measured_cost(
        &grid(dec!(1), HistorySip),
        &grid(dec!(4.5), StoredIex),
        &window,
        "iex",
        dec!(100),
        dec!(0),
    );
    assert_eq!(
        (s.half_spread_source.as_str(), s.half_spread_bp),
        ("stored_iex", dec!(4.5))
    );
    // history first: a stored sample of the same (session, instant) never double counts
    let both = measured_cost(
        &grid(dec!(1), HistoryIex),
        &grid(dec!(9), StoredIex),
        &window,
        "iex",
        dec!(100),
        dec!(0),
    );
    assert_eq!(
        (both.half_spread_samples, both.half_spread_bp),
        (70, dec!(1))
    );
    // samples outside the window or the regular session are dropped: too few left, the default
    let late: Vec<_> = window
        .iter()
        .flat_map(|w| [sample(w.date, 990, dec!(1), HistoryIex)])
        .collect();
    let mut outside = grid(dec!(1), HistoryIex);
    for x in &mut outside {
        x.session = x.session + chrono::Days::new(100);
    }
    outside.extend(late);
    let def = measured_cost(&outside, &[], &window, "iex", dec!(100), dec!(0));
    assert_eq!(
        (
            def.half_spread_source.as_str(),
            def.half_spread_bp,
            def.half_spread_samples
        ),
        ("default", dec!(3), 0)
    );
}

fn news(id: &str, published: &str, headline: &str) -> market::NewsItem {
    let t: chrono::DateTime<chrono::Utc> = published.parse().unwrap();
    market::NewsItem {
        venue_id: id.into(),
        published_at: t,
        updated_at: t,
        // backfilled today: never decides when a story is usable
        received_at: "2026-12-03T00:00:00Z".parse().unwrap(),
        headline: headline.into(),
        source: "benzinga".into(),
        url: None,
        symbols: vec!["AAPL".into()],
        verification: market::news::Verification::VendorReported,
    }
}

#[test]
fn news_stamps_are_clustered_delayed_and_never_count_later_items() {
    let items = [
        news(
            "b",
            "2026-11-20T15:10:30Z",
            "Apple beats estimates on iPhone sales",
        ),
        news(
            "a",
            "2026-11-20T15:00:30Z",
            "Apple beats estimates on iPhone sales",
        ),
        news(
            "c",
            "2026-11-20T15:01:00Z",
            "Apple beats estimates on iPhone sales again",
        ),
        news(
            "z",
            "2026-11-20T18:00:00Z",
            "Apple names a new chief financial officer",
        ),
    ];
    let now = "2026-12-03T12:00:00Z".parse().unwrap();
    let stamps = news_stamps(&items, "AAPL", now, 120).unwrap();
    let got: Vec<_> = stamps
        .iter()
        .map(|s| {
            (
                s.usable_at.to_rfc3339(),
                s.venue_id.as_str(),
                s.cluster_size,
            )
        })
        .collect();
    // a: 15:00:30 + 120 s, rounded up to 15:03; c (15:01 + 2 min = 15:03) is usable with it,
    // b (usable 15:13) is not, so it does not count yet
    assert_eq!(
        got,
        [
            ("2026-11-20T15:03:00+00:00".to_string(), "a", 2),
            ("2026-11-20T18:02:00+00:00".to_string(), "z", 1),
        ]
    );
    // another symbol's news is not this symbol's
    assert!(news_stamps(&items, "MSFT", now, 120).unwrap().is_empty());
}

#[test]
fn a_prior_close_comes_only_from_the_session_right_before() {
    use calibration::SessionBars;
    let bar = |c| market::Bar {
        bar: 0,
        start: "2026-11-20T14:30:00Z".parse().unwrap(),
        open: c,
        high: c,
        low: c,
        close: c,
        volume: 1,
    };
    let s = |date: &str, bars| {
        let t = session(date, 16);
        SessionBars {
            date: t.date,
            open_at: t.open_at,
            close_at: t.close_at,
            bars,
        }
    };
    let cal = [
        s("2026-11-18", vec![bar(dec!(99)), bar(dec!(100))]),
        s("2026-11-19", vec![]),
        s("2026-11-20", vec![bar(dec!(101))]),
        s("2026-11-23", vec![bar(dec!(102))]),
    ];
    let p = prev_closes(&cal);
    // the 20th's prior session has no bars: no entry, never the 18th's close
    assert_eq!(
        p.into_iter().collect::<Vec<_>>(),
        [(d("2026-11-19"), dec!(100)), (d("2026-11-23"), dec!(101))]
    );
    assert_eq!(median_close(&cal), dec!(100.5));
    assert_eq!(median_close(&[]), dec!(0));
}

fn body(lower: Option<&str>, es: Option<&str>) -> calibration::CalibrationBody {
    use calibration::{CostModel, MethodParams};
    let p = MethodParams::default();
    calibration::CalibrationBody {
        symbol: "AAPL".into(),
        strategy_version_id: "ema-crossover@1".into(),
        manifest_digest: "sha256:x".into(),
        method_version: calibration::METHOD_VERSION.into(),
        cost_model: CostModel {
            half_spread_bp: dec!(3),
            slippage_bp: dec!(2),
            stop_slippage_bp: dec!(5),
            fee_per_execution: dec!(0),
            half_spread_source: "floor".into(),
            half_spread_samples: 0,
            half_spread_sessions: 0,
            half_spread_percentile: rust_decimal::Decimal::ZERO,
        },
        lambda: p.lambda,
        reserved_capital: p.reserved_capital,
        params: p,
        seed: 42,
        feed: "iex".into(),
        universe_size: 1,
        data_from: d("2026-07-24"),
        data_to: d("2026-11-23"),
        selection_from: d("2026-07-24"),
        selection_to: d("2026-09-04"),
        evaluation_from: d("2026-09-08"),
        evaluation_to: d("2026-11-23"),
        data_digest: "sha256:y".into(),
        family_size: 1,
        signals: 0,
        unfilled: 0,
        selection_trades: 0,
        sample_size: 0,
        trade_sessions: 0,
        ev_net: None,
        lower_bound: lower.map(|v| v.parse().unwrap()),
        es95: es.map(|v| v.parse().unwrap()),
        stdev: None,
        stress_ratio: None,
        model_support: false,
        support_reasons: vec![],
        capacity_ok: false,
        valid_until: "2026-11-30T21:00:00Z".parse().unwrap(),
    }
}

#[test]
fn the_displayed_score_is_the_scorers_formula() {
    // (lower - lambda * es95) / reserved * 10000 = (4.00 - 0.10 * 10.00) / 2000 * 10000 = 15
    assert_eq!(
        score_bp(&body(Some("4.00"), Some("10.00"))),
        Some(dec!(15.00))
    );
    assert_eq!(score_bp(&body(None, Some("10.00"))), None);
    assert_eq!(score_bp(&body(Some("4.00"), None)), None);
}

/// Every weekday from `first` to 2026-11-24 as a regular session (09:30 to 16:00 Eastern; the
/// offset follows the same rule as the job), two bars each: one at the open and one in the last
/// minute. The calendar also lists a session far in the future, which must not be recorded.
async fn mock_venue(server: &MockServer, first: &str) {
    use chrono::{Datelike, TimeZone, Weekday};
    let (mut day, last) = (d(first), d("2026-11-24"));
    let (mut days, mut bars) = (Vec::new(), Vec::new());
    let bar = |t: chrono::DateTime<chrono::Utc>, p: &str| {
        let n: serde_json::Number = p.parse().unwrap();
        json!({"t": t.to_rfc3339(), "o": n, "h": n, "l": n, "c": n, "v": 1000, "n": 10, "vw": n})
    };
    while day <= last {
        if !matches!(day.weekday(), Weekday::Sat | Weekday::Sun) {
            let off = us_eastern_offset(day);
            let at = |h, m| {
                off.from_local_datetime(&day.and_hms_opt(h, m, 0).unwrap())
                    .unwrap()
                    .with_timezone(&chrono::Utc)
            };
            days.push(json!({"date": day.to_string(), "open": "09:30", "close": "16:00"}));
            bars.push(bar(at(9, 30), "190.0"));
            bars.push(bar(at(15, 59), "191.0"));
        }
        day = day.succ_opt().unwrap();
    }
    days.push(json!({"date": "2099-01-05", "open": "09:30", "close": "16:00"}));
    Mock::given(method("GET"))
        .and(path("/v2/calendar"))
        .respond_with(ResponseTemplate::new(200).set_body_json(days))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/stocks/bars"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "bars": {"AAPL": bars}, "next_page_token": null
        })))
        .mount(server)
        .await;
}

/// 126 weekdays: more than the 90 sessions of the method window.
const LONG: &str = "2026-06-01";
const SHORT: &str = "2026-11-23";

fn client(server: &MockServer) -> Arc<AlpacaDataClient> {
    let cfg = AlpacaDataConfig {
        data_url: server.uri(),
        trading_url: server.uri(),
        allow_loopback_for_tests: true,
        ..AlpacaDataConfig::new(AlpacaDataVenue::Paper, "k".into(), "s".into())
    };
    Arc::new(AlpacaDataClient::new(cfg, Arc::new(SystemClock)).unwrap())
}

async fn bar_requests(server: &MockServer) -> usize {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == "/v2/stocks/bars")
        .count()
}

struct Setup {
    owner: PgPool,
    worker: PgPool,
    args: CalibrateArgs,
}

async fn setup(owner: PgPool) -> Setup {
    let seed = seeded(&owner).await;
    let connection = seed.ids.connections[1];
    let api = role_pool(&owner, "desk_api").await;
    let mut t = tx::scoped(&api, seed.ids.tenant).await.unwrap();
    md::set_universe(&mut t, connection, &Universe::new(["AAPL"]).unwrap(), None)
        .await
        .unwrap();
    t.commit().await.unwrap();
    let worker = role_pool(&owner, "desk_worker").await;
    let args = CalibrateArgs {
        tenant: seed.ids.tenant,
        connection,
        symbols: vec!["AAPL".into()],
        versions: vec!["ema-crossover@1".into(), "event-continuation@6".into()],
        from: d(LONG),
        to: d("2026-11-24"),
        seed: 42,
        valid_days: 7,
        backfill: true,
        dry_run: false,
    };
    Setup {
        owner,
        worker,
        args,
    }
}

fn weekdays(from: &str, to: &str) -> i64 {
    use chrono::{Datelike, Weekday};
    let (mut day, to) = (d(from), d(to));
    let mut n = 0;
    while day <= to {
        if !matches!(day.weekday(), Weekday::Sat | Weekday::Sun) {
            n += 1;
        }
        day = day.succ_opt().unwrap();
    }
    n
}

async fn count(owner: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(owner).await.unwrap()
}

fn assert_two_pairs(report: &CalibrateReport) {
    let mut ids: Vec<_> = report
        .pairs
        .iter()
        .map(|p| p.strategy_version_id.as_str())
        .collect();
    ids.sort();
    assert_eq!(ids, ["ema-crossover@1", "event-continuation@6"]);
    // Synthetic flat bars give no trades: stored, but never supported.
    assert!(report.pairs.iter().all(|p| !p.model_support));
    assert!(report.pairs.iter().all(|p| !p.support_reasons.is_empty()));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn backfill_is_idempotent_and_a_second_run_asks_the_venue_for_nothing(owner: PgPool) {
    let s = setup(owner).await;
    let server = MockServer::start().await;
    mock_venue(&server, LONG).await;
    let data = client(&server);

    let first = run(&s.worker, Some(data.clone()), &strategies(), s.args.clone())
        .await
        .unwrap();
    // Only the last 90 sessions are replayed, so only their bars are asked for, two each; the mock
    // returns the bars of every day on each request and the duplicates are not stored twice.
    assert!(first.bars_stored >= 180, "{}", first.bars_stored);
    assert_two_pairs(&first);
    assert!(first.pairs.iter().all(|p| p.created));
    assert_eq!(
        count(&s.owner, "SELECT count(*) FROM desk.market_session").await,
        weekdays(LONG, "2026-11-24")
    );
    let stored = first.bars_stored as i64;
    assert_eq!(
        count(&s.owner, "SELECT count(*) FROM desk.calibration_bar").await,
        stored
    );
    assert_eq!(
        count(&s.owner, "SELECT count(*) FROM desk.calibration").await,
        2
    );
    let session: (chrono::DateTime<chrono::Utc>, chrono::DateTime<chrono::Utc>) = sqlx::query_as(
        "SELECT open_at, close_at FROM desk.market_session WHERE session_date = '2026-11-23'",
    )
    .fetch_one(&s.owner)
    .await
    .unwrap();
    assert_eq!(session.0.to_rfc3339(), "2026-11-23T14:30:00+00:00");
    assert_eq!(session.1.to_rfc3339(), "2026-11-23T21:00:00+00:00");
    let requests = bar_requests(&server).await;

    // The same inputs again: sessions already complete are skipped (no bar request), no bar is
    // stored twice, and the identical calibrations (same digest) already exist.
    let second = run(&s.worker, Some(data), &strategies(), s.args.clone())
        .await
        .unwrap();
    assert_eq!(second.bars_stored, 0);
    assert_eq!(bar_requests(&server).await, requests);
    assert!(second.pairs.iter().all(|p| !p.created));
    assert_eq!(
        count(&s.owner, "SELECT count(*) FROM desk.calibration").await,
        2
    );
    assert_eq!(
        count(&s.owner, "SELECT count(*) FROM desk.calibration_bar").await,
        stored
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_job_never_writes_the_live_observation_table(owner: PgPool) {
    let s = setup(owner).await;
    let server = MockServer::start().await;
    mock_venue(&server, LONG).await;
    run(
        &s.worker,
        Some(client(&server)),
        &strategies(),
        s.args.clone(),
    )
    .await
    .unwrap();
    assert_eq!(
        count(&s.owner, "SELECT count(*) FROM desk.market_observation").await,
        0
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_dry_run_stores_no_calibration(owner: PgPool) {
    let s = setup(owner).await;
    let server = MockServer::start().await;
    mock_venue(&server, LONG).await;
    let args = CalibrateArgs {
        dry_run: true,
        ..s.args.clone()
    };
    let report = run(&s.worker, Some(client(&server)), &strategies(), args)
        .await
        .unwrap();
    assert_two_pairs(&report);
    assert!(report.pairs.iter().all(|p| !p.created));
    assert_eq!(
        count(&s.owner, "SELECT count(*) FROM desk.calibration").await,
        0
    );
}

/// A window far short of the 70 sessions the method needs is a normal result (no support), not an
/// error. Dry run: storing such a body is package B/C1's concern (see the report's DESIGN ISSUE).
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_short_window_is_a_result_not_an_error(owner: PgPool) {
    let s = setup(owner).await;
    let server = MockServer::start().await;
    mock_venue(&server, SHORT).await;
    let args = CalibrateArgs {
        from: d(SHORT),
        dry_run: true,
        ..s.args.clone()
    };
    let report = run(&s.worker, Some(client(&server)), &strategies(), args)
        .await
        .unwrap();
    assert_two_pairs(&report);
    assert_eq!(report.bars_stored, 4, "two bars in each of two sessions");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn no_backfill_uses_only_stored_bars(owner: PgPool) {
    let s = setup(owner).await;
    let server = MockServer::start().await;
    mock_venue(&server, LONG).await;
    // Nothing stored yet: a clear refusal, and the venue is never asked.
    let args = CalibrateArgs {
        backfill: false,
        ..s.args.clone()
    };
    let err = run(&s.worker, None, &strategies(), args.clone())
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("no stored session"), "{err}");
    assert_eq!(bar_requests(&server).await, 0);
    // After a backfill the stored history is enough.
    run(
        &s.worker,
        Some(client(&server)),
        &strategies(),
        s.args.clone(),
    )
    .await
    .unwrap();
    let report = run(&s.worker, None, &strategies(), args).await.unwrap();
    assert_eq!(report.bars_stored, 0);
    assert_two_pairs(&report);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn bad_arguments_and_unknown_versions_are_refused(owner: PgPool) {
    let s = setup(owner).await;
    let refuse = |args: CalibrateArgs| {
        let w = s.worker.clone();
        async move {
            run(&w, None, &strategies(), args)
                .await
                .unwrap_err()
                .to_string()
        }
    };
    let base = CalibrateArgs {
        backfill: false,
        ..s.args.clone()
    };
    let e = refuse(CalibrateArgs {
        seed: u64::MAX,
        ..base.clone()
    })
    .await;
    assert!(e.contains("--seed"), "{e}");
    let e = refuse(CalibrateArgs {
        valid_days: 29,
        ..base.clone()
    })
    .await;
    assert!(e.contains("--valid-days"), "{e}");
    let e = refuse(CalibrateArgs {
        from: d("2026-11-25"),
        ..base.clone()
    })
    .await;
    assert!(e.contains("--from"), "{e}");
    let e = refuse(CalibrateArgs {
        versions: vec!["nope@9".into()],
        ..base.clone()
    })
    .await;
    assert!(e.contains("not a Market strategy version"), "{e}");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_single_session_is_too_little_data_not_a_failure(owner: PgPool) {
    let s = setup(owner).await;
    let server = MockServer::start().await;
    mock_venue(&server, "2026-11-24").await;
    let args = CalibrateArgs {
        from: d("2026-11-24"),
        ..s.args.clone()
    };
    let report = run(&s.worker, Some(client(&server)), &strategies(), args)
        .await
        .unwrap();
    assert_eq!(report.pairs.len(), 2);
    assert!(report
        .pairs
        .iter()
        .all(|p| !p.model_support && p.support_reasons == ["too_little_data"]));
    assert_eq!(
        count(&s.owner, "SELECT count(*) FROM desk.calibration").await,
        0
    );
}

/// A short window (about 40 weekdays) is stored as an unsupported calibration.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_short_window_is_stored_as_unsupported(owner: PgPool) {
    let s = setup(owner).await;
    let server = MockServer::start().await;
    mock_venue(&server, "2026-10-01").await;
    let args = CalibrateArgs {
        from: d("2026-10-01"),
        ..s.args.clone()
    };
    let report = run(&s.worker, Some(client(&server)), &strategies(), args)
        .await
        .unwrap();
    assert_two_pairs(&report);
    assert!(report.pairs.iter().all(|p| p.created));
    assert_eq!(
        count(
            &s.owner,
            "SELECT count(*) FROM desk.calibration WHERE NOT model_support"
        )
        .await,
        2
    );
    let reasons: Vec<Vec<String>> = report
        .pairs
        .iter()
        .map(|p| p.support_reasons.clone())
        .collect();
    eprintln!("{reasons:?}");
    assert!(
        reasons
            .iter()
            .all(|r| r.iter().any(|c| c == "too_few_sessions")),
        "{reasons:?}"
    );
}

#[test]
fn a_symbol_is_given_only_the_sessions_it_has_bars_for() {
    use calibration::SessionBars;
    use chrono::{Duration, TimeZone, Utc};
    let bar = market::Bar {
        bar: 0,
        start: Utc.with_ymd_and_hms(2026, 1, 5, 14, 30, 0).unwrap(),
        open: dec!(100),
        high: dec!(100),
        low: dec!(100),
        close: dec!(100),
        volume: 1,
    };
    let sess = |i: i64, has: bool| SessionBars {
        date: d("2026-01-05") + Duration::days(i),
        open_at: Utc.with_ymd_and_hms(2026, 1, 5, 14, 30, 0).unwrap() + Duration::days(i),
        close_at: Utc.with_ymd_and_hms(2026, 1, 5, 21, 0, 0).unwrap() + Duration::days(i),
        bars: if has { vec![bar.clone()] } else { vec![] },
    };
    // the last two sessions have no bars: they are dropped, so the pair's own last session is day 2
    let kept = own_sessions(vec![
        sess(0, true),
        sess(1, true),
        sess(2, true),
        sess(3, false),
        sess(4, false),
    ]);
    assert_eq!(kept.len(), 3);
    assert_eq!(kept.last().unwrap().date, d("2026-01-07"));
    // fewer than two sessions with bars: nothing is dropped (the pure job reports too little data)
    let all = own_sessions(vec![sess(0, true), sess(1, false), sess(2, false)]);
    assert_eq!(all.len(), 3);
}

/// Historical quotes for any window: one quote a second after `start`, bid 190.00 / ask 190.10.
struct Quotes;
impl Respond for Quotes {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let start = req
            .url
            .query_pairs()
            .find(|(k, _)| k == "start")
            .map(|(_, v)| v.parse::<chrono::DateTime<chrono::Utc>>().unwrap())
            .unwrap();
        let t = (start + chrono::Duration::seconds(1)).to_rfc3339();
        ResponseTemplate::new(200).set_body_json(json!({
            "quotes": [{"t": t, "bp": 190.00, "bs": 1, "ap": 190.10, "as": 1, "c": ["R"]}],
            "symbol": "AAPL", "next_page_token": null
        }))
    }
}

async fn quote_requests(server: &MockServer) -> usize {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == "/v2/stocks/AAPL/quotes")
        .count()
}

async fn cost_models(owner: &PgPool) -> Vec<(String, serde_json::Value, String)> {
    sqlx::query_as(
        "SELECT method_version, cost_model, data_digest FROM desk.calibration
          ORDER BY method_version, strategy_version_id",
    )
    .fetch_all(owner)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn served_quotes_measure_the_cost_and_a_calib1_row_is_superseded_not_updated(owner: PgPool) {
    let s = setup(owner).await;
    // an older calib@1 row of the same pair
    let mut old = body(None, None);
    old.method_version = "calib@1".into();
    let mut t = tx::scoped(&s.worker, s.args.tenant).await.unwrap();
    storage::calibration::insert(&mut t, s.args.connection, &old)
        .await
        .unwrap();
    t.commit().await.unwrap();
    let before = cost_models(&s.owner).await;

    let server = MockServer::start().await;
    mock_venue(&server, LONG).await;
    Mock::given(method("GET"))
        .and(path("/v2/stocks/AAPL/quotes"))
        .respond_with(Quotes)
        .mount(&server)
        .await;
    let data = client(&server);
    let first = run(&s.worker, Some(data.clone()), &strategies(), s.args.clone())
        .await
        .unwrap();
    assert!(first.pairs.iter().all(|p| p.created));
    let asked = quote_requests(&server).await;
    // 126 sessions: every 5th (26) and the last 5 (one shared), six instants each
    assert_eq!(asked, (26 + 4) * 6);
    assert_eq!(
        count(
            &s.owner,
            "SELECT count(*) FROM desk.spread_sample WHERE source = 'history' AND feed = 'iex'"
        )
        .await,
        asked as i64
    );
    let rows = cost_models(&s.owner).await;
    // the calib@1 row is untouched; the new calib@2 rows carry the measured model
    assert_eq!(rows[0], before[0]);
    let new: Vec<_> = rows.iter().filter(|r| r.0 == "calib@2").collect();
    assert_eq!(new.len(), 2);
    for (_, cost, _) in &new {
        // (190.10 - 190.00) / 380.10 x 10000 = 2.6309 bp, p75 rounded up to 0.01
        assert_eq!(cost["half_spread_source"], "history_iex");
        assert_eq!(cost["half_spread_bp"], "2.64");
        assert_eq!(cost["half_spread_samples"], 180);
        assert_eq!(cost["half_spread_sessions"], 30);
    }

    // the same inputs: no quote asked again, the same digests, nothing new stored
    let second = run(&s.worker, Some(data), &strategies(), s.args.clone())
        .await
        .unwrap();
    assert_eq!(quote_requests(&server).await, asked);
    assert!(second.pairs.iter().all(|p| !p.created));
    assert_eq!(cost_models(&s.owner).await, rows);
}

/// Seeds `n` venue fills of `order_type` with `slippage_bp` each for the connection's account,
/// as the superuser and without the executions behind them (test only).
async fn seed_fills(owner: &PgPool, s: &Setup, order_type: &str, slippage_bp: &str, n: i32) {
    let mut c = owner.begin().await.unwrap();
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *c)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO desk.fill_quality (tenant_id, account_id, environment, source_key,
            broker_execution_id, intent_id, kind, order_type, side, gateway, modelled_usd,
            realized_usd, slippage_bp, fill_qty, intent_filled_qty, intent_qty, filled_fraction,
            venue_time)
         SELECT bc.tenant_id, bc.account_id, bc.environment, 'exec:' || $2 || g, $2 || g,
                gen_random_uuid(), 'exit', $2, 'sell', 'alpaca_paper', 100, 100, $3::numeric,
                1, 1, 1, 1, now() - g * interval '1 minute'
           FROM desk.broker_connection bc, generate_series(1, $4) g
          WHERE bc.connection_id = $1",
    )
    .bind(s.args.connection.as_uuid())
    .bind(order_type)
    .bind(slippage_bp)
    .bind(n)
    .execute(&mut *c)
    .await
    .unwrap();
    c.commit().await.unwrap();
}

/// Firm review #4: at least 50 measured venue fills raise the stored cost model (never lower it),
/// fewer leave it; the values stored are the ones used, so the digest carries them.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn measured_slippage_raises_the_stored_cost_model(owner: PgPool) {
    let s = setup(owner).await;
    seed_fills(&s.owner, &s, "stop", "7.123", 50).await;
    seed_fills(&s.owner, &s, "limit", "9", 49).await;
    let (account, env): (uuid::Uuid, String) = sqlx::query_as(
        "SELECT account_id, environment::text FROM desk.broker_connection WHERE connection_id = $1",
    )
    .bind(s.args.connection.as_uuid())
    .fetch_one(&s.owner)
    .await
    .unwrap();
    assert_eq!(env, "paper");
    let fills = Some((
        domain::ids::AccountId::from_uuid(account),
        domain::enums::Environment::Paper,
    ));
    let server = MockServer::start().await;
    mock_venue(&server, LONG).await;
    let data = client(&server);
    let first = run_measured(
        &s.worker,
        Some(data.clone()),
        &strategies(),
        s.args.clone(),
        fills,
    )
    .await
    .unwrap();
    assert!(first.pairs.iter().all(|p| p.created));
    let rows = cost_models(&s.owner).await;
    assert_eq!(rows.len(), 2);
    for (_, cost, _) in &rows {
        // 7.123 rounded up to 0.01; 49 limit fills are too few to move the 2 bp constant.
        assert_eq!(cost["stop_slippage_bp"], "7.13");
        assert_eq!(cost["slippage_bp"], "2");
    }
    // The same inputs: the same digests, nothing new stored.
    let again = run_measured(
        &s.worker,
        Some(data.clone()),
        &strategies(),
        s.args.clone(),
        fills,
    )
    .await
    .unwrap();
    assert!(again.pairs.iter().all(|p| !p.created));
    // Without the account (the plain job), the constants: a new digest, so new rows.
    let plain = run(&s.worker, Some(data), &strategies(), s.args.clone())
        .await
        .unwrap();
    assert!(plain.pairs.iter().all(|p| p.created));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_refused_sampler_leaves_the_default_cost(owner: PgPool) {
    let s = setup(owner).await;
    let server = MockServer::start().await;
    mock_venue(&server, LONG).await;
    Mock::given(method("GET"))
        .and(path("/v2/stocks/AAPL/quotes"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({
            "code": 40310000, "message": "subscription does not permit querying recent SIP data"
        })))
        .mount(&server)
        .await;
    let report = run(
        &s.worker,
        Some(client(&server)),
        &strategies(),
        s.args.clone(),
    )
    .await
    .unwrap();
    assert_two_pairs(&report);
    // the first refusal stops the sampling for the job
    assert_eq!(quote_requests(&server).await, 1);
    assert_eq!(
        count(&s.owner, "SELECT count(*) FROM desk.spread_sample").await,
        0
    );
    for (_, cost, _) in cost_models(&s.owner).await {
        assert_eq!(cost["half_spread_source"], "default");
        assert_eq!(cost["half_spread_bp"], "3");
        assert_eq!(cost["half_spread_samples"], 0);
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn daily_bar_versions_are_left_to_the_daily_job(owner: PgPool) {
    let s = setup(owner).await;
    let server = MockServer::start().await;
    mock_venue(&server, LONG).await;
    let data = client(&server);
    // every Market version: none of the daily-horizon ones (daily engine, pooled gap-drift) is
    // replayed on minute bars
    let all = CalibrateArgs {
        versions: vec![],
        dry_run: true,
        ..s.args.clone()
    };
    let report = run(&s.worker, Some(data.clone()), &strategies(), all)
        .await
        .unwrap();
    assert!(!report.pairs.is_empty());
    assert!(report.pairs.iter().all(|p| ![
        "daily-reversal@1",
        "relative-strength@1",
        "gap-drift@1"
    ]
    .contains(&p.strategy_version_id.as_str())));
    // named alongside an intraday version: skipped, the intraday one still runs
    let named = CalibrateArgs {
        versions: vec!["daily-reversal@1".into(), "ema-crossover@1".into()],
        dry_run: true,
        ..s.args.clone()
    };
    let report = run(&s.worker, Some(data), &strategies(), named)
        .await
        .unwrap();
    let ids: Vec<_> = report
        .pairs
        .iter()
        .map(|p| p.strategy_version_id.as_str())
        .collect();
    assert_eq!(ids, ["ema-crossover@1"]);
}
