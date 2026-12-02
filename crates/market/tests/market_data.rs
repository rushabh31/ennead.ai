//! BE-MARKET: staleness, session hours, allowlist, news dedup and the evidence policy.
use chrono::{DateTime, Duration, FixedOffset, NaiveDate, Utc};
use market::news::{cluster_news, resolve_news, similar_headlines, NewsWindow};
use market::policy::{
    market_run_eligibility, qualifying_event, AbstainReason, MarketRunInputs,
    NewsVerificationPolicy,
};
use market::session::{
    entry_hours_ok, session_at_offset, session_bars, session_state, sessions_from_venue,
    HoursPolicy, SessionState,
};
use market::staleness::{assess, Freshness, StalenessLimits};
use market::universe::{is_venue_symbol, Universe, UniverseError};
use market::{
    CalendarDay, FixtureSource, MarketBar, MarketDataSource, NewsItem, NewsSource, RunSource,
    VenueClock, Verification,
};
use rust_decimal_macros::dec;

fn t(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

fn off(s: &str) -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339(s).unwrap()
}

// ---------- staleness ----------

#[test]
fn staleness_is_wall_age_from_the_venue_timestamp() {
    let now = t("2026-12-01T15:00:00Z");
    let lim = StalenessLimits::default();
    assert_eq!(assess(None, now, lim), Freshness::NoData);
    assert_eq!(
        assess(Some(now - Duration::seconds(60)), now, lim),
        Freshness::Fresh { age_ms: 60_000 }
    );
    assert_eq!(
        assess(Some(now - Duration::milliseconds(60_001)), now, lim),
        Freshness::Stale { age_ms: 60_001 }
    );
    // Small skew is tolerated as age 0; more is a clock problem, never "fresh".
    assert_eq!(
        assess(Some(now + Duration::seconds(2)), now, lim),
        Freshness::Fresh { age_ms: 0 }
    );
    assert_eq!(
        assess(Some(now + Duration::milliseconds(2_001)), now, lim),
        Freshness::ClockSkew { ahead_ms: 2_001 }
    );
}

#[test]
fn only_fresh_admits_an_entry() {
    assert!(!Freshness::Fresh { age_ms: 1 }.blocks_entry());
    for f in [
        Freshness::Stale { age_ms: 1 },
        Freshness::NoData,
        Freshness::ClockSkew { ahead_ms: 9_999 },
        Freshness::NotAllowed,
    ] {
        assert!(f.blocks_entry(), "{f:?}");
    }
    assert_eq!(Freshness::Stale { age_ms: 1 }.code(), "stale_data");
}

#[test]
fn stored_threshold_overrides_the_default() {
    let now = t("2026-12-01T15:00:00Z");
    let tight = StalenessLimits {
        max_age_ms: 5_000,
        ..Default::default()
    };
    assert!(assess(Some(now - Duration::seconds(6)), now, tight).blocks_entry());
}

// ---------- session hours ----------

fn day(date: &str) -> CalendarDay {
    CalendarDay {
        date: date.parse().unwrap(),
        open: "09:30".into(),
        close: "16:00".into(),
    }
}

#[test]
fn calendar_times_use_the_venue_offset_in_standard_and_daylight_time() {
    let winter =
        session_at_offset(&day("2026-12-01"), FixedOffset::west_opt(5 * 3600).unwrap()).unwrap();
    assert_eq!(winter.open_at, t("2026-12-01T14:30:00Z"));
    assert_eq!(winter.close_at, t("2026-12-01T21:00:00Z"));
    let summer =
        session_at_offset(&day("2026-07-01"), FixedOffset::west_opt(4 * 3600).unwrap()).unwrap();
    assert_eq!(summer.open_at, t("2026-07-01T13:30:00Z"));
    assert_eq!(summer.close_at, t("2026-07-01T20:00:00Z"));
    let compact = CalendarDay {
        open: "0930".into(),
        close: "1300".into(),
        ..day("2026-11-27")
    };
    let half = session_at_offset(&compact, FixedOffset::west_opt(5 * 3600).unwrap()).unwrap();
    assert_eq!(half.close_at, t("2026-11-27T18:00:00Z"));
}

