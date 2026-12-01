//! Owner: task G.
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tariff {
    pub price_table_version: String,
    pub uncached_input_per_million: Decimal,
    pub cached_input_per_million: Decimal,
    pub cache_write_per_million: Decimal,
    pub output_per_million: Decimal,
    pub reasoning_per_million: Option<Decimal>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningBilling {
    Subset,
    Separate,
    None,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NormalizedUsage {
    pub uncached_input: i64,
    pub cached_input: i64,
    pub cache_write: i64,
    pub output: i64,
    pub reasoning: i64,
    pub reasoning_billing: ReasoningBilling,
}

/// numeric.json#usage_cost. Buckets are mutually exclusive; reasoning is billed again only when
/// the provider reports it separately (at the output rate unless the tariff prices it).
pub fn usage_cost(u: &NormalizedUsage, t: &Tariff) -> Decimal {
    let line = |tokens: i64, rate: Decimal| Decimal::from(tokens) * rate / Decimal::from(1_000_000);
    let reasoning = match u.reasoning_billing {
        ReasoningBilling::Separate => line(
            u.reasoning,
            t.reasoning_per_million.unwrap_or(t.output_per_million),
        ),
        ReasoningBilling::Subset | ReasoningBilling::None => Decimal::ZERO,
    };
    line(u.uncached_input, t.uncached_input_per_million)
        + line(u.cached_input, t.cached_input_per_million)
        + line(u.cache_write, t.cache_write_per_million)
        + line(u.output, t.output_per_million)
        + reasoning
}
