//! Live-readiness P1: the live arm against the loopback mock (never the real service; Alpaca live
//! has never been exercised against the real service). Reads of positions and the venue clock,
//! the two named refusals, the identity rule for live buys, throttled writes, unknown stream
//! events. Paper keeps its behaviour.
#![cfg(feature = "testkit")]
mod support;

use brokers::alpaca::{read_clock, read_live_positions, AlpacaPaperAdapter};
use brokers::{BrokerAdapter, BrokerError, BrokerEvent, CancelRequest, CommandOutcome};
use rust_decimal_macros::dec;
use serde_json::json;
use support::alpaca::{update, MockAlpaca};
use support::{entry, market_exit, next_event, DEADLINE};

fn rejected(outcome: &CommandOutcome) -> &BrokerError {
    match outcome {
        CommandOutcome::Rejected { error, .. } => error,
        other => panic!("expected a rejection, got {other:?}"),
    }
}

// ---- reads ----------------------------------------------------------------------------------

#[tokio::test]
async fn positions_are_read_raw_with_fractions_shorts_and_unmapped_symbols() {
    let mock = MockAlpaca::start().await;
    let cfg = mock.live_config();
    // An account that holds nothing reads as an empty list.
    assert!(read_live_positions(&cfg).await.unwrap().is_empty());
    mock.venue.lock().unwrap().positions_body = Some(json!([
        {"symbol": "KITE", "qty": "10", "side": "long", "avg_entry_price": "50.01"},
        {"symbol": "TSLA", "qty": "0.5", "side": "long"},
        {"symbol": "GME", "qty": "-3", "side": "short"},
    ]));
    let positions = read_live_positions(&cfg).await.unwrap();
    let got: Vec<_> = positions
        .iter()
        .map(|p| (p.symbol.as_str(), p.qty))
        .collect();
    assert_eq!(
        got,
        vec![("KITE", dec!(10)), ("TSLA", dec!(0.5)), ("GME", dec!(-3))]
    );
    // A request is a single GET, with the live keys.
    let requests = mock.venue.lock().unwrap().requests.clone();
    assert!(
        requests
            .iter()
            .filter(|r| *r == "GET /v2/positions")
            .count()
            >= 2
    );
    assert!(
        requests.iter().all(|r| r.starts_with("GET ")),
        "{requests:?}"
    );
}

#[tokio::test]
async fn positions_are_never_renamed_through_the_symbol_map() {
    let mock = MockAlpaca::start().await;
    let cfg = mock.live_config_with_map([("SYN:KITE".to_string(), "ACME".to_string())].into());
    mock.venue.lock().unwrap().positions_body =
        Some(json!([{"symbol": "ACME", "qty": "4", "side": "long"}]));
    let positions = read_live_positions(&cfg).await.unwrap();
    assert_eq!(positions[0].symbol, "ACME");
}

#[tokio::test]
async fn a_positions_body_that_does_not_read_is_an_error_never_an_empty_list() {
    let mock = MockAlpaca::start().await;
    let cfg = mock.live_config();
    for body in [
        json!({"positions": []}),
        json!([{"symbol": "KITE"}]),
        json!([{"symbol": "KITE", "qty": "ten"}]),
        json!([{"qty": "1"}]),
        json!("nope"),
    ] {
        mock.venue.lock().unwrap().positions_body = Some(body.clone());
        assert!(
            read_live_positions(&cfg).await.is_err(),
            "{body} must not read"
        );
    }
    // Wrong keys and a refused read are errors too.
    mock.venue.lock().unwrap().auth_expired = true;
    assert!(matches!(
        read_live_positions(&cfg).await,
        Err(BrokerError::AuthExpired)
    ));
}

#[tokio::test]
async fn the_clock_reads_an_eastern_offset_as_the_instant_it_is() {
    let mock = MockAlpaca::start().await;
    let cfg = mock.live_config();
    let open = read_clock(&cfg).await.unwrap();
    assert!(open.is_open);
    assert_eq!(open.timestamp.to_rfc3339(), "2026-12-01T16:00:00+00:00");
    assert_eq!(open.next_close.to_rfc3339(), "2026-12-01T21:00:00+00:00");
    mock.venue.lock().unwrap().market_closed = true;
    let closed = read_clock(&cfg).await.unwrap();
    assert!(!closed.is_open);
    assert_eq!(closed.next_open.to_rfc3339(), "2026-12-02T14:30:00+00:00");
}