#[test]
fn sessions_come_only_from_days_the_venue_clock_dates() {
    // Friday before the November DST change: today is -04:00, next open (Monday) is -05:00.
    let clock = VenueClock {
        timestamp: off("2026-10-30T10:00:00-04:00"),
        is_open: true,
        next_open: off("2026-11-02T09:30:00-05:00"),
        next_close: off("2026-10-30T16:00:00-04:00"),
    };
    let days = [day("2026-10-30"), day("2026-11-02"), day("2026-11-03")];
    let s = sessions_from_venue(&days, &clock).unwrap();
    assert_eq!(s.len(), 2, "2026-11-03 cannot be dated from this clock");
    assert_eq!(s[0].open_at, t("2026-10-30T13:30:00Z"));
    assert_eq!(s[1].open_at, t("2026-11-02T14:30:00Z"));
}

#[test]
fn a_calendar_that_contradicts_the_clock_is_refused() {
    let clock = VenueClock {
        timestamp: off("2026-11-27T10:00:00-05:00"),
        is_open: true,
        next_open: off("2026-11-30T09:30:00-05:00"),
        // Half day: the venue closes at 13:00, the calendar row says 16:00.
        next_close: off("2026-11-27T13:00:00-05:00"),
    };
    assert!(sessions_from_venue(&[day("2026-11-27")], &clock).is_err());
}

#[test]
fn session_state_and_regular_hours() {
    let s =
        session_at_offset(&day("2026-12-01"), FixedOffset::west_opt(5 * 3600).unwrap()).unwrap();
    let at = |x: &str| session_state(&[s], t(x));
    assert_eq!(
        at("2026-12-01T14:30:00Z"),
        SessionState::Open { session: s }
    );
    assert_eq!(
        at("2026-12-01T20:59:59Z"),
        SessionState::Open { session: s }
    );
    assert_eq!(
        at("2026-12-01T21:00:00Z"),
        SessionState::AfterClose { session: s }
    );
    assert_eq!(
        at("2026-12-01T14:29:59Z"),
        SessionState::PreOpen { session: s }
    );
    assert_eq!(at("2026-12-03T15:00:00Z"), SessionState::NoSession);
    assert_eq!(
        session_state(&[], t("2026-12-01T15:00:00Z")),
        SessionState::NoSession
    );

    let open = at("2026-12-01T15:00:00Z");
    let closed = at("2026-12-01T22:00:00Z");
    assert!(entry_hours_ok(&open, HoursPolicy::RegularOnly));
    assert!(!entry_hours_ok(&closed, HoursPolicy::RegularOnly));
    assert!(!entry_hours_ok(
        &SessionState::NoSession,
        HoursPolicy::RegularOnly
    ));
    assert!(entry_hours_ok(&closed, HoursPolicy::AllowOutside));
}

fn bar(
    symbol: &str,
    start: &str,
    close: rust_decimal::Decimal,
    volume: rust_decimal::Decimal,
) -> MarketBar {
    MarketBar {
        symbol: symbol.into(),
        start: t(start),
        open: close,
        high: close,
        low: close,
        close,
        volume,
        trade_count: None,
        vwap: None,
        received_at: t(start) + Duration::minutes(1),
        feed: "iex".into(),
    }
}

