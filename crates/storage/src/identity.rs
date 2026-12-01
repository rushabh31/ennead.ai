//! Owner: task D. Setup-token exchange, session revocation and the principal profile.
use crate::tx::{self, Tx};
use crate::StorageError;
use chrono::{DateTime, Duration, Utc};
use domain::digest::sha256_hex;
use domain::enums::Environment;
use domain::ids::{AccountId, TenantId, UserId};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

pub const SESSION_TTL_HOURS: i64 = 12;

/// A freshly created session. `token` is the raw value; only its sha256 is stored.
pub struct NewSession {
    pub token: String,
    pub tenant: TenantId,
    pub user: UserId,
    pub expires_at: DateTime<Utc>,
}

/// Consumes a one-use setup token and creates a 12 h session with the member's scopes, in one
/// transaction. `None` for an unknown, used or expired token.
pub async fn exchange_setup_token(
    pool: &PgPool,
    raw_token: &str,
) -> Result<Option<NewSession>, StorageError> {
    let mut t = pool.begin().await?;
    let owner: Option<(Uuid, Uuid)> =
        sqlx::query_as("SELECT tenant_id, user_id FROM desk.consume_setup_token($1)")
            .bind(sha256_hex(raw_token.as_bytes()))
            .fetch_optional(&mut *t)
            .await?;
    let Some((tenant, user)) = owner else {
        return Ok(None);
    };
    sqlx::query("SELECT set_config('desk.tenant_id', $1, true)")
        .bind(tenant.to_string())
        .execute(&mut *t)
        .await?;
    let scopes: Vec<String> = sqlx::query_scalar(
        "SELECT scopes FROM desk.membership WHERE tenant_id = $1 AND user_id = $2",
    )
    .bind(tenant)
    .bind(user)
    .fetch_optional(&mut *t)
    .await?
    .ok_or(StorageError::NotFound("membership"))?;
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let expires_at = Utc::now() + Duration::hours(SESSION_TTL_HOURS);
    sqlx::query(
        "INSERT INTO desk.session (token_sha256, tenant_id, user_id, scopes, expires_at)
         VALUES ($1,$2,$3,$4,$5)",
    )
    .bind(sha256_hex(token.as_bytes()))
    .bind(tenant)
    .bind(user)
    .bind(scopes)
    .bind(expires_at)
    .execute(&mut *t)
    .await?;
    t.commit().await?;
    Ok(Some(NewSession {
        token,
        tenant: TenantId::from_uuid(tenant),
        user: UserId::from_uuid(user),
        expires_at,
    }))
}

pub async fn revoke_session(
    pool: &PgPool,
    tenant: TenantId,
    raw_token: &str,
) -> Result<(), StorageError> {
    let mut t = tx::scoped(pool, tenant).await?;
    sqlx::query(
        "UPDATE desk.session SET revoked_at = now()
          WHERE tenant_id = $1 AND token_sha256 = $2 AND revoked_at IS NULL",
    )
    .bind(tenant.as_uuid())
    .bind(sha256_hex(raw_token.as_bytes()))
    .execute(&mut *t)
    .await?;
    t.commit().await?;
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeUserDto {
    pub user_id: UserId,
    pub display_name: String,
    pub initials: String,
    pub role: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeAccountDto {
    pub account_id: AccountId,
    pub environment: Environment,
    pub display_name: String,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
    /// Both books are readable by the UI; `enabled` stays the live-entry flag.
    pub readable: bool,
}

/// OpenAPI `Me`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeDto {
    pub user: MeUserDto,
    pub tenant_id: TenantId,
    pub workspace_name: String,
    pub scopes: Vec<String>,
    pub accounts: Vec<MeAccountDto>,
}

/// Evaluation accounts are internal and never listed.
pub async fn me(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    user: UserId,
    scopes: Vec<String>,
) -> Result<MeDto, StorageError> {
    let (display_name, initials, role, workspace_name): (String, String, String, String) =
        sqlx::query_as(
            "SELECT u.display_name, u.initials, m.role, COALESCE(p.workspace_name, t.name)
               FROM desk.app_user u
               JOIN desk.membership m USING (tenant_id, user_id)
               JOIN desk.tenant t USING (tenant_id)
               LEFT JOIN desk.workspace_preferences p USING (tenant_id)
              WHERE u.tenant_id = $1 AND u.user_id = $2",
        )
        .bind(tenant.as_uuid())
        .bind(user.as_uuid())
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(StorageError::NotFound("user"))?;
    let rows: Vec<(Uuid, String, String, bool, Option<String>)> = sqlx::query_as(
        "SELECT account_id, environment::text, display_name, entry_enabled, live_disabled_reason
           FROM desk.account a
          WHERE tenant_id = $1 AND account_kind = 'standard'
          ORDER BY a.environment, created_at, account_id",
    )
    .bind(tenant.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    let accounts = rows
        .into_iter()
        .map(|(id, env, display_name, enabled, disabled_reason)| {
            Ok(MeAccountDto {
                account_id: AccountId::from_uuid(id),
                environment: env.parse()?,
                display_name,
                enabled,
                disabled_reason,
                readable: true,
            })
        })
        .collect::<Result<_, StorageError>>()?;
    Ok(MeDto {
        user: MeUserDto {
            user_id: user,
            display_name,
            initials,
            role,
        },
        tenant_id: tenant,
        workspace_name,
        scopes,
        accounts,
    })
}

/// The environment of a visible (standard) account; `NotFound` otherwise, including for
/// evaluation accounts and other tenants' accounts.
pub async fn visible_account(
    tx: &mut Tx<'_>,
    account: AccountId,
) -> Result<Environment, StorageError> {
    let env: String = sqlx::query_scalar(
        "SELECT environment::text FROM desk.account
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND account_kind = 'standard'",
    )
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("account"))?;
    Ok(env.parse()?)
}
