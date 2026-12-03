//! Owner: task D. Mandate revisions (draft, activate, pause).
use crate::idempotency::{self, Lookup};
use crate::limits::{self, Breaker};
use crate::runs_read::decimal_str;
use crate::tx::Tx;
use crate::{seed, StorageError};
use chrono::{DateTime, Utc};
use domain::enums::Authority;
use domain::error::{ApiError, DomainError, ErrorCode};
use domain::ids::{AccountId, MandateId, TenantId, UserId};
use domain::money::{fmt2, parse_decimal, Currency};
use domain::policy::{
    current_strategies, display_label_for_id, is_legacy_digest_id, strategy_id_for_label_in,
    MandatePolicy,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

pub const LIMITS_MESSAGE: &str =
    "Check name and limits. Planned loss must fit stress and daily ceilings, and stress must fit capital.";

/// OpenAPI `MandateInput` (plus the optional `reason` of patchMandate).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MandateInput {
    pub name: String,
    pub capital: String,
    pub planned_loss: String,
    pub stress_limit: String,
    pub daily_loss: String,
    pub daily_model_budget: String,
    pub strategy: String,
    pub authority: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<MandatePolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// OpenAPI `LossResetRequest`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LossResetInput {
    pub breakers: Vec<Breaker>,
    #[serde(default = "user_request")]
    pub reason: String,
}

fn user_request() -> String {
    "User request".into()
}

/// OpenAPI `LossReset`: what a reset named and what is latched after it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LossResetDto {
    pub mandate_id: MandateId,
    pub breakers: Vec<Breaker>,
    pub latched: Vec<Breaker>,
    pub reset_at: DateTime<Utc>,
    pub reset_by: UserId,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AllocationDto {
    pub available: String,
    pub reserved: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PreviewDto {
    pub freeze_event: String,
    pub reset: String,
    pub can_exceed_planned_loss: String,
}

/// OpenAPI `Mandate`: the current revision. `preview` is filled by the API layer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MandateDto {
    pub mandate_id: MandateId,
    pub account_id: AccountId,
    pub environment: domain::enums::Environment,
    pub name: String,
    pub capital: String,
    pub planned_loss: String,
    pub stress_limit: String,
    pub daily_loss: String,
    pub daily_model_budget: String,
    pub strategy: String,
    pub authority: Authority,
    pub revision: i32,
    pub active_revision: Option<i32>,
    pub status: String,
    pub paused: bool,
    pub strategy_version_ids: Vec<String>,
    /// Ennead_8: the fixtures this mandate's pinned strategies may run (see `runnable_fixtures`).
    #[serde(default)]
    pub runnable_fixtures: Vec<domain::enums::FixtureId>,
    pub policy_digest: String,
    pub policy: MandatePolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allocation: Option<AllocationDto>,
    #[serde(default)]
    pub preview: PreviewDto,
    /// Real desk 5.6: `desk.mandate_discovery.follow_discovery` (false when no row).
    #[serde(default)]
    pub follow_discovery: bool,
    /// Finding edge 7 (X-1): the paper-only exploration lane.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exploration: Option<ExplorationDto>,
}

/// OpenAPI `MandateExploration`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplorationDto {
    pub enabled: bool,
    pub entries_used: u32,
    pub entries_limit: u32,
    pub notional_cap: String,
}

/// OpenAPI `MandateExplorationRequest`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExplorationInput {
    pub enabled: bool,
    #[serde(default)]
    pub confirmation: Option<String>,
}

fn api(code: ErrorCode, message: &str) -> StorageError {
    StorageError::Api(ApiError::new(code, message))
}

/// A validated input.
struct Terms {
    name: String,
    capital: Decimal,
    planned_loss: Decimal,
    stress_limit: Decimal,
    daily_loss: Decimal,
    daily_model_budget: Decimal,
    strategy_label: String,
    strategy_id: String,
    /// Every pinned version, `strategy_id` first: a Save that keeps the pin keeps the whole list
    /// (the real bootstrap mandate pins every Market version), a label change pins one.
    strategy_ids: Vec<String>,
    authority: Authority,
}

impl Terms {
    /// `pinned` is the edited mandate's current pins. A strategy label that equals the label of
    /// the first pin keeps that pin (an `@3` mandate stays `@3` on a Save that leaves the strategy
    /// unchanged); a different label maps to the current id. A mandate never moves by itself.
    fn parse(i: &MandateInput, pinned: Option<&[String]>) -> Result<Self, StorageError> {
        Self::parse_in(i, pinned, current_strategies())
    }

