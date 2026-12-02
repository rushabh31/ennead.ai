//! Owner: BE-MARKET. The per-connection symbol allowlist for Market runs.
//!
//! Market runs use real venue symbols only. A fixture instrument id (`SYN:KITE`) is not a symbol
//! and can never be listed; fixture runs on Alpaca paper keep using the operator's symbol map.
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// The market data API refuses more than 100 symbols per request and ingest does not chunk, so a
/// larger universe would fail every poll (R-E 5).
pub const MAX_UNIVERSE: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UniverseError {
    #[error("{0:?} is not a venue equity symbol")]
    NotASymbol(String),
    #[error("{0} is not in the connection's market universe")]
    NotAllowed(String),
    #[error("a market universe holds at most {MAX_UNIVERSE} symbols (the data feed accepts 100 per request)")]
    TooLarge,
}

/// `AAPL`, `BRK.B`: 1-5 capital letters, optionally a dot and a 1-2 letter class. The same rule is
/// a CHECK on `desk.market_universe.symbol`.
pub fn is_venue_symbol(s: &str) -> bool {
    let (root, class) = match s.split_once('.') {
        Some((r, c)) => (r, Some(c)),
        None => (s, None),
    };
    let caps = |t: &str, max: usize| {
        (1..=max).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_uppercase())
    };
    caps(root, 5) && class.is_none_or(|c| caps(c, 2))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Universe(BTreeSet<String>);

impl Universe {
    pub fn new<I, S>(symbols: I) -> Result<Self, UniverseError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut set = BTreeSet::new();
        for s in symbols {
            let s = s.into();
            if !is_venue_symbol(&s) {
                return Err(UniverseError::NotASymbol(s));
            }
            set.insert(s);
        }
        if set.len() > MAX_UNIVERSE {
            return Err(UniverseError::TooLarge);
        }
        Ok(Self(set))
    }

    pub fn contains(&self, symbol: &str) -> bool {
        self.0.contains(symbol)
    }

    pub fn check(&self, symbol: &str) -> Result<(), UniverseError> {
        if self.contains(symbol) {
            Ok(())
        } else {
            Err(UniverseError::NotAllowed(symbol.to_string()))
        }
    }

    /// Sorted.
    pub fn symbols(&self) -> Vec<String> {
        self.0.iter().cloned().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The listed symbols among `symbols`, sorted and de-duplicated.
    pub fn intersect<'a>(&self, symbols: impl IntoIterator<Item = &'a String>) -> Vec<String> {
        let found: BTreeSet<&String> = symbols.into_iter().filter(|s| self.contains(s)).collect();
        found.into_iter().cloned().collect()
    }
}
