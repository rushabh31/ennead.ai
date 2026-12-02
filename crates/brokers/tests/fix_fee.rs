//! The venue date of a fee activity, read from the activity id.
#![cfg(feature = "testkit")]
mod support;

use brokers::{BrokerAdapter, BrokerFeeCorrection};
use chrono::NaiveDate;
use serde_json::json;
use support::alpaca::MockAlpaca;

#[tokio::test]
async fn a_listed_fee_activity_is_dated_by_its_id() {
    let mock = MockAlpaca::start().await;
    let page: serde_json::Value =
        serde_json::from_str(include_str!("../testdata/alpaca/activity_fee_page.json")).unwrap();
    mock.venue.lock().unwrap().fees = page["body"].as_array().unwrap().clone();
    let listed = mock.adapter().list_fills(None).await.unwrap();
    // The canceled one is listed too, marked (R2-13).
    assert_eq!(listed.fee_corrections.len(), 3);
    assert_eq!(
        listed.fee_corrections.iter().filter(|f| f.canceled).count(),
        1
    );
    for fee in listed.fee_corrections {
        assert_eq!(fee.venue_date(), NaiveDate::from_ymd_opt(2026, 11, 20));
    }
}

#[test]
fn an_id_without_a_date_stamp_is_undated() {
    for id in [
        None,
        Some("FEE-1"),
        Some("X2:fee:1"),
        Some("20261120::x"),
        Some("20261320000000000::x"),
        Some("20261120000000000::"),
        Some("2026112000000000x::x"),
    ] {
        let fee = BrokerFeeCorrection {
            execution_id: String::new(),
            fee: Default::default(),
            correction_id: id.map(str::to_owned),
            ..BrokerFeeCorrection::default()
        };
        assert_eq!(fee.venue_date(), None, "{id:?}");
    }
}

/// The id stamp is an assumption; a venue contradicting it must not date money. The fee is still
/// reported, undated, so it is flagged and the account stays serviced.
#[tokio::test]
async fn a_date_contradicting_the_id_is_reported_undated() {
    let mock = MockAlpaca::start().await;
    mock.venue.lock().unwrap().fees = vec![json!({
        "id": "20261120000000000::f1", "activity_type": "FEE", "date": "2026-11-19",
        "net_amount": "-0.01"
    })];
    let listed = mock.adapter().list_fills(None).await.unwrap();
    let [fee] = listed.fee_corrections.as_slice() else {
        panic!("{:?}", listed.fee_corrections);
    };
    assert_eq!(fee.venue_date(), None);
    assert_eq!(
        fee.correction_id.as_deref(),
        Some("disputed-date:20261120000000000::f1")
    );
}

/// Fills, recovery and dispatch do not depend on reading fees.
#[tokio::test]
async fn an_unreadable_fee_history_does_not_fail_fills_or_reconcile() {
    let mock = MockAlpaca::start().await;
    mock.venue.lock().unwrap().fees = vec![json!({"unexpected": true})];
    let adapter = mock.adapter();
    assert!(adapter
        .list_fills(None)
        .await
        .unwrap()
        .fee_corrections
        .is_empty());
    assert!(adapter
        .reconcile()
        .await
        .unwrap()
        .fee_corrections
        .is_empty());
}
