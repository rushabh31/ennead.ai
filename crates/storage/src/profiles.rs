//! Owner: task D. Model profiles: one published revision and at most one draft per role.
use crate::providers::{self, HasKey, ProviderRow};
use crate::runs_read::decimal_str;
use crate::tx::Tx;
use crate::{seed, StorageError};
use chrono::{DateTime, Utc};
use domain::enums::{Environment, RoleKey};
use domain::error::{ApiError, DomainError, ErrorCode};
use domain::ids::{ProviderId, TenantId};
use domain::money::parse_decimal;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use uuid::Uuid;

pub const INVALID_PROFILE: &str = "Add instructions and a tool. Daily budget must cover one call.";
pub const NOT_READY: &str = "Check the selected provider and fallback fixture first.";
pub const NOT_TESTED: &str = "Test this draft with a verified provider before publishing.";
pub const NOTHING_PUBLISHED: &str = "There is no published revision to revoke.";
const MEMORY_SCOPES: [&str; 3] = [
    "Run evidence",
    "Run and mandate",
    "Run, mandate and approved episodes",
];

/// OpenAPI `ProfileInput` (the prototype `readProfile()` object).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileInput {
    pub provider: String,
    pub model: String,
    pub reason: String,
    pub output: i64,
    pub cap: String,
    pub day: String,
    pub timeout: i64,
    pub prompt: String,
    pub fallback: String,
    pub tools: Vec<String>,
    pub rounds: i64,
    pub retries: i64,
    pub context: i64,
    pub memory: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RevisionDto {
    #[serde(flatten)]
    pub input: Input,
    pub rev: i32,
    pub digest: String,
    /// `revoked`; absent means published.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

/// `ProfileInput` without `deny_unknown_fields`, so it can be flattened.
pub type Input = serde_json::Map<String, serde_json::Value>;

/// OpenAPI `RoleProfile`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoleProfileDto {
    pub profile_id: String,
    pub role: RoleKey,
    pub index: i16,
    pub name: String,
    pub duty: String,
    pub allowed_tools: Vec<String>,
    pub published: RevisionDto,
    pub draft: Option<RevisionDto>,
    pub draft_tested: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckDto {
    pub name: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// OpenAPI `ProfileTestResult`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileTestDto {
    pub passed: bool,
    pub draft_digest: String,
    pub checks: Vec<CheckDto>,
    pub projected_max_cost: String,
    pub probe_cost: String,
    /// The queued metered check of a non-fixture draft.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<providers::ModelCheckDto>,
}

struct Stored {
    revision: i32,
    status: String,
    input: ProfileInput,
    digest: String,
    tested_digest: Option<String>,
}

fn api(code: ErrorCode, message: &str) -> StorageError {
    StorageError::Api(ApiError::new(code, message))
}

fn invalid(message: &str) -> StorageError {
    api(ErrorCode::Validation, message)
}

fn json_error(e: serde_json::Error) -> StorageError {
    DomainError::Invalid(e.to_string()).into()
}

fn role_of(profile_id: &str) -> Result<(Environment, RoleKey), StorageError> {
    profile_id
        .split_once('.')
        .and_then(|(env, role)| Some((env.parse().ok()?, role.parse().ok()?)))
        .ok_or(StorageError::NotFound("model profile"))
}

/// Published, revoked and draft revisions, oldest first.
async fn revisions(tx: &mut Tx<'_>, profile_id: &str) -> Result<Vec<Stored>, StorageError> {
    let rows = sqlx::query(
        "SELECT revision, status, provider_id, model, reasoning, max_output_tokens, max_cost_call_usd,
                max_day_usd, timeout_s, fallback_provider_id, tools, prompt_body, research_rounds,
                retry_limit, context_tokens, memory_scope, digest, tested_digest
           FROM desk.model_profile_version
          WHERE tenant_id = desk.current_tenant() AND profile_id = $1 AND status IN ('published','draft','revoked')
          ORDER BY revision",
    )
    .bind(profile_id)
    .fetch_all(&mut **tx)
    .await?;
    rows.into_iter()
        .map(|r| {
            let reasoning: serde_json::Value = r.try_get("reasoning")?;
            Ok(Stored {
                revision: r.try_get("revision")?,
                status: r.try_get("status")?,
                input: ProfileInput {
                    provider: r.try_get::<Uuid, _>("provider_id")?.to_string(),
                    model: r.try_get("model")?,
                    reason: reasoning["value"].as_str().unwrap_or("default").to_string(),
                    output: r.try_get::<i32, _>("max_output_tokens")?.into(),
                    cap: decimal_str(r.try_get::<Decimal, _>("max_cost_call_usd")?),
                    day: decimal_str(r.try_get::<Decimal, _>("max_day_usd")?),
                    timeout: r.try_get::<i32, _>("timeout_s")?.into(),
                    prompt: r.try_get("prompt_body")?,
                    fallback: r
                        .try_get::<Option<Uuid>, _>("fallback_provider_id")?
                        .map(|id| id.to_string())
                        .unwrap_or_default(),
                    tools: r.try_get("tools")?,
                    rounds: r.try_get::<i32, _>("research_rounds")?.into(),
                    retries: r.try_get::<i32, _>("retry_limit")?.into(),
                    context: r.try_get::<i32, _>("context_tokens")?.into(),
                    memory: r.try_get("memory_scope")?,
                },
                digest: r.try_get("digest")?,
                tested_digest: r.try_get("tested_digest")?,
            })
        })
        .collect()
}

fn revision_dto(s: &Stored) -> Result<RevisionDto, StorageError> {
    let serde_json::Value::Object(input) = serde_json::to_value(&s.input).map_err(json_error)?
    else {
        return Err(DomainError::Invalid("profile input".into()).into());
    };
    Ok(RevisionDto {
        input,
        rev: s.revision,
        digest: s.digest.clone(),
        status: (s.status == "revoked").then(|| s.status.clone()),
    })
}

pub async fn get(tx: &mut Tx<'_>, profile_id: &str) -> Result<RoleProfileDto, StorageError> {
    let (_, role) = role_of(profile_id)?;
    let rows = revisions(tx, profile_id).await?;
    // With nothing published, the newest revoked revision is shown as such.
    let published = rows
        .iter()
        .find(|r| r.status == "published")
        .or_else(|| rows.iter().rev().find(|r| r.status == "revoked"))
        .ok_or(StorageError::NotFound("model profile"))?;
    let draft = rows.iter().find(|r| r.status == "draft");
    Ok(RoleProfileDto {
        profile_id: profile_id.to_string(),
        role,
        index: role.index(),
        name: role.display_name().into(),
        duty: role.duty().into(),
        allowed_tools: role.allowed_tools().map(str::to_owned).to_vec(),
        published: revision_dto(published)?,
        draft: draft.map(revision_dto).transpose()?,
        draft_tested: draft.is_some_and(|d| d.tested_digest.as_ref() == Some(&d.digest)),
    })
}

/// Profile ids of an environment that have a published or revoked revision (any order).
async fn profile_ids(
    tx: &mut Tx<'_>,
    environment: Environment,
) -> Result<Vec<String>, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT DISTINCT profile_id FROM desk.model_profile_version
          WHERE tenant_id = desk.current_tenant() AND environment = $1::desk.environment
            AND status IN ('published','revoked')",
    )
    .bind(environment.as_str())
    .fetch_all(&mut **tx)
    .await?)
}

