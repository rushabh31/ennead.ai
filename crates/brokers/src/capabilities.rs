//! Owner: task C. contracts/schemas/broker-capabilities.v1.json.
use chrono::{DateTime, Utc};
use domain::enums::{Environment, GatewayKind};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CapabilityQuery {
    pub environment: Environment,
    pub instrument_id: String,
    pub session: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpTool {
    pub name: String,
    pub schema_sha256: String,
    pub access: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpIdentity {
    pub server_url: String,
    pub protocol_version: String,
    pub server_name: String,
    pub tools: Vec<McpTool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    /// "simulator" | "alpaca" | "robinhood_mcp"
    pub broker: String,
    pub environment: Environment,
    /// "proposed" | "paper_tested" | "live_certified" | "degraded" | "withdrawn"
    pub support_status: String,
    pub sides: Vec<String>,
    pub fractional_increment: Option<Decimal>,
    pub time_in_force: Vec<String>,
    pub order_types: Vec<String>,
    pub preview: bool,
    pub replace: bool,
    pub native_stop: bool,
    pub brackets_oco: bool,
    pub reduce_only: bool,
    pub idempotent_client_order_id: bool,
    pub fill_stream: bool,
    pub history_lookback_days: u32,
    pub rate_limit_per_minute: u32,
    pub polling_cadence_ms: Option<u64>,
    pub expected_reconciliation_delay_ms: u64,
    pub credential_expires_at: Option<DateTime<Utc>>,
    pub tested_at: Option<DateTime<Utc>>,
    pub degraded_flags: Vec<String>,
    /// Robinhood MCP only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<McpIdentity>,
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|s| s.to_string()).collect()
}

/// Static defaults used by the API.
///
/// Only the simulator is `paper_tested`: the external adapters have run against mocks only, so
/// they are `proposed`. Every live entry carries `live_disabled`, except Alpaca live, which the
/// live gate controls.
pub fn capabilities_for(kind: GatewayKind, env: Environment) -> Capabilities {
    let mut caps = Capabilities {
        broker: "simulator".into(),
        environment: env,
        support_status: "proposed".into(),
        sides: strings(&["buy", "sell"]),
        fractional_increment: None,
        time_in_force: strings(&["day"]),
        order_types: strings(&["market", "limit"]),
        preview: false,
        replace: false,
        native_stop: false,
        brackets_oco: false,
        reduce_only: false,
        idempotent_client_order_id: false,
        fill_stream: false,
        history_lookback_days: 0,
        rate_limit_per_minute: 0,
        polling_cadence_ms: None,
        expected_reconciliation_delay_ms: 0,
        credential_expires_at: None,
        tested_at: None,
        degraded_flags: Vec::new(),
        mcp: None,
    };
    match kind {
        GatewayKind::Simulator => {
            caps.support_status = "paper_tested".into();
            caps.order_types = strings(&["market", "limit", "stop"]);
            caps.preview = true;
            caps.replace = true;
            caps.native_stop = true;
            caps.idempotent_client_order_id = true;
            caps.fill_stream = true;
            caps.history_lookback_days = 1;
            caps.rate_limit_per_minute = 6000;
            caps.degraded_flags = strings(&["simulated_fills"]);
        }
        GatewayKind::AlpacaPaper | GatewayKind::AlpacaLive => {
            caps.broker = "alpaca".into();
            caps.time_in_force = strings(&["day", "gtc", "ioc", "fok"]);
            caps.order_types = strings(&["market", "limit", "stop", "stop_limit"]);
            caps.replace = true;
            caps.native_stop = true;
            // Alpaca refuses a second order with a client order id it already holds; the
            // adapter answers that refusal with a lookup, so a resend can never double an order.
            // Documented behaviour, checked against mocks only.
            caps.idempotent_client_order_id = true;
            caps.fill_stream = true;
            caps.history_lookback_days = 90;
            caps.rate_limit_per_minute = 200;
            caps.expected_reconciliation_delay_ms = 30_000;
            caps.degraded_flags = strings(&["certified_against_mocks_only"]);
        }
        GatewayKind::RobinhoodMcp => {
            caps.broker = "robinhood_mcp".into();
            caps.history_lookback_days = 30;
            caps.rate_limit_per_minute = 60;
            caps.polling_cadence_ms = Some(5_000);
            caps.expected_reconciliation_delay_ms = 10_000;
            caps.degraded_flags = strings(&["unverified_tool_manifest"]);
            if env == Environment::Paper {
                caps.degraded_flags
                    .push("paper_simulated_by_internal_simulator".into());
            }
        }
    }
    match (kind, env) {
        // Gated live routing: whether a live order may go out is decided by the live gate, not
        // here. Alpaca live has never been exercised against the real service.
        (GatewayKind::AlpacaLive, Environment::Live) => {
            caps.degraded_flags
                .push("never_exercised_against_real_service".into());
        }
        (GatewayKind::AlpacaLive, Environment::Paper) => {
            caps.degraded_flags
                .push("venue_environment_mismatch".into());
        }
        (_, Environment::Live) => {
            caps.support_status = "proposed".into();
            caps.degraded_flags.push("live_disabled".into());
        }
        (_, Environment::Paper) => {}
    }
    caps
}
