//! Append-only activity log (prototype "Activity log").
use crate::tx::Tx;
use crate::StorageError;
use chrono::{DateTime, Utc};
use domain::enums::Environment;
use domain::ids::TenantId;

/// `kind` is one of Workspace, Research, Execution, Paper trace, Risk, Harness, Provider, Broker,
/// Live, Live trace.
pub async fn log(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    kind: &str,
    message: &str,
    at: DateTime<Utc>,
    env: Option<Environment>,
) -> Result<(), StorageError> {
    sqlx::query(
        "INSERT INTO desk.activity (tenant_id, occurred_at, kind, message, environment)
         VALUES ($1, $2, $3, $4, $5::desk.environment)",
    )
    .bind(tenant.as_uuid())
    .bind(at)
    .bind(kind)
    .bind(message)
    .bind(env.map(Environment::as_str))
    .execute(&mut **tx)
    .await?;
    Ok(())
}
