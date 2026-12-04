//! Owner: task G. Model spend reservations, attempts and reconciliation.
use crate::tx::{self, Tx};
use crate::{settlement, StorageError};
use chrono::{DateTime, Utc};
use domain::enums::{Environment, RoleKey};
use domain::error::{ApiError, ErrorCode};
use domain::ids::{AttemptId, MandateId, ReservationId, RunId, TenantId};
use domain::money::parse_decimal;
use domain::policy::MandatePolicy;
use rust_decimal::Decimal;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

/// internal.v1 `reserveUsage` request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReserveRequest {
    pub run_id: RunId,
    pub role: RoleKey,
    pub logical_invocation: String,
    pub max_cost: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReservationDto {
    pub reservation_id: ReservationId,
    pub state: String,
}

/// internal.v1 `UsageAttemptStart`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttemptStart {
    pub reservation_id: ReservationId,
    pub run_id: RunId,
    pub role: RoleKey,
    pub logical_invocation: String,
    pub attempt_no: i32,
    pub provider_type: String,
    pub route: String,
    pub requested_model: String,
    pub profile_id: String,
    pub profile_revision: i32,
    pub prompt_digest: String,
    pub context_digest: String,
    pub included_source_ids: Vec<String>,
    pub excluded_source_ids: Vec<String>,
    pub requested_at: DateTime<Utc>,
    pub is_fixture: bool,
}

domain::string_enum!(Finality { Final => "final", Pending => "pending", FailedUnbilled => "failed_unbilled" });

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NormalizedUsageDto {
    pub uncached_input: i64,
    pub cached_input: i64,
    pub cache_write: i64,
    pub output: i64,
    pub reasoning: i64,
    /// "subset" | "separate" | "none"
    pub reasoning_billing: Option<::ledger::ReasoningBilling>,
}

/// internal.v1 `UsageSettle`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttemptSettle {
    pub finality: Finality,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_model: Option<String>,
    pub raw_usage: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normalized: Option<NormalizedUsageDto>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_decimal_string"
    )]
    pub tool_charges: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_decimal_string"
    )]
    pub estimated_cost: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_decimal_string"
    )]
    pub reported_cost: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_table_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing_sku: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_latency_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettleDto {
    pub attempt_id: AttemptId,
    pub finality: Finality,
    pub cost: Option<String>,
}

/// Money crosses the wire as a decimal string; a JSON number is refused.
fn decimal_string<'de, D: Deserializer<'de>>(d: D) -> Result<Decimal, D::Error> {
    parse_decimal(&String::deserialize(d)?).map_err(serde::de::Error::custom)
}

fn optional_decimal_string<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Decimal>, D::Error> {
    Option::<String>::deserialize(d)?
        .map(|text| parse_decimal(&text).map_err(serde::de::Error::custom))
        .transpose()
}

/// `usage_attempt.cost_basis` of an attempt whose billing stayed unknown and which the reconciler
/// settled as final at its reserved `max_cost`: an upper-bound estimate, never zero.
pub const UPPER_BOUND: &str = "upper_bound";
/// The basis after a later real figure replaced that upper bound (once).
pub const UPPER_BOUND_CORRECTED: &str = "upper_bound_corrected";
/// How long a capped attempt stays listed for the reconciler, so a late provider record can
/// still correct it.
const CORRECTION_WINDOW_HOURS: i32 = 24;

/// How long after its `requested_at` (by the database clock) an attempt may stay `in_flight`
/// before the reconciler treats it like a pending one: a crash between start and settle, or a
/// settle that failed, must not hold the reservation and keep the receipt provisional for ever.
pub const IN_FLIGHT_GRACE_MINUTES: i32 = 15;

fn api(code: ErrorCode, message: impl Into<String>) -> StorageError {
    StorageError::Api(ApiError::new(code, message))
}

fn invalid(message: impl Into<String>) -> StorageError {
    api(ErrorCode::Validation, message)
}

/// The tenant-wide model spend per UTC day on Market runs, paper and live (user, 2026-12-03,
/// plan D7 b): a cap only; raising it needs the user.
pub const MARKET_DAY_MODEL_CAP_USD: Decimal = Decimal::from_parts(500, 0, 0, false, 2);

/// The roles that may call a model on a Market run. Live keeps the News analyst only; on paper
/// the crew adds typed observations (user, 2026-12-03, D7 b). Rust still scores, sizes and decides.
pub fn market_roles(environment: Environment) -> &'static [RoleKey] {
    match environment {
        Environment::Live => &[RoleKey::NewsAnalyst],
        // Technical and Quant must cite feature / scenario ids, which only fixture runs serve today;
        // they join once the desk serves Market ones (lead ruling 2026-12-03, M1 blocker).
        // P1b: the position monitor picks a registered exit policy id; Rust computes every level.
        Environment::Paper => &[
            RoleKey::NewsAnalyst,
            RoleKey::Challenger,
            RoleKey::PositionMonitor,
        ],
    }
}

