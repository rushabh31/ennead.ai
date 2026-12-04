//! Owner: task A. Run start (freeze, screen, rank, gates), candidates, the research tool inputs,
//! role events, the strategy registry and evaluations.
use crate::decisions::SubmitContext;
use crate::idempotency::{self, Lookup};
use crate::trace::{self, AppendResult, NewEvent};
use crate::tx::{self, Tx};
use crate::StorageError;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use domain::digest::canonical_digest;
use domain::enums::{
    Authority, Environment, FixtureId, GateCode, GatewayKind, PaceMode, RejectionCode, RoleKey,
    RunStatus, RunVariant, TapeKind,
};
use domain::error::{ApiError, DomainError, ErrorCode};
use domain::events::{EventType, TapeDisplay};
use domain::fixture::SessionFixture;
use domain::ids::{AccountId, EvaluationId, MandateId, RunId, TenantId};
use domain::money::fmt2;
use domain::policy::{strategy_label_for_id, MandatePolicy};
use domain::proposal::Proposal;
use domain::time::{bar_time, Clock};
use futures::FutureExt;
use market::SnapshotManifest;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::path::Path;
use std::sync::Arc;
pub use strategy::CandidateState;
use strategy::{
    PairScore, Ranking, ScreenPolicy, ScreenRow, StrategyManifest, StrategyManifestLite,
};
use uuid::Uuid;

pub const GRAPH_REVISION: &str = "desk-graph@1";
pub const NEXT_TRIGGER: &str = "Next scheduled bar close or a new issuer release";
/// Mandate capital of an evaluation, and the smallest evaluation account.
pub const EVALUATION_CAPITAL: Decimal = Decimal::from_parts(2050, 0, 0, false, 0);
const STREAM_PACE_MS: i32 = 1800;
/// Clock bar of a run that abstains at creation.
const ABSTAIN_BAR: i32 = 6;
const NO_ELIGIBLE_CODE: &str = "NO_ELIGIBLE_SCORE";
const NO_ELIGIBLE_MESSAGE: &str = "No eligible candidate cleared the scorer.";

