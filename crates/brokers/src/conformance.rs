//! Owner: task C. One scenario suite run against every adapter (spec ch. 13 broker SDK list).
//!
//! A scenario that the venue cannot express (its driver hook returns `false`) appears in neither
//! list. `expired_auth` runs last because it leaves the adapter unauthorized. Corporate actions
//! are not covered: no adapter operation expresses them.
use crate::{
    BrokerAdapter, BrokerError, BrokerEvent, BrokerFill, BrokerOrder, CancelRequest,
    CapabilityQuery, CommandOutcome, OrderLookup, OrderRequest, ReplaceRequest,
};
use async_trait::async_trait;
use domain::enums::Environment;
use futures::stream::{BoxStream, StreamExt};
use rust_decimal::Decimal;
use sim::SimOrderRole;
use std::collections::BTreeMap;
use std::time::Duration;

const DEADLINE: Duration = Duration::from_millis(500);
const EVENT_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Default)]
pub struct Report {
    pub passed: Vec<String>,
    /// (scenario, reason)
    pub failed: Vec<(String, String)>,
}

/// Makes the venue behind an adapter misbehave on demand.
#[async_trait]
pub trait ScenarioDriver: Send {
    /// A resting day limit buy of 40 that the venue can fill in parts.
    fn order(&self, client_order_id: &str) -> OrderRequest {
        OrderRequest {
            client_order_id: client_order_id.into(),
            instrument_id: "SYN:KITE".into(),
            symbol: "KITE".into(),
            side: execution::Side::Buy,
            qty: 40,
            order_type: "limit".into(),
            limit_price: Some(Decimal::new(5005, 2)),
            stop_price: None,
            time_in_force: "day".into(),
            role: SimOrderRole::Entry,
        }
    }
    /// Fill some, not all, of a working order.
    async fn induce_partial(&mut self, client_order_id: &str);
    /// Make the next cancel of this order lose to a fill of the remainder.
    async fn induce_cancel_race(&mut self, client_order_id: &str);
    /// Lose the response to the next submit although the venue accepts it.
    async fn induce_unknown_write(&mut self);
    /// Orders the venue created for this client id.
    async fn venue_submissions(&mut self, client_order_id: &str) -> usize;
    /// Break the event feed (or the next poll) while part of the order fills, then let it recover.
    async fn induce_disconnect(&mut self, client_order_id: &str);
    /// Throttle the next read.
    async fn induce_throttle(&mut self) -> bool;
    /// Produce a fee correction on the event feed.
    async fn induce_fee_correction(&mut self) -> bool;
    /// Put another account's data at the venue; returns ids or symbols that must never appear.
    async fn inject_foreign_data(&mut self) -> Vec<String>;
    /// Revoke the credentials.
    async fn expire_auth(&mut self) -> bool;
}

/// `Ok(false)` means not applicable to this venue.
type Scenario = Result<bool, String>;

pub async fn run(adapter: &dyn BrokerAdapter, driver: &mut dyn ScenarioDriver) -> Report {
    let mut report = Report::default();
    macro_rules! scenario {
        ($name:literal, $future:expr) => {
            match $future.await {
                Ok(true) => report.passed.push($name.to_string()),
                Ok(false) => {}
                Err(reason) => report.failed.push(($name.to_string(), reason)),
            }
        };
    }
    scenario!("endpoint_discovery", endpoint_discovery(adapter));
    scenario!("account_reads", account_reads(adapter));
    scenario!("submit_and_lookup", submit_and_lookup(adapter, driver));
    scenario!("partial_fills", partial_fills(adapter, driver));
    scenario!("cancel_fill_race", cancel_fill_race(adapter, driver));
    scenario!("unknown_write", unknown_write(adapter, driver));
    scenario!("reconnect", reconnect(adapter, driver));
    scenario!("throttling", throttling(adapter, driver));
    scenario!("fee_correction", fee_correction(adapter, driver));
    scenario!("tenant_isolation", tenant_isolation(adapter, driver));
    scenario!(
        "unsupported_operations",
        unsupported_operations(adapter, driver)
    );
    scenario!("expired_auth", expired_auth(adapter, driver));
    report
}

fn ensure(condition: bool, reason: impl Into<String>) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(reason.into())
    }
}

fn text<E: std::fmt::Display>(context: &'static str) -> impl Fn(E) -> String {
    move |e| format!("{context}: {e}")
}