/// The budgets a run spends from, with the limits of its mandate revision.
struct Budgets {
    /// (scope, key, limit) in lock order: run, then mandate day, then (Market runs) tenant day.
    rows: Vec<(&'static str, String, Decimal)>,
}

async fn budgets(tx: &mut Tx<'_>, tenant: TenantId, run: RunId) -> Result<Budgets, StorageError> {
    let (mandate, daily, policy, created_at, market): (Uuid, Decimal, Value, DateTime<Utc>, bool) =
        sqlx::query_as(
            "SELECT r.mandate_id, m.daily_model_budget_usd, m.policy, r.created_at,
                    r.run_source = 'market'
               FROM desk.workflow_run r
               JOIN desk.mandate_version m
                 ON m.tenant_id = r.tenant_id AND m.mandate_id = r.mandate_id
                AND m.revision = r.mandate_revision
              WHERE r.tenant_id = $1 AND r.run_id = $2",
        )
        .bind(tenant.as_uuid())
        .bind(run.as_uuid())
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(StorageError::NotFound("run"))?;
    let policy: MandatePolicy = serde_json::from_value(policy)
        .map_err(|e| StorageError::Conflict(format!("unreadable mandate policy: {e}")))?;
    let date = created_at.date_naive();
    let mut rows = vec![
        ("run", run.to_string(), policy.per_run_model_cap),
        (
            "day",
            format!("{date}|{}", MandateId::from_uuid(mandate)),
            daily,
        ),
    ];
    if market {
        // scope 'day' (the table allows only run/day); the key never matches `<date>|<uuid>`
        rows.push(("day", format!("{date}|market"), MARKET_DAY_MODEL_CAP_USD));
    }
    Ok(Budgets { rows })
}

/// Creates or refreshes every row (which locks them, in order) and returns what each has
/// committed: settled plus reserved. A tightened limit never drops below what is committed.
async fn lock_budgets(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    b: &Budgets,
) -> Result<Vec<Decimal>, StorageError> {
    let mut committed = Vec::with_capacity(b.rows.len());
    for (scope, key, limit) in &b.rows {
        committed.push(
            sqlx::query_scalar(
                "INSERT INTO desk.usage_budget AS b (tenant_id, scope, scope_key, limit_usd)
                 VALUES ($1,$2,$3,$4)
                 ON CONFLICT (tenant_id, scope, scope_key) DO UPDATE
                   SET limit_usd = GREATEST(EXCLUDED.limit_usd, b.settled_usd + b.reserved_usd)
                 RETURNING settled_usd + reserved_usd",
            )
            .bind(tenant.as_uuid())
            .bind(scope)
            .bind(key)
            .bind(limit)
            .fetch_one(&mut **tx)
            .await?,
        );
    }
    Ok(committed)
}

/// settled + reserved + `max_cost` must fit every budget of the run.
fn admit(b: &Budgets, committed: &[Decimal], max_cost: Decimal) -> Result<(), StorageError> {
    for ((scope, key, limit), total) in b.rows.iter().zip(committed) {
        if total + max_cost > *limit {
            let scope = if key.ends_with("|market") {
                "Market day"
            } else {
                *scope
            };
            return Err(api(
                ErrorCode::BudgetExhausted,
                format!("The {scope} model budget is exhausted."),
            ));
        }
    }
    Ok(())
}

/// Releases `amount` of reservations from every budget of `run`, in lock order (for callers
/// outside this module that release held reservations, e.g. at run terminal).
pub async fn release_reserved(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: RunId,
    amount: Decimal,
) -> Result<(), StorageError> {
    let b = budgets(tx, tenant, run).await?;
    lock_budgets(tx, tenant, &b).await?;
    adjust_budgets(tx, tenant, &b, Decimal::ZERO, -amount).await
}

/// Moves money between reserved and settled. A pure reservation only adds to `reserved_usd`, so
/// the database check refuses one that does not fit. Actual charges are always recorded: an overrun
/// lifts the stored limit (the same check), says so in the log, and blocks later admissions against
/// the mandate limit.
async fn adjust_budgets(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    b: &Budgets,
    settle: Decimal,
    reserve: Decimal,
) -> Result<(), StorageError> {
    let admission = settle.is_zero() && reserve > Decimal::ZERO;
    for (scope, key, _) in &b.rows {
        let (before, after): (Decimal, Decimal) = sqlx::query_as(
            "UPDATE desk.usage_budget u
                SET settled_usd = u.settled_usd + $4,
                    reserved_usd = GREATEST(u.reserved_usd + $5, 0),
                    limit_usd = CASE WHEN $6 THEN u.limit_usd ELSE GREATEST(u.limit_usd,
                        u.settled_usd + $4 + GREATEST(u.reserved_usd + $5, 0)) END
               FROM desk.usage_budget o
              WHERE u.tenant_id = $1 AND u.scope = $2 AND u.scope_key = $3
                AND o.tenant_id = u.tenant_id AND o.scope = u.scope AND o.scope_key = u.scope_key
              RETURNING o.limit_usd, u.limit_usd",
        )
        .bind(tenant.as_uuid())
        .bind(scope)
        .bind(key)
        .bind(settle)
        .bind(reserve)
        .bind(admission)
        .fetch_one(&mut **tx)
        .await?;
        if after > before {
            tracing::warn!(
                %scope, scope_key = %key, limit_before = %before, limit_after = %after,
                "model charges overran a budget; the stored limit was lifted"
            );
        }
    }
    Ok(())
}

/// The daily cap of a role as the run pins it.
#[derive(Clone, Copy)]
struct RoleCap {
    max_day: Decimal,
    /// Every provider of the pinned profile is a fixture: its calls cost no money.
    offline: bool,
}

/// A run pinned to a revoked profile revision, or to one whose provider is disabled, spends nothing
/// more on that role. Returns the role's daily cap from the pinned revision, if the run pins one.
async fn pinned_profile(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: Uuid,
    role: &str,
) -> Result<Option<RoleCap>, StorageError> {
    type Pinned = (Option<bool>, Option<bool>, Option<Decimal>, Option<bool>);
    let (revoked, disabled, max_day, offline): Pinned = sqlx::query_as(
        "SELECT bool_or(v.status = 'revoked'), bool_or(p.disabled_at IS NOT NULL),
                    min(v.max_day_usd),
                    bool_and(p.credential_method = 'fixture' AND NOT EXISTS (
                      SELECT 1 FROM desk.model_provider f
                       WHERE f.tenant_id = v.tenant_id AND f.provider_id = v.fallback_provider_id
                         AND f.credential_method <> 'fixture'))
               FROM desk.workflow_run r
              CROSS JOIN LATERAL jsonb_array_elements(r.profile_pins) pin
               JOIN desk.model_profile_version v
                 ON v.tenant_id = r.tenant_id AND v.profile_id = pin->>'profile_id'
                AND v.revision = (pin->>'revision')::int
               JOIN desk.model_provider p
                 ON p.tenant_id = v.tenant_id AND p.provider_id = v.provider_id
              WHERE r.tenant_id = $1 AND r.run_id = $2 AND pin->>'role' = $3",
    )
    .bind(tenant.as_uuid())
    .bind(run)
    .bind(role)
    .fetch_one(&mut **tx)
    .await?;
    if revoked == Some(true) {
        return Err(api(
            ErrorCode::ProfileRevoked,
            "The model profile is revoked.",
        ));
    }
    if disabled == Some(true) {
        return Err(api(
            ErrorCode::ProfileRevoked,
            "The model provider is disabled.",
        ));
    }
    Ok(max_day.map(|max_day| RoleCap {
        max_day,
        offline: offline == Some(true),
    }))
}

/// What a role has settled plus what it holds reserved on the run's day. A simulated run uses its
/// run clock date and counts simulated runs; any other run uses today in the workspace timezone.
/// A fixture session keeps its date for ever and costs nothing, so a simulated run on `offline`
/// providers counts only what its own mandate spent today: each replay mandate is independent.
/// Holds count once per outstanding attempt, and at least once.
async fn role_committed_today(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: Uuid,
    role: &str,
    offline: bool,
) -> Result<Decimal, StorageError> {
    let total = sqlx::query_scalar(
        "WITH zone AS (
           SELECT COALESCE((SELECT timezone FROM desk.workspace_preferences
                             WHERE tenant_id = $1), 'UTC') AS tz
         ), runs AS (
           SELECT w.run_id, w.mandate_id, COALESCE(c.clock_kind = 'simulated', false) AS sim,
                  (c.session_start AT TIME ZONE 'UTC')::date AS sim_day
             FROM desk.workflow_run w
             LEFT JOIN desk.run_clock c ON c.tenant_id = w.tenant_id AND c.run_id = w.run_id
            WHERE w.tenant_id = $1
         ), today AS (
           SELECT t.sim, t.mandate_id, $4 AND t.sim AS replay,
                  CASE WHEN t.sim THEN t.sim_day
                              ELSE (clock_timestamp() AT TIME ZONE zone.tz)::date END AS day,
                  zone.tz
             FROM runs t, zone WHERE t.run_id = $2
         ), spent AS (
           SELECT COALESCE(a.reported_cost_usd,
                           a.estimated_cost_usd + a.tool_charges_usd) AS amount
             FROM desk.usage_attempt a
             JOIN runs w ON w.run_id = a.run_id
             JOIN today d ON d.sim = w.sim
            WHERE a.tenant_id = $1 AND a.role = $3 AND a.finality = 'final'
              AND d.day = CASE WHEN w.sim THEN w.sim_day
                               ELSE (a.requested_at AT TIME ZONE d.tz)::date END
              AND (NOT d.replay OR (w.mandate_id = d.mandate_id
                   AND (a.requested_at AT TIME ZONE d.tz)::date
                       = (clock_timestamp() AT TIME ZONE d.tz)::date))
           UNION ALL
           SELECT r.max_cost_usd * GREATEST(1, (
                    SELECT count(*) FROM desk.usage_attempt o
                     WHERE o.tenant_id = r.tenant_id AND o.reservation_id = r.reservation_id
                       AND o.finality IN ('in_flight','pending')))
             FROM desk.usage_reservation r
             JOIN runs w ON w.run_id = r.run_id
             JOIN today d ON d.sim = w.sim
            WHERE r.tenant_id = $1 AND r.role = $3
              AND r.state IN ('held','pending_reconciliation')
              AND d.day = CASE WHEN w.sim THEN w.sim_day
                               ELSE (r.created_at AT TIME ZONE d.tz)::date END
              AND (NOT d.replay OR (w.mandate_id = d.mandate_id
                   AND (r.created_at AT TIME ZONE d.tz)::date
                       = (clock_timestamp() AT TIME ZONE d.tz)::date))
         )
         SELECT COALESCE(SUM(amount), 0) FROM spent",
    )
    .bind(tenant.as_uuid())
    .bind(run)
    .bind(role)
    .bind(offline)
    .fetch_one(&mut **tx)
    .await?;
    Ok(total)
}