#[derive(Debug, Clone)]
pub struct StartRunInput {
    pub mandate_id: MandateId,
    pub fixture: FixtureId,
    pub variant: RunVariant,
    pub pace_mode: PaceMode,
    pub trigger: String,
    pub seed: i64,
    pub idempotency_key: String,
    pub request_hash: String,
    /// Evaluation runs use their own account and auto_paper authority.
    pub evaluation: Option<(EvaluationId, AccountId)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StartRunOutput {
    pub run_id: RunId,
    pub display_id: String,
    pub status: RunStatus,
    pub reason: Option<String>,
    pub replayed: bool,
}

/// OpenAPI `Candidate`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CandidateRow {
    pub instrument_id: String,
    pub sym: String,
    pub name: String,
    pub strategy: String,
    pub strategy_version: String,
    pub v: i32,
    pub score: Option<String>,
    pub edge: Option<String>,
    pub tail: Option<String>,
    #[serde(default)]
    pub ev_net: Option<String>,
    pub state: CandidateState,
    pub why: String,
    #[serde(default)]
    pub rejection_code: Option<String>,
    pub candidate_rank: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub horizon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inputs: Option<Value>,
    pub pairs: Vec<CandidatePair>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CandidatePair {
    pub strategy_version: String,
    pub strategy: String,
    pub score: Option<String>,
    pub state: String,
    pub rejection_code: Option<String>,
    #[serde(default)]
    pub edge: Option<String>,
    #[serde(default)]
    pub tail: Option<String>,
}

fn invalid(msg: impl Into<String>) -> StorageError {
    StorageError::Domain(DomainError::Invalid(msg.into()))
}

/// The fixture of a fixture run. A Market run (0015) has none: every operation that still needs a
/// fixture session refuses it with this precise error instead of failing to decode or falling
/// back to a fixture.
pub fn require_fixture(stored: Option<String>, run: RunId) -> Result<String, StorageError> {
    stored.ok_or_else(|| {
        StorageError::Conflict(format!(
            "Run {run} is a Market run: it has no fixture session, and this operation needs one."
        ))
    })
}

/// SQL predicate on `desk.strategy_version.manifest`: versions a fixture run may see (no
/// `run_sources`, or one that lists `fixture`). Keeps fixture selection, snapshot digests and
/// receipts byte-identical now that market-only versions are reference data too.
pub const FIXTURE_VERSIONS: &str =
    "(NOT (manifest ? 'run_sources') OR (manifest -> 'run_sources') ? 'fixture')";

/// The strategy versions a fixture run sees (A §5.4.1, revision 3): the distinct
/// `pairs.rows[].strategy_version` of its session. Pinning, ranking and fixture gate mandates are
/// scoped to this set, so a fixture keeps its outputs when other fixture manifests exist.
pub fn fixture_versions(fx: &SessionFixture) -> std::collections::BTreeSet<String> {
    fx.pairs
        .rows
        .iter()
        .map(|r| r.strategy_version.clone())
        .collect()
}

/// RFC 3339 with a `Z` suffix.
pub fn timestamp(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

/// The fixture and strategy registry a run is computed from.
#[derive(Debug, Clone)]
pub struct ResearchData {
    pub fx: SessionFixture,
    pub manifests: Vec<StrategyManifest>,
}

impl ResearchData {
    pub fn load(
        fixtures_dir: &Path,
        strategies_dir: &Path,
        fixture: FixtureId,
    ) -> Result<Self, StorageError> {
        Ok(Self {
            fx: market::load_by_id(fixtures_dir, fixture).map_err(|e| invalid(e.to_string()))?,
            manifests: strategy::load_manifests(strategies_dir)
                .map_err(|e| invalid(e.to_string()))?,
        }
        .scoped())
    }

    /// Keeps only the manifests the fixture's pairs name (`fixture_versions`), so ranking's
    /// approved set and the snapshot pins see exactly the fixture's own strategy set.
    pub fn scoped(mut self) -> Self {
        let versions = fixture_versions(&self.fx);
        self.manifests
            .retain(|m| versions.contains(&m.strategy_version_id));
        self
    }

    pub fn manifest(&self, strategy_version: &str) -> Option<StrategyManifestLite> {
        self.manifests
            .iter()
            .find(|m| m.strategy_version_id == strategy_version)
            .map(StrategyManifestLite::from)
    }

    /// Stage 1 and stage 2 under a mandate policy.
    pub fn rank(&self, policy: &MandatePolicy) -> (Vec<ScreenRow>, Ranking, ScreenPolicy) {
        let screen_policy = ScreenPolicy {
            max_spread_bp: policy.max_spread_bp,
            allowed_symbols: policy.allowed_symbols.clone(),
            top_k: self.fx.screen.top_k,
        };
        let approved: Vec<String> = self
            .manifests
            .iter()
            .map(|m| m.strategy_version_id.clone())
            .collect();
        let rows = strategy::screen(&self.fx, &screen_policy);
        let ranking = strategy::rank(&self.fx, &rows, &screen_policy, &approved);
        (rows, ranking, screen_policy)
    }

    /// Model cost a variant is expected to spend on one trade.
    pub fn expected_model_cost(&self, variant: RunVariant) -> Decimal {
        match variant {
            RunVariant::Baseline => Decimal::ZERO,
            RunVariant::NewsAnalyst => self
                .fx
                .roles
                .iter()
                .filter(|r| required_roles(variant).iter().any(|k| k.key() == r.key))
                .map(|r| r.cost)
                .sum(),
            RunVariant::FullTeam => self.fx.sizing_inputs.expected_model_cost,
        }
    }
}

/// Roles a variant invokes.
pub fn required_roles(variant: RunVariant) -> Vec<RoleKey> {
    match variant {
        RunVariant::Baseline => Vec::new(),
        RunVariant::NewsAnalyst => vec![RoleKey::Coordinator, RoleKey::NewsAnalyst],
        RunVariant::FullTeam => RoleKey::ALL.to_vec(),
    }
}

/// A mandate revision with the account state the gates read.
#[derive(Debug, Clone)]
pub struct MandateState {
    pub mandate_id: MandateId,
    pub account_id: AccountId,
    pub environment: Environment,
    pub revision: i32,
    pub name: String,
    pub authority: Authority,
    pub paused: bool,
    pub capital: Decimal,
    pub planned_loss: Decimal,
    /// #10: the planned loss sizing uses, `planned_loss` halved from half
    /// the drawdown limit on (`limits::sizing_planned_loss`). `planned_loss` stays as configured.
    pub sizing_planned_loss: Decimal,
    pub stress_limit: Decimal,
    pub daily_loss: Decimal,
    pub daily_model_budget: Decimal,
    pub strategies: Vec<String>,
    /// The revision's `strategy_version_ids` as stored (before any run-source widening).
    pub pinned_strategies: Vec<String>,
    pub policy: MandatePolicy,
    pub policy_digest: String,
    pub account_available: Decimal,
    pub account_paused: bool,
    pub allocation_available: Decimal,
    /// Another run of this mandate has a working order or position.
    pub outstanding_order: bool,
}

struct MandateHead {
    account_id: AccountId,
    environment: Environment,
    evaluation_account: bool,
    active_revision: Option<i32>,
    paused: bool,
    account_available: Decimal,
    account_paused: bool,
}

async fn mandate_head(tx: &mut Tx<'_>, mandate: MandateId) -> Result<MandateHead, StorageError> {
    let r = sqlx::query(
        "SELECT m.account_id, m.environment::text AS env, m.active_revision, m.paused,
                a.account_kind, a.available_usd, a.paused AS account_paused
           FROM desk.mandate m
           JOIN desk.account a USING (tenant_id, account_id, environment)
          WHERE m.tenant_id = desk.current_tenant() AND m.mandate_id = $1",
    )
    .bind(mandate.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("mandate"))?;
    Ok(MandateHead {
        account_id: AccountId::from_uuid(r.try_get("account_id")?),
        environment: r.try_get::<String, _>("env")?.parse()?,
        evaluation_account: r.try_get::<String, _>("account_kind")? == "evaluation",
        active_revision: r.try_get("active_revision")?,
        paused: r.try_get("paused")?,
        account_available: r.try_get("available_usd")?,
        account_paused: r.try_get("account_paused")?,
    })
}

async fn mandate_revision_state(
    tx: &mut Tx<'_>,
    mandate: MandateId,
    head: &MandateHead,
    revision: Option<i32>,
    exclude_run: Option<RunId>,
) -> Result<MandateState, StorageError> {
    let revision = revision
        .or(head.active_revision)
        .ok_or_else(|| StorageError::Conflict("The mandate has no active revision.".to_string()))?;
    let v = sqlx::query(
        "SELECT v.*, COALESCE(al.available_usd, 0) AS allocation_available,
                EXISTS (SELECT 1 FROM desk.workflow_run r
                         WHERE r.tenant_id = v.tenant_id AND r.mandate_id = v.mandate_id
                           AND r.status IN ('Accepted','Partial fill','Open','Exiting')
                           AND ($3::uuid IS NULL OR r.run_id <> $3)) AS outstanding
           FROM desk.mandate_version v
           LEFT JOIN desk.mandate_allocation al USING (tenant_id, mandate_id)
          WHERE v.tenant_id = desk.current_tenant() AND v.mandate_id = $1 AND v.revision = $2",
    )
    .bind(mandate.as_uuid())
    .bind(revision)
    .bind(exclude_run.map(|r| r.as_uuid()))
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("mandate revision"))?;
    let live_limits = if head.environment == Environment::Live {
        Some(live_limits(tx, head.account_id).await?)
    } else {
        None
    };
    // R3-7: on a Market run (or before a run exists, as a Market run start reads it) the
    // mandate's strategy label also selects that strategy's market version. Fixture runs read the
    // pinned versions as stored.
    // Ennead_8 A §5.4.1: a fixture run's gate mandate is `fixture_strategies_for` over the
    // fixture's own versions (a mandate may run an older version of its strategy; never a newer
    // one). Fixture runs only: never Market, never live.
    let (market_run, run_fixture, exploration) = match exclude_run {
        None => (true, None, false),
        Some(run) => {
            let row: Option<(Option<String>, Option<String>, String)> = sqlx::query_as(
                "SELECT run_source, fixture, lane FROM desk.workflow_run
                  WHERE tenant_id = desk.current_tenant() AND run_id = $1",
            )
            .bind(run.as_uuid())
            .fetch_optional(&mut **tx)
            .await?;
            let (source, fixture, lane) = row.unwrap_or((None, None, String::new()));
            (
                source.as_deref() == Some("market"),
                fixture,
                lane == crate::admission::exploration::LANE,
            )
        }
    };
    let pinned: Vec<String> = v.try_get("strategy_version_ids")?;
    let policy: MandatePolicy = serde_json::from_value(v.try_get("policy")?)
        .map_err(|e| invalid(format!("mandate policy: {e}")))?;
    let strategies = if market_run && head.environment == Environment::Paper {
        // Owner decision 2026-12-03: a paper Market run may use every Market version, each still
        // needing its own model support. Read from `strategy_version` (loaded from the same
        // manifests as `load_manifests_for(.., Market)`; the decision FK and the digest check
        // key on it): one list for would_qualify, evaluate, start, T1 and decisions. Overnight
        // versions only with the mandate's `overnight_exposure`. Live never comes here.
        let mut all = domain::policy::market_strategies_for(&pinned);
        let market: Vec<String> = sqlx::query_scalar(&format!(
            "SELECT s.strategy_version_id FROM desk.strategy_version s
              WHERE s.manifest->'run_sources' @> '[\"market\"]'
                AND ($1 OR NOT {})
              ORDER BY s.strategy_version_id",
            crate::calibration::OVERNIGHT_SQL
        ))
        .bind(policy.overnight_exposure)
        .fetch_all(&mut **tx)
        .await?;
        for id in market {
            if !all.contains(&id) {
                all.push(id);
            }
        }
        all
    } else if market_run {
        domain::policy::market_strategies_for(&pinned)
    } else {
        match run_fixture.as_deref().map(crate::settlement::session) {
            Some(Ok(fx)) => domain::policy::fixture_strategies_for(&pinned, fixture_versions(fx)),
            // An unreadable fixture widens nothing: the pinned ids as stored.
            _ => pinned.clone(),
        }
    };
    // R1-3: the live allocation is the account's, shared by all its live mandates: what the
    // account already committed is not available to this one.
    let live_committed = if head.environment == Environment::Live {
        Some(crate::limits::live_committed(tx, head.account_id).await?)
    } else {
        None
    };
    let state = MandateState {
        mandate_id: mandate,
        account_id: head.account_id,
        environment: head.environment,
        revision,
        name: v.try_get("name")?,
        authority: v.try_get::<String, _>("authority")?.parse()?,
        paused: head.paused,
        capital: v.try_get("capital_usd")?,
        planned_loss: v.try_get("planned_loss_usd")?,
        sizing_planned_loss: Decimal::ZERO, // set below, once every bound applies
        stress_limit: v.try_get("stress_limit_usd")?,
        daily_loss: v.try_get("daily_loss_usd")?,
        daily_model_budget: v.try_get("daily_model_budget_usd")?,
        strategies,
        pinned_strategies: pinned,
        policy,
        policy_digest: v.try_get("policy_digest")?,
        account_available: head.account_available,
        account_paused: head.account_paused,
        allocation_available: v.try_get("allocation_available")?,
        outstanding_order: v.try_get("outstanding")?,
    };
    // Finding edge 7 (X-1): an exploration run sizes within the lane's notional cap. The single
    // source: the proposal and both server recomputes (submission and T1) read it here.
    let state = if exploration {
        let cap = crate::admission::exploration::NOTIONAL_CAP;
        MandateState {
            capital: state.capital.min(cap),
            allocation_available: state.allocation_available.min(cap),
            ..state
        }
    } else {
        state
    };
    let mut state = match live_limits {
        Some(limits) => {
            let mut state = state.bounded_by_live(limits.as_ref());
            if let (Some(limits), Some(committed)) = (limits, live_committed) {
                let left = (limits.capital - committed).max(Decimal::ZERO);
                state.allocation_available = state.allocation_available.min(left);
            }
            state
        }
        None => state,
    };
    state.sizing_planned_loss =
        crate::limits::sizing_planned_loss(tx, mandate, exclude_run, state.planned_loss).await?;
    Ok(state)
}

/// The limits saved in live-access step 3 for a live account, if any.
async fn live_limits(
    tx: &mut Tx<'_>,
    account: AccountId,
) -> Result<Option<domain::live::LiveLimits>, StorageError> {
    type Saved = (
        Option<Decimal>,
        Option<Decimal>,
        Option<Decimal>,
        Option<Decimal>,
    );
    let row: Option<Saved> = sqlx::query_as(
        "SELECT capital_usd, planned_loss_usd, stress_limit_usd, daily_loss_usd
               FROM desk.live_access
              WHERE tenant_id = desk.current_tenant() AND account_id = $1",
    )
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    Ok(match row {
        Some((Some(capital), Some(planned_loss), Some(stress_limit), Some(daily_loss))) => {
            Some(domain::live::LiveLimits {
                capital,
                planned_loss,
                stress_limit,
                daily_loss,
            })
        }
        _ => None,
    })
}

impl MandateState {
    /// A live mandate is bounded by the limits the human saved in live-access step 3: each of
    /// allocation, planned loss, gap stress and the daily ceiling is the smaller of the two, so
    /// sizing and every gate read the tighter value. No saved limits means zero (nothing can be
    /// sized): failing closed.
    pub fn bounded_by_live(mut self, limits: Option<&domain::live::LiveLimits>) -> Self {
        let (capital, planned_loss, stress_limit, daily_loss) = limits.map_or(
            (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, Decimal::ZERO),
            |l| (l.capital, l.planned_loss, l.stress_limit, l.daily_loss),
        );
        self.capital = self.capital.min(capital);
        self.planned_loss = self.planned_loss.min(planned_loss);
        self.stress_limit = self.stress_limit.min(stress_limit);
        self.daily_loss = self.daily_loss.min(daily_loss);
        self.allocation_available = self.allocation_available.min(self.capital);
        self
    }
}

/// A mandate at `revision` (default: the active one). `exclude_run` is not counted as outstanding.
pub async fn mandate_state(
    tx: &mut Tx<'_>,
    mandate: MandateId,
    revision: Option<i32>,
    exclude_run: Option<RunId>,
) -> Result<MandateState, StorageError> {
    let head = mandate_head(tx, mandate).await?;
    mandate_revision_state(tx, mandate, &head, revision, exclude_run).await
}

/// Sizing of the selected pair and the first failing gate.
#[derive(Debug, Clone)]
pub struct Assessment {
    pub sizing: Option<(risk::SizingInput, risk::SizingResult)>,
    /// (reason code, exact message)
    pub gate: Option<(&'static str, String)>,
    pub gate_code: Option<GateCode>,
    /// R1's explanation of the sizing (every cap, the binding one), also when nothing fits;
    /// `None` when no pair was sized. Pure: only the sites that write a decision or a refusal
    /// store it (`storage::risk_decision`), never a size preview.
    pub explained: Option<(risk::SizingInput, risk::SizingExplained)>,
}

impl Assessment {
    fn blocked(code: GateCode, message: String) -> Self {
        Self {
            sizing: None,
            gate: Some((code.as_str(), message)),
            gate_code: Some(code),
            explained: None,
        }
    }
}

/// `risk::size_long` for the selected pair, then `risk::evaluate_gates` on current state.
pub fn assess(
    data: &ResearchData,
    screen: &[ScreenRow],
    ranking: &Ranking,
    m: &MandateState,
    variant: RunVariant,
) -> Result<Assessment, StorageError> {
    let gate_context =
        |strategy: String, cash: Decimal, loss: Decimal, stress: Decimal| risk::GateContext {
            mandate: risk::GateMandate {
                paused: m.paused,
                authority: m.authority,
                strategies: m.strategies.clone(),
                capital: m.capital,
                planned_loss: m.planned_loss,
                stress_limit: m.stress_limit,
                daily_loss: m.daily_loss,
                daily_model_budget: m.daily_model_budget,
            },
            account_available: m.account_available,
            account_paused: m.account_paused,
            environment: m.environment,
            // Research runs are fixture sessions: never a live-ready entry (live gate condition
            // 5, "live entries need a real market-data run").
            live_ready: false,
            outstanding_order: m.outstanding_order,
            strategy,
            cash_reservation: cash,
            planned_loss_at_stop: loss,
            stress_loss: stress,
            expected_model_cost: data.expected_model_cost(variant),
        };
    let Some(selected) = &ranking.selected else {
        // Account and mandate state outrank the market reason; a zero-size context reaches only
        // those gates.
        let mut ctx = gate_context(
            m.strategies.first().cloned().unwrap_or_default(),
            Decimal::ZERO,
            Decimal::ZERO,
            Decimal::ZERO,
        );
        ctx.outstanding_order = false;
        ctx.expected_model_cost = Decimal::ZERO;
        if let Some((code, message)) = risk::evaluate_gates(&ctx) {
            return Ok(Assessment::blocked(code, message));
        }
        let spread = screen.iter().all(|r| !r.eligible)
            && screen
                .iter()
                .any(|r| r.exclusion == Some(RejectionCode::SpreadLimit));
        return Ok(if spread {
            let code = GateCode::SpreadLimit;
            Assessment::blocked(code, code.message(None, Some(m.policy.max_spread_bp)))
        } else {
            Assessment {
                sizing: None,
                gate: Some((NO_ELIGIBLE_CODE, NO_ELIGIBLE_MESSAGE.to_string())),
                gate_code: None,
                explained: None,
            }
        });
    };
    let strategy_version = selected.input.strategy_version.clone();
    let manifest = data
        .manifest(&strategy_version)
        .ok_or(StorageError::NotFound("strategy version"))?;
    let mut input = strategy::sizing_input_for(
        &data.fx,
        &manifest,
        sizing_allocation(m),
        m.sizing_planned_loss,
        m.policy.fee_buffer,
    );
    input.expected_model_cost = data.expected_model_cost(variant);
    Ok(assess_sized(m, strategy_version, input))
}

/// The allocation sizing may use: while another order is outstanding its reservation must not
/// read as missing capital.
pub fn sizing_allocation(m: &MandateState) -> Decimal {
    if m.outstanding_order {
        m.capital
    } else {
        m.capital.min(m.allocation_available)
    }
}

/// `risk::size_long` on a prepared sizing input, then `risk::evaluate_gates` on current state.
/// Shared by fixture runs (`assess`) and Market runs (`market_proposal`).
pub fn assess_sized(
    m: &MandateState,
    strategy_version: String,
    input: risk::SizingInput,
) -> Assessment {
    let gate_context =
        |strategy: String, cash: Decimal, loss: Decimal, stress: Decimal| risk::GateContext {
            mandate: risk::GateMandate {
                paused: m.paused,
                authority: m.authority,
                strategies: m.strategies.clone(),
                capital: m.capital,
                planned_loss: m.planned_loss,
                stress_limit: m.stress_limit,
                daily_loss: m.daily_loss,
                daily_model_budget: m.daily_model_budget,
            },
            account_available: m.account_available,
            account_paused: m.account_paused,
            environment: m.environment,
            // The live gate is evaluated where the decision is created (`submit_in_tx`) and
            // again in T1; sizing never reads as live-ready.
            live_ready: false,
            outstanding_order: m.outstanding_order,
            strategy,
            cash_reservation: cash,
            planned_loss_at_stop: loss,
            stress_loss: stress,
            expected_model_cost: input.expected_model_cost,
        };
    let allocation = input.allocation_available;
    let explained = Some((input.clone(), risk::explain_long(&input, None)));
    match risk::size_long(&input) {
        Ok(sizing) => {
            let ctx = gate_context(
                strategy_version,
                sizing.cash_reservation,
                sizing.planned_loss_at_stop,
                sizing.stress_loss,
            );
            let gate = risk::evaluate_gates(&ctx);
            Assessment {
                gate_code: gate.as_ref().map(|(c, _)| *c),
                gate: gate.map(|(c, msg)| (c.as_str(), msg)),
                sizing: Some((input, sizing)),
                explained,
            }
        }
        Err(_) => {
            // Nothing fits: report the gate that even the smallest lot would fail.
            let lot = Decimal::from(input.lot_size.max(1));
            let cash = lot * input.entry_limit + input.fee_reserve;
            let per_share =
                input.entry_limit - input.stop_trigger + input.adverse_execution_per_share;
            let ctx = gate_context(strategy_version, cash, lot * per_share, Decimal::ZERO);
            let (code, message) = risk::evaluate_gates(&ctx).unwrap_or_else(|| {
                let code = if allocation < cash {
                    GateCode::InsufficientCapital
                } else {
                    GateCode::LossLimit
                };
                (code, code.message(Some(cash), None))
            });
            Assessment {
                explained,
                ..Assessment::blocked(code, message)
            }
        }
    }
}

async fn profile_pins(tx: &mut Tx<'_>) -> Result<Vec<Value>, StorageError> {
    profile_pins_in(tx, Environment::Paper).await
}

/// The published model profiles of one book, in role order: what a run pins at start. A fixture
/// run pins the paper profiles (`profile_pins`); a Market run (FIX3-NEWS) pins its own book's.
pub(crate) async fn profile_pins_in(
    tx: &mut Tx<'_>,
    environment: Environment,
) -> Result<Vec<Value>, StorageError> {
    let rows = sqlx::query(
        "SELECT p.profile_id, p.revision, p.role, p.model, p.tools, pr.provider_type
           FROM desk.model_profile_version p
           JOIN desk.model_provider pr USING (tenant_id, provider_id)
          WHERE p.tenant_id = desk.current_tenant() AND p.environment = $1::desk.environment
            AND p.status = 'published'
          ORDER BY p.profile_id, p.revision",
    )
    .bind(environment.as_str())
    .fetch_all(&mut **tx)
    .await?;
    let mut pins = Vec::with_capacity(rows.len());
    for r in rows {
        let role: RoleKey = r.try_get::<String, _>("role")?.parse()?;
        pins.push((
            role.index(),
            json!({
                "role": role.key(),
                "profile_id": r.try_get::<String, _>("profile_id")?,
                "revision": r.try_get::<i32, _>("revision")?,
                "provider_type": r.try_get::<String, _>("provider_type")?,
                "model": r.try_get::<String, _>("model")?,
                "tools": r.try_get::<Vec<String>, _>("tools")?,
            }),
        ));
    }
    pins.sort_by_key(|(i, _)| *i);
    Ok(pins.into_iter().map(|(_, p)| p).collect())
}

async fn insert_candidates(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: RunId,
    data: &ResearchData,
    screen: &[ScreenRow],
    ranking: &Ranking,
) -> Result<(), StorageError> {
    let as_of = data.fx.decision_cutoff;
    let (mut candidate_rank, mut pair_rank, mut previous) = (0, 0, "");
    for pair in &ranking.pairs {
        let PairScore {
            input: p,
            score_bp,
            state,
            rejection,
        } = pair;
        // Display order keeps the pairs of one instrument together.
        if p.instrument_id != previous {
            candidate_rank += 1;
            pair_rank = 0;
            previous = &p.instrument_id;
        }
        pair_rank += 1;
        let row = screen
            .iter()
            .find(|r| r.instrument_id == p.instrument_id)
            .ok_or_else(|| invalid(format!("{} is not screened", p.instrument_id)))?;
        let manifest = data
            .manifests
            .iter()
            .find(|m| m.strategy_version_id == p.strategy_version)
            .ok_or(StorageError::NotFound("strategy version"))?;
        let sample = data.fx.pairs.rows.iter().find(|r| {
            r.instrument_id == p.instrument_id && r.strategy_version == p.strategy_version
        });
        let inputs = json!({
            "lambda": fmt2(p.lambda),
            "reserved_capital": fmt2(p.reserved_capital),
            "spread_bp": fmt2(p.spread_bp),
            "max_spread_bp": p.max_spread_bp.to_string(),
            "quote_age_ms": data.fx.quotes_at_decision.quote_age_ms,
            "sample_size": sample.map_or(0, |s| s.sample_size),
            "effective_sample": sample.map_or(0, |s| s.effective_sample),
            "model_support": p.model_support,
            "executable_quote": p.executable_quote,
            "capacity_ok": p.capacity_ok,
            "stress_ok": p.stress_ok,
            "as_of": timestamp(as_of),
            "units": { "score": "bp", "edge": "USD", "tail": "USD", "spread": "bp" },
        });
        let state = match state {
            CandidateState::Eligible => "Eligible",
            CandidateState::Skipped => "Skipped",
        };
        sqlx::query(
            "INSERT INTO desk.candidate_score (tenant_id, run_id, instrument_id, strategy_version_id,
               candidate_rank, pair_rank, symbol, instrument_name, ev_net_usd, lower_bound_usd,
               es95_usd, reserved_capital_usd, lambda, score_bp, state, rejection_code, why, horizon,
               inputs, as_of)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20)",
        )
        .bind(tenant.as_uuid())
        .bind(run.as_uuid())
        .bind(&p.instrument_id)
        .bind(&p.strategy_version)
        .bind(candidate_rank)
        .bind(pair_rank)
        .bind(&row.symbol)
        .bind(&row.name)
        .bind(p.ev_net)
        .bind(p.lower_bound)
        .bind(p.es95)
        .bind(p.reserved_capital)
        .bind(p.lambda)
        .bind(*score_bp)
        .bind(state)
        .bind(rejection.map(RejectionCode::as_str))
        .bind(strategy::why_for(&data.fx, ranking, pair))
        .bind(format!("{} fixture", manifest.horizon))
        .bind(inputs)
        .bind(as_of)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

fn tape_event(
    run: RunId,
    account: AccountId,
    event_type: EventType,
    producer: &str,
    producer_key: String,
    occurred_at: DateTime<Utc>,
    display: TapeDisplay,
) -> NewEvent {
    NewEvent {
        run_id: run,
        account_id: account,
        environment: Environment::Paper,
        decision_id: None,
        event_type,
        producer: producer.to_string(),
        producer_key,
        occurred_at,
        parent_event_ids: Vec::new(),
        causation_id: None,
        strategy_version: None,
        evidence_refs: Vec::new(),
        summary: display.detail.clone(),
        payload: json!({}),
        display: Some(display),
        tape: true,
    }
}

/// The three tape events of a run that abstains at creation.
/// `profile_pins` leaves a revoked role out, so a run needing it must not start. The same holds
/// for a role whose published profile routes to a disabled provider.
async fn refuse_blocked_profiles(tx: &mut Tx<'_>, variant: RunVariant) -> Result<(), StorageError> {
    let roles: Vec<&str> = required_roles(variant).iter().map(|r| r.key()).collect();
    let blocked: Option<String> = sqlx::query_scalar(
        "SELECT p.role FROM desk.model_profile_version p
           JOIN desk.model_provider pr
             ON pr.tenant_id = p.tenant_id AND pr.provider_id = p.provider_id
          WHERE p.tenant_id = desk.current_tenant() AND p.environment = 'paper'
            AND p.role = ANY($1)
            AND ((p.status = 'published' AND pr.disabled_at IS NOT NULL)
              OR (p.status = 'revoked' AND NOT EXISTS (
                    SELECT 1 FROM desk.model_profile_version n
                     WHERE n.tenant_id = p.tenant_id AND n.environment = p.environment
                       AND n.role = p.role AND n.status = 'published')))
          ORDER BY p.role LIMIT 1",
    )
    .bind(roles)
    .fetch_optional(&mut **tx)
    .await?;
    match blocked {
        Some(role) => Err(StorageError::Api(ApiError::new(
            ErrorCode::ProfileRevoked,
            format!("The {role} model profile is revoked or its provider is disabled."),
        ))),
        None => Ok(()),
    }
}

async fn append_abstention(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: RunId,
    account: AccountId,
    fx: &SessionFixture,
    snapshot: &SnapshotManifest,
    (code, message): (&str, &str),
) -> Result<(), StorageError> {
    for role in [RoleKey::Coordinator, RoleKey::NewsAnalyst] {
        let d = fx
            .provider_output(role.key())
            .ok_or_else(|| invalid(format!("no provider output for {role}")))?
            .display;
        let mut ev = tape_event(
            run,
            account,
            role.event_type(),
            "market.resolve",
            format!("{}:{run}", role.event_type()),
            bar_time(fx.session_start, d.bar),
            TapeDisplay {
                bar: d.bar,
                role: role.index(),
                kind: d.kind,
                title: d.title,
                detail: d.detail,
                qty: 0,
                price: Decimal::ZERO,
            },
        );
        if role == RoleKey::NewsAnalyst {
            ev.evidence_refs = snapshot.evidence_refs.clone();
        }
        trace::append(tx, tenant, ev).await?;
    }
    let template = fx
        .gateway_template("run.abstained")
        .ok_or_else(|| invalid("no run.abstained tape template"))?;
    let bar = template.bar.unwrap_or(ABSTAIN_BAR as u32);
    let mut ev = tape_event(
        run,
        account,
        EventType::RunAbstained,
        "api",
        format!("run.abstained:{run}"),
        bar_time(fx.session_start, bar),
        TapeDisplay {
            bar,
            role: template.role,
            kind: TapeKind::Gate,
            title: template.title,
            detail: template.detail.replace("{gate_message}", message),
            qty: 0,
            price: Decimal::ZERO,
        },
    );
    ev.payload = json!({ "reason_code": code, "message": message });
    trace::append(tx, tenant, ev).await?;
    Ok(())
}

/// Idempotency scope of `startRun`; the stored body is the created `Run`.
pub fn start_run_scope(mandate: MandateId) -> String {
    format!("POST /v1/mandates/{mandate}/runs")
}

fn idempotency_conflict() -> StorageError {
    StorageError::Api(ApiError::new(
        ErrorCode::IdempotencyConflict,
        "Idempotency-Key was already used with a different request.",
    ))
}

fn is_unique_violation(e: &StorageError) -> bool {
    matches!(e, StorageError::Sqlx(e)
        if e.as_database_error().and_then(|d| d.code()).is_some_and(|c| c == "23505"))
}

struct Start {
    input: StartRunInput,
    data: ResearchData,
    now: DateTime<Utc>,
}

/// What `start_run` committed, plus the baseline proposal still to be submitted.
type Started = (StartRunOutput, Option<Box<(Proposal, SubmitContext)>>);

async fn start_in_tx(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    s: &Start,
) -> Result<Started, StorageError> {
    let Start { input, data, now } = s;
    // Real desk 3.2: before anything is written. Every fixture start, evaluation lab included
    // (3.4: recorded sessions are demo-only); fails closed on an unreadable kind.
    if crate::discovery::workspace_kind(tx).await? == crate::discovery::WorkspaceKind::Real {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "This workspace trades real market data only. Recorded sessions are not available.",
        )
        .into());
    }
    let (fx, now) = (&data.fx, *now);
    let scope = start_run_scope(input.mandate_id);
    let (key, hash) = (&input.idempotency_key, &input.request_hash);
    match idempotency::lookup(tx, &scope, key, hash).await? {
        Lookup::Hit { body, .. } => {
            let out: StartRunOutput = serde_json::from_value(json!({
                "run_id": body["run_id"], "display_id": body["display_id"],
                "status": body["status"], "reason": body["reason"], "replayed": true,
            }))
            .map_err(|e| invalid(format!("stored run response: {e}")))?;
            return Ok((out, None));
        }
        Lookup::Conflict => return Err(idempotency_conflict()),
        Lookup::Miss => {}
    }

