//! Owner: task FIX-APPROVE. A person's approval of a strategy version for live entries (0018).
//!
//! Strategy versions are global reference data loaded from manifests and read-only to the app
//! roles, and every market manifest ships `draft` / `unreviewed`, which the R3-6 live gate refuses.
//! A signed-in person of the tenant may approve a version for that tenant's live entries by typing
//! `APPROVE <strategy_version_id>`; the approval records the version's `content_digest` at that
//! moment, and a changed digest voids it. A later `withdraw` ends it. The log is append-only.
//!
//! Approval alone never unlocks live and never sends an order: the live gate and T1 still require
//! the operator flag, the five steps and GO LIVE, unexpired authority and the Alpaca live
//! connection. Failing closed: a missing or unreadable approval reads as "not approved".
use crate::tx::{self, Tx};
use crate::StorageError;
use chrono::{DateTime, Utc};
use domain::enums::Environment;
use domain::error::{ApiError, ErrorCode};
use domain::ids::{TenantId, UserId};
use futures::FutureExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// Prefix of the phrase a person types to approve a version: `APPROVE <strategy_version_id>`.
pub const APPROVE_PREFIX: &str = "APPROVE ";

/// The exact phrase that approves `strategy_version_id`.
pub fn approve_phrase(strategy_version_id: &str) -> String {
    format!("{APPROVE_PREFIX}{strategy_version_id}")
}

/// Idempotency scopes of the two writes.
pub const APPROVE_SCOPE: &str = "approveStrategyVersion";
pub const WITHDRAW_SCOPE: &str = "withdrawStrategyVersion";

/// 409 of an approval whose reviewed digest is no longer the version's digest.
pub const DIGEST_CHANGED: &str =
    "This strategy version changed since you reviewed it. Review it again before approving.";
/// 409 of an approval of a quarantined version.
pub const QUARANTINED: &str = "A quarantined strategy version cannot be approved for live entries.";

/// The tenant's latest approval event of a version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalEvent {
    /// `approve` or `withdraw`.
    pub action: String,
    /// The version's `content_digest` when the event was recorded.
    pub manifest_digest: String,
    pub actor_user_id: Uuid,
    pub actor_name: Option<String>,
    pub note: Option<String>,
    pub occurred_at: DateTime<Utc>,
    /// Whether `manifest_digest` is still the version's digest.
    pub current: bool,
}

/// One strategy version with its approval state for this tenant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StrategyApprovalView {
    pub strategy_version_id: String,
    pub name: String,
    pub version: i32,
    pub semver: String,
    /// Manifest status (`draft` .. `approved`, `quarantined`).
    pub status: String,
    /// Manifest reviewer (`unreviewed` when nobody reviewed it).
    pub reviewer: Option<String>,
    pub content_digest: String,
    /// Run sources the version serves (`fixture`, `market`).
    pub run_sources: Vec<String>,
    /// The manifest itself is approved and reviewed (no person's approval needed).
    pub manifest_approved: bool,
    pub approval: Option<ApprovalEvent>,
    /// Live entries of this version pass the strategy check (all other live conditions still
    /// apply).
    pub live_eligible: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StrategyApprovalList {
    pub items: Vec<StrategyApprovalView>,
}

/// Body of an approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApproveStrategyInput {
    /// Must be exactly `APPROVE <strategy_version_id>`.
    pub confirm: String,
    /// The digest the person reviewed (required, V-8); refused 409 when it is not the version's
    /// digest now.
    pub content_digest: String,
    pub note: Option<String>,
}

fn api(code: ErrorCode, message: impl Into<String>) -> StorageError {
    StorageError::Api(ApiError::new(code, message))
}

/// Whether this tenant's latest approval event of `strategy_version_id` is an `approve` recorded
/// at `current_digest`, for a version that is not quarantined. Reads through RLS
/// (`desk.current_tenant()`), so another tenant's approval never counts.
pub async fn tenant_approved(
    tx: &mut Tx<'_>,
    strategy_version_id: &str,
    status: &str,
    current_digest: &str,
) -> Result<bool, StorageError> {
    if status == "quarantined" {
        return Ok(false);
    }
    let latest: Option<(String, String)> = sqlx::query_as(
        "SELECT action, manifest_digest FROM desk.strategy_approval
          WHERE tenant_id = desk.current_tenant() AND strategy_version_id = $1
          ORDER BY seq DESC LIMIT 1",
    )
    .bind(strategy_version_id)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(matches!(latest, Some((action, digest)) if action == "approve" && digest == current_digest))
}