/// The published (or revoked) roles of an environment in role order.
pub async fn list(
    tx: &mut Tx<'_>,
    environment: Environment,
) -> Result<Vec<RoleProfileDto>, StorageError> {
    let ids = profile_ids(tx, environment).await?;
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        out.push(get(tx, &id).await?);
    }
    out.sort_by_key(|p| p.index);
    Ok(out)
}

struct Checked {
    /// Normalised: the form that is stored and digested.
    input: ProfileInput,
    provider: ProviderRow,
    fallback: Option<ProviderRow>,
    cap: Decimal,
    day: Decimal,
}

async fn provider_of(tx: &mut Tx<'_>, id: &str) -> Result<ProviderRow, StorageError> {
    let unknown = || invalid("Choose a provider connection.");
    let id: ProviderId = id.parse().map_err(|_| unknown())?;
    providers::find(tx, id).await?.ok_or_else(unknown)
}

/// The prototype profileForm checks plus the contract's ranges.
async fn check(
    tx: &mut Tx<'_>,
    role: RoleKey,
    input: &ProfileInput,
) -> Result<Checked, StorageError> {
    let money = |s: &str| {
        parse_decimal(s)
            .ok()
            .filter(|d| *d > Decimal::ZERO)
            .ok_or_else(|| invalid(INVALID_PROFILE))
    };
    let (cap, day) = (money(&input.cap)?, money(&input.day)?);
    let prompt = input.prompt.trim().to_string();
    if prompt.is_empty() || prompt.chars().count() > 3500 || input.tools.is_empty() || day < cap {
        return Err(invalid(INVALID_PROFILE));
    }
    let allowed = role.allowed_tools();
    if input.tools.iter().any(|t| !allowed.contains(&t.as_str())) {
        return Err(invalid("Tools must come from the role allowlist."));
    }
    let in_range = |v: i64, min: i64, max: i64| (min..=max).contains(&v);
    if !in_range(input.output, 64, 65536)
        || !in_range(input.timeout, 1, 180)
        || !in_range(input.rounds, 1, 8)
        || !in_range(input.retries, 0, 4)
        || !in_range(input.context, 512, 262_144)
        || !MEMORY_SCOPES.contains(&input.memory.as_str())
        || input.model.trim().is_empty()
    {
        return Err(invalid("Check the model limits and memory scope."));
    }
    let provider = provider_of(tx, &input.provider).await?;
    let fallback = match input.fallback.as_str() {
        "" => None,
        id => Some(provider_of(tx, id).await?),
    };
    if !providers::model_reasoning(&provider.kind, &input.model)
        .0
        .accepts(&input.reason)
    {
        return Err(invalid("Choose a supported reasoning setting."));
    }
    let mut tools = input.tools.clone();
    tools.dedup();
    Ok(Checked {
        input: ProfileInput {
            provider: provider.id.to_string(),
            fallback: fallback
                .as_ref()
                .map(|f| f.id.to_string())
                .unwrap_or_default(),
            cap: decimal_str(cap),
            day: decimal_str(day),
            prompt,
            tools,
            ..input.clone()
        },
        provider,
        fallback,
        cap,
        day,
    })
}