/// Admits `max_cost` against the run, day and role budgets and reserves it.
#[allow(clippy::too_many_arguments)]
async fn hold(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    b: &Budgets,
    committed: &[Decimal],
    run: Uuid,
    role: &str,
    role_cap: Option<RoleCap>,
    max_cost: Decimal,
) -> Result<(), StorageError> {
    admit(b, committed, max_cost)?;
    if let Some(cap) = role_cap {
        let committed = role_committed_today(tx, tenant, run, role, cap.offline).await?;
        if committed + max_cost > cap.max_day {
            return Err(api(
                ErrorCode::BudgetExhausted,
                "The daily model budget of this role is exhausted.",
            ));
        }
    }
    adjust_budgets(tx, tenant, b, Decimal::ZERO, max_cost).await
}

async fn reserve_in(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    req: ReserveRequest,
) -> Result<ReservationDto, StorageError> {
    let b = budgets(tx, tenant, req.run_id).await?;
    let committed = lock_budgets(tx, tenant, &b).await?;
    let (run, role) = (req.run_id.as_uuid(), req.role.as_str());
    let role_cap = pinned_profile(tx, tenant, run, role).await?;
    let existing: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT reservation_id, state FROM desk.usage_reservation
          WHERE tenant_id = $1 AND run_id = $2 AND logical_invocation = $3",
    )
    .bind(tenant.as_uuid())
    .bind(req.run_id.as_uuid())
    .bind(&req.logical_invocation)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((id, state)) = existing {
        return Ok(ReservationDto {
            reservation_id: ReservationId::from_uuid(id),
            state,
        });
    }
    hold(
        tx,
        tenant,
        &b,
        &committed,
        run,
        role,
        role_cap,
        req.max_cost,
    )
    .await?;
    let id = ReservationId::new_v4();
    sqlx::query(
        "INSERT INTO desk.usage_reservation (tenant_id, reservation_id, run_id, role,
           logical_invocation, max_cost_usd, state)
         VALUES ($1,$2,$3,$4,$5,$6,'held')",
    )
    .bind(tenant.as_uuid())
    .bind(id.as_uuid())
    .bind(req.run_id.as_uuid())
    .bind(req.role.as_str())
    .bind(&req.logical_invocation)
    .bind(req.max_cost)
    .execute(&mut **tx)
    .await?;
    Ok(ReservationDto {
        reservation_id: id,
        state: "held".into(),
    })
}

