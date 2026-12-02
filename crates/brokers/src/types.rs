//! Owner: task C. Typed request, response and event envelopes.
use chrono::{DateTime, NaiveDate, Utc};
use execution::Side;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sim::SimOrderRole;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrderRequest {
    pub client_order_id: String,
    pub instrument_id: String,
    pub symbol: String,
    pub side: Side,
    pub qty: i64,
    pub order_type: String,
    pub limit_price: Option<Decimal>,
    pub stop_price: Option<Decimal>,
    pub time_in_force: String,
    pub role: SimOrderRole,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CancelRequest {
    pub client_order_id: String,
    pub broker_order_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplaceRequest {
    pub client_order_id: String,
    pub broker_order_id: Option<String>,
    pub new_qty: i64,
    /// The stop trigger the venue should work from now on; `None` leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_price: Option<Decimal>,
    /// The limit of a stop-limit order; `None` leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_price: Option<Decimal>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum OrderLookup {
    ByClientId(String),
    ByBrokerId(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrokerOrder {
    pub client_order_id: String,
    pub broker_order_id: String,
    pub status: String,
    pub qty: i64,
    pub filled_qty: i64,
    /// The stop trigger the venue works, when it reports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_price: Option<Decimal>,
    /// The limit the venue works (a stop-limit's limit), when it reports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_price: Option<Decimal>,
    /// The desk symbol of the order's instrument (after the symbol map), when the venue reports
    /// the order's symbol. The reconciler uses it to tell a foreign order on a held instrument
    /// from one on an instrument the desk never touched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrokerFill {
    pub execution_id: String,
    pub client_order_id: Option<String>,
    pub side: Side,
    pub qty: i64,
    pub price: Decimal,
    pub fee: Decimal,
    pub venue_time: DateTime<Utc>,
    pub raw_digest: String,
    /// The venue's symbol, when the venue reports one. Needed to journal executions of orders
    /// the desk never sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FillPage {
    pub fills: Vec<BrokerFill>,
    pub next_cursor: Option<String>,
    /// Fee corrections the venue's history reports alongside these fills.
    #[serde(default)]
    pub fee_corrections: Vec<BrokerFeeCorrection>,
    /// Fill activities of this page the adapter could not read (FIX3-EXEC: one unreadable
    /// activity no longer fails the page). Never booked; the consumer decides whether each is a
    /// desk fill (critical break, cursor held) or a foreign one.
    #[serde(default)]
    pub unreadable: Vec<UnreadableFill>,
}

/// A fill activity the venue listed that the adapter could not turn into a [`BrokerFill`] (for
/// example a whole-share fill without a whole-share cumulative quantity: keyed any other way it
/// could be booked twice).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnreadableFill {
    /// The venue's id of the activity.
    pub activity_id: String,
    /// The venue order it belongs to.
    pub order_id: String,
    /// The order's original client order id, when the venue shows the order.
    pub client_order_id: Option<String>,
    /// When the venue says it happened, if it says.
    pub venue_time: Option<DateTime<Utc>>,
    /// Why it could not be read.
    pub detail: String,
}

/// The listed form of `BrokerEvent::FeeCorrection`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BrokerFeeCorrection {
    /// Empty when the venue does not tie the charge to an execution.
    pub execution_id: String,
    /// The additional amount charged; negative for a rebate.
    pub fee: Decimal,
    /// The venue's id of this correction: the booking dedupe key when present.
    pub correction_id: Option<String>,
    /// The desk symbol the venue charged the fee for (Alpaca's regulatory SEC/TAF fees name the
    /// sold symbol), when it says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    /// The venue canceled this fee activity: a booked charge is reversed, never charged anew.
    #[serde(default)]
    pub canceled: bool,
    /// The venue's own instant of the activity, when it gives one. Preferred over the stamp in
    /// the activity id for dating the fee. NEEDS VERIFICATION against the real API: Alpaca
    /// documents `transaction_time` on trade activities; a FEE activity may carry a `date` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transaction_time: Option<DateTime<Utc>>,
}

impl BrokerFeeCorrection {
    /// The venue's activity date, from an id stamped `YYYYMMDDHHMMSSmmm::<unique>` (Alpaca's
    /// activity ids). `None` for any other id.
    pub fn venue_date(&self) -> Option<NaiveDate> {
        let (stamp, unique) = self.correction_id.as_deref()?.split_once("::")?;
        if unique.is_empty() || stamp.len() != 17 || !stamp.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        NaiveDate::parse_from_str(&stamp[..8], "%Y%m%d").ok()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountSnapshot {
    pub cash: Decimal,
    pub buying_power: Decimal,
    pub read_at: DateTime<Utc>,
    /// Whether the venue account refuses short sales, when the adapter reads it (Alpaca paper).
    /// `Some(false)` is a condition the worker warns about; `None` is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_shorting: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrokerPosition {
    /// The desk instrument (or desk symbol) the adapter attributes the position to. On a venue
    /// with a symbol map this is a guess after a restart (R-A 2): comparisons use
    /// [`Self::venue_key`].
    pub instrument_id: String,
    pub symbol: String,
    pub qty: i64,
    /// The symbol exactly as the venue reports the position, never renamed. `None` for a venue
    /// that holds desk instruments (the simulator).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub venue_symbol: Option<String>,
}

impl BrokerPosition {
    /// What the position is compared under: the venue's own symbol when the adapter gives it,
    /// else the instrument id.
    pub fn venue_key(&self) -> &str {
        self.venue_symbol.as_deref().unwrap_or(&self.instrument_id)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReconcileSnapshot {
    pub account: AccountSnapshot,
    pub positions: Vec<BrokerPosition>,
    pub open_orders: Vec<BrokerOrder>,
    pub fills: Vec<BrokerFill>,
    #[serde(default)]
    pub fee_corrections: Vec<BrokerFeeCorrection>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrderPreview {
    pub estimated_cost: Decimal,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, thiserror::Error)]
pub enum BrokerError {
    #[error("rejected {code}: {message}")]
    Rejected { code: String, message: String },
    #[error("throttled; retry after {retry_after_ms} ms")]
    Throttled { retry_after_ms: u64 },
    #[error("authorization expired")]
    AuthExpired,
    #[error("retryable read failure: {0}")]
    RetryableRead(String),
    #[error("unknown write outcome: {0}")]
    UnknownWrite(String),
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("schema drift: {0}")]
    SchemaDrift(String),
    #[error("scope violation: {0}")]
    Scope(String),
    /// The venue refused an order for want of available quantity (Alpaca 403 "insufficient qty
    /// available", e.g. shares held by a resting stop). A rejection: nothing was placed. Frozen by
    /// live-readiness W0; produced by the live arm from P1 on (design Gap 2).
    #[error("insufficient_qty: {message}")]
    InsufficientQty { message: String },
    /// The venue refused an order as a potential wash trade against the account's own working
    /// order. A rejection: nothing was placed. Frozen by W0; produced from P1 on.
    ///
    /// The text of both variants starts with the code storage matches on (`wash_trade`,
    /// `insufficient_qty`): `dispatch::error_code` stores `to_string()` for any variant other
    /// than `Rejected`, and `positions.rs` matches `native_status LIKE '%wash_trade%'`.
    #[error("wash_trade: {message}")]
    WashTrade { message: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CommandOutcome {
    Accepted {
        broker_order_id: String,
        native_status: String,
        response_digest: String,
    },
    Rejected {
        error: BrokerError,
        response_digest: Option<String>,
    },
    Unknown {
        reason: String,
        response_digest: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum BrokerEvent {
    Ack {
        client_order_id: String,
        broker_order_id: String,
    },
    Fill(BrokerFill),
    Canceled {
        client_order_id: String,
    },
    CancelRejected {
        client_order_id: String,
        reason: String,
    },
    Rejected {
        client_order_id: String,
        reason: String,
    },
    Replaced {
        client_order_id: String,
        qty: i64,
    },
    FeeCorrection {
        execution_id: String,
        fee: Decimal,
        correction_id: Option<String>,
    },
    Disconnected,
    Reconnected,
}
