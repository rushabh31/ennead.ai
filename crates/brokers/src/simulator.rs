//! Owner: task C. `BrokerAdapter` over the persisted `sim::SimExchange`.
//!
//! Every change is saved before it is reported: if the state file cannot be written the change is
//! discarded. Reports are streamed to subscribers; executions caused by a command (a cancel race)
//! are also returned by the next `advance_to`, so a caller that only drives bars cannot miss them.
//! Deadlines do not apply: the venue answers synchronously.
//!
//! `list_fills` cursors are positions in the venue log. `next_cursor` is `Some` whenever the page
//! returned anything and `None` once there is nothing newer.
use crate::{
    capabilities_for, AccountSnapshot, BrokerAdapter, BrokerError, BrokerEvent,
    BrokerFeeCorrection, BrokerFill, BrokerOrder, BrokerPosition, CancelRequest, Capabilities,
    CapabilityQuery, CommandOutcome, FillPage, OrderLookup, OrderPreview, OrderRequest,
    ReconcileSnapshot, ReplaceRequest,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use domain::digest::canonical_digest;
use domain::enums::GatewayKind;
use domain::fixture::SessionFixture;
use domain::time::bar_time;
use futures::stream::{BoxStream, StreamExt};
use rust_decimal::Decimal;
use sim::{SimExchange, SimFaults, SimOrder, SimOrderKind, SimOrderStatus, SimReport};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_stream::wrappers::UnboundedReceiverStream;

struct Inner {
    exchange: SimExchange,
    /// The bar at which commands act.
    bar: u32,
    subscribers: Vec<mpsc::UnboundedSender<BrokerEvent>>,
    carried: Vec<BrokerEvent>,
}

pub struct SimulatorAdapter {
    state_path: PathBuf,
    session_start: DateTime<Utc>,
    inner: Mutex<Inner>,
}

impl SimulatorAdapter {
    pub fn open(
        state_path: PathBuf,
        fx: SessionFixture,
        seed: u64,
        faults: SimFaults,
    ) -> std::io::Result<Self> {
        let exchange = SimExchange::load_or_new(&state_path, &fx, seed, faults)?;
        exchange.save(&state_path)?;
        Ok(Self {
            state_path,
            session_start: fx.session_start,
            inner: Mutex::new(Inner {
                bar: exchange.last_bar().unwrap_or(0),
                exchange,
                subscribers: Vec::new(),
                carried: Vec::new(),
            }),
        })
    }

    /// submit/cancel/replace act at the current bar.
    pub fn set_bar(&self, bar: u32) {
        self.lock().bar = bar;
    }

    /// Replaces the venue fault flags and re-arms the one-shot ones (failure drills).
    pub fn set_faults(&self, faults: SimFaults) {
        self.lock().exchange.set_faults(faults);
    }

    /// `on_bar` for every unprocessed bar up to `bar`, then persist. The events are also pushed to
    /// subscribers. An already processed bar yields nothing. If the state cannot be saved nothing
    /// advances and nothing is returned, so the same call can be retried.
    pub async fn advance_to(&self, bar: u32) -> Vec<BrokerEvent> {
        let mut inner = self.lock();
        let mut next = inner.exchange.clone();
        let mut events = Vec::new();
        let first = next.last_bar().map_or(0, |b| b + 1);
        for b in first..=bar {
            let was_down = next.is_disconnected();
            let reports = next.on_bar(b);
            if next.is_disconnected() {
                events.push(BrokerEvent::Disconnected);
                continue;
            }
            if was_down {
                events.push(BrokerEvent::Reconnected);
            }
            events.extend(reports.iter().filter_map(|r| self.event(&next, r)));
        }
        if let Err(error) = next.save(&self.state_path) {
            tracing::error!(%error, "simulator state not saved; bar not advanced");
            return Vec::new();
        }
        inner.exchange = next;
        inner.bar = bar;
        publish(&mut inner, &events);
        let mut out = std::mem::take(&mut inner.carried);
        out.extend(events);
        out
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        // State is replaced only after a successful save, so a poisoned lock holds valid state.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Runs a venue command on a copy of the book and commits it only once saved.
    fn command(
        &self,
        run: impl FnOnce(&mut SimExchange, u32) -> Vec<SimReport>,
    ) -> Result<(Vec<SimReport>, SimExchange), CommandOutcome> {
        let mut inner = self.lock();
        let mut next = inner.exchange.clone();
        let reports = run(&mut next, inner.bar);
        if let Err(e) = next.save(&self.state_path) {
            return Err(rejected(
                BrokerError::Rejected {
                    code: "state_persist_failed".into(),
                    message: e.to_string(),
                },
                None,
            ));
        }
        inner.exchange = next.clone();
        let events: Vec<_> = reports
            .iter()
            .filter_map(|r| self.event(&next, r))
            .collect();
        publish(&mut inner, &events);
        inner.carried.extend(
            events
                .into_iter()
                .filter(|e| matches!(e, BrokerEvent::Fill(_) | BrokerEvent::FeeCorrection { .. })),
        );
        Ok((reports, next))
    }

    fn fill(&self, report: &SimReport) -> Option<BrokerFill> {
        let SimReport::Fill {
            client_order_id,
            execution_id,
            side,
            qty,
            price,
            fee,
            bar,
        } = report
        else {
            return None;
        };
        Some(BrokerFill {
            execution_id: execution_id.clone(),
            client_order_id: Some(client_order_id.clone()),
            side: *side,
            qty: *qty,
            price: *price,
            fee: *fee,
            venue_time: bar_time(self.session_start, *bar),
            raw_digest: canonical_digest(report),
            symbol: None,
        })
    }

    fn event(&self, exchange: &SimExchange, report: &SimReport) -> Option<BrokerEvent> {
        Some(match report.clone() {
            SimReport::Ack {
                client_order_id,
                sim_order_id,
                ..
            } => BrokerEvent::Ack {
                client_order_id,
                broker_order_id: sim_order_id,
            },
            SimReport::Fill { .. } => BrokerEvent::Fill(self.fill(report)?),
            SimReport::Canceled {
                client_order_id, ..
            } => BrokerEvent::Canceled { client_order_id },
            SimReport::CancelRejected {
                client_order_id,
                reason,
            } => BrokerEvent::CancelRejected {
                client_order_id,
                reason,
            },
            // A refused replace leaves the order working: it is not an order rejection.
            SimReport::Rejected {
                client_order_id,
                reason,
            } => {
                let working = exchange
                    .open_orders()
                    .iter()
                    .any(|(o, _)| o.client_order_id == client_order_id);
                if working {
                    return None;
                }
                BrokerEvent::Rejected {
                    client_order_id,
                    reason,
                }
            }
            SimReport::Replaced {
                client_order_id,
                qty,
            } => BrokerEvent::Replaced {
                client_order_id,
                qty,
            },
            SimReport::FeeCorrection { .. } => {
                let BrokerFeeCorrection {
                    execution_id,
                    fee,
                    correction_id,
                    ..
                } = fee_correction(report)?;
                BrokerEvent::FeeCorrection {
                    execution_id,
                    fee,
                    correction_id,
                }
            }
        })
    }

    /// The log from `cursor` as one page; `next_cursor` is the end of the log.
    fn page_from(&self, exchange: &SimExchange, cursor: usize) -> FillPage {
        let (log, next) = exchange.fills_since(cursor);
        FillPage {
            fills: log.iter().filter_map(|r| self.fill(r)).collect(),
            next_cursor: (next > cursor).then(|| next.to_string()),
            fee_corrections: log.iter().filter_map(fee_correction).collect(),
            unreadable: Vec::new(),
        }
    }
}

fn fee_correction(report: &SimReport) -> Option<BrokerFeeCorrection> {
    let SimReport::FeeCorrection {
        execution_id,
        fee,
        ordinal,
    } = report
    else {
        return None;
    };
    Some(BrokerFeeCorrection {
        execution_id: execution_id.clone(),
        fee: *fee,
        correction_id: (*ordinal > 0).then(|| format!("{execution_id}:fee:{ordinal}")),
        ..BrokerFeeCorrection::default()
    })
}

fn publish(inner: &mut Inner, events: &[BrokerEvent]) {
    inner
        .subscribers
        .retain(|s| events.iter().all(|e| s.send(e.clone()).is_ok()) && !s.is_closed());
}

fn rejected(error: BrokerError, response_digest: Option<String>) -> CommandOutcome {
    CommandOutcome::Rejected {
        error,
        response_digest,
    }
}

fn refusal(reason: &str, digest: String) -> CommandOutcome {
    rejected(
        BrokerError::Rejected {
            code: reason.into(),
            message: format!("simulator refused the command: {reason}"),
        },
        Some(digest),
    )
}

fn accepted(status: SimOrderStatus, native_status: &str, digest: String) -> CommandOutcome {
    CommandOutcome::Accepted {
        broker_order_id: status.sim_order_id,
        native_status: native_status.into(),
        response_digest: digest,
    }
}

fn broker_order(s: SimOrderStatus) -> BrokerOrder {
    BrokerOrder {
        client_order_id: s.client_order_id,
        broker_order_id: s.sim_order_id,
        status: s.status,
        qty: s.qty,
        filled_qty: s.filled_qty,
        stop_price: None,
        limit_price: None,
        symbol: None,
    }
}

fn sim_order(r: &OrderRequest) -> Result<SimOrder, BrokerError> {
    let price = |p: Option<Decimal>, name: &str| {
        p.ok_or_else(|| BrokerError::Rejected {
            code: "invalid_price".into(),
            message: format!("{name} is required"),
        })
    };
    let kind = match r.order_type.as_str() {
        "market" => SimOrderKind::Market,
        "limit" => SimOrderKind::Limit(price(r.limit_price, "limit_price")?),
        "stop" => SimOrderKind::Stop(price(r.stop_price, "stop_price")?),
        other => {
            return Err(BrokerError::Unsupported(format!("order type {other}")));
        }
    };
    Ok(SimOrder {
        client_order_id: r.client_order_id.clone(),
        instrument_id: r.instrument_id.clone(),
        side: r.side,
        qty: r.qty,
        kind,
        role: r.role,
    })
}

#[async_trait]
impl BrokerAdapter for SimulatorAdapter {
    fn kind(&self) -> GatewayKind {
        GatewayKind::Simulator
    }

    async fn capabilities(&self, q: &CapabilityQuery) -> Result<Capabilities, BrokerError> {
        Ok(capabilities_for(self.kind(), q.environment))
    }

    async fn read_account(&self) -> Result<AccountSnapshot, BrokerError> {
        let inner = self.lock();
        Ok(AccountSnapshot {
            cash: inner.exchange.cash(),
            buying_power: inner.exchange.buying_power(),
            read_at: bar_time(self.session_start, inner.bar),
            no_shorting: None,
        })
    }

    async fn list_positions(&self) -> Result<Vec<BrokerPosition>, BrokerError> {
        Ok(self
            .lock()
            .exchange
            .positions()
            .into_iter()
            .map(|(instrument_id, qty)| BrokerPosition {
                symbol: instrument_id
                    .rsplit(':')
                    .next()
                    .unwrap_or_default()
                    .to_string(),
                instrument_id,
                qty,
                venue_symbol: None,
            })
            .collect())
    }

    async fn list_open_orders(&self) -> Result<Vec<BrokerOrder>, BrokerError> {
        let open = self.lock().exchange.open_orders();
        Ok(open.into_iter().map(|(_, s)| broker_order(s)).collect())
    }

    async fn get_order(&self, l: &OrderLookup) -> Result<Option<BrokerOrder>, BrokerError> {
        let inner = self.lock();
        let client_order_id = match l {
            OrderLookup::ByClientId(c) => Some(c.as_str()),
            OrderLookup::ByBrokerId(b) => inner.exchange.client_order_id_for(b),
        };
        Ok(client_order_id
            .and_then(|c| inner.exchange.lookup(c))
            .map(broker_order))
    }

    async fn list_fills(&self, cursor: Option<String>) -> Result<FillPage, BrokerError> {
        let from = parse_cursor(cursor.as_deref())?;
        Ok(self.page_from(&self.lock().exchange, from))
    }

    async fn preview(&self, r: &OrderRequest) -> Result<OrderPreview, BrokerError> {
        let order = sim_order(r)?;
        let inner = self.lock();
        let price = inner.exchange.reference_price(&order.kind);
        Ok(OrderPreview {
            estimated_cost: Decimal::from(order.qty) * price + inner.exchange.fee_per_execution(),
            warnings: vec!["simulated estimate".into()],
        })
    }

    async fn submit(&self, r: &OrderRequest, _deadline: Duration) -> CommandOutcome {
        let order = match sim_order(r) {
            Ok(o) => o,
            Err(e) => return rejected(e, None),
        };
        let (reports, book) = match self.command(|ex, bar| ex.submit(order, bar)) {
            Ok(done) => done,
            Err(outcome) => return outcome,
        };
        let digest = canonical_digest(&reports);
        match (reports.first(), book.lookup(&r.client_order_id)) {
            (Some(SimReport::Rejected { reason, .. }), _) => refusal(reason, digest),
            (Some(_), Some(status)) => {
                let native = status.status.clone();
                accepted(status, &native, digest)
            }
            _ => CommandOutcome::Unknown {
                reason: "acknowledgement lost".into(),
                response_digest: None,
            },
        }
    }

    async fn cancel(&self, r: &CancelRequest, _deadline: Duration) -> CommandOutcome {
        let id = r.client_order_id.as_str();
        let (reports, book) = match self.command(|ex, bar| ex.cancel(id, bar)) {
            Ok(done) => done,
            Err(outcome) => return outcome,
        };
        let digest = canonical_digest(&reports);
        if let Some(reason) = reports.iter().find_map(|r| match r {
            SimReport::CancelRejected { reason, .. } => Some(reason),
            _ => None,
        }) {
            return refusal(reason, digest);
        }
        match book.lookup(id) {
            Some(status) => accepted(status, "canceled", digest),
            None => refusal("unknown_order", digest),
        }
    }

    async fn replace(&self, r: &ReplaceRequest, _deadline: Duration) -> CommandOutcome {
        let id = r.client_order_id.as_str();
        let (reports, book) = match self.command(|ex, bar| ex.replace(id, r.new_qty, bar)) {
            Ok(done) => done,
            Err(outcome) => return outcome,
        };
        let digest = canonical_digest(&reports);
        match (reports.first(), book.lookup(id)) {
            (Some(SimReport::Replaced { .. }), Some(status)) => {
                accepted(status, "replaced", digest)
            }
            (Some(SimReport::Rejected { reason, .. }), _) => refusal(reason, digest),
            _ => refusal("unknown_order", digest),
        }
    }

    /// `from` is a `list_fills` cursor: executions after it are replayed first.
    async fn subscribe_events(
        &self,
        from: Option<String>,
    ) -> Result<BoxStream<'static, BrokerEvent>, BrokerError> {
        let cursor = from.as_deref().map(|c| parse_cursor(Some(c))).transpose()?;
        let (tx, rx) = mpsc::unbounded_channel();
        let mut inner = self.lock();
        if let Some(cursor) = cursor {
            for fill in self.page_from(&inner.exchange, cursor).fills {
                // The receiver is alive: it is still in this scope.
                let _ = tx.send(BrokerEvent::Fill(fill));
            }
        }
        inner.subscribers.push(tx);
        Ok(UnboundedReceiverStream::new(rx).boxed())
    }

    async fn reconcile(&self) -> Result<ReconcileSnapshot, BrokerError> {
        let account = self.read_account().await?;
        let positions = self.list_positions().await?;
        let open_orders = self.list_open_orders().await?;
        let history = self.page_from(&self.lock().exchange, 0);
        Ok(ReconcileSnapshot {
            account,
            positions,
            open_orders,
            fills: history.fills,
            fee_corrections: history.fee_corrections,
        })
    }
}

fn parse_cursor(cursor: Option<&str>) -> Result<usize, BrokerError> {
    cursor.map_or(Ok(0), |c| {
        c.parse().map_err(|_| BrokerError::Rejected {
            code: "invalid_cursor".into(),
            message: format!("not a fill cursor: {c:?}"),
        })
    })
}
