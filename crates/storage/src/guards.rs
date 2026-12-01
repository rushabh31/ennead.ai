//! Automatic guards per account (`desk.account_guard`, migration 0010). No row means every guard
//! is on. Readers that cannot complete the read treat every guard as on.
//!
//! Where each guard is enforced:
//! * `daily_loss`, `stale_data`, `authority_expiry`: the T1 policy gates (`risk::policy`), through
//!   [`Guards::policy`] in `decisions::current_mandate`.
//! * `uncovered`: `positions::uncovered` opens the `uncovered_quantity` break as `critical` (which
//!   blocks new entries at T1 and at dispatch) while the guard is on, as `warning` otherwise;
//!   [`save`] moves breaks already open with the switch.
//! * `agent_timeout`: the account worker's research deadline (`settle::deadline`).
use crate::decisions::PrincipalCtx;
use crate::tx::{self, Tx};
use crate::StorageError;
use chrono::Utc;
use domain::enums::Environment;
use domain::error::{ApiError, ErrorCode};
use domain::ids::{AccountId, TenantId};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

/// The 422 message when a live account tries to switch off a locked guard.
pub const LIVE_LOCKED_MESSAGE: &str =
    "On a live account the daily-loss, stale-data, uncovered-shares and authority-expiry guards cannot be switched off.";

/// Body of `GET/PUT /v1/accounts/{accountId}/guards`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Guards {
    pub daily_loss: bool,
    pub stale_data: bool,
    pub agent_timeout: bool,
    pub uncovered: bool,
    pub authority_expiry: bool,
}

impl Default for Guards {
    fn default() -> Self {
        Self {
            daily_loss: true,
            stale_data: true,
            agent_timeout: true,
            uncovered: true,
            authority_expiry: true,
        }
    }
}

impl Guards {
    /// The guards the T1 policy gates read.
    pub fn policy(&self) -> risk::PolicyGuards {
        risk::PolicyGuards {
            daily_loss: self.daily_loss,
            stale_data: self.stale_data,
            authority_expiry: self.authority_expiry,
        }
    }

    /// Whether a live account may hold these switches. The daily-loss guard enforces the live
    /// daily ceiling of live-access step 3, so it is locked on too (R4-7).
    pub fn live_allowed(&self) -> bool {
        self.daily_loss && self.stale_data && self.uncovered && self.authority_expiry
    }

    fn off(&self) -> Vec<&'static str> {
        [
            (self.daily_loss, "daily loss"),
            (self.stale_data, "stale data"),
            (self.agent_timeout, "agent timeout"),
            (self.uncovered, "uncovered shares"),
            (self.authority_expiry, "authority expiry"),
        ]
        .into_iter()
        .filter(|(on, _)| !on)
        .map(|(_, name)| name)
        .collect()
    }
}

type Row = (bool, bool, bool, bool, bool);

fn from_row(r: Row) -> Guards {
    Guards {
        daily_loss: r.0,
        stale_data: r.1,
        agent_timeout: r.2,
        uncovered: r.3,
        authority_expiry: r.4,
    }
}

const SELECT: &str = "SELECT daily_loss, stale_data, agent_timeout, uncovered, authority_expiry
       FROM desk.account_guard
      WHERE tenant_id = desk.current_tenant() AND account_id = $1";

/// The environment of a visible account; a live row wins if the id exists in both.
async fn environment(tx: &mut Tx<'_>, account: AccountId) -> Result<Environment, StorageError> {
    let env: String = sqlx::query_scalar(
        "SELECT environment::text FROM desk.account
          WHERE tenant_id = desk.current_tenant() AND account_id = $1
          ORDER BY environment = 'live' DESC LIMIT 1",
    )
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("account"))?;
    Ok(env.parse()?)
}

/// The account's guards, all on without a row. Errors propagate: inside a transaction a failed
/// read aborts it, so the caller refuses (fails closed).
pub async fn current(tx: &mut Tx<'_>, account: AccountId) -> Result<Guards, StorageError> {
    let row: Option<Row> = sqlx::query_as(SELECT)
        .bind(account.as_uuid())
        .fetch_optional(&mut **tx)
        .await?;
    Ok(row.map(from_row).unwrap_or_default())
}

/// For readers outside a transaction (the account worker): any failure reads as all on.
pub async fn current_or_on(pool: &PgPool, tenant: TenantId, account: AccountId) -> Guards {
    let read = async {
        let mut t = tx::scoped_read(pool, tenant).await?;
        current(&mut t, account).await
    };
    match read.await {
        Ok(g) => g,
        Err(e) => {
            tracing::warn!(%account, error = %e, "guard read failed; every guard stays on");
            Guards::default()
        }
    }
}

/// `GET /v1/accounts/{accountId}/guards`.
pub async fn get(tx: &mut Tx<'_>, account: AccountId) -> Result<Guards, StorageError> {
    environment(tx, account).await?;
    current(tx, account).await
}

/// `PUT /v1/accounts/{accountId}/guards`: a full body. A live account keeps daily loss, stale
/// data, uncovered shares and authority expiry on (422). Logs a `Risk` activity when a switch changes.
pub async fn save(
    tx: &mut Tx<'_>,
    p: &PrincipalCtx,
    account: AccountId,
    g: Guards,
) -> Result<Guards, StorageError> {
    let env = environment(tx, account).await?;
    if env == Environment::Live && !g.live_allowed() {
        return Err(StorageError::Api(ApiError::new(
            ErrorCode::Validation,
            LIVE_LOCKED_MESSAGE,
        )));
    }
    let old = current(tx, account).await?;
    sqlx::query(
        "INSERT INTO desk.account_guard (tenant_id, account_id, environment, daily_loss,
           stale_data, agent_timeout, uncovered, authority_expiry, updated_by)
         VALUES ($1,$2,$3::desk.environment,$4,$5,$6,$7,$8,$9)
         ON CONFLICT (tenant_id, account_id) DO UPDATE SET
           daily_loss = excluded.daily_loss, stale_data = excluded.stale_data,
           agent_timeout = excluded.agent_timeout, uncovered = excluded.uncovered,
           authority_expiry = excluded.authority_expiry, updated_by = excluded.updated_by,
           updated_at = now()",
    )
    .bind(p.tenant.as_uuid())
    .bind(account.as_uuid())
    .bind(env.as_str())
    .bind(g.daily_loss)
    .bind(g.stale_data)
    .bind(g.agent_timeout)
    .bind(g.uncovered)
    .bind(g.authority_expiry)
    .bind(p.user.map(|u| u.as_uuid()))
    .execute(&mut **tx)
    .await?;
    if old.uncovered != g.uncovered {
        // Breaks already open follow the switch: critical blocks new entries, warning does not.
        sqlx::query(
            "UPDATE desk.reconciliation_break SET severity = $2
              WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND status = 'open'
                AND kind = 'uncovered_quantity'",
        )
        .bind(account.as_uuid())
        .bind(if g.uncovered { "critical" } else { "warning" })
        .execute(&mut **tx)
        .await?;
    }
    if old != g {
        let off = g.off();
        let message = if off.is_empty() {
            "Automatic guards updated: all on".to_string()
        } else {
            format!("Automatic guards updated: {} off", off.join(" off, "))
        };
        crate::activity::log(tx, p.tenant, "Risk", &message, Utc::now(), Some(env)).await?;
    }
    Ok(g)
}
