//! Owner: BE-MARKET. Alpaca news (REST, polled): `GET /v1beta1/news` on the market-data host.
//!
//! Shapes are from Alpaca's public OpenAPI (`alpacahq/alpaca-docs` `oas/data/openapi.yaml`, read
//! through context7): `news[]` with `id` (int64), `headline`, `author`, `created_at`,
//! `updated_at`, `summary`, `content`, `url`, `images`, `symbols`, `source`, plus
//! `next_page_token`. That document contradicts itself on the default `limit` (10 vs 1000), so an
//! explicit limit is always sent. Tested against local mocks only: **never verified against the
//! real Alpaca news API.**
//!
//! **A vendor headline is not an issuer release.** Every item from here is
//! `Verification::VendorReported`, without exception. Article bodies are not requested
//! (`include_content=false`) and summaries are not kept; headline, source and url are
//! length-bounded. All of it is untrusted text.
use crate::alpaca_data::{
    request_symbols, rfc3339_seconds, to_source_error, AlpacaDataConfig, DataHttp,
};
use crate::BrokerError;
use chrono::{DateTime, Utc};
use domain::time::Clock;
use market::news::{
    bound_text, NewsItem, Verification, MAX_HEADLINE_CHARS, MAX_SOURCE_CHARS, MAX_URL_CHARS,
};
use market::source::{NewsSource, RunSource, SourceFuture};
use market::universe::is_venue_symbol;
use serde::Deserialize;
use std::sync::Arc;

const MAX_PAGES: usize = 100;
/// Alpaca news allows a `limit` of 1-50 (the bars' `page_limit` of up to 10,000 is not valid
/// here, R-E 1).
pub const NEWS_PAGE_LIMIT: u32 = 50;
const _: () = assert!(NEWS_PAGE_LIMIT >= 1 && NEWS_PAGE_LIMIT <= 50);

#[derive(Deserialize)]
struct RawNews {
    /// An int64 on the wire; read from its text (see `alpaca_data::quote_numbers`).
    id: String,
    headline: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    symbols: Vec<String>,
    #[serde(default)]
    source: String,
}

#[derive(Deserialize)]
struct NewsPage {
    #[serde(default)]
    news: Vec<RawNews>,
    #[serde(default)]
    next_page_token: Option<String>,
}

pub struct AlpacaNewsClient {
    http: DataHttp,
}

impl std::fmt::Debug for AlpacaNewsClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AlpacaNewsClient")
            .field("cfg", &self.http.cfg)
            .finish_non_exhaustive()
    }
}

fn web_url(raw: Option<String>) -> Option<String> {
    let raw = raw?.trim().to_string();
    let ok = raw.len() <= MAX_URL_CHARS
        && url::Url::parse(&raw).is_ok_and(|u| matches!(u.scheme(), "http" | "https"));
    ok.then_some(raw)
}

impl AlpacaNewsClient {
    /// Same host and credential rules as `AlpacaDataClient`.
    pub fn new(cfg: AlpacaDataConfig, clock: Arc<dyn Clock>) -> Result<Self, BrokerError> {
        Ok(Self {
            http: DataHttp::new(cfg, clock)?,
        })
    }

    /// Items published in `[start, end]` about any of `symbols`, oldest first, all pages.
    pub async fn news(
        &self,
        symbols: &[String],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<NewsItem>, BrokerError> {
        self.pages(symbols, start, end).await?.ok_or_else(|| {
            BrokerError::SchemaDrift(format!("news did not end within {MAX_PAGES} pages"))
        })
    }

    /// Finding-edge 4.1 backfill: one symbol over at most [`NEWS_CHUNK_MAX`]. A window that does
    /// not end within the page cap is [`NewsChunk::Overflow`] (the caller splits it), never a
    /// truncated list. Alpaca news history (depth, rate) has never been exercised against the
    /// real service.
    pub async fn news_chunk(
        &self,
        symbol: &str,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<NewsChunk, BrokerError> {
        if end < start || end - start > NEWS_CHUNK_MAX {
            return Err(BrokerError::Unsupported(format!(
                "a news chunk spans at most {NEWS_CHUNK_MAX}; asked {start}..{end}"
            )));
        }
        let symbols = [symbol.to_string()];
        Ok(match self.pages(&symbols, start, end).await? {
            Some(items) => NewsChunk::Items(items),
            None => NewsChunk::Overflow,
        })
    }

    /// All pages, or `None` when they do not end within `MAX_PAGES`.
    async fn pages(
        &self,
        symbols: &[String],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Option<Vec<NewsItem>>, BrokerError> {
        let wanted = request_symbols(symbols)?;
        if wanted.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut query = vec![
                ("symbols", wanted.join(",")),
                ("start", rfc3339_seconds(start)),
                ("end", rfc3339_seconds(end)),
                ("limit", NEWS_PAGE_LIMIT.to_string()),
                ("sort", "asc".to_string()),
                ("include_content", "false".to_string()),
            ];
            if let Some(t) = &token {
                query.push(("page_token", t.clone()));
            }
            let page: NewsPage = self
                .http
                .get(&self.http.data, "/v1beta1/news", &query)
                .await?;
            let received_at = self.http.clock.now();
            for raw in page.news {
                let headline = bound_text(&raw.headline, MAX_HEADLINE_CHARS);
                if headline.is_empty() || raw.id.trim().is_empty() {
                    continue;
                }
                let mut symbols: Vec<String> = raw
                    .symbols
                    .into_iter()
                    .filter(|s| is_venue_symbol(s))
                    .collect();
                symbols.sort();
                symbols.dedup();
                out.push(NewsItem {
                    venue_id: raw.id.trim().to_string(),
                    published_at: raw.created_at,
                    updated_at: raw.updated_at,
                    received_at,
                    headline,
                    source: bound_text(&raw.source, MAX_SOURCE_CHARS),
                    url: web_url(raw.url),
                    symbols,
                    verification: Verification::VendorReported,
                });
            }
            match page.next_page_token.filter(|t| !t.is_empty()) {
                Some(t) => token = Some(t),
                None => return Ok(Some(out)),
            }
        }
        Ok(None)
    }
}

/// The longest window [`AlpacaNewsClient::news_chunk`] asks for in one call.
pub const NEWS_CHUNK_MAX: chrono::Duration = chrono::Duration::days(7);

/// One backfill chunk: every item, or too many pages for one call.
#[derive(Debug)]
pub enum NewsChunk {
    Items(Vec<NewsItem>),
    Overflow,
}

impl NewsSource for AlpacaNewsClient {
    fn run_source(&self) -> RunSource {
        RunSource::Market
    }

    fn news<'a>(
        &'a self,
        symbols: &'a [String],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> SourceFuture<'a, Vec<NewsItem>> {
        Box::pin(async move {
            AlpacaNewsClient::news(self, symbols, start, end)
                .await
                .map_err(to_source_error)
        })
    }
}
