//! Fresh-install workspace (prototype `initial()`). Owner connection; every write runs in a
//! tenant-scoped transaction because RLS is forced.
use crate::{tx, StorageError};
use chrono::{Duration, Utc};
use domain::digest::{canonical_digest, sha256_hex};
use domain::enums::RoleKey;
use domain::error::DomainError;
use domain::fixture::SessionFixture;
use domain::ids::{AccountId, ConnectionId, MandateId, ProviderId, TenantId, UserId};
use domain::money::{fmt2, parse_decimal};
use domain::policy::MandatePolicy;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::path::Path;
use uuid::Uuid;

/// `connections` order: simulator, alpaca, robinhood_mcp. `providers` follow `sort_order`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeedIds {
    pub tenant: TenantId,
    pub user: UserId,
    pub paper_account: AccountId,
    pub live_account: AccountId,
    pub mandate: MandateId,
    pub providers: Vec<ProviderId>,
    pub connections: [ConnectionId; 3],
}

/// Scopes of the workspace owner (OpenAPI getMe).
pub const OWNER_SCOPES: [&str; 18] = [
    "mandate:write",
    "mandate:activate",
    "research:run",
    "research:read",
    "trace:read",
    "trade:approve",
    "risk:pause",
    "risk:cancel",
    "risk:flatten",
    "performance:read",
    "models:write",
    "models:test",
    "strategy:evaluate",
    "connection:read",
    "connection:write",
    "workspace:write",
    "admin:operate",
    "live:unlock",
];

pub const LIVE_DISABLED_REASON: &str =
    "Live trading is turned off by the operator. Nothing can be sent to a live broker.";

/// (name, type, endpoint, model, reasoning kind) in `sort_order`.
const PROVIDERS: [(&str, &str, &str, &str, &str); 6] = [
    (
        "OpenAI fixture",
        "openai",
        "https://api.openai.com/v1",
        "openai-reasoning-demo",
        "effort",
    ),
    (
        "Anthropic fixture",
        "anthropic",
        "https://api.anthropic.com",
        "claude-adaptive-demo",
        "adaptive",
    ),
    (
        "Google fixture",
        "google",
        "https://generativelanguage.googleapis.com",
        "gemini-thinking-demo",
        "tokens",
    ),
    (
        "OpenRouter fixture",
        "openrouter",
        "https://openrouter.ai/api/v1",
        "router-model-demo",
        "effort",
    ),
    (
        "Ollama fixture",
        "ollama",
        "http://localhost:11434",
        "local-research-demo",
        "toggle",
    ),
    (
        "Groq fixture",
        "groq",
        "https://api.groq.com/openai/v1",
        "groq-reasoning-demo",
        "effort",
    ),
];

/// Provider index of role 0..8.
const ROLE_PROVIDER: [usize; 9] = [0, 1, 4, 2, 0, 3, 0, 4, 5];

/// `policy_digest` of a mandate revision: canonical digest of `{fields, policy}`, where `fields` is
/// the MandateInput without `policy` (name, capital, planned_loss, stress_limit, daily_loss,
/// daily_model_budget as 2-dp strings; strategy label; authority).
pub fn policy_digest(fields: &Value, policy: &MandatePolicy) -> String {
    canonical_digest(&json!({ "fields": fields, "policy": policy }))
}

/// Digest of a model profile: canonical digest of its OpenAPI `ProfileInput` JSON.
pub fn profile_digest(profile_input: &Value) -> String {
    canonical_digest(profile_input)
}

fn random_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

fn load_fixture(fixtures_dir: &Path) -> Result<SessionFixture, StorageError> {
    let path = fixtures_dir.join("earnings-session/session.json");
    let text = std::fs::read_to_string(&path)
        .map_err(|e| DomainError::Invalid(format!("read {}: {e}", path.display())))?;
    Ok(SessionFixture::from_json_str(&text)?)
}

