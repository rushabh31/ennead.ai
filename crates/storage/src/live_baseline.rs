//! Live-readiness W0 (frozen signatures), filled by P2. `desk.live_baseline` (migration 0033):
//! what the live venue account held at GO LIVE, its cash and every position, including holdings
//! outside the desk's instruments (design M3). Written once inside the unlock transaction from
//! the broker reading taken just before; a replay writes none. Append-only. Reconcile compares
//! against [`latest`] (breaks `live_baseline_drift`, critical, and `foreign_holding`, warning).
use crate::live_access::BrokerReading;
use crate::tx::Tx;
use crate::StorageError;
use chrono::{DateTime, Utc};
use domain::ids::AccountId;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// One venue position as read at GO LIVE: the venue symbol exactly as reported (never mapped) and
/// the signed quantity (fractional allowed). Stored in `positions` jsonb with `qty` as a string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaselinePosition {
    pub symbol: String,
    pub qty: Decimal,
}

/// A stored baseline row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveBaseline {
    pub account_id: AccountId,
    pub captured_at: DateTime<Utc>,
    pub cash: Decimal,
    pub positions: Vec<BaselinePosition>,
}

/// `LiveBaselineSummary` of the contract (`LiveAccess.baseline`): read-only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveBaselineSummary {
    pub captured_at: DateTime<Utc>,
    /// 2 dp (`domain::money::fmt2`).
    pub cash: String,
    pub position_count: i64,
    pub positions: Vec<BaselinePosition>,
}

impl LiveBaseline {
    /// The contract summary of this row.
    pub fn summary(&self) -> LiveBaselineSummary {
        LiveBaselineSummary {
            captured_at: self.captured_at,
            cash: domain::money::fmt2(self.cash),
            position_count: self.positions.len() as i64,
            positions: self.positions.clone(),
        }
    }
}

/// Writes the GO LIVE baseline of `account` from `reading` (cash and positions), inside the
/// caller's unlock transaction. Exactly one row per successful unlock; never called on a replay.
/// Quantities are stored as decimal strings, never numbers. A reading that repeats a venue symbol
/// is refused (a position list is one row per symbol).
pub async fn capture(
    tx: &mut Tx<'_>,
    account: AccountId,
    captured_at: DateTime<Utc>,
    reading: &BrokerReading,
) -> Result<(), StorageError> {
    let mut seen = std::collections::BTreeSet::new();
    if !reading
        .positions
        .iter()
        .all(|p| seen.insert(p.symbol.as_str()))
    {
        return Err(StorageError::Conflict(
            "The live broker account positions could not be read.".into(),
        ));
    }
    // LS1-2: shares the desk's own books already hold (a re-unlock with an open live position)
    // are in the venue reading but are not what the account held outside the desk: they come off
    // the baseline, so that "baseline plus books" does not count them twice. An entry reduced to
    // nothing by them is dropped (a missing entry is zero).
    let desk = booked_live_holdings(tx, account).await?;
    let positions: Vec<serde_json::Value> = reading
        .positions
        .iter()
        .filter_map(|p| {
            let booked = desk.get(p.symbol.as_str()).copied().unwrap_or(0);
            let qty = if booked > 0 {
                (p.qty - Decimal::from(booked)).max(Decimal::ZERO)
            } else {
                p.qty
            };
            if qty != p.qty && qty.is_zero() {
                return None;
            }
            Some(serde_json::json!({ "symbol": p.symbol, "qty": qty.to_string() }))
        })
        .collect();
    // The key is (tenant, account, captured_at): a GO LIVE after a revoke is a new row, and when
    // the caller's clock does not move past the newest one (a replayed request, a test clock) it
    // lands one microsecond after it, so that "newest" stays the latest GO LIVE.
    let newest: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT max(captured_at) FROM desk.live_baseline
          WHERE tenant_id = desk.current_tenant() AND account_id = $1",
    )
    .bind(account.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    let captured_at = match newest {
        Some(newest) if newest >= captured_at => newest + chrono::Duration::microseconds(1),
        _ => captured_at,
    };
    sqlx::query(
        "INSERT INTO desk.live_baseline (tenant_id, account_id, captured_at, cash, positions)
         VALUES (desk.current_tenant(), $1, $2, $3, $4)",
    )
    .bind(account.as_uuid())
    .bind(captured_at)
    .bind(reading.cash)
    .bind(serde_json::Value::Array(positions))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// The open lots of the live `account`, as venue symbol -> shares (the desk -> venue symbol map of
/// its Alpaca connection; an unreadable map falls back to the bare ticker, and an instrument id
/// itself is also a key so that either reading of a symbol finds the books).
async fn booked_live_holdings(
    tx: &mut Tx<'_>,
    account: AccountId,
) -> Result<std::collections::BTreeMap<String, i64>, StorageError> {
    let lots: Vec<(String, i64)> = sqlx::query_as(
        "SELECT instrument_id, SUM(quantity_open)::bigint FROM desk.lot
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND quantity_open > 0
          GROUP BY instrument_id",
    )
    .bind(account.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    let map = crate::connections::alpaca_symbol_map(tx, account, domain::enums::Environment::Live)
        .await
        .unwrap_or_default();
    let mut held = std::collections::BTreeMap::new();
    for (instrument, qty) in lots {
        *held
            .entry(crate::reconcile::venue_symbol(&map, &instrument))
            .or_insert(0) += qty;
    }
    Ok(held)
}

/// The newest baseline of `account`, `None` when no GO LIVE recorded one.
pub async fn latest(
    tx: &mut Tx<'_>,
    account: AccountId,
) -> Result<Option<LiveBaseline>, StorageError> {
    let row: Option<(DateTime<Utc>, Decimal, serde_json::Value)> = sqlx::query_as(
        "SELECT captured_at, cash, positions FROM desk.live_baseline
          WHERE tenant_id = desk.current_tenant() AND account_id = $1
          ORDER BY captured_at DESC LIMIT 1",
    )
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let Some((captured_at, cash, positions)) = row else {
        return Ok(None);
    };
    let positions: Vec<BaselinePosition> = serde_json::from_value(positions)
        .map_err(|e| StorageError::Conflict(format!("live baseline positions: {e}")))?;
    Ok(Some(LiveBaseline {
        account_id: account,
        captured_at,
        cash,
        positions,
    }))
}