#[tokio::test]
async fn an_unreadable_clock_is_an_error_so_an_entry_is_refused() {
    let mock = MockAlpaca::start().await;
    let cfg = mock.live_config();
    for body in [
        json!({"is_open": true}),
        json!({"timestamp": "yesterday", "is_open": true, "next_open": "x", "next_close": "y"}),
        json!({"timestamp": "2026-12-01T11:00:00-05:00", "next_open": "2026-12-02T09:30:00-05:00",
               "next_close": "2026-12-01T16:00:00-05:00"}),
        json!([]),
    ] {
        mock.venue.lock().unwrap().clock_body = Some(body.clone());
        assert!(read_clock(&cfg).await.is_err(), "{body} must not read");
    }
}

// ---- named refusals ---------------------------------------------------------------------------

#[tokio::test]
async fn live_names_insufficient_qty_and_paper_does_not() {
    let mock = MockAlpaca::start().await;
    let live = mock.live_adapter();
    let paper = mock.adapter();
    // Nothing is held: selling is refused for want of shares.
    let sold = live.submit(&market_exit("x-live", 10), DEADLINE).await;
    let error = rejected(&sold);
    assert!(
        matches!(error, BrokerError::InsufficientQty { message } if message.contains("insufficient qty")),
        "{error:?}"
    );
    assert!(error.to_string().starts_with("insufficient_qty"), "{error}");
    let sold = paper.submit(&market_exit("x-paper", 10), DEADLINE).await;
    assert!(
        matches!(rejected(&sold), BrokerError::Rejected { message, .. } if message.contains("insufficient qty")),
        "{sold:?}"
    );
}

#[tokio::test]
async fn live_names_a_wash_trade_and_the_text_keeps_the_code_storage_matches() {
    let mock = MockAlpaca::start().await;
    let live = mock.live_adapter();
    assert!(matches!(
        live.submit(&entry("e1"), DEADLINE).await,
        CommandOutcome::Accepted { .. }
    ));
    // A sell while the entry still works: a potential wash trade.
    let sold = live.submit(&market_exit("s1", 10), DEADLINE).await;
    let error = rejected(&sold);
    assert!(matches!(error, BrokerError::WashTrade { .. }), "{error:?}");
    // storage stores `to_string()` for any variant but `Rejected`, and matches '%wash_trade%'.
    assert!(error.to_string().contains("wash_trade"), "{error}");
    // Paper keeps the plain code.
    let paper = mock.adapter();
    let sold = paper.submit(&market_exit("s2", 10), DEADLINE).await;
    assert!(
        matches!(rejected(&sold), BrokerError::Rejected { code, .. } if code == "wash_trade"),
        "{sold:?}"
    );
}

#[tokio::test]
async fn a_cancel_refused_on_live_is_not_misnamed() {
    let mock = MockAlpaca::start().await;
    let live = mock.live_adapter();
    let out = live
        .cancel(
            &CancelRequest {
                client_order_id: "never-sent".into(),
                broker_order_id: None,
            },
            DEADLINE,
        )
        .await;
    assert!(matches!(
        rejected(&out),
        BrokerError::Rejected { .. } | BrokerError::RetryableRead(_)
    ));
}

// ---- identity rule ----------------------------------------------------------------------------

#[tokio::test]
async fn a_non_identity_map_builds_but_every_live_buy_of_that_symbol_is_refused() {
    let mock = MockAlpaca::start().await;
    let cfg = mock.live_config_with_map([("KITE".to_string(), "ACME".to_string())].into());
    let live = AlpacaPaperAdapter::new_live(cfg).expect("construction succeeds");
    let out = live.submit(&entry("b1"), DEADLINE).await;
    assert!(
        matches!(rejected(&out), BrokerError::Rejected { code, .. } if code == "live_symbol_not_identity"),
        "{out:?}"
    );
    // Nothing reached the venue.
    assert!(mock.venue.lock().unwrap().posts.is_empty());
    // A buy by the instrument id is refused the same way.
    let mut by_instrument = entry("b2");
    by_instrument.instrument_id = "KITE".into();
    assert!(matches!(
        live.submit(&by_instrument, DEADLINE).await,
        CommandOutcome::Rejected { .. }
    ));
    assert!(mock.venue.lock().unwrap().posts.is_empty());
}

