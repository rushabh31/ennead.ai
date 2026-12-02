//! FIX-EXEC1: the Alpaca adapter against a mock that behaves like the documented API (replace
//! makes a new order id, cancel 204 is a request, fractional activities, 403 variants, 429).
//! Nothing here contacts a real Alpaca host.
#![cfg(feature = "testkit")]
mod support;

use brokers::alpaca::{AlpacaConfig, AlpacaPaperAdapter};
use brokers::{
    BrokerAdapter, BrokerError, BrokerEvent, CancelRequest, CommandOutcome, OrderLookup,
    ReplaceRequest,
};
use rust_decimal_macros::dec;
use std::time::Duration;
use support::alpaca::MockAlpaca;
use support::{entry, market_exit, next_event, DEADLINE};

fn accepted_id(outcome: CommandOutcome) -> String {
    match outcome {
        CommandOutcome::Accepted {
            broker_order_id, ..
        } => broker_order_id,
        other => panic!("expected acceptance: {other:?}"),
    }
}

fn replace(qty: i64, broker_order_id: Option<String>) -> ReplaceRequest {
    ReplaceRequest {
        client_order_id: "e".into(),
        broker_order_id,
        new_qty: qty,
        stop_price: None,
        limit_price: None,
    }
}

fn status_of(mock: &MockAlpaca, id: &str) -> String {
    let v = mock.venue.lock().unwrap();
    let order = v.orders.iter().find(|o| o["id"] == id).expect("order");
    order["status"].as_str().unwrap().to_string()
}