/// Upserts the draft (published revision + 1). A changed digest drops the earlier test.
async fn upsert_draft(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    profile_id: &str,
    checked: &Checked,
) -> Result<String, StorageError> {
    let (environment, role) = role_of(profile_id)?;
    let published = get(tx, profile_id).await?.published.rev;
    let i = &checked.input;
    let digest = seed::profile_digest(&serde_json::to_value(i).map_err(json_error)?);
    let reasoning = serde_json::json!({
        "kind": providers::model_reasoning(&checked.provider.kind, &i.model).0.kind,
        "value": i.reason,
    });
    sqlx::query(
        "INSERT INTO desk.model_profile_version AS v (tenant_id, profile_id, revision, role, environment,
           status, provider_id, model, reasoning, max_output_tokens, max_cost_call_usd, max_day_usd,
           timeout_s, fallback_provider_id, tools, prompt_body, research_rounds, retry_limit,
           context_tokens, memory_scope, digest)
         VALUES ($1,$2,$3,$4,$5::desk.environment,'draft',$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20)
         ON CONFLICT (tenant_id, profile_id, revision) DO UPDATE SET
           provider_id = EXCLUDED.provider_id, model = EXCLUDED.model, reasoning = EXCLUDED.reasoning,
           max_output_tokens = EXCLUDED.max_output_tokens, max_cost_call_usd = EXCLUDED.max_cost_call_usd,
           max_day_usd = EXCLUDED.max_day_usd, timeout_s = EXCLUDED.timeout_s,
           fallback_provider_id = EXCLUDED.fallback_provider_id, tools = EXCLUDED.tools,
           prompt_body = EXCLUDED.prompt_body, research_rounds = EXCLUDED.research_rounds,
           retry_limit = EXCLUDED.retry_limit, context_tokens = EXCLUDED.context_tokens,
           memory_scope = EXCLUDED.memory_scope, digest = EXCLUDED.digest,
           tested_digest = CASE WHEN v.digest = EXCLUDED.digest THEN v.tested_digest END",
    )
    .bind(tenant.as_uuid())
    .bind(profile_id)
    .bind(published + 1)
    .bind(role.key())
    .bind(environment.as_str())
    .bind(checked.provider.id.as_uuid())
    .bind(&i.model)
    .bind(reasoning)
    .bind(i.output as i32)
    .bind(checked.cap)
    .bind(checked.day)
    .bind(i.timeout as i32)
    .bind(checked.fallback.as_ref().map(|f| f.id.as_uuid()))
    .bind(&i.tools)
    .bind(&i.prompt)
    .bind(i.rounds as i32)
    .bind(i.retries as i32)
    .bind(i.context as i32)
    .bind(&i.memory)
    .bind(&digest)
    .execute(&mut **tx)
    .await?;
    Ok(digest)
}