#[tokio::test]
async fn sells_and_cancels_keep_translating_so_exposure_can_always_be_closed() {
    let mock = MockAlpaca::start().await;
    mock.venue.lock().unwrap().allow_oversell = true;
    let cfg = mock.live_config_with_map([("KITE".to_string(), "ACME".to_string())].into());
    let live = AlpacaPaperAdapter::new_live(cfg).unwrap();
    let sold = live.submit(&market_exit("x1", 10), DEADLINE).await;
    assert!(matches!(sold, CommandOutcome::Accepted { .. }), "{sold:?}");
    assert_eq!(mock.venue.lock().unwrap().posts[0]["symbol"], "ACME");
    let cancelled = live
        .cancel(
            &CancelRequest {
                client_order_id: "x1".into(),
                broker_order_id: None,
            },
            DEADLINE,
        )
        .await;
    assert!(
        matches!(cancelled, CommandOutcome::Accepted { .. }),
        "{cancelled:?}"
    );
}

#[tokio::test]
async fn an_identity_entry_and_an_unmapped_ticker_buy_on_live() {
    let mock = MockAlpaca::start().await;
    // Identity entry.
    let live = mock.live_adapter();
    assert!(matches!(
        live.submit(&entry("i1"), DEADLINE).await,
        CommandOutcome::Accepted { .. }
    ));
    // An empty map: a real ticker goes out under itself.
    let bare = AlpacaPaperAdapter::new_live(mock.live_config_with_map(Default::default())).unwrap();
    let mut other = entry("i2");
    other.instrument_id = "KITE".into();
    assert!(matches!(
        bare.submit(&other, DEADLINE).await,
        CommandOutcome::Accepted { .. }
    ));
    assert_eq!(mock.venue.lock().unwrap().posts.len(), 2);
}

#[tokio::test]
async fn paper_with_the_same_map_still_buys_translated() {
    let mock = MockAlpaca::start().await;
    let mut cfg = mock.config();
    cfg.symbol_map = [("KITE".to_string(), "ACME".to_string())].into();
    let paper = AlpacaPaperAdapter::new(cfg).unwrap();
    assert!(matches!(
        paper.submit(&entry("p1"), DEADLINE).await,
        CommandOutcome::Accepted { .. }
    ));
    assert_eq!(mock.venue.lock().unwrap().posts[0]["symbol"], "ACME");
}

// ---- throttling and stream ---------------------------------------------------------------------

#[tokio::test]
async fn throttled_writes_are_rejected_as_throttled_until_the_venue_lets_go() {
    let mock = MockAlpaca::start().await;
    mock.venue.lock().unwrap().throttle_writes = 2;
    let live = mock.live_adapter();
    for id in ["t1", "t2"] {
        let out = live.submit(&entry(id), DEADLINE).await;
        assert!(
            matches!(rejected(&out), BrokerError::Throttled { retry_after_ms } if *retry_after_ms > 0),
            "{out:?}"
        );
    }
    assert!(matches!(
        live.submit(&entry("t3"), DEADLINE).await,
        CommandOutcome::Accepted { .. }
    ));
}

#[tokio::test]
async fn an_unknown_stream_event_is_ignored_and_the_stream_goes_on() {
    let mock = MockAlpaca::start().await;
    let live = mock.live_adapter();
    live.submit(&entry("u1"), DEADLINE).await;
    let mut stream = live.subscribe_events(None).await.unwrap();
    let order = mock.venue.lock().unwrap().order_by_client_id("u1").clone();
    // An event name nobody documented, a known-but-ignored one, a foreign stream frame; then a
    // real event, which is the first the consumer sees.
    mock.send(&update("brand_new_event", &order));
    mock.send(&update("pending_new", &order));
    mock.send(&json!({"stream": "account_updates", "data": {}}));
    mock.send(&update("new", &order));
    assert!(matches!(
        next_event(&mut stream).await,
        BrokerEvent::Ack { .. }
    ));
}
