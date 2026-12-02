#![cfg(feature = "testkit")]
mod support;

use brokers::alpaca::{probe_account, AlpacaAccountProbe, AlpacaConfig, AlpacaPaperAdapter};
use brokers::{
    BrokerAdapter, BrokerError, BrokerEvent, BrokerFeeCorrection, CancelRequest, CommandOutcome,
    OrderLookup, ReplaceRequest,
};
use rust_decimal_macros::dec;
use serde_json::json;
use support::alpaca::{update, MockAlpaca};
use support::{entry, next_event, DEADLINE};

fn config(base: &str, stream: &str, allow: bool) -> AlpacaConfig {
    AlpacaConfig {
        base_url: base.into(),
        stream_url: stream.into(),
        key_id: "k".into(),
        secret: "s".into(),
        allow_non_paper_host_for_tests: allow,
        symbol_map: [("KITE".to_string(), "KITE".to_string())].into(),
    }
}

const PAPER: &str = "https://paper-api.alpaca.markets";
const PAPER_WS: &str = "wss://paper-api.alpaca.markets/stream";

fn refused(cfg: AlpacaConfig) -> bool {
    matches!(AlpacaPaperAdapter::new(cfg), Err(BrokerError::Scope(_)))
}

#[test]
fn live_host_is_always_rejected() {
    for allow in [false, true] {
        for live in [
            "https://api.alpaca.markets",
            "https://API.ALPACA.MARKETS/",
            "https://api.alpaca.markets.:443",
            "https://paper-api.alpaca.markets@api.alpaca.markets",
        ] {
            assert!(refused(config(live, PAPER_WS, allow)), "{live} {allow}");
        }
        assert!(refused(config(
            PAPER,
            "wss://api.alpaca.markets/stream",
            allow
        )));
    }
}

#[test]
fn only_the_paper_host_over_tls_outside_tests() {
    assert!(AlpacaPaperAdapter::new(config(PAPER, PAPER_WS, false)).is_ok());
    for (base, stream) in [
        ("https://example.com", PAPER_WS),
        ("http://paper-api.alpaca.markets", PAPER_WS),
        ("https://paper-api.alpaca.markets:8443", PAPER_WS),
        ("https://paper-api.alpaca.markets.evil.test", PAPER_WS),
        (PAPER, "ws://paper-api.alpaca.markets/stream"),
        (PAPER, "wss://example.com/stream"),
        ("not a url", PAPER_WS),
    ] {
        assert!(refused(config(base, stream, false)), "{base} {stream}");
    }
}

#[test]
fn debug_output_hides_credentials() {
    let mut cfg = config(PAPER, PAPER_WS, false);
    cfg.key_id = "PKVISIBLE".into();
    cfg.secret = "hunter2".into();
    let text = format!("{cfg:?}");
    assert!(!text.contains("PKVISIBLE") && !text.contains("hunter2"));
}

