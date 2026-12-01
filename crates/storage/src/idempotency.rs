//! `(tenant, scope, key)` request deduplication. The tenant comes from the scoped transaction.
use crate::tx::Tx;
use crate::StorageError;
use domain::ids::TenantId;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum Lookup {
    Miss,
    Hit { status: u16, body: Value },
    Conflict,
}

pub fn request_hash<T: serde::Serialize>(body: &T) -> String {
    domain::digest::canonical_digest(body)
}

pub async fn lookup(
    tx: &mut Tx<'_>,
    scope: &str,
    key: &str,
    request_hash: &str,
) -> Result<Lookup, StorageError> {
    let row: Option<(String, i32, Value)> = sqlx::query_as(
        "SELECT request_hash, response_status, response_body FROM desk.idempotency_record
          WHERE tenant_id = desk.current_tenant() AND scope = $1 AND idem_key = $2",
    )
    .bind(scope)
    .bind(key)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(match row {
        None => Lookup::Miss,
        Some((hash, status, body)) if hash == request_hash => Lookup::Hit {
            status: status as u16,
            body,
        },
        Some(_) => Lookup::Conflict,
    })
}

/// `key` must be 8..=200 characters (database check); handlers validate it first.
pub async fn store(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    scope: &str,
    key: &str,
    request_hash: &str,
    status: u16,
    body: &Value,
) -> Result<(), StorageError> {
    sqlx::query(
        "INSERT INTO desk.idempotency_record (tenant_id, scope, idem_key, request_hash, response_status, response_body)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(tenant.as_uuid())
    .bind(scope)
    .bind(key)
    .bind(request_hash)
    .bind(i32::from(status))
    .bind(body)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