async fn log(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    profile_id: &str,
    what: &str,
) -> Result<(), StorageError> {
    let (environment, role) = role_of(profile_id)?;
    crate::activity::log(
        tx,
        tenant,
        "Harness",
        &format!("{} · {what}", role.display_name()),
        Utc::now(),
        Some(environment),
    )
    .await
}

pub async fn save_draft(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    profile_id: &str,
    input: &ProfileInput,
) -> Result<RoleProfileDto, StorageError> {
    let (_, role) = role_of(profile_id)?;
    get(tx, profile_id).await?;
    let checked = check(tx, role, input).await?;
    // A draft identical to the published revision is no change: none remains (mock stageQuiet).
    let rows = revisions(tx, profile_id).await?;
    if shown_published(&rows).is_some_and(|p| p.input == checked.input) {
        if rows.iter().any(|r| r.status == "draft") {
            delete_draft(tx, profile_id).await?;
            log(tx, tenant, profile_id, "Discarded staged draft").await?;
        }
        return get(tx, profile_id).await;
    }
    upsert_draft(tx, tenant, profile_id, &checked).await?;
    log(tx, tenant, profile_id, "Saved draft").await?;
    get(tx, profile_id).await
}

/// Removes the role's staged draft, if any (idempotent). Unknown profiles are not found.
pub async fn discard_draft(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    profile_id: &str,
) -> Result<RoleProfileDto, StorageError> {
    let before = get(tx, profile_id).await?;
    if before.draft.is_some() {
        delete_draft(tx, profile_id).await?;
        log(tx, tenant, profile_id, "Discarded staged draft").await?;
    }
    get(tx, profile_id).await
}

/// Offline validation of the draft (the given input, else the draft, else the published values).
/// A pass records the digest as tested. No model is called, so the probe costs nothing.
pub async fn test_draft(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    profile_id: &str,
    input: Option<ProfileInput>,
    spend_limit: Option<Decimal>,
    has_key: HasKey<'_>,
) -> Result<ProfileTestDto, StorageError> {
    run_test(tx, tenant, profile_id, input, spend_limit, has_key, false).await
}

/// `test_draft` for a fixture provider. For any other provider a draft that passes the offline
/// checks is queued as a metered check, bounded by the test spend limit (else the per-call cap),
/// and is tested only when the research worker reports a pass.
pub async fn test_or_queue(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    profile_id: &str,
    input: Option<ProfileInput>,
    spend_limit: Option<Decimal>,
    has_key: HasKey<'_>,
) -> Result<ProfileTestDto, StorageError> {
    run_test(tx, tenant, profile_id, input, spend_limit, has_key, true).await
}

