//! `desk.selection_funnel` (migration 0043; plan 2026-12-04 W0 stub, built by S1, reads by API1):
//! the archived scan verdicts of a mandate, one row per changed outcome.
use crate::market_runs::PairOutcome;
use crate::tx::Tx;
use crate::StorageError;
use chrono::{DateTime, NaiveDate, Utc};
use domain::digest::canonical_digest;
use domain::enums::Environment;
use domain::error::{ApiError, ErrorCode};
use domain::ids::{AccountId, MandateId, RunId};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

/// One row of `desk.selection_funnel` (the 0043 columns; `funnel_id` and `recorded_at` are the
/// database's own).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FunnelRow {
    pub mandate_id: MandateId,
    pub account_id: AccountId,
    pub environment: Environment,
    pub symbol: String,
    pub session_date: NaiveDate,
    /// 0..=389, minute of the regular session.
    pub bar: i32,
    pub scan_key: String,
    pub qualified: bool,
    pub reason_code: Option<String>,
    /// The `PairOutcome` list.
    pub pairs: serde_json::Value,
    /// Features, spread and quote age (money as Decimal strings).
    pub inputs: serde_json::Value,
    pub codes_digest: String,
    pub run_id: Option<RunId>,
    pub as_of: DateTime<Utc>,
}

/// Filters of `GET /v1/accounts/{accountId}/selection-funnel`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FunnelQuery {
    pub session_date: Option<NaiveDate>,
    pub symbol: Option<String>,
    /// Exclusive bar within `session_date`.
    pub after: Option<i32>,
    pub cursor: Option<String>,
    pub limit: Option<i64>,
}

/// `sha256:` of the sorted `strategy_version:code` list, `qualified` and the run-level
/// `reason_code` (a refusal before any pair is evaluated has no pairs, only its reason). A score
/// change alone is not a change of outcome.
pub fn codes_digest(pairs: &[PairOutcome], qualified: bool, reason_code: Option<&str>) -> String {
    let mut codes: Vec<String> = pairs
        .iter()
        .map(|p| format!("{}:{}", p.strategy_version, p.code.as_deref().unwrap_or("")))
        .collect();
    codes.sort();
    canonical_digest(&json!({"codes": codes, "qualified": qualified, "reason_code": reason_code}))
}

/// Writes `row` unless its `codes_digest` equals the latest row of the same mandate, symbol and
/// session date. `false`: unchanged since the last row, or that bar already has a row. A started
/// run's row (`run_id` set) is its candidate record and is always written.
pub async fn archive(tx: &mut Tx<'_>, row: &FunnelRow) -> Result<bool, StorageError> {
    if row.run_id.is_none() {
        let latest: Option<String> = sqlx::query_scalar(
            "SELECT codes_digest FROM desk.selection_funnel
              WHERE tenant_id = desk.current_tenant() AND mandate_id = $1 AND symbol = $2
                AND session_date = $3
              ORDER BY bar DESC LIMIT 1",
        )
        .bind(row.mandate_id.as_uuid())
        .bind(&row.symbol)
        .bind(row.session_date)
        .fetch_optional(&mut **tx)
        .await?;
        if latest.as_deref() == Some(row.codes_digest.as_str()) {
            return Ok(false);
        }
    }
    let written = sqlx::query(
        "INSERT INTO desk.selection_funnel (tenant_id, mandate_id, account_id, environment, symbol,
            session_date, bar, scan_key, qualified, reason_code, pairs, inputs, codes_digest,
            run_id, as_of)
         VALUES (desk.current_tenant(), $1, $2, $3::desk.environment, $4, $5, $6, $7, $8, $9,
            $10, $11, $12, $13, $14)
         ON CONFLICT (tenant_id, mandate_id, symbol, session_date, bar) DO NOTHING",
    )
    .bind(row.mandate_id.as_uuid())
    .bind(row.account_id.as_uuid())
    .bind(row.environment.as_str())
    .bind(&row.symbol)
    .bind(row.session_date)
    .bind(row.bar)
    .bind(&row.scan_key)
    .bind(row.qualified)
    .bind(&row.reason_code)
    .bind(&row.pairs)
    .bind(&row.inputs)
    .bind(&row.codes_digest)
    .bind(row.run_id.map(|r| r.as_uuid()))
    .bind(row.as_of)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    Ok(written == 1)
}

/// One page of `listSelectionFunnel`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FunnelPage {
    pub items: Vec<FunnelRow>,
    pub next_cursor: Option<String>,
}

