//! Owner: BE-ROUTING (B4). The "Model routing" screen: catalog traits, the routing summary,
//! presets that stage drafts, discard and the all-or-none publish of every staged draft.
//!
//! The catalog and the presets are global reference data (migration 0011), illustrative for the
//! demo catalogue. A preset names (provider type, model) per role and is resolved to the tenant's
//! own enabled provider that lists the model; anything else is skipped and reported.
use crate::profiles::{self, BulkPublishDto, StageOutcome};
use crate::providers::{self, HasKey, ProviderRow};
use crate::runs_read::decimal_str;
use crate::tx::Tx;
use crate::StorageError;
use domain::enums::{Environment, RoleKey};
use domain::ids::{ProviderId, TenantId};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use std::collections::{HashMap, HashSet};

/// A model the catalogue does not know is costed and ranked like the mock's neutral profile
/// (`modelMeta` fallback: Custom, depth 3, speed 3, 0.05 per call).
pub const FALLBACK_TIER: &str = "Custom";
pub const FALLBACK_DEPTH: i16 = 3;
pub const FALLBACK_SPEED: i16 = 3;
pub const FALLBACK_COST: Decimal = Decimal::from_parts(5, 0, 0, false, 2);
/// A role whose model has at least this depth counts as a deep-reasoning agent.
pub const DEEP_DEPTH: i16 = 4;

pub const NO_PROFILE: &str = "This role has no model profile in this book.";
pub const NO_PROVIDER: &str = "No enabled provider connection lists this model.";

/// (stored provider_type, display name), as `ProviderDto.type` shows it.
const TYPES: [(&str, &str); 7] = [
    ("openai", "OpenAI"),
    ("anthropic", "Anthropic"),
    ("google", "Google"),
    ("openrouter", "OpenRouter"),
    ("ollama", "Ollama"),
    ("groq", "Groq"),
    ("custom", "Custom"),
];

fn type_label(kind: &str) -> String {
    TYPES
        .iter()
        .find(|(k, _)| *k == kind)
        .map_or("Custom", |(_, label)| label)
        .to_string()
}

/// One `GET /v1/model-catalog` item.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogEntryDto {
    pub provider_type: String,
    pub model: String,
    pub tier: String,
    pub depth: i16,
    pub speed: i16,
    /// USD decimal string, or null when unpriced.
    pub cost_per_call: Option<String>,
    /// Cost pips 1-5 (see `cost_level`); null when unpriced.
    pub cost_level: Option<i16>,
    pub illustrative: bool,
}

/// One cost pip per 0.03 USD a call, as the reference draws them:
/// `max(1, round(cost / 0.03))` capped at 5 (half rounds up); a free model is 1.
pub fn cost_level(cost: Decimal) -> i16 {
    let step = Decimal::from_parts(3, 0, 0, false, 2);
    let pips = (cost / step).round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero);
    pips.clamp(Decimal::ONE, Decimal::from(5))
        .try_into()
        .unwrap_or(1)
}

/// `GET /v1/model-routing/summary`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoutingSummaryDto {
    /// Sum of the per-call cost of every role's current model, 2 dp half-even.
    pub est_cost_per_run: String,
    pub providers_in_use: i64,
    pub deep_agents: i64,
    pub staged: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresetAssignmentDto {
    pub role: RoleKey,
    pub provider_type: String,
    /// The tenant's enabled provider that lists `model`; null means staging skips the role.
    pub provider_id: Option<ProviderId>,
    pub model: String,
}

/// One `GET /v1/model-routing/presets` item.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresetDto {
    pub key: String,
    pub label: String,
    pub description: String,
    pub illustrative: bool,
    pub assignments: Vec<PresetAssignmentDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StagedRouteDto {
    pub role: RoleKey,
    pub provider_id: ProviderId,
    pub model: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkippedRouteDto {
    pub role: RoleKey,
    pub provider_type: String,
    pub model: String,
    pub message: String,
}

/// `POST /v1/model-routing/presets/{presetKey}/stage`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StagePresetDto {
    pub preset: String,
    pub environment: Environment,
    /// Roles whose draft now holds the preset's route.
    pub staged: Vec<StagedRouteDto>,
    /// Roles whose published route already equals the preset (no draft remains).
    pub unchanged: Vec<RoleKey>,
    pub skipped: Vec<SkippedRouteDto>,
}

