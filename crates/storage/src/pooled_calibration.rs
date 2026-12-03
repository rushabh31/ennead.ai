//! `desk.pooled_calibration` (migration 0042, decision D-P: paper only): one digested
//! `calib-pd@1` result per strategy version and recorded symbol group. Nothing approves or scores a
//! pooled row; the worker writes it, the API may read it.
use crate::tx::Tx;
use crate::StorageError;
use domain::ids::ConnectionId;
use uuid::Uuid;

/// Stores `body` once per digest; `(id, created)`. `symbols` is the group, strictly ascending; the
/// table checks that it matches the body's `symbol` label.
pub async fn insert(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    symbols: &[String],
    body: &::calibration::CalibrationBody,
) -> Result<(Uuid, bool), StorageError> {
    let json = serde_json::to_value(body)
        .map_err(|e| StorageError::from(domain::error::DomainError::Invalid(e.to_string())))?;
    let created: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO desk.pooled_calibration (tenant_id, digest, label, connection_id, symbols,
            label_group, strategy_version_id, manifest_digest, method_version, data_to,
            model_support, valid_until, body)
         VALUES (desk.current_tenant(), $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
         ON CONFLICT (tenant_id, digest) DO NOTHING
         RETURNING calibration_id",
    )
    .bind(body.digest())
    .bind(body.label())
    .bind(connection.as_uuid())
    .bind(symbols)
    .bind(&body.symbol)
    .bind(&body.strategy_version_id)
    .bind(&body.manifest_digest)
    .bind(&body.method_version)
    .bind(body.data_to)
    .bind(body.model_support)
    .bind(body.valid_until)
    .bind(json)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(id) = created {
        return Ok((id, true));
    }
    let id: Uuid = sqlx::query_scalar(
        "SELECT calibration_id FROM desk.pooled_calibration
          WHERE tenant_id = desk.current_tenant() AND digest = $1",
    )
    .bind(body.digest())
    .fetch_one(&mut **tx)
    .await?;
    Ok((id, false))
}

/// Whether `version` has a pooled calibration valid beyond `after`.
pub async fn fresh(
    tx: &mut Tx<'_>,
    version: &str,
    after: chrono::DateTime<chrono::Utc>,
) -> Result<bool, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.pooled_calibration
          WHERE tenant_id = desk.current_tenant() AND strategy_version_id = $1
            AND valid_until > $2)",
    )
    .bind(version)
    .bind(after)
    .fetch_one(&mut **tx)
    .await?)
}