    let head = mandate_head(tx, input.mandate_id).await?;
    // Every run starts from a fixture session (synthetic symbols, simulated clock), and live
    // entries need a real market-data run (live gate condition 5): a live run is refused whatever
    // the live access. A market-data run will call `live_access::check_entry` with
    // `RunSource::Market` here instead.
    if head.environment == Environment::Live {
        let code = GateCode::LiveDisabled;
        return Err(StorageError::Api(ApiError {
            gate: Some(code),
            ..ApiError::new(ErrorCode::LiveDisabled, code.message(None, None))
        }));
    }
    match input.evaluation {
        Some((_, account)) if account != head.account_id => {
            return Err(StorageError::Conflict(
                "The mandate does not belong to the evaluation account.".into(),
            ))
        }
        None if head.evaluation_account => {
            return Err(StorageError::Conflict(
                "Evaluation mandates run only through evaluations.".into(),
            ))
        }
        _ => {}
    }
    let mut mandate = mandate_revision_state(tx, input.mandate_id, &head, None, None).await?;
    // A fixture run: the fixture's own versions under `fixture_strategies_for` (A §5.4.1).
    mandate.strategies =
        domain::policy::fixture_strategies_for(&mandate.pinned_strategies, fixture_versions(fx));
    // Run keys are unique per tenant, also across mandates.
    let reused: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.workflow_run
          WHERE tenant_id = desk.current_tenant() AND idempotency_key = $1)",
    )
    .bind(key)
    .fetch_one(&mut **tx)
    .await?;
    if reused {
        return Err(idempotency_conflict());
    }
    // A replay or an evaluation is a repeatable experiment: it must not reach an outside venue.
    if matches!(input.trigger.as_str(), "replay" | "evaluation")
        && crate::connections::gateway_for_account(tx, mandate.account_id, mandate.environment)
            .await?
            != GatewayKind::Simulator
    {
        return Err(StorageError::Api(ApiError::new(
            ErrorCode::PolicyRejected,
            "Replays and evaluations run on the simulator only. Switch the account back to it.",
        )));
    }
    refuse_blocked_profiles(tx, input.variant).await?;
    let pins = profile_pins(tx).await?;

    sqlx::query("INSERT INTO desk.run_display_seq (tenant_id) VALUES ($1) ON CONFLICT DO NOTHING")
        .bind(tenant.as_uuid())
        .execute(&mut **tx)
        .await?;
    let number: i64 = sqlx::query_scalar(
        "UPDATE desk.run_display_seq SET next_number = next_number + 1
          WHERE tenant_id = $1 RETURNING next_number - 1",
    )
    .bind(tenant.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    let display_id = format!("R-{number}");
    let seeded = input.pace_mode == PaceMode::Seed;
    let run_id = if seeded {
        format!("00000000-0000-4000-8000-{number:012}")
            .parse()
            .map_err(|e| invalid(format!("seed run id: {e}")))?
    } else {
        RunId::new_v4()
    };

    let strategy_digests: Vec<(String, String)> = data
        .manifests
        .iter()
        .map(|m| (m.strategy_version_id.clone(), m.content_digest.clone()))
        .collect();
    let snapshot = market::freeze(fx, fx.decision_cutoff, &strategy_digests);
    sqlx::query(
        "INSERT INTO desk.snapshot (snapshot_id, session_id, as_of, manifest, digest)
         VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING",
    )
    .bind(&snapshot.snapshot_id)
    .bind(&snapshot.session_id)
    .bind(snapshot.as_of)
    .bind(serde_json::to_value(&snapshot).map_err(|e| invalid(e.to_string()))?)
    .bind(&snapshot.digest)
    .execute(&mut **tx)
    .await?;
    // The stored snapshot is authoritative; a different one under the same id means the inputs
    // changed underneath it.
    let stored: Option<String> =
        sqlx::query_scalar("SELECT digest FROM desk.snapshot WHERE snapshot_id = $1")
            .bind(&snapshot.snapshot_id)
            .fetch_optional(&mut **tx)
            .await?;
    if stored.as_deref() != Some(snapshot.digest.as_str()) {
        return Err(StorageError::Conflict(format!(
            "Snapshot {} was frozen from different inputs.",
            snapshot.snapshot_id
        )));
    }

    let created_at = if seeded { fx.decided_at() } else { now };
    sqlx::query(
        "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
           mandate_id, mandate_revision, variant, fixture, trigger, seed, snapshot_id,
           graph_revision, status, profile_pins, idempotency_key, request_hash, evaluation_id,
           created_at)
         VALUES ($1,$2,$3,$4,$5::desk.environment,$6,$7,$8,$9,$10,$11,$12,$13,'Researching',$14,
           $15,$16,$17,$18)",
    )
    .bind(tenant.as_uuid())
    .bind(run_id.as_uuid())
    .bind(&display_id)
    .bind(mandate.account_id.as_uuid())
    .bind(mandate.environment.as_str())
    .bind(input.mandate_id.as_uuid())
    .bind(mandate.revision)
    .bind(input.variant.as_str())
    .bind(input.fixture.as_str())
    .bind(&input.trigger)
    .bind(input.seed)
    .bind(&snapshot.snapshot_id)
    .bind(GRAPH_REVISION)
    .bind(Value::from(pins.clone()))
    .bind(key)
    .bind(hash)
    .bind(input.evaluation.map(|(id, _)| id.as_uuid()))
    .bind(created_at)
    .execute(&mut **tx)
    .await?;
    let pace_ms = if input.pace_mode == PaceMode::Instant {
        0
    } else {
        STREAM_PACE_MS
    };
    sqlx::query(
        "INSERT INTO desk.run_clock (tenant_id, run_id, clock_kind, session_start, bar, pace_mode, pace_ms)
         VALUES ($1,$2,'simulated',$3,0,$4,$5)",
    )
    .bind(tenant.as_uuid())
    .bind(run_id.as_uuid())
    .bind(fx.session_start)
    .bind(input.pace_mode.as_str())
    .bind(pace_ms)
    .execute(&mut **tx)
    .await?;
    trace::append(
        tx,
        tenant,
        NewEvent {
            run_id,
            account_id: mandate.account_id,
            environment: mandate.environment,
            decision_id: None,
            event_type: EventType::RunCreated,
            producer: "api".into(),
            producer_key: "run.created".into(),
            occurred_at: fx.session_start,
            parent_event_ids: Vec::new(),
            causation_id: None,
            strategy_version: None,
            evidence_refs: Vec::new(),
            summary: format!("{display_id} created."),
            payload: json!({
                "display_id": display_id, "variant": input.variant, "fixture": input.fixture,
                "trigger": input.trigger, "mandate_revision": mandate.revision,
                "snapshot_id": snapshot.snapshot_id,
            }),
            display: None,
            tape: false,
        },
    )
    .await?;

    let (screen, ranking, _) = data.rank(&mandate.policy);
    insert_candidates(tx, tenant, run_id, data, &screen, &ranking).await?;
    let assessment = assess(data, &screen, &ranking, &mandate, input.variant)?;

    let mut proposal = None;
    let (status, reason) = if let Some((code, message)) = &assessment.gate {
        append_abstention(
            tx,
            tenant,
            run_id,
            mandate.account_id,
            fx,
            &snapshot,
            (code, message),
        )
        .await?;
        sqlx::query(
            "UPDATE desk.workflow_run SET status = 'Abstained', reason = $3,
                    terminal_reason_code = $4, updated_at = now()
              WHERE tenant_id = $1 AND run_id = $2",
        )
        .bind(tenant.as_uuid())
        .bind(run_id.as_uuid())
        .bind(message)
        .bind(code)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "UPDATE desk.run_clock SET bar = $3, terminal = true, updated_at = now()
              WHERE tenant_id = $1 AND run_id = $2",
        )
        .bind(tenant.as_uuid())
        .bind(run_id.as_uuid())
        .bind(ABSTAIN_BAR)
        .execute(&mut **tx)
        .await?;
        crate::settlement::settle_receipt(tx, tenant, run_id).await?;
        (RunStatus::Abstained, Some(message.clone()))
    } else if input.variant == RunVariant::Baseline {
        let (_, sizing) = assessment
            .sizing
            .as_ref()
            .ok_or_else(|| invalid("an unblocked run has a sizing"))?;
        let selected = ranking
            .selected
            .as_ref()
            .ok_or_else(|| invalid("an unblocked run has a selection"))?;
        let manifest = data
            .manifest(&selected.input.strategy_version)
            .ok_or(StorageError::NotFound("strategy version"))?;
        let built = strategy::build_proposal(&strategy::BaselineContext {
            fx,
            manifest: &manifest,
            ranking: &ranking,
            sizing,
            run_id,
            account_id: mandate.account_id,
            mandate_id: input.mandate_id,
            mandate_revision: mandate.revision,
            policy_digest: mandate.policy_digest.clone(),
            snapshot: &snapshot,
            variant: input.variant,
            expected_model_cost: data.expected_model_cost(input.variant),
        })
        .map_err(|e| invalid(e.to_string()))?;
        let context = SubmitContext {
            sizing_id: None,
            ranking_id: Some(ranking.ranking_id.clone()),
            authority_override: input.evaluation.map(|_| Authority::AutoPaper),
        };
        proposal = Some(Box::new((built, context)));
        (RunStatus::Researching, None)
    } else {
        sqlx::query(
            "INSERT INTO desk.research_job (tenant_id, run_id, kind, dedupe_key)
             VALUES ($1,$2,'run.start','start')",
        )
        .bind(tenant.as_uuid())
        .bind(run_id.as_uuid())
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "UPDATE desk.run_clock SET awaiting = 'decision', updated_at = now()
              WHERE tenant_id = $1 AND run_id = $2",
        )
        .bind(tenant.as_uuid())
        .bind(run_id.as_uuid())
        .execute(&mut **tx)
        .await?;
        (RunStatus::Researching, None)
    };

    if !seeded {
        crate::activity::log(
            tx,
            tenant,
            "Research",
            &format!("{display_id} · {status}"),
            now,
            Some(mandate.environment),
        )
        .await?;
    }
    let body = json!({
        "run_id": run_id,
        "display_id": display_id,
        "account_id": mandate.account_id,
        "environment": mandate.environment,
        "mandate_id": input.mandate_id,
        "mandate_revision": mandate.revision,
        "mandate_name": mandate.name,
        "mandate_authority": mandate.authority,
        "status": status,
        "variant": input.variant,
        "fixture": input.fixture,
        "created_at": timestamp(created_at),
        "decision_id": null,
        "reason": reason,
        "shares_held": 0,
        "profile_pins": pins,
    });
    idempotency::store(tx, tenant, &scope, key, hash, 202, &body).await?;
    Ok((
        StartRunOutput {
            run_id,
            display_id,
            status,
            reason,
            replayed: false,
        },
        proposal,
    ))
}