async fn run_test(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    profile_id: &str,
    input: Option<ProfileInput>,
    spend_limit: Option<Decimal>,
    has_key: HasKey<'_>,
    may_queue: bool,
) -> Result<ProfileTestDto, StorageError> {
    let (_, role) = role_of(profile_id)?;
    let mut rows = revisions(tx, profile_id).await?;
    // A draft has the higher revision, so it is last.
    let current = rows.pop().ok_or(StorageError::NotFound("model profile"))?;
    let checked = check(tx, role, &input.unwrap_or(current.input)).await?;
    let ready = checked.provider.ready(has_key)
        && checked.fallback.as_ref().is_none_or(|f| f.ready(has_key));
    if !ready {
        return Err(api(ErrorCode::Conflict, NOT_READY));
    }
    let digest = upsert_draft(tx, tenant, profile_id, &checked).await?;
    let routed = checked.provider.models.contains(&checked.input.model);
    let affordable = checked.day >= checked.cap && spend_limit.is_none_or(|l| checked.cap <= l);
    let result = |name: &str, ok: bool, message: &str| CheckDto {
        name: name.into(),
        ok,
        message: (!ok).then(|| message.to_string()),
    };
    // `check` already rejected schema, permission and fallback errors.
    let checks = vec![
        result("schema", true, ""),
        result(
            "route",
            routed,
            "The model is not in the provider's catalog.",
        ),
        result("tools", true, ""),
        result(
            "budget",
            affordable,
            "The per-call cap exceeds the test spend limit.",
        ),
        result("fallback", true, ""),
    ];
    let valid = checks.iter().all(|c| c.ok);
    let metered = may_queue && checked.provider.method != "fixture";
    let passed = valid && !metered;
    sqlx::query(
        "UPDATE desk.model_profile_version SET tested_digest = $3
          WHERE tenant_id = $1 AND profile_id = $2 AND status = 'draft'",
    )
    .bind(tenant.as_uuid())
    .bind(profile_id)
    .bind(passed.then_some(&digest))
    .execute(&mut **tx)
    .await?;
    if passed {
        log(tx, tenant, profile_id, "Fixture validation passed").await?;
    }
    let check = if valid && metered {
        let new = providers::NewCheck {
            kind: "profile_test",
            provider: checked.provider.id,
            profile_id: Some(profile_id),
            draft_digest: Some(&digest),
            spend_limit: spend_limit.unwrap_or(checked.cap),
        };
        let queued = providers::queue_check(tx, tenant, new).await?;
        log(tx, tenant, profile_id, "Metered draft test queued").await?;
        Some(queued)
    } else {
        None
    };
    Ok(ProfileTestDto {
        passed,
        draft_digest: digest,
        checks,
        projected_max_cost: checked.input.cap,
        probe_cost: "0.00".into(),
        check,
    })
}

/// Publishes the tested draft as an immutable revision. Active runs keep their pins.
pub async fn publish(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    profile_id: &str,
    draft_digest: &str,
    has_key: HasKey<'_>,
) -> Result<RoleProfileDto, StorageError> {
    get(tx, profile_id).await?;
    let refused = || api(ErrorCode::Conflict, NOT_TESTED);
    let draft = revisions(tx, profile_id)
        .await?
        .into_iter()
        .find(|r| r.status == "draft")
        .ok_or_else(refused)?;
    if draft.digest != draft_digest || draft.tested_digest.as_deref() != Some(draft_digest) {
        return Err(refused());
    }
    let provider = provider_of(tx, &draft.input.provider).await?;
    if !provider.ready(has_key) || !provider.models.contains(&draft.input.model) {
        return Err(refused());
    }
    for (from, to) in [("published", "superseded"), ("draft", "published")] {
        sqlx::query(
            "UPDATE desk.model_profile_version SET status = $4
              WHERE tenant_id = $1 AND profile_id = $2 AND status = $3",
        )
        .bind(tenant.as_uuid())
        .bind(profile_id)
        .bind(from)
        .bind(to)
        .execute(&mut **tx)
        .await?;
    }
    log(
        tx,
        tenant,
        profile_id,
        &format!("Published profile v{}", draft.revision),
    )
    .await?;
    get(tx, profile_id).await
}

/// Revokes the published revision. Runs pinned to it spend nothing more on the role; a new
/// tested draft can be published over it.
pub async fn revoke(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    profile_id: &str,
    why: &str,
) -> Result<RoleProfileDto, StorageError> {
    let why = providers::reason(why)?;
    get(tx, profile_id).await?;
    let revision: i32 = sqlx::query_scalar(
        "UPDATE desk.model_profile_version SET status = 'revoked'
          WHERE tenant_id = $1 AND profile_id = $2 AND status = 'published'
        RETURNING revision",
    )
    .bind(tenant.as_uuid())
    .bind(profile_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| api(ErrorCode::Conflict, NOTHING_PUBLISHED))?;
    log(
        tx,
        tenant,
        profile_id,
        &format!("Revoked profile v{revision}: {why}"),
    )
    .await?;
    get(tx, profile_id).await
}

