//! Owner: task D. Model providers and their capability catalog. Session keys never reach storage.
use crate::runs_read::decimal_str;
use crate::tx::Tx;
use crate::StorageError;
use chrono::{DateTime, Utc};
use domain::error::{ApiError, ErrorCode};
use domain::ids::{ProviderId, TenantId};
use domain::money::parse_decimal;
use rust_decimal::Decimal;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use sqlx::Row;
use uuid::Uuid;

pub const NAME_AND_MODELS: &str = "Enter a name and at least one model identifier.";
pub const BAD_URL: &str = "Enter a valid endpoint URL.";
pub const BAD_URL_PARTS: &str =
    "Use an HTTP(S) base URL without embedded credentials or query parameters.";
pub const RETAIN_MODELS: &str = "Retain models assigned to published agent profiles.";
pub const BAD_METHOD: &str = "Choose fixture, session or vault credentials for this provider.";
pub const NEEDS_KEY: &str = "Re-enter a session demo key first.";
pub const CATALOG_REVISION: &str = "fixture-catalog@1";
pub const INSECURE_URL: &str =
    "Use HTTPS. Plain HTTP is allowed only for loopback hosts and the Ollama service.";
pub const DISABLED: &str = "The provider is disabled.";
pub const ALREADY_DISABLED: &str = "The provider is already disabled.";
pub const NOT_DISABLED: &str = "The provider is not disabled.";
pub const BAD_REASON: &str = "Enter a reason of 1 to 500 characters.";
pub const CHECK_FINISHED: &str = "The check already finished with a different result.";
pub const DRAFT_CHANGED: &str = "The draft changed since the check was queued.";
/// Refusal of the credential of a connection that has not passed its check since its last change.
pub const NOT_VERIFIED: &str =
    "The provider connection is not verified. Test the connection first.";
/// Start of the 409 that names the published profiles a connection change would retarget.
pub const IN_USE: &str = "Published agent profiles use this connection";
/// Most model identifiers a passed provider check adds to a connection.
const MAX_PROBED_MODELS: usize = 100;
/// Most a queued provider probe may spend, in USD.
pub const PROBE_SPEND_LIMIT_USD: Decimal = Decimal::from_parts(1, 0, 0, false, 2);

/// (stored provider_type, prototype display name)
const TYPES: [(&str, &str); 7] = [
    ("openai", "OpenAI"),
    ("anthropic", "Anthropic"),
    ("google", "Google"),
    ("openrouter", "OpenRouter"),
    ("ollama", "Ollama"),
    ("groq", "Groq"),
    ("custom", "Custom"),
];

/// Says whether API memory holds a session key for a provider.
pub type HasKey<'a> = &'a (dyn Fn(ProviderId) -> bool + Send + Sync);

/// OpenAPI `ProviderInput`. Not `Debug`: `key` is a secret.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderInput {
    pub name: String,
    #[serde(rename = "type")]
    pub provider_type: String,
    pub endpoint: String,
    pub method: String,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default, rename = "ref")]
    pub credential_ref: Option<String>,
    pub models: String,
}

/// OpenAPI `Provider`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderDto {
    pub id: ProviderId,
    pub name: String,
    #[serde(rename = "type")]
    pub provider_type: String,
    pub endpoint: String,
    pub models: Vec<String>,
    pub credential: String,
    pub credential_label: String,
    pub verified: bool,
    pub assigned_roles: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled_reason: Option<String>,
    /// The latest queued or finished provider probe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_check: Option<ModelCheckDto>,
}

/// A stored provider row.
#[derive(Debug, Clone)]
pub struct ProviderRow {
    pub id: ProviderId,
    pub name: String,
    /// Lowercase `provider_type`.
    pub kind: String,
    pub endpoint: String,
    pub models: Vec<String>,
    pub method: String,
    pub credential_ref: Option<String>,
    pub verified: bool,
    pub assigned_roles: i64,
    pub disabled_at: Option<DateTime<Utc>>,
    pub disabled_reason: Option<String>,
    pub last_check: Option<ModelCheckDto>,
}

impl ProviderRow {
    /// Enabled, verified and, for session credentials, the key is loaded (prototype
    /// `providerReady`).
    pub fn ready(&self, has_key: HasKey<'_>) -> bool {
        self.disabled_at.is_none()
            && self.verified
            && (self.method != "session" || has_key(self.id))
    }