pub async fn start_run(
    pool: &PgPool,
    tenant: TenantId,
    fixtures_dir: &Path,
    strategies_dir: &Path,
    input: StartRunInput,
    clock: &dyn Clock,
) -> Result<StartRunOutput, StorageError> {
    // File reads happen before the transaction: nothing blocks while it is open.
    let data = ResearchData::load(fixtures_dir, strategies_dir, input.fixture)?;
    let start = Arc::new(Start {
        input,
        data,
        now: clock.now(),
    });
    let attempt = || {
        let start = start.clone();
        tx::with_retry(pool, tenant, move |t| {
            let start = start.clone();
            async move { start_in_tx(t, tenant, &start).await }.boxed()
        })
    };
    let (out, proposal) = match attempt().await {
        // A concurrent request with the same key won; this one now reads its response.
        Err(e) if is_unique_violation(&e) => attempt().await?,
        other => other?,
    };
    if let Some(submission) = proposal {
        let (proposal, context) = *submission;
        // The run is committed. If the submit fails, the session driver abstains it at the
        // decision deadline.
        if let Err(error) =
            crate::decisions::submit_proposal(pool, tenant, out.run_id, proposal, context, clock)
                .await
        {
            tracing::error!(%error, run = %out.run_id, "baseline proposal submit failed");
        }
    }
    Ok(out)
}