const SELECT_VIEW: &str = "
    SELECT s.strategy_version_id, s.name, s.version, s.semver, s.status,
           s.manifest->>'reviewer' AS reviewer, s.content_digest,
           COALESCE(s.manifest->'run_sources', '[\"fixture\"]'::jsonb) AS run_sources,
           a.action, a.manifest_digest, a.actor_user_id, u.display_name, a.note, a.occurred_at
      FROM desk.strategy_version s
      LEFT JOIN LATERAL (
            SELECT x.tenant_id, x.action, x.manifest_digest, x.actor_user_id, x.note,
                   x.occurred_at
              FROM desk.strategy_approval x
             WHERE x.tenant_id = desk.current_tenant()
               AND x.strategy_version_id = s.strategy_version_id
             ORDER BY x.seq DESC LIMIT 1) a ON true
      LEFT JOIN desk.app_user u ON u.tenant_id = a.tenant_id AND u.user_id = a.actor_user_id";

/// Whether live entries of a version pass the strategy check (all other live conditions still
/// apply): approved by its manifest or by a person of this tenant, and a version that serves the
/// `market` run source. A fixture-only version is never live whatever its review state, as
/// `live_access::check_strategy` has it (LS2-8).
pub fn eligible(manifest_approved: bool, approved_here: bool, run_sources: &[String]) -> bool {
    (manifest_approved || approved_here) && run_sources.iter().any(|s| s == "market")
}

fn view_of(row: &PgRow) -> Result<StrategyApprovalView, StorageError> {
    let status: String = row.try_get("status")?;
    let reviewer: Option<String> = row.try_get("reviewer")?;
    let digest: String = row.try_get("content_digest")?;
    let sources: serde_json::Value = row.try_get("run_sources")?;
    let run_sources: Vec<String> = sources
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|s| s.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let action: Option<String> = row.try_get("action")?;
    let approval = match action {
        None => None,
        Some(action) => {
            let manifest_digest: String = row.try_get("manifest_digest")?;
            Some(ApprovalEvent {
                current: manifest_digest == digest,
                action,
                manifest_digest,
                actor_user_id: row.try_get("actor_user_id")?,
                actor_name: row.try_get("display_name")?,
                note: row.try_get("note")?,
                occurred_at: row.try_get("occurred_at")?,
            })
        }
    };
    let manifest_approved =
        crate::live_access::strategy_live_approved(Some((status.as_str(), reviewer.as_deref())));
    let approved_here = status != "quarantined"
        && approval
            .as_ref()
            .is_some_and(|a| a.action == "approve" && a.current);
    Ok(StrategyApprovalView {
        strategy_version_id: row.try_get("strategy_version_id")?,
        name: row.try_get("name")?,
        version: row.try_get("version")?,
        semver: row.try_get("semver")?,
        live_eligible: eligible(manifest_approved, approved_here, &run_sources),
        manifest_approved,
        status,
        reviewer,
        content_digest: digest,
        run_sources,
        approval,
    })
}

async fn view_in_tx(
    tx: &mut Tx<'_>,
    strategy_version_id: &str,
) -> Result<StrategyApprovalView, StorageError> {
    let row = sqlx::query(&format!("{SELECT_VIEW} WHERE s.strategy_version_id = $1"))
        .bind(strategy_version_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| api(ErrorCode::NotFound, "Strategy version not found."))?;
    view_of(&row)
}

/// `GET /v1/strategy-approvals`: every strategy version with this tenant's approval state.
pub async fn list(pool: &PgPool, tenant: TenantId) -> Result<StrategyApprovalList, StorageError> {
    let mut t = tx::scoped_read(pool, tenant).await?;
    let rows = sqlx::query(&format!("{SELECT_VIEW} ORDER BY s.strategy_version_id"))
        .fetch_all(&mut *t)
        .await?;
    t.commit().await?;
    let items = rows.iter().map(view_of).collect::<Result<_, _>>()?;
    Ok(StrategyApprovalList { items })
}

/// The acting user must be a person of this tenant: a service token or a worker has none.
async fn human(tx: &mut Tx<'_>, user: UserId) -> Result<(), StorageError> {
    let known: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.app_user
          WHERE tenant_id = desk.current_tenant() AND user_id = $1)",
    )
    .bind(user.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    if known {
        Ok(())
    } else {
        Err(api(
            ErrorCode::Forbidden,
            "Only a signed-in person can approve a strategy version.",
        ))
    }
}