/// Locks the run budget, then the day budget. The same logical invocation returns its existing
/// reservation; over budget is `BUDGET_EXHAUSTED`.
pub async fn reserve(
    pool: &PgPool,
    tenant: TenantId,
    req: ReserveRequest,
) -> Result<ReservationDto, StorageError> {
    if req.max_cost < Decimal::ZERO || req.logical_invocation.is_empty() {
        return Err(invalid(
            "max_cost must not be negative and logical_invocation is required.",
        ));
    }
    tx::with_retry(pool, tenant, |t| {
        let req = req.clone();
        Box::pin(reserve_in(t, tenant, req))
    })
    .await
}

async fn start_in(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    req: AttemptStart,
) -> Result<AttemptId, StorageError> {
    let b = budgets(tx, tenant, req.run_id).await?;
    let committed = lock_budgets(tx, tenant, &b).await?;
    let (run, role, invocation, max_cost, state): (Uuid, String, String, Decimal, String) =
        sqlx::query_as(
            "SELECT run_id, role, logical_invocation, max_cost_usd, state
               FROM desk.usage_reservation
              WHERE tenant_id = $1 AND reservation_id = $2 FOR UPDATE",
        )
        .bind(tenant.as_uuid())
        .bind(req.reservation_id.as_uuid())
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(StorageError::NotFound("usage reservation"))?;
    if run != req.run_id.as_uuid()
        || role != req.role.as_str()
        || invocation != req.logical_invocation
    {
        return Err(StorageError::Conflict(
            "attempt does not match its reservation".into(),
        ));
    }
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT attempt_id FROM desk.usage_attempt
          WHERE tenant_id = $1 AND run_id = $2 AND logical_invocation = $3 AND attempt_no = $4",
    )
    .bind(tenant.as_uuid())
    .bind(run)
    .bind(&invocation)
    .bind(req.attempt_no)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(id) = existing {
        return Ok(AttemptId::from_uuid(id));
    }
    let role_cap = pinned_profile(tx, tenant, run, &role).await?;
    // The first hold covers one billable attempt. A repair or retry after the reservation was
    // settled, or beside an attempt that may still bill, must be admitted again.
    // (A final attempt with nothing outstanding means the reservation is already settled.)
    let outstanding = outstanding_attempts(tx, tenant, req.reservation_id.as_uuid()).await?;
    let closed = state == "settled" || state == "released";
    if closed || outstanding > 0 {
        hold(tx, tenant, &b, &committed, run, &role, role_cap, max_cost).await?;
        if closed {
            set_reservation_state(tx, tenant, req.reservation_id.as_uuid(), "held").await?;
        }
    }
    let id = AttemptId::new_v4();
    sqlx::query(
        "INSERT INTO desk.usage_attempt (tenant_id, attempt_id, run_id, reservation_id, role,
           logical_invocation, attempt_no, provider_type, route, requested_model, profile_id,
           profile_revision, prompt_digest, context_digest, included_source_ids,
           excluded_source_ids, requested_at, finality, is_fixture)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,'in_flight',$18)",
    )
    .bind(tenant.as_uuid())
    .bind(id.as_uuid())
    .bind(run)
    .bind(req.reservation_id.as_uuid())
    .bind(role)
    .bind(invocation)
    .bind(req.attempt_no)
    .bind(&req.provider_type)
    .bind(&req.route)
    .bind(&req.requested_model)
    .bind(&req.profile_id)
    .bind(req.profile_revision)
    .bind(&req.prompt_digest)
    .bind(&req.context_digest)
    .bind(&req.included_source_ids)
    .bind(&req.excluded_source_ids)
    .bind(req.requested_at)
    .bind(req.is_fixture)
    .execute(&mut **tx)
    .await?;
    Ok(id)
}

/// Persisted (finality `in_flight`) before the provider request is sent.
pub async fn start_attempt(
    pool: &PgPool,
    tenant: TenantId,
    req: AttemptStart,
) -> Result<AttemptId, StorageError> {
    if req.attempt_no < 1 {
        return Err(invalid("attempt_no starts at 1."));
    }
    tx::with_retry(pool, tenant, |t| {
        let req = req.clone();
        Box::pin(start_in(t, tenant, req))
    })
    .await
}

