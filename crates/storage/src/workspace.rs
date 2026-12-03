//! Owner: task D. Workspace preferences, the activity log and the health probes.
use crate::tx::Tx;
use crate::StorageError;
use chrono::{DateTime, Utc};
use domain::enums::Environment;
use domain::enums::GatewayKind;
use domain::error::{ApiError, ErrorCode};
use domain::ids::{TenantId, UserId};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

/// The display name of the person behind a write, for activity rows; "the desk" when the
/// write has no user (a service or the worker).
pub async fn actor_name(tx: &mut Tx<'_>, user: Option<UserId>) -> Result<String, StorageError> {
    let Some(user) = user else {
        return Ok("the desk".into());
    };
    let name: Option<String> = sqlx::query_scalar(
        "SELECT display_name FROM desk.app_user
          WHERE tenant_id = desk.current_tenant() AND user_id = $1",
    )
    .bind(user.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    Ok(name.unwrap_or_else(|| "the desk".into()))
}

/// An activity row written by a person (`desk.activity.actor` = their display name), in the
/// caller's transaction. `activity::log` writes the system's rows.
pub async fn log_by(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    kind: &str,
    message: &str,
    env: Option<Environment>,
    actor: &str,
) -> Result<(), StorageError> {
    sqlx::query(
        "INSERT INTO desk.activity (tenant_id, occurred_at, kind, message, environment, actor)
         VALUES ($1, now(), $2, $3, $4::desk.environment, $5)",
    )
    .bind(tenant.as_uuid())
    .bind(kind)
    .bind(message)
    .bind(env.map(Environment::as_str))
    .bind(actor)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// "Paper" or "Live", as the Ennead activity log names a book.
pub fn book_label(env: Environment) -> &'static str {
    match env {
        Environment::Live => "Live",
        _ => "Paper",
    }
}

pub const TIMEZONES: [&str; 4] = ["UTC", "America/New_York", "Europe/London", "Asia/Kolkata"];
pub const DENSITIES: [&str; 2] = ["Comfortable", "Compact"];
pub const THEMES: [&str; 2] = ["light", "dark"];
const MAX_WATCHLIST: usize = 200;

/// OpenAPI `Preferences`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preferences {
    pub workspace_name: String,
    pub timezone: String,
    pub density: String,
    pub show_exposure_alerts: bool,
    pub watchlist: Vec<String>,
    /// 'light' (default) or 'dark'. A body without it means 'light' (the PUT is a full body).
    #[serde(default = "default_theme")]
    pub theme: String,
}

fn default_theme() -> String {
    THEMES[0].to_string()
}

fn invalid(message: &str) -> StorageError {
    StorageError::Api(ApiError::new(ErrorCode::Validation, message))
}

pub async fn preferences(tx: &mut Tx<'_>) -> Result<Preferences, StorageError> {
    let (workspace_name, timezone, density, show_exposure_alerts, watchlist, theme): (
        String,
        String,
        String,
        bool,
        Vec<String>,
        String,
    ) = sqlx::query_as(
        "SELECT workspace_name, timezone, density, show_exposure_alerts, watchlist, theme
           FROM desk.workspace_preferences WHERE tenant_id = desk.current_tenant()",
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("preferences"))?;
    Ok(Preferences {
        workspace_name,
        timezone,
        density,
        show_exposure_alerts,
        watchlist,
        theme,
    })
}

/// Saves the preferences. Writes activity unless only the watchlist changed.
pub async fn save_preferences(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    mut p: Preferences,
) -> Result<Preferences, StorageError> {
    p.workspace_name = p.workspace_name.trim().to_string();
    if p.workspace_name.is_empty() || p.workspace_name.chars().count() > 50 {
        return Err(invalid("Enter a workspace name."));
    }
    if !TIMEZONES.contains(&p.timezone.as_str()) || !DENSITIES.contains(&p.density.as_str()) {
        return Err(invalid("Choose a listed timezone and table density."));
    }
    if !THEMES.contains(&p.theme.as_str()) {
        return Err(invalid("Choose the light or dark theme."));
    }
    if p.watchlist.len() > MAX_WATCHLIST || p.watchlist.iter().any(|s| s.is_empty() || s.len() > 16)
    {
        return Err(invalid("The watchlist holds up to 200 symbols."));
    }
    let old = preferences(tx).await?;
    sqlx::query(
        "UPDATE desk.workspace_preferences
            SET workspace_name = $2, timezone = $3, density = $4, show_exposure_alerts = $5,
                watchlist = $6, theme = $7, updated_at = now()
          WHERE tenant_id = $1",
    )
    .bind(tenant.as_uuid())
    .bind(&p.workspace_name)
    .bind(&p.timezone)
    .bind(&p.density)
    .bind(p.show_exposure_alerts)
    .bind(&p.watchlist)
    .bind(&p.theme)
    .execute(&mut **tx)
    .await?;
    let only_watchlist = old.watchlist != p.watchlist
        && old
            == Preferences {
                watchlist: old.watchlist.clone(),
                ..p.clone()
            };
    if !only_watchlist {
        crate::activity::log(
            tx,
            tenant,
            "Workspace",
            "Workspace preferences updated",
            Utc::now(),
            None,
        )
        .await?;
    }
    Ok(p)
}