/// Idempotent: when the seed tenant exists its ids are returned and nothing is written.
pub async fn seed_workspace(pool: &PgPool, fixtures_dir: &Path) -> Result<SeedIds, StorageError> {
    let fx = load_fixture(fixtures_dir)?;
    let w = &fx.seed_workspace;
    let ids = SeedIds {
        tenant: TenantId::from_uuid(w.tenant_id),
        user: UserId::from_uuid(w.user_id),
        paper_account: AccountId::from_uuid(w.paper_account_id),
        live_account: AccountId::from_uuid(w.live_account_id),
        mandate: MandateId::from_uuid(w.mandate_id),
        providers: (0..PROVIDERS.len()).map(|_| ProviderId::new_v4()).collect(),
        connections: [
            ConnectionId::new_v4(),
            ConnectionId::new_v4(),
            ConnectionId::new_v4(),
        ],
    };
    insert_workspace(pool, ids, &fx, None).await
}

/// Real desk 3.2: the seed's tenant, owner, accounts, connections, providers, prompts and profiles
/// under the same ids, with `workspace_kind = 'real'`, display numbers from 1 and one paper
/// mandate "Crew shortlist" (review authority, every Market manifest version, no allowed symbols,
/// following the discovery shortlist). No run, evidence or marks. Idempotent like the seed: when
/// the tenant exists (either kind) its ids are returned and nothing is written.
pub async fn bootstrap_real(
    pool: &PgPool,
    fixtures_dir: &Path,
    strategies_dir: &Path,
) -> Result<SeedIds, StorageError> {
    let mut versions: Vec<String> =
        strategy::load_manifests_for(strategies_dir, domain::live::RunSource::Market)
            .map_err(|e| DomainError::Invalid(format!("market manifests: {e}")))?
            .into_iter()
            .map(|m| m.strategy_version_id)
            .collect();
    // The first id names the mandate's strategy (`mandates::from_row`): lead with the Market
    // version "Event continuation" selects, which has a label.
    let lead = domain::policy::market_strategy_id_for_label("Event continuation");
    versions.sort_by_key(|id| Some(id.as_str()) != lead);
    if versions.is_empty() {
        return Err(DomainError::Invalid("no Market strategy manifest".into()).into());
    }
    let fx = load_fixture(fixtures_dir)?;
    let w = &fx.seed_workspace;
    let ids = SeedIds {
        tenant: TenantId::from_uuid(w.tenant_id),
        user: UserId::from_uuid(w.user_id),
        paper_account: AccountId::from_uuid(w.paper_account_id),
        live_account: AccountId::from_uuid(w.live_account_id),
        mandate: MandateId::from_uuid(w.mandate_id),
        providers: (0..PROVIDERS.len()).map(|_| ProviderId::new_v4()).collect(),
        connections: [
            ConnectionId::new_v4(),
            ConnectionId::new_v4(),
            ConnectionId::new_v4(),
        ],
    };
    insert_workspace(pool, ids, &fx, Some(&versions)).await
}

/// Used by `testkit::second_tenant`: the same workspace under fresh ids.
pub(crate) async fn seed_random_workspace(
    pool: &PgPool,
    fixtures_dir: &Path,
) -> Result<SeedIds, StorageError> {
    let fx = load_fixture(fixtures_dir)?;
    let ids = SeedIds {
        tenant: TenantId::new_v4(),
        user: UserId::new_v4(),
        paper_account: AccountId::new_v4(),
        live_account: AccountId::new_v4(),
        mandate: MandateId::new_v4(),
        providers: (0..PROVIDERS.len()).map(|_| ProviderId::new_v4()).collect(),
        connections: [
            ConnectionId::new_v4(),
            ConnectionId::new_v4(),
            ConnectionId::new_v4(),
        ],
    };
    insert_workspace(pool, ids, &fx, None).await
}