/// Attempts of a reservation that may still bill.
async fn outstanding_attempts(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    reservation: Uuid,
) -> Result<i64, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT count(*) FROM desk.usage_attempt
          WHERE tenant_id = $1 AND reservation_id = $2 AND finality IN ('in_flight','pending')",
    )
    .bind(tenant.as_uuid())
    .bind(reservation)
    .fetch_one(&mut **tx)
    .await?)
}

async fn set_reservation_state(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    reservation: Uuid,
    state: &str,
) -> Result<(), StorageError> {
    sqlx::query(
        "UPDATE desk.usage_reservation SET state = $3
          WHERE tenant_id = $1 AND reservation_id = $2",
    )
    .bind(tenant.as_uuid())
    .bind(reservation)
    .bind(state)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// The charge of a final attempt: the provider's report, else the estimate plus tool charges.
pub(crate) fn charge(
    reported: Option<Decimal>,
    estimated: Option<Decimal>,
    tools: Decimal,
) -> Option<Decimal> {
    reported.or_else(|| estimated.map(|e| e + tools))
}

/// At least two decimals, without losing sub-cent precision.
fn wire_cost(cost: Decimal) -> String {
    let mut c = cost.normalize();
    if c.scale() < 2 {
        c.rescale(2);
    }
    c.to_string()
}

async fn settle_in(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    attempt: AttemptId,
    s: AttemptSettle,
) -> Result<SettleDto, StorageError> {
    let (run, reservation): (Uuid, Uuid) = sqlx::query_as(
        "SELECT run_id, reservation_id FROM desk.usage_attempt
          WHERE tenant_id = $1 AND attempt_id = $2",
    )
    .bind(tenant.as_uuid())
    .bind(attempt.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("usage attempt"))?;
    let run = RunId::from_uuid(run);
    let b = budgets(tx, tenant, run).await?;
    lock_budgets(tx, tenant, &b).await?;
    let (max_cost, state): (Decimal, String) = sqlx::query_as(
        "SELECT max_cost_usd, state FROM desk.usage_reservation
          WHERE tenant_id = $1 AND reservation_id = $2 FOR UPDATE",
    )
    .bind(tenant.as_uuid())
    .bind(reservation)
    .fetch_one(&mut **tx)
    .await?;
    let (current, reported, estimated, tools): (String, Option<Decimal>, Option<Decimal>, Decimal) =
        sqlx::query_as(
            "SELECT finality, reported_cost_usd, estimated_cost_usd, tool_charges_usd
               FROM desk.usage_attempt WHERE tenant_id = $1 AND attempt_id = $2 FOR UPDATE",
        )
        .bind(tenant.as_uuid())
        .bind(attempt.as_uuid())
        .fetch_one(&mut **tx)
        .await?;

    let new_tools = s.tool_charges.unwrap_or_default();
    let cost = charge(s.reported_cost, s.estimated_cost, new_tools);
    // A "final" result without any cost is unknown billing: it stays pending, never zero.
    let finality = match (s.finality, cost) {
        (Finality::Final, None) => Finality::Pending,
        (finality, _) => finality,
    };
    let cost = cost.filter(|_| finality == Finality::Final);

    if current == Finality::Final.as_str() || current == Finality::FailedUnbilled.as_str() {
        let recorded =
            charge(reported, estimated, tools).filter(|_| current == Finality::Final.as_str());
        if current != finality.as_str() || recorded != cost {
            return Err(StorageError::Conflict(
                "usage attempt is already settled differently".into(),
            ));
        }
        return Ok(SettleDto {
            attempt_id: attempt,
            finality,
            cost: recorded.map(wire_cost),
        });
    }

    let outstanding = outstanding_attempts(tx, tenant, reservation).await?;
    let n = s.normalized.as_ref();
    sqlx::query(
        "UPDATE desk.usage_attempt SET finality = $3,
           completed_at = CASE WHEN $3 = 'pending' THEN NULL ELSE clock_timestamp() END,
           provider_request_id = COALESCE($4, provider_request_id),
           resolved_model = COALESCE($5, resolved_model),
           raw_usage = COALESCE($6, raw_usage),
           uncached_input_tokens = $7, cached_input_tokens = $8, cache_write_tokens = $9,
           output_tokens = $10, reasoning_tokens = $11, reasoning_billing = $12,
           tool_charges_usd = $13, estimated_cost_usd = $14, reported_cost_usd = $15,
           price_table_version = $16, pricing_sku = $17,
           observed_latency_ms = COALESCE($18, observed_latency_ms),
           invoice_state = CASE WHEN $15 IS NULL THEN 'estimated' ELSE 'reported' END
          WHERE tenant_id = $1 AND attempt_id = $2",
    )
    .bind(tenant.as_uuid())
    .bind(attempt.as_uuid())
    .bind(finality.as_str())
    .bind(&s.provider_request_id)
    .bind(&s.resolved_model)
    .bind(&s.raw_usage)
    .bind(n.map(|n| n.uncached_input))
    .bind(n.map(|n| n.cached_input))
    .bind(n.map(|n| n.cache_write))
    .bind(n.map(|n| n.output))
    .bind(n.map(|n| n.reasoning))
    .bind(n.and_then(|n| n.reasoning_billing).map(billing_str))
    .bind(new_tools)
    .bind(s.estimated_cost)
    .bind(s.reported_cost)
    .bind(&s.price_table_version)
    .bind(&s.pricing_sku)
    .bind(s.observed_latency_ms)
    .execute(&mut **tx)
    .await?;

    let held = Held {
        reservation,
        max_cost,
        state,
        outstanding,
    };
    close_out(tx, tenant, run, &b, held, cost).await?;
    Ok(SettleDto {
        attempt_id: attempt,
        finality,
        cost: cost.map(wire_cost),
    })
}

/// A reservation as it stood before one of its attempts was updated.
struct Held {
    reservation: Uuid,
    max_cost: Decimal,
    state: String,
    outstanding: i64,
}

/// After an attempt changed: releases one `max_cost` for every attempt that stopped being
/// outstanding, books `cost`, moves the reservation on and revises the receipt of a finished run.
async fn close_out(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: RunId,
    b: &Budgets,
    held: Held,
    cost: Option<Decimal>,
) -> Result<(), StorageError> {
    let (pending, in_flight, billed): (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE finality = 'pending'),
                count(*) FILTER (WHERE finality = 'in_flight'),
                count(*) FILTER (WHERE finality = 'final')
           FROM desk.usage_attempt WHERE tenant_id = $1 AND reservation_id = $2",
    )
    .bind(tenant.as_uuid())
    .bind(held.reservation)
    .fetch_one(&mut **tx)
    .await?;
    let next = match (pending, in_flight) {
        (0, 0) if billed > 0 => "settled",
        (0, 0) => "released",
        (0, _) => "held",
        _ => "pending_reconciliation",
    };
    let open = held.state == "held" || held.state == "pending_reconciliation";
    let resolved = (held.outstanding - pending - in_flight).max(0);
    let release = if open {
        -held.max_cost * Decimal::from(resolved)
    } else {
        Decimal::ZERO
    };
    adjust_budgets(tx, tenant, b, cost.unwrap_or_default(), release).await?;
    set_reservation_state(tx, tenant, held.reservation, next).await?;
    // T4: a late settlement publishes the next receipt revision of a finished run. A running one
    // is left unlocked so that role calls do not contend with its trace appends.
    let finished: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.workflow_run r
            LEFT JOIN desk.position_episode e USING (tenant_id, run_id)
           WHERE r.tenant_id = $1 AND r.run_id = $2
             AND (r.status IN ('Closed','Declined','Abstained') OR e.state = 'closed'))",
    )
    .bind(tenant.as_uuid())
    .bind(run.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    if finished {
        settlement::settle_receipt(tx, tenant, run).await?;
    }
    Ok(())
}

