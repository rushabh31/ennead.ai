//! Owner: task C. A deterministic paper venue for one fixture session.
//!
//! Fill model (all fills are simulated):
//! - nothing fills on the bar an order is acknowledged;
//! - entry limit buys follow the fixture `fill_schedule`, never through their limit;
//! - market orders fill in full at the close of the next processed bar;
//! - other limit orders fill in full at the first later close that satisfies the limit;
//! - sell stops trigger when a later bar low <= trigger and fill at `min(trigger, open)`
//!   (buy stops mirror this).
//!
//! The only randomness source is the seeded `SplitMix64`; the current model draws nothing from it.
use crate::rng::SplitMix64;
use domain::fixture::{FillSchedule, SessionFixture};
use execution::Side;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SimOrderKind {
    Limit(Decimal),
    Market,
    Stop(Decimal),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SimOrderRole {
    Entry,
    Exit,
    Protective,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimOrder {
    pub client_order_id: String,
    pub instrument_id: String,
    pub side: Side,
    pub qty: i64,
    pub kind: SimOrderKind,
    pub role: SimOrderRole,
}

/// `drop_ack_once` and `fill_after_cancel` fire once. `reject_stop_after_partial` persists: after
/// any entry order has been partially filled, every protective stop submit or replace is rejected.
/// `conflicting_duplicate` changes the price of each repeated scheduled delivery (+0.05).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SimFaults {
    pub drop_ack_once: bool,
    pub reject_stop_after_partial: bool,
    pub fill_after_cancel: bool,
    pub conflicting_duplicate: bool,
    /// An additional fee, charged on the closing execution once the position is flat.
    pub late_fee_after_close: Option<Decimal>,
    /// `on_bar` processes that bar but delivers none of its reports.
    pub disconnect_at_bar: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SimReport {
    Ack {
        client_order_id: String,
        sim_order_id: String,
        bar: u32,
    },
    Fill {
        client_order_id: String,
        execution_id: String,
        side: Side,
        qty: i64,
        price: Decimal,
        fee: Decimal,
        bar: u32,
    },
    Canceled {
        client_order_id: String,
        bar: u32,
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
    /// `fee` is the additional amount charged for `execution_id`.
    FeeCorrection {
        execution_id: String,
        fee: Decimal,
        /// 1-based per execution. 0 in state saved before corrections were numbered.
        #[serde(default)]
        ordinal: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimOrderStatus {
    pub client_order_id: String,
    pub sim_order_id: String,
    /// "accepted" | "partially_filled" | "filled" | "canceled" | "rejected"
    pub status: String,
    pub qty: i64,
    pub filled_qty: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum State {
    Working,
    Filled,
    Canceled,
    Rejected,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Book {
    order: SimOrder,
    /// Empty for rejected orders.
    sim_order_id: String,
    ack_bar: u32,
    filled: i64,
    state: State,
    /// Entries of the fill schedule already applied to this order.
    scheduled: usize,
    reject_reason: Option<String>,
}

impl Book {
    fn ack(&self) -> SimReport {
        SimReport::Ack {
            client_order_id: self.order.client_order_id.clone(),
            sim_order_id: self.sim_order_id.clone(),
            bar: self.ack_bar,
        }
    }
    fn leaves(&self) -> i64 {
        self.order.qty - self.filled
    }
    fn follows_schedule(&self) -> bool {
        self.order.role == SimOrderRole::Entry && matches!(self.order.kind, SimOrderKind::Limit(_))
    }
    fn status(&self) -> SimOrderStatus {
        let status = match self.state {
            State::Working if self.filled > 0 => "partially_filled",
            State::Working => "accepted",
            State::Filled => "filled",
            State::Canceled => "canceled",
            State::Rejected => "rejected",
        };
        SimOrderStatus {
            client_order_id: self.order.client_order_id.clone(),
            sim_order_id: self.sim_order_id.clone(),
            status: status.into(),
            qty: self.order.qty,
            filled_qty: self.filled,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Bar {
    open: Decimal,
    high: Decimal,
    low: Decimal,
    close: Decimal,
}

/// Persisted venue state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimExchange {
    rng: SplitMix64,
    faults: SimFaults,
    session_id: String,
    instrument_id: String,
    bars: BTreeMap<u32, Bar>,
    schedule: FillSchedule,
    opening_cash: Decimal,
    /// In submission order.
    orders: Vec<Book>,
    next_order: u64,
    /// Unique executions and fee corrections, in venue order.
    log: Vec<SimReport>,
    execution_ids: BTreeSet<String>,
    exits_used: usize,
    stops_used: u64,
    last_bar: Option<u32>,
    ack_dropped: bool,
    cancel_raced: bool,
    late_fee_charged: bool,
    disconnect_fired: bool,
    disconnected: bool,
}

impl SimExchange {
    pub fn new(fx: &SessionFixture, seed: u64, faults: SimFaults) -> Self {
        let bars = fx
            .bars
            .rows
            .iter()
            .map(|r| {
                let bar = Bar {
                    open: r.1,
                    high: r.2,
                    low: r.3,
                    close: r.4,
                };
                (r.0, bar)
            })
            .collect();
        Self {
            rng: SplitMix64::new(seed),
            faults,
            session_id: fx.session_id.clone(),
            instrument_id: fx.bars.instrument_id.clone(),
            bars,
            schedule: fx.fill_schedule.clone(),
            opening_cash: fx.seed_workspace.paper_opening_cash,
            orders: Vec::new(),
            next_order: 0,
            log: Vec::new(),
            execution_ids: BTreeSet::new(),
            exits_used: 0,
            stops_used: 0,
            last_bar: None,
            ack_dropped: false,
            cancel_raced: false,
            late_fee_charged: false,
            disconnect_fired: false,
            disconnected: false,
        }
    }

    /// Persisted state wins over `seed` and `faults`. A state file that cannot be read back, or
    /// that belongs to another session, is an `InvalidData` error: never silently start a new book.
    pub fn load_or_new(
        path: &Path,
        fx: &SessionFixture,
        seed: u64,
        faults: SimFaults,
    ) -> std::io::Result<Self> {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::new(fx, seed, faults))
            }
            Err(e) => return Err(e),
        };
        let invalid = |m: String| std::io::Error::new(std::io::ErrorKind::InvalidData, m);
        let ex: Self = serde_json::from_slice(&bytes)
            .map_err(|e| invalid(format!("simulator state {}: {e}", path.display())))?;
        if ex.session_id != fx.session_id {
            return Err(invalid(format!(
                "simulator state belongs to session {}, not {}",
                ex.session_id, fx.session_id
            )));
        }
        Ok(ex)
    }

    /// Atomic: write a sibling temporary file, sync it, then rename.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        use std::io::Write;
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("tmp");
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(&serde_json::to_vec(self)?)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)
    }

    /// Returns the ack, or nothing when `drop_ack_once` fires (the order is still live).
    /// A known client order id changes nothing and returns the original outcome.
    pub fn submit(&mut self, o: SimOrder, bar: u32) -> Vec<SimReport> {
        if let Some(known) = self.book(&o.client_order_id) {
            return vec![match &known.reject_reason {
                Some(reason) => rejected(&o.client_order_id, reason),
                None => known.ack(),
            }];
        }
        let reason = self.rejection(&o);
        let sim_order_id = match reason {
            Some(_) => String::new(),
            None => {
                self.next_order += 1;
                format!("SIM-{}", self.next_order)
            }
        };
        let book = Book {
            sim_order_id,
            ack_bar: bar + self.schedule.ack_bar_offset,
            filled: 0,
            state: if reason.is_some() {
                State::Rejected
            } else {
                State::Working
            },
            scheduled: 0,
            reject_reason: reason.map(String::from),
            order: o,
        };
        let report = match reason {
            Some(r) => rejected(&book.order.client_order_id, r),
            None => book.ack(),
        };
        self.orders.push(book);
        if reason.is_none() && self.faults.drop_ack_once && !self.ack_dropped {
            self.ack_dropped = true;
            return Vec::new();
        }
        vec![report]
    }

    pub fn cancel(&mut self, client_order_id: &str, bar: u32) -> Vec<SimReport> {
        let refused = |reason: &str| SimReport::CancelRejected {
            client_order_id: client_order_id.into(),
            reason: reason.into(),
        };
        let Some(i) = self.index(client_order_id) else {
            return vec![refused("unknown_order")];
        };
        let mut out = Vec::new();
        if self.orders[i].state == State::Working
            && self.faults.fill_after_cancel
            && !self.cancel_raced
        {
            self.cancel_raced = true;
            self.race_fill(i, bar, &mut out);
        }
        out.push(match self.orders[i].state {
            State::Working | State::Canceled => {
                self.orders[i].state = State::Canceled;
                SimReport::Canceled {
                    client_order_id: client_order_id.into(),
                    bar,
                }
            }
            State::Filled => refused("too_late_filled"),
            State::Rejected => refused("not_working"),
        });
        self.charge_late_fee(&mut out);
        out
    }

    /// `new_qty` is the new total order quantity. A rejected replace leaves the order unchanged.
    pub fn replace(&mut self, client_order_id: &str, new_qty: i64, _bar: u32) -> Vec<SimReport> {
        let stop_blocked = self.stops_blocked();
        let Some(i) = self.index(client_order_id) else {
            return vec![rejected(client_order_id, "unknown_order")];
        };
        let book = &mut self.orders[i];
        let reason = if book.state != State::Working {
            Some("not_working")
        } else if new_qty <= book.filled {
            Some("quantity_not_above_filled")
        } else if stop_blocked && is_protective_stop(&book.order) {
            Some("stop_rejected")
        } else {
            None
        };
        if let Some(reason) = reason {
            return vec![rejected(client_order_id, reason)];
        }
        book.order.qty = new_qty;
        vec![SimReport::Replaced {
            client_order_id: client_order_id.into(),
            qty: new_qty,
        }]
    }

    /// Processes one bar. Bars at or before the last processed bar are ignored.
    pub fn on_bar(&mut self, bar: u32) -> Vec<SimReport> {
        if self.last_bar.is_some_and(|last| bar <= last) {
            return Vec::new();
        }
        self.last_bar = Some(bar);
        self.disconnected = false;
        let mut out = Vec::new();
        for i in 0..self.orders.len() {
            self.process(i, bar, &mut out);
        }
        self.charge_late_fee(&mut out);
        if self.faults.disconnect_at_bar == Some(bar) && !self.disconnect_fired {
            self.disconnect_fired = true;
            self.disconnected = true;
            out.clear();
        }
        out
    }

    pub fn lookup(&self, client_order_id: &str) -> Option<SimOrderStatus> {
        self.book(client_order_id).map(Book::status)
    }

    /// Unique executions and fee corrections from `cursor`, plus the next cursor.
    pub fn fills_since(&self, cursor: usize) -> (Vec<SimReport>, usize) {
        let from = cursor.min(self.log.len());
        (self.log[from..].to_vec(), self.log.len())
    }

    /// Replaces the fault flags and re-arms the one-shot ones (failure drills).
    pub fn set_faults(&mut self, faults: SimFaults) {
        self.faults = faults;
        self.ack_dropped = false;
        self.cancel_raced = false;
        self.late_fee_charged = false;
        self.disconnect_fired = false;
    }

    /// True after the bar at which `disconnect_at_bar` fired, until the next processed bar.
    pub fn is_disconnected(&self) -> bool {
        self.disconnected
    }

    pub fn last_bar(&self) -> Option<u32> {
        self.last_bar
    }

    /// Working orders in submission order.
    pub fn open_orders(&self) -> Vec<(SimOrder, SimOrderStatus)> {
        self.orders
            .iter()
            .filter(|b| b.state == State::Working)
            .map(|b| (b.order.clone(), b.status()))
            .collect()
    }

    pub fn order(&self, client_order_id: &str) -> Option<&SimOrder> {
        self.book(client_order_id).map(|b| &b.order)
    }

    pub fn client_order_id_for(&self, sim_order_id: &str) -> Option<&str> {
        self.orders
            .iter()
            .find(|b| !b.sim_order_id.is_empty() && b.sim_order_id == sim_order_id)
            .map(|b| b.order.client_order_id.as_str())
    }

    /// Net shares held in `instrument_id`.
    pub fn position(&self, instrument_id: &str) -> i64 {
        self.positions().get(instrument_id).copied().unwrap_or(0)
    }

    /// Non-zero net positions by instrument.
    pub fn positions(&self) -> BTreeMap<String, i64> {
        let mut held = BTreeMap::new();
        for r in &self.log {
            if let SimReport::Fill {
                client_order_id,
                side,
                qty,
                ..
            } = r
            {
                if let Some(o) = self.order(client_order_id) {
                    let signed = if *side == Side::Buy { *qty } else { -*qty };
                    *held.entry(o.instrument_id.clone()).or_insert(0) += signed;
                }
            }
        }
        held.retain(|_, q| *q != 0);
        held
    }

    /// Opening paper cash adjusted by every execution and fee.
    pub fn cash(&self) -> Decimal {
        self.log.iter().fold(self.opening_cash, |cash, r| match r {
            SimReport::Fill {
                side,
                qty,
                price,
                fee,
                ..
            } => {
                let gross = Decimal::from(*qty) * price;
                match side {
                    Side::Buy => cash - gross - fee,
                    Side::Sell => cash + gross - fee,
                }
            }
            SimReport::FeeCorrection { fee, .. } => cash - fee,
            _ => cash,
        })
    }

    /// Cash less the value reserved by working buy orders.
    pub fn buying_power(&self) -> Decimal {
        self.orders
            .iter()
            .filter(|b| b.state == State::Working && b.order.side == Side::Buy)
            .fold(self.cash(), |bp, b| {
                let price = self.reference_price(&b.order.kind);
                bp - Decimal::from(b.leaves()) * price
            })
    }

    /// The order's own price, or the latest known close for a market order.
    pub fn reference_price(&self, kind: &SimOrderKind) -> Decimal {
        match kind {
            SimOrderKind::Limit(p) | SimOrderKind::Stop(p) => *p,
            SimOrderKind::Market => self
                .bars
                .range(..=self.last_bar.unwrap_or(0))
                .next_back()
                .map_or(Decimal::ZERO, |(_, b)| b.close),
        }
    }

    pub fn fee_per_execution(&self) -> Decimal {
        self.schedule.fee_per_execution
    }

    fn index(&self, client_order_id: &str) -> Option<usize> {
        self.orders
            .iter()
            .position(|b| b.order.client_order_id == client_order_id)
    }

    fn book(&self, client_order_id: &str) -> Option<&Book> {
        self.index(client_order_id).map(|i| &self.orders[i])
    }

    fn stops_blocked(&self) -> bool {
        self.faults.reject_stop_after_partial
            && self.orders.iter().any(|b| {
                b.order.role == SimOrderRole::Entry && b.filled > 0 && b.state != State::Rejected
            })
    }

    fn rejection(&self, o: &SimOrder) -> Option<&'static str> {
        let bad_price =
            matches!(o.kind, SimOrderKind::Limit(p) | SimOrderKind::Stop(p) if p <= Decimal::ZERO);
        if o.qty <= 0 {
            Some("invalid_quantity")
        } else if bad_price {
            Some("invalid_price")
        } else if o.instrument_id != self.instrument_id {
            Some("no_market_data")
        } else if is_protective_stop(o) && self.stops_blocked() {
            Some("stop_rejected")
        } else {
            None
        }
    }

    fn process(&mut self, i: usize, bar: u32, out: &mut Vec<SimReport>) {
        let book = &self.orders[i];
        if book.state != State::Working || bar <= book.ack_bar {
            return;
        }
        if book.follows_schedule() {
            let ack_bar = book.ack_bar;
            while self.orders[i].state == State::Working {
                let due = self
                    .schedule
                    .entry
                    .get(self.orders[i].scheduled)
                    .is_some_and(|s| ack_bar + s.bar_offset <= bar);
                if !due || !self.scheduled_fill(i, bar, out) {
                    break;
                }
            }
            return;
        }
        let Some(b) = self.bars.get(&bar).copied() else {
            return;
        };
        let buy = book.order.side == Side::Buy;
        let price = match book.order.kind {
            SimOrderKind::Market => Some(b.close),
            SimOrderKind::Limit(limit) => {
                let crossed = if buy {
                    b.close <= limit
                } else {
                    b.close >= limit
                };
                crossed.then_some(b.close)
            }
            SimOrderKind::Stop(trigger) if buy => (b.high >= trigger).then(|| trigger.max(b.open)),
            SimOrderKind::Stop(trigger) => (b.low <= trigger).then(|| trigger.min(b.open)),
        };
        if let Some(price) = price {
            let id = self.next_execution_id(i);
            let qty = self.orders[i].leaves();
            let report = self.execute(i, id, qty, price, bar);
            out.push(report);
        }
    }

    /// Applies the next scheduled fill to an entry. False when the limit forbids it.
    fn scheduled_fill(&mut self, i: usize, bar: u32, out: &mut Vec<SimReport>) -> bool {
        let book = &self.orders[i];
        let Some(slot) = self.schedule.entry.get(book.scheduled).cloned() else {
            return false;
        };
        if let SimOrderKind::Limit(limit) = book.order.kind {
            let through = match book.order.side {
                Side::Buy => slot.price > limit,
                Side::Sell => slot.price < limit,
            };
            if through {
                return false;
            }
        }
        let qty = slot.quantity.min(book.leaves());
        self.orders[i].scheduled += 1;
        let id = self.unique(slot.execution_id);
        let report = self.execute(i, id, qty, slot.price, bar);
        out.push(report.clone());
        for _ in 1..slot.deliveries {
            let mut again = report.clone();
            if self.faults.conflicting_duplicate {
                if let SimReport::Fill { price, .. } = &mut again {
                    *price += Decimal::new(5, 2);
                }
            }
            out.push(again);
        }
        true
    }

    /// The fill that beats a cancel request to the book.
    fn race_fill(&mut self, i: usize, bar: u32, out: &mut Vec<SimReport>) {
        if self.orders[i].follows_schedule() {
            self.scheduled_fill(i, bar, out);
        } else if self.orders[i].order.kind == SimOrderKind::Market {
            let price = self.reference_price(&SimOrderKind::Market);
            let id = self.next_execution_id(i);
            let qty = self.orders[i].leaves();
            let report = self.execute(i, id, qty, price, bar);
            out.push(report);
        }
    }

    /// `S<n>` for stops; entries take schedule ids, everything else the exit ids.
    fn next_execution_id(&mut self, i: usize) -> String {
        let order = &self.orders[i].order;
        if matches!(order.kind, SimOrderKind::Stop(_)) {
            self.stops_used += 1;
            return self.unique(format!("S{}", self.stops_used));
        }
        let entry = order.role == SimOrderRole::Entry;
        if entry {
            let scheduled = self
                .schedule
                .entry
                .iter()
                .find(|s| !self.execution_ids.contains(&s.execution_id));
            let id = scheduled.map_or_else(|| "E".to_string(), |s| s.execution_id.clone());
            return self.unique(id);
        }
        let n = self.exits_used;
        self.exits_used += 1;
        let id = self
            .schedule
            .exit_execution_ids
            .get(n)
            .cloned()
            .unwrap_or_else(|| format!("X{}", n + 1));
        self.unique(id)
    }

    fn unique(&self, id: String) -> String {
        if !self.execution_ids.contains(&id) {
            return id;
        }
        let mut n = 2;
        loop {
            let candidate = format!("{id}-{n}");
            if !self.execution_ids.contains(&candidate) {
                return candidate;
            }
            n += 1;
        }
    }

    fn execute(
        &mut self,
        i: usize,
        execution_id: String,
        qty: i64,
        price: Decimal,
        bar: u32,
    ) -> SimReport {
        let fee = self.schedule.fee_per_execution;
        let book = &mut self.orders[i];
        book.filled += qty;
        if book.leaves() == 0 {
            book.state = State::Filled;
        }
        let report = SimReport::Fill {
            client_order_id: book.order.client_order_id.clone(),
            execution_id: execution_id.clone(),
            side: book.order.side,
            qty,
            price,
            fee,
            bar,
        };
        self.execution_ids.insert(execution_id);
        self.log.push(report.clone());
        report
    }

    fn charge_late_fee(&mut self, out: &mut Vec<SimReport>) {
        let Some(fee) = self.faults.late_fee_after_close else {
            return;
        };
        if self.late_fee_charged || !self.positions().is_empty() {
            return;
        }
        let closing = self.log.iter().rev().find_map(|r| match r {
            SimReport::Fill {
                execution_id,
                side: Side::Sell,
                ..
            } => Some(execution_id.clone()),
            _ => None,
        });
        if let Some(execution_id) = closing {
            self.late_fee_charged = true;
            let earlier = self.log.iter().filter(|r| {
                matches!(r, SimReport::FeeCorrection { execution_id: id, .. } if *id == execution_id)
            });
            let ordinal = earlier.fold(1, |n, _| n + 1);
            let report = SimReport::FeeCorrection {
                execution_id,
                fee,
                ordinal,
            };
            self.log.push(report.clone());
            out.push(report);
        }
    }
}

fn is_protective_stop(o: &SimOrder) -> bool {
    o.role == SimOrderRole::Protective && matches!(o.kind, SimOrderKind::Stop(_))
}

fn rejected(client_order_id: &str, reason: &str) -> SimReport {
    SimReport::Rejected {
        client_order_id: client_order_id.into(),
        reason: reason.into(),
    }
}
