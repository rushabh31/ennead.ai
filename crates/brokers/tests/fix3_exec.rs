//! FIX3-EXEC (review A): one Alpaca fill activity the desk cannot read never fails the listing.
//! A foreign fractional order (fills 0.5 then 1: the second has qty "1" and cum_qty "1.5") is a
//! real venue shape, not an Alpaca bug: its activity is reported unreadable with its owner, and the
//! fills before and after it are still listed. Nothing here contacts a real Alpaca host.
#![cfg(feature = "testkit")]
mod support;

use brokers::BrokerAdapter;
use support::alpaca::MockAlpaca;
use support::{entry, DEADLINE};

#[tokio::test]
async fn one_unreadable_activity_does_not_fail_the_page() {
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    a.submit(&entry("e"), DEADLINE).await;
    a.submit(&entry("f"), DEADLINE).await;
    {
        let mut venue = mock.venue.lock().unwrap();
        venue.fill("e", 16, "50.00");
        // A foreign fractional order the key can see (bought in another app), as on the real
        // venue: 0.5 then 1 share.
        let mut foreign = venue.order_by_client_id("e").clone();
        foreign["id"] = serde_json::json!("00000000-0000-4000-7000-000000000777");
        foreign["client_order_id"] = serde_json::json!("other-app-1");
        venue.orders.push(foreign);
        venue.foreign_fractional_fill("KITE", "0.5");
        venue.foreign_fractional_fill("KITE", "1");
        let n = venue.activities.len();
        for i in [n - 2, n - 1] {
            venue.activities[i]["order_id"] =
                serde_json::json!("00000000-0000-4000-7000-000000000777");
        }
        venue.activities[n - 1]["cum_qty"] = serde_json::json!("1.5");
        venue.fill("f", 16, "51.00");
    }
    let page = a.list_fills(None).await.expect("the page is read");
    let booked: Vec<_> = page
        .fills
        .iter()
        .map(|f| f.client_order_id.clone())
        .collect();
    assert_eq!(
        booked,
        [Some("e".to_string()), Some("f".to_string())],
        "both desk fills, before and after it"
    );
    assert_eq!(page.unreadable.len(), 1, "{:?}", page.unreadable);
    let bad = &page.unreadable[0];
    assert_eq!(bad.client_order_id.as_deref(), Some("other-app-1"));
    assert!(bad.detail.contains("cum_qty"));
}
