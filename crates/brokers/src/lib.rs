//! Owner: task C. Broker adapter contract and implementations. Only this crate touches venues.
pub mod alpaca;
pub mod alpaca_corporate_actions; // overnight paper N-C (stub by N-P0)
pub mod alpaca_daily; // finding edge SW1
pub mod alpaca_data; // BE-MARKET
pub mod alpaca_news; // BE-MARKET
pub mod alpaca_quotes; // finding edge P0 (stub), B
pub mod alpaca_screener; // real desk P0
pub mod capabilities;
pub mod conformance;
pub mod host_policy; // live-readiness W0 (frozen), filled by P1
pub mod robinhood_mcp;
pub mod simulator;
#[cfg(feature = "testkit")]
pub mod testkit;
pub mod types;

pub use capabilities::{capabilities_for, Capabilities, CapabilityQuery, McpIdentity, McpTool};
pub use sim::{SimFaults, SimOrderRole};
pub use types::*;

use async_trait::async_trait;
use domain::enums::GatewayKind;
use futures::stream::BoxStream;
use std::time::Duration;

#[async_trait]
pub trait BrokerAdapter: Send + Sync {
    fn kind(&self) -> GatewayKind;
    async fn capabilities(&self, q: &CapabilityQuery) -> Result<Capabilities, BrokerError>;
    async fn read_account(&self) -> Result<AccountSnapshot, BrokerError>;
    async fn list_positions(&self) -> Result<Vec<BrokerPosition>, BrokerError>;
    async fn list_open_orders(&self) -> Result<Vec<BrokerOrder>, BrokerError>;
    async fn get_order(&self, l: &OrderLookup) -> Result<Option<BrokerOrder>, BrokerError>;
    async fn list_fills(&self, cursor: Option<String>) -> Result<FillPage, BrokerError>;
    async fn preview(&self, r: &OrderRequest) -> Result<OrderPreview, BrokerError>;
    async fn submit(&self, r: &OrderRequest, deadline: Duration) -> CommandOutcome;
    async fn cancel(&self, r: &CancelRequest, deadline: Duration) -> CommandOutcome;
    async fn replace(&self, r: &ReplaceRequest, deadline: Duration) -> CommandOutcome;
    async fn subscribe_events(
        &self,
        from: Option<String>,
    ) -> Result<BoxStream<'static, BrokerEvent>, BrokerError>;
    async fn reconcile(&self) -> Result<ReconcileSnapshot, BrokerError>;
}