#[test]
fn ingested_bars_become_session_bars_indexed_from_the_open() {
    let s =
        session_at_offset(&day("2026-12-01"), FixedOffset::west_opt(5 * 3600).unwrap()).unwrap();
    let bars = [
        bar("AAPL", "2026-12-01T14:29:00Z", dec!(1), dec!(1)), // before open
        bar("AAPL", "2026-12-01T14:32:00Z", dec!(189.37), dec!(300)),
        bar("AAPL", "2026-12-01T14:30:00Z", dec!(189.10), dec!(100)),
        bar("MSFT", "2026-12-01T14:31:00Z", dec!(400), dec!(5)), // other symbol
        bar("AAPL", "2026-12-01T14:33:00Z", dec!(190), dec!(7)), // still open at now
    ];
    let out = session_bars(&bars, "AAPL", &s, t("2026-12-01T14:33:30Z")).unwrap();
    assert_eq!(out.iter().map(|b| b.bar).collect::<Vec<_>>(), [0, 2]);
    assert_eq!(out[1].close, dec!(189.37));
    assert_eq!(out[1].volume, 300);
    let fractional = [bar("AAPL", "2026-12-01T14:30:00Z", dec!(1), dec!(0.5))];
    assert!(session_bars(&fractional, "AAPL", &s, t("2026-12-01T15:00:00Z")).is_err());
}

#[test]
fn a_bar_is_closed_only_after_its_minute() {
    let b = bar("AAPL", "2026-12-01T14:30:00Z", dec!(1), dec!(1));
    assert!(!b.is_closed(t("2026-12-01T14:30:59Z")));
    assert!(b.is_closed(t("2026-12-01T14:31:00Z")));
}

// ---------- allowlist ----------

#[test]
fn only_venue_symbols_can_be_listed() {
    for ok in ["AAPL", "F", "BRK.B", "GOOGL"] {
        assert!(is_venue_symbol(ok), "{ok}");
    }
    for bad in [
        "SYN:KITE", "KITE ", "aapl", "", "TOOLONG", "BRK.", "BRK.BBB", "A1",
    ] {
        assert!(!is_venue_symbol(bad), "{bad:?}");
    }
    assert!(matches!(
        Universe::new(["AAPL", "SYN:KITE"]),
        Err(UniverseError::NotASymbol(_))
    ));
    let u = Universe::new(["MSFT", "AAPL", "AAPL"]).unwrap();
    assert_eq!(u.symbols(), ["AAPL", "MSFT"]);
    assert!(u.check("AAPL").is_ok());
    assert_eq!(
        u.check("TSLA"),
        Err(UniverseError::NotAllowed("TSLA".into()))
    );
    // R-E 5: the data API refuses more than 100 symbols per request and ingest does not chunk,
    // so a universe holds at most 100: 100 is accepted, 101 is refused with a clear message.
    let symbols = |n: usize| -> Vec<String> {
        (0..n)
            .map(|i| {
                let b = i as u8;
                String::from_utf8(vec![b'A' + b / 26 % 26, b'A' + b % 26, b'Q']).unwrap()
            })
            .collect()
    };
    assert_eq!(Universe::new(symbols(100)).unwrap().symbols().len(), 100);
    assert_eq!(Universe::new(symbols(101)), Err(UniverseError::TooLarge));
    assert_eq!(
        UniverseError::TooLarge.to_string(),
        "a market universe holds at most 100 symbols (the data feed accepts 100 per request)"
    );
}

// ---------- news ----------

fn item(id: &str, published: &str, headline: &str, symbols: &[&str]) -> NewsItem {
    NewsItem {
        venue_id: id.into(),
        published_at: t(published),
        updated_at: t(published),
        received_at: t(published) + Duration::seconds(5),
        headline: headline.into(),
        source: "benzinga".into(),
        url: None,
        symbols: symbols.iter().map(|s| s.to_string()).collect(),
        verification: Verification::VendorReported,
    }
}

const NOW: &str = "2026-12-01T15:00:00Z";

