//! `desk.sector_map` (migration 0048; plan 2026-12-04 §2 D10 (a)): the person-kept sector of each
//! base-list symbol, and the account's open plus pending notional in one sector for the sector cap
//! (`risk::sector`). A symbol with no row is its own sector: pass the symbol itself as `sector`.
use crate::tx::Tx;
use crate::StorageError;
use domain::ids::{AccountId, RunId};
use rust_decimal::Decimal;

/// The mapped sector of `symbol`, `None` when the map has no row for it.
pub async fn sector_of(tx: &mut Tx<'_>, symbol: &str) -> Result<Option<String>, StorageError> {
    Ok(
        sqlx::query_scalar("SELECT sector FROM desk.sector_map WHERE symbol = $1")
            .bind(symbol)
            .fetch_optional(&mut **tx)
            .await?,
    )
}

/// Open lots plus working entry orders of every mandate of the account whose instrument's sector
/// (or, unmapped, the instrument itself) is `sector`. The same basis as the #10 account gross:
/// `run`'s own entries are left out, as the gate adds the proposed entry's notional itself.
pub async fn sector_exposure(
    tx: &mut Tx<'_>,
    account: AccountId,
    run: RunId,
    sector: &str,
) -> Result<Decimal, StorageError> {
    let sum: Option<Decimal> = sqlx::query_scalar(
        "SELECT sum(x.notional) FROM (
             SELECT instrument_id, quantity_open * unit_cost_usd AS notional FROM desk.lot
              WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND quantity_open > 0
             UNION ALL
             SELECT instrument_id, (quantity - filled_qty) * COALESCE(limit_usd, stop_usd, 0)
               FROM desk.order_intent
              WHERE tenant_id = desk.current_tenant() AND account_id = $1
                AND kind = 'entry' AND run_id IS DISTINCT FROM $2 AND quantity > filled_qty
                AND state IN ('risk_accepted','ready','submitting','acknowledged','partially_filled',
                              'cancel_pending','replace_pending','submission_unknown')
         ) x
         LEFT JOIN desk.sector_map m ON m.symbol = x.instrument_id
         WHERE COALESCE(m.sector, x.instrument_id) = $3",
    )
    .bind(account.as_uuid())
    .bind(run.as_uuid())
    .bind(sector)
    .fetch_one(&mut **tx)
    .await?;
    Ok(sum.unwrap_or_default())
}
