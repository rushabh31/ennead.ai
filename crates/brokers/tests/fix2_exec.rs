//! FIX2-EXEC (V-5): an Alpaca execution is keyed by its venue order and the order's cumulative
//! filled quantity on both channels; one that lacks the cumulative quantity is schema drift, never
//! keyed some other way (the other channel would then book it a second time). Nothing here
//! contacts a real Alpaca host.
#![cfg(feature = "testkit")]
mod support;

use brokers::{BrokerAdapter, BrokerEvent};
use support::alpaca::{update, MockAlpaca};
use support::{entry, next_event, DEADLINE};

/// A FILL activity of a whole-share desk order without a whole-share `cum_qty` is never keyed by
/// the activity id: it is reported unreadable (the worker opens a critical break and books
/// nothing of it). Since FIX3-EXEC it no longer fails the whole listing.
#[tokio::test]
async fn a_fill_activity_without_cum_qty_is_schema_drift() {
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    a.submit(&entry("e"), DEADLINE).await;
    mock.venue.lock().unwrap().fill("e", 16, "50.00");
    assert_eq!(a.list_fills(None).await.unwrap().fills.len(), 1);
    for cum in [None, Some("16.5"), Some("0")] {
        {
            let mut venue = mock.venue.lock().unwrap();
            let activity = venue.activities.last_mut().unwrap();
            match cum {
                None => {
                    activity.as_object_mut().unwrap().remove("cum_qty");
                }
                Some(cum) => activity["cum_qty"] = serde_json::json!(cum),
            }
        }
        let listed = a.list_fills(None).await.expect("the page is still read");
        assert!(listed.fills.is_empty(), "{cum:?}: never booked");
        assert_eq!(listed.unreadable.len(), 1, "{cum:?}");
        let bad = &listed.unreadable[0];
        assert!(bad.detail.contains("cum_qty"), "{bad:?}");
        assert_eq!(
            bad.client_order_id.as_deref(),
            Some("e"),
            "its owner resolved"
        );
    }
}

/// A streamed fill without `order.filled_qty` is never delivered under the stream's execution id:
/// the stream reconnects and the backfill delivers the fill under `<order>:<cum>`, the key the
/// activity listing uses.
#[tokio::test]
async fn a_streamed_fill_without_filled_qty_is_never_keyed_by_its_execution_id() {
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    a.submit(&entry("e"), DEADLINE).await;
    let mut stream = a.subscribe_events(None).await.unwrap();
    let order = mock.venue.lock().unwrap().order_by_client_id("e").clone();
    let order_id = order["id"].as_str().unwrap().to_string();
    mock.send(&update("new", &order));
    assert!(matches!(
        next_event(&mut stream).await,
        BrokerEvent::Ack { .. }
    ));
    let mut message = mock.venue.lock().unwrap().fill("e", 16, "50.00");
    let execution_id = message["data"]["execution_id"]
        .as_str()
        .unwrap()
        .to_string();
    message["data"]["order"]
        .as_object_mut()
        .unwrap()
        .remove("filled_qty");
    mock.send(&message);
    loop {
        match next_event(&mut stream).await {
            BrokerEvent::Fill(fill) => {
                assert_ne!(fill.execution_id, execution_id);
                assert_eq!(fill.execution_id, format!("{order_id}:16"));
                break;
            }
            BrokerEvent::Disconnected | BrokerEvent::Reconnected => {}
            other => panic!("unexpected {other:?}"),
        }
    }
}
