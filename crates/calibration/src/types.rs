//! Shared types of the calibration crate (design 11.2, frozen by P0). Decimal fields serialise as strings.
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// One home for the news stamp (`features` cannot depend on this crate): re-exported here for the engine.
pub use features::context::{usable_at, NewsStamp};

/// `calib@2` (finding-edge design 3.2, 5.1): measured spread fields in `CostModel` and a 60 + 120 session window.
pub const METHOD_VERSION: &str = "calib@2";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MethodParams {
    pub reserved_capital: Decimal,    // 2000.00
    pub lambda: Decimal,              // 0.10
    pub alpha: Decimal,               // 0.10
    pub selection_sessions: u32,      // 60
    pub evaluation_sessions: u32,     // 120
    pub min_selection_trades: u32,    // 10
    pub min_trades: u32,              // 40
    pub min_trade_sessions: u32,      // 20
    pub min_span_sessions: u32,       // 40
    pub recent_sessions: u32,         // 20
    pub min_recent_trades: u32,       // 5
    pub max_gap_to_end_sessions: u32, // 3
    pub min_coverage_pct: Decimal,    // 80
    pub bootstrap_resamples: u32,     // 4000
    pub stress_floor: Decimal,        // 2
    pub valid_days: u32,              // 7
    /// calib@2: seconds from a story's `published_at` until it is usable (`features::context::usable_at`).
    pub news_usable_delay_secs: u32, // 120
}

impl Default for MethodParams {
    fn default() -> Self {
        MethodParams {
            reserved_capital: Decimal::new(200_000, 2),
            lambda: Decimal::new(10, 2),
            alpha: Decimal::new(10, 2),
            selection_sessions: 60,
            evaluation_sessions: 120,
            min_selection_trades: 10,
            min_trades: 40,
            min_trade_sessions: 20,
            min_span_sessions: 40,
            recent_sessions: 20,
            min_recent_trades: 5,
            max_gap_to_end_sessions: 3,
            min_coverage_pct: Decimal::from(80),
            bootstrap_resamples: 4000,
            stress_floor: Decimal::from(2),
            valid_days: 7,
            news_usable_delay_secs: features::context::NEWS_USABLE_DELAY_SECS,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CostModel {
    pub half_spread_bp: Decimal,
    pub slippage_bp: Decimal,
    pub stop_slippage_bp: Decimal,
    pub fee_per_execution: Decimal,
    /// `calib@2`: "history_sip" | "history_iex" | "stored_iex" | "default" (`calib@1` rows: "floor" | "stored_quotes").
    pub half_spread_source: String,
    /// Spread samples and distinct sessions behind `half_spread_bp`; a "default" model stores 0 and 0.
    pub half_spread_samples: u32,
    pub half_spread_sessions: u32,
    /// The percentile taken over the samples (75); 0 for a "default" model.
    pub half_spread_percentile: Decimal,
}

/// One regular session. `bars[i].bar` = whole minutes since `open_at`, ascending, gaps allowed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionBars {
    pub date: NaiveDate,
    pub open_at: DateTime<Utc>,
    pub close_at: DateTime<Utc>,
    pub bars: Vec<market::Bar>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExitLeg {
    pub rule: String,
    pub bar: u32,
    pub quantity: i64,
    pub price: Decimal,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Trade {
    pub session: NaiveDate,
    pub signal_bar: u32,
    pub entry_bar: u32,
    pub exit_bar: u32,
    pub quantity: i64,
    pub entry_price: Decimal,
    pub gross_usd: Decimal,
    pub executions: u32,
    pub net_per_reserved: Decimal,
    pub exits: Vec<ExitLeg>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Backtest {
    pub trades: Vec<Trade>, // entry-time order
    pub signals: u32,
    pub unfilled: u32,
    pub unresolved: u32,
    pub late: u32, // dropped by the entry cut-off (4.1)
    pub median_coverage_pct: Decimal,
    pub p10_bar_volume: i64,
    pub median_close: Decimal,
}

/// Borrowed inputs of one pair; never serialised.
#[derive(Debug, Clone)]
pub struct PairData<'a> {
    pub symbol: &'a str,
    pub manifest: &'a strategy::StrategyManifest,
    pub sessions: &'a [SessionBars],
    pub cost: CostModel,
    pub feed: &'a str,
    pub universe_size: u32,
    /// News usable by the engine, ascending `usable_at` (finding-edge 4.1); empty when none was loaded.
    pub news: &'a [NewsStamp],
    /// The close of each session's prior session, by session date, from stored bars only.
    pub prev_closes: &'a BTreeMap<NaiveDate, Decimal>,
}

/// Everything that is digested and stored (6.2). Money rounded as in 4.6.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalibrationBody {
    pub symbol: String,
    pub strategy_version_id: String,
    pub manifest_digest: String,
    pub method_version: String,
    pub params: MethodParams,
    pub cost_model: CostModel,
    pub seed: u64,
    pub feed: String,
    pub universe_size: u32,
    pub data_from: NaiveDate,
    pub data_to: NaiveDate,
    pub selection_from: NaiveDate,
    pub selection_to: NaiveDate,
    pub evaluation_from: NaiveDate,
    pub evaluation_to: NaiveDate,
    pub data_digest: String,
    pub family_size: u32,
    pub signals: u32,
    pub unfilled: u32,
    pub selection_trades: u32,
    pub sample_size: u32,
    pub trade_sessions: u32,
    pub ev_net: Option<Decimal>,
    pub lower_bound: Option<Decimal>,
    pub es95: Option<Decimal>,
    pub stdev: Option<Decimal>,
    pub stress_ratio: Option<Decimal>,
    pub model_support: bool,
    pub support_reasons: Vec<String>,
    pub capacity_ok: bool,
    pub lambda: Decimal,
    pub reserved_capital: Decimal,
    pub valid_until: DateTime<Utc>,
}

impl CalibrationBody {
    /// `sha256:<hex>` of the canonical JSON of the whole body (6.2).
    pub fn digest(&self) -> String {
        domain::digest::canonical_digest(self)
    }

    /// `cal-` plus the first 8 hex characters of the digest.
    pub fn label(&self) -> String {
        let d = self.digest();
        let hex = d.strip_prefix("sha256:").unwrap_or(&d);
        format!("cal-{}", &hex[..8])
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CalibrationError {
    #[error("no relative exit in {0}")]
    NoRelativeExit(String),
    #[error("sessions are not in ascending date order")]
    Unordered,
    #[error("arithmetic overflow")]
    Overflow,
}