    /// `parse` against an explicit current-strategy table (tests model a newer current version).
    fn parse_in(
        i: &MandateInput,
        pinned: Option<&[String]>,
        current: &[(&'static str, &'static str)],
    ) -> Result<Self, StorageError> {
        let bad = || api(ErrorCode::Validation, LIMITS_MESSAGE);
        let money = |s: &str| {
            parse_decimal(s)
                .ok()
                .map(|d| d.round_dp(2))
                .filter(|d| *d > Decimal::ZERO)
                .ok_or_else(bad)
        };
        let name = i.name.trim().to_string();
        let strategy_ids: Vec<String> = match pinned.filter(|p| {
            p.first()
                .is_some_and(|id| display_label_for_id(id) == Some(i.strategy.as_str()))
        }) {
            Some(p) => p.to_vec(),
            None => vec![strategy_id_for_label_in(current, &i.strategy)
                .ok_or_else(|| api(ErrorCode::Validation, "Choose a listed strategy."))?
                .to_string()],
        };
        let t = Terms {
            capital: money(&i.capital)?,
            planned_loss: money(&i.planned_loss)?,
            stress_limit: money(&i.stress_limit)?,
            daily_loss: money(&i.daily_loss)?,
            daily_model_budget: money(&i.daily_model_budget)?,
            strategy_ids: strategy_ids.clone(),
            strategy_id: strategy_ids[0].clone(),
            strategy_label: i.strategy.clone(),
            authority: i
                .authority
                .parse()
                .map_err(|_| api(ErrorCode::Validation, "Choose a listed authority."))?,
            name,
        };
        if t.name.is_empty()
            || t.name.chars().count() > 72
            || t.planned_loss > t.stress_limit
            || t.planned_loss > t.daily_loss
            || t.stress_limit > t.capital
        {
            return Err(bad());
        }
        Ok(t)
    }

    fn digest(&self, policy: &MandatePolicy) -> String {
        let mut fields = json!({
            "name": self.name, "capital": fmt2(self.capital), "planned_loss": fmt2(self.planned_loss),
            "stress_limit": fmt2(self.stress_limit), "daily_loss": fmt2(self.daily_loss),
            "daily_model_budget": fmt2(self.daily_model_budget), "strategy": self.strategy_label,
            "authority": self.authority.as_str(),
        });
        // The pinned id binds the digest, except for the ids whose stored digests predate
        // `strategy_id` (`is_legacy_digest_id`, i.e. the seeded `@3`): those keep their original
        // form so a Save that changes nothing leaves them unchanged. Every other id, current or
        // not, is included, so retiring a version from "current" never changes a digest.
        if !is_legacy_digest_id(&self.strategy_id) {
            fields["strategy_id"] = json!(self.strategy_id);
        }
        seed::policy_digest(&fields, policy)
    }
}

fn check_policy(p: &MandatePolicy) -> Result<(), StorageError> {
    // CA-10: only USD is accepted. The input type already refuses other codes (422 at the API); this
    // stops compiling when a second currency appears, so it cannot slip through unhandled.
    let Currency::Usd = p.settlement_currency;
    let non_negative = [
        p.fee_buffer,
        p.protective_limit_offset,
        p.trailing_distance,
        p.max_gross_exposure,
        p.max_issuer_concentration_pct,
        p.leverage_cap,
        p.drawdown_limit,
        p.max_spread_bp,
        p.max_participation_pct,
        p.max_slippage_bp,
        p.per_call_model_cap,
        p.per_run_model_cap,
    ];
    if non_negative.iter().any(|d| d.is_sign_negative()) {
        return Err(api(
            ErrorCode::Validation,
            "Risk control values cannot be negative.",
        ));
    }
    Ok(())
}

const SELECT: &str = "SELECT m.mandate_id, m.account_id, m.environment::text AS env, m.active_revision,
        m.paused, v.revision, v.status, v.name, v.capital_usd, v.planned_loss_usd, v.stress_limit_usd,
        v.daily_loss_usd, v.daily_model_budget_usd, v.authority, v.strategy_version_ids, v.policy,
        v.policy_digest, al.available_usd, al.reserved_usd,
        COALESCE((SELECT d.follow_discovery FROM desk.mandate_discovery d
                   WHERE d.tenant_id = m.tenant_id AND d.mandate_id = m.mandate_id), false)
          AS follow_discovery,
        m.exploration,
        (SELECT count(*) FROM desk.workflow_run r
          WHERE r.tenant_id = m.tenant_id AND r.account_id = m.account_id
            AND r.lane = 'exploration'
            AND EXISTS (SELECT 1 FROM desk.order_intent i
                         WHERE i.tenant_id = r.tenant_id AND i.run_id = r.run_id
                           AND i.kind = 'entry'
                           AND NOT (i.state IN ('rejected','expired','canceled')
                                    AND i.filled_qty = 0))) AS exploration_entries
   FROM desk.mandate m
   JOIN desk.account a USING (tenant_id, account_id, environment)
   JOIN desk.mandate_version v
     ON v.tenant_id = m.tenant_id AND v.mandate_id = m.mandate_id AND v.revision = m.current_revision
   LEFT JOIN desk.mandate_allocation al
     ON al.tenant_id = m.tenant_id AND al.mandate_id = m.mandate_id
  WHERE m.tenant_id = desk.current_tenant() AND a.account_kind = 'standard'";

/// Fixtures whose primary pair (first `pairs.rows` entry) a mandate pinning `pinned` may run:
/// `fixture_strategies_for` over the fixture's own versions, so a pinned version runs an older
/// fixture version of its strategy, never a newer one. Pure and deterministic; `FixtureId::ALL`
/// order. The new-run dialog's "Earnings session" resolves to `earnings-session-t2` when listed.
pub fn runnable_fixtures(pinned: &[String]) -> Vec<domain::enums::FixtureId> {
    domain::enums::FixtureId::ALL
        .into_iter()
        .filter(|id| {
            let Ok(fx) = crate::settlement::session(id.as_str()) else {
                return false;
            };
            let Some(primary) = fx.pairs.rows.first() else {
                return false;
            };
            domain::policy::fixture_strategies_for(pinned, crate::research::fixture_versions(fx))
                .contains(&primary.strategy_version)
        })
        .collect()
}

