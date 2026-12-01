mod support;

use brokers::robinhood_mcp::RobinhoodMcpAdapter;
use brokers::{
    BrokerAdapter, BrokerError, CancelRequest, CapabilityQuery, CommandOutcome, OrderLookup,
};
use domain::enums::Environment;
use rust_decimal_macros::dec;
use serde_json::json;
use support::mcp::{MockMcp, OTHER};
use support::{entry, DEADLINE};

async fn connect_error(mock: &MockMcp) -> BrokerError {
    match RobinhoodMcpAdapter::connect(mock.config()).await {
        Ok(_) => panic!("connect should fail"),
        Err(e) => e,
    }
}

fn rejection(outcome: CommandOutcome) -> BrokerError {
    match outcome {
        CommandOutcome::Rejected { error, .. } => error,
        other => panic!("expected a rejection: {other:?}"),
    }
}

#[tokio::test]
async fn connect_negotiates_verifies_and_probes() {
    let mock = MockMcp::start().await;
    let a = mock.adapter().await;
    assert_eq!(
        mock.venue.lock().unwrap().calls,
        [
            "initialize",
            "notifications/initialized",
            "tools/list",
            "tools/list",
            "tools/call:get_account"
        ]
    );
    let q = CapabilityQuery {
        environment: Environment::Paper,
        instrument_id: "SYN:KITE".into(),
        session: "regular".into(),
    };
    let caps = a.capabilities(&q).await.unwrap();
    let identity = caps.mcp.unwrap();
    assert_eq!(identity.server_name, "robinhood-trading-mock");
    assert_eq!(identity.protocol_version, "2025-06-18");
    assert_eq!(identity.tools.len(), 6);
}

#[tokio::test]
async fn event_stream_replies_are_accepted() {
    let mock = MockMcp::start().await;
    mock.venue.lock().unwrap().sse = true;
    let a = mock.adapter().await;
    assert_eq!(a.read_account().await.unwrap().cash, dec!(2050.00));
}

#[tokio::test]
async fn schema_drift_is_detected_at_connect() {
    type Mutate = fn(&mut Vec<serde_json::Value>);
    let drifts: [Mutate; 3] = [
        |tools| tools[4]["inputSchema"]["properties"]["leverage"] = json!({"type": "string"}),
        |tools| {
            tools.pop();
        },
        |tools| tools.push(json!({"name": "withdraw_cash", "inputSchema": {"type": "object"}})),
    ];
    for drift in drifts {
        let mock = MockMcp::start().await;
        drift(&mut mock.venue.lock().unwrap().tools);
        assert!(matches!(
            connect_error(&mock).await,
            BrokerError::SchemaDrift(_)
        ));
        assert_eq!(mock.calls("tools/call:get_account"), 0);
    }
}

#[tokio::test]
async fn drift_after_connect_suspends_writes_but_not_reads() {
    let mock = MockMcp::start().await;
    let a = mock.adapter().await;
    let original = mock.venue.lock().unwrap().tools.clone();
    mock.venue.lock().unwrap().tools[4]["inputSchema"]["additionalProperties"] = json!(true);
    assert!(matches!(
        rejection(a.submit(&entry("e"), DEADLINE).await),
        BrokerError::SchemaDrift(_)
    ));
    // Restoring the schema does not lift the suspension: certification needs a reconnect.
    mock.venue.lock().unwrap().tools = original;
    assert!(matches!(
        rejection(a.submit(&entry("e"), DEADLINE).await),
        BrokerError::SchemaDrift(_)
    ));
    assert_eq!(mock.calls("tools/call:place_order"), 0);
    assert!(a.read_account().await.is_ok());
}