#[tokio::test]
async fn reads_map_the_recorded_shapes() {
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    let account = a.read_account().await.unwrap();
    assert_eq!(
        (account.cash, account.buying_power),
        (dec!(25884.60), dec!(51769.20))
    );
    a.submit(&entry("e"), DEADLINE).await;
    mock.venue.lock().unwrap().fill("e", 16, "50.00");
    let positions = a.list_positions().await.unwrap();
    assert_eq!(
        (positions[0].symbol.as_str(), positions[0].qty),
        ("KITE", 16)
    );
    let open = a.list_open_orders().await.unwrap();
    assert_eq!(
        (
            open[0].client_order_id.as_str(),
            open[0].status.as_str(),
            open[0].filled_qty
        ),
        ("e", "partially_filled", 16)
    );
    let page = a.list_fills(None).await.unwrap();
    let fill = &page.fills[0];
    assert_eq!(fill.client_order_id.as_deref(), Some("e"));
    assert_eq!((fill.qty, fill.price, fill.fee), (16, dec!(50.00), dec!(0)));
    // Keyed by venue order and cumulative filled quantity, as on the stream.
    assert_eq!(fill.execution_id, "00000000-0000-4000-8000-000000000001:16");
    let next = a.list_fills(page.next_cursor).await.unwrap();
    assert!(next.fills.is_empty() && next.next_cursor.is_none());
    assert!(a
        .get_order(&OrderLookup::ByClientId("nope".into()))
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn submit_sends_the_documented_body() {
    let mock = MockAlpaca::start().await;
    let outcome = mock.adapter().submit(&entry("e"), DEADLINE).await;
    assert!(
        matches!(&outcome, CommandOutcome::Accepted { native_status, response_digest, .. }
            if native_status == "new" && response_digest.starts_with("sha256:")),
        "{outcome:?}"
    );
    assert_eq!(
        mock.venue.lock().unwrap().posts[0],
        json!({"client_order_id": "e", "symbol": "KITE", "qty": "40", "side": "buy",
            "type": "limit", "time_in_force": "day", "limit_price": "50.05"})
    );
}

#[tokio::test]
async fn timeout_on_post_is_unknown_and_never_resent() {
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    mock.venue.lock().unwrap().lose_next_write = true;
    let outcome = a.submit(&entry("e"), DEADLINE).await;
    assert!(
        matches!(outcome, CommandOutcome::Unknown { .. }),
        "{outcome:?}"
    );
    tokio::time::sleep(DEADLINE).await;
    assert_eq!(mock.venue.lock().unwrap().posts.len(), 1);
    let found = a
        .get_order(&OrderLookup::ByClientId("e".into()))
        .await
        .unwrap();
    assert!(found.is_some(), "the lost order is resolved by lookup");
}

#[tokio::test]
async fn a_duplicate_client_order_id_resolves_to_the_order_the_venue_holds() {
    // Releasing the reservation would be wrong: an order with this id exists. A resend after an
    // unknown outcome is answered with that order (R2-3), never with a second one.
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    let CommandOutcome::Accepted {
        broker_order_id: first,
        ..
    } = a.submit(&entry("e"), DEADLINE).await
    else {
        panic!("first submit");
    };
    let again = a.submit(&entry("e"), DEADLINE).await;
    assert!(
        matches!(&again, CommandOutcome::Accepted { broker_order_id, .. } if *broker_order_id == first),
        "{again:?}"
    );
    assert_eq!(mock.venue.lock().unwrap().orders.len(), 1);
    // Unreadable: still unknown.
    mock.venue.lock().unwrap().hide_lookups = true;
    let blind = a.submit(&entry("e"), DEADLINE).await;
    assert!(matches!(blind, CommandOutcome::Unknown { .. }), "{blind:?}");
}

async fn outcome_for(status: u16, body: serde_json::Value) -> CommandOutcome {
    use wiremock::matchers::any;
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(
            ResponseTemplate::new(status)
                .set_body_json(body)
                .insert_header("Retry-After", "3")
                .insert_header("Location", "https://api.alpaca.markets/v2/orders"),
        )
        .expect(1)
        .mount(&server)
        .await;
    let a = AlpacaPaperAdapter::new(config(&server.uri(), PAPER_WS, true)).unwrap();
    a.submit(&entry("e"), DEADLINE).await
}

#[tokio::test]
async fn write_status_codes_are_classified() {
    let rejected = |o: CommandOutcome| match o {
        CommandOutcome::Rejected { error, .. } => error,
        other => panic!("expected a rejection: {other:?}"),
    };
    let body = json!({"code": 42210000, "message": "qty must be positive"});
    assert_eq!(
        rejected(outcome_for(401, body.clone()).await),
        BrokerError::AuthExpired
    );
    // A 403 that does not name the credentials is a business refusal (R2-4).
    assert_eq!(
        rejected(outcome_for(403, body.clone()).await),
        BrokerError::Rejected {
            code: "42210000".into(),
            message: "qty must be positive".into()
        }
    );
    let funds = json!({"code": 40310000, "message": "insufficient buying power"});
    assert_eq!(
        rejected(outcome_for(403, funds).await),
        BrokerError::Rejected {
            code: "insufficient_buying_power".into(),
            message: "insufficient buying power".into()
        }
    );
    assert_eq!(
        rejected(outcome_for(429, body.clone()).await),
        BrokerError::Throttled {
            retry_after_ms: 3000
        }
    );
    assert_eq!(
        rejected(outcome_for(422, body.clone()).await),
        BrokerError::Rejected {
            code: "42210000".into(),
            message: "qty must be positive".into()
        }
    );
    for ambiguous in [200, 307, 408, 500, 504] {
        let got = outcome_for(ambiguous, body.clone()).await;
        assert!(
            matches!(got, CommandOutcome::Unknown { .. }),
            "{ambiguous}: {got:?}"
        );
    }
}

#[tokio::test]
async fn read_failures_are_typed() {
    let a = AlpacaPaperAdapter::new(config("http://127.0.0.1:1", PAPER_WS, true)).unwrap();
    assert!(matches!(
        a.read_account().await,
        Err(BrokerError::RetryableRead(_))
    ));
    let mock = MockAlpaca::start().await;
    mock.venue.lock().unwrap().throttle_next_read = true;
    assert_eq!(
        mock.adapter().read_account().await,
        Err(BrokerError::Throttled {
            retry_after_ms: 2000
        })
    );
}

#[tokio::test]
async fn replacements_keep_the_original_client_order_id() {
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    a.submit(&entry("e"), DEADLINE).await;
    let replace = ReplaceRequest {
        client_order_id: "e".into(),
        broker_order_id: None,
        new_qty: 30,
        stop_price: None,
        limit_price: None,
    };
    let outcome = a.replace(&replace, DEADLINE).await;
    let CommandOutcome::Accepted {
        broker_order_id, ..
    } = outcome
    else {
        panic!("{outcome:?}");
    };
    let venue_cid = format!("venue-generated-{broker_order_id}");
    mock.venue.lock().unwrap().fill(&venue_cid, 5, "50.00");

    // A fresh adapter (restart) still resolves the chain both ways.
    let fresh = mock.adapter();
    let order = fresh
        .get_order(&OrderLookup::ByClientId("e".into()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            order.client_order_id.as_str(),
            &order.broker_order_id,
            order.qty
        ),
        ("e", &broker_order_id, 30)
    );
    let fills = mock.adapter().list_fills(None).await.unwrap().fills;
    assert_eq!(fills[0].client_order_id.as_deref(), Some("e"));

    let cancel = CancelRequest {
        client_order_id: "e".into(),
        broker_order_id: None,
    };
    assert!(matches!(
        fresh.cancel(&cancel, DEADLINE).await,
        CommandOutcome::Accepted { .. }
    ));
}

#[tokio::test]
async fn stream_events_are_normalized() {
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    a.submit(&entry("e"), DEADLINE).await;
    let mut stream = a.subscribe_events(None).await.unwrap();
    let order = mock.venue.lock().unwrap().order_by_client_id("e").clone();
    let id = order["id"].as_str().unwrap().to_string();
    mock.send(&update("new", &order));
    assert_eq!(
        next_event(&mut stream).await,
        BrokerEvent::Ack {
            client_order_id: "e".into(),
            broker_order_id: id
        }
    );
    let message = mock.venue.lock().unwrap().fill("e", 16, "50.00");
    mock.send(&message);
    let BrokerEvent::Fill(streamed) = next_event(&mut stream).await else {
        panic!("expected a fill");
    };
    // Same execution from the activities endpoint: same id and digest, so booking dedupes it.
    let listed = a.list_fills(None).await.unwrap().fills.remove(0);
    assert_eq!(streamed.execution_id, listed.execution_id);
    assert_eq!(streamed.raw_digest, listed.raw_digest);

    for (event, expected) in [
        (
            "canceled",
            BrokerEvent::Canceled {
                client_order_id: "e".into(),
            },
        ),
        (
            "rejected",
            BrokerEvent::Rejected {
                client_order_id: "e".into(),
                reason: "rejected".into(),
            },
        ),
    ] {
        mock.send(&update(event, &order));
        assert_eq!(next_event(&mut stream).await, expected);
    }

    let replace = ReplaceRequest {
        client_order_id: "e".into(),
        broker_order_id: None,
        new_qty: 30,
        stop_price: None,
        limit_price: None,
    };
    a.replace(&replace, DEADLINE).await;
    let old = mock.venue.lock().unwrap().order_by_client_id("e").clone();
    mock.send(&update("replaced", &old));
    assert_eq!(
        next_event(&mut stream).await,
        BrokerEvent::Replaced {
            client_order_id: "e".into(),
            qty: 30
        }
    );
}

#[tokio::test]
async fn reconnect_backfills_missed_fills_from_the_cursor() {
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    a.submit(&entry("e"), DEADLINE).await;
    mock.venue.lock().unwrap().fill("e", 4, "50.00");
    let cursor = a.list_fills(None).await.unwrap().next_cursor.unwrap();

    // A fill that happened while no one listened is delivered on subscribe.
    mock.venue.lock().unwrap().fill("e", 6, "50.00");
    let mut stream = a.subscribe_events(Some(cursor.clone())).await.unwrap();
    let BrokerEvent::Fill(first) = next_event(&mut stream).await else {
        panic!("expected the backfilled fill");
    };
    assert_eq!(first.qty, 6);
    // Let the first backfill reach its empty last page before breaking the stream.
    let pages = || {
        let v = mock.venue.lock().unwrap();
        v.requests
            .iter()
            .filter(|r| r.contains("page_token="))
            .count()
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while pages() < 2 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("backfill did not finish");
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    mock.drop_streams();
    mock.venue.lock().unwrap().fill("e", 8, "50.00");
    assert_eq!(next_event(&mut stream).await, BrokerEvent::Disconnected);
    assert_eq!(next_event(&mut stream).await, BrokerEvent::Reconnected);
    let BrokerEvent::Fill(missed) = next_event(&mut stream).await else {
        panic!("expected the missed fill");
    };
    assert_eq!(missed.qty, 8, "the already delivered fill is not repeated");
    assert!(mock
        .venue
        .lock()
        .unwrap()
        .requests
        .iter()
        .any(|r| r.contains("/activities/FILL") && r.contains("page_token=")));
}

#[tokio::test]
async fn subscribing_with_bad_credentials_is_auth_expired() {
    let mock = MockAlpaca::start().await;
    mock.venue.lock().unwrap().auth_expired = true;
    assert!(matches!(
        mock.adapter().subscribe_events(None).await,
        Err(BrokerError::AuthExpired)
    ));
}

fn recorded(text: &str) -> serde_json::Value {
    serde_json::from_str::<serde_json::Value>(text).unwrap()["body"].clone()
}

#[tokio::test]
async fn fee_activities_become_fee_corrections() {
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    let page = recorded(include_str!("../testdata/alpaca/activity_fee_page.json"));
    mock.venue.lock().unwrap().fees = page.as_array().unwrap().clone();
    let expected = vec![
        BrokerFeeCorrection {
            execution_id: "00000000-0000-4000-8000-0000000000e1".into(),
            fee: dec!(0.02),
            correction_id: Some("20261120000000000::00000000-0000-4000-8000-0000000000f1".into()),
            symbol: Some("KITE".into()),
            ..BrokerFeeCorrection::default()
        },
        // Alpaca does not tie this charge to an execution.
        BrokerFeeCorrection {
            execution_id: String::new(),
            fee: dec!(0.01),
            correction_id: Some("20261120000000000::00000000-0000-4000-8000-0000000000f2".into()),
            ..BrokerFeeCorrection::default()
        },
        // Canceled by the venue: listed, marked, so that a booked charge is reversed (R2-13).
        BrokerFeeCorrection {
            execution_id: String::new(),
            fee: dec!(0.03),
            correction_id: Some("20261120000000000::00000000-0000-4000-8000-0000000000f3".into()),
            canceled: true,
            ..BrokerFeeCorrection::default()
        },
    ];
    let listed = a.list_fills(None).await.unwrap();
    assert_eq!(listed.fee_corrections, expected);
    assert_eq!(a.reconcile().await.unwrap().fee_corrections, expected);

    // Later pages of one fill listing do not repeat them.
    a.submit(&entry("e"), DEADLINE).await;
    mock.venue.lock().unwrap().fill("e", 4, "50.00");
    let cursor = a.list_fills(None).await.unwrap().next_cursor.unwrap();
    let next = a.list_fills(Some(cursor)).await.unwrap();
    assert!(next.fee_corrections.is_empty());
}

#[tokio::test]
async fn fee_history_is_read_to_the_last_page() {
    let mock = MockAlpaca::start().await;
    mock.venue.lock().unwrap().fees = (0..101)
        .map(|n| {
            json!({"id": format!("f{n:03}"), "activity_type": "FEE", "net_amount": "-0.01",
                "status": "executed"})
        })
        .collect();
    let page = mock.adapter().list_fills(None).await.unwrap();
    assert_eq!(page.fee_corrections.len(), 101);
}

#[tokio::test]
async fn a_fee_activity_without_an_amount_books_nothing_and_blocks_nothing() {
    let mock = MockAlpaca::start().await;
    mock.venue.lock().unwrap().fees = vec![json!({"id": "f1", "activity_type": "FEE"})];
    let page = mock.adapter().list_fills(None).await.unwrap();
    assert!(page.fee_corrections.is_empty());
}

fn mapped(mock: &MockAlpaca) -> AlpacaPaperAdapter {
    let mut cfg = mock.config();
    cfg.symbol_map = [("SYN:KITE".to_string(), "AAPL".to_string())].into();
    AlpacaPaperAdapter::new(cfg).unwrap()
}

#[tokio::test]
async fn desk_symbols_are_mapped_to_the_venue_and_back() {
    let mock = MockAlpaca::start().await;
    let a = mapped(&mock);
    let mut stream = a.subscribe_events(None).await.unwrap();
    a.submit(&entry("e"), DEADLINE).await;
    assert_eq!(mock.venue.lock().unwrap().posts[0]["symbol"], "AAPL");

    let message = mock.venue.lock().unwrap().fill("e", 16, "50.00");
    mock.venue.lock().unwrap().activities[0]["symbol"] = json!("AAPL");
    mock.send(&message);
    let BrokerEvent::Fill(streamed) = next_event(&mut stream).await else {
        panic!("expected a fill");
    };
    assert_eq!(streamed.symbol.as_deref(), Some("SYN:KITE"));
    let listed = a.list_fills(None).await.unwrap().fills.remove(0);
    assert_eq!(listed.symbol.as_deref(), Some("SYN:KITE"));
    assert_eq!(a.reconcile().await.unwrap().fills[0], listed);

    // The mock's position recording says KITE: map that one back.
    let mut cfg = mock.config();
    cfg.symbol_map = [("SYN:KITE".to_string(), "KITE".to_string())].into();
    let positions = AlpacaPaperAdapter::new(cfg)
        .unwrap()
        .list_positions()
        .await
        .unwrap();
    assert_eq!(
        (
            positions[0].instrument_id.as_str(),
            positions[0].symbol.as_str()
        ),
        ("SYN:KITE", "SYN:KITE")
    );
}

#[tokio::test]
async fn an_unmapped_synthetic_symbol_never_reaches_the_venue() {
    let mock = MockAlpaca::start().await;
    let mut cfg = mock.config();
    cfg.symbol_map = Default::default();
    let a = AlpacaPaperAdapter::new(cfg).unwrap();
    assert_eq!(
        a.submit(&entry("e"), DEADLINE).await,
        CommandOutcome::Rejected {
            error: BrokerError::Unsupported("unmapped symbol SYN:KITE".into()),
            response_digest: None,
        }
    );
    assert!(mock.rest.received_requests().await.unwrap().is_empty());
}

#[test]
fn two_desk_symbols_cannot_share_a_venue_symbol() {
    let mut cfg = config(PAPER, PAPER_WS, false);
    cfg.symbol_map = [
        ("SYN:KITE".to_string(), "AAPL".to_string()),
        ("SYN:ORLN".to_string(), "AAPL".to_string()),
    ]
    .into();
    assert!(refused(cfg));
}

#[tokio::test]
async fn probe_reads_the_account_and_nothing_else() {
    let mock = MockAlpaca::start().await;
    assert_eq!(
        probe_account(&mock.config()).await,
        Ok(AlpacaAccountProbe {
            account_id: "00000000-0000-4000-8000-0000000000a1".into(),
            status: "ACTIVE".into(),
            currency: "USD".into(),
        })
    );
    assert_eq!(mock.venue.lock().unwrap().requests, ["GET /v2/account"]);
    mock.venue.lock().unwrap().auth_expired = true;
    assert_eq!(
        probe_account(&mock.config()).await,
        Err(BrokerError::AuthExpired)
    );
}

#[tokio::test]
async fn probe_classifies_forbidden_answers() {
    use wiremock::matchers::any;
    use wiremock::{Mock, MockServer, ResponseTemplate};
    // R-A 8: only Alpaca's authentication code is a credential failure.
    for (code, message, expired) in [
        (40310000, "insufficient buying power", false),
        (40110000, "request is not authorized", true),
    ] {
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(
                ResponseTemplate::new(403).set_body_json(json!({"code": code, "message": message})),
            )
            .mount(&server)
            .await;
        let got = probe_account(&config(&server.uri(), PAPER_WS, true)).await;
        if expired {
            assert_eq!(got, Err(BrokerError::AuthExpired));
        } else {
            assert!(
                matches!(&got, Err(BrokerError::Rejected { code, .. })
                    if code == "insufficient_buying_power"),
                "{got:?}"
            );
        }
    }
}

#[tokio::test]
async fn a_streamed_fill_and_its_recorded_activity_share_one_execution_id() {
    let mock = MockAlpaca::start().await;
    let a = mock.adapter();
    let mut stream = a.subscribe_events(None).await.unwrap();
    let activity = recorded(include_str!("../testdata/alpaca/activity_fill.json"));
    let mut order = recorded(include_str!("../testdata/alpaca/order.json"));
    mock.venue.lock().unwrap().orders.push(order.clone());
    // W9: a streamed fill is reported before its FILL activity is listed only when it can be
    // derived, which the first fill of an order the stream saw `new` can (the event's own qty
    // and price are never booked unchecked: they may be cumulative). A fill carries the order's
    // average price, as the venue sends it.
    mock.send(&update("new", &order));
    assert!(matches!(
        next_event(&mut stream).await,
        BrokerEvent::Ack { .. }
    ));
    order["filled_qty"] = json!("16");
    order["filled_avg_price"] = json!("50.00");
    order["status"] = json!("partially_filled");
    let mut message = recorded(include_str!("../testdata/alpaca/trade_update.json"));
    message["data"]["order"] = order.clone();
    *mock.venue.lock().unwrap().orders.last_mut().unwrap() = order;
    mock.send(&message);
    let BrokerEvent::Fill(streamed) = next_event(&mut stream).await else {
        panic!("expected a fill");
    };
    mock.venue.lock().unwrap().activities.push(activity);
    let listed = a.list_fills(None).await.unwrap().fills.remove(0);
    assert_eq!(streamed, listed);
}