fn from_row(r: sqlx::postgres::PgRow) -> Result<MandateDto, StorageError> {
    let money = |column: &str| -> Result<String, StorageError> {
        Ok(fmt2(r.try_get::<Decimal, _>(column)?))
    };
    let ids: Vec<String> = r.try_get("strategy_version_ids")?;
    let allocation = match r.try_get::<Option<Decimal>, _>("available_usd")? {
        Some(available) => Some(AllocationDto {
            available: fmt2(available),
            reserved: decimal_str(r.try_get("reserved_usd")?),
        }),
        None => None,
    };
    Ok(MandateDto {
        mandate_id: MandateId::from_uuid(r.try_get("mandate_id")?),
        account_id: AccountId::from_uuid(r.try_get("account_id")?),
        environment: r.try_get::<String, _>("env")?.parse()?,
        name: r.try_get("name")?,
        capital: money("capital_usd")?,
        planned_loss: money("planned_loss_usd")?,
        stress_limit: money("stress_limit_usd")?,
        daily_loss: money("daily_loss_usd")?,
        daily_model_budget: money("daily_model_budget_usd")?,
        strategy: ids
            .first()
            .and_then(|id| display_label_for_id(id))
            .unwrap_or_default()
            .to_string(),
        authority: r.try_get::<String, _>("authority")?.parse()?,
        revision: r.try_get("revision")?,
        active_revision: r.try_get("active_revision")?,
        // The current revision is a draft until it is activated.
        status: match r.try_get::<String, _>("status")?.as_str() {
            "active" => "active".into(),
            _ => "draft".into(),
        },
        paused: r.try_get("paused")?,
        runnable_fixtures: runnable_fixtures(&ids),
        strategy_version_ids: ids,
        policy_digest: r.try_get("policy_digest")?,
        policy: serde_json::from_value(r.try_get("policy")?)
            .map_err(|e| DomainError::Invalid(format!("stored mandate policy: {e}")))?,
        allocation,
        preview: PreviewDto::default(),
        follow_discovery: r.try_get("follow_discovery")?,
        exploration: Some(ExplorationDto {
            enabled: r.try_get("exploration")?,
            entries_used: u32::try_from(r.try_get::<i64, _>("exploration_entries")?)
                .unwrap_or(u32::MAX),
            entries_limit: crate::admission::exploration::ENTRIES_LIMIT,
            notional_cap: fmt2(crate::admission::exploration::NOTIONAL_CAP),
        }),
    })
}

pub async fn list(tx: &mut Tx<'_>, account: AccountId) -> Result<Vec<MandateDto>, StorageError> {
    crate::identity::visible_account(tx, account).await?;
    let sql = format!("{SELECT} AND m.account_id = $1 ORDER BY m.created_at, m.mandate_id");
    sqlx::query(&sql)
        .bind(account.as_uuid())
        .fetch_all(&mut **tx)
        .await?
        .into_iter()
        .map(from_row)
        .collect()
}

pub async fn get(tx: &mut Tx<'_>, id: MandateId) -> Result<MandateDto, StorageError> {
    let sql = format!("{SELECT} AND m.mandate_id = $1");
    sqlx::query(&sql)
        .bind(id.as_uuid())
        .fetch_optional(&mut **tx)
        .await?
        .map(from_row)
        .transpose()?
        .ok_or(StorageError::NotFound("mandate"))
}

/// Locks the mandate row for the rest of the transaction.
async fn lock(tx: &mut Tx<'_>, id: MandateId) -> Result<MandateDto, StorageError> {
    sqlx::query(
        "SELECT 1 FROM desk.mandate WHERE tenant_id = desk.current_tenant() AND mandate_id = $1 FOR UPDATE",
    )
    .bind(id.as_uuid())
    .execute(&mut **tx)
    .await?;
    get(tx, id).await
}

async fn stale(tx: &mut Tx<'_>, id: MandateId) -> Result<StorageError, StorageError> {
    let current = get(tx, id).await?;
    let mut e = ApiError::new(
        ErrorCode::PreconditionFailed,
        "The mandate changed. Reload the latest revision.",
    );
    e.current = serde_json::to_value(current).ok();
    Ok(StorageError::Api(e))
}

#[allow(clippy::too_many_arguments)]
async fn insert_version(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    id: MandateId,
    revision: i32,
    terms: &Terms,
    policy: &MandatePolicy,
    reason: Option<&str>,
    by: UserId,
) -> Result<(), StorageError> {
    sqlx::query(
        "INSERT INTO desk.mandate_version (tenant_id, mandate_id, revision, status, name, capital_usd,
           planned_loss_usd, stress_limit_usd, daily_loss_usd, daily_model_budget_usd, authority,
           strategy_version_ids, policy, policy_digest, reason, created_by)
         VALUES ($1,$2,$3,'draft',$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)",
    )
    .bind(tenant.as_uuid())
    .bind(id.as_uuid())
    .bind(revision)
    .bind(&terms.name)
    .bind(terms.capital)
    .bind(terms.planned_loss)
    .bind(terms.stress_limit)
    .bind(terms.daily_loss)
    .bind(terms.daily_model_budget)
    .bind(terms.authority.as_str())
    .bind(&terms.strategy_ids)
    .bind(serde_json::to_value(policy).map_err(|e| DomainError::Invalid(e.to_string()))?)
    .bind(terms.digest(policy))
    .bind(reason)
    .bind(by.as_uuid())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Returns the stored response of an earlier request with the same key.
