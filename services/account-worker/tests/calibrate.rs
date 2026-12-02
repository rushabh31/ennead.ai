//! Market calibration package D: the backfill and the calibrate job against a local mock of the
//! Alpaca data host (no real service is ever called) and a fresh database as the worker role.
use account_worker::calibrate::{
    cost_model, own_sessions, run, score_bp, us_eastern_offset, CalibrateArgs, CalibrateReport,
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
use wiremock::{Mock, MockServer, ResponseTemplate};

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

#[test]
fn the_cost_model_uses_the_floor_until_enough_quotes_exist() {
    let fee = dec!(0.00);
    let floor = cost_model(None, fee);
    assert_eq!(floor.half_spread_bp, dec!(3));
    assert_eq!(floor.half_spread_source, "floor");
    assert_eq!(
        (floor.slippage_bp, floor.stop_slippage_bp),
        (dec!(2), dec!(5))
    );
    // Fewer than 500 quotes: the floor, even for a wide median.
    assert_eq!(
        cost_model(Some((dec!(9), 499)), fee).half_spread_source,
        "floor"
    );
    assert_eq!(
        cost_model(Some((dec!(9), 499)), fee).half_spread_bp,
        dec!(3)
    );
    // 500 quotes: the median when it is above the floor, the floor when it is below.
    let wide = cost_model(Some((dec!(9), 500)), dec!(0.35));
    assert_eq!(
        (
            wide.half_spread_bp,
            wide.half_spread_source.as_str(),
            wide.fee_per_execution
        ),
        (dec!(9), "stored_quotes", dec!(0.35))
    );
    assert_eq!(
        cost_model(Some((dec!(1.5), 900)), fee).half_spread_bp,
        dec!(3)
    );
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