fn billing_str(billing: ::ledger::ReasoningBilling) -> &'static str {
    match billing {
        ::ledger::ReasoningBilling::Subset => "subset",
        ::ledger::ReasoningBilling::Separate => "separate",
        ::ledger::ReasoningBilling::None => "none",
    }
}

/// Records raw and normalised usage and settles the reservation; `pending` keeps it.
pub async fn settle_attempt(
    pool: &PgPool,
    tenant: TenantId,
    attempt: AttemptId,
    s: AttemptSettle,
) -> Result<SettleDto, StorageError> {
    let negative = [s.tool_charges, s.estimated_cost, s.reported_cost]
        .iter()
        .flatten()
        .any(|c| *c < Decimal::ZERO);
    let negative_tokens = s.normalized.as_ref().is_some_and(|n| {
        [
            n.uncached_input,
            n.cached_input,
            n.cache_write,
            n.output,
            n.reasoning,
        ]
        .iter()
        .any(|t| *t < 0)
    });
    if negative || negative_tokens || s.observed_latency_ms.is_some_and(|ms| ms < 0) {
        return Err(invalid(
            "Costs, token counts and the latency must not be negative.",
        ));
    }
    tx::with_retry(pool, tenant, |t| {
        let s = s.clone();
        Box::pin(settle_in(t, tenant, attempt, s))
    })
    .await
}

/// internal.v1 `PendingUsageAttempt`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingAttempt {
    pub attempt_id: AttemptId,
    pub run_id: RunId,
    pub provider_type: String,
    pub provider_request_id: Option<String>,
    pub reserved_usd: String,
    /// When the provider request was sent: the reconciler's grace period counts from here.
    pub requested_at: DateTime<Utc>,
    /// `upper_bound` for an attempt already settled at its reserved worst case: it is listed only
    /// so that a late provider record can correct it, and is never capped again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_basis: Option<String>,
}

/// Attempts whose billing is still unknown, oldest first: the pending ones and those left
/// `in_flight` for longer than [`IN_FLIGHT_GRACE_MINUTES`]. They are followed by the attempts
/// settled at their upper bound in the last day that carry a provider request id (a late
/// provider record may still correct those).
pub async fn list_pending(
    pool: &PgPool,
    tenant: TenantId,
) -> Result<Vec<PendingAttempt>, StorageError> {
    type Row = (
        Uuid,
        Uuid,
        String,
        Option<String>,
        Decimal,
        DateTime<Utc>,
        Option<String>,
    );
    let mut t = tx::scoped_read(pool, tenant).await?;
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT a.attempt_id, a.run_id, a.provider_type, a.provider_request_id, r.max_cost_usd,
                a.requested_at, a.cost_basis
           FROM desk.usage_attempt a
           JOIN desk.usage_reservation r USING (tenant_id, reservation_id)
          WHERE a.tenant_id = $1
            AND (a.finality = 'pending'
                 OR (a.finality = 'in_flight'
                     AND a.requested_at < clock_timestamp() - make_interval(mins => $4))
                 OR (a.finality = 'final' AND a.cost_basis = $2
                     AND a.provider_request_id IS NOT NULL
                     AND a.completed_at > clock_timestamp() - make_interval(hours => $3)))
          ORDER BY a.finality = 'final', a.requested_at, a.attempt_id",
    )
    .bind(tenant.as_uuid())
    .bind(UPPER_BOUND)
    .bind(CORRECTION_WINDOW_HOURS)
    .bind(IN_FLIGHT_GRACE_MINUTES)
    .fetch_all(&mut *t)
    .await?;
    t.commit().await?;
    Ok(rows
        .into_iter()
        .map(
            |(attempt, run, provider_type, provider_request_id, reserved, requested_at, basis)| {
                PendingAttempt {
                    attempt_id: AttemptId::from_uuid(attempt),
                    run_id: RunId::from_uuid(run),
                    provider_type,
                    provider_request_id,
                    reserved_usd: wire_cost(reserved),
                    requested_at,
                    cost_basis: basis,
                }
            },
        )
        .collect())
}