#[tokio::test]
async fn other_accounts_are_stripped_everywhere() {
    let mock = MockMcp::start().await;
    let a = mock.adapter().await;
    let snapshot = a.reconcile().await.unwrap();
    assert_eq!(snapshot.account.cash, dec!(2050.00));
    assert!(snapshot.positions.is_empty());
    assert!(snapshot.open_orders.is_empty() && snapshot.fills.is_empty());
    let text = serde_json::to_string(&snapshot).unwrap();
    assert!(!text.contains(OTHER) && !text.contains("SECRET"));
    for lookup in [
        OrderLookup::ByClientId("foreign-order".into()),
        OrderLookup::ByBrokerId("RHO-OTHER".into()),
    ] {
        assert_eq!(a.get_order(&lookup).await.unwrap(), None);
    }
    let cancel = CancelRequest {
        client_order_id: "foreign-order".into(),
        broker_order_id: Some("RHO-OTHER".into()),
    };
    assert!(matches!(
        rejection(a.cancel(&cancel, DEADLINE).await),
        BrokerError::Scope(_)
    ));
    assert_eq!(mock.calls("tools/call:cancel_order"), 0);
}

#[tokio::test]
async fn a_scope_the_token_cannot_see_fails_the_probe() {
    let mock = MockMcp::start().await;
    mock.venue.lock().unwrap().hide_scoped_account = true;
    assert!(matches!(connect_error(&mock).await, BrokerError::Scope(_)));
    let mut cfg = mock.config();
    cfg.account_scope = String::new();
    assert!(matches!(
        RobinhoodMcpAdapter::connect(cfg).await,
        Err(BrokerError::Scope(_))
    ));
}

#[tokio::test]
async fn revoked_token_is_auth_expired() {
    let mock = MockMcp::start().await;
    let a = mock.adapter().await;
    mock.venue.lock().unwrap().revoked = true;
    assert_eq!(a.read_account().await, Err(BrokerError::AuthExpired));
    assert_eq!(
        rejection(a.submit(&entry("e"), DEADLINE).await),
        BrokerError::AuthExpired
    );
    assert_eq!(connect_error(&mock).await, BrokerError::AuthExpired);
}

#[tokio::test]
async fn lost_write_is_unknown_and_sent_once() {
    let mock = MockMcp::start().await;
    let a = mock.adapter().await;
    mock.venue.lock().unwrap().lose_next_write = true;
    let outcome = a.submit(&entry("e"), DEADLINE).await;
    assert!(
        matches!(outcome, CommandOutcome::Unknown { .. }),
        "{outcome:?}"
    );
    assert_eq!(mock.calls("tools/call:place_order"), 1);
    assert!(a
        .get_order(&OrderLookup::ByClientId("e".into()))
        .await
        .unwrap()
        .is_some());
}

#[tokio::test]
async fn unsupported_operations_are_typed() {
    let mock = MockMcp::start().await;
    let a = mock.adapter().await;
    let mut stop = entry("s");
    stop.order_type = "stop".into();
    assert!(matches!(
        rejection(a.submit(&stop, DEADLINE).await),
        BrokerError::Unsupported(_)
    ));
    assert!(matches!(
        a.subscribe_events(None).await,
        Err(BrokerError::Unsupported(_))
    ));
}

/// Live execution is disabled: only a loopback (mock) server ever receives a write.
#[tokio::test]
async fn writes_to_a_non_loopback_server_are_refused() {
    let mock = MockMcp::start().await;
    let mut cfg = mock.config();
    // Reaches the same mock, but not through a loopback name.
    cfg.server_url = cfg.server_url.replace("127.0.0.1", "0.0.0.0");
    assert!(matches!(
        RobinhoodMcpAdapter::connect(cfg).await,
        Err(BrokerError::Scope(_))
    ));
    assert!(!brokers::robinhood_mcp::writes_permitted(
        "https://agent.robinhood.com/mcp/trading"
    ));
    assert!(brokers::robinhood_mcp::writes_permitted(
        "http://127.0.0.1:9/mcp"
    ));
}

#[test]
fn debug_output_hides_the_token() {
    let cfg = brokers::robinhood_mcp::McpConfig {
        server_url: "https://agent.robinhood.com/mcp/trading".into(),
        manifest: support::mcp::manifest(),
        bearer_token: "super-secret".into(),
        account_scope: "acct-1".into(),
    };
    assert!(!format!("{cfg:?}").contains("super-secret"));
}