fn check_note(note: Option<&str>, required: bool) -> Result<Option<String>, StorageError> {
    let note = note.map(str::trim).filter(|n| !n.is_empty());
    match note {
        None if required => Err(api(ErrorCode::Validation, "Give a reason.")),
        Some(n) if n.chars().count() > 500 => Err(api(
            ErrorCode::Validation,
            "Keep the note to 500 characters.",
        )),
        n => Ok(n.map(str::to_owned)),
    }
}

/// One write: idempotency lookup, `f`, the resulting view, idempotency store; one serializable
/// transaction with retry.
async fn write<F>(
    pool: &PgPool,
    tenant: TenantId,
    user: UserId,
    strategy_version_id: &str,
    idem: Option<(&'static str, String, String)>,
    f: F,
) -> Result<StrategyApprovalView, StorageError>
where
    F: for<'c> Fn(&'c mut Tx<'static>) -> futures::future::BoxFuture<'c, Result<(), StorageError>>
        + Send
        + Sync
        + 'static,
{
    if let Some((_, key, _)) = &idem {
        if key.len() < 8 || key.len() > 200 {
            return Err(api(
                ErrorCode::Validation,
                "Idempotency-Key must be 8 to 200 characters.",
            ));
        }
    }
    let f = std::sync::Arc::new(f);
    let idem = std::sync::Arc::new(idem);
    let version = std::sync::Arc::new(strategy_version_id.to_owned());
    tx::with_retry(pool, tenant, move |tx| {
        let (f, idem, version) = (f.clone(), idem.clone(), version.clone());
        async move {
            human(tx, user).await?;
            if let Some((scope, key, hash)) = idem.as_ref() {
                match crate::idempotency::lookup(tx, scope, key, hash).await? {
                    crate::idempotency::Lookup::Miss => {}
                    crate::idempotency::Lookup::Hit { body, .. } => {
                        return serde_json::from_value(body).map_err(|e| {
                            domain::error::DomainError::Invalid(format!("stored response: {e}"))
                                .into()
                        });
                    }
                    crate::idempotency::Lookup::Conflict => {
                        return Err(api(
                            ErrorCode::IdempotencyConflict,
                            "This Idempotency-Key was used with a different request.",
                        ));
                    }
                }
            }
            f(tx).await?;
            let view = view_in_tx(tx, &version).await?;
            if let Some((scope, key, hash)) = idem.as_ref() {
                let body = serde_json::to_value(&view)
                    .map_err(|e| domain::error::DomainError::Invalid(e.to_string()))?;
                crate::idempotency::store(tx, tenant, scope, key, hash, 200, &body).await?;
            }
            Ok(view)
        }
        .boxed()
    })
    .await
}

/// `(status, content_digest)` of a version; 404 when there is none.
async fn version_row(tx: &mut Tx<'_>, id: &str) -> Result<(String, String), StorageError> {
    sqlx::query_as(
        "SELECT status, content_digest FROM desk.strategy_version WHERE strategy_version_id = $1",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| api(ErrorCode::NotFound, "Strategy version not found."))
}

async fn latest(tx: &mut Tx<'_>, id: &str) -> Result<Option<(String, String)>, StorageError> {
    Ok(sqlx::query_as(
        "SELECT action, manifest_digest FROM desk.strategy_approval
          WHERE tenant_id = desk.current_tenant() AND strategy_version_id = $1
          ORDER BY seq DESC LIMIT 1",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?)
}

#[allow(clippy::too_many_arguments)]
async fn insert(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    id: &str,
    digest: &str,
    action: &str,
    user: UserId,
    note: Option<&str>,
    now: DateTime<Utc>,
) -> Result<(), StorageError> {
    sqlx::query(
        "INSERT INTO desk.strategy_approval (tenant_id, strategy_version_id, manifest_digest,
           action, actor_user_id, note, occurred_at)
         VALUES ($1,$2,$3,$4,$5,$6,$7)",
    )
    .bind(tenant.as_uuid())
    .bind(id)
    .bind(digest)
    .bind(action)
    .bind(user.as_uuid())
    .bind(note)
    .bind(now)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Approves `strategy_version_id` for this tenant's live entries at its current digest. 422 unless
/// `input.confirm` is exactly `APPROVE <strategy_version_id>`; 404 for an unknown version; 409 for
/// a quarantined version or when `input.content_digest` (required) is not the current digest; 403
/// when `user` is not a person of the tenant. Approving an already approved, unchanged version
/// records nothing new. Never unlocks live and never sends an order.
pub async fn approve(
    pool: &PgPool,
    tenant: TenantId,
    user: UserId,
    strategy_version_id: &str,
    input: ApproveStrategyInput,
    idempotency_key: Option<String>,
    now: DateTime<Utc>,
) -> Result<StrategyApprovalView, StorageError> {
    let phrase = approve_phrase(strategy_version_id);
    if input.confirm != phrase {
        return Err(api(
            ErrorCode::Validation,
            format!("Type {phrase} to approve this strategy version."),
        ));
    }
    let note = check_note(input.note.as_deref(), false)?;
    let idem = idempotency_key.map(|k| {
        let hash = crate::idempotency::request_hash(&json!({
            "strategy_version_id": strategy_version_id, "confirm": input.confirm,
            "content_digest": input.content_digest, "note": note,
        }));
        (APPROVE_SCOPE, k, hash)
    });
    let id = strategy_version_id.to_owned();
    let reviewed = input.content_digest.clone();
    write(pool, tenant, user, strategy_version_id, idem, move |tx| {
        let (id, reviewed, note) = (id.clone(), reviewed.clone(), note.clone());
        async move {
            let (status, digest) = version_row(tx, &id).await?;
            if status == "quarantined" {
                return Err(api(ErrorCode::Conflict, QUARANTINED));
            }
            // V-8: an approval names what the person reviewed; never "whatever is current".
            if reviewed != digest {
                return Err(api(ErrorCode::Conflict, DIGEST_CHANGED));
            }
            if latest(tx, &id).await? == Some(("approve".into(), digest.clone())) {
                return Ok(());
            }
            insert(
                tx,
                tenant,
                &id,
                &digest,
                "approve",
                user,
                note.as_deref(),
                now,
            )
            .await?;
            crate::activity::log(
                tx,
                tenant,
                "Live",
                &format!("Strategy {id} approved for live entries"),
                now,
                Some(Environment::Live),
            )
            .await
        }
        .boxed()
    })
    .await
}

/// Withdraws this tenant's approval of `strategy_version_id`: new live entries of it are refused
/// again, and its unsent and working live entries are cancelled as a revoke cancels them (V-2;
/// exits, protective orders and positions are not touched). `reason` is required. Withdrawing a
/// version that is not approved here records nothing. A manifest-approved version stays eligible
/// (its approval is not this tenant's) and its entries stay.
pub async fn withdraw(
    pool: &PgPool,
    tenant: TenantId,
    user: UserId,
    strategy_version_id: &str,
    reason: &str,
    idempotency_key: Option<String>,
    now: DateTime<Utc>,
) -> Result<StrategyApprovalView, StorageError> {
    let note = check_note(Some(reason), true)?;
    let idem = idempotency_key.map(|k| {
        let hash = crate::idempotency::request_hash(&json!({
            "strategy_version_id": strategy_version_id, "reason": note,
        }));
        (WITHDRAW_SCOPE, k, hash)
    });
    let id = strategy_version_id.to_owned();
    write(pool, tenant, user, strategy_version_id, idem, move |tx| {
        let (id, note) = (id.clone(), note.clone());
        async move {
            let (_, digest) = version_row(tx, &id).await?;
            if matches!(latest(tx, &id).await?, Some((action, _)) if action == "approve") {
                insert(
                    tx,
                    tenant,
                    &id,
                    &digest,
                    "withdraw",
                    user,
                    note.as_deref(),
                    now,
                )
                .await?;
                crate::activity::log(
                    tx,
                    tenant,
                    "Live",
                    &format!("Strategy {id} withdrawn from live entries"),
                    now,
                    Some(Environment::Live),
                )
                .await?;
            }
            // V-2: entries of the version admitted while it was approved are withdrawn as a
            // revoke withdraws them (unsent: cancelled locally; working: cancel sent). Only when
            // the version no longer passes the strategy check (a manifest-approved version stays
            // eligible). Exits, protective orders and flatten are never touched.
            crate::live_access::withdraw_unapproved_entries(
                tx,
                tenant,
                None,
                Some(&id),
                crate::live_access::STRATEGY_WITHDRAWN,
            )
            .await?;
            Ok(())
        }
        .boxed()
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::eligible;

    #[test]
    fn a_fixture_only_version_is_never_live_eligible() {
        let fixture = vec!["fixture".to_string()];
        let market = vec!["fixture".to_string(), "market".to_string()];
        assert!(!eligible(true, true, &fixture));
        assert!(!eligible(false, true, &fixture));
        assert!(!eligible(true, false, &[]));
        assert!(eligible(true, false, &market));
        assert!(eligible(false, true, &market));
        assert!(!eligible(false, false, &market));
    }
}