/// The newest run of `account` that has candidate scores.
pub async fn latest_opportunities(
    tx: &mut Tx<'_>,
    account: AccountId,
) -> Result<Option<RunId>, StorageError> {
    // Display numbers give creation order; `created_at` mixes simulated and wall time.
    let run: Option<Uuid> = sqlx::query_scalar(
        "SELECT r.run_id FROM desk.workflow_run r
          WHERE r.tenant_id = desk.current_tenant() AND r.account_id = $1
            AND EXISTS (SELECT 1 FROM desk.candidate_score c
                         WHERE c.tenant_id = r.tenant_id AND c.run_id = r.run_id)
          ORDER BY substring(r.display_id FROM 3)::bigint DESC LIMIT 1",
    )
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    Ok(run.map(RunId::from_uuid))
}

pub async fn read_candidates(
    tx: &mut Tx<'_>,
    run: RunId,
) -> Result<Vec<CandidateRow>, StorageError> {
    let rows = sqlx::query(
        "SELECT c.*, s.name AS strategy_name, s.version AS strategy_number
           FROM desk.candidate_score c JOIN desk.strategy_version s USING (strategy_version_id)
          WHERE c.tenant_id = desk.current_tenant() AND c.run_id = $1
          ORDER BY c.candidate_rank, c.pair_rank",
    )
    .bind(run.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    let mut out: Vec<CandidateRow> = Vec::new();
    for r in rows {
        let money = |column: &str| -> Result<Option<String>, StorageError> {
            Ok(r.try_get::<Option<Decimal>, _>(column)?.map(fmt2))
        };
        let state: String = r.try_get("state")?;
        let pair = CandidatePair {
            strategy_version: r.try_get("strategy_version_id")?,
            strategy: r.try_get("strategy_name")?,
            score: money("score_bp")?,
            state: state.clone(),
            rejection_code: r.try_get("rejection_code")?,
            edge: money("lower_bound_usd")?,
            tail: money("es95_usd")?,
        };
        let instrument_id: String = r.try_get("instrument_id")?;
        if let Some(candidate) = out.last_mut().filter(|c| c.instrument_id == instrument_id) {
            candidate.pairs.push(pair);
            continue;
        }
        // The first pair (pair_rank 1) is the candidate's best.
        out.push(CandidateRow {
            instrument_id,
            sym: r.try_get("symbol")?,
            name: r.try_get("instrument_name")?,
            strategy: pair.strategy.clone(),
            strategy_version: pair.strategy_version.clone(),
            v: r.try_get("strategy_number")?,
            score: pair.score.clone(),
            edge: pair.edge.clone(),
            tail: pair.tail.clone(),
            ev_net: money("ev_net_usd")?,
            state: if state == "Eligible" {
                CandidateState::Eligible
            } else {
                CandidateState::Skipped
            },
            why: r.try_get("why")?,
            rejection_code: pair.rejection_code.clone(),
            candidate_rank: r.try_get("candidate_rank")?,
            horizon: Some(r.try_get("horizon")?),
            inputs: Some(r.try_get("inputs")?),
            pairs: vec![pair],
        });
    }
    Ok(out)
}

/// Display id and information time of a run's candidates. `NotFound` for another tenant's run.
pub async fn opportunity_header(
    tx: &mut Tx<'_>,
    run: RunId,
) -> Result<(String, Option<DateTime<Utc>>), StorageError> {
    sqlx::query_as(
        "SELECT r.display_id, (SELECT max(c.as_of) FROM desk.candidate_score c
                                WHERE c.tenant_id = r.tenant_id AND c.run_id = r.run_id)
           FROM desk.workflow_run r
          WHERE r.tenant_id = desk.current_tenant() AND r.run_id = $1",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("run"))
}

pub async fn require_account(tx: &mut Tx<'_>, account: AccountId) -> Result<(), StorageError> {
    sqlx::query(
        "SELECT 1 FROM desk.account WHERE tenant_id = desk.current_tenant() AND account_id = $1",
    )
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .map(|_| ())
    .ok_or(StorageError::NotFound("account"))
}

/// The pinned facts of a run that the research tools read.
#[derive(Debug, Clone)]
pub struct RunRecord {
    pub run_id: RunId,
    pub display_id: String,
    pub account_id: AccountId,
    pub environment: Environment,
    pub mandate_id: MandateId,
    pub mandate_revision: i32,
    pub variant: RunVariant,
    pub fixture: FixtureId,
    pub seed: i64,
    pub graph_revision: String,
    pub profile_pins: Value,
    pub snapshot: SnapshotManifest,
    pub clock_kind: String,
    pub session_start: DateTime<Utc>,
    pub bar: i32,
}

/// FIX3-NEWS: a research tool (`score`, `size-preview`, `scenario`) asked about a Market run is
/// refused with the reason. The server already scored the run through its `ScoringSource`,
/// sized and gated it (`market_proposal`) at start, from the run's own snapshot; recomputing
/// from newer data would describe a run that never happened, and the fixture models have no
/// Market inputs. Nothing is invented.
pub async fn refuse_market_tool(
    tx: &mut Tx<'_>,
    run: RunId,
    tool: &str,
) -> Result<(), StorageError> {
    if is_market_run(tx, run).await? {
        return Err(StorageError::Api(ApiError::new(
            ErrorCode::Conflict,
            format!(
                "The {tool} tool serves fixture runs only. This is a Market run: the server \
                 scored, sized and gated it at start from its own snapshot."
            ),
        )));
    }
    Ok(())
}

/// Whether `run` is one of the tenant's Market runs (`run_source = market`).
pub async fn is_market_run(tx: &mut Tx<'_>, run: RunId) -> Result<bool, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.workflow_run
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND run_source = 'market')",
    )
    .bind(run.as_uuid())
    .fetch_one(&mut **tx)
    .await?)
}

pub async fn run_record(tx: &mut Tx<'_>, run: RunId) -> Result<RunRecord, StorageError> {
    // A Market run has no fixture snapshot: the research tools refuse it precisely (409), never
    // as a missing run or a decode failure.
    let fixture: Option<Option<String>> = sqlx::query_scalar(
        "SELECT fixture FROM desk.workflow_run
          WHERE tenant_id = desk.current_tenant() AND run_id = $1",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(None) = fixture {
        require_fixture(None, run)?;
    }
    let r = sqlx::query(
        "SELECT r.*, r.environment::text AS env, s.manifest, c.clock_kind, c.session_start, c.bar
           FROM desk.workflow_run r
           JOIN desk.snapshot s ON s.snapshot_id = r.snapshot_id
           JOIN desk.run_clock c ON c.tenant_id = r.tenant_id AND c.run_id = r.run_id
          WHERE r.tenant_id = desk.current_tenant() AND r.run_id = $1",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("run"))?;
    Ok(RunRecord {
        run_id: run,
        display_id: r.try_get("display_id")?,
        account_id: AccountId::from_uuid(r.try_get("account_id")?),
        environment: r.try_get::<String, _>("env")?.parse()?,
        mandate_id: MandateId::from_uuid(r.try_get("mandate_id")?),
        mandate_revision: r.try_get("mandate_revision")?,
        variant: r.try_get::<String, _>("variant")?.parse()?,
        fixture: require_fixture(r.try_get("fixture")?, run)?.parse()?,
        seed: r.try_get("seed")?,
        graph_revision: r.try_get("graph_revision")?,
        profile_pins: r.try_get("profile_pins")?,
        snapshot: serde_json::from_value(r.try_get("manifest")?)
            .map_err(|e| invalid(format!("snapshot manifest: {e}")))?,
        clock_kind: r.try_get("clock_kind")?,
        session_start: r.try_get("session_start")?,
        bar: r.try_get("bar")?,
    })
}

/// A snapshot referenced by one of the tenant's runs, with that session's fixture id.
pub async fn tenant_snapshot(
    tx: &mut Tx<'_>,
    snapshot_id: &str,
) -> Result<(SnapshotManifest, FixtureId), StorageError> {
    let (manifest, fixture): (Value, String) = sqlx::query_as(
        "SELECT s.manifest, r.fixture FROM desk.snapshot s
           JOIN desk.workflow_run r ON r.snapshot_id = s.snapshot_id
          WHERE r.tenant_id = desk.current_tenant() AND s.snapshot_id = $1 LIMIT 1",
    )
    .bind(snapshot_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("snapshot"))?;
    Ok((
        serde_json::from_value(manifest).map_err(|e| invalid(format!("snapshot manifest: {e}")))?,
        fixture.parse()?,
    ))
}

/// The model profiles (model-profile.v1.json) at the revisions the run pinned, in role order.
pub async fn pinned_profiles(tx: &mut Tx<'_>, pins: &Value) -> Result<Vec<Value>, StorageError> {
    let mut out = Vec::new();
    for pin in pins.as_array().into_iter().flatten() {
        let r = sqlx::query(
            "SELECT p.*, p.environment::text AS env, pr.provider_type,
                    pr.endpoint, pr.credential_method, pr.credential_ref,
                    f.models[1] AS fallback_model, f.endpoint AS fallback_endpoint,
                    f.provider_type AS fallback_provider_type
               FROM desk.model_profile_version p
               JOIN desk.model_provider pr ON pr.tenant_id = p.tenant_id AND pr.provider_id = p.provider_id
               LEFT JOIN desk.model_provider f ON f.tenant_id = p.tenant_id AND f.provider_id = p.fallback_provider_id
              WHERE p.tenant_id = desk.current_tenant() AND p.profile_id = $1 AND p.revision = $2",
        )
        .bind(pin["profile_id"].as_str())
        .bind(pin["revision"].as_i64().map(|v| v as i32))
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(StorageError::NotFound("pinned model profile"))?;
        let role: String = r.try_get("role")?;
        let revision: i32 = r.try_get("revision")?;
        let method: String = r.try_get("credential_method")?;
        let secret_ref = match method.as_str() {
            "fixture" => Some("fixture".to_string()),
            _ => r.try_get::<Option<String>, _>("credential_ref")?,
        };
        let fallback = r
            .try_get::<Option<Uuid>, _>("fallback_provider_id")?
            .zip(r.try_get::<Option<String>, _>("fallback_model")?)
            .map(|(id, model)| -> Result<Value, StorageError> {
                Ok(json!({
                    "provider_id": id,
                    "model_ref": model,
                    "endpoint": r.try_get::<String, _>("fallback_endpoint")?,
                    "provider_type": r.try_get::<String, _>("fallback_provider_type")?,
                }))
            })
            .transpose()?;
        out.push(json!({
            "role": role,
            "environment": r.try_get::<String, _>("env")?,
            "profile_id": r.try_get::<String, _>("profile_id")?,
            "revision": revision,
            "provider": r.try_get::<String, _>("provider_type")?,
            "provider_id": r.try_get::<Uuid, _>("provider_id")?,
            "credential_method": method,
            "endpoint": r.try_get::<String, _>("endpoint")?,
            "model_ref": r.try_get::<String, _>("model")?,
            "reasoning": r.try_get::<Value, _>("reasoning")?,
            "limits": {
                "max_output_tokens": r.try_get::<i32, _>("max_output_tokens")?,
                "timeout_ms": r.try_get::<i32, _>("timeout_s")? * 1000,
                "max_attempts": r.try_get::<i32, _>("retry_limit")? + 1,
                "context_tokens": r.try_get::<i32, _>("context_tokens")?,
            },
            "budget": {
                "currency": "USD",
                "max_call": fmt2(r.try_get("max_cost_call_usd")?),
                "max_day": fmt2(r.try_get("max_day_usd")?),
            },
            "tools": r.try_get::<Vec<String>, _>("tools")?,
            "prompt_ref": format!("{role}@{revision}"),
            "prompt_body": r.try_get::<String, _>("prompt_body")?,
            "secret_ref": secret_ref,
            "fallback_routes": fallback.into_iter().collect::<Vec<_>>(),
            "harness": {
                "research_rounds": r.try_get::<i32, _>("research_rounds")?,
                "retry_limit": r.try_get::<i32, _>("retry_limit")?,
                "memory_scope": r.try_get::<String, _>("memory_scope")?,
            },
        }));
    }
    Ok(out)
}

/// (limit, settled, reserved) of the run budget and of the mandate's newest day budget. A budget
/// that does not exist yet shows its mandate limit, unspent.
pub async fn budgets(
    tx: &mut Tx<'_>,
    run: &RunRecord,
    mandate: &MandateState,
) -> Result<[(Decimal, Decimal, Decimal); 2], StorageError> {
    let mut read = Vec::with_capacity(2);
    for (scope, pattern, limit) in [
        (
            "run",
            run.run_id.to_string(),
            mandate.policy.per_run_model_cap,
        ),
        (
            "day",
            format!("%|{}", run.mandate_id),
            mandate.daily_model_budget,
        ),
    ] {
        let row: Option<(Decimal, Decimal, Decimal)> = sqlx::query_as(
            "SELECT limit_usd, settled_usd, reserved_usd FROM desk.usage_budget
              WHERE tenant_id = desk.current_tenant() AND scope = $1 AND scope_key LIKE $2
              ORDER BY scope_key DESC LIMIT 1",
        )
        .bind(scope)
        .bind(pattern)
        .fetch_optional(&mut **tx)
        .await?;
        read.push(row.unwrap_or((limit, Decimal::ZERO, Decimal::ZERO)));
    }
    Ok([read[0], read[1]])
}

/// The run's newest decision, as `RunContext.decision`.
pub async fn latest_decision(tx: &mut Tx<'_>, run: RunId) -> Result<Option<Value>, StorageError> {
    let row: Option<(Uuid, String, String, DateTime<Utc>)> = sqlx::query_as(
        "SELECT decision_id, status, proposal_digest, expires_at FROM desk.decision
          WHERE tenant_id = desk.current_tenant() AND run_id = $1
          ORDER BY (status = 'superseded'), created_at DESC LIMIT 1",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row.map(|(id, status, digest, expires_at)| {
        json!({ "decision_id": id, "status": status, "proposal_digest": digest,
                "expires_at": timestamp(expires_at) })
    }))
}

