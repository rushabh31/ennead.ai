//! Owner: task B1. Writer lease.
use domain::enums::{Environment, GatewayKind};
use domain::ids::{AccountId, TenantId};
use sqlx::PgPool;
pub use storage::lease::Acquire;
use storage::StorageError;

/// Takes the lease if it is free, expired or already this worker's.
pub async fn try_acquire(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    worker_id: &str,
    gateway: GatewayKind,
) -> Result<Acquire, StorageError> {
    storage::lease::try_acquire(pool, tenant, account, env, worker_id, gateway).await
}

/// Returns the new epoch: bumps `account.writer_epoch`, fencing the previous owner. A conflict
/// while another worker holds an unexpired lease.
pub async fn acquire(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    worker_id: &str,
) -> Result<i64, StorageError> {
    storage::lease::acquire(pool, tenant, account, env, worker_id).await
}

/// Extends a held lease; `Fenced` once another writer has taken the account.
pub async fn renew(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    epoch: i64,
    worker_id: &str,
) -> Result<(), StorageError> {
    storage::lease::renew(pool, tenant, account, env, epoch, worker_id).await
}