#[test]
fn syndicated_headlines_about_one_release_count_once() {
    let u = Universe::new(["AAPL"]).unwrap();
    let items = [
        item(
            "1",
            "2026-12-01T14:00:00Z",
            "Apple Q4 earnings beat estimates, revenue up 8%",
            &["AAPL"],
        ),
        item(
            "2",
            "2026-12-01T14:03:00Z",
            "Apple Q4 Earnings Beat Estimates; Revenue Up 8%",
            &["AAPL"],
        ),
        item(
            "3",
            "2026-12-01T14:05:00Z",
            "Apple earnings beat estimates in Q4, revenue up 8%",
            &["AAPL"],
        ),
        item(
            "4",
            "2026-12-01T14:10:00Z",
            "Apple names new chief design officer",
            &["AAPL"],
        ),
    ];
    let clusters = cluster_news(&items, &u, t(NOW), NewsWindow::default());
    assert_eq!(clusters.len(), 2);
    assert_eq!(clusters[0].items.len(), 3);
    let events = resolve_news(&clusters);
    assert_eq!(events.len(), 2);
    let release = &events[0];
    assert_eq!(release.item_count, 3);
    assert_eq!(release.resolved.document_id, "news-cluster:AAPL:1");
    assert_eq!(release.resolved.evidence_ref, "N-1@1");
    assert_eq!(release.resolved.syndicated_copies, ["N-2@1", "N-3@1"]);
    // Vendor news is never an issuer confirmation.
    assert!(!release.resolved.confirmed);
    assert_eq!(release.verification, Verification::VendorReported);
}

#[test]
fn vendor_items_never_resolve_to_a_confirmed_event() {
    let u = Universe::new(["AAPL", "MSFT"]).unwrap();
    let mut items = Vec::new();
    for i in 0..20 {
        items.push(item(
            &i.to_string(),
            "2026-12-01T14:00:00Z",
            &format!(
                "Headline number {i} about something else entirely {}",
                i * 7
            ),
            &["AAPL", "MSFT"],
        ));
    }
    let events = resolve_news(&cluster_news(&items, &u, t(NOW), NewsWindow::default()));
    assert!(!events.is_empty());
    assert!(events
        .iter()
        .all(|e| !e.resolved.confirmed && e.verification == Verification::VendorReported));
}

#[test]
fn stale_unknown_and_future_news_is_ignored() {
    let u = Universe::new(["AAPL"]).unwrap();
    let mut late = item(
        "late",
        "2026-12-01T14:59:00Z",
        "Received after now",
        &["AAPL"],
    );
    late.received_at = t("2026-12-01T15:00:01Z");
    let items = [
        item(
            "old",
            "2026-12-01T10:59:59Z",
            "Older than the window",
            &["AAPL"],
        ),
        item(
            "edge",
            "2026-12-01T11:00:00Z",
            "Exactly at the window edge",
            &["AAPL"],
        ),
        item(
            "future",
            "2026-12-01T15:00:03Z",
            "From the future",
            &["AAPL"],
        ),
        late,
    ];
    let mut future = items[2].clone();
    future.received_at = t("2026-12-01T14:00:00Z"); // known, but stamped ahead of now
    let all = [items[0].clone(), items[1].clone(), future, items[3].clone()];
    let clusters = cluster_news(&all, &u, t(NOW), NewsWindow::default());
    let ids: Vec<&str> = clusters
        .iter()
        .map(|c| c.items[0].venue_id.as_str())
        .collect();
    assert_eq!(ids, ["edge"]);
}

#[test]
fn news_is_matched_against_the_allowlist() {
    let u = Universe::new(["AAPL"]).unwrap();
    let items = [
        item("1", "2026-12-01T14:00:00Z", "Tesla recalls cars", &["TSLA"]),
        item(
            "2",
            "2026-12-01T14:01:00Z",
            "Apple and Tesla sign deal",
            &["TSLA", "AAPL"],
        ),
        item("3", "2026-12-01T14:02:00Z", "Synthetic", &["SYN:KITE"]),
    ];
    let clusters = cluster_news(&items, &u, t(NOW), NewsWindow::default());
    assert_eq!(clusters.len(), 1);
    assert_eq!(clusters[0].symbol, "AAPL");
    assert_eq!(clusters[0].items[0].venue_id, "2");
}