/// The run's position, as `RunContext.position`. `entry_basis` is the cost of the buy executions.
pub async fn position(tx: &mut Tx<'_>, run: RunId) -> Result<Option<Value>, StorageError> {
    let row: Option<(Uuid, i64, String, Decimal)> = sqlx::query_as(
        "SELECT p.episode_id, p.held_qty, p.state,
                COALESCE((SELECT sum(e.quantity * e.price_usd) FROM desk.execution e
                           JOIN desk.order_intent i USING (tenant_id, account_id, environment, intent_id)
                          WHERE i.tenant_id = p.tenant_id AND i.run_id = p.run_id
                            AND e.side = 'buy' AND e.status <> 'busted'), 0)
           FROM desk.position_episode p
          WHERE p.tenant_id = desk.current_tenant() AND p.run_id = $1",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row.map(|(id, held, state, basis)| {
        json!({ "episode_id": id, "held_qty": held, "state": state, "entry_basis": fmt2(basis) })
    }))
}

/// True when the persisted candidate rows agree with a recomputed ranking.
pub async fn ranking_matches(
    tx: &mut Tx<'_>,
    run: RunId,
    ranking: &Ranking,
) -> Result<bool, StorageError> {
    let stored: Vec<(String, String, Option<Decimal>, Option<String>)> = sqlx::query_as(
        "SELECT instrument_id, strategy_version_id, score_bp, rejection_code
           FROM desk.candidate_score
          WHERE tenant_id = desk.current_tenant() AND run_id = $1
          ORDER BY candidate_rank, pair_rank",
    )
    .bind(run.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    Ok(stored.len() == ranking.pairs.len()
        && stored.iter().zip(&ranking.pairs).all(|(s, p)| {
            s.0 == p.input.instrument_id
                && s.1 == p.input.strategy_version
                && s.2 == p.score_bp
                && s.3.as_deref() == p.rejection.map(RejectionCode::as_str)
        }))
}

/// One validated role output to append (internal.v1 `appendRoleEvent`).
#[derive(Debug, Clone)]
pub struct RoleEvent {
    pub run_id: RunId,
    pub role: RoleKey,
    pub node_id: String,
    pub logical_invocation: String,
    pub attempt: i32,
    pub lease_epoch: i64,
    pub input_hash: String,
    pub occurred_at: DateTime<Utc>,
    pub summary: String,
    pub display: TapeDisplay,
    pub tape: bool,
    pub evidence_refs: Vec<String>,
    pub strategy_version: Option<String>,
    pub usage_attempt_ids: Vec<Uuid>,
    /// The whole role output document.
    pub role_output: Value,
}

/// Audit record of one tool call (role-outputs.v1 `ToolCall`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCall {
    pub tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
}

/// Provenance of one evidence ref a role used (role-outputs.v1 `EvidenceCitation`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvidenceCitation {
    #[serde(rename = "ref")]
    pub evidence_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at: Option<DateTime<Utc>>,
}

/// What `appendRoleEvent` carries beside the role output. Absent data stays absent from the
/// payload; absent causality is derived from the graph.
#[derive(Debug, Clone, Default)]
pub struct RoleAudit {
    pub tool_calls: Option<Vec<ToolCall>>,
    pub reasoning_tokens: Option<u64>,
    pub evidence: Option<Vec<EvidenceCitation>>,
    pub parent_event_ids: Vec<String>,
    pub causation_id: Option<Uuid>,
}

/// A stored node result (internal.v1 `NodeResult`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NodeResult {
    pub node_id: String,
    pub logical_invocation: String,
    pub attempt: i32,
    pub status: String,
    pub result_ref: Value,
    pub actual_cost_usd: Option<String>,
}

/// The latest accepted result of a logical invocation. `NotFound` also for another tenant's run.
pub async fn node_result(
    tx: &mut Tx<'_>,
    run: RunId,
    logical_invocation: &str,
) -> Result<NodeResult, StorageError> {
    let r = sqlx::query(
        "SELECT node_id, logical_invocation, attempt, status, result_ref, actual_cost_usd
           FROM desk.node_result
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND logical_invocation = $2
            AND status = 'accepted'
          ORDER BY attempt DESC, created_at DESC, node_id LIMIT 1",
    )
    .bind(run.as_uuid())
    .bind(logical_invocation)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("node result"))?;
    Ok(NodeResult {
        node_id: r.try_get("node_id")?,
        logical_invocation: r.try_get("logical_invocation")?,
        attempt: r.try_get("attempt")?,
        status: r.try_get("status")?,
        result_ref: r.try_get("result_ref")?,
        actual_cost_usd: r
            .try_get::<Option<Decimal>, _>("actual_cost_usd")?
            .map(|cost| cost.normalize().to_string()),
    })
}

/// The strategy release of the run's selected pair, from the persisted scores (the scorer's order:
/// score, then lower tail loss, then strategy id). `None` when nothing was eligible.
pub async fn selected_strategy_version(
    tx: &mut Tx<'_>,
    run: RunId,
) -> Result<Option<String>, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT strategy_version_id FROM desk.candidate_score
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND state = 'Eligible'
          ORDER BY score_bp DESC, es95_usd ASC, strategy_version_id, candidate_rank LIMIT 1",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?)
}

/// The roles whose events a role consumes (design §9). The monitor and the reviewer are triggered
/// by gateway events instead.
fn upstream_roles(role: RoleKey) -> &'static [RoleKey] {
    use RoleKey::*;
    match role {
        NewsAnalyst | TechnicalAnalyst | QuantResearcher => &[Coordinator],
        StrategySelector | Challenger => &[NewsAnalyst, TechnicalAnalyst, QuantResearcher],
        PortfolioPlanner => &[StrategySelector, Challenger],
        Coordinator | PositionMonitor | OutcomeReviewer => &[],
    }
}

/// Monitoring and review happen after the decision, at the bar they report on.
fn follows_decision(role: RoleKey) -> bool {
    matches!(role, RoleKey::PositionMonitor | RoleKey::OutcomeReviewer)
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct Cause {
    event_id: Uuid,
    occurred_at: DateTime<Utc>,
}

/// The events of this run that produced the node's inputs, oldest first. Walks further up the
/// graph when a variant skipped a role, and ends at the run's creation.
async fn derived_causes(
    tx: &mut Tx<'_>,
    run: RunId,
    role: RoleKey,
    at: DateTime<Utc>,
) -> Result<Vec<Cause>, StorageError> {
    let mut roles = upstream_roles(role).to_vec();
    while !roles.is_empty() {
        let producers: Vec<String> = roles.iter().map(|r| format!("research.{r}")).collect();
        let found: Vec<Cause> = sqlx::query_as(
            "SELECT event_id, occurred_at FROM desk.trace_event
              WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND producer = ANY($2)
              ORDER BY seq",
        )
        .bind(run.as_uuid())
        .bind(producers)
        .fetch_all(&mut **tx)
        .await?;
        if !found.is_empty() {
            return Ok(found);
        }
        let mut next: Vec<RoleKey> = Vec::new();
        for role in roles.iter().flat_map(|r| upstream_roles(*r)) {
            if !next.contains(role) {
                next.push(*role);
            }
        }
        roles = next;
    }
    // The trigger: for later jobs the last gateway event up to their bar, else the creation.
    let latest = follows_decision(role);
    Ok(sqlx::query_as(
        "SELECT event_id, occurred_at FROM desk.trace_event
          WHERE tenant_id = desk.current_tenant() AND run_id = $1
            AND producer NOT LIKE 'research.%'
            AND (seq = 1 OR ($2 AND occurred_at <= $3))
          ORDER BY seq DESC LIMIT 1",
    )
    .bind(run.as_uuid())
    .bind(latest)
    .bind(at)
    .fetch_all(&mut **tx)
    .await?)
}

/// Events of the run named by the worker, in the order given. Any other id is refused.
async fn named_causes(
    tx: &mut Tx<'_>,
    run: RunId,
    ids: &[String],
) -> Result<Vec<Cause>, StorageError> {
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        let found: Option<Cause> = match Uuid::parse_str(id) {
            Ok(event_id) => {
                sqlx::query_as(
                    "SELECT event_id, occurred_at FROM desk.trace_event
                      WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND event_id = $2",
                )
                .bind(run.as_uuid())
                .bind(event_id)
                .fetch_optional(&mut **tx)
                .await?
            }
            Err(_) => None,
        };
        out.push(found.ok_or_else(|| {
            StorageError::Api(ApiError::new(
                ErrorCode::Validation,
                format!("Event {id} is not part of this run."),
            ))
        })?);
    }
    Ok(out)
}