async fn existing_ids(tx: &mut tx::Tx<'_>, ids: SeedIds) -> Result<SeedIds, StorageError> {
    let providers: Vec<Uuid> = sqlx::query_scalar(
        "SELECT provider_id FROM desk.model_provider WHERE tenant_id = $1 ORDER BY sort_order, provider_id LIMIT 6",
    )
    .bind(ids.tenant.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    let mut connections = ids.connections;
    for (slot, broker) in connections
        .iter_mut()
        .zip(["simulator", "alpaca", "robinhood_mcp"])
    {
        let id: Uuid = sqlx::query_scalar(
            "SELECT connection_id FROM desk.broker_connection WHERE tenant_id = $1 AND broker = $2 LIMIT 1",
        )
        .bind(ids.tenant.as_uuid())
        .bind(broker)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(StorageError::NotFound("seeded broker connection"))?;
        *slot = ConnectionId::from_uuid(id);
    }
    Ok(SeedIds {
        providers: providers.into_iter().map(ProviderId::from_uuid).collect(),
        connections,
        ..ids
    })
}

/// `real_versions`: `None` writes the demo seed exactly as always; `Some(Market version ids)`
/// writes the real workspace of [`bootstrap_real`].
async fn insert_workspace(
    pool: &PgPool,
    ids: SeedIds,
    fx: &SessionFixture,
    real_versions: Option<&[String]>,
) -> Result<SeedIds, StorageError> {
    let w = &fx.seed_workspace;
    let (tenant, user) = (ids.tenant.as_uuid(), ids.user.as_uuid());
    let mut t = tx::scoped(pool, ids.tenant).await?;
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM desk.tenant WHERE tenant_id = $1)")
            .bind(tenant)
            .fetch_one(&mut *t)
            .await?;
    if exists {
        return existing_ids(&mut t, ids).await;
    }
    sqlx::query("INSERT INTO desk.tenant (tenant_id, name, workspace_kind) VALUES ($1, $2, $3)")
        .bind(tenant)
        .bind(&w.workspace_name)
        .bind(if real_versions.is_some() {
            "real"
        } else {
            "demo"
        })
        .execute(&mut *t)
        .await?;
    sqlx::query("INSERT INTO desk.app_user (tenant_id, user_id, display_name, initials) VALUES ($1,$2,$3,$4)")
        .bind(tenant).bind(user).bind(&w.user_display_name).bind(&w.user_initials).execute(&mut *t).await?;
    sqlx::query(
        "INSERT INTO desk.membership (tenant_id, user_id, role, scopes) VALUES ($1,$2,'owner',$3)",
    )
    .bind(tenant)
    .bind(user)
    .bind(OWNER_SCOPES.map(str::to_owned).to_vec())
    .execute(&mut *t)
    .await?;

    let accounts = [
        (
            ids.paper_account,
            "paper",
            "Paper account",
            w.paper_opening_cash,
            true,
            None,
        ),
        (
            ids.live_account,
            "live",
            "Live preview",
            parse_decimal("0")?,
            false,
            Some(LIVE_DISABLED_REASON),
        ),
    ];
    for (account, env, name, cash, enabled, reason) in accounts {
        sqlx::query(
            "INSERT INTO desk.account (tenant_id, account_id, environment, display_name, writer_epoch,
               available_usd, opening_cash_usd, entry_enabled, live_disabled_reason)
             VALUES ($1,$2,$3::desk.environment,$4,1,$5,$5,$6,$7)",
        )
        .bind(tenant).bind(account.as_uuid()).bind(env).bind(name).bind(cash).bind(enabled).bind(reason)
        .execute(&mut *t)
        .await?;
    }
    sqlx::query(
        "INSERT INTO desk.workspace_preferences (tenant_id, workspace_name, timezone, density, show_exposure_alerts, watchlist)
         VALUES ($1,$2,'UTC','Comfortable',true,'{}')",
    )
    .bind(tenant).bind(&w.workspace_name).execute(&mut *t).await?;
    sqlx::query("INSERT INTO desk.run_display_seq (tenant_id, next_number) VALUES ($1, $2)")
        .bind(tenant)
        .bind(if real_versions.is_some() { 1_i64 } else { 1042 })
        .execute(&mut *t)
        .await?;

    // Mandate, revision 1, active.
    let mandate = ids.mandate.as_uuid();
    let money = |s: &str| parse_decimal(s);
    let (capital, planned, stress, daily, model) = (
        money("2050.00")?,
        money("25.00")?,
        money("55.00")?,
        money("100.00")?,
        money("3.00")?,
    );
    let mut policy = MandatePolicy::default();
    let (name, versions) = match real_versions {
        None => (
            "Event-driven equities",
            vec!["event-continuation@3".to_string()],
        ),
        Some(v) => {
            policy.allowed_symbols = Vec::new();
            ("Crew shortlist", v.to_vec())
        }
    };
    let mut fields = json!({
        "name": name, "capital": fmt2(capital), "planned_loss": fmt2(planned),
        "stress_limit": fmt2(stress), "daily_loss": fmt2(daily), "daily_model_budget": fmt2(model),
        "strategy": "Event continuation", "authority": "review",
    });
    if real_versions.is_some() {
        // As `mandates::Terms::digest`: the label and pinned id of the first version.
        fields["strategy"] = json!(versions
            .first()
            .and_then(|id| domain::policy::strategy_label_for_id(id))
            .unwrap_or_default());
        fields["strategy_id"] = json!(versions[0]);
    }
    sqlx::query(
        "INSERT INTO desk.mandate (tenant_id, mandate_id, account_id, environment, current_revision, active_revision)
         VALUES ($1,$2,$3,'paper',1,1)",
    )
    .bind(tenant).bind(mandate).bind(ids.paper_account.as_uuid()).execute(&mut *t).await?;
    sqlx::query(
        "INSERT INTO desk.mandate_version (tenant_id, mandate_id, revision, status, name, capital_usd, planned_loss_usd,
           stress_limit_usd, daily_loss_usd, daily_model_budget_usd, authority, strategy_version_ids, policy,
           policy_digest, created_by, activated_at)
         VALUES ($1,$2,1,'active',$11,$3,$4,$5,$6,$7,'review',$12,$8,$9,$10,now())",
    )
    .bind(tenant).bind(mandate).bind(capital).bind(planned).bind(stress).bind(daily).bind(model)
    .bind(serde_json::to_value(&policy).map_err(|e| DomainError::Invalid(e.to_string()))?)
    .bind(policy_digest(&fields, &policy))
    .bind(user)
    .bind(name)
    .bind(&versions)
    .execute(&mut *t)
    .await?;
    if real_versions.is_some() {
        sqlx::query(
            "INSERT INTO desk.mandate_discovery (tenant_id, mandate_id, follow_discovery, updated_by)
             VALUES ($1,$2,true,$3)",
        )
        .bind(tenant)
        .bind(mandate)
        .bind(user)
        .execute(&mut *t)
        .await?;
    }
    sqlx::query("INSERT INTO desk.mandate_allocation (tenant_id, mandate_id, available_usd, reserved_usd) VALUES ($1,$2,$3,0)")
        .bind(tenant).bind(mandate).bind(capital).execute(&mut *t).await?;

    for (i, (name, kind, endpoint, model, _)) in PROVIDERS.iter().enumerate() {
        sqlx::query(
            "INSERT INTO desk.model_provider (tenant_id, provider_id, name, provider_type, endpoint, models,
               credential_method, verified, verified_at, sort_order)
             VALUES ($1,$2,$3,$4,$5,$6,'fixture',true,now(),$7)",
        )
        .bind(tenant).bind(ids.providers[i].as_uuid()).bind(name).bind(kind).bind(endpoint)
        .bind(vec![model.to_string()]).bind(i as i32)
        .execute(&mut *t)
        .await?;
    }

    const OUTPUT_DEFS: [&str; 9] = [
        "CoordinatorOutput",
        "NewsFinding",
        "TechnicalFinding",
        "QuantFinding",
        "SelectorOutput",
        "ChallengeOutput",
        "PlannerOutput",
        "MonitorOutput",
        "ReviewOutput",
    ];
    for role in RoleKey::ALL {
        let i = role.index() as usize;
        let (_, _, _, model_name, reasoning_kind) = PROVIDERS[ROLE_PROVIDER[i]];
        let provider = ids.providers[ROLE_PROVIDER[i]];
        let prompt = format!("{}. Return a cited structured result.", role.duty());
        let tools: Vec<String> = role.allowed_tools().map(str::to_owned).to_vec();
        let input = json!({
            "provider": provider, "model": model_name, "reason": "default", "output": 1800, "cap": "0.08",
            "day": "3.00", "timeout": 15, "prompt": prompt, "fallback": "", "tools": tools, "rounds": 2,
            "retries": 1, "context": 8192, "memory": "Run and mandate",
        });
        sqlx::query(
            "INSERT INTO desk.prompt_version (tenant_id, prompt_id, version, body, output_schema_ref, owner, allowed_tools, digest)
             VALUES ($1,$2,1,$3,$4,'workspace',$5,$6)",
        )
        .bind(tenant).bind(role.key()).bind(&prompt)
        .bind(format!("role-outputs.v1.json#/$defs/{}", OUTPUT_DEFS[i]))
        .bind(&tools)
        .bind(format!("sha256:{}", sha256_hex(prompt.as_bytes())))
        .execute(&mut *t)
        .await?;
        sqlx::query(
            "INSERT INTO desk.model_profile_version (tenant_id, profile_id, revision, role, environment, status,
               provider_id, model, reasoning, max_output_tokens, max_cost_call_usd, max_day_usd, timeout_s, tools,
               prompt_body, research_rounds, retry_limit, context_tokens, memory_scope, digest)
             VALUES ($1,$2,1,$3,'paper','published',$4,$5,$6,1800,0.08,3.00,15,$7,$8,2,1,8192,'Run and mandate',$9)",
        )
        .bind(tenant).bind(format!("paper.{}", role.key())).bind(role.key()).bind(provider.as_uuid()).bind(model_name)
        .bind(json!({"kind": reasoning_kind, "value": "default"}))
        .bind(&tools).bind(&prompt).bind(profile_digest(&input))
        .execute(&mut *t)
        .await?;
    }

    let connections = [
        (
            "simulator",
            "paper",
            ids.paper_account,
            "Local simulator",
            Some("fixture"),
            "paper_tested",
        ),
        (
            "alpaca",
            "paper",
            ids.paper_account,
            "Alpaca",
            None,
            "proposed",
        ),
        (
            "robinhood_mcp",
            "live",
            ids.live_account,
            "Robinhood MCP",
            None,
            "proposed",
        ),
    ];
    for (i, (broker, env, account, name, credential, status)) in connections.into_iter().enumerate()
    {
        sqlx::query(
            "INSERT INTO desk.broker_connection (tenant_id, connection_id, account_id, environment, broker,
               display_name, external_account_ref, credential_ref, support_status)
             VALUES ($1,$2,$3,$4::desk.environment,$5,$6,$7,$8,$9)",
        )
        .bind(tenant).bind(ids.connections[i].as_uuid()).bind(account.as_uuid()).bind(env).bind(broker).bind(name)
        // Globally unique per physical account, hence tenant qualified for local placeholders.
        .bind(format!("local:{tenant}")).bind(credential).bind(status)
        .execute(&mut *t)
        .await?;
    }
    t.commit().await?;
    Ok(ids)
}