// ---------------------------------------------------------------------------------------------
// Model routing (B4): the current route per role, staging one route, discard and bulk publish.

/// The route a role runs on next: the staged draft if any, else the published (or revoked) one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentRoute {
    pub role: RoleKey,
    pub profile_id: String,
    pub provider: ProviderId,
    pub model: String,
    pub staged: bool,
}

/// Every role of an environment with its current route, in role order.
pub async fn routes(
    tx: &mut Tx<'_>,
    environment: Environment,
) -> Result<Vec<CurrentRoute>, StorageError> {
    let mut out = Vec::new();
    for id in profile_ids(tx, environment).await? {
        let (_, role) = role_of(&id)?;
        let rows = revisions(tx, &id).await?;
        let draft = rows.iter().find(|r| r.status == "draft");
        let Some(current) = draft.or_else(|| shown_published(&rows)) else {
            continue;
        };
        out.push(CurrentRoute {
            role,
            profile_id: id.clone(),
            provider: current
                .input
                .provider
                .parse()
                .map_err(|_| DomainError::Invalid("stored provider id".into()))?,
            model: current.input.model.clone(),
            staged: draft.is_some(),
        });
    }
    out.sort_by_key(|r| r.role.index());
    Ok(out)
}

/// The revision `get` shows as published: the published one, else the newest revoked one.
fn shown_published(rows: &[Stored]) -> Option<&Stored> {
    rows.iter()
        .find(|r| r.status == "published")
        .or_else(|| rows.iter().rev().find(|r| r.status == "revoked"))
}

/// What staging one route did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageOutcome {
    /// A draft now holds the route.
    Staged,
    /// The route equals the published revision, so no draft remains (mock `stageQuiet`).
    Unchanged,
}

/// Stages `provider`/`model` on a role, keeping its other draft (else published) fields, with the
/// reasoning reset to `default` and a fallback equal to the new provider cleared (mock `setModel`).
/// Validation failures are `StorageError::Api` and change nothing.
pub async fn stage_route(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    profile_id: &str,
    provider: &ProviderRow,
    model: &str,
) -> Result<StageOutcome, StorageError> {
    let (_, role) = role_of(profile_id)?;
    let rows = revisions(tx, profile_id).await?;
    let published = shown_published(&rows).ok_or(StorageError::NotFound("model profile"))?;
    let draft = rows.iter().find(|r| r.status == "draft");
    let base = draft.unwrap_or(published).input.clone();
    let provider_id = provider.id.to_string();
    let input = ProfileInput {
        fallback: if base.fallback == provider_id {
            String::new()
        } else {
            base.fallback.clone()
        },
        provider: provider_id,
        model: model.to_string(),
        reason: "default".into(),
        ..base
    };
    let checked = check(tx, role, &input).await?;
    if checked.input == published.input {
        if draft.is_some() {
            delete_draft(tx, profile_id).await?;
        }
        return Ok(StageOutcome::Unchanged);
    }
    if draft.is_none_or(|d| d.input != checked.input) {
        upsert_draft(tx, tenant, profile_id, &checked).await?;
        log(tx, tenant, profile_id, &format!("Staged {model}")).await?;
    }
    Ok(StageOutcome::Staged)
}