fn query() -> CapabilityQuery {
    CapabilityQuery {
        environment: Environment::Paper,
        instrument_id: "SYN:KITE".into(),
        session: "regular".into(),
    }
}

async fn submit(adapter: &dyn BrokerAdapter, order: &OrderRequest) -> Result<String, String> {
    match adapter.submit(order, DEADLINE).await {
        CommandOutcome::Accepted {
            broker_order_id, ..
        } => Ok(broker_order_id),
        other => Err(format!("submit was not accepted: {other:?}")),
    }
}

async fn lookup(adapter: &dyn BrokerAdapter, cid: &str) -> Result<BrokerOrder, String> {
    adapter
        .get_order(&OrderLookup::ByClientId(cid.into()))
        .await
        .map_err(text("get_order"))?
        .ok_or_else(|| format!("order {cid} not found"))
}

fn cancel_request(cid: &str) -> CancelRequest {
    CancelRequest {
        client_order_id: cid.into(),
        broker_order_id: None,
    }
}

/// Best effort: keeps one scenario's order from filling during the next.
async fn cleanup(adapter: &dyn BrokerAdapter, cid: &str) {
    let _ = adapter.cancel(&cancel_request(cid), DEADLINE).await;
}

/// Every execution, de-duplicated by execution id.
async fn all_fills(adapter: &dyn BrokerAdapter) -> Result<Vec<BrokerFill>, BrokerError> {
    let mut fills = BTreeMap::new();
    let mut cursor = None;
    for _ in 0..1000 {
        let page = adapter.list_fills(cursor).await?;
        for fill in page.fills {
            fills.insert(fill.execution_id.clone(), fill);
        }
        cursor = page.next_cursor;
        if cursor.is_none() {
            return Ok(fills.into_values().collect());
        }
    }
    Err(BrokerError::RetryableRead(
        "fill pagination does not end".into(),
    ))
}

async fn filled_by_executions(adapter: &dyn BrokerAdapter, cid: &str) -> Result<i64, String> {
    Ok(all_fills(adapter)
        .await
        .map_err(text("list_fills"))?
        .iter()
        .filter(|f| f.client_order_id.as_deref() == Some(cid))
        .map(|f| f.qty)
        .sum())
}

async fn wait_for(
    stream: &mut BoxStream<'static, BrokerEvent>,
    wanted: impl Fn(&BrokerEvent) -> bool,
    name: &str,
) -> Result<(), String> {
    tokio::time::timeout(EVENT_TIMEOUT, async {
        while let Some(event) = stream.next().await {
            if wanted(&event) {
                return Ok(());
            }
        }
        Err(format!("stream ended before {name}"))
    })
    .await
    .map_err(|_| format!("no {name} event"))?
}

async fn endpoint_discovery(adapter: &dyn BrokerAdapter) -> Scenario {
    let caps = adapter
        .capabilities(&query())
        .await
        .map_err(text("capabilities"))?;
    let expected = crate::capabilities_for(adapter.kind(), Environment::Paper).broker;
    ensure(
        caps.broker == expected,
        format!("broker is {}", caps.broker),
    )?;
    ensure(caps.environment == Environment::Paper, "wrong environment")?;
    ensure(
        !caps.order_types.is_empty() && !caps.sides.is_empty(),
        "no order types or sides",
    )?;
    ensure(
        caps.fill_stream || caps.polling_cadence_ms.is_some(),
        "a polling adapter must publish its cadence",
    )?;
    Ok(true)
}

async fn account_reads(adapter: &dyn BrokerAdapter) -> Scenario {
    adapter.read_account().await.map_err(text("read_account"))?;
    adapter
        .list_positions()
        .await
        .map_err(text("list_positions"))?;
    adapter
        .list_open_orders()
        .await
        .map_err(text("list_open_orders"))?;
    adapter.reconcile().await.map_err(text("reconcile"))?;
    Ok(true)
}