domain::string_enum!(ReconcileFinality { Final => "final", Failed => "failed" });

/// internal.v1 `UsageReconcile`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reconcile {
    pub finality: ReconcileFinality,
    #[serde(deserialize_with = "decimal_string")]
    pub cost_usd: Decimal,
    /// Required, and may be null.
    #[serde(deserialize_with = "Option::deserialize")]
    pub provider_request_id: Option<String>,
}

/// An attempt and its reservation, both locked, with the run's budgets locked before them.
struct Locked {
    run: RunId,
    budgets: Budgets,
    held: Held,
    finality: String,
    basis: Option<String>,
    /// What the attempt is charged as it stands (a final attempt only).
    charged: Option<Decimal>,
    /// Still `in_flight` after [`IN_FLIGHT_GRACE_MINUTES`]: its billing is unknown, like a
    /// pending attempt's.
    stale_in_flight: bool,
}

impl Locked {
    /// The attempt's billing is unknown and may be settled by the reconciler.
    fn unknown(&self) -> bool {
        self.finality == Finality::Pending.as_str() || self.stale_in_flight
    }
}

async fn lock_attempt(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    attempt: AttemptId,
) -> Result<Locked, StorageError> {
    let (run, reservation): (Uuid, Uuid) = sqlx::query_as(
        "SELECT run_id, reservation_id FROM desk.usage_attempt
          WHERE tenant_id = $1 AND attempt_id = $2",
    )
    .bind(tenant.as_uuid())
    .bind(attempt.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("usage attempt"))?;
    let run = RunId::from_uuid(run);
    let budgets = budgets(tx, tenant, run).await?;
    lock_budgets(tx, tenant, &budgets).await?;
    let (max_cost, state): (Decimal, String) = sqlx::query_as(
        "SELECT max_cost_usd, state FROM desk.usage_reservation
          WHERE tenant_id = $1 AND reservation_id = $2 FOR UPDATE",
    )
    .bind(tenant.as_uuid())
    .bind(reservation)
    .fetch_one(&mut **tx)
    .await?;
    type Current = (
        String,
        Option<String>,
        Option<Decimal>,
        Option<Decimal>,
        Decimal,
        bool,
    );
    let (finality, basis, reported, estimated, tools, stale_in_flight): Current = sqlx::query_as(
        "SELECT finality, cost_basis, reported_cost_usd, estimated_cost_usd, tool_charges_usd,
                finality = 'in_flight'
                  AND requested_at < clock_timestamp() - make_interval(mins => $3)
           FROM desk.usage_attempt WHERE tenant_id = $1 AND attempt_id = $2 FOR UPDATE",
    )
    .bind(tenant.as_uuid())
    .bind(attempt.as_uuid())
    .bind(IN_FLIGHT_GRACE_MINUTES)
    .fetch_one(&mut **tx)
    .await?;
    let outstanding = outstanding_attempts(tx, tenant, reservation).await?;
    let charged =
        charge(reported, estimated, tools).filter(|_| finality == Finality::Final.as_str());
    Ok(Locked {
        run,
        budgets,
        held: Held {
            reservation,
            max_cost,
            state,
            outstanding,
        },
        finality,
        basis,
        charged,
        stale_in_flight,
    })
}

async fn reconcile_in(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    attempt: AttemptId,
    r: Reconcile,
) -> Result<SettleDto, StorageError> {
    let l = lock_attempt(tx, tenant, attempt).await?;
    // A pending attempt, or one settled at its upper bound that the real figure now corrects.
    let capped = l.finality == Finality::Final.as_str() && l.basis.as_deref() == Some(UPPER_BOUND);
    if !l.unknown() && !capped {
        return Err(api(
            ErrorCode::Conflict,
            "The usage attempt is not pending.",
        ));
    }
    // An attempt left in flight never reported an outcome: it is settled at a known cost or
    // capped at its reservation (`cap_pending`), never found unbilled from here.
    if l.stale_in_flight && r.finality == ReconcileFinality::Failed {
        return Err(api(
            ErrorCode::Conflict,
            "An attempt left in flight has unknown billing: it cannot be settled as unbilled.",
        ));
    }
    let (finality, cost) = match r.finality {
        ReconcileFinality::Final => (Finality::Final, Some(r.cost_usd)),
        ReconcileFinality::Failed => (Finality::FailedUnbilled, None),
    };
    // Token counts and the estimate recorded earlier stay; the reconciled cost is the charge.
    sqlx::query(
        "UPDATE desk.usage_attempt SET finality = $3, completed_at = clock_timestamp(),
           reported_cost_usd = $4, provider_request_id = COALESCE($5, provider_request_id),
           invoice_state = 'reconciled',
           cost_basis = CASE WHEN cost_basis IS NULL THEN NULL ELSE $6 END
          WHERE tenant_id = $1 AND attempt_id = $2",
    )
    .bind(tenant.as_uuid())
    .bind(attempt.as_uuid())
    .bind(finality.as_str())
    .bind(cost)
    .bind(&r.provider_request_id)
    .bind(UPPER_BOUND_CORRECTED)
    .execute(&mut **tx)
    .await?;
    // The budgets already carry what a capped attempt was charged: only the difference moves.
    let booked = match (capped, l.charged) {
        (true, Some(before)) => Some(cost.unwrap_or_default() - before),
        _ => cost,
    };
    close_out(tx, tenant, l.run, &l.budgets, l.held, booked).await?;
    Ok(SettleDto {
        attempt_id: attempt,
        finality,
        cost: cost.map(wire_cost),
    })
}