/// `POST /v1/model-routing/discard`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscardDto {
    pub environment: Environment,
    pub discarded: Vec<RoleKey>,
}

struct Trait {
    depth: i16,
    cost: Decimal,
}

async fn traits(tx: &mut Tx<'_>) -> Result<HashMap<(String, String), Trait>, StorageError> {
    let rows = sqlx::query(
        "SELECT provider_type, model, depth, cost_per_call_usd FROM desk.model_catalog",
    )
    .fetch_all(&mut **tx)
    .await?;
    rows.into_iter()
        .map(|r| {
            Ok((
                (r.try_get("provider_type")?, r.try_get("model")?),
                Trait {
                    depth: r.try_get("depth")?,
                    cost: r
                        .try_get::<Option<Decimal>, _>("cost_per_call_usd")?
                        .unwrap_or(Decimal::ZERO),
                },
            ))
        })
        .collect()
}

pub async fn catalog(tx: &mut Tx<'_>) -> Result<Vec<CatalogEntryDto>, StorageError> {
    let rows = sqlx::query(
        "SELECT provider_type, model, tier, depth, speed, cost_per_call_usd, illustrative
           FROM desk.model_catalog ORDER BY sort_order, provider_type, model",
    )
    .fetch_all(&mut **tx)
    .await?;
    rows.into_iter()
        .map(|r| {
            let cost: Option<Decimal> = r.try_get("cost_per_call_usd")?;
            Ok(CatalogEntryDto {
                cost_per_call: cost.map(decimal_str),
                cost_level: cost.map(cost_level),
                provider_type: type_label(r.try_get("provider_type")?),
                model: r.try_get("model")?,
                tier: r.try_get("tier")?,
                depth: r.try_get("depth")?,
                speed: r.try_get("speed")?,
                illustrative: r.try_get("illustrative")?,
            })
        })
        .collect()
}

/// Money string with exactly 2 dp, half-even.
fn money(value: Decimal) -> String {
    let mut d = value.round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven);
    d.rescale(2);
    d.to_string()
}

pub async fn summary(
    tx: &mut Tx<'_>,
    environment: Environment,
) -> Result<RoutingSummaryDto, StorageError> {
    let routes = profiles::routes(tx, environment).await?;
    let kinds: HashMap<ProviderId, String> = providers::list(tx)
        .await?
        .into_iter()
        .map(|p| (p.id, p.kind))
        .collect();
    let traits = traits(tx).await?;
    let mut est = Decimal::ZERO;
    let mut deep = 0;
    for route in &routes {
        let known = kinds
            .get(&route.provider)
            .and_then(|kind| traits.get(&(kind.clone(), route.model.clone())));
        let (depth, cost) = known.map_or((FALLBACK_DEPTH, FALLBACK_COST), |t| (t.depth, t.cost));
        est += cost;
        if depth >= DEEP_DEPTH {
            deep += 1;
        }
    }
    let providers: HashSet<_> = routes.iter().map(|r| r.provider).collect();
    Ok(RoutingSummaryDto {
        est_cost_per_run: money(est),
        providers_in_use: providers.len() as i64,
        deep_agents: deep,
        staged: routes.iter().filter(|r| r.staged).count() as i64,
    })
}

/// The first enabled provider (in provider order) of `kind` that lists `model`.
fn resolve<'a>(providers: &'a [ProviderRow], kind: &str, model: &str) -> Option<&'a ProviderRow> {
    providers
        .iter()
        .find(|p| p.disabled_at.is_none() && p.kind == kind && p.models.iter().any(|m| m == model))
}

struct PresetRow {
    key: String,
    label: String,
    description: String,
    illustrative: bool,
    /// (role, stored provider_type, model) in role order.
    assignments: Vec<(RoleKey, String, String)>,
}