/// R2-1: a replace gives the venue order a new id. Commands sent with the old id reach the new
/// order; the mock refuses PATCH/DELETE of an order that is no longer open, as Alpaca does.
#[tokio::test]
async fn commands_with_a_replaced_id_reach_the_current_order() {
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    let first = accepted_id(a.submit(&entry("e"), DEADLINE).await);
    let second = accepted_id(a.replace(&replace(30, Some(first.clone())), DEADLINE).await);
    assert_ne!(first, second, "a replace is a new venue order");
    assert_eq!(status_of(&mock, &first), "replaced");

    // The desk still holds the first id: the second replace must not be lost on it.
    let third = accepted_id(a.replace(&replace(20, Some(first.clone())), DEADLINE).await);
    assert_eq!(status_of(&mock, &second), "replaced");
    let current = a
        .get_order(&OrderLookup::ByClientId("e".into()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (current.broker_order_id.as_str(), current.qty),
        (third.as_str(), 20)
    );

    let cancel = CancelRequest {
        client_order_id: "e".into(),
        broker_order_id: Some(first.clone()),
    };
    let outcome = a.cancel(&cancel, DEADLINE).await;
    assert_eq!(accepted_id(outcome), third);
    assert_eq!(status_of(&mock, &third), "pending_cancel");
}

/// The mock answers 422 for PATCH and DELETE of orders that are no longer open.
#[tokio::test]
async fn the_mock_refuses_commands_on_closed_orders() {
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    let id = accepted_id(a.submit(&entry("e"), DEADLINE).await);
    mock.venue.lock().unwrap().fill("e", 40, "50.00");
    let cancel = CancelRequest {
        client_order_id: "e".into(),
        broker_order_id: Some(id.clone()),
    };
    assert!(matches!(a.cancel(&cancel, DEADLINE).await,
            CommandOutcome::Rejected { error: BrokerError::Rejected { code, .. }, .. } if code == "42210000"));
    assert!(matches!(
        a.replace(&replace(30, Some(id)), DEADLINE).await,
        CommandOutcome::Rejected { .. }
    ));
}

/// R2-2: a 204 on cancel is a request. The order is `pending_cancel` until the venue reports it
/// canceled, and it can still fill meanwhile.
#[tokio::test]
async fn a_cancel_204_is_pending_until_the_venue_reports_it() {
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    a.submit(&entry("e"), DEADLINE).await;
    let mut stream = a.subscribe_events(None).await.unwrap();
    mock.venue.lock().unwrap().hold_cancels = true;
    let cancel = CancelRequest {
        client_order_id: "e".into(),
        broker_order_id: None,
    };
    let outcome = a.cancel(&cancel, DEADLINE).await;
    assert!(
        matches!(&outcome, CommandOutcome::Accepted { native_status, .. } if native_status == "pending_cancel"),
        "{outcome:?}"
    );
    let order = a
        .get_order(&OrderLookup::ByClientId("e".into()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(order.status, "pending_cancel");
    mock.venue.lock().unwrap().settle_cancel("e");
    assert_eq!(
        next_event(&mut stream).await,
        BrokerEvent::Canceled {
            client_order_id: "e".into()
        }
    );
}

/// R2-2: 204, then the rest of the order fills 200 ms later; the order ends filled.
#[tokio::test]
async fn a_fill_can_follow_a_cancel_204() {
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    a.submit(&entry("e"), DEADLINE).await;
    let mut stream = a.subscribe_events(None).await.unwrap();
    mock.venue.lock().unwrap().fill_after_cancel =
        Some(("e".into(), Duration::from_millis(200), "50.02".into()));
    let cancel = CancelRequest {
        client_order_id: "e".into(),
        broker_order_id: None,
    };
    assert!(matches!(
        a.cancel(&cancel, DEADLINE).await,
        CommandOutcome::Accepted { .. }
    ));
    let BrokerEvent::Fill(fill) = next_event(&mut stream).await else {
        panic!("expected the late fill");
    };
    assert_eq!((fill.qty, fill.price), (40, dec!(50.02)));
    let order = a
        .get_order(&OrderLookup::ByClientId("e".into()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(order.status, "filled");
}

/// R2-3: a connection that was never made sent nothing: the write is refused as transient,
/// never unknown.
#[tokio::test]
async fn a_connection_refused_write_sent_nothing() {
    let cfg = AlpacaConfig {
        base_url: "http://127.0.0.1:1".into(),
        stream_url: "ws://127.0.0.1:1/stream".into(),
        key_id: "k".into(),
        secret: "s".into(),
        allow_non_paper_host_for_tests: true,
        symbol_map: [("KITE".to_string(), "KITE".to_string())].into(),
    };
    let a = AlpacaPaperAdapter::new(cfg).unwrap();
    let outcome = a.submit(&entry("e"), DEADLINE).await;
    assert!(
        matches!(
            &outcome,
            CommandOutcome::Rejected {
                error: BrokerError::RetryableRead(_),
                response_digest: None
            }
        ),
        "{outcome:?}"
    );
}

/// R2-3: an unknown submission resent under the same client order id is answered with the order
/// the venue already holds; the venue holds exactly one.
#[tokio::test]
async fn a_resend_after_an_unknown_submission_finds_the_first_order() {
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    mock.venue.lock().unwrap().lose_next_write = true;
    assert!(matches!(
        a.submit(&entry("e"), DEADLINE).await,
        CommandOutcome::Unknown { .. }
    ));
    let id = accepted_id(a.submit(&entry("e"), DEADLINE).await);
    let v = mock.venue.lock().unwrap();
    assert_eq!(v.orders.len(), 1);
    assert_eq!(v.orders[0]["id"], id.as_str());
}

/// R2-4: a stop refused for pattern day trading, a wash trade or shares held by other orders is
/// a rejection, never an expired session.
#[tokio::test]
async fn forbidden_refusals_of_a_sell_are_rejections() {
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    for (message, code) in [
        (
            "trade denied due to pattern day trading protection",
            "pattern_day_trading",
        ),
        (
            "potential wash trade detected. use complex orders",
            "wash_trade",
        ),
    ] {
        mock.venue.lock().unwrap().refuse_next_post = Some((403, 40310000, message.into()));
        let outcome = a.submit(&market_exit("x", 5), DEADLINE).await;
        assert!(
            matches!(&outcome, CommandOutcome::Rejected { error: BrokerError::Rejected { code: c, .. }, .. } if c == code),
            "{outcome:?}"
        );
    }
    // Nothing held: the mock refuses the oversell with Alpaca's 403.
    let outcome = a.submit(&market_exit("y", 5), DEADLINE).await;
    assert!(
        matches!(&outcome, CommandOutcome::Rejected { error: BrokerError::Rejected { message, .. }, .. }
            if message.contains("insufficient qty")),
        "{outcome:?}"
    );
}

/// R2-5: one fractional activity of an order the desk never sent does not fail the page.
#[tokio::test]
async fn a_fractional_activity_never_fails_the_fill_listing() {
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    a.submit(&entry("e"), DEADLINE).await;
    {
        let mut v = mock.venue.lock().unwrap();
        v.foreign_fractional_fill("KITE", "0.5");
        v.fill("e", 16, "50.00");
    }
    let page = a.list_fills(None).await.unwrap();
    assert_eq!(page.fills.len(), 1);
    assert_eq!(page.fills[0].client_order_id.as_deref(), Some("e"));
    assert!(page.next_cursor.is_some());
    // The whole shares of a position still read.
    assert_eq!(a.list_positions().await.unwrap()[0].qty, 16);
}

/// R2-9 / mock gaps: a throttled write reports the wait from X-RateLimit-Reset.
#[tokio::test]
async fn a_throttled_write_waits_for_the_rate_limit_reset() {
    let mock = MockAlpaca::start().await;
    let reset = chrono::Utc::now().timestamp() + 5;
    mock.venue.lock().unwrap().throttle_next_write = Some(reset);
    let outcome = mock.adapter().submit(&entry("e"), DEADLINE).await;
    let CommandOutcome::Rejected {
        error: BrokerError::Throttled { retry_after_ms },
        ..
    } = outcome
    else {
        panic!("{outcome:?}");
    };
    assert!((3000..=6000).contains(&retry_after_ms), "{retry_after_ms}");
}

/// R2-10: a replace answers with the new order, but the old one may still be `pending_replace`;
/// a refused replace reaches the consumer as a refresh (the old order works on).
#[tokio::test]
async fn a_pending_or_refused_replace_is_visible() {
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    a.submit(&entry("e"), DEADLINE).await;
    let mut stream = a.subscribe_events(None).await.unwrap();
    mock.venue.lock().unwrap().hold_replaces = true;
    assert!(matches!(
        a.replace(&replace(30, None), DEADLINE).await,
        CommandOutcome::Accepted { .. }
    ));
    let order = a
        .get_order(&OrderLookup::ByClientId("e".into()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!((order.status.as_str(), order.qty), ("pending_replace", 40));
    mock.venue.lock().unwrap().reject_replace("e");
    assert!(matches!(
        next_event(&mut stream).await,
        BrokerEvent::CancelRejected { client_order_id, reason }
            if client_order_id == "e" && reason == "order_replace_rejected"
    ));
    let order = a
        .get_order(&OrderLookup::ByClientId("e".into()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!((order.status.as_str(), order.qty), ("new", 40));
}

/// R2-12: a replace carries the new stop trigger (and limit) to the venue.
#[tokio::test]
async fn a_replace_carries_the_stop_price() {
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    a.submit(&entry("e"), DEADLINE).await;
    let request = ReplaceRequest {
        stop_price: Some(dec!(48.50)),
        limit_price: Some(dec!(48.25)),
        ..replace(30, None)
    };
    let new = accepted_id(a.replace(&request, DEADLINE).await);
    let v = mock.venue.lock().unwrap();
    assert_eq!(
        v.patches[0].1,
        serde_json::json!({"qty": "30", "stop_price": "48.50", "limit_price": "48.25"})
    );
    let order = v.orders.iter().find(|o| o["id"] == new.as_str()).unwrap();
    assert_eq!(order["stop_price"], "48.50");
}

/// R2-14: the paper adapter's test flag admits a loopback mock, never another host.
#[test]
fn the_test_flag_admits_only_loopback() {
    for (base, ok) in [
        ("http://127.0.0.1:9", true),
        ("http://localhost:9", true),
        ("http://example.com", false),
        ("https://example.com", false),
        ("http://10.0.0.5:8080", false),
    ] {
        let cfg = AlpacaConfig {
            base_url: base.into(),
            stream_url: "ws://127.0.0.1:9/stream".into(),
            key_id: "k".into(),
            secret: "s".into(),
            allow_non_paper_host_for_tests: true,
            symbol_map: Default::default(),
        };
        assert_eq!(AlpacaPaperAdapter::new(cfg).is_ok(), ok, "{base}");
    }
}

/// R2-13: a regulatory fee with no execution names its symbol and day; once the venue cancels
/// it, it is listed marked canceled instead of disappearing.
#[tokio::test]
async fn undated_and_canceled_fees_are_listed() {
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    let id = mock
        .venue
        .lock()
        .unwrap()
        .charge_fee("2026-11-20", "KITE", "0.02");
    let fees = a.list_fills(None).await.unwrap().fee_corrections;
    assert_eq!(fees.len(), 1);
    let fee = &fees[0];
    assert_eq!(
        (
            fee.execution_id.as_str(),
            fee.fee,
            fee.symbol.as_deref(),
            fee.canceled
        ),
        ("", dec!(0.02), Some("KITE"), false)
    );
    assert_eq!(
        fee.venue_date(),
        chrono::NaiveDate::from_ymd_opt(2026, 11, 20)
    );
    mock.venue.lock().unwrap().cancel_fee(&id);
    let fees = a.list_fills(None).await.unwrap().fee_corrections;
    assert_eq!(fees.len(), 1);
    assert!(fees[0].canceled);
    assert_eq!(fees[0].correction_id.as_deref(), Some(id.as_str()));
}