/// Settles a pending attempt from the provider's later usage record. A failed call was not billed,
/// so it carries no cost. An attempt that was settled at its upper bound (`cap_pending`) is
/// corrected the same way, once.
pub async fn reconcile_attempt(
    pool: &PgPool,
    tenant: TenantId,
    attempt: AttemptId,
    r: Reconcile,
) -> Result<SettleDto, StorageError> {
    if r.cost_usd < Decimal::ZERO {
        return Err(invalid("cost_usd must not be negative."));
    }
    if r.finality == ReconcileFinality::Failed && !r.cost_usd.is_zero() {
        return Err(invalid(
            "A failed attempt has no cost; use finality final for a billed one.",
        ));
    }
    tx::with_retry(pool, tenant, |t| {
        let r = r.clone();
        Box::pin(reconcile_in(t, tenant, attempt, r))
    })
    .await
}

async fn cap_in(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    attempt: AttemptId,
) -> Result<SettleDto, StorageError> {
    let l = lock_attempt(tx, tenant, attempt).await?;
    if l.finality == Finality::Final.as_str() && l.basis.as_deref() == Some(UPPER_BOUND) {
        // a replay
        return Ok(SettleDto {
            attempt_id: attempt,
            finality: Finality::Final,
            cost: l.charged.map(wire_cost),
        });
    }
    // A pending attempt, or one left in flight beyond its grace period (round 5, D).
    if !l.unknown() {
        return Err(api(
            ErrorCode::Conflict,
            "The usage attempt is not pending.",
        ));
    }
    // m1: unknown billing is never booked as zero. A reservation of 0.00 (a zero-rate tariff, a
    // per-call cap of 0) has no worst case to charge, so a real provider's attempt is not capped:
    // it stays pending until its billing is learned (`reconcile_attempt`). A fixture attempt
    // makes no call and its zero is its real cost.
    if l.held.max_cost <= Decimal::ZERO {
        let provider: String = sqlx::query_scalar(
            "SELECT provider_type FROM desk.usage_attempt WHERE tenant_id = $1 AND attempt_id = $2",
        )
        .bind(tenant.as_uuid())
        .bind(attempt.as_uuid())
        .fetch_one(&mut **tx)
        .await?;
        if provider != "fixture" {
            return Err(api(
                ErrorCode::Conflict,
                "The reservation holds no amount: unknown billing cannot be capped at zero. \
                 The attempt stays pending.",
            ));
        }
    }
    // Only the finality, the amount and its basis change: usage recorded earlier (a reply with
    // tokens but no price) stays as it is. The charge is the reserved worst case exactly.
    sqlx::query(
        "UPDATE desk.usage_attempt SET finality = 'final', completed_at = clock_timestamp(),
           reported_cost_usd = NULL,
           estimated_cost_usd = GREATEST($3 - tool_charges_usd, 0),
           tool_charges_usd = LEAST(tool_charges_usd, $3),
           invoice_state = 'estimated', cost_basis = $4
          WHERE tenant_id = $1 AND attempt_id = $2",
    )
    .bind(tenant.as_uuid())
    .bind(attempt.as_uuid())
    .bind(l.held.max_cost)
    .bind(UPPER_BOUND)
    .execute(&mut **tx)
    .await?;
    let cost = l.held.max_cost;
    close_out(tx, tenant, l.run, &l.budgets, l.held, Some(cost)).await?;
    Ok(SettleDto {
        attempt_id: attempt,
        finality: Finality::Final,
        cost: Some(wire_cost(cost)),
    })
}

/// Gives a pending attempt a bounded life (R-F F10): when its billing cannot be learned (the
/// provider has no cost lookup, or the lookup kept failing), the reconciler settles it as final
/// at the reserved `max_cost`, with cost basis `upper_bound`. Unknown billing is never booked as
/// zero, and never above what was reserved: with a reservation of 0.00 a real provider's attempt
/// is refused (409) and stays pending (m1). This releases the hold down to that amount and lets
/// the run's receipt go final; `reconcile_attempt` may still correct it from a later real figure.
pub async fn cap_pending(
    pool: &PgPool,
    tenant: TenantId,
    attempt: AttemptId,
) -> Result<SettleDto, StorageError> {
    tx::with_retry(pool, tenant, |t| Box::pin(cap_in(t, tenant, attempt))).await
}

#[cfg(test)]
mod fix_usg {
    use super::*;
    use rust_decimal_macros::dec;

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn adjust_budgets_never_lifts_a_limit_for_a_reservation(pool: PgPool) {
        let tenant = TenantId::new_v4();
        sqlx::query("INSERT INTO desk.tenant (tenant_id, name) VALUES ($1,'t')")
            .bind(tenant.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        let b = Budgets {
            rows: vec![
                ("run", "r".into(), dec!(0.50)),
                ("day", "d".into(), dec!(0.50)),
            ],
        };
        let mut t = tx::scoped(&pool, tenant).await.unwrap();
        lock_budgets(&mut t, tenant, &b).await.unwrap();
        let out = adjust_budgets(&mut t, tenant, &b, Decimal::ZERO, dec!(0.60)).await;
        assert!(
            out.is_err(),
            "a reservation over the limit must not lift it"
        );
    }
}