async fn preset_rows(tx: &mut Tx<'_>) -> Result<Vec<PresetRow>, StorageError> {
    let heads = sqlx::query(
        "SELECT preset_key, label, description, illustrative FROM desk.model_routing_preset
          ORDER BY sort_order, preset_key",
    )
    .fetch_all(&mut **tx)
    .await?;
    let lines = sqlx::query(
        "SELECT preset_key, role, provider_type, model FROM desk.model_routing_preset_assignment",
    )
    .fetch_all(&mut **tx)
    .await?;
    let mut out = Vec::with_capacity(heads.len());
    for h in heads {
        let key: String = h.try_get("preset_key")?;
        let mut assignments = Vec::new();
        for l in &lines {
            if l.try_get::<String, _>("preset_key")? != key {
                continue;
            }
            let role: String = l.try_get("role")?;
            let role: RoleKey = role
                .parse()
                .map_err(|_| domain::error::DomainError::Invalid("preset role".into()))?;
            assignments.push((role, l.try_get("provider_type")?, l.try_get("model")?));
        }
        assignments.sort_by_key(|(role, _, _)| role.index());
        out.push(PresetRow {
            key,
            label: h.try_get("label")?,
            description: h.try_get("description")?,
            illustrative: h.try_get("illustrative")?,
            assignments,
        });
    }
    Ok(out)
}

pub async fn presets(tx: &mut Tx<'_>) -> Result<Vec<PresetDto>, StorageError> {
    let providers = providers::list(tx).await?;
    Ok(preset_rows(tx)
        .await?
        .into_iter()
        .map(|p| PresetDto {
            assignments: p
                .assignments
                .iter()
                .map(|(role, kind, model)| PresetAssignmentDto {
                    role: *role,
                    provider_type: type_label(kind),
                    provider_id: resolve(&providers, kind, model).map(|r| r.id),
                    model: model.clone(),
                })
                .collect(),
            key: p.key,
            label: p.label,
            description: p.description,
            illustrative: p.illustrative,
        })
        .collect())
}

/// Stages a preset's routes as drafts of `environment`. A role without a profile, a model no
/// enabled provider lists, or a route the profile checks refuse is skipped and reported.
pub async fn stage_preset(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    environment: Environment,
    key: &str,
) -> Result<StagePresetDto, StorageError> {
    let preset = preset_rows(tx)
        .await?
        .into_iter()
        .find(|p| p.key == key)
        .ok_or(StorageError::NotFound("model routing preset"))?;
    let profiles: HashMap<RoleKey, String> = profiles::routes(tx, environment)
        .await?
        .into_iter()
        .map(|r| (r.role, r.profile_id))
        .collect();
    let providers = providers::list(tx).await?;
    let mut out = StagePresetDto {
        preset: preset.key.clone(),
        environment,
        staged: Vec::new(),
        unchanged: Vec::new(),
        skipped: Vec::new(),
    };
    for (role, kind, model) in &preset.assignments {
        let skip = |message: &str| SkippedRouteDto {
            role: *role,
            provider_type: type_label(kind),
            model: model.clone(),
            message: message.into(),
        };
        let Some(profile_id) = profiles.get(role) else {
            out.skipped.push(skip(NO_PROFILE));
            continue;
        };
        let Some(provider) = resolve(&providers, kind, model) else {
            out.skipped.push(skip(NO_PROVIDER));
            continue;
        };
        match profiles::stage_route(tx, tenant, profile_id, provider, model).await {
            Ok(StageOutcome::Staged) => out.staged.push(StagedRouteDto {
                role: *role,
                provider_id: provider.id,
                model: model.clone(),
            }),
            Ok(StageOutcome::Unchanged) => out.unchanged.push(*role),
            Err(StorageError::Api(e)) => out.skipped.push(skip(&e.message)),
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

pub async fn discard(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    environment: Environment,
) -> Result<DiscardDto, StorageError> {
    Ok(DiscardDto {
        environment,
        discarded: profiles::discard_drafts(tx, tenant, environment).await?,
    })
}

/// Tests every staged draft, then publishes all or none (see `profiles::publish_all`).
pub async fn publish(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    environment: Environment,
    has_key: HasKey<'_>,
) -> Result<BulkPublishDto, StorageError> {
    profiles::publish_all(tx, tenant, environment, has_key).await
}
