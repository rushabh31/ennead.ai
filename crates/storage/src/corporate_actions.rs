//! Overnight-paper design 8 (slice N-C, frozen by N-P0): stored corporate actions
//! (`desk.corporate_action`) and per-symbol reads (`desk.corporate_action_read`, migration 0039).
//! The worker inserts (`ON CONFLICT DO NOTHING`, append-only); the API may only read. Owner
//! decision ON-1: the desk never holds through an ex-date.
//!
//! Rules N-C implements:
//! - `record_read`: one read row per symbol asked for (New York date of `read_at`) and one action
//!   row per action, in the caller's transaction. Only a read the venue answered is recorded.
//! - `entry_gate`: `Some(GateCode::CorporateAction)` when `symbol` has no read on `today`, or has
//!   an action with an ex-date in `[today, through]` (`through` = the last allowed session of the
//!   planned hold plus one session). `None` when clear. Unknown fails closed.
//! - `ex_date_on`: the actions of `symbol` with their ex-date on `session` (a held position is then
//!   sold from the last full bar of the session before, rule `corporate_action`).
//!
//! The read row records only the New York date, not the horizon read; the worker reads through
//! the longest planned hold, so a caller's `through` past that horizon is not detected here.
//! The Alpaca corporate-actions path was never exercised against the real service.
use crate::error::StorageError;
use crate::tx::Tx;
use brokers::alpaca_corporate_actions::CorporateAction;
use chrono::{DateTime, NaiveDate, Utc};
use domain::enums::GateCode;
use domain::ids::ConnectionId;

/// Records a read of `symbols` at `read_at` and the `actions` it returned; returns the action rows
/// stored.
pub async fn record_read(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    symbols: &[String],
    read_at: DateTime<Utc>,
    actions: &[CorporateAction],
) -> Result<u64, StorageError> {
    sqlx::query(
        "INSERT INTO desk.corporate_action_read (tenant_id, connection_id, symbol, read_on, read_at)
         SELECT desk.current_tenant(), $1, s, ($3::timestamptz AT TIME ZONE 'America/New_York')::date, $3
           FROM UNNEST($2::text[]) AS s
         ON CONFLICT DO NOTHING",
    )
    .bind(connection.as_uuid())
    .bind(symbols)
    .bind(read_at)
    .execute(&mut **tx)
    .await?;
    let action_symbols: Vec<&str> = actions.iter().map(|a| a.symbol.as_str()).collect();
    let kinds: Vec<&str> = actions.iter().map(|a| a.kind.as_str()).collect();
    let dates: Vec<NaiveDate> = actions.iter().map(|a| a.ex_date).collect();
    Ok(sqlx::query(
        "INSERT INTO desk.corporate_action (tenant_id, connection_id, symbol, kind, ex_date, read_at)
         SELECT desk.current_tenant(), $1, s, k, e, $5
           FROM UNNEST($2::text[], $3::text[], $4::date[]) AS u(s, k, e)
         ON CONFLICT DO NOTHING",
    )
    .bind(connection.as_uuid())
    .bind(&action_symbols)
    .bind(&kinds)
    .bind(&dates)
    .bind(read_at)
    .execute(&mut **tx)
    .await?
    .rows_affected())
}

/// The corporate-action entry gate of an overnight entry in `symbol` on `today`.
pub async fn entry_gate(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    symbol: &str,
    today: NaiveDate,
    through: NaiveDate,
) -> Result<Option<GateCode>, StorageError> {
    let clear: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.corporate_action_read
                         WHERE tenant_id = desk.current_tenant() AND connection_id = $1
                           AND symbol = $2 AND read_on = $3)
            AND NOT EXISTS (SELECT 1 FROM desk.corporate_action
                             WHERE tenant_id = desk.current_tenant() AND connection_id = $1
                               AND symbol = $2 AND ex_date BETWEEN $3 AND $4)",
    )
    .bind(connection.as_uuid())
    .bind(symbol)
    .bind(today)
    .bind(through)
    .fetch_one(&mut **tx)
    .await?;
    Ok((!clear).then_some(GateCode::CorporateAction))
}

/// Stored actions of `symbol` with their ex-date on `session`.
pub async fn ex_date_on(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    symbol: &str,
    session: NaiveDate,
) -> Result<Vec<CorporateAction>, StorageError> {
    let kinds: Vec<String> = sqlx::query_scalar(
        "SELECT kind FROM desk.corporate_action
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1 AND symbol = $2
            AND ex_date = $3
          ORDER BY kind",
    )
    .bind(connection.as_uuid())
    .bind(symbol)
    .bind(session)
    .fetch_all(&mut **tx)
    .await?;
    let mut out = kinds
        .iter()
        .map(|k| {
            Ok(CorporateAction {
                symbol: symbol.to_string(),
                kind: k
                    .parse()
                    .map_err(|_| StorageError::Conflict(format!("unknown corporate action {k}")))?,
                ex_date: session,
            })
        })
        .collect::<Result<Vec<_>, StorageError>>()?;
    out.sort();
    Ok(out)
}
