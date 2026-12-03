//! Real desk 5.2: Alpaca most-actives screener, asset list and snapshots for the daily discovery
//! scan. GET only, with the data key the ingest already holds, through the host policy.
//! Frozen by P0 (types and trait); bodies are package B's.
//!
//! Paths, params and shapes follow Alpaca's published OpenAPI (docs.alpaca.markets, read
//! 2026-12-02): `GET {data}/v1beta1/screener/stocks/most-actives?by=volume&top=N` (top 1-100,
//! SIP based, no feed param), `GET {data}/v2/stocks/snapshots?symbols=..&feed=..` (a map keyed by
//! symbol), `GET {trading}/v2/assets?status=active&asset_class=us_equity` (an array).
//! These endpoints have never been exercised against the real Alpaca service.
use crate::alpaca_data::{decimal, opt_decimal, AlpacaDataClient, DataHttp};
use crate::BrokerError;
use async_trait::async_trait;
use market::universe::is_venue_symbol;
use rust_decimal::Decimal;
use serde::{Deserialize, Deserializer};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenerRow {
    pub symbol: String,
    pub volume: Decimal,
    pub trade_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetRow {
    pub symbol: String,
    pub name: String,
    pub tradable: bool,
    pub active: bool,
    pub exchange: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotRow {
    pub symbol: String,
    pub last_price: Option<Decimal>,
    pub prev_close: Option<Decimal>,
    pub prev_volume: Option<Decimal>,
    pub bid: Option<Decimal>,
    pub ask: Option<Decimal>,
}

/// The discovery scan's venue sources. The worker depends on this trait; tests use recorded JSON.
#[async_trait]
pub trait CandidateSource: Send + Sync {
    async fn most_actives(&self, top: u32) -> Result<Vec<ScreenerRow>, BrokerError>;
    async fn assets(&self) -> Result<Vec<AssetRow>, BrokerError>;
    async fn snapshots(&self, symbols: &[String]) -> Result<Vec<SnapshotRow>, BrokerError>;
}

/// Design 5.1 policy cap on the screener's `top` (Alpaca documents 1-100).
pub const SCREENER_TOP_CAP: u32 = 50;
/// Symbols per snapshots request, as for the other multi-symbol reads.
const SNAPSHOT_BATCH: usize = 100;

fn u64_text<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    String::deserialize(d)?
        .parse::<u64>()
        .map_err(serde::de::Error::custom)
}

#[derive(Deserialize)]
struct MostActives {
    #[serde(default)]
    most_actives: Vec<RawActive>,
}

#[derive(Deserialize)]
struct RawActive {
    symbol: String,
    #[serde(deserialize_with = "decimal")]
    volume: Decimal,
    #[serde(deserialize_with = "u64_text")]
    trade_count: u64,
}

#[derive(Deserialize)]
struct RawAsset {
    symbol: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    tradable: bool,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    exchange: Option<String>,
}

#[derive(Deserialize, Default)]
struct RawSnapshot {
    #[serde(rename = "latestTrade", default)]
    latest_trade: Option<RawPrice>,
    #[serde(rename = "latestQuote", default)]
    latest_quote: Option<RawQuote>,
    #[serde(rename = "dailyBar", default)]
    daily_bar: Option<RawBar>,
    #[serde(rename = "prevDailyBar", default)]
    prev_daily_bar: Option<RawBar>,
}

#[derive(Deserialize)]
struct RawPrice {
    #[serde(default, deserialize_with = "opt_decimal")]
    p: Option<Decimal>,
}

#[derive(Deserialize)]
struct RawQuote {
    #[serde(default, deserialize_with = "opt_decimal")]
    bp: Option<Decimal>,
    #[serde(default, deserialize_with = "opt_decimal")]
    ap: Option<Decimal>,
}

#[derive(Deserialize)]
struct RawBar {
    #[serde(default, deserialize_with = "opt_decimal")]
    c: Option<Decimal>,
    #[serde(default, deserialize_with = "opt_decimal")]
    v: Option<Decimal>,
}

pub(crate) async fn most_actives(
    http: &DataHttp,
    top: u32,
) -> Result<Vec<ScreenerRow>, BrokerError> {
    let top = top.clamp(1, SCREENER_TOP_CAP);
    let page: MostActives = http
        .get(
            &http.data,
            "/v1beta1/screener/stocks/most-actives",
            &[("by", "volume".to_string()), ("top", top.to_string())],
        )
        .await?;
    Ok(page
        .most_actives
        .into_iter()
        .filter(|r| is_venue_symbol(&r.symbol))
        .take(top as usize)
        .map(|r| ScreenerRow {
            symbol: r.symbol,
            volume: r.volume,
            trade_count: r.trade_count,
        })
        .collect())
}

pub(crate) async fn assets(http: &DataHttp) -> Result<Vec<AssetRow>, BrokerError> {
    let rows: Vec<RawAsset> = http
        .get(
            &http.trading,
            "/v2/assets",
            &[
                ("status", "active".to_string()),
                ("asset_class", "us_equity".to_string()),
            ],
        )
        .await?;
    Ok(rows
        .into_iter()
        .filter(|a| is_venue_symbol(&a.symbol))
        .map(|a| AssetRow {
            active: a.status.as_deref() == Some("active"),
            symbol: a.symbol,
            name: a.name.unwrap_or_default(),
            tradable: a.tradable,
            exchange: a.exchange.unwrap_or_default(),
        })
        .collect())
}

/// A two-sided, uncrossed quote, else neither side (Alpaca sends 0 for a missing side).
fn sides(q: Option<RawQuote>) -> (Option<Decimal>, Option<Decimal>) {
    match q {
        Some(RawQuote {
            bp: Some(b),
            ap: Some(a),
        }) if b > Decimal::ZERO && a > Decimal::ZERO && b <= a => (Some(b), Some(a)),
        _ => (None, None),
    }
}

/// One row per distinct symbol asked, sorted; fields the venue omits (or a symbol that is not a
/// venue symbol, which is never sent) are `None`.
pub(crate) async fn snapshots(
    http: &DataHttp,
    symbols: &[String],
) -> Result<Vec<SnapshotRow>, BrokerError> {
    let asked: BTreeSet<&String> = symbols.iter().collect();
    let wanted: Vec<&String> = asked
        .iter()
        .copied()
        .filter(|s| is_venue_symbol(s))
        .collect();
    let mut got: BTreeMap<String, RawSnapshot> = BTreeMap::new();
    for chunk in wanted.chunks(SNAPSHOT_BATCH) {
        let joined = chunk
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let page: BTreeMap<String, Option<RawSnapshot>> = http
            .get(
                &http.data,
                "/v2/stocks/snapshots",
                &[
                    ("symbols", joined),
                    ("feed", http.cfg.feed.as_str().to_string()),
                ],
            )
            .await?;
        got.extend(page.into_iter().filter_map(|(s, v)| Some((s, v?))));
    }
    Ok(asked
        .into_iter()
        .map(|symbol| {
            let s = got.remove(symbol).unwrap_or_default();
            let (bid, ask) = sides(s.latest_quote);
            let last_price = s
                .latest_trade
                .and_then(|t| t.p)
                .or_else(|| s.daily_bar.and_then(|b| b.c));
            let (prev_close, prev_volume) = s.prev_daily_bar.map_or((None, None), |b| (b.c, b.v));
            SnapshotRow {
                symbol: symbol.clone(),
                last_price,
                prev_close,
                prev_volume,
                bid,
                ask,
            }
        })
        .collect())
}

#[async_trait]
impl CandidateSource for AlpacaDataClient {
    async fn most_actives(&self, top: u32) -> Result<Vec<ScreenerRow>, BrokerError> {
        most_actives(&self.http, top).await
    }

    async fn assets(&self) -> Result<Vec<AssetRow>, BrokerError> {
        assets(&self.http).await
    }

    async fn snapshots(&self, symbols: &[String]) -> Result<Vec<SnapshotRow>, BrokerError> {
        snapshots(&self.http, symbols).await
    }
}