fn invalid(message: &str) -> StorageError {
    ApiError::new(ErrorCode::Validation, message).into()
}

/// One session: `session_date`, else the account's latest. Oldest bar first, then symbol and
/// mandate (the table's unique key); the cursor is the last
/// row's `session_date,bar,mandate_id,symbol`. `NotFound` when
/// the account is not a standard account of this tenant.
pub async fn page(
    tx: &mut Tx<'_>,
    account: AccountId,
    q: &FunnelQuery,
) -> Result<FunnelPage, StorageError> {
    crate::identity::visible_account(tx, account).await?;
    if q.after.is_some() && q.session_date.is_none() {
        return Err(invalid("after needs session_date."));
    }
    if q.after.is_some_and(|a| !(0..=389).contains(&a)) {
        return Err(invalid("after must be between 0 and 389."));
    }
    if q.symbol
        .as_ref()
        .is_some_and(|s| s.is_empty() || s.len() > 16)
    {
        return Err(invalid("symbol must be 1 to 16 characters."));
    }
    let limit = q.limit.unwrap_or(50);
    let cursor = q
        .cursor
        .as_deref()
        .map(|c| {
            let mut it = c.splitn(4, ',');
            let parsed = (|| {
                Some((
                    it.next()?.parse::<NaiveDate>().ok()?,
                    it.next()?.parse::<i32>().ok()?,
                    it.next()?.parse::<Uuid>().ok()?,
                    it.next()?.to_string(),
                ))
            })();
            parsed.ok_or_else(|| invalid("Invalid cursor."))
        })
        .transpose()?;
    type Raw = (
        Uuid,
        Uuid,
        Uuid,
        String,
        String,
        NaiveDate,
        i32,
        String,
        bool,
        Option<String>,
        serde_json::Value,
        serde_json::Value,
        String,
        Option<Uuid>,
        DateTime<Utc>,
    );
    let mut raw: Vec<Raw> = sqlx::query_as(
        "SELECT funnel_id, mandate_id, account_id, environment::text, symbol, session_date, bar,
                scan_key, qualified, reason_code, pairs, inputs, codes_digest, run_id, as_of
           FROM desk.selection_funnel
          WHERE tenant_id = desk.current_tenant() AND account_id = $1
            AND session_date = COALESCE($2::date, (
                SELECT max(session_date) FROM desk.selection_funnel
                 WHERE tenant_id = desk.current_tenant() AND account_id = $1))
            AND ($3::text IS NULL OR symbol = $3)
            AND ($4::int IS NULL OR bar > $4)
            AND ($5::date IS NULL OR (session_date, bar, symbol, mandate_id) > ($5, $6, $8, $7))
          ORDER BY session_date, bar, symbol, mandate_id
          LIMIT $9",
    )
    .bind(account.as_uuid())
    .bind(q.session_date)
    .bind(&q.symbol)
    .bind(q.after)
    .bind(cursor.as_ref().map(|c| c.0))
    .bind(cursor.as_ref().map(|c| c.1))
    .bind(cursor.as_ref().map(|c| c.2))
    .bind(cursor.as_ref().map(|c| c.3.clone()))
    .bind(limit + 1)
    .fetch_all(&mut **tx)
    .await?;
    let more = raw.len() as i64 > limit;
    raw.truncate(limit as usize);
    let next_cursor = raw
        .last()
        .filter(|_| more)
        .map(|r| format!("{},{},{},{}", r.5, r.6, r.1, r.4));
    let items = raw
        .into_iter()
        .map(|r| {
            Ok(FunnelRow {
                mandate_id: MandateId::from_uuid(r.1),
                account_id: AccountId::from_uuid(r.2),
                environment: r.3.parse()?,
                symbol: r.4,
                session_date: r.5,
                bar: r.6,
                scan_key: r.7,
                qualified: r.8,
                reason_code: r.9,
                pairs: r.10,
                inputs: r.11,
                codes_digest: r.12,
                run_id: r.13.map(RunId::from_uuid),
                as_of: r.14,
            })
        })
        .collect::<Result<_, StorageError>>()?;
    Ok(FunnelPage { items, next_cursor })
}

/// The rows of one [`page`].
pub async fn list(
    tx: &mut Tx<'_>,
    account: AccountId,
    q: &FunnelQuery,
) -> Result<Vec<FunnelRow>, StorageError> {
    Ok(page(tx, account, q).await?.items)
}