#[test]
fn headline_similarity_is_a_token_jaccard_of_one_half() {
    assert!(similar_headlines(
        "Apple beats estimates",
        "APPLE BEATS ESTIMATES!"
    ));
    assert!(!similar_headlines(
        "Apple beats estimates",
        "Apple names new CFO"
    ));
}

// ---------- evidence policy ----------

fn events_for(items: &[NewsItem]) -> Vec<market::news::NewsEvent> {
    let u = Universe::new(["AAPL"]).unwrap();
    resolve_news(&cluster_news(items, &u, t(NOW), NewsWindow::default()))
}

#[test]
fn the_news_policy_decides_whether_vendor_news_qualifies() {
    let events = events_for(&[item("1", "2026-12-01T14:00:00Z", "Apple beats", &["AAPL"])]);
    assert_eq!(
        qualifying_event(&events, "AAPL", NewsVerificationPolicy::IssuerConfirmed),
        Err(AbstainReason::VendorReportedNotAccepted)
    );
    let e = qualifying_event(&events, "AAPL", NewsVerificationPolicy::VendorReported).unwrap();
    // Accepting it does not relabel it.
    assert_eq!(e.verification, Verification::VendorReported);
    assert!(!e.resolved.confirmed);
    assert_eq!(
        qualifying_event(&events, "MSFT", NewsVerificationPolicy::VendorReported),
        Err(AbstainReason::NoQualifyingEvent)
    );
    assert_eq!(
        NewsVerificationPolicy::default(),
        NewsVerificationPolicy::IssuerConfirmed
    );
}

#[test]
fn an_issuer_confirmed_item_confirms_its_cluster() {
    let mut confirmed = item(
        "1",
        "2026-12-01T14:00:00Z",
        "Apple reports results",
        &["AAPL"],
    );
    confirmed.verification = Verification::IssuerConfirmed;
    let copy = item(
        "2",
        "2026-12-01T14:02:00Z",
        "Apple reports results",
        &["AAPL"],
    );
    let events = events_for(&[confirmed, copy]);
    assert_eq!(events.len(), 1);
    assert!(events[0].resolved.confirmed);
    assert_eq!(events[0].resolved.syndicated_copies, ["N-2@1"]);
    assert!(qualifying_event(&events, "AAPL", NewsVerificationPolicy::IssuerConfirmed).is_ok());
}

fn deps(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| s.to_string()).collect()
}

#[test]
fn market_run_eligibility_checks_in_order() {
    let u = Universe::new(["AAPL"]).unwrap();
    let s =
        session_at_offset(&day("2026-12-01"), FixedOffset::west_opt(5 * 3600).unwrap()).unwrap();
    let open = SessionState::Open { session: s };
    let events = events_for(&[item("1", "2026-12-01T14:00:00Z", "Apple beats", &["AAPL"])]);
    let price_only = deps(&["spread_bp", "dollar_volume", "atr"]);
    let event_deps = deps(&["spread_bp", "dollar_volume", "event_surprise"]);
    let base = |symbol: &'static str| MarketRunInputs {
        symbol,
        universe: &u,
        freshness: Freshness::Fresh { age_ms: 100 },
        session: open,
        hours: HoursPolicy::RegularOnly,
        feature_dependencies: &price_only,
        news_policy: NewsVerificationPolicy::IssuerConfirmed,
        events: &events,
    };
    assert_eq!(market_run_eligibility(&base("AAPL")).unwrap().event, None);
    assert_eq!(
        market_run_eligibility(&base("TSLA")),
        Err(AbstainReason::SymbolNotAllowed)
    );
    let stale = MarketRunInputs {
        freshness: Freshness::Stale { age_ms: 90_000 },
        ..base("AAPL")
    };
    assert_eq!(
        market_run_eligibility(&stale).unwrap_err().code(),
        "stale_data"
    );
    let closed = MarketRunInputs {
        session: SessionState::AfterClose { session: s },
        ..base("AAPL")
    };
    assert_eq!(
        market_run_eligibility(&closed).unwrap_err().code(),
        "outside_regular_hours:after_close"
    );
    // Event continuation, issuer-confirmed policy: vendor news does not qualify.
    let strict = MarketRunInputs {
        feature_dependencies: &event_deps,
        ..base("AAPL")
    };
    assert_eq!(
        market_run_eligibility(&strict),
        Err(AbstainReason::VendorReportedNotAccepted)
    );
    // Vendor-reported policy: the event qualifies, but event_surprise has no real source.
    let vendor = MarketRunInputs {
        feature_dependencies: &event_deps,
        news_policy: NewsVerificationPolicy::VendorReported,
        ..base("AAPL")
    };
    assert_eq!(
        market_run_eligibility(&vendor).unwrap_err().code(),
        "feature_unavailable:event_surprise"
    );
    let no_news = MarketRunInputs {
        feature_dependencies: &event_deps,
        news_policy: NewsVerificationPolicy::VendorReported,
        events: &[],
        ..base("AAPL")
    };
    assert_eq!(
        market_run_eligibility(&no_news),
        Err(AbstainReason::NoQualifyingEvent)
    );
}

