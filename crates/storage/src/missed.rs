//! `desk.missed_opportunity` (migration 0045; plan 2026-12-04 W0 stub, built by S3, reads by
//! API1): entry intents that ended unsent, one row per intent.
use crate::tx::Tx;
use crate::StorageError;
use chrono::{DateTime, Utc};
use domain::enums::{Environment, MissedCode};
use domain::error::{ApiError, ErrorCode};
use domain::ids::{AccountId, DecisionId, IntentId, RunId};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// One row of `desk.missed_opportunity` (the 0045 columns).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MissedRow {
    pub intent_id: IntentId,
    pub run_id: RunId,
    pub decision_id: DecisionId,
    pub account_id: AccountId,
    pub environment: Environment,
    pub symbol: String,
    pub code: MissedCode,
    /// The decision's limit price.
    pub entry_cap: Decimal,
    /// The mandate's slippage tolerance.
    pub max_slippage_bp: Decimal,
    pub bid: Option<Decimal>,
    pub ask: Option<Decimal>,
    pub quote_at: Option<DateTime<Utc>>,
    /// Send attempts that were held.
    pub refusals: i32,
    pub at: DateTime<Utc>,
}

/// Idempotent on `intent_id`: a second record of the same intent changes nothing.
pub async fn record(tx: &mut Tx<'_>, m: &MissedRow) -> Result<(), StorageError> {
    sqlx::query(
        "INSERT INTO desk.missed_opportunity (tenant_id, intent_id, run_id, decision_id, account_id,
            environment, symbol, code, entry_cap, max_slippage_bp, bid, ask, quote_at, refusals, at)
         VALUES (desk.current_tenant(), $1, $2, $3, $4, $5::desk.environment, $6, $7, $8, $9, $10,
            $11, $12, $13, $14)
         ON CONFLICT (tenant_id, intent_id) DO NOTHING",
    )
    .bind(m.intent_id.as_uuid())
    .bind(m.run_id.as_uuid())
    .bind(m.decision_id.as_uuid())
    .bind(m.account_id.as_uuid())
    .bind(m.environment.as_str())
    .bind(&m.symbol)
    .bind(m.code.as_str())
    .bind(m.entry_cap)
    .bind(m.max_slippage_bp)
    .bind(m.bid)
    .bind(m.ask)
    .bind(m.quote_at)
    .bind(m.refusals)
    .bind(m.at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// One page of `listMissedOpportunities`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MissedPage {
    pub items: Vec<MissedRow>,
    pub next_cursor: Option<String>,
}

/// The account's missed entries, newest first.
pub async fn list(tx: &mut Tx<'_>, account: AccountId) -> Result<Vec<MissedRow>, StorageError> {
    fetch(tx, account, None, None).await
}

/// Newest first; the cursor is the last row's `at` in epoch microseconds and its intent id.
/// `NotFound` when the account is not a standard account of this tenant.
pub async fn page(
    tx: &mut Tx<'_>,
    account: AccountId,
    cursor: Option<&str>,
    limit: i64,
) -> Result<MissedPage, StorageError> {
    crate::identity::visible_account(tx, account).await?;
    let before = cursor
        .map(|c| {
            c.split_once(',')
                .and_then(|(at, id)| {
                    Some((
                        DateTime::from_timestamp_micros(at.parse().ok()?)?,
                        id.parse::<Uuid>().ok()?,
                    ))
                })
                .ok_or_else(|| {
                    StorageError::from(ApiError::new(ErrorCode::Validation, "Invalid cursor."))
                })
        })
        .transpose()?;
    let mut items = fetch(tx, account, before, Some(limit + 1)).await?;
    let more = items.len() as i64 > limit;
    items.truncate(limit as usize);
    let next_cursor = items
        .last()
        .filter(|_| more)
        .map(|m| format!("{},{}", m.at.timestamp_micros(), m.intent_id));
    Ok(MissedPage { items, next_cursor })
}

async fn fetch(
    tx: &mut Tx<'_>,
    account: AccountId,
    before: Option<(DateTime<Utc>, Uuid)>,
    limit: Option<i64>,
) -> Result<Vec<MissedRow>, StorageError> {
    type Raw = (
        Uuid,
        Uuid,
        Uuid,
        Uuid,
        String,
        String,
        String,
        Decimal,
        Decimal,
        Option<Decimal>,
        Option<Decimal>,
        Option<DateTime<Utc>>,
        i32,
        DateTime<Utc>,
    );
    let raw: Vec<Raw> = sqlx::query_as(
        "SELECT intent_id, run_id, decision_id, account_id, environment::text, symbol, code,
                entry_cap, max_slippage_bp, bid, ask, quote_at, refusals, at
           FROM desk.missed_opportunity
          WHERE tenant_id = desk.current_tenant() AND account_id = $1
            AND ($2::timestamptz IS NULL OR (at, intent_id) < ($2, $3))
          ORDER BY at DESC, intent_id DESC
          LIMIT $4",
    )
    .bind(account.as_uuid())
    .bind(before.map(|b| b.0))
    .bind(before.map(|b| b.1))
    .bind(limit)
    .fetch_all(&mut **tx)
    .await?;
    raw.into_iter()
        .map(|r| {
            Ok(MissedRow {
                intent_id: IntentId::from_uuid(r.0),
                run_id: RunId::from_uuid(r.1),
                decision_id: DecisionId::from_uuid(r.2),
                account_id: AccountId::from_uuid(r.3),
                environment: r.4.parse()?,
                symbol: r.5,
                code: r.6.parse()?,
                entry_cap: r.7,
                max_slippage_bp: r.8,
                bid: r.9,
                ask: r.10,
                quote_at: r.11,
                refusals: r.12,
                at: r.13,
            })
        })
        .collect()
}