/// Creates a session row and returns the raw bearer token (only its sha256 is stored).
pub async fn issue_session(
    pool: &PgPool,
    tenant: TenantId,
    user: UserId,
    scopes: &[&str],
    ttl_hours: i64,
) -> Result<String, StorageError> {
    let raw = random_token();
    let mut t = tx::scoped(pool, tenant).await?;
    sqlx::query("INSERT INTO desk.session (token_sha256, tenant_id, user_id, scopes, expires_at) VALUES ($1,$2,$3,$4,$5)")
        .bind(sha256_hex(raw.as_bytes()))
        .bind(tenant.as_uuid())
        .bind(user.as_uuid())
        .bind(scopes.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        .bind(Utc::now() + Duration::hours(ttl_hours))
        .execute(&mut *t)
        .await?;
    t.commit().await?;
    Ok(raw)
}

pub async fn issue_setup_token(
    pool: &PgPool,
    tenant: TenantId,
    user: UserId,
) -> Result<String, StorageError> {
    let raw = random_token();
    store_setup_token(pool, tenant, user, &raw).await?;
    Ok(raw)
}

/// Stores sha256(`raw_token`) as a one-use 24 h setup token. Storing the same token again changes
/// nothing (a used token stays used).
pub async fn store_setup_token(
    pool: &PgPool,
    tenant: TenantId,
    user: UserId,
    raw_token: &str,
) -> Result<(), StorageError> {
    let mut t = tx::scoped(pool, tenant).await?;
    sqlx::query(
        "INSERT INTO desk.setup_token (token_sha256, tenant_id, user_id, expires_at) VALUES ($1,$2,$3,$4)
         ON CONFLICT (token_sha256) DO NOTHING",
    )
    .bind(sha256_hex(raw_token.as_bytes()))
    .bind(tenant.as_uuid())
    .bind(user.as_uuid())
    .bind(Utc::now() + Duration::hours(24))
    .execute(&mut *t)
    .await?;
    t.commit().await?;
    Ok(())
}