async fn delete_draft(tx: &mut Tx<'_>, profile_id: &str) -> Result<(), StorageError> {
    sqlx::query(
        "DELETE FROM desk.model_profile_version
          WHERE tenant_id = desk.current_tenant() AND profile_id = $1 AND status = 'draft'",
    )
    .bind(profile_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Removes every staged draft of an environment. Returns the roles, in role order.
pub async fn discard_drafts(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    environment: Environment,
) -> Result<Vec<RoleKey>, StorageError> {
    let ids: Vec<String> = sqlx::query_scalar(
        "DELETE FROM desk.model_profile_version
          WHERE tenant_id = desk.current_tenant() AND environment = $1::desk.environment
            AND status = 'draft'
        RETURNING profile_id",
    )
    .bind(environment.as_str())
    .fetch_all(&mut **tx)
    .await?;
    let mut roles = Vec::with_capacity(ids.len());
    for id in &ids {
        roles.push(role_of(id)?.1);
        log(tx, tenant, id, "Discarded staged draft").await?;
    }
    roles.sort_by_key(|r| r.index());
    Ok(roles)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublishedRouteDto {
    pub role: RoleKey,
    pub rev: i32,
    pub model: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FailedRouteDto {
    pub role: RoleKey,
    pub message: String,
}

/// The result of a bulk publish: either every staged draft published, or none and the failures.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BulkPublishDto {
    pub published: Vec<PublishedRouteDto>,
    pub failed: Vec<FailedRouteDto>,
}

pub const METERED_PENDING: &str = "A metered check is queued. Publish after it passes.";

/// Tests every staged draft of an environment (an already tested draft keeps its result), then
/// publishes all of them, or none when any fails. Test results and queued metered checks are
/// kept either way; a failure while publishing is an error, which rolls the transaction back.
pub async fn publish_all(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    environment: Environment,
    has_key: HasKey<'_>,
) -> Result<BulkPublishDto, StorageError> {
    let mut ready = Vec::new();
    let mut failed = Vec::new();
    for route in routes(tx, environment)
        .await?
        .into_iter()
        .filter(|r| r.staged)
    {
        let fail = |message: String| FailedRouteDto {
            role: route.role,
            message,
        };
        let profile = get(tx, &route.profile_id).await?;
        let draft = profile
            .draft
            .ok_or(StorageError::NotFound("model profile draft"))?;
        if profile.draft_tested {
            let provider = provider_of(tx, &route.provider.to_string()).await?;
            if provider.ready(has_key) && provider.models.contains(&route.model) {
                ready.push((route.profile_id, draft.digest));
            } else {
                failed.push(fail(NOT_READY.into()));
            }
            continue;
        }
        match run_test(tx, tenant, &route.profile_id, None, None, has_key, true).await {
            Ok(result) if result.passed => ready.push((route.profile_id, result.draft_digest)),
            Ok(result) => {
                let message = result
                    .checks
                    .iter()
                    .find_map(|c| c.message.clone())
                    .unwrap_or_else(|| METERED_PENDING.into());
                failed.push(fail(message));
            }
            Err(StorageError::Api(e)) => failed.push(fail(e.message)),
            Err(StorageError::Conflict(message)) => failed.push(fail(message)),
            Err(e) => return Err(e),
        }
    }
    if !failed.is_empty() {
        return Ok(BulkPublishDto {
            published: Vec::new(),
            failed,
        });
    }
    let mut published = Vec::with_capacity(ready.len());
    for (profile_id, digest) in ready {
        let p = publish(tx, tenant, &profile_id, &digest, has_key).await?;
        published.push(PublishedRouteDto {
            role: p.role,
            rev: p.published.rev,
            model: p
                .published
                .input
                .get("model")
                .and_then(|m| m.as_str())
                .unwrap_or_default()
                .to_string(),
        });
    }
    Ok(BulkPublishDto {
        published,
        failed: Vec::new(),
    })
}

/// Records a passed metered test, if the draft is still the one that was tested and neither of
/// its providers changed or was disabled since the check was queued.
pub(crate) async fn record_tested(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    profile_id: &str,
    draft_digest: &str,
    queued_at: DateTime<Utc>,
) -> Result<(), StorageError> {
    let changed = sqlx::query(
        "UPDATE desk.model_profile_version v SET tested_digest = v.digest
          WHERE v.tenant_id = $1 AND v.profile_id = $2 AND v.status = 'draft' AND v.digest = $3
            AND NOT EXISTS (
              SELECT 1 FROM desk.model_provider p
               WHERE p.tenant_id = v.tenant_id
                 AND (p.provider_id = v.provider_id OR p.provider_id = v.fallback_provider_id)
                 AND (p.updated_at > $4 OR p.disabled_at IS NOT NULL))",
    )
    .bind(tenant.as_uuid())
    .bind(profile_id)
    .bind(draft_digest)
    .bind(queued_at)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if changed == 1 {
        log(tx, tenant, profile_id, "Metered draft test passed").await?;
    }
    Ok(())
}