    pub fn dto(&self, has_key: HasKey<'_>) -> ProviderDto {
        let credential_label = match self.method.as_str() {
            "fixture" => "Built-in fixture",
            "session" if has_key(self.id) => "Session key loaded",
            "session" => "Re-enter session key",
            "none" => "None",
            _ => "Vault reference",
        };
        ProviderDto {
            id: self.id,
            name: self.name.clone(),
            provider_type: TYPES
                .iter()
                .find(|(k, _)| *k == self.kind)
                .map_or("Custom", |(_, label)| label)
                .to_string(),
            endpoint: self.endpoint.clone(),
            models: self.models.clone(),
            credential: self
                .credential_ref
                .clone()
                .unwrap_or_else(|| self.method.clone()),
            credential_label: credential_label.to_string(),
            verified: self.verified,
            assigned_roles: self.assigned_roles,
            disabled_at: self.disabled_at,
            disabled_reason: self.disabled_reason.clone(),
            last_check: self.last_check.clone(),
        }
    }
}

fn invalid(message: &str) -> StorageError {
    StorageError::Api(ApiError::new(ErrorCode::Validation, message))
}

const SELECT: &str =
    "SELECT p.provider_id, p.name, p.provider_type, p.endpoint, p.models, p.credential_method,
        p.credential_ref, p.verified, p.disabled_at, p.disabled_reason,
        (SELECT count(*) FROM desk.model_profile_version v
          WHERE v.tenant_id = p.tenant_id AND v.provider_id = p.provider_id AND v.status = 'published')
        AS assigned_roles
   FROM desk.model_provider p WHERE p.tenant_id = desk.current_tenant()";

fn from_row(r: sqlx::postgres::PgRow) -> Result<ProviderRow, StorageError> {
    Ok(ProviderRow {
        id: ProviderId::from_uuid(r.try_get("provider_id")?),
        name: r.try_get("name")?,
        kind: r.try_get("provider_type")?,
        endpoint: r.try_get("endpoint")?,
        models: r.try_get("models")?,
        method: r.try_get("credential_method")?,
        credential_ref: r.try_get("credential_ref")?,
        verified: r.try_get("verified")?,
        assigned_roles: r.try_get("assigned_roles")?,
        disabled_at: r.try_get("disabled_at")?,
        disabled_reason: r.try_get("disabled_reason")?,
        last_check: None,
    })
}

pub async fn list(tx: &mut Tx<'_>) -> Result<Vec<ProviderRow>, StorageError> {
    let sql = format!("{SELECT} ORDER BY p.sort_order, p.provider_id");
    let mut rows = sqlx::query(&sql)
        .fetch_all(&mut **tx)
        .await?
        .into_iter()
        .map(from_row)
        .collect::<Result<Vec<_>, _>>()?;
    for row in &mut rows {
        row.last_check = last_probe(tx, row.id).await?;
    }
    Ok(rows)
}

pub async fn find(tx: &mut Tx<'_>, id: ProviderId) -> Result<Option<ProviderRow>, StorageError> {
    let sql = format!("{SELECT} AND p.provider_id = $1");
    let row = sqlx::query(&sql)
        .bind(id.as_uuid())
        .fetch_optional(&mut **tx)
        .await?
        .map(from_row)
        .transpose()?;
    let Some(mut row) = row else { return Ok(None) };
    row.last_check = last_probe(tx, id).await?;
    Ok(Some(row))
}

pub async fn get(tx: &mut Tx<'_>, id: ProviderId) -> Result<ProviderRow, StorageError> {
    find(tx, id)
        .await?
        .ok_or(StorageError::NotFound("provider"))
}

struct Clean {
    name: String,
    kind: &'static str,
    endpoint: String,
    models: Vec<String>,
    method: String,
    credential_ref: Option<String>,
}