async fn submit_and_lookup(
    adapter: &dyn BrokerAdapter,
    driver: &mut dyn ScenarioDriver,
) -> Scenario {
    let cid = "conf-lookup";
    let id = submit(adapter, &driver.order(cid)).await?;
    let by_client = lookup(adapter, cid).await?;
    ensure(by_client.broker_order_id == id, "broker id mismatch")?;
    let by_broker = adapter
        .get_order(&OrderLookup::ByBrokerId(id))
        .await
        .map_err(text("get_order by broker id"))?;
    ensure(
        by_broker.is_some_and(|o| o.client_order_id == cid),
        "lookup by broker id failed",
    )?;
    let open = adapter
        .list_open_orders()
        .await
        .map_err(text("list_open_orders"))?;
    ensure(
        open.iter().any(|o| o.client_order_id == cid),
        "order missing from open orders",
    )?;
    cleanup(adapter, cid).await;
    Ok(true)
}

async fn partial_fills(adapter: &dyn BrokerAdapter, driver: &mut dyn ScenarioDriver) -> Scenario {
    let cid = "conf-partial";
    submit(adapter, &driver.order(cid)).await?;
    driver.induce_partial(cid).await;
    let order = lookup(adapter, cid).await?;
    ensure(
        order.filled_qty > 0 && order.filled_qty < order.qty,
        format!("not partial: {} of {}", order.filled_qty, order.qty),
    )?;
    ensure(
        filled_by_executions(adapter, cid).await? == order.filled_qty,
        "executions do not sum to the filled quantity",
    )?;
    cleanup(adapter, cid).await;
    Ok(true)
}

async fn cancel_fill_race(
    adapter: &dyn BrokerAdapter,
    driver: &mut dyn ScenarioDriver,
) -> Scenario {
    let cid = "conf-race";
    submit(adapter, &driver.order(cid)).await?;
    driver.induce_partial(cid).await;
    let before = lookup(adapter, cid).await?.filled_qty;
    driver.induce_cancel_race(cid).await;
    let outcome = adapter.cancel(&cancel_request(cid), DEADLINE).await;
    ensure(
        !matches!(outcome, CommandOutcome::Unknown { .. }),
        format!("cancel outcome unknown: {outcome:?}"),
    )?;
    let after = lookup(adapter, cid).await?;
    ensure(after.filled_qty > before, "the racing fill was lost")?;
    ensure(
        filled_by_executions(adapter, cid).await? == after.filled_qty,
        "racing fill double counted or missing",
    )?;
    Ok(true)
}

async fn unknown_write(adapter: &dyn BrokerAdapter, driver: &mut dyn ScenarioDriver) -> Scenario {
    let cid = "conf-unknown";
    let order = driver.order(cid);
    driver.induce_unknown_write().await;
    let outcome = adapter.submit(&order, DEADLINE).await;
    ensure(
        matches!(outcome, CommandOutcome::Unknown { .. }),
        format!("expected an unknown outcome: {outcome:?}"),
    )?;
    lookup(adapter, cid).await?;
    ensure(
        driver.venue_submissions(cid).await == 1,
        "the venue must hold exactly one order",
    )?;
    let caps = adapter
        .capabilities(&query())
        .await
        .map_err(text("capabilities"))?;
    if caps.idempotent_client_order_id {
        submit(adapter, &order).await?;
        ensure(
            driver.venue_submissions(cid).await == 1,
            "resubmission duplicated the order",
        )?;
    }
    cleanup(adapter, cid).await;
    Ok(true)
}

async fn reconnect(adapter: &dyn BrokerAdapter, driver: &mut dyn ScenarioDriver) -> Scenario {
    let cid = "conf-reconnect";
    let caps = adapter
        .capabilities(&query())
        .await
        .map_err(text("capabilities"))?;
    submit(adapter, &driver.order(cid)).await?;
    if caps.fill_stream {
        let mut stream = adapter
            .subscribe_events(None)
            .await
            .map_err(text("subscribe_events"))?;
        driver.induce_disconnect(cid).await;
        wait_for(
            &mut stream,
            |e| *e == BrokerEvent::Disconnected,
            "disconnected",
        )
        .await?;
        wait_for(
            &mut stream,
            |e| *e == BrokerEvent::Reconnected,
            "reconnected",
        )
        .await?;
    } else {
        driver.induce_disconnect(cid).await;
        match all_fills(adapter).await {
            Ok(_) | Err(BrokerError::RetryableRead(_)) => {}
            Err(e) => return Err(format!("poll during outage: {e}")),
        }
    }
    ensure(
        filled_by_executions(adapter, cid).await? > 0,
        "the fill made during the outage cannot be recovered",
    )?;
    cleanup(adapter, cid).await;
    Ok(true)
}

