//! Round 3 broker fixes (FIX-BROKERS): the mock now behaves like the real Alpaca paper run of
//! 2026-12-01. All against local mocks; nothing here touches a real host.
#![cfg(feature = "testkit")]
mod support;

use brokers::alpaca::{AlpacaConfig, AlpacaPaperAdapter, WASH_TRADE};
use brokers::{
    BrokerAdapter, BrokerError, BrokerEvent, CommandOutcome, OrderLookup, OrderRequest,
    SimOrderRole,
};
use execution::Side;
use rust_decimal_macros::dec;
use serde_json::json;
use support::alpaca::{update, MockAlpaca};
use support::{entry, next_event, DEADLINE};

fn stop(client_order_id: &str, qty: i64) -> OrderRequest {
    OrderRequest {
        side: Side::Sell,
        qty,
        order_type: "stop".into(),
        limit_price: None,
        stop_price: Some(dec!(48.00)),
        time_in_force: "gtc".into(),
        role: SimOrderRole::Exit,
        ..entry(client_order_id)
    }
}

fn plain(client_order_id: &str, symbol: &str) -> OrderRequest {
    OrderRequest {
        instrument_id: symbol.into(),
        symbol: symbol.into(),
        ..entry(client_order_id)
    }
}

fn with_map(mock: &MockAlpaca, map: &[(&str, &str)]) -> AlpacaPaperAdapter {
    let mut cfg: AlpacaConfig = mock.config();
    cfg.symbol_map = map
        .iter()
        .map(|(d, v)| (d.to_string(), v.to_string()))
        .collect();
    AlpacaPaperAdapter::new(cfg).unwrap()
}

// ---- 1. wash trade ----

