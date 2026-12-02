//! Owner: task B1. The account writer lease: `account.writer_epoch` is the fencing token.
use crate::tx::{self, Tx};
use crate::StorageError;
use domain::enums::{Environment, GatewayKind};
use domain::ids::{AccountId, TenantId};
use futures::FutureExt;
use sqlx::PgPool;

const LEASE_SECS: i32 = 30;

/// The result of asking for the writer lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Acquire {
    /// The new epoch.
    Acquired(i64),
    /// Another worker holds an unexpired lease; nothing was changed.
    Busy {
        owner: String,
        expires_at: chrono::DateTime<chrono::Utc>,
    },
}

/// Takes over the account when its lease is free, expired or already `worker_id`'s, and records the
/// gateway that worker serves.
pub async fn try_acquire(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    worker_id: &str,
    gateway: GatewayKind,
) -> Result<Acquire, StorageError> {
    take(pool, tenant, account, env, worker_id, Some(gateway)).await
}

/// `try_acquire` for callers that serve no particular gateway; a busy lease is a conflict.
pub async fn acquire(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    worker_id: &str,
) -> Result<i64, StorageError> {
    match take(pool, tenant, account, env, worker_id, None).await? {
        Acquire::Acquired(epoch) => Ok(epoch),
        Acquire::Busy { .. } => Err(StorageError::Conflict("writer lease busy".into())),
    }
}

/// Takes over the account: bumps `writer_epoch`, which fences every earlier owner.
async fn take(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    worker_id: &str,
    gateway: Option<GatewayKind>,
) -> Result<Acquire, StorageError> {
    let worker = worker_id.to_owned();
    tx::with_retry(pool, tenant, move |tx| {
        let worker = worker.clone();
        async move {
            // The account row serializes takeovers, also before any lease row exists.
            sqlx::query(
                "SELECT 1 FROM desk.account
                  WHERE tenant_id = $1 AND account_id = $2 AND environment = $3::desk.environment
                    FOR UPDATE",
            )
            .bind(tenant.as_uuid())
            .bind(account.as_uuid())
            .bind(env.as_str())
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(StorageError::NotFound("account"))?;
            let holder: Option<(String, chrono::DateTime<chrono::Utc>)> = sqlx::query_as(
                "SELECT owner_id, lease_expires_at FROM desk.account_writer_lease
                  WHERE tenant_id = $1 AND account_id = $2 AND environment = $3::desk.environment
                    AND owner_id <> $4 AND lease_expires_at >= clock_timestamp()",
            )
            .bind(tenant.as_uuid())
            .bind(account.as_uuid())
            .bind(env.as_str())
            .bind(&worker)
            .fetch_optional(&mut **tx)
            .await?;
            if let Some((owner, expires_at)) = holder {
                return Ok(Acquire::Busy { owner, expires_at });
            }
            let epoch: i64 = sqlx::query_scalar(
                "UPDATE desk.account SET writer_epoch = writer_epoch + 1
                  WHERE tenant_id = $1 AND account_id = $2 AND environment = $3::desk.environment
                 RETURNING writer_epoch",
            )
            .bind(tenant.as_uuid())
            .bind(account.as_uuid())
            .bind(env.as_str())
            .fetch_one(&mut **tx)
            .await?;
            sqlx::query(
                "INSERT INTO desk.account_writer_lease
                   (tenant_id, account_id, environment, writer_epoch, owner_id, lease_expires_at,
                    gateway)
                 VALUES ($1,$2,$3::desk.environment,$4,$5,
                    clock_timestamp() + make_interval(secs => $6), $7)
                 ON CONFLICT (tenant_id, account_id, environment) DO UPDATE
                   SET writer_epoch = excluded.writer_epoch, owner_id = excluded.owner_id,
                       lease_expires_at = excluded.lease_expires_at, gateway = excluded.gateway",
            )
            .bind(tenant.as_uuid())
            .bind(account.as_uuid())
            .bind(env.as_str())
            .bind(epoch)
            .bind(&worker)
            .bind(f64::from(LEASE_SECS))
            .bind(gateway.map(GatewayKind::as_str))
            .execute(&mut **tx)
            .await?;
            Ok(Acquire::Acquired(epoch))
        }
        .boxed()
    })
    .await
}

/// Extends the lease of the current writer. `Fenced` when `epoch` is no longer the account's
/// writer epoch or the lease belongs to another worker: a replaced writer cannot renew.
pub async fn renew(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    epoch: i64,
    worker_id: &str,
) -> Result<(), StorageError> {
    let worker = worker_id.to_owned();
    tx::with_retry(pool, tenant, move |tx| {
        let worker = worker.clone();
        async move {
            check(tx, account, epoch).await?;
            let renewed = sqlx::query(
                "UPDATE desk.account_writer_lease
                    SET lease_expires_at = clock_timestamp() + make_interval(secs => $6)
                  WHERE tenant_id = $1 AND account_id = $2 AND environment = $3::desk.environment
                    AND writer_epoch = $4 AND owner_id = $5",
            )
            .bind(tenant.as_uuid())
            .bind(account.as_uuid())
            .bind(env.as_str())
            .bind(epoch)
            .bind(&worker)
            .bind(f64::from(LEASE_SECS))
            .execute(&mut **tx)
            .await?;
            if renewed.rows_affected() == 1 {
                Ok(())
            } else {
                Err(StorageError::Fenced)
            }
        }
        .boxed()
    })
    .await
}