async fn replayed<T: serde::de::DeserializeOwned>(
    tx: &mut Tx<'_>,
    scope: &str,
    key: Option<&str>,
    hash: &str,
) -> Result<Option<T>, StorageError> {
    let Some(key) = key else { return Ok(None) };
    match idempotency::lookup(tx, scope, key, hash).await? {
        Lookup::Miss => Ok(None),
        Lookup::Hit { body, .. } => serde_json::from_value(body)
            .map(Some)
            .map_err(|e| DomainError::Invalid(format!("stored response: {e}")).into()),
        Lookup::Conflict => Err(api(
            ErrorCode::IdempotencyConflict,
            "This Idempotency-Key was used with a different request.",
        )),
    }
}

async fn remember<T: serde::Serialize>(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    scope: &str,
    key: Option<&str>,
    hash: &str,
    status: u16,
    dto: &T,
) -> Result<(), StorageError> {
    if let Some(key) = key {
        let body: Value =
            serde_json::to_value(dto).map_err(|e| DomainError::Invalid(e.to_string()))?;
        idempotency::store(tx, tenant, scope, key, hash, status, &body).await?;
    }
    Ok(())
}

/// A new mandate with draft revision 1.
pub async fn create(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    user: UserId,
    account: AccountId,
    input: &MandateInput,
    idem_key: Option<&str>,
) -> Result<MandateDto, StorageError> {
    let environment = crate::identity::visible_account(tx, account).await?;
    let scope = format!("create_mandate:{account}");
    let hash = idempotency::request_hash(input);
    if let Some(dto) = replayed(tx, &scope, idem_key, &hash).await? {
        return Ok(dto);
    }
    let terms = Terms::parse(input, None)?;
    let policy = input.policy.clone().unwrap_or_default();
    check_policy(&policy)?;
    let id = MandateId::from_uuid(Uuid::new_v4());
    sqlx::query(
        "INSERT INTO desk.mandate (tenant_id, mandate_id, account_id, environment, current_revision)
         VALUES ($1,$2,$3,$4::desk.environment,1)",
    )
    .bind(tenant.as_uuid())
    .bind(id.as_uuid())
    .bind(account.as_uuid())
    .bind(environment.as_str())
    .execute(&mut **tx)
    .await?;
    insert_version(
        tx,
        tenant,
        id,
        1,
        &terms,
        &policy,
        input.reason.as_deref(),
        user,
    )
    .await?;
    let dto = get(tx, id).await?;
    // One Risk row per new mandate (a replay returns above).
    let name = crate::workspace::actor_name(tx, Some(user)).await?;
    crate::workspace::log_by(
        tx,
        tenant,
        "Risk",
        &format!("{} · Mandate created by {name}", terms.name),
        Some(environment),
        &name,
    )
    .await?;
    remember(tx, tenant, &scope, idem_key, &hash, 201, &dto).await?;
    Ok(dto)
}

/// A new draft revision on top of `if_match`. An omitted policy keeps the current one.
pub async fn patch(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    user: UserId,
    id: MandateId,
    if_match: Option<i32>,
    input: &MandateInput,
) -> Result<MandateDto, StorageError> {
    patch_in(tx, tenant, user, id, if_match, input, current_strategies()).await
}

/// `patch` against an explicit current-strategy table (tests model a newer current version).
async fn patch_in(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    user: UserId,
    id: MandateId,
    if_match: Option<i32>,
    input: &MandateInput,
    table: &[(&'static str, &'static str)],
) -> Result<MandateDto, StorageError> {
    let current = lock(tx, id).await?;
    if if_match != Some(current.revision) {
        return Err(stale(tx, id).await?);
    }
    let terms = Terms::parse_in(input, Some(&current.strategy_version_ids), table)?;
    let policy = input.policy.clone().unwrap_or(current.policy);
    check_policy(&policy)?;
    let revision = current.revision + 1;
    // The terms and policy of the revision this edit replaces: an edit that changes nothing still
    // makes a revision (as before) but writes no activity row.
    let previous: Option<String> = sqlx::query_scalar(
        "SELECT policy_digest FROM desk.mandate_version
          WHERE tenant_id = $1 AND mandate_id = $2 AND revision = $3",
    )
    .bind(tenant.as_uuid())
    .bind(id.as_uuid())
    .bind(current.revision)
    .fetch_optional(&mut **tx)
    .await?;
    let changed = previous.as_deref() != Some(terms.digest(&policy).as_str());
    sqlx::query(
        "UPDATE desk.mandate_version SET status = 'superseded'
          WHERE tenant_id = $1 AND mandate_id = $2 AND status = 'draft'",
    )
    .bind(tenant.as_uuid())
    .bind(id.as_uuid())
    .execute(&mut **tx)
    .await?;
    insert_version(
        tx,
        tenant,
        id,
        revision,
        &terms,
        &policy,
        input.reason.as_deref(),
        user,
    )
    .await?;
    sqlx::query(
        "UPDATE desk.mandate SET current_revision = $3 WHERE tenant_id = $1 AND mandate_id = $2",
    )
    .bind(tenant.as_uuid())
    .bind(id.as_uuid())
    .bind(revision)
    .execute(&mut **tx)
    .await?;
    if changed {
        let name = crate::workspace::actor_name(tx, Some(user)).await?;
        crate::workspace::log_by(
            tx,
            tenant,
            "Risk",
            &format!("{} · Mandate edited by {name}", terms.name),
            Some(current.environment),
            &name,
        )
        .await?;
    }
    get(tx, id).await
}