/// Hosts a key may reach unencrypted: loopback and the compose `ollama` service.
fn plain_http_allowed(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(host)) => matches!(host, "localhost" | "ollama"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// The prototype providerForm checks, in its order. `retained` are the models published
/// profiles use.
fn validate(input: &ProviderInput, retained: &[String]) -> Result<Clean, StorageError> {
    let mut models: Vec<String> = Vec::new();
    for model in input
        .models
        .split(',')
        .map(str::trim)
        .filter(|m| !m.is_empty())
    {
        if !models.iter().any(|m| m == model) {
            models.push(model.to_string());
        }
    }
    let name = input.name.trim().to_string();
    if models.is_empty() || name.is_empty() || name.chars().count() > 70 {
        return Err(invalid(NAME_AND_MODELS));
    }
    let url = url::Url::parse(input.endpoint.trim()).map_err(|_| invalid(BAD_URL))?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some_and(|q| !q.is_empty())
        || url.fragment().is_some_and(|f| !f.is_empty())
    {
        return Err(invalid(BAD_URL_PARTS));
    }
    if url.scheme() == "http" && !plain_http_allowed(&url) {
        return Err(invalid(INSECURE_URL));
    }
    if retained.iter().any(|m| !models.contains(m)) {
        return Err(invalid(RETAIN_MODELS));
    }
    let (kind, _) = TYPES
        .iter()
        .find(|(_, label)| *label == input.provider_type)
        .ok_or_else(|| invalid("Choose a listed provider type."))?;
    let credential_ref = match input.method.as_str() {
        "none" if !matches!(*kind, "custom" | "ollama") => return Err(invalid(BAD_METHOD)),
        "fixture" | "session" | "none" => None,
        "vault" => Some(
            input
                .credential_ref
                .as_deref()
                .map(str::trim)
                .filter(|r| {
                    r.strip_prefix("vault:")
                        .is_some_and(|rest| !rest.is_empty())
                })
                .ok_or_else(|| invalid(BAD_METHOD))?
                .to_string(),
        ),
        _ => return Err(invalid(BAD_METHOD)),
    };
    let mut endpoint = url;
    endpoint.set_query(None);
    endpoint.set_fragment(None);
    Ok(Clean {
        name,
        kind,
        endpoint: endpoint.to_string(),
        models,
        method: input.method.clone(),
        credential_ref,
    })
}

/// R-F F4: a published profile (and every run that pins a revision) reads its provider's current
/// type, endpoint and credential method. Changing any of them would send those roles somewhere
/// they were never tested, so the save is refused and names them; the profiles are republished
/// on another connection first, or a new connection is created. A name, model list or vault
/// reference change stays possible. Not covered: a superseded revision pinned only by a run
/// that has ended (its outcome review, or a Market run's commentary); such a call still needs
/// the changed connection to pass its check again before any credential is served.
async fn refuse_retarget(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    before: &ProviderRow,
    input: &ProviderInput,
) -> Result<(), StorageError> {
    let kind = TYPES
        .iter()
        .find(|(_, label)| *label == input.provider_type)
        .map(|(kind, _)| *kind);
    // Compared as URLs: a seeded endpoint is stored as written, a saved one normalised.
    let endpoint = url::Url::parse(input.endpoint.trim()).ok();
    let stored = url::Url::parse(&before.endpoint).ok();
    // An input that does not parse is refused by `validate` with its own message.
    let same = kind.is_none_or(|k| k == before.kind)
        && endpoint.is_none_or(|e| Some(e) == stored)
        && input.method == before.method;
    if same {
        return Ok(());
    }
    // In use: a published revision, or any revision a run that has not ended still pins.
    let users: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT v.profile_id FROM desk.model_profile_version v
          WHERE v.tenant_id = $1 AND (v.provider_id = $2 OR v.fallback_provider_id = $2)
            AND (v.status = 'published' OR EXISTS (
                  SELECT 1 FROM desk.workflow_run r
                   CROSS JOIN LATERAL jsonb_array_elements(r.profile_pins) pin
                   WHERE r.tenant_id = v.tenant_id
                     AND r.status NOT IN ('Closed','Declined','Abstained')
                     AND pin->>'profile_id' = v.profile_id
                     AND (pin->>'revision')::int = v.revision))
          ORDER BY v.profile_id",
    )
    .bind(tenant.as_uuid())
    .bind(before.id.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    if users.is_empty() {
        return Ok(());
    }
    Err(StorageError::Conflict(format!(
        "{IN_USE}: {}. Its type, endpoint and credential method cannot change while they do \
         (or while a run that has not ended pins them). Add a new connection, or publish those \
         profiles on another connection first.",
        users.join(", ")
    )))
}

/// Creates (`id = None`) or updates a provider. It is unverified until probed, and every draft
/// has to be tested again.
pub async fn save(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    id: Option<ProviderId>,
    input: &ProviderInput,
) -> Result<ProviderRow, StorageError> {
    let retained: Vec<String> = match id {
        Some(id) => {
            let before = get(tx, id).await?;
            refuse_retarget(tx, tenant, &before, input).await?;
            sqlx::query_scalar(
                "SELECT DISTINCT model FROM desk.model_profile_version
                  WHERE tenant_id = $1 AND provider_id = $2 AND status = 'published'",
            )
            .bind(tenant.as_uuid())
            .bind(id.as_uuid())
            .fetch_all(&mut **tx)
            .await?
        }
        None => Vec::new(),
    };
    let clean = validate(input, &retained)?;
    let new = id.is_none();
    let id = id.unwrap_or_else(ProviderId::new_v4);
    let sql = if new {
        "INSERT INTO desk.model_provider (tenant_id, provider_id, name, provider_type, endpoint,
           models, credential_method, credential_ref, sort_order)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,
           (SELECT COALESCE(max(sort_order), -1) + 1 FROM desk.model_provider WHERE tenant_id = $1))"
    } else {
        "UPDATE desk.model_provider SET name = $3, provider_type = $4, endpoint = $5, models = $6,
           credential_method = $7, credential_ref = $8, verified = false, verified_at = NULL,
           updated_at = now()
         WHERE tenant_id = $1 AND provider_id = $2"
    };
    sqlx::query(sql)
        .bind(tenant.as_uuid())
        .bind(id.as_uuid())
        .bind(&clean.name)
        .bind(clean.kind)
        .bind(&clean.endpoint)
        .bind(&clean.models)
        .bind(&clean.method)
        .bind(&clean.credential_ref)
        .execute(&mut **tx)
        .await?;
    sqlx::query(
        "UPDATE desk.model_profile_version SET tested_digest = NULL
          WHERE tenant_id = $1 AND status = 'draft'",
    )
    .bind(tenant.as_uuid())
    .execute(&mut **tx)
    .await?;
    crate::activity::log(
        tx,
        tenant,
        "Provider",
        &format!("{} · Connection saved", clean.name),
        Utc::now(),
        None,
    )
    .await?;
    get(tx, id).await
}

