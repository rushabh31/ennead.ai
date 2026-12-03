//! Overnight-paper design 8 (slice N-C, frozen by N-P0): the venue's corporate-action
//! announcements (splits, reverse splits, spin-offs, mergers, cash dividends) for held and watched
//! symbols. GET only, with the data key the ingest already holds.
//!
//! The Alpaca corporate-actions path, its response shape and its coverage on paper accounts are
//! from memory of public documentation and have never been exercised against the real service
//! (lead question L-2); tests use recorded JSON on a local mock only.
//!
//! Path (lead-confirmed, shape unverified): `GET {data}/v1/corporate-actions?symbols&types&start&end
//! &limit&page_token`, answering `{"corporate_actions": {"<type>s": [...]}, "next_page_token"}`.
//! Mapping to the five stored kinds: forward splits and stock dividends (both change the share
//! count) are `split`; reverse splits `reverse_split`; spin-offs `spin_off` on `source_symbol`;
//! cash, stock and stock-and-cash mergers `merger` on `acquiree_symbol` at `effective_date`; cash
//! dividends `cash_dividend`. Which date the venue's `start`/`end` filter on is not known, so rows
//! are also filtered here on their ex-date. Rate fields are never read.
use crate::alpaca_data::{request_symbols, AlpacaDataClient};
use crate::BrokerError;
use chrono::NaiveDate;
use domain::enums::CorporateActionKind;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const PATH: &str = "/v1/corporate-actions";
const MAX_PAGES: usize = 100;
const PAGE_LIMIT: u32 = 1_000;

/// Requested types: (wire type, response key, stored kind, symbol field, dated by `effective_date`).
const TYPES: [(&str, &str, CorporateActionKind, Holder, bool); 8] = {
    use CorporateActionKind as K;
    use Holder::{Acquiree, Source, Symbol};
    [
        ("forward_split", "forward_splits", K::Split, Symbol, false),
        (
            "reverse_split",
            "reverse_splits",
            K::ReverseSplit,
            Symbol,
            false,
        ),
        ("stock_dividend", "stock_dividends", K::Split, Symbol, false),
        (
            "cash_dividend",
            "cash_dividends",
            K::CashDividend,
            Symbol,
            false,
        ),
        ("spin_off", "spin_offs", K::SpinOff, Source, false),
        ("cash_merger", "cash_mergers", K::Merger, Acquiree, true),
        ("stock_merger", "stock_mergers", K::Merger, Acquiree, true),
        (
            "stock_and_cash_merger",
            "stock_and_cash_mergers",
            K::Merger,
            Acquiree,
            true,
        ),
    ]
};

/// Which field names the held symbol.
#[derive(Clone, Copy)]
enum Holder {
    Symbol,
    Source,
    Acquiree,
}

#[derive(Deserialize)]
struct RawAction {
    symbol: Option<String>,
    source_symbol: Option<String>,
    acquiree_symbol: Option<String>,
    ex_date: Option<NaiveDate>,
    effective_date: Option<NaiveDate>,
}

#[derive(Deserialize)]
struct Page {
    /// Required: a body without it is not an answer, never an empty read.
    corporate_actions: BTreeMap<String, Vec<RawAction>>,
    #[serde(default)]
    next_page_token: Option<String>,
}

/// One announced action with its ex-date (New York).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CorporateAction {
    pub symbol: String,
    pub kind: CorporateActionKind,
    pub ex_date: NaiveDate,
}

/// Announced actions of `symbols` with an ex-date in `[from, to]`. An empty result is a clean read
/// only when the venue answered; a refused or malformed answer is an error, never an empty list.
pub async fn corporate_actions(
    client: &AlpacaDataClient,
    symbols: &[String],
    from: NaiveDate,
    to: NaiveDate,
) -> Result<Vec<CorporateAction>, BrokerError> {
    let wanted = request_symbols(symbols)?;
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let types: Vec<&str> = TYPES.iter().map(|t| t.0).collect();
    let mut out = Vec::new();
    let mut token: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let mut query = vec![
            ("symbols", wanted.join(",")),
            ("types", types.join(",")),
            ("start", from.to_string()),
            ("end", to.to_string()),
            ("limit", PAGE_LIMIT.to_string()),
        ];
        if let Some(t) = &token {
            query.push(("page_token", t.clone()));
        }
        let page: Page = client.http.get(&client.http.data, PATH, &query).await?;
        for (_, key, kind, holder, effective) in TYPES {
            for raw in page.corporate_actions.get(key).into_iter().flatten() {
                let symbol = match holder {
                    Holder::Symbol => &raw.symbol,
                    Holder::Source => &raw.source_symbol,
                    Holder::Acquiree => &raw.acquiree_symbol,
                };
                let Some(symbol) = symbol.clone().filter(|s| wanted.contains(s)) else {
                    continue;
                };
                let ex_date = if effective {
                    raw.effective_date
                } else {
                    raw.ex_date
                }
                .ok_or_else(|| {
                    BrokerError::SchemaDrift(format!("{key} row for {symbol} has no date"))
                })?;
                if (from..=to).contains(&ex_date) {
                    out.push(CorporateAction {
                        symbol,
                        kind,
                        ex_date,
                    });
                }
            }
        }
        match page.next_page_token.filter(|t| !t.is_empty()) {
            Some(t) => token = Some(t),
            None => {
                out.sort();
                out.dedup();
                return Ok(out);
            }
        }
    }
    Err(BrokerError::SchemaDrift(format!(
        "corporate actions did not end within {MAX_PAGES} pages"
    )))
}
