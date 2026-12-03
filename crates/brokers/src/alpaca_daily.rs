//! Finding-edge 5.3 (slice SW1): Alpaca daily bars for the daily-bar calibration. GET only, with the
//! data key the ingest already holds; IEX only (owner decision Q4).
//!
//! Path: `GET {data}/v2/stocks/bars?symbols&timeframe=1Day&start&end&limit&adjustment=all&feed=iex`,
//! paged with `next_page_token`, the same endpoint and shape as the one-minute backfill
//! ([`AlpacaDataClient::bars`], unchanged). `adjustment=all` asks for split and dividend adjusted
//! prices. This request, the adjustment and the plan's daily history depth have never been
//! exercised against the real Alpaca service; tests use a local mock only.
use crate::alpaca_data::{decimal, request_symbols, rfc3339_seconds, AlpacaDataClient};
use crate::BrokerError;
use chrono::{DateTime, NaiveDate, NaiveTime, Utc};
use market::source::MarketBar;
use rust_decimal::Decimal;
use serde::Deserialize;
use std::collections::BTreeMap;

const MAX_PAGES: usize = 100;
/// The only feed this reads (Q4: no SIP).
pub const FEED: &str = "iex";

#[derive(Deserialize)]
struct RawDay {
    t: DateTime<Utc>,
    #[serde(deserialize_with = "decimal")]
    o: Decimal,
    #[serde(deserialize_with = "decimal")]
    h: Decimal,
    #[serde(deserialize_with = "decimal")]
    l: Decimal,
    #[serde(deserialize_with = "decimal")]
    c: Decimal,
    #[serde(deserialize_with = "decimal")]
    v: Decimal,
}

#[derive(Deserialize)]
struct Page {
    #[serde(default)]
    bars: Option<BTreeMap<String, Vec<RawDay>>>,
    #[serde(default)]
    next_page_token: Option<String>,
}

/// Adjusted daily bars of `symbols` for the sessions in `[from, to]`, every page. `start` of each
/// bar is the venue's stamp (New York midnight in UTC), so `start.date_naive()` is the session
/// date. Symbols the venue returns that were not asked for are dropped; `feed` is always `iex`.
pub async fn daily_bars(
    client: &AlpacaDataClient,
    symbols: &[String],
    from: NaiveDate,
    to: NaiveDate,
) -> Result<Vec<MarketBar>, BrokerError> {
    let wanted = request_symbols(symbols)?;
    if wanted.is_empty() || from > to {
        return Ok(Vec::new());
    }
    let at = |d: NaiveDate| d.and_time(NaiveTime::MIN).and_utc();
    let end = at(to.succ_opt().unwrap_or(to));
    let mut out = Vec::new();
    let mut token: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let mut query = vec![
            ("symbols", wanted.join(",")),
            ("timeframe", "1Day".to_string()),
            ("start", rfc3339_seconds(at(from))),
            ("end", rfc3339_seconds(end)),
            ("limit", client.http.cfg.page_limit.to_string()),
            ("adjustment", "all".to_string()),
            ("feed", FEED.to_string()),
        ];
        if let Some(t) = &token {
            query.push(("page_token", t.clone()));
        }
        let page: Page = client
            .http
            .get(&client.http.data, "/v2/stocks/bars", &query)
            .await?;
        let received_at = client.http.clock.now();
        for (symbol, days) in page.bars.unwrap_or_default() {
            if !wanted.contains(&symbol) {
                continue;
            }
            out.extend(days.into_iter().map(|b| MarketBar {
                symbol: symbol.clone(),
                start: b.t,
                open: b.o,
                high: b.h,
                low: b.l,
                close: b.c,
                volume: b.v,
                trade_count: None,
                vwap: None,
                received_at,
                feed: FEED.to_string(),
            }));
        }
        match page.next_page_token.filter(|t| !t.is_empty()) {
            Some(t) => token = Some(t),
            None => return Ok(out),
        }
    }
    Err(BrokerError::SchemaDrift(format!(
        "daily bars did not end within {MAX_PAGES} pages"
    )))
}