/// Offline configuration check.
pub async fn probe(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    id: ProviderId,
    has_key: HasKey<'_>,
) -> Result<ProviderRow, StorageError> {
    let row = get(tx, id).await?;
    if row.method == "session" && !has_key(id) {
        return Err(StorageError::Conflict(NEEDS_KEY.into()));
    }
    sqlx::query(
        "UPDATE desk.model_provider SET verified = true, verified_at = now(), updated_at = now()
          WHERE tenant_id = $1 AND provider_id = $2",
    )
    .bind(tenant.as_uuid())
    .bind(id.as_uuid())
    .execute(&mut **tx)
    .await?;
    crate::activity::log(
        tx,
        tenant,
        "Provider",
        &format!("{} · Passed offline configuration check", row.name),
        Utc::now(),
        None,
    )
    .await?;
    get(tx, id).await
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Range {
    pub min: i64,
    pub max: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReasoningDto {
    pub kind: String,
    pub label: String,
    pub allowed_values: Vec<String>,
    pub range: Option<Range>,
    pub help: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisabledControl {
    pub control: String,
    pub reason: String,
}

/// OpenAPI `ModelCapabilities`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelCapabilitiesDto {
    pub provider_type: String,
    pub model: String,
    pub reasoning: ReasoningDto,
    pub max_output_tokens: Range,
    pub supports_temperature: bool,
    pub supports_structured_output: bool,
    pub disabled_controls: Vec<DisabledControl>,
    pub refreshed_at: DateTime<Utc>,
    pub source_revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// Reasoning control by provider type (prototype `presets[type][2]`).
pub fn reasoning(kind: &str) -> ReasoningDto {
    let (control, label, values): (&str, &str, &[&str]) = match kind {
        "openai" | "openrouter" | "groq" => (
            "effort",
            "Reasoning effort",
            &["default", "low", "medium", "high"],
        ),
        "anthropic" => (
            "adaptive",
            "Adaptive thinking effort",
            &["default", "low", "medium", "high"],
        ),
        "google" => ("tokens", "Thinking budget · tokens", &["default"]),
        "ollama" => (
            "toggle",
            "Thinking mode",
            &["default", "enabled", "disabled"],
        ),
        _ => ("none", "Reasoning control", &["default"]),
    };
    ReasoningDto {
        kind: control.into(),
        label: label.into(),
        allowed_values: values.iter().map(|v| v.to_string()).collect(),
        range: (control == "tokens").then_some(Range { min: 0, max: 32768 }),
        help: (control == "none").then(|| "No additional control in this fixture.".into()),
    }
}

impl ReasoningDto {
    pub fn accepts(&self, value: &str) -> bool {
        self.allowed_values.iter().any(|v| v == value)
            || self.range.as_ref().is_some_and(|r| {
                value
                    .parse::<i64>()
                    .is_ok_and(|v| (r.min..=r.max).contains(&v))
            })
    }
}

/// The static capability registry: (provider type, model, provider type whose reasoning
/// control the model has). Revision `CATALOG_REVISION`.
const MODELS: [(&str, &str, &str); 8] = [
    ("openai", "openai-reasoning-demo", "openai"),
    ("openai", "openai-basic-demo", "custom"),
    ("anthropic", "claude-adaptive-demo", "anthropic"),
    ("google", "gemini-thinking-demo", "google"),
    ("openrouter", "router-model-demo", "openrouter"),
    ("ollama", "local-research-demo", "ollama"),
    ("groq", "groq-reasoning-demo", "groq"),
    ("custom", "custom-model-demo", "custom"),
];

/// `ModelCapabilities.source` of a model the registry does not list.
pub const TYPE_DEFAULT_SOURCE: &str = "provider_type_default";

/// Groq model ids that accept `reasoning_effort` low/medium/high. Needs verification against
/// the real API: Groq documents the parameter for its `openai/gpt-oss-*` models; every other
/// Groq model is treated as having no reasoning control (R-F F3).
const GROQ_EFFORT_PREFIX: &str = "openai/gpt-oss";

/// The model's reasoning control, and whether the registry lists the model. An unlisted model
/// gets its provider type's default, except on Groq, where reasoning is a property of the
/// model: an unknown Groq model has no reasoning control.
pub fn model_reasoning(kind: &str, model: &str) -> (ReasoningDto, bool) {
    match MODELS.iter().find(|(k, m, _)| *k == kind && *m == model) {
        Some((_, _, like)) => (reasoning(like), true),
        None if kind == "groq" && !model.starts_with(GROQ_EFFORT_PREFIX) => {
            let mut none = reasoning("custom");
            none.help = Some("This model has no reasoning control.".into());
            (none, false)
        }
        None => (reasoning(kind), false),
    }
}

/// Capabilities of a model in the provider's catalog.
pub async fn capabilities(
    tx: &mut Tx<'_>,
    id: ProviderId,
    model: &str,
    now: DateTime<Utc>,
) -> Result<ModelCapabilitiesDto, StorageError> {
    let row = get(tx, id).await?;
    if !row.models.iter().any(|m| m == model) {
        return Err(StorageError::NotFound("model"));
    }
    let (reasoning, listed) = model_reasoning(&row.kind, model);
    let reason = match reasoning.kind.as_str() {
        "effort" => "Not supported with reasoning effort on this model.",
        "adaptive" => "Not supported with adaptive thinking on this model.",
        _ => "Not available in this fixture catalog.",
    };
    Ok(ModelCapabilitiesDto {
        provider_type: row.kind,
        model: model.to_string(),
        reasoning,
        max_output_tokens: Range {
            min: 64,
            max: 65536,
        },
        supports_temperature: false,
        supports_structured_output: true,
        disabled_controls: vec![DisabledControl {
            control: "temperature".into(),
            reason: reason.into(),
        }],
        refreshed_at: now,
        source_revision: CATALOG_REVISION.into(),
        source: (!listed).then(|| TYPE_DEFAULT_SOURCE.into()),
    })
}

/// A trimmed operator reason (contract `ReasonInput`).
pub(crate) fn reason(text: &str) -> Result<&str, StorageError> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > 500 {
        return Err(invalid(BAD_REASON));
    }
    Ok(text)
}

/// Emergency disable: the provider is not ready and gets no probe until it is enabled.
pub async fn disable(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    id: ProviderId,
    why: &str,
) -> Result<ProviderRow, StorageError> {
    let why = reason(why)?;
    let row = get(tx, id).await?;
    let changed = sqlx::query(
        "UPDATE desk.model_provider SET disabled_at = now(), disabled_reason = $3
          WHERE tenant_id = $1 AND provider_id = $2 AND disabled_at IS NULL",
    )
    .bind(tenant.as_uuid())
    .bind(id.as_uuid())
    .bind(why)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if changed == 0 {
        return Err(StorageError::Conflict(ALREADY_DISABLED.into()));
    }
    log(tx, tenant, &format!("{} · Disabled: {why}", row.name)).await?;
    get(tx, id).await
}

pub async fn enable(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    id: ProviderId,
) -> Result<ProviderRow, StorageError> {
    let row = get(tx, id).await?;
    let changed = sqlx::query(
        "UPDATE desk.model_provider SET disabled_at = NULL, disabled_reason = NULL
          WHERE tenant_id = $1 AND provider_id = $2 AND disabled_at IS NOT NULL",
    )
    .bind(tenant.as_uuid())
    .bind(id.as_uuid())
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if changed == 0 {
        return Err(StorageError::Conflict(NOT_DISABLED.into()));
    }
    log(tx, tenant, &format!("{} · Enabled", row.name)).await?;
    get(tx, id).await
}

async fn log(tx: &mut Tx<'_>, tenant: TenantId, message: &str) -> Result<(), StorageError> {
    crate::activity::log(tx, tenant, "Provider", message, Utc::now(), None).await
}

/// OpenAPI `ModelCheck`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelCheckDto {
    pub check_id: Uuid,
    pub kind: String,
    pub status: String,
    pub cost_usd: String,
    pub detail: Value,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

/// internal.v1 `ModelCheckResult`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckResultInput {
    pub passed: bool,
    pub detail: serde_json::Map<String, Value>,
    #[serde(deserialize_with = "decimal_string")]
    pub cost_usd: Decimal,
    pub usage_attempt_ids: Vec<Uuid>,
}

fn decimal_string<'de, D: Deserializer<'de>>(d: D) -> Result<Decimal, D::Error> {
    parse_decimal(&String::deserialize(d)?).map_err(serde::de::Error::custom)
}

const CHECK_SELECT: &str =
    "SELECT check_id, kind, status, cost_usd, detail, created_at, finished_at
   FROM desk.model_check WHERE tenant_id = desk.current_tenant()";

/// Server bookkeeping kept in `detail`: `model_check.profile_id` is a uuid column, and profile
/// ids are text.
const PROFILE_KEY: &str = "profile_id";

fn check_from_row(r: sqlx::postgres::PgRow) -> Result<ModelCheckDto, StorageError> {
    Ok(ModelCheckDto {
        check_id: r.try_get("check_id")?,
        kind: r.try_get("kind")?,
        status: r.try_get("status")?,
        cost_usd: decimal_str(r.try_get("cost_usd")?),
        detail: r.try_get("detail")?,
        created_at: r.try_get("created_at")?,
        finished_at: r.try_get("finished_at")?,
    })
}

pub async fn get_check(tx: &mut Tx<'_>, check: Uuid) -> Result<ModelCheckDto, StorageError> {
    let sql = format!("{CHECK_SELECT} AND check_id = $1");
    sqlx::query(&sql)
        .bind(check)
        .fetch_optional(&mut **tx)
        .await?
        .map(check_from_row)
        .transpose()?
        .ok_or(StorageError::NotFound("model check"))
}

/// internal.v1 `ModelCheckJobDetail.provider`. No credential.
#[derive(Debug, Clone, Serialize)]
pub struct CheckProviderDto {
    pub id: ProviderId,
    #[serde(rename = "type")]
    pub provider_type: String,
    pub endpoint: String,
}

/// internal.v1 `ModelCheckJobDetail`: what the research worker needs to run a check.
#[derive(Debug, Clone, Serialize)]
pub struct CheckJobDetailDto {
    pub check_id: Uuid,
    pub kind: String,
    pub status: String,
    pub provider: CheckProviderDto,
    pub model: Option<String>,
    /// The draft under test (model-profile.v1).
    pub profile: Option<Value>,
    pub spend_limit: String,
}

/// Refused when the provider is disabled, or the draft is no longer the one that was queued.
pub async fn check_job_detail(
    tx: &mut Tx<'_>,
    check: Uuid,
) -> Result<CheckJobDetailDto, StorageError> {
    let row = sqlx::query(
        "SELECT kind, status, provider_id, draft_digest, spend_limit_usd, detail
           FROM desk.model_check WHERE tenant_id = desk.current_tenant() AND check_id = $1",
    )
    .bind(check)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("model check"))?;
    let kind: String = row.try_get("kind")?;
    let provider = get(tx, ProviderId::from_uuid(row.try_get("provider_id")?)).await?;
    if provider.disabled_at.is_some() {
        return Err(StorageError::Conflict(DISABLED.into()));
    }
    let (model, profile) = if kind == "profile_test" {
        let detail: Value = row.try_get("detail")?;
        let profile_id = detail[PROFILE_KEY].as_str();
        let revision: i32 = sqlx::query_scalar(
            "SELECT revision FROM desk.model_profile_version
              WHERE tenant_id = desk.current_tenant() AND profile_id = $1 AND status = 'draft'
                AND digest = $2",
        )
        .bind(profile_id)
        .bind(row.try_get::<Option<String>, _>("draft_digest")?)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| StorageError::Conflict(DRAFT_CHANGED.into()))?;
        let pin = serde_json::json!([{ "profile_id": profile_id, "revision": revision }]);
        let profile = crate::research::pinned_profiles(tx, &pin)
            .await?
            .pop()
            .ok_or(StorageError::NotFound("model profile"))?;
        let model = profile["model_ref"].as_str().map(str::to_owned);
        (model, Some(profile))
    } else {
        (None, None)
    };
    Ok(CheckJobDetailDto {
        check_id: check,
        kind,
        status: row.try_get("status")?,
        provider: CheckProviderDto {
            id: provider.id,
            provider_type: provider.kind,
            endpoint: provider.endpoint,
        },
        model,
        profile,
        spend_limit: decimal_str(row.try_get("spend_limit_usd")?),
    })
}

