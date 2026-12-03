//! Finding-edge 3.1: Alpaca historical quotes, sampled into spread samples. GET only, with the data
//! key the ingest already holds, through the host policy.
//!
//! Path: `GET {data}/v2/stocks/{symbol}/quotes?start&end&limit&feed`. Checked 2026-12-03 against
//! Alpaca's published docs (via context7): the stock historical endpoints sit under
//! `/v2/stocks/{symbol}/...`, take `feed` (`iex`/`sip`), page with `next_page_token`, and a quote
//! carries `t`, `bp`, `ap`, `c`. The quote condition codes treated as halted below are our reading,
//! not confirmed by the docs. This endpoint, its limits and the plan's history depth have never been
//! exercised against the real Alpaca service.
use crate::alpaca_data::{opt_decimal, rfc3339_seconds, AlpacaDataClient};
use crate::BrokerError;
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use market::universe::is_venue_symbol;
use rust_decimal::Decimal;
use serde::Deserialize;

/// One sample at `at`: the median half spread (bp) of the valid quotes in `[at, at + 60 s)`
/// (bid > 0, ask > bid, not halted; at most 100). `None` = no valid quote, so no sample.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuoteSample {
    pub symbol: String,
    pub at: DateTime<Utc>,
    pub half_spread_bp: Option<Decimal>,
    pub quotes: u32,
}

#[async_trait]
pub trait QuoteHistory: Send + Sync {
    /// Ok(None) = the plan does not serve this feed (403); callers fall back.
    async fn sample(
        &self,
        symbol: &str,
        at: DateTime<Utc>,
        feed: &str,
    ) -> Result<Option<QuoteSample>, BrokerError>;
}

/// Quotes read per sample (design 3.1); one page, never paged further.
const MAX_QUOTES: usize = 100;
const WINDOW_SECS: i64 = 60;
/// Condition codes read as a halt or a non-firm quote (CQS/UTP news and halt flags).
/// shortcut: our reading of the SIP condition tables, unconfirmed by Alpaca's docs; revisit when
/// real quotes have been inspected.
const HALTED: &[&str] = &["D", "H", "I", "J", "K", "M", "P", "V"];

#[derive(Deserialize)]
struct Page {
    #[serde(default)]
    quotes: Option<Vec<RawQuote>>,
}

#[derive(Deserialize)]
struct RawQuote {
    t: DateTime<Utc>,
    #[serde(default, deserialize_with = "opt_decimal")]
    bp: Option<Decimal>,
    #[serde(default, deserialize_with = "opt_decimal")]
    ap: Option<Decimal>,
    #[serde(default)]
    c: Option<Vec<String>>,
}

/// `(ask - bid) / (ask + bid) x 10000` of a valid quote, else `None`.
fn half_spread_bp(q: &RawQuote) -> Option<Decimal> {
    let (bid, ask) = (q.bp?, q.ap?);
    let halted = q.c.iter().flatten().any(|c| HALTED.contains(&c.as_str()));
    (bid > Decimal::ZERO && ask > bid && !halted)
        .then(|| (ask - bid) * Decimal::from(10_000) / (ask + bid))
}

fn median(mut xs: Vec<Decimal>) -> Option<Decimal> {
    xs.sort();
    let n = xs.len();
    match n {
        0 => None,
        _ if n % 2 == 1 => Some(xs[n / 2]),
        _ => Some((xs[n / 2 - 1] + xs[n / 2]) / Decimal::TWO),
    }
}

#[async_trait]
impl QuoteHistory for AlpacaDataClient {
    async fn sample(
        &self,
        symbol: &str,
        at: DateTime<Utc>,
        feed: &str,
    ) -> Result<Option<QuoteSample>, BrokerError> {
        if !matches!(feed, "iex" | "sip") {
            return Err(BrokerError::Scope(format!("unknown quote feed {feed:?}")));
        }
        if !is_venue_symbol(symbol) {
            return Err(BrokerError::Scope("not a venue symbol".into()));
        }
        let end = at + Duration::seconds(WINDOW_SECS);
        let page: Result<Page, _> = self
            .http
            .get(
                &self.http.data,
                &format!("/v2/stocks/{symbol}/quotes"),
                &[
                    ("start", rfc3339_seconds(at)),
                    ("end", rfc3339_seconds(end)),
                    ("limit", MAX_QUOTES.to_string()),
                    ("feed", feed.to_string()),
                ],
            )
            .await;
        let page = match page {
            Err(BrokerError::Rejected { code, .. }) if code == "feed_not_covered" => {
                return Ok(None)
            }
            other => other?,
        };
        // `end` may be inclusive at the venue; the window here is half open.
        let valid: Vec<Decimal> = page
            .quotes
            .unwrap_or_default()
            .iter()
            .filter(|q| q.t >= at && q.t < end)
            .take(MAX_QUOTES)
            .filter_map(half_spread_bp)
            .collect();
        Ok(Some(QuoteSample {
            symbol: symbol.to_string(),
            at,
            quotes: valid.len() as u32,
            half_spread_bp: median(valid),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn median_odd_even_empty() {
        assert_eq!(median(vec![]), None);
        assert_eq!(median(vec![dec!(3), dec!(1), dec!(2)]), Some(dec!(2)));
        assert_eq!(median(vec![dec!(4), dec!(1)]), Some(dec!(2.5)));
    }
}