// ---------- the fixture implementation ----------

fn fixture() -> market::SessionFixture {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/earnings-session");
    market::load_session(&dir).unwrap()
}

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    // The fixture source resolves immediately; poll once with a no-op waker.
    let waker = std::task::Waker::noop();
    let mut cx = std::task::Context::from_waker(waker);
    let mut f = std::pin::pin!(f);
    match f.as_mut().poll(&mut cx) {
        std::task::Poll::Ready(v) => v,
        std::task::Poll::Pending => panic!("fixture source must be ready"),
    }
}

#[test]
fn the_fixture_reader_is_a_point_in_time_source() {
    let fx = fixture();
    let symbol = fx.bars.instrument_id.clone();
    let as_of = fx.session_start + Duration::minutes(10);
    let src = FixtureSource::new(fx.clone(), as_of);
    assert_eq!(MarketDataSource::run_source(&src), RunSource::Fixture);
    let syms = [symbol.clone()];
    let bars = block_on(src.bars(&syms, fx.session_start, as_of + Duration::hours(9))).unwrap();
    assert_eq!(bars.len(), 10, "bars 0..9 are closed at bar 10");
    assert!(bars.iter().all(|b| b.is_closed(as_of)));
    let clock = block_on(src.clock()).unwrap();
    assert!(clock.is_open);
    let date: NaiveDate = fx.session_start.date_naive();
    let days = block_on(src.calendar(date, date)).unwrap();
    let sessions = sessions_from_venue(&days, &clock).unwrap();
    assert_eq!(sessions[0].open_at, fx.session_start);
    let news = block_on(src.news(&syms, fx.session_start - Duration::days(1), as_of)).unwrap();
    assert!(news.iter().all(|n| n.received_at <= as_of));
}

#[test]
fn only_sane_rows_are_usable() {
    let q = |bid, ask| market::MarketQuote {
        symbol: "AAPL".into(),
        bid,
        ask,
        bid_size: dec!(1),
        ask_size: dec!(1),
        venue_ts: t(NOW),
        received_at: t(NOW),
        feed: "iex".into(),
    };
    assert!(q(dec!(189.30), dec!(189.37)).is_usable());
    assert!(q(dec!(189.30), dec!(189.30)).is_usable());
    assert!(!q(dec!(0), dec!(189.37)).is_usable());
    assert!(!q(dec!(189.30), dec!(0)).is_usable());
    assert!(!q(dec!(189.40), dec!(189.37)).is_usable());
    let mut b = bar("AAPL", "2026-12-01T14:30:00Z", dec!(10), dec!(5));
    assert!(b.is_usable());
    b.high = dec!(9);
    assert!(!b.is_usable());
}