async fn last_probe(
    tx: &mut Tx<'_>,
    id: ProviderId,
) -> Result<Option<ModelCheckDto>, StorageError> {
    let sql = format!(
        "{CHECK_SELECT} AND provider_id = $1 AND kind = 'provider_probe'
          ORDER BY created_at DESC, check_id LIMIT 1"
    );
    sqlx::query(&sql)
        .bind(id.as_uuid())
        .fetch_optional(&mut **tx)
        .await?
        .map(check_from_row)
        .transpose()
}

pub(crate) struct NewCheck<'a> {
    pub kind: &'a str,
    pub provider: ProviderId,
    pub profile_id: Option<&'a str>,
    pub draft_digest: Option<&'a str>,
    pub spend_limit: Decimal,
}

/// Queues a check and the `model.check` job the research worker runs. A check belongs to no
/// run, so the job's `run_id` is the check id.
pub(crate) async fn queue_check(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    new: NewCheck<'_>,
) -> Result<ModelCheckDto, StorageError> {
    let check = Uuid::new_v4();
    let detail = match new.profile_id {
        Some(id) => serde_json::json!({ PROFILE_KEY: id }),
        None => serde_json::json!({}),
    };
    sqlx::query(
        "INSERT INTO desk.model_check (tenant_id, check_id, kind, provider_id, draft_digest,
           spend_limit_usd, detail)
         VALUES ($1,$2,$3,$4,$5,$6,$7)",
    )
    .bind(tenant.as_uuid())
    .bind(check)
    .bind(new.kind)
    .bind(new.provider.as_uuid())
    .bind(new.draft_digest)
    .bind(new.spend_limit)
    .bind(detail)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO desk.research_job (tenant_id, run_id, kind, dedupe_key, payload)
         VALUES ($1,$2,'model.check','check',$3)",
    )
    .bind(tenant.as_uuid())
    .bind(check)
    .bind(serde_json::json!({ "check_id": check }))
    .execute(&mut **tx)
    .await?;
    get_check(tx, check).await
}

