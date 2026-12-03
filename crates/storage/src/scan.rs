//! LS2: the reads of the deterministic Market scan (account-worker `market_scan`), kept here so
//! that the worker holds no SQL. Both read through the tenant's RLS.
use crate::tx::Tx;
use crate::StorageError;
use domain::ids::{ConnectionId, MandateId};

/// The active, unpaused mandates of the account `connection` belongs to (same environment), in
/// id order. What a mandate may do is judged by the caller.
pub async fn scannable_mandates(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
) -> Result<Vec<MandateId>, StorageError> {
    let ids: Vec<uuid::Uuid> = sqlx::query_scalar(
        "SELECT m.mandate_id
           FROM desk.mandate m
           JOIN desk.broker_connection c
             ON c.tenant_id = m.tenant_id AND c.account_id = m.account_id
            AND c.environment = m.environment
          WHERE m.tenant_id = desk.current_tenant() AND c.connection_id = $1
            AND m.active_revision IS NOT NULL AND NOT m.paused
          ORDER BY m.mandate_id",
    )
    .bind(connection.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    Ok(ids.into_iter().map(MandateId::from_uuid).collect())
}

/// Whether the mandate has a run that has not reached a terminal status (anything but `Closed`,
/// `Declined`, `Abstained`): the scan starts nothing while one is in flight, whether or not it has
/// placed an order yet.
pub async fn has_open_run(tx: &mut Tx<'_>, mandate: MandateId) -> Result<bool, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.workflow_run r
                         WHERE r.tenant_id = desk.current_tenant() AND r.mandate_id = $1
                           AND r.status NOT IN ('Closed','Declined','Abstained'))",
    )
    .bind(mandate.as_uuid())
    .fetch_one(&mut **tx)
    .await?)
}

/// Whether `key`'s day is taken: a run under the day key or one of its bar retries
/// (`{key}:{bar}`) in any status but `Abstained`. A review proposal is made at most once per
/// mandate, symbol and day, even after it was declined or expired (real desk 7.5); an abstained
/// run proposed nothing, so a later bar may try again.
pub async fn key_taken(tx: &mut Tx<'_>, key: &str) -> Result<bool, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.workflow_run
                         WHERE tenant_id = desk.current_tenant()
                           AND (idempotency_key = $1 OR left(idempotency_key, length($1) + 1) = $1 || ':')
                           AND status <> 'Abstained')",
    )
    .bind(key)
    .fetch_one(&mut **tx)
    .await?)
}

/// Whether any run was started under exactly `key`, whatever its status.
pub async fn key_used(tx: &mut Tx<'_>, key: &str) -> Result<bool, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.workflow_run
                         WHERE tenant_id = desk.current_tenant() AND idempotency_key = $1)",
    )
    .bind(key)
    .fetch_one(&mut **tx)
    .await?)
}