/// Activates the current revision. Live trading off: nothing on a live account can become active.
pub async fn activate(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    id: MandateId,
    if_match: Option<i32>,
    policy_digest: &str,
    idem_key: Option<&str>,
) -> Result<MandateDto, StorageError> {
    let gate = (false, Utc::now());
    activate_gated(tx, tenant, id, if_match, policy_digest, idem_key, gate).await
}

/// [`activate`] with the live gate: `(operator_enabled, wall-clock now)`. A live mandate becomes
/// active only while the live account is ready (`live_access::check_ready`).
pub async fn activate_gated(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    id: MandateId,
    if_match: Option<i32>,
    policy_digest: &str,
    idem_key: Option<&str>,
    (operator_enabled, now): (bool, DateTime<Utc>),
) -> Result<MandateDto, StorageError> {
    let current = lock(tx, id).await?;
    if current.environment == domain::enums::Environment::Live {
        if !operator_enabled {
            return Err(api(ErrorCode::LiveDisabled, seed::LIVE_DISABLED_REASON));
        }
        crate::live_access::check_ready(tx, current.account_id, operator_enabled, now).await?;
    }
    let scope = format!("activate_mandate:{id}");
    let hash = idempotency::request_hash(&json!({
        "revision": if_match, "policy_digest": policy_digest,
    }));
    if let Some(dto) = replayed(tx, &scope, idem_key, &hash).await? {
        return Ok(dto);
    }
    if if_match != Some(current.revision) {
        return Err(stale(tx, id).await?);
    }
    if policy_digest != current.policy_digest {
        return Err(api(
            ErrorCode::Conflict,
            "The policy digest does not match this revision.",
        ));
    }
    if current.active_revision == Some(current.revision) {
        return Ok(current);
    }
    let capital = parse_decimal(&current.capital)?;
    let reserved: Decimal = sqlx::query_scalar(
        "SELECT reserved_usd FROM desk.mandate_allocation
          WHERE tenant_id = $1 AND mandate_id = $2 FOR UPDATE",
    )
    .bind(tenant.as_uuid())
    .bind(id.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .unwrap_or_default();
    if capital < reserved {
        return Err(api(
            ErrorCode::Conflict,
            "Capital is below the amount already reserved by open orders.",
        ));
    }
    // R-C 2: the capital of the revision being replaced. A re-activation moves the allocation by
    // the change in capital; resetting it to `capital - reserved` would forget the cost of open
    // lots and realized P&L.
    let previous: Option<Decimal> = sqlx::query_scalar(
        "SELECT capital_usd FROM desk.mandate_version
          WHERE tenant_id = $1 AND mandate_id = $2 AND status = 'active'",
    )
    .bind(tenant.as_uuid())
    .bind(id.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let existing: Option<(Decimal, Decimal)> = sqlx::query_as(
        "SELECT available_usd, reserved_usd FROM desk.mandate_allocation
          WHERE tenant_id = $1 AND mandate_id = $2",
    )
    .bind(tenant.as_uuid())
    .bind(id.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let available = match (existing, previous) {
        (Some((available, _)), Some(old)) => available + (capital - old),
        (Some((_, reserved)), None) => capital - reserved,
        (None, _) => capital,
    };
    if available < Decimal::ZERO {
        return Err(api(
            ErrorCode::Conflict,
            "Capital is below the amount already committed to open orders and positions.",
        ));
    }
    if previous.is_some_and(|old| capital > old) {
        // The allocations of an account may not promise more than its cash.
        let (allocated, own, cash): (Decimal, Decimal, Decimal) = sqlx::query_as(
            "SELECT COALESCE(SUM(al.available_usd + al.reserved_usd), 0),
                    COALESCE(SUM(al.available_usd + al.reserved_usd)
                             FILTER (WHERE m.mandate_id = $2), 0),
                    a.available_usd + a.reserved_usd
               FROM desk.account a
               JOIN desk.mandate m
                 ON m.tenant_id = a.tenant_id AND m.account_id = a.account_id
               LEFT JOIN desk.mandate_allocation al
                 ON al.tenant_id = m.tenant_id AND al.mandate_id = m.mandate_id
              WHERE a.tenant_id = $1 AND a.account_id = $3
              GROUP BY a.available_usd, a.reserved_usd",
        )
        .bind(tenant.as_uuid())
        .bind(id.as_uuid())
        .bind(current.account_id.as_uuid())
        .fetch_one(&mut **tx)
        .await?;
        let reserved = existing.map_or(Decimal::ZERO, |(_, r)| r);
        if allocated - own + available + reserved > cash {
            return Err(api(
                ErrorCode::Conflict,
                "The mandates' capital on this account would exceed its cash.",
            ));
        }
    }
    sqlx::query(
        "UPDATE desk.mandate_version SET status = 'superseded'
          WHERE tenant_id = $1 AND mandate_id = $2 AND status = 'active'",
    )
    .bind(tenant.as_uuid())
    .bind(id.as_uuid())
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE desk.mandate_version SET status = 'active', activated_at = now()
          WHERE tenant_id = $1 AND mandate_id = $2 AND revision = $3",
    )
    .bind(tenant.as_uuid())
    .bind(id.as_uuid())
    .bind(current.revision)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE desk.mandate SET active_revision = $3 WHERE tenant_id = $1 AND mandate_id = $2",
    )
    .bind(tenant.as_uuid())
    .bind(id.as_uuid())
    .bind(current.revision)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO desk.mandate_allocation (tenant_id, mandate_id, available_usd, reserved_usd)
         VALUES ($1,$2,$3,0)
         ON CONFLICT (tenant_id, mandate_id)
         DO UPDATE SET available_usd = $3",
    )
    .bind(tenant.as_uuid())
    .bind(id.as_uuid())
    .bind(available)
    .execute(&mut **tx)
    .await?;
    crate::activity::log(
        tx,
        tenant,
        "Risk",
        &format!("{} · Mandate saved", current.name),
        Utc::now(),
        Some(current.environment),
    )
    .await?;
    let dto = get(tx, id).await?;
    remember(tx, tenant, &scope, idem_key, &hash, 200, &dto).await?;
    Ok(dto)
}

