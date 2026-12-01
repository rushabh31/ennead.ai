//! Tenant-scoped transactions (RLS reads `desk.tenant_id`).
use crate::StorageError;
use domain::ids::TenantId;
use futures::future::BoxFuture;
use sqlx::PgPool;
use std::time::Duration;

pub type Tx<'a> = sqlx::Transaction<'a, sqlx::Postgres>;

const MAX_RETRIES: u32 = 5;

async fn open(
    pool: &PgPool,
    tenant: TenantId,
    isolation: &'static str,
) -> Result<Tx<'static>, StorageError> {
    let mut tx = pool.begin().await?;
    sqlx::query(isolation).execute(&mut *tx).await?;
    sqlx::query("SELECT set_config('desk.tenant_id', $1, true)")
        .bind(tenant.to_string())
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

/// SERIALIZABLE, scoped to `tenant`.
pub async fn scoped(pool: &PgPool, tenant: TenantId) -> Result<Tx<'static>, StorageError> {
    open(pool, tenant, "SET TRANSACTION ISOLATION LEVEL SERIALIZABLE").await
}

/// READ COMMITTED variant for read-only projections.
pub async fn scoped_read(pool: &PgPool, tenant: TenantId) -> Result<Tx<'static>, StorageError> {
    open(
        pool,
        tenant,
        "SET TRANSACTION ISOLATION LEVEL READ COMMITTED",
    )
    .await
}

/// REPEATABLE READ, read only: one consistent snapshot across several reads.
pub async fn scoped_snapshot(pool: &PgPool, tenant: TenantId) -> Result<Tx<'static>, StorageError> {
    open(
        pool,
        tenant,
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY",
    )
    .await
}

/// Runs `f` in a scoped transaction and commits. Serialization failures and deadlocks are retried
/// up to 5 times with 10*2^n ms plus jitter; `f` must re-read everything it checks.
pub async fn with_retry<T, F>(pool: &PgPool, tenant: TenantId, mut f: F) -> Result<T, StorageError>
where
    F: for<'c> FnMut(&'c mut Tx<'static>) -> BoxFuture<'c, Result<T, StorageError>> + Send,
    T: Send,
{
    let mut retry = 0;
    loop {
        let attempt = async {
            let mut tx = scoped(pool, tenant).await?;
            match f(&mut tx).await {
                Ok(v) => {
                    tx.commit().await?;
                    Ok(v)
                }
                Err(e) => {
                    // The original error matters more than a failed rollback.
                    let _ = tx.rollback().await;
                    Err(e)
                }
            }
        };
        match attempt.await {
            Err(StorageError::Retryable(_)) if retry < MAX_RETRIES => {
                let base = 10u64 << retry;
                let jitter = u64::from(uuid::Uuid::new_v4().as_bytes()[0]) % 10;
                tokio::time::sleep(Duration::from_millis(base + jitter)).await;
                retry += 1;
            }
            other => return other,
        }
    }
}