async fn throttling(adapter: &dyn BrokerAdapter, driver: &mut dyn ScenarioDriver) -> Scenario {
    if !driver.induce_throttle().await {
        return Ok(false);
    }
    let throttled = adapter.read_account().await;
    ensure(
        matches!(throttled, Err(BrokerError::Throttled { retry_after_ms }) if retry_after_ms > 0),
        format!("expected throttling: {throttled:?}"),
    )?;
    adapter
        .read_account()
        .await
        .map_err(text("read after throttling"))?;
    Ok(true)
}

async fn fee_correction(adapter: &dyn BrokerAdapter, driver: &mut dyn ScenarioDriver) -> Scenario {
    // Subscribe first so the correction cannot be missed; venues without a feed skip.
    let stream = adapter.subscribe_events(None).await;
    if !driver.induce_fee_correction().await {
        return Ok(false);
    }
    let mut stream = stream.map_err(text("subscribe_events"))?;
    wait_for(
        &mut stream,
        |e| matches!(e, BrokerEvent::FeeCorrection { .. }),
        "fee correction",
    )
    .await?;
    Ok(true)
}

async fn tenant_isolation(
    adapter: &dyn BrokerAdapter,
    driver: &mut dyn ScenarioDriver,
) -> Scenario {
    let markers = driver.inject_foreign_data().await;
    ensure(!markers.is_empty(), "driver injected nothing")?;
    let snapshot = adapter.reconcile().await.map_err(text("reconcile"))?;
    let fills = all_fills(adapter).await.map_err(text("list_fills"))?;
    let mut visible = Vec::new();
    for p in &snapshot.positions {
        visible.extend([p.symbol.clone(), p.instrument_id.clone()]);
    }
    for o in &snapshot.open_orders {
        visible.extend([o.client_order_id.clone(), o.broker_order_id.clone()]);
    }
    for f in snapshot.fills.iter().chain(&fills) {
        visible.push(f.execution_id.clone());
        visible.extend(f.client_order_id.clone());
    }
    for marker in &markers {
        ensure(
            !visible.contains(marker),
            format!("foreign data visible: {marker}"),
        )?;
        let found = adapter
            .get_order(&OrderLookup::ByClientId(marker.clone()))
            .await
            .map_err(text("get_order"))?;
        ensure(found.is_none(), format!("foreign order visible: {marker}"))?;
    }
    Ok(true)
}

async fn unsupported_operations(
    adapter: &dyn BrokerAdapter,
    driver: &mut dyn ScenarioDriver,
) -> Scenario {
    let caps = adapter
        .capabilities(&query())
        .await
        .map_err(text("capabilities"))?;
    let cid = "conf-unsupported";
    let order = driver.order(cid);
    match adapter.preview(&order).await {
        Ok(_) if caps.preview => {}
        Err(BrokerError::Unsupported(_)) if !caps.preview => {}
        other => return Err(format!("preview disagrees with capabilities: {other:?}")),
    }
    submit(adapter, &order).await?;
    let replace = ReplaceRequest {
        client_order_id: cid.into(),
        broker_order_id: None,
        new_qty: 30,
        stop_price: None,
        limit_price: None,
    };
    match adapter.replace(&replace, DEADLINE).await {
        CommandOutcome::Accepted { .. } if caps.replace => {
            ensure(lookup(adapter, cid).await?.qty == 30, "replace not applied")?;
        }
        CommandOutcome::Rejected {
            error: BrokerError::Unsupported(_),
            ..
        } if !caps.replace => {}
        other => return Err(format!("replace disagrees with capabilities: {other:?}")),
    }
    cleanup(adapter, cid).await;
    Ok(true)
}

async fn expired_auth(adapter: &dyn BrokerAdapter, driver: &mut dyn ScenarioDriver) -> Scenario {
    if !driver.expire_auth().await {
        return Ok(false);
    }
    let read = adapter.read_account().await;
    ensure(
        read == Err(BrokerError::AuthExpired),
        format!("read after expiry: {read:?}"),
    )?;
    let write = adapter
        .submit(&driver.order("conf-expired"), DEADLINE)
        .await;
    ensure(
        matches!(
            write,
            CommandOutcome::Rejected {
                error: BrokerError::AuthExpired,
                ..
            }
        ),
        format!("write after expiry: {write:?}"),
    )?;
    Ok(true)
}
