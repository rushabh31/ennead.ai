//! Owner: task A. Stage 1 screen.
use domain::enums::RejectionCode;
use domain::fixture::SessionFixture;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScreenPolicy {
    pub max_spread_bp: Decimal,
    pub allowed_symbols: Vec<String>,
    pub top_k: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScreenRow {
    pub instrument_id: String,
    pub symbol: String,
    pub name: String,
    pub spread_bp: Decimal,
    pub conservative_edge_upper: Decimal,
    pub dollar_volume: Decimal,
    pub eligible: bool,
    pub exclusion: Option<RejectionCode>,
}

/// Ordered edge desc, dollar_volume desc, instrument id asc. A survivor beyond `top_k` is marked
/// `Capacity`.
pub fn screen(fx: &SessionFixture, p: &ScreenPolicy) -> Vec<ScreenRow> {
    let mut rows: Vec<ScreenRow> = fx
        .screen
        .rows
        .iter()
        .filter_map(|r| {
            let instrument = fx
                .instruments
                .iter()
                .find(|i| i.instrument_id == r.instrument_id)?;
            let quote = market::quote_at_decision(fx, &r.instrument_id);
            let spread = quote
                .as_ref()
                .map(|q| market::spread_bp(q.bid, q.ask))
                .unwrap_or_default();
            let exclusion = if !p.allowed_symbols.contains(&instrument.symbol) {
                Some(RejectionCode::NotInUniverse)
            } else if quote.is_none() {
                Some(RejectionCode::NoExecutableQuote)
            } else if !r.warmup_ok {
                Some(RejectionCode::Warmup)
            } else if spread > p.max_spread_bp {
                Some(RejectionCode::SpreadLimit)
            } else {
                None
            };
            Some(ScreenRow {
                instrument_id: r.instrument_id.clone(),
                symbol: instrument.symbol.clone(),
                name: instrument.name.clone(),
                spread_bp: spread,
                conservative_edge_upper: r.conservative_edge_upper,
                dollar_volume: r.dollar_volume,
                eligible: exclusion.is_none(),
                exclusion,
            })
        })
        .collect();
    rows.sort_by(|a, b| {
        b.conservative_edge_upper
            .cmp(&a.conservative_edge_upper)
            .then_with(|| b.dollar_volume.cmp(&a.dollar_volume))
            .then_with(|| a.instrument_id.cmp(&b.instrument_id))
    });
    // Survivors beyond the shortlist size are not evaluated further.
    for row in rows.iter_mut().filter(|r| r.eligible).skip(p.top_k) {
        row.eligible = false;
        row.exclusion = Some(RejectionCode::Capacity);
    }
    rows
}