/// Locks in the order T1 uses, the account and then the mandate, and returns the mandate.
async fn lock_with_account(tx: &mut Tx<'_>, id: MandateId) -> Result<MandateDto, StorageError> {
    sqlx::query(
        "SELECT 1 FROM desk.account a
           JOIN desk.mandate m USING (tenant_id, account_id, environment)
          WHERE m.tenant_id = desk.current_tenant() AND m.mandate_id = $1
          FOR UPDATE OF a",
    )
    .bind(id.as_uuid())
    .execute(&mut **tx)
    .await?;
    lock(tx, id).await
}

/// The authorised reset of the named loss latches (see [`crate::limits`]). `now` is wall time. A
/// repeated key answers with the first response and changes nothing.
pub async fn reset_loss_limits(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    user: UserId,
    id: MandateId,
    input: &LossResetInput,
    now: DateTime<Utc>,
    idem_key: &str,
) -> Result<LossResetDto, StorageError> {
    reset_loss_limits_gated(tx, tenant, user, id, input, now, idem_key, false).await
}

/// [`reset_loss_limits`] with the operator flag: a live mandate's latches reset only while the
/// live account is ready at `now` (wall clock).
#[allow(clippy::too_many_arguments)]
pub async fn reset_loss_limits_gated(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    user: UserId,
    id: MandateId,
    input: &LossResetInput,
    now: DateTime<Utc>,
    idem_key: &str,
    operator_enabled: bool,
) -> Result<LossResetDto, StorageError> {
    let mut breakers = input.breakers.clone();
    breakers.sort_unstable();
    breakers.dedup();
    let reason = input.reason.trim();
    if breakers.is_empty() || reason.is_empty() || reason.chars().count() > 200 {
        return Err(api(
            ErrorCode::Validation,
            "Name at least one breaker and a reason of at most 200 characters.",
        ));
    }
    let current = lock_with_account(tx, id).await?;
    if current.environment == domain::enums::Environment::Live {
        if !operator_enabled {
            return Err(api(ErrorCode::LiveDisabled, seed::LIVE_DISABLED_REASON));
        }
        crate::live_access::check_ready(tx, current.account_id, operator_enabled, now).await?;
    }
    let scope = format!("reset_loss_limits:{id}");
    let hash = idempotency::request_hash(&json!({ "breakers": breakers, "reason": reason }));
    if let Some(dto) = replayed(tx, &scope, Some(idem_key), &hash).await? {
        return Ok(dto);
    }
    let latched = limits::reset(tx, id, &breakers, user, now).await?;
    let names = |list: &[Breaker]| {
        let names: Vec<&str> = list
            .iter()
            .map(|b| match b {
                Breaker::DailyLoss => "daily loss",
                Breaker::Drawdown => "drawdown",
                Breaker::ConsecutiveLosses => "consecutive losses",
            })
            .collect();
        if names.is_empty() {
            "none".to_string()
        } else {
            names.join(", ")
        }
    };
    crate::activity::log(
        tx,
        tenant,
        "Risk",
        &format!(
            "{} · Loss limits reset: {}. Still latched: {}. Reason: {reason}. By user {user}.",
            current.name,
            names(&breakers),
            names(&latched),
        ),
        now,
        Some(current.environment),
    )
    .await?;
    let dto = LossResetDto {
        mandate_id: id,
        breakers,
        latched,
        reset_at: now,
        reset_by: user,
    };
    remember(tx, tenant, &scope, Some(idem_key), &hash, 200, &dto).await?;
    Ok(dto)
}