/// Fixture credentials are checked offline at once; every other provider is probed by the
/// research worker and stays as it is until that check passes.
pub async fn probe_or_queue(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    id: ProviderId,
    has_key: HasKey<'_>,
) -> Result<ProviderRow, StorageError> {
    let row = get(tx, id).await?;
    if row.disabled_at.is_some() {
        return Err(StorageError::Conflict(DISABLED.into()));
    }
    if row.method == "fixture" {
        return probe(tx, tenant, id, has_key).await;
    }
    if row.method == "session" && !has_key(id) {
        return Err(StorageError::Conflict(NEEDS_KEY.into()));
    }
    let new = NewCheck {
        kind: "provider_probe",
        provider: id,
        profile_id: None,
        draft_digest: None,
        spend_limit: PROBE_SPEND_LIMIT_USD,
    };
    queue_check(tx, tenant, new).await?;
    log(tx, tenant, &format!("{} · Provider check queued", row.name)).await?;
    get(tx, id).await
}

/// R-F F3: the provider's own model list (`detail.models` of a passed probe) becomes selectable
/// on the connection, so no list of real model ids is kept in the seed. Ids are appended after
/// the existing ones (the first model is the fallback model of profiles that fall back to this
/// connection, so the order never changes) and `updated_at` stays, like the verification itself.
async fn add_probed_models(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    provider: ProviderId,
    detail: &Value,
) -> Result<(), StorageError> {
    let mut models: Vec<String> = sqlx::query_scalar(
        "SELECT models FROM desk.model_provider
          WHERE tenant_id = $1 AND provider_id = $2 FOR UPDATE",
    )
    .bind(tenant.as_uuid())
    .bind(provider.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    let known = models.len();
    let probed = detail["models"].as_array().into_iter().flatten();
    for id in probed.filter_map(Value::as_str).take(MAX_PROBED_MODELS) {
        // the connection form lists models comma-separated
        let usable = !id.is_empty()
            && id.len() <= 200
            && id.trim() == id
            && !id.contains(',')
            && !id.chars().any(char::is_control);
        if usable && !models.iter().any(|m| m == id) {
            models.push(id.to_string());
        }
    }
    if models.len() > known {
        sqlx::query(
            "UPDATE desk.model_provider SET models = $3
              WHERE tenant_id = $1 AND provider_id = $2",
        )
        .bind(tenant.as_uuid())
        .bind(provider.as_uuid())
        .bind(&models)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

/// How long a queued provider probe may ask for the credential of an unverified connection (m2).
pub const PROBE_CREDENTIAL_WINDOW_SECS: i64 = 300;

/// Whether a provider check is queued for the connection as it now stands: the one case in which
/// the credential of an unverified connection is served (to the check itself). m2: only while the
/// probe is younger than [`PROBE_CREDENTIAL_WINDOW_SECS`] on the database clock; an older probe
/// that never ran serves nothing (the user checks the connection again).
pub async fn probe_is_queued(tx: &mut Tx<'_>, id: ProviderId) -> Result<bool, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.model_check c
            JOIN desk.model_provider p USING (tenant_id, provider_id)
           WHERE c.tenant_id = desk.current_tenant() AND c.provider_id = $1
             AND c.kind = 'provider_probe' AND c.status = 'queued'
             AND c.created_at >= p.updated_at
             AND c.created_at > now() - make_interval(secs => $2))",
    )
    .bind(id.as_uuid())
    .bind(PROBE_CREDENTIAL_WINDOW_SECS as f64)
    .fetch_one(&mut **tx)
    .await?)
}