/// Design C-01: the sim time of a fixture role event, a function of the fixture and the trace
/// only. Research before the decision falls between the first known pinned evidence and the
/// decision, one second per role, and never precedes the evidence it cites or the events it
/// consumed.
fn sim_time(
    fx: &SessionFixture,
    run: &RunRecord,
    e: &RoleEvent,
    causes: &[Cause],
) -> DateTime<Utc> {
    if follows_decision(e.role) {
        return bar_time(run.session_start, e.display.bar);
    }
    let known = |refs: &[String]| {
        fx.evidence
            .iter()
            .filter(|s| refs.contains(&format!("{}@{}", s.evidence_id, s.revision)))
            .map(|s| s.known_at)
            .collect::<Vec<_>>()
    };
    let decided = run.snapshot.as_of;
    let first = known(&run.snapshot.evidence_refs)
        .into_iter()
        .min()
        .unwrap_or(decided);
    let slot = first + Duration::seconds(i64::from(e.role.index()));
    known(&e.evidence_refs)
        .into_iter()
        .chain(causes.iter().map(|c| c.occurred_at))
        .fold(slot, DateTime::max)
        .min(decided)
}

/// Fences stale leases, rejects evidence outside the pinned manifest, then appends the trace event
/// (idempotent per logical invocation) and records the node result.
pub async fn append_role_event(
    pool: &PgPool,
    tenant: TenantId,
    event: RoleEvent,
) -> Result<AppendResult, StorageError> {
    let event = Arc::new(event);
    tx::with_retry(pool, tenant, move |t| {
        let event = event.clone();
        async move { append_role_event_in_tx(t, tenant, &event, &RoleAudit::default(), None).await }
            .boxed()
    })
    .await
}

/// `append_role_event` with the audit data stored in the payload, and `occurred_at` replaced by
/// sim time (design C-01) for runs on a simulated clock.
pub async fn append_role_event_audited(
    pool: &PgPool,
    tenant: TenantId,
    event: RoleEvent,
    audit: RoleAudit,
    fixtures_dir: &Path,
) -> Result<AppendResult, StorageError> {
    // File reads happen before the transaction: nothing blocks while it is open.
    let fixture = {
        let mut t = tx::scoped_read(pool, tenant).await?;
        match market_role_run(&mut t, event.run_id).await? {
            // A Market run has no fixture session to load (FIX3-NEWS).
            Some(_) => None,
            None => Some(run_record(&mut t, event.run_id).await?.fixture),
        }
    };
    let fx = fixture
        .map(|f| market::load_by_id(fixtures_dir, f).map_err(|e| invalid(e.to_string())))
        .transpose()?;
    let args = Arc::new((event, audit, fx));
    tx::with_retry(pool, tenant, move |t| {
        let args = args.clone();
        async move {
            let (event, audit, fx) = &*args;
            append_role_event_in_tx(t, tenant, event, audit, fx.as_ref()).await
        }
        .boxed()
    })
    .await
}

/// The roles that may make a model call on a Market run (FIX3-NEWS): the News analyst reads the
/// vendor news pinned in the run's own snapshot. Every other role's inputs are fixture-only or
/// are decided by the server at start; its output there is commentary that nothing reads, so
/// it is refused rather than stored.
/// Live Market runs; paper adds the crew (`usage::market_roles`).
pub const MARKET_ROLES: [RoleKey; 1] = [RoleKey::NewsAnalyst];

/// What a role event on a Market run needs from the run: no fixture snapshot exists, so the
/// pinned evidence is the run's own `run.created` snapshot.
struct MarketRoleRun {
    account_id: AccountId,
    environment: Environment,
    created_at: DateTime<Utc>,
    bar: i32,
    evidence_refs: Vec<String>,
}

async fn market_role_run(
    tx: &mut Tx<'_>,
    run: RunId,
) -> Result<Option<MarketRoleRun>, StorageError> {
    type Row = (Uuid, String, DateTime<Utc>, i32, Option<Value>);
    let row: Option<Row> = sqlx::query_as(
        "SELECT r.account_id, r.environment::text, r.created_at, c.bar,
                (SELECT e.payload->'snapshot'->'evidence_refs' FROM desk.trace_event e
                  WHERE e.tenant_id = r.tenant_id AND e.run_id = r.run_id
                    AND e.event_type = 'run.created' ORDER BY e.seq LIMIT 1)
           FROM desk.workflow_run r JOIN desk.run_clock c USING (tenant_id, run_id)
          WHERE r.tenant_id = desk.current_tenant() AND r.run_id = $1
            AND r.run_source = 'market'",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    row.map(|(account, env, created_at, bar, refs)| {
        Ok(MarketRoleRun {
            account_id: AccountId::from_uuid(account),
            environment: env.parse()?,
            created_at,
            bar,
            evidence_refs: refs
                .map(serde_json::from_value)
                .transpose()
                .map_err(|e| invalid(format!("market snapshot evidence: {e}")))?
                .unwrap_or_default(),
        })
    })
    .transpose()
}

async fn append_role_event_in_tx(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    e: &RoleEvent,
    audit: &RoleAudit,
    fx: Option<&SessionFixture>,
) -> Result<AppendResult, StorageError> {
    let market = market_role_run(tx, e.run_id).await?;
    if market
        .as_ref()
        .is_some_and(|m| !crate::usage::market_roles(m.environment).contains(&e.role))
    {
        return Err(StorageError::Api(ApiError::new(
            ErrorCode::PolicyRejected,
            format!(
                "On a Market run only the News analyst (and on paper the Challenger and the \
                 Position monitor) makes a model call; the {} has no Market inputs. The server \
                 scores, sizes and gates a Market run.",
                e.role.display_name()
            ),
        )));
    }
    let run = match &market {
        Some(_) => None,
        None => Some(run_record(tx, e.run_id).await?),
    };
    let (account_id, environment, pinned): (AccountId, Environment, &[String]) =
        match (&market, &run) {
            (Some(m), _) => (m.account_id, m.environment, &m.evidence_refs),
            (None, Some(r)) => (r.account_id, r.environment, &r.snapshot.evidence_refs),
            (None, None) => return Err(StorageError::NotFound("run")),
        };
    let kinds: &[&str] = match e.node_id.as_str() {
        "watch" => &["run.watch"],
        "review" => &["run.review"],
        "authority" => &["run.start", "run.resume"],
        _ => &["run.start"],
    };
    // The epoch of the job that is leased now for this node, else of the newest such job.
    let current: Option<i64> = sqlx::query_scalar(
        "SELECT lease_epoch FROM desk.research_job
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND kind = ANY($2)
          ORDER BY (status = 'leased') DESC, job_id DESC LIMIT 1",
    )
    .bind(e.run_id.as_uuid())
    .bind(kinds)
    .fetch_optional(&mut **tx)
    .await?;
    if current.is_some_and(|epoch| e.lease_epoch < epoch) {
        return Err(StorageError::Fenced);
    }
    let cited = audit.evidence.iter().flatten().map(|c| &c.evidence_ref);
    if let Some(unknown) = e
        .evidence_refs
        .iter()
        .chain(cited)
        .find(|r| !pinned.contains(r))
    {
        return Err(StorageError::Api(ApiError::new(
            ErrorCode::Validation,
            format!("Evidence {unknown} is not pinned in the run snapshot."),
        )));
    }
    // A Market run's event is stamped by the server, never by the model's text: wall time
    // bounded by the run's start and now, at the bar the run clock has reached.
    let market_at = market
        .as_ref()
        .map(|m| e.occurred_at.min(Utc::now()).max(m.created_at));
    let causes = if audit.parent_event_ids.is_empty() {
        // Wall-clock bound for the trigger of a later job: the bar the role reports on.
        let at = match (&run, market_at) {
            (_, Some(at)) => at,
            (Some(r), None) if r.clock_kind == "simulated" => {
                bar_time(r.session_start, e.display.bar)
            }
            _ => e.occurred_at,
        };
        derived_causes(tx, e.run_id, e.role, at).await?
    } else {
        named_causes(tx, e.run_id, &audit.parent_event_ids).await?
    };
    let causation_id = match audit.causation_id {
        Some(id) => Some(named_causes(tx, e.run_id, &[id.to_string()]).await?[0].event_id),
        None => causes.last().map(|c| c.event_id),
    };
    let occurred_at = match (fx, &run, market_at) {
        (_, _, Some(at)) => at,
        (Some(fx), Some(r), None) if r.clock_kind == "simulated" => sim_time(fx, r, e, &causes),
        _ => e.occurred_at,
    };
    let mut display = e.display.clone();
    if let Some(m) = &market {
        display.bar = m.bar.clamp(0, 389).unsigned_abs();
    }
    let mut payload = json!({
        "role": e.role.key(), "node_id": e.node_id,
        "output": e.role_output["output"], "usage_attempt_ids": e.usage_attempt_ids,
    });
    if let Some(calls) = &audit.tool_calls {
        payload["tool_calls"] = json!(calls);
    }
    if let Some(tokens) = audit.reasoning_tokens {
        payload["reasoning_tokens"] = json!(tokens);
    }
    if let Some(evidence) = &audit.evidence {
        payload["evidence"] = json!(evidence);
    }
    let appended = trace::append(
        tx,
        tenant,
        NewEvent {
            run_id: e.run_id,
            account_id,
            environment,
            decision_id: None,
            event_type: e.role.event_type(),
            producer: format!("research.{}", e.role.key()),
            producer_key: e.logical_invocation.clone(),
            occurred_at,
            parent_event_ids: causes.iter().map(|c| c.event_id.to_string()).collect(),
            causation_id,
            strategy_version: e.strategy_version.clone(),
            evidence_refs: e.evidence_refs.clone(),
            summary: e.summary.clone(),
            payload,
            display: Some(display),
            tape: e.tape,
        },
    )
    .await?;
    if !appended.replayed {
        sqlx::query(
            "INSERT INTO desk.node_result (tenant_id, run_id, node_id, logical_invocation, attempt,
               input_hash, result_ref, lease_epoch, status)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,'accepted') ON CONFLICT DO NOTHING",
        )
        .bind(tenant.as_uuid())
        .bind(e.run_id.as_uuid())
        .bind(&e.node_id)
        .bind(&e.logical_invocation)
        .bind(e.attempt)
        .bind(&e.input_hash)
        .bind(json!({ "event_id": appended.event_id, "role_output": e.role_output }))
        .bind(e.lease_epoch)
        .execute(&mut **tx)
        .await?;
    }
    Ok(appended)
}

/// A registry entry with what the latest desk run observed about it.
#[derive(Debug, Clone)]
pub struct StrategyRow {
    pub strategy_version_id: String,
    pub name: String,
    pub version: i32,
    pub status: String,
    pub horizon: String,
    pub content_digest: String,
    pub manifest: Value,
    pub observed_score_bp: Option<String>,
    pub instrument: Option<String>,
    pub why: Option<String>,
}

pub async fn strategy_versions(
    tx: &mut Tx<'_>,
    only: Option<&str>,
) -> Result<Vec<StrategyRow>, StorageError> {
    let rows = sqlx::query(&format!(
        "WITH latest AS (
           SELECT r.tenant_id, r.run_id FROM desk.workflow_run r
            WHERE r.tenant_id = desk.current_tenant() AND r.evaluation_id IS NULL
            ORDER BY substring(r.display_id FROM 3)::bigint DESC LIMIT 1)
         SELECT s.*, o.score_bp, o.symbol, o.why
           FROM desk.strategy_version s
           LEFT JOIN LATERAL (
             SELECT c.score_bp, c.symbol, c.why FROM desk.candidate_score c
               JOIN latest l USING (tenant_id, run_id)
              WHERE c.strategy_version_id = s.strategy_version_id
              ORDER BY c.candidate_rank, c.pair_rank LIMIT 1) o ON true
          WHERE ($1::text IS NULL OR s.strategy_version_id = $1)
            AND {}
            -- Ennead_8 (rulings §13): the list shows the newest version per label; a version
            -- asked for by id is still returned.
            AND ($1::text IS NOT NULL OR s.version = (
                  SELECT max(n.version) FROM desk.strategy_version n
                   WHERE n.name = s.name AND {}))
          ORDER BY s.strategy_version_id",
        FIXTURE_VERSIONS.replace("manifest", "s.manifest"),
        FIXTURE_VERSIONS.replace("manifest", "n.manifest")
    ))
    .bind(only)
    .fetch_all(&mut **tx)
    .await?;
    rows.into_iter()
        .map(|r| {
            Ok(StrategyRow {
                strategy_version_id: r.try_get("strategy_version_id")?,
                name: r.try_get("name")?,
                version: r.try_get("version")?,
                status: r.try_get("status")?,
                horizon: r.try_get("horizon")?,
                content_digest: r.try_get("content_digest")?,
                manifest: r.try_get("manifest")?,
                observed_score_bp: r.try_get::<Option<Decimal>, _>("score_bp")?.map(fmt2),
                instrument: r.try_get("symbol")?,
                why: r.try_get("why")?,
            })
        })
        .collect()
}