/// Finding edge 7 (X-1): a person turns the paper-only exploration lane on (typed confirmation
/// [`crate::admission::exploration::CONFIRMATION`]) or off. Refused 403 (gate
/// `EXPLORATION_NOT_PAPER`) for a live mandate, whatever else the request says; 409 once the
/// account used its entries. Turning off is always allowed. Only the public API calls this, with
/// a signed-in person: no agent, worker or `/internal/v1` path can.
pub async fn set_exploration(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    user: UserId,
    id: MandateId,
    input: &ExplorationInput,
    now: DateTime<Utc>,
) -> Result<MandateDto, StorageError> {
    use crate::admission::exploration as x;
    let current = lock_with_account(tx, id).await?;
    if input.enabled {
        if current.environment != domain::enums::Environment::Paper {
            let gate = domain::enums::GateCode::ExplorationNotPaper;
            return Err(StorageError::Api(ApiError {
                gate: Some(gate),
                ..ApiError::new(ErrorCode::Forbidden, gate.message(None, None))
            }));
        }
        if input.confirmation.as_deref() != Some(x::CONFIRMATION) {
            return Err(api(
                ErrorCode::Validation,
                "Type EXPLORE PAPER to turn exploration on.",
            ));
        }
    }
    if current.exploration.as_ref().map(|e| e.enabled) == Some(input.enabled) {
        return Ok(current);
    }
    if input.enabled && x::entries_total(tx, current.account_id).await? >= x::ENTRIES_LIMIT {
        return Err(StorageError::Conflict(format!(
            "This account used its {} exploration entries; exploration stays off.",
            x::ENTRIES_LIMIT
        )));
    }
    sqlx::query(
        "UPDATE desk.mandate SET exploration = $3, exploration_changed_by = $4,
                exploration_changed_at = $5
          WHERE tenant_id = $1 AND mandate_id = $2",
    )
    .bind(tenant.as_uuid())
    .bind(id.as_uuid())
    .bind(input.enabled)
    .bind(user.as_uuid())
    .bind(now)
    .execute(&mut **tx)
    .await?;
    let what = if input.enabled {
        "Exploration on"
    } else {
        "Exploration off"
    };
    crate::activity::log(
        tx,
        tenant,
        "Risk",
        &format!("{} · {what}", current.name),
        now,
        Some(current.environment),
    )
    .await?;
    get(tx, id).await
}

/// Pauses or resumes new entries. Setting the current value again changes nothing.
pub async fn set_paused(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    user: UserId,
    id: MandateId,
    paused: bool,
    reason: &str,
) -> Result<MandateDto, StorageError> {
    let current = lock_with_account(tx, id).await?;
    if current.paused == paused {
        return Ok(current);
    }
    sqlx::query("UPDATE desk.mandate SET paused = $3 WHERE tenant_id = $1 AND mandate_id = $2")
        .bind(tenant.as_uuid())
        .bind(id.as_uuid())
        .bind(paused)
        .execute(&mut **tx)
        .await?;
    // The account's pause epoch numbers every pause event of the account (primary key).
    let epoch: i64 = sqlx::query_scalar(
        "UPDATE desk.account SET pause_epoch = pause_epoch + 1
          WHERE tenant_id = $1 AND account_id = $2 AND environment = $3::desk.environment
          RETURNING pause_epoch",
    )
    .bind(tenant.as_uuid())
    .bind(current.account_id.as_uuid())
    .bind(current.environment.as_str())
    .fetch_one(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO desk.pause_event (tenant_id, account_id, environment, pause_epoch, action, scope,
           mandate_id, reason, actor_user_id, in_flight)
         SELECT $1, $2, $3::desk.environment, $4, $5, 'mandate', $6, $7, $8, count(*)::int
           FROM desk.order_intent
          WHERE tenant_id = $1 AND mandate_id = $6
            AND state NOT IN ('filled','rejected','expired','canceled')",
    )
    .bind(tenant.as_uuid())
    .bind(current.account_id.as_uuid())
    .bind(current.environment.as_str())
    .bind(epoch)
    .bind(if paused { "pause" } else { "resume" })
    .bind(id.as_uuid())
    .bind(reason)
    .bind(user.as_uuid())
    .execute(&mut **tx)
    .await?;
    let what = if paused {
        "Paused new entries"
    } else {
        "Resumed entries"
    };
    crate::activity::log(
        tx,
        tenant,
        "Risk",
        &format!("{} · {what}", current.name),
        Utc::now(),
        Some(current.environment),
    )
    .await?;
    get(tx, id).await
}
#[cfg(test)]
mod platform_pin_tests {
    use super::*;
    use crate::testkit::{role_pool, seeded};
    use crate::tx;
    use sqlx::PgPool;

    /// A future table where `@7` replaced `@5` as the current Event continuation.
    const AT7: [(&str, &str); 3] = [
        ("Event continuation", "event-continuation@7"),
        ("Range breakout", "range-breakout@2"),
        ("Trend following", "trend-following@4"),
    ];

