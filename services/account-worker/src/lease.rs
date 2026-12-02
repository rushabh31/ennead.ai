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

/// When this process last renewed each lease it holds (the heartbeat in `renew_leases`, a renewal
/// before a send, or a renewal inside drain). Process-wide: one worker process, one writer.
static RENEWED: std::sync::Mutex<Option<std::collections::HashMap<AccountId, std::time::Instant>>> =
    std::sync::Mutex::new(None);

/// Records that the lease of `account` was just renewed.
pub(crate) fn note_renewed(account: AccountId) {
    let mut renewed = RENEWED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    renewed
        .get_or_insert_with(Default::default)
        .insert(account, std::time::Instant::now());
}

/// How long ago this process renewed the lease of `account`; `None` when it never did.
pub(crate) fn since_renewed(account: AccountId) -> Option<std::time::Duration> {
    let renewed = RENEWED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    renewed
        .as_ref()
        .and_then(|m| m.get(&account))
        .map(std::time::Instant::elapsed)
}

/// How long a drain goes between renewals of the lease it sends under: a third of the lease
/// lifetime, as the heartbeat does, so two renewals may fail before the lease lapses.
pub(crate) const DRAIN_RENEW_EVERY: std::time::Duration = std::time::Duration::from_secs(10);

/// Renews the lease inside a drain when it was last renewed [`DRAIN_RENEW_EVERY`] ago or never
/// (a drain of many commands, each with a 10 s deadline, outlasts a 30 s lease otherwise).
/// `Err(Fenced)` when another writer holds the account; any other failure is logged and returns
/// `Ok(())` (the send-time runway check decides whether a command may still go).
pub(crate) async fn renew_in_drain(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    epoch: i64,
    worker_id: &str,
) -> Result<(), StorageError> {
    if since_renewed(account).is_some_and(|d| d < DRAIN_RENEW_EVERY) {
        return Ok(());
    }
    match renew(pool, tenant, account, env, epoch, worker_id).await {
        Ok(()) => {
            note_renewed(account);
            Ok(())
        }
        Err(StorageError::Fenced) => Err(StorageError::Fenced),
        Err(error) => {
            tracing::error!(%error, %account, "lease renewal inside drain failed");
            Ok(())
        }
    }
}