/// Standard accounts of the tenant that some worker has held a lease on. A restarted worker takes
/// them over, so that idle accounts keep a live writer.
pub async fn leased_accounts(
    pool: &PgPool,
    tenant: TenantId,
) -> Result<Vec<(AccountId, Environment)>, StorageError> {
    let mut tx = tx::scoped_read(pool, tenant).await?;
    let rows: Vec<(uuid::Uuid, String)> = sqlx::query_as(
        "SELECT l.account_id, l.environment::text FROM desk.account_writer_lease l
           JOIN desk.account a USING (tenant_id, account_id, environment)
          WHERE l.tenant_id = desk.current_tenant() AND a.account_kind = 'standard'
          ORDER BY l.account_id",
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    rows.into_iter()
        .map(|(id, env)| Ok((AccountId::from_uuid(id), env.parse()?)))
        .collect()
}

/// Locks the account row and fails with `Fenced` unless `epoch` is still the writer epoch.
pub async fn check(tx: &mut Tx<'_>, account: AccountId, epoch: i64) -> Result<(), StorageError> {
    let current: i64 = sqlx::query_scalar(
        "SELECT writer_epoch FROM desk.account
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 FOR UPDATE",
    )
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("account"))?;
    if current == epoch {
        Ok(())
    } else {
        Err(StorageError::Fenced)
    }
}

/// `check` in its own transaction.
pub async fn verify(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    epoch: i64,
) -> Result<(), StorageError> {
    tx::with_retry(pool, tenant, move |tx| {
        async move { check(tx, account, epoch).await }.boxed()
    })
    .await
}

/// Lease time a send needs beyond its deadline (design M4: send only with at least the command
/// deadline plus this much lease left; otherwise the send waits for the next renew).
pub const SEND_MARGIN: std::time::Duration = std::time::Duration::from_secs(5);

/// How long `worker_id`'s lease at `epoch` has left, read against the database clock. `Fenced`
/// when the epoch or owner no longer match (or there is no lease). An expired lease that still
/// carries the right epoch and owner has nothing left (zero). A read error propagates: the caller
/// treats an error as no lease left and waits (fail closed).
pub async fn remaining(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    epoch: i64,
    worker_id: &str,
) -> Result<std::time::Duration, StorageError> {
    let mut tx = tx::scoped_read(pool, tenant).await?;
    let row: Option<(i64, String, f64, i64)> = sqlx::query_as(
        "SELECT l.writer_epoch, l.owner_id,
                EXTRACT(EPOCH FROM (l.lease_expires_at - clock_timestamp()))::float8,
                a.writer_epoch
           FROM desk.account_writer_lease l
           JOIN desk.account a USING (tenant_id, account_id, environment)
          WHERE l.tenant_id = desk.current_tenant() AND l.account_id = $1
            AND l.environment = $2::desk.environment",
    )
    .bind(account.as_uuid())
    .bind(env.as_str())
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    match row {
        Some((lease_epoch, owner, secs, account_epoch))
            if lease_epoch == epoch && account_epoch == epoch && owner == worker_id =>
        {
            Ok(std::time::Duration::from_secs_f64(secs.max(0.0)))
        }
        _ => Err(StorageError::Fenced),
    }
}

/// Whether a lease with `remaining` left may carry a send whose command deadline is `deadline`
/// (design M4): at least the deadline plus [`SEND_MARGIN`]. Otherwise the send waits for the next
/// renew, entries and exits alike.
pub fn long_enough(remaining: std::time::Duration, deadline: std::time::Duration) -> bool {
    remaining >= deadline + SEND_MARGIN
}

/// The live account's writer-lease expiry, `None` when no worker ever held one (desk-api health).
pub async fn live_expiry(
    tx: &mut Tx<'_>,
    account: AccountId,
) -> Result<Option<chrono::DateTime<chrono::Utc>>, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT lease_expires_at FROM desk.account_writer_lease
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND environment = 'live'",
    )
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?)
}

/// One live writer lease as the live worker's healthcheck reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveLease {
    pub owner: String,
    /// Unexpired against the database clock.
    pub held: bool,
    /// The account has a position episode that is not closed.
    pub exposed: bool,
}

/// Every live writer lease of the tenant, judged against the database clock.
pub async fn live_leases(pool: &PgPool, tenant: TenantId) -> Result<Vec<LiveLease>, StorageError> {
    let mut tx = tx::scoped_read(pool, tenant).await?;
    let rows: Vec<(String, bool, bool)> = sqlx::query_as(
        "SELECT l.owner_id, l.lease_expires_at > clock_timestamp(),
                EXISTS (SELECT 1 FROM desk.position_episode e
                         WHERE e.tenant_id = l.tenant_id AND e.account_id = l.account_id
                           AND e.environment = 'live' AND e.state <> 'closed')
           FROM desk.account_writer_lease l
          WHERE l.tenant_id = desk.current_tenant() AND l.environment = 'live'",
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(|(owner, held, exposed)| LiveLease {
            owner,
            held,
            exposed,
        })
        .collect())
}