    fn input(strategy: &str) -> MandateInput {
        serde_json::from_value(serde_json::json!({
            "name": "Event-driven equities", "capital": "2050.00", "planned_loss": "25.00",
            "stress_limit": "55.00", "daily_loss": "100.00", "daily_model_budget": "3.00",
            "strategy": strategy, "authority": "review"
        }))
        .unwrap()
    }

    #[test]
    fn parse_keeps_a_pin_while_the_label_is_unchanged_and_moves_on_a_label_change() {
        let i = input("Event continuation");
        let kept =
            Terms::parse_in(&i, Some(&["event-continuation@5".to_string()][..]), &AT7).unwrap();
        assert_eq!(kept.strategy_id, "event-continuation@5");
        let new = Terms::parse_in(&i, None, &AT7).unwrap();
        assert_eq!(new.strategy_id, "event-continuation@7");
        // A label change moves to the new label's current version.
        let moved = Terms::parse_in(
            &input("Range breakout"),
            Some(&["event-continuation@5".to_string()][..]),
            &AT7,
        )
        .unwrap();
        assert_eq!(moved.strategy_id, "range-breakout@2");
        // A legacy @3 pin is kept too (as before).
        let legacy =
            Terms::parse_in(&i, Some(&["event-continuation@3".to_string()][..]), &AT7).unwrap();
        assert_eq!(legacy.strategy_id, "event-continuation@3");
        // C3: a Market pin is kept too, with every other pinned version (the real bootstrap
        // mandate pins all Market versions); a label change pins one.
        let market = [
            "event-continuation@6".to_string(),
            "range-breakout@3".to_string(),
        ];
        let kept = Terms::parse_in(&i, Some(&market[..]), &AT7).unwrap();
        assert_eq!(kept.strategy_id, "event-continuation@6");
        assert_eq!(kept.strategy_ids, market);
        let moved = Terms::parse_in(&input("Range breakout"), Some(&market[..]), &AT7).unwrap();
        assert_eq!(moved.strategy_ids, ["range-breakout@2"]);
    }

    #[test]
    fn digest_includes_strategy_id_except_for_legacy_ids() {
        let i = input("Event continuation");
        let p = MandatePolicy::default();
        let d5 = Terms::parse_in(&i, Some(&["event-continuation@5".to_string()][..]), &AT7)
            .unwrap()
            .digest(&p);
        let d7 = Terms::parse_in(&i, None, &AT7).unwrap().digest(&p);
        assert_ne!(d5, d7);
        let mut legacy = Terms::parse_in(&i, None, &AT7).unwrap();
        legacy.strategy_id = "event-continuation@3".to_string();
        let fields = serde_json::json!({
            "name": "Event-driven equities", "capital": "2050.00", "planned_loss": "25.00",
            "stress_limit": "55.00", "daily_loss": "100.00", "daily_model_budget": "3.00",
            "strategy": "Event continuation", "authority": "review",
        });
        assert_eq!(legacy.digest(&p), crate::seed::policy_digest(&fields, &p));
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn an_at5_mandate_saved_unchanged_when_at7_is_current_keeps_pin_digest_and_activity(
        owner: PgPool,
    ) {
        let t = seeded(&owner).await;
        let api = role_pool(&owner, "desk_api").await;
        let (tenant, user, id) = (t.ids.tenant, t.ids.user, t.ids.mandate);
        let i = input("Event continuation");
        let edited = || async {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM desk.activity WHERE message LIKE '%Mandate edited%'",
            )
            .fetch_one(&owner)
            .await
            .unwrap()
        };
        // Seeded @3, moved to @5 by a label round trip (today's table).
        let mut tr = tx::scoped(&api, tenant).await.unwrap();
        let at3 = get(&mut tr, id).await.unwrap();
        let other = patch(
            &mut tr,
            tenant,
            user,
            id,
            Some(at3.revision),
            &input("Range breakout"),
        )
        .await
        .unwrap();
        let at5 = patch(&mut tr, tenant, user, id, Some(other.revision), &i)
            .await
            .unwrap();
        tr.commit().await.unwrap();
        assert_eq!(at5.strategy_version_ids, ["event-continuation@5"]);
        let before = edited().await;

        // Now @7 is current: a no-change save keeps @5, the digest and writes no activity row.
        let mut tr = tx::scoped(&api, tenant).await.unwrap();
        let again = patch_in(&mut tr, tenant, user, id, Some(at5.revision), &i, &AT7)
            .await
            .unwrap();
        tr.commit().await.unwrap();
        assert_eq!(again.strategy_version_ids, ["event-continuation@5"]);
        assert_eq!(again.policy_digest, at5.policy_digest);
        assert_eq!(again.strategy, "Event continuation");
        assert_eq!(edited().await, before);

        // A label change moves to the new label's current version.
        let mut tr = tx::scoped(&api, tenant).await.unwrap();
        let moved = patch_in(
            &mut tr,
            tenant,
            user,
            id,
            Some(again.revision),
            &input("Range breakout"),
            &AT7,
        )
        .await
        .unwrap();
        tr.commit().await.unwrap();
        assert_eq!(moved.strategy_version_ids, ["range-breakout@2"]);
        assert_eq!(edited().await, before + 1);
    }
}