/// Stores the worker's result. A pass within the spend limit verifies the provider or marks the
/// draft tested, unless either changed (or was disabled) after the check was queued. A cost over
/// the limit is stored as failed.
pub async fn submit_check_result(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    check: Uuid,
    result: &CheckResultInput,
) -> Result<ModelCheckDto, StorageError> {
    if result.cost_usd < Decimal::ZERO {
        return Err(invalid("The cost cannot be negative."));
    }
    let row = sqlx::query(
        "SELECT kind, provider_id, draft_digest, status, spend_limit_usd, cost_usd, detail,
                created_at
           FROM desk.model_check WHERE tenant_id = $1 AND check_id = $2 FOR UPDATE",
    )
    .bind(tenant.as_uuid())
    .bind(check)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("model check"))?;
    let kind: String = row.try_get("kind")?;
    let provider = ProviderId::from_uuid(row.try_get("provider_id")?);
    let digest: Option<String> = row.try_get("draft_digest")?;
    let status: String = row.try_get("status")?;
    let limit: Decimal = row.try_get("spend_limit_usd")?;
    let stored: Value = row.try_get("detail")?;
    let queued_at: DateTime<Utc> = row.try_get("created_at")?;

    let over = result.cost_usd > limit;
    let passed = result.passed && !over;
    let new_status = if passed { "passed" } else { "failed" };
    let mut detail = result.detail.clone();
    detail.remove(PROFILE_KEY);
    let profile_id = stored[PROFILE_KEY].as_str();
    if let Some(id) = profile_id {
        detail.insert(PROFILE_KEY.into(), id.into());
    }
    detail.insert(
        "usage_attempt_ids".into(),
        serde_json::json!(result.usage_attempt_ids),
    );
    if over {
        detail.insert("error".into(), "spend_limit_exceeded".into());
    }
    let detail = Value::Object(detail);

    if status != "queued" {
        let cost: Decimal = row.try_get("cost_usd")?;
        if status == new_status && cost == result.cost_usd && stored == detail {
            return get_check(tx, check).await;
        }
        return Err(StorageError::Conflict(CHECK_FINISHED.into()));
    }
    sqlx::query(
        "UPDATE desk.model_check SET status = $3, cost_usd = $4, detail = $5, finished_at = now()
          WHERE tenant_id = $1 AND check_id = $2",
    )
    .bind(tenant.as_uuid())
    .bind(check)
    .bind(new_status)
    .bind(result.cost_usd)
    .bind(&detail)
    .execute(&mut **tx)
    .await?;

    if kind == "provider_probe" {
        let name = get(tx, provider).await?.name;
        if !passed {
            log(tx, tenant, &format!("{name} · Provider check failed")).await?;
        } else {
            // `updated_at` stays: other checks queued for this connection are still current.
            let verified = sqlx::query(
                "UPDATE desk.model_provider SET verified = true, verified_at = now()
                  WHERE tenant_id = $1 AND provider_id = $2 AND updated_at <= $3
                    AND disabled_at IS NULL",
            )
            .bind(tenant.as_uuid())
            .bind(provider.as_uuid())
            .bind(queued_at)
            .execute(&mut **tx)
            .await?
            .rows_affected();
            if verified == 1 {
                add_probed_models(tx, tenant, provider, &detail).await?;
                log(tx, tenant, &format!("{name} · Passed provider check")).await?;
            }
        }
    } else if let (true, Some(profile_id), Some(digest)) = (passed, profile_id, digest) {
        crate::profiles::record_tested(tx, tenant, profile_id, &digest, queued_at).await?;
    }
    get_check(tx, check).await
}