#[derive(Debug, Clone)]
pub struct NewEvaluation {
    pub strategy_version_id: String,
    pub dataset: FixtureId,
    pub capital: Decimal,
    pub idempotency_key: String,
    pub request_hash: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct EvaluationHandle {
    evaluation_id: EvaluationId,
    /// One isolated account and mandate per entry of `RunVariant::ALL`, so that no variant can
    /// spend the capital of another.
    books: [(AccountId, MandateId); 3],
}

/// Creates, per variant, an isolated account and an auto-paper copy of the desk mandate.
async fn create_evaluation(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    new: &NewEvaluation,
    now: DateTime<Utc>,
) -> Result<EvaluationHandle, StorageError> {
    let scope = format!(
        "POST /v1/strategy-versions/{}/evaluations",
        new.strategy_version_id
    );
    let (key, hash) = (&new.idempotency_key, &new.request_hash);
    match idempotency::lookup(tx, &scope, key, hash).await? {
        Lookup::Hit { body, .. } => {
            return serde_json::from_value(body)
                .map_err(|e| invalid(format!("stored evaluation response: {e}")))
        }
        Lookup::Conflict => return Err(idempotency_conflict()),
        Lookup::Miss => {}
    }
    if strategy_versions(tx, Some(&new.strategy_version_id))
        .await?
        .is_empty()
    {
        return Err(StorageError::NotFound("strategy version"));
    }
    // The desk mandate: the first one on a standard paper account.
    let source: Uuid = sqlx::query_scalar(
        "SELECT m.mandate_id FROM desk.mandate m
           JOIN desk.account a USING (tenant_id, account_id, environment)
          WHERE m.tenant_id = desk.current_tenant() AND a.account_kind = 'standard'
            AND m.environment = 'paper' AND m.active_revision IS NOT NULL
          ORDER BY m.created_at, m.mandate_id LIMIT 1",
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("active paper mandate"))?;
    let limits = mandate_state(tx, MandateId::from_uuid(source), None, None).await?;
    let handle = EvaluationHandle {
        evaluation_id: EvaluationId::new_v4(),
        books: std::array::from_fn(|_| (AccountId::new_v4(), MandateId::new_v4())),
    };
    let dataset = new.dataset.dataset_label();
    let name = format!("Evaluation · {dataset}");
    let fields = json!({
        "name": name, "capital": fmt2(EVALUATION_CAPITAL),
        "planned_loss": fmt2(limits.planned_loss), "stress_limit": fmt2(limits.stress_limit),
        "daily_loss": fmt2(limits.daily_loss),
        "daily_model_budget": fmt2(limits.daily_model_budget),
        "strategy": strategy_label_for_id(&new.strategy_version_id), "authority": "auto_paper",
    });
    for (account, mandate) in handle.books {
        sqlx::query(
            "INSERT INTO desk.account (tenant_id, account_id, environment, display_name, account_kind,
               writer_epoch, available_usd, opening_cash_usd, entry_enabled)
             VALUES ($1,$2,'paper',$3,'evaluation',1,$4,$4,true)",
        )
        .bind(tenant.as_uuid())
        .bind(account.as_uuid())
        .bind(&name)
        .bind(new.capital)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "INSERT INTO desk.mandate (tenant_id, mandate_id, account_id, environment, current_revision, active_revision)
             VALUES ($1,$2,$3,'paper',1,1)",
        )
        .bind(tenant.as_uuid())
        .bind(mandate.as_uuid())
        .bind(account.as_uuid())
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "INSERT INTO desk.mandate_version (tenant_id, mandate_id, revision, status, name,
               capital_usd, planned_loss_usd, stress_limit_usd, daily_loss_usd, daily_model_budget_usd,
               authority, strategy_version_ids, policy, policy_digest, activated_at)
             VALUES ($1,$2,1,'active',$3,$4,$5,$6,$7,$8,'auto_paper',$9,$10,$11,now())",
        )
        .bind(tenant.as_uuid())
        .bind(mandate.as_uuid())
        .bind(&name)
        .bind(EVALUATION_CAPITAL)
        .bind(limits.planned_loss)
        .bind(limits.stress_limit)
        .bind(limits.daily_loss)
        .bind(limits.daily_model_budget)
        .bind(vec![new.strategy_version_id.clone()])
        .bind(serde_json::to_value(&limits.policy).map_err(|e| invalid(e.to_string()))?)
        .bind(crate::seed::policy_digest(&fields, &limits.policy))
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "INSERT INTO desk.mandate_allocation (tenant_id, mandate_id, available_usd, reserved_usd)
             VALUES ($1,$2,$3,0)",
        )
        .bind(tenant.as_uuid())
        .bind(mandate.as_uuid())
        .bind(EVALUATION_CAPITAL)
        .execute(&mut **tx)
        .await?;
    }
    sqlx::query(
        "INSERT INTO desk.evaluation (tenant_id, evaluation_id, strategy_version_id, dataset,
           capital_usd, account_id, status, created_at)
         VALUES ($1,$2,$3,$4,$5,$6,'running',$7)",
    )
    .bind(tenant.as_uuid())
    .bind(handle.evaluation_id.as_uuid())
    .bind(&new.strategy_version_id)
    .bind(dataset)
    .bind(new.capital)
    .bind(handle.books[0].0.as_uuid())
    .bind(now)
    .execute(&mut **tx)
    .await?;
    let body = serde_json::to_value(handle).map_err(|e| invalid(e.to_string()))?;
    idempotency::store(tx, tenant, &scope, key, hash, 202, &body).await?;
    Ok(handle)
}

/// Creates an evaluation and starts its three runs at instant pace. Repeating the request completes
/// whatever an earlier attempt left unstarted.
pub async fn start_evaluation(
    pool: &PgPool,
    tenant: TenantId,
    fixtures_dir: &Path,
    strategies_dir: &Path,
    new: NewEvaluation,
    clock: &dyn Clock,
) -> Result<EvaluationId, StorageError> {
    let now = clock.now();
    let new = Arc::new(new);
    let attempt = || {
        let new = new.clone();
        tx::with_retry(pool, tenant, move |t| {
            let new = new.clone();
            async move { create_evaluation(t, tenant, &new, now).await }.boxed()
        })
    };
    let handle = match attempt().await {
        Err(e) if is_unique_violation(&e) => attempt().await?,
        other => other?,
    };
    for (variant, (account, mandate)) in RunVariant::ALL.into_iter().zip(handle.books) {
        let input = StartRunInput {
            mandate_id: mandate,
            fixture: new.dataset,
            variant,
            pace_mode: PaceMode::Instant,
            trigger: "evaluation".into(),
            seed: 42,
            idempotency_key: format!("eval:{}:{variant}", handle.evaluation_id),
            request_hash: canonical_digest(&(handle.evaluation_id, variant)),
            evaluation: Some((handle.evaluation_id, account)),
        };
        let run = start_run(pool, tenant, fixtures_dir, strategies_dir, input, clock).await?;
        let mut t = tx::scoped(pool, tenant).await?;
        sqlx::query(
            "INSERT INTO desk.evaluation_variant (tenant_id, evaluation_id, variant, run_id)
             VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING",
        )
        .bind(tenant.as_uuid())
        .bind(handle.evaluation_id.as_uuid())
        .bind(variant.as_str())
        .bind(run.run_id.as_uuid())
        .execute(&mut *t)
        .await?;
        t.commit().await?;
    }
    Ok(handle.evaluation_id)
}

/// Evaluation ids of the tenant, newest first.
pub async fn evaluation_ids(tx: &mut Tx<'_>) -> Result<Vec<EvaluationId>, StorageError> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT evaluation_id FROM desk.evaluation WHERE tenant_id = desk.current_tenant()
          ORDER BY created_at DESC, evaluation_id",
    )
    .fetch_all(&mut **tx)
    .await?;
    Ok(ids.into_iter().map(EvaluationId::from_uuid).collect())
}

fn variant_label(variant: RunVariant) -> &'static str {
    match variant {
        RunVariant::Baseline => "Baseline",
        RunVariant::NewsAnalyst => "News analyst",
        RunVariant::FullTeam => "Full team",
    }
}

/// The OpenAPI `Evaluation`, with variant results from each finished run's latest receipt. The
/// first read that finds all three runs terminal completes the evaluation and logs it.
pub async fn evaluation_report(
    pool: &PgPool,
    tenant: TenantId,
    evaluation: EvaluationId,
    clock: &dyn Clock,
) -> Result<Value, StorageError> {
    let now = clock.now();
    tx::with_retry(pool, tenant, move |t| {
        async move { evaluation_in_tx(t, tenant, evaluation, now).await }.boxed()
    })
    .await
}

async fn evaluation_in_tx(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    evaluation: EvaluationId,
    now: DateTime<Utc>,
) -> Result<Value, StorageError> {
    let (dataset, capital, mut status, created_at): (String, Decimal, String, DateTime<Utc>) =
        sqlx::query_as(
            "SELECT dataset, capital_usd, status, created_at FROM desk.evaluation
              WHERE tenant_id = desk.current_tenant() AND evaluation_id = $1",
        )
        .bind(evaluation.as_uuid())
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(StorageError::NotFound("evaluation"))?;
    let runs: Vec<(String, Uuid, String)> = sqlx::query_as(
        "SELECT v.variant, v.run_id, r.status FROM desk.evaluation_variant v
           JOIN desk.workflow_run r USING (tenant_id, run_id)
          WHERE v.tenant_id = desk.current_tenant() AND v.evaluation_id = $1",
    )
    .bind(evaluation.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    let mut variants = Vec::new();
    let mut finished = 0;
    for variant in RunVariant::ALL {
        let mut item = json!({
            "variant": variant, "label": variant_label(variant), "net_result": null,
            "trade_count": null, "model_cost": null, "decision_delay_ms": null, "skips": null,
        });
        if let Some((_, run, run_status)) = runs.iter().find(|r| r.0 == variant.as_str()) {
            item["run_id"] = json!(run);
            if run_status.parse::<RunStatus>()?.is_terminal() {
                finished += 1;
                if let Some(receipt) = crate::receipts::latest(tx, RunId::from_uuid(*run)).await? {
                    item["net_result"] = receipt["net_contribution"].clone();
                    item["model_cost"] = receipt["llm_total"].clone();
                    item["trade_count"] = json!(i32::from(receipt["receipt_kind"] == "trade"));
                }
            }
        }
        variants.push(item);
    }
    if status == "running" && finished == RunVariant::ALL.len() {
        sqlx::query(
            "UPDATE desk.evaluation SET status = 'complete'
              WHERE tenant_id = $1 AND evaluation_id = $2",
        )
        .bind(tenant.as_uuid())
        .bind(evaluation.as_uuid())
        .execute(&mut **tx)
        .await?;
        crate::activity::log(
            tx,
            tenant,
            "Research",
            &format!("Completed fixture comparison · {dataset}"),
            now,
            Some(Environment::Paper),
        )
        .await?;
        status = "complete".into();
    }
    Ok(json!({
        "evaluation_id": evaluation,
        "dataset": dataset,
        "capital": fmt2(capital),
        "status": status,
        "created_at": timestamp(created_at),
        "variants": variants,
    }))
}