/// OpenAPI `ActivityItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActivityItem {
    pub time: DateTime<Utc>,
    pub kind: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivityPage {
    pub items: Vec<ActivityItem>,
    pub next_cursor: Option<String>,
    /// Every activity row of the workspace.
    pub total: i64,
}

/// Newest first. `limit = None` returns everything (export).
async fn activity_rows(
    tx: &mut Tx<'_>,
    before: Option<i64>,
    limit: Option<i64>,
) -> Result<Vec<(i64, ActivityItem)>, StorageError> {
    let rows: Vec<(i64, DateTime<Utc>, String, String)> = sqlx::query_as(
        "SELECT a.activity_id, a.occurred_at, a.kind, a.message FROM desk.activity a
          WHERE a.tenant_id = desk.current_tenant()
            AND ($1::bigint IS NULL OR (a.occurred_at, a.activity_id) <
                 (SELECT c.occurred_at, c.activity_id FROM desk.activity c
                   WHERE c.tenant_id = desk.current_tenant() AND c.activity_id = $1))
          ORDER BY a.occurred_at DESC, a.activity_id DESC LIMIT $2",
    )
    .bind(before)
    .bind(limit)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, time, kind, message)| {
            (
                id,
                ActivityItem {
                    time,
                    kind,
                    message,
                },
            )
        })
        .collect())
}

pub async fn activity_page(
    tx: &mut Tx<'_>,
    cursor: Option<&str>,
    limit: i64,
) -> Result<ActivityPage, StorageError> {
    let before = cursor
        .map(|c| c.parse::<i64>().map_err(|_| invalid("Invalid cursor.")))
        .transpose()?;
    let mut rows = activity_rows(tx, before, Some(limit + 1)).await?;
    let more = rows.len() as i64 > limit;
    rows.truncate(limit as usize);
    let next_cursor = rows.last().filter(|_| more).map(|(id, _)| id.to_string());
    let total: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM desk.activity WHERE tenant_id = desk.current_tenant()",
    )
    .fetch_one(&mut **tx)
    .await?;
    Ok(ActivityPage {
        items: rows.into_iter().map(|(_, item)| item).collect(),
        next_cursor,
        total,
    })
}

pub async fn activity_export(tx: &mut Tx<'_>) -> Result<Vec<ActivityItem>, StorageError> {
    Ok(activity_rows(tx, None, None)
        .await?
        .into_iter()
        .map(|(_, item)| item)
        .collect())
}

#[derive(Debug, Clone, Copy)]
pub struct SchemaState {
    pub version: i64,
    pub migrations_applied: bool,
}

/// Reads `_sqlx_migrations` (granted to `desk_api` by migration 0007). A database that refuses
/// the read has not had that migration, so it is not at the version this binary expects.
pub async fn schema_state(pool: &PgPool) -> Result<SchemaState, StorageError> {
    let embedded = crate::MIGRATOR
        .iter()
        .map(|m| m.version)
        .max()
        .unwrap_or_default();
    let recorded: Result<Option<i64>, sqlx::Error> =
        sqlx::query_scalar("SELECT max(version) FROM public._sqlx_migrations WHERE success")
            .fetch_one(pool)
            .await;
    match recorded {
        Ok(version) => {
            let version = version.unwrap_or_default();
            Ok(SchemaState {
                version,
                migrations_applied: version >= embedded,
            })
        }
        Err(e)
            if e.as_database_error()
                .and_then(|d| d.code())
                .is_some_and(|c| c == "42501") =>
        {
            Ok(SchemaState {
                version: 0,
                migrations_applied: false,
            })
        }
        Err(e) => Err(e.into()),
    }
}

/// Database clock minus `now`, in milliseconds (absolute value).
pub async fn time_skew_ms(pool: &PgPool, now: DateTime<Utc>) -> Result<i64, StorageError> {
    let db: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(pool)
        .await?;
    Ok((db - now).num_milliseconds().abs())
}

/// Writer epoch of the paper account and the newest writer lease expiry of the tenant.
/// Where the workspace's paper account routes its orders (SC-3), whether or not a worker holds it.
pub async fn paper_routing(tx: &mut Tx<'_>) -> Result<Option<GatewayKind>, StorageError> {
    let account: Option<uuid::Uuid> = sqlx::query_scalar(
        "SELECT account_id FROM desk.account
          WHERE tenant_id = desk.current_tenant() AND environment = 'paper' AND account_kind = 'standard'
          ORDER BY created_at, account_id LIMIT 1",
    )
    .fetch_optional(&mut **tx)
    .await?;
    match account {
        Some(a) => Ok(Some(
            crate::connections::gateway_for_account(
                tx,
                domain::ids::AccountId::from_uuid(a),
                Environment::Paper,
            )
            .await?,
        )),
        None => Ok(None),
    }
}

pub async fn writer_state(tx: &mut Tx<'_>) -> Result<(i64, Option<DateTime<Utc>>), StorageError> {
    let epoch: Option<i64> = sqlx::query_scalar(
        "SELECT writer_epoch FROM desk.account
          WHERE tenant_id = desk.current_tenant() AND environment = 'paper' AND account_kind = 'standard'
          ORDER BY created_at, account_id LIMIT 1",
    )
    .fetch_optional(&mut **tx)
    .await?;
    let lease: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT max(lease_expires_at) FROM desk.account_writer_lease
          WHERE tenant_id = desk.current_tenant()",
    )
    .fetch_one(&mut **tx)
    .await?;
    Ok((epoch.unwrap_or_default(), lease))
}