#[tokio::test]
async fn a_stop_while_the_entry_works_is_refused_as_a_wash_trade_and_is_a_business_rejection() {
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    assert!(matches!(
        a.submit(&entry("e"), DEADLINE).await,
        CommandOutcome::Accepted { .. }
    ));
    mock.venue.lock().unwrap().fill("e", 16, "50.05");
    // The entry is partly filled and still working: the venue refuses the opposite side.
    match a.submit(&stop("s", 16), DEADLINE).await {
        CommandOutcome::Rejected {
            error: BrokerError::Rejected { code, message },
            ..
        } => {
            assert_eq!(code, WASH_TRADE);
            assert!(message.contains("wash trade"), "{message}");
        }
        other => panic!("expected a wash trade rejection, got {other:?}"),
    }
    // It is never an expired session and is not retried by the adapter: one POST per submit.
    assert_eq!(mock.venue.lock().unwrap().posts.len(), 2);

    // Once the entry no longer works the same stop is accepted.
    a.cancel(
        &brokers::CancelRequest {
            client_order_id: "e".into(),
            broker_order_id: None,
        },
        DEADLINE,
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(matches!(
        a.submit(&stop("s2", 16), DEADLINE).await,
        CommandOutcome::Accepted { .. }
    ));
}

// ---- 2. the reverse symbol map ----

#[tokio::test]
async fn a_plain_ticker_run_is_not_renamed_to_a_synthetic_desk_symbol() {
    let mock = MockAlpaca::start().await;
    // A Market run bought AAPL as itself (before the map named it; entries under it are refused
    // since), a fixture run trades SYN:KITE as AAPL.
    let seed = mock.adapter();
    seed.submit(&plain("m", "AAPL"), DEADLINE).await;
    mock.venue.lock().unwrap().fill("m", 40, "50.00");
    let a = with_map(&mock, &[("SYN:KITE", "AAPL")]);
    let sell = |cid: &str, symbol: &str| OrderRequest {
        instrument_id: symbol.into(),
        symbol: symbol.into(),
        ..stop(cid, 10)
    };
    assert!(matches!(
        a.submit(&sell("x", "AAPL"), DEADLINE).await,
        CommandOutcome::Accepted { .. }
    ));
    let fills = a.list_fills(None).await.unwrap().fills;
    assert_eq!(fills[0].symbol.as_deref(), Some("AAPL"));
    let open = a.list_open_orders().await.unwrap();
    assert_eq!(open[0].symbol.as_deref(), Some("AAPL"));
    let order = a
        .get_order(&OrderLookup::ByClientId("m".into()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(order.symbol.as_deref(), Some("AAPL"));
    // The venue symbol itself, never the synthetic one, once a plain KITE was traded here.
    seed.submit(&plain("k", "KITE"), DEADLINE).await;
    mock.venue.lock().unwrap().fill("k", 40, "50.00");
    let mut cfg = mock.config();
    cfg.symbol_map = [("SYN:ORLN".to_string(), "KITE".to_string())].into();
    let b = AlpacaPaperAdapter::new(cfg).unwrap();
    assert!(matches!(
        b.submit(&sell("kx", "KITE"), DEADLINE).await,
        CommandOutcome::Accepted { .. }
    ));
    let positions = b.list_positions().await.unwrap();
    let kite = positions.iter().find(|p| p.symbol == "KITE").unwrap();
    assert_eq!(kite.instrument_id, "KITE");
}

#[tokio::test]
async fn an_order_keeps_the_desk_symbol_it_was_sent_for() {
    let mock = MockAlpaca::start().await;
    let a = with_map(&mock, &[("SYN:KITE", "AAPL")]);
    a.submit(&entry("syn"), DEADLINE).await;
    assert_eq!(mock.venue.lock().unwrap().posts[0]["symbol"], "AAPL");
    mock.venue.lock().unwrap().fill("syn", 16, "50.00");
    let open = a.list_open_orders().await.unwrap();
    assert_eq!(open[0].symbol.as_deref(), Some("SYN:KITE"));
    let fill = a.list_fills(None).await.unwrap().fills.remove(0);
    assert_eq!(fill.symbol.as_deref(), Some("SYN:KITE"));
}

#[tokio::test]
async fn an_entry_under_a_venue_symbol_the_map_gave_another_desk_symbol_is_refused() {
    let mock = MockAlpaca::start().await;
    let a = with_map(&mock, &[("SYN:KITE", "AAPL")]);
    // The plain ticker AAPL would trade the same venue instrument as SYN:KITE.
    match a.submit(&plain("e", "AAPL"), DEADLINE).await {
        CommandOutcome::Rejected {
            error: BrokerError::Rejected { code, .. },
            ..
        } => assert_eq!(code, "venue_symbol_taken"),
        other => panic!("{other:?}"),
    }
    assert!(mock.venue.lock().unwrap().posts.is_empty());
    // The mapped desk symbol itself and unrelated plain symbols still trade.
    assert!(matches!(
        a.submit(&entry("syn"), DEADLINE).await,
        CommandOutcome::Accepted { .. }
    ));
    mock.venue.lock().unwrap().fill("syn", 40, "50.00");
    assert!(matches!(
        a.submit(&plain("m", "MSFT"), DEADLINE).await,
        CommandOutcome::Accepted { .. }
    ));
    // A sell (stop, exit) of that symbol is never refused for this reason.
    let sell = OrderRequest {
        instrument_id: "AAPL".into(),
        symbol: "AAPL".into(),
        ..stop("s", 1)
    };
    assert!(matches!(
        a.submit(&sell, DEADLINE).await,
        CommandOutcome::Accepted { .. }
    ));
}

#[test]
fn a_map_whose_venue_symbol_is_another_desk_symbol_is_refused() {
    let mock_cfg = |map: &[(&str, &str)]| AlpacaConfig {
        base_url: "http://127.0.0.1:1".into(),
        stream_url: "ws://127.0.0.1:1/stream".into(),
        key_id: "k".into(),
        secret: "s".into(),
        allow_non_paper_host_for_tests: true,
        symbol_map: map
            .iter()
            .map(|(d, v)| (d.to_string(), v.to_string()))
            .collect(),
    };
    for map in [
        vec![("A", "B"), ("B", "C")],
        vec![("SYN:KITE", "AAPL"), ("AAPL", "MSFT")],
        vec![("SYN:KITE", "AAPL"), ("SYN:ORLN", "AAPL")],
    ] {
        assert!(
            matches!(
                AlpacaPaperAdapter::new(mock_cfg(&map)),
                Err(BrokerError::Scope(_))
            ),
            "{map:?}"
        );
    }
    // A desk symbol that maps to itself is fine.
    assert!(AlpacaPaperAdapter::new(mock_cfg(&[("KITE", "KITE")])).is_ok());
}

// ---- 3. cumulative stream fields ----

#[tokio::test]
async fn stream_fills_carry_each_executions_own_price_and_quantity() {
    let mock = MockAlpaca::start().await;
    mock.venue.lock().unwrap().cumulative_stream_fields = true;
    let a = mock.adapter();
    a.submit(&entry("e"), DEADLINE).await;
    let mut stream = a.subscribe_events(None).await.unwrap();
    let first = mock.venue.lock().unwrap().fill("e", 16, "50.00");
    mock.send(&first);
    let BrokerEvent::Fill(f1) = next_event(&mut stream).await else {
        panic!("expected a fill");
    };
    assert_eq!((f1.qty, f1.price), (16, dec!(50.00)));
    // The second event says qty 40 and the order's average (50.30), not this execution's own.
    let second = mock.venue.lock().unwrap().fill("e", 24, "50.50");
    assert_eq!(second["data"]["qty"], "40");
    mock.send(&second);
    let BrokerEvent::Fill(f2) = next_event(&mut stream).await else {
        panic!("expected a fill");
    };
    assert_eq!((f2.qty, f2.price), (24, dec!(50.50)));
    // Exactly what the activities endpoint lists, so booking never sees a conflict.
    let listed = a.list_fills(None).await.unwrap().fills;
    assert_eq!(listed[0], f1);
    assert_eq!(listed[1], f2);
}

#[tokio::test]
async fn a_stream_fill_the_adapter_cannot_derive_defers_to_the_fill_activity() {
    let mock = MockAlpaca::start().await;
    mock.venue.lock().unwrap().cumulative_stream_fields = true;
    let a = mock.adapter();
    a.submit(&entry("e"), DEADLINE).await;
    // Two executions happen before this stream hears of the second: the adapter never saw the
    // first, so the event's cumulative fields are not the execution's own.
    mock.venue.lock().unwrap().fill("e", 16, "50.00");
    let mut stream = a.subscribe_events(None).await.unwrap();
    let second = mock.venue.lock().unwrap().fill("e", 24, "50.50");
    mock.send(&second);
    let BrokerEvent::Fill(f2) = next_event(&mut stream).await else {
        panic!("expected a fill");
    };
    assert_eq!((f2.qty, f2.price), (24, dec!(50.50)));
    assert_eq!(a.list_fills(None).await.unwrap().fills[1], f2);
}

/// W9 (sign-off review): the execution cannot be derived (the adapter never saw the order's
/// earlier fill) and its FILL activity is not listed yet. The event's own `qty` and `price` may be
/// the order's cumulative figures, so nothing is emitted: the activity sync books the execution
/// with its own figures once the venue lists it.
#[tokio::test]
async fn a_stream_fill_neither_derivable_nor_listed_yet_is_left_to_the_activity_sync() {
    let mock = MockAlpaca::start().await;
    mock.venue.lock().unwrap().cumulative_stream_fields = true;
    let a = mock.adapter();
    a.submit(&entry("e"), DEADLINE).await;
    mock.venue.lock().unwrap().fill("e", 10, "50.00");
    let mut stream = a.subscribe_events(None).await.unwrap();
    // The second execution: the stream reports it before the activities endpoint lists it.
    let (second, late) = {
        let mut venue = mock.venue.lock().unwrap();
        let second = venue.fill("e", 10, "50.50");
        (second, venue.activities.pop().expect("its activity"))
    };
    // Cumulative figures: 20 shares at the order's average, not this execution's 10 at 50.50.
    assert_eq!(second["data"]["qty"], "20");
    assert_eq!(second["data"]["price"], "50.25");
    mock.send(&second);
    let order = mock.venue.lock().unwrap().order_by_client_id("e").clone();
    mock.send(&update("new", &order));
    // The next event is the marker: no fill was emitted for the unlisted execution.
    let next = next_event(&mut stream).await;
    assert!(
        matches!(next, BrokerEvent::Ack { .. }),
        "a fill with the event's own fields was emitted: {next:?}"
    );
    // The venue lists it: the activity sync reads the execution's own quantity and price.
    mock.venue.lock().unwrap().activities.push(late);
    let listed = a.list_fills(None).await.unwrap().fills;
    assert_eq!(listed.len(), 2);
    assert_eq!((listed[1].qty, listed[1].price), (10, dec!(50.50)));
    // The skipped event still moved the order's known progress: the next one is its own delta.
    let third = mock.venue.lock().unwrap().fill("e", 20, "50.10");
    mock.send(&third);
    let BrokerEvent::Fill(f3) = next_event(&mut stream).await else {
        panic!("expected a fill");
    };
    assert_eq!((f3.qty, f3.price), (20, dec!(50.10)));
    assert_eq!(a.list_fills(None).await.unwrap().fills[2], f3);
}

/// W9: the first fill of an order this stream has followed since its `new` event is derivable
/// (nothing was filled before), so it is reported at once even when its FILL activity is not
/// listed yet: the stop for the shares does not wait for the next activity sync.
#[tokio::test]
async fn the_first_fill_of_an_order_seen_new_is_reported_before_its_activity_is_listed() {
    let mock = MockAlpaca::start().await;
    mock.venue.lock().unwrap().cumulative_stream_fields = true;
    let a = mock.adapter();
    a.submit(&entry("e"), DEADLINE).await;
    let mut stream = a.subscribe_events(None).await.unwrap();
    let order = mock.venue.lock().unwrap().order_by_client_id("e").clone();
    mock.send(&update("new", &order));
    assert!(matches!(
        next_event(&mut stream).await,
        BrokerEvent::Ack { .. }
    ));
    let (first, late) = {
        let mut venue = mock.venue.lock().unwrap();
        let first = venue.fill("e", 16, "50.00");
        (first, venue.activities.pop().expect("its activity"))
    };
    mock.send(&first);
    let BrokerEvent::Fill(f1) = next_event(&mut stream).await else {
        panic!("expected a fill");
    };
    assert_eq!((f1.qty, f1.price), (16, dec!(50.00)));
    // Exactly what the activity lists once it appears: booking sees one execution, no conflict.
    mock.venue.lock().unwrap().activities.push(late);
    assert_eq!(a.list_fills(None).await.unwrap().fills[0], f1);
}

/// A late or repeated `new` (with the order's stale zero `filled_qty`) must not reset what the
/// stream already knows: the next fill would be booked at the order's cumulative quantity.
#[tokio::test]
async fn a_repeated_new_event_does_not_reset_the_orders_known_progress() {
    let mock = MockAlpaca::start().await;
    mock.venue.lock().unwrap().cumulative_stream_fields = true;
    let a = mock.adapter();
    a.submit(&entry("e"), DEADLINE).await;
    let mut stream = a.subscribe_events(None).await.unwrap();
    let fresh = mock.venue.lock().unwrap().order_by_client_id("e").clone();
    mock.send(&update("new", &fresh));
    next_event(&mut stream).await;
    let first = mock.venue.lock().unwrap().fill("e", 16, "50.00");
    mock.send(&first);
    let BrokerEvent::Fill(f1) = next_event(&mut stream).await else {
        panic!("expected a fill");
    };
    assert_eq!((f1.qty, f1.price), (16, dec!(50.00)));
    // The same `new` again, still saying nothing is filled.
    mock.send(&update("new", &fresh));
    next_event(&mut stream).await;
    let (second, late) = {
        let mut venue = mock.venue.lock().unwrap();
        let second = venue.fill("e", 24, "50.50");
        (second, venue.activities.pop().expect("its activity"))
    };
    assert_eq!(second["data"]["qty"], "40");
    mock.send(&second);
    let BrokerEvent::Fill(f2) = next_event(&mut stream).await else {
        panic!("expected a fill");
    };
    assert_eq!((f2.qty, f2.price), (24, dec!(50.50)));
    mock.venue.lock().unwrap().activities.push(late);
    assert_eq!(a.list_fills(None).await.unwrap().fills[1], f2);
}

#[tokio::test]
async fn a_stream_price_derived_from_a_rounded_average_never_conflicts_with_the_activity() {
    let mock = MockAlpaca::start().await;
    {
        let mut v = mock.venue.lock().unwrap();
        v.cumulative_stream_fields = true;
        v.average_dp = Some(4);
    }
    let a = mock.adapter();
    a.submit(&entry("e"), DEADLINE).await;
    let mut stream = a.subscribe_events(None).await.unwrap();
    let first = mock.venue.lock().unwrap().fill("e", 3, "10.02");
    mock.send(&first);
    let BrokerEvent::Fill(f1) = next_event(&mut stream).await else {
        panic!("expected a fill");
    };
    assert_eq!((f1.qty, f1.price), (3, dec!(10.02)));
    // The average is now 10.0257 (rounded from 10.025714...): dividing the notional gives
    // 10.029975, which is exact but not the execution's price.
    let second = mock.venue.lock().unwrap().fill("e", 4, "10.03");
    mock.send(&second);
    let BrokerEvent::Fill(f2) = next_event(&mut stream).await else {
        panic!("expected a fill");
    };
    assert_eq!((f2.qty, f2.price), (4, dec!(10.03)));
    let listed = a.list_fills(None).await.unwrap().fills;
    assert_eq!(listed[0], f1);
    assert_eq!(listed[1], f2);
}

// ---- 5. fractional stream events ----

#[tokio::test]
async fn a_fractional_stream_fill_of_a_foreign_order_is_skipped_not_a_reconnect() {
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    a.submit(&entry("e"), DEADLINE).await;
    let mut stream = a.subscribe_events(None).await.unwrap();
    let order = mock.venue.lock().unwrap().order_by_client_id("e").clone();
    let mut foreign = update("partial_fill", &order);
    foreign["data"]["qty"] = json!("1");
    foreign["data"]["price"] = json!("10.00");
    foreign["data"]["order"]["filled_qty"] = json!("1.5");
    mock.send(&foreign);
    let real = mock.venue.lock().unwrap().fill("e", 16, "50.00");
    mock.send(&real);
    // The next event is the real fill: no Disconnected / Reconnected in between.
    assert!(matches!(
        next_event(&mut stream).await,
        BrokerEvent::Fill(f) if f.qty == 16
    ));
}

// ---- 6. no_shorting on paper ----

#[tokio::test]
async fn the_paper_account_read_reports_whether_shorting_is_refused() {
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    assert_eq!(a.read_account().await.unwrap().no_shorting, Some(true));
    // The safe answer is read once, not on every account read.
    a.read_account().await.unwrap();
    let configurations = mock
        .venue
        .lock()
        .unwrap()
        .requests
        .iter()
        .filter(|r| r.contains("/v2/account/configurations"))
        .count();
    assert_eq!(configurations, 1);
    let mock = MockAlpaca::start().await;
    mock.venue.lock().unwrap().shorting_allowed = true;
    let a = mock.adapter();
    assert_eq!(a.read_account().await.unwrap().no_shorting, Some(false));
}

// ---- 7. fee history and replaced_by ----

#[tokio::test]
async fn every_fill_listing_reads_the_whole_fee_history_so_a_canceled_fee_is_seen() {
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    let first = mock
        .venue
        .lock()
        .unwrap()
        .charge_fee("2026-11-20", "KITE", "0.02");
    assert_eq!(a.list_fills(None).await.unwrap().fee_corrections.len(), 1);
    // The history is read again from its start: nothing is consumed by a listing, so a
    // correction the caller failed to book is offered again.
    assert_eq!(a.list_fills(None).await.unwrap().fee_corrections.len(), 1);
    mock.venue
        .lock()
        .unwrap()
        .charge_fee("2026-11-20", "KITE", "0.03");
    assert_eq!(a.list_fills(None).await.unwrap().fee_corrections.len(), 2);
    mock.venue.lock().unwrap().cancel_fee(&first);
    let fees = a.list_fills(None).await.unwrap().fee_corrections;
    assert_eq!(fees.iter().filter(|f| f.canceled).count(), 1);
    assert_eq!(a.reconcile().await.unwrap().fee_corrections.len(), 2);
}

#[tokio::test]
async fn replaced_by_is_followed_only_for_a_replaced_order() {
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    a.submit(&entry("e"), DEADLINE).await;
    a.submit(&plain("f", "AAPL"), DEADLINE).await;
    let other = {
        let mut v = mock.venue.lock().unwrap();
        let other = v.order_by_client_id("f")["id"].clone();
        // A stale pointer on an order that is still working.
        v.order_by_client_id("e")["replaced_by"] = other.clone();
        other
    };
    let found = a
        .get_order(&OrderLookup::ByClientId("e".into()))
        .await
        .unwrap()
        .unwrap();
    assert_ne!(found.broker_order_id, other.as_str().unwrap());
    assert_eq!(found.client_order_id, "e");
}

// ---- round 5, A: stream fill progress never outlives its subscription ----

/// The feed is dropped and subscribed again on the same adapter (a lease lost and retaken, a pump
/// that ended on expired authorization). What the old subscription knew of an order's fills is
/// stale: a fill it never heard (16 here) makes the next event's cumulative 40 look like one
/// execution of 40 shares. A new subscription starts knowing nothing, so that fill is not derived
/// and, its activity not listed yet, is left to the activity sync.
#[tokio::test]
async fn a_new_subscription_forgets_the_fill_progress_of_the_one_before() {
    let mock = MockAlpaca::start().await;
    mock.venue.lock().unwrap().cumulative_stream_fields = true;
    let a = mock.adapter();
    a.submit(&entry("e"), DEADLINE).await;
    let mut stream = a.subscribe_events(None).await.unwrap();
    let order = mock.venue.lock().unwrap().order_by_client_id("e").clone();
    mock.send(&update("new", &order));
    assert!(matches!(
        next_event(&mut stream).await,
        BrokerEvent::Ack { .. }
    ));
    // The feed is dropped; 16 shares fill while nobody listens.
    drop(stream);
    mock.venue.lock().unwrap().fill("e", 16, "50.00");
    let mut stream = a.subscribe_events(None).await.unwrap();
    let (rest, late) = {
        let mut venue = mock.venue.lock().unwrap();
        let rest = venue.fill("e", 24, "50.50");
        (rest, venue.activities.pop().expect("its activity"))
    };
    assert_eq!(rest["data"]["qty"], "40");
    mock.send(&rest);
    let order = mock.venue.lock().unwrap().order_by_client_id("e").clone();
    mock.send(&update("new", &order));
    let next = next_event(&mut stream).await;
    assert!(
        matches!(next, BrokerEvent::Ack { .. }),
        "the order's cumulative 40 was derived as one execution: {next:?}"
    );
    // The activities carry each execution's own figures: 16 and 24, never 40.
    mock.venue.lock().unwrap().activities.push(late);
    let listed = a.list_fills(None).await.unwrap().fills;
    assert_eq!(
        listed.iter().map(|f| f.qty).collect::<Vec<_>>(),
        vec![16, 24]
    );
}

/// A frame that cannot be decoded may have been an order event: it is not skipped with the
/// known progress kept. The stream reconnects (progress forgotten, fills backfilled).
#[tokio::test]
async fn an_undecodable_stream_frame_reconnects_instead_of_being_skipped() {
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    let mut stream = a.subscribe_events(None).await.unwrap();
    let _ = mock
        .push
        .send(support::alpaca::Push::Message("{not json".into()));
    assert!(matches!(
        next_event(&mut stream).await,
        BrokerEvent::Disconnected
    ));
    assert!(matches!(
        next_event(&mut stream).await,
        BrokerEvent::Reconnected
    ));
}

// ---- R4-B: an open order that cannot be read fails the listing ----

/// A stop `s` replaced `links` times: the open order at the end of the chain points back to a root
/// no cache of a fresh adapter knows.
fn long_chain(mock: &MockAlpaca, links: usize) {
    let mut v = mock.venue.lock().unwrap();
    let mut previous = v.orders[0].clone();
    v.orders[0]["status"] = serde_json::json!("replaced");
    let first = v.orders.len();
    for n in 0..links {
        let id = format!("00000000-0000-4000-9000-{n:012}");
        let mut next = previous.clone();
        next["id"] = serde_json::json!(id);
        next["client_order_id"] = serde_json::json!(format!("venue-generated-{n}"));
        next["replaces"] = previous["id"].clone();
        next["replaced_by"] = serde_json::Value::Null;
        next["status"] = serde_json::json!("new");
        let last = v.orders.len();
        if last > first {
            v.orders[last - 1]["status"] = serde_json::json!("replaced");
            v.orders[last - 1]["replaced_by"] = serde_json::json!(id);
        } else {
            v.orders[0]["replaced_by"] = serde_json::json!(id);
        }
        v.orders.push(next.clone());
        previous = next;
    }
}

#[tokio::test]
async fn an_open_order_with_an_unreadable_replacement_chain_fails_the_listing() {
    let mock = MockAlpaca::start().await;
    mock.venue.lock().unwrap().allow_oversell = true;
    mock.adapter().submit(&stop("s", 16), DEADLINE).await;
    // Fifty-five replacements: longer than the adapter follows, and a fresh adapter (a restarted
    // worker) has no cached root for the open order at the end.
    long_chain(&mock, 55);
    let fresh = mock.adapter();
    match fresh.list_open_orders().await {
        Err(BrokerError::SchemaDrift(why)) => assert!(why.contains("chain"), "{why}"),
        other => panic!("a drifted order must fail the reading, not be left out: {other:?}"),
    }
}

#[tokio::test]
async fn a_short_replacement_chain_still_lists_under_its_root_and_foreign_fractions_are_left_out() {
    let mock = MockAlpaca::start().await;
    mock.venue.lock().unwrap().allow_oversell = true;
    mock.adapter().submit(&stop("s", 16), DEADLINE).await;
    long_chain(&mock, 3);
    {
        // Another app's fractional order on the shared account.
        let mut v = mock.venue.lock().unwrap();
        let mut foreign = v.orders[0].clone();
        foreign["id"] = serde_json::json!("00000000-0000-4000-a000-000000000001");
        foreign["client_order_id"] = serde_json::json!("someone-else");
        foreign["qty"] = serde_json::json!("0.5");
        foreign["status"] = serde_json::json!("new");
        foreign["replaced_by"] = serde_json::Value::Null;
        foreign["replaces"] = serde_json::Value::Null;
        v.orders.push(foreign);
    }
    let open = mock.adapter().list_open_orders().await.unwrap();
    let roots: Vec<&str> = open.iter().map(|o| o.client_order_id.as_str()).collect();
    assert_eq!(roots, ["s"]);
}
