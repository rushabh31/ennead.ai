//! Owner: task A.
use chrono::{DateTime, Utc};
use domain::fixture::SessionFixture;
use domain::time::bar_time;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bar {
    pub bar: u32,
    pub start: DateTime<Utc>,
    pub open: Decimal,
    pub high: Decimal,
    pub low: Decimal,
    pub close: Decimal,
    pub volume: i64,
}

pub fn bars(fx: &SessionFixture) -> Vec<Bar> {
    fx.bars
        .rows
        .iter()
        .map(|r| Bar {
            bar: r.0,
            start: bar_time(fx.session_start, r.0),
            open: r.1,
            high: r.2,
            low: r.3,
            close: r.4,
            volume: r.5,
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Quote {
    pub instrument_id: String,
    pub bid: Decimal,
    pub ask: Decimal,
    pub bid_size: i64,
    pub ask_size: i64,
    pub observed_at: DateTime<Utc>,
    pub age_ms: i64,
}

/// Half-even, 2 dp.
pub fn spread_bp(bid: Decimal, ask: Decimal) -> Decimal {
    let mid = (ask + bid) / Decimal::TWO;
    // A market without a positive mid has no usable spread: report one that fails every ceiling.
    if mid <= Decimal::ZERO {
        return Decimal::MAX;
    }
    ((ask - bid) / mid * Decimal::from(10_000))
        .round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven)
}

pub fn quote_at_decision(fx: &SessionFixture, instrument_id: &str) -> Option<Quote> {
    let q = &fx.quotes_at_decision;
    q.rows
        .iter()
        .find(|r| r.instrument_id == instrument_id)
        .map(|r| Quote {
            instrument_id: r.instrument_id.clone(),
            bid: r.bid,
            ask: r.ask,
            bid_size: r.bid_size,
            ask_size: r.ask_size,
            observed_at: q.observed_at,
            age_ms: q.quote_age_ms,
        })
}
