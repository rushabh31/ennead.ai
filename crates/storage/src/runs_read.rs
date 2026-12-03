//! Owner: task D. Run read models: list, run, gated events and the run snapshot.
use crate::clock::RunClockDto;
use crate::decisions::DecisionDto;
use crate::runs_room::{self, RoomDto, RoomInput, RoomSession};
use crate::tx::Tx;
use crate::{trace, StorageError};
use chrono::{DateTime, Utc};
use domain::enums::{Authority, Environment, FixtureId, RoleKey, RunStatus, RunVariant};
use domain::error::{ApiError, DomainError, ErrorCode};
use domain::events::EventEnvelope;
use domain::fixture::SessionFixture;
use domain::ids::{AccountId, DecisionId, MandateId, RunId};
use domain::money::fmt2;
use domain::time::bar_time;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::HashMap;
use uuid::Uuid;

const EVENT_LIMIT: i64 = 10_000;
const WAITING_LINE: &str = "Waiting for execution events.";
const SKIPPED_LINE: &str = "Run ended at an eligibility gate.";

/// Wire form of a stored amount: at least two decimals, sub-cent precision kept.
pub(crate) fn decimal_str(value: Decimal) -> String {
    let mut d = value.normalize();
    if d.scale() < 2 {
        d.rescale(2);
    }
    d.to_string()
}

/// OpenAPI `Run`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunDto {
    pub run_id: RunId,
    pub display_id: String,
    pub account_id: AccountId,
    pub environment: Environment,
    pub mandate_id: MandateId,
    pub mandate_revision: i32,
    pub mandate_name: String,
    pub mandate_authority: Authority,
    pub status: RunStatus,
    pub variant: RunVariant,
    pub fixture: Option<FixtureId>,
    pub created_at: DateTime<Utc>,
    pub decision_id: Option<DecisionId>,
    pub reason: Option<String>,
    /// Why the run ended, as a code (`workflow_run.terminal_reason_code`): a gate code, a research
    /// abstention code or a Market-run code. Absent while the run has none, so a run without one
    /// serialises exactly as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_reason_code: Option<String>,
    pub shares_held: i64,
    pub profile_pins: Value,
    /// `market` for a Market run (0015); absent for a fixture run, whose responses are unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_source: Option<String>,
    /// The real symbol of a Market run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market_symbol: Option<String>,
    /// Finding edge 7 (X-1): `exploration` on a run of the paper-only exploration lane; absent
    /// otherwise, so every other run serialises exactly as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lane: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunPage {
    pub items: Vec<RunDto>,
    pub next_cursor: Option<String>,
}

/// Runs of standard accounts, with the latest decision and the shares held.
const SELECT: &str = "SELECT r.run_id, r.display_id, r.account_id, r.environment::text AS env,
        r.mandate_id, r.mandate_revision, v.name AS mandate_name, v.authority, r.status, r.variant,
        r.fixture, r.created_at, r.reason, r.terminal_reason_code, r.profile_pins, r.run_source, r.market_symbol, r.lane,
        (SELECT d.decision_id FROM desk.decision d
          WHERE d.tenant_id = r.tenant_id AND d.run_id = r.run_id
          ORDER BY (d.status = 'superseded'), d.created_at DESC, d.decision_id LIMIT 1) AS decision_id,
        COALESCE((SELECT e.held_qty FROM desk.position_episode e
          WHERE e.tenant_id = r.tenant_id AND e.run_id = r.run_id), 0) AS shares_held
   FROM desk.workflow_run r
   JOIN desk.account a
     ON a.tenant_id = r.tenant_id AND a.account_id = r.account_id AND a.environment = r.environment
   JOIN desk.mandate_version v
     ON v.tenant_id = r.tenant_id AND v.mandate_id = r.mandate_id AND v.revision = r.mandate_revision
  WHERE r.tenant_id = desk.current_tenant() AND a.account_kind = 'standard'";

fn from_row(r: sqlx::postgres::PgRow) -> Result<RunDto, StorageError> {
    Ok(RunDto {
        run_id: RunId::from_uuid(r.try_get("run_id")?),
        display_id: r.try_get("display_id")?,
        account_id: AccountId::from_uuid(r.try_get("account_id")?),
        environment: r.try_get::<String, _>("env")?.parse()?,
        mandate_id: MandateId::from_uuid(r.try_get("mandate_id")?),
        mandate_revision: r.try_get("mandate_revision")?,
        mandate_name: r.try_get("mandate_name")?,
        mandate_authority: r.try_get::<String, _>("authority")?.parse()?,
        status: r.try_get::<String, _>("status")?.parse()?,
        variant: r.try_get::<String, _>("variant")?.parse()?,
        // None for a Market run (0015).
        fixture: r
            .try_get::<Option<String>, _>("fixture")?
            .map(|f| f.parse())
            .transpose()?,
        created_at: r.try_get("created_at")?,
        decision_id: r
            .try_get::<Option<Uuid>, _>("decision_id")?
            .map(DecisionId::from_uuid),
        reason: r.try_get("reason")?,
        terminal_reason_code: r.try_get("terminal_reason_code")?,
        shares_held: r.try_get("shares_held")?,
        profile_pins: r.try_get("profile_pins")?,
        run_source: r
            .try_get::<Option<String>, _>("run_source")?
            .filter(|s| s == "market"),
        market_symbol: r.try_get("market_symbol")?,
        lane: r
            .try_get::<String, _>("lane")?
            .eq(crate::admission::exploration::LANE)
            .then(|| crate::admission::exploration::LANE.to_string()),
    })
}

/// Newest first (creation order, which the display number records).
pub async fn list(
    tx: &mut Tx<'_>,
    account: AccountId,
    cursor: Option<&str>,
    limit: i64,
) -> Result<RunPage, StorageError> {
    crate::identity::visible_account(tx, account).await?;
    let before = cursor
        .map(|c| {
            c.parse::<i64>().map_err(|_| {
                StorageError::Api(ApiError::new(ErrorCode::Validation, "Invalid cursor."))
            })
        })
        .transpose()?;
    let sql = format!(
        "{SELECT} AND r.account_id = $1
           AND ($2::bigint IS NULL OR substr(r.display_id, 3)::bigint < $2)
         ORDER BY substr(r.display_id, 3)::bigint DESC LIMIT $3"
    );
    let mut items: Vec<RunDto> = sqlx::query(&sql)
        .bind(account.as_uuid())
        .bind(before)
        .bind(limit + 1)
        .fetch_all(&mut **tx)
        .await?
        .into_iter()
        .map(from_row)
        .collect::<Result<_, _>>()?;
    let more = items.len() as i64 > limit;
    items.truncate(limit as usize);
    let next_cursor = items
        .last()
        .filter(|_| more)
        .map(|r| r.display_id.trim_start_matches("R-").to_string());
    Ok(RunPage { items, next_cursor })
}

/// A run of this tenant in `environment`; anything else is `NotFound` (spec test 6).
pub async fn get(
    tx: &mut Tx<'_>,
    run: RunId,
    environment: Environment,
) -> Result<RunDto, StorageError> {
    let sql = format!("{SELECT} AND r.run_id = $1 AND r.environment = $2::desk.environment");
    sqlx::query(&sql)
        .bind(run.as_uuid())
        .bind(environment.as_str())
        .fetch_optional(&mut **tx)
        .await?
        .map(from_row)
        .transpose()?
        .ok_or(StorageError::NotFound("run"))
}

pub async fn clock(
    tx: &mut Tx<'_>,
    run: RunId,
    now: DateTime<Utc>,
) -> Result<RunClockDto, StorageError> {
    let r = sqlx::query(
        "SELECT * FROM desk.run_clock WHERE tenant_id = desk.current_tenant() AND run_id = $1",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("run clock"))?;
    let clock_kind: String = r.try_get("clock_kind")?;
    let session_start: DateTime<Utc> = r.try_get("session_start")?;
    let bar = r.try_get::<i32, _>("bar")? as u32;
    // The column values are the wire names, so the DTO's own serde reads them.
    let dto = json!({
        "now": if clock_kind == "simulated" { bar_time(session_start, bar) } else { now },
        "clock_kind": clock_kind,
        "bar": bar,
        "last_bar": r.try_get::<i32, _>("last_bar")?,
        "session_start": session_start,
        "pace_mode": r.try_get::<String, _>("pace_mode")?,
        "pace_ms": r.try_get::<i32, _>("pace_ms")?,
        "speed": r.try_get::<i32, _>("speed")?,
        "paused": r.try_get::<bool, _>("paused")?,
        "awaiting": r.try_get::<Option<String>, _>("awaiting")?,
        "terminal": r.try_get::<bool, _>("terminal")?,
    });
    serde_json::from_value(dto).map_err(|e| DomainError::Invalid(format!("run clock: {e}")).into())
}

/// The bar that gates display events; wall-clock runs are not gated.
pub fn visible_bar(clock: &RunClockDto) -> Option<u32> {
    serde_json::to_value(clock)
        .is_ok_and(|v| v["clock_kind"] == "simulated")
        .then_some(clock.bar)
}

/// When the run stream sends a `clock` event (FIX-MKT2): a simulated clock on every bar change
/// (unchanged), a running wall-clock (Market) run once per wall minute since its session start,
/// so the UI re-reads its snapshot each new minute even before the stored bar moves. A terminal
/// wall-clock run keys on its stored bar and stops ticking.
pub fn stream_clock_key(clock: &RunClockDto) -> i64 {
    let wall = serde_json::to_value(clock).is_ok_and(|v| v["clock_kind"] == "wall");
    if wall && !clock.terminal {
        (clock.now - clock.session_start).num_minutes()
    } else {
        i64::from(clock.bar)
    }
}

/// First `seq` after `after` whose display bar the clock has not reached.
async fn first_hidden(
    tx: &mut Tx<'_>,
    run: RunId,
    after: i64,
    bar: Option<u32>,
) -> Result<Option<i64>, StorageError> {
    let Some(bar) = bar else { return Ok(None) };
    Ok(sqlx::query_scalar(
        "SELECT min(seq) FROM desk.trace_event
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND seq > $2 AND display_bar > $3",
    )
    .bind(run.as_uuid())
    .bind(after)
    .bind(bar as i32)
    .fetch_one(&mut **tx)
    .await?)
}

/// Events after `after` that can be delivered in strictly increasing order without skipping one:
/// the page stops before the first event the clock still hides.
pub async fn deliverable(
    tx: &mut Tx<'_>,
    run: RunId,
    after: i64,
    bar: Option<u32>,
    limit: i64,
) -> Result<Vec<EventEnvelope>, StorageError> {
    let hidden = first_hidden(tx, run, after, bar).await?;
    let mut events = trace::list_after(tx, run, after, bar, limit).await?;
    if let Some(hidden) = hidden {
        events.retain(|e| e.seq < hidden);
    }
    Ok(events)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstrumentDto {
    pub instrument_id: String,
    pub symbol: String,
    pub name: String,
    pub horizon: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BarDto {
    pub bar: u32,
    pub open: Decimal,
    pub high: Decimal,
    pub low: Decimal,
    pub close: Decimal,
}

/// OpenAPI `RoleState`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoleStateDto {
    pub index: i16,
    pub role: RoleKey,
    pub name: String,
    pub duty: String,
    pub phase: String,
    pub swimlane_state: String,
    pub one_line: String,
    pub source: String,
    pub profile_revision: i64,
    pub model: String,
    pub tool_count: usize,
    pub tools: Vec<String>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cost: Option<String>,
    pub usage_source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpendDto {
    pub settled: String,
    pub pending_attempts: i64,
    pub currency: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PositionDto {
    pub held_qty: i64,
    pub confirmed_protective_qty: i64,
    pub desired_protective_qty: i64,
    pub uncovered_qty: i64,
    /// Average price of the bought shares, 2 dp half-even; absent before the first buy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_entry_price: Option<String>,
}

/// OpenAPI `RunSnapshot`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunSnapshotDto {
    pub run: RunDto,
    pub clock: RunClockDto,
    pub session_label: String,
    pub instrument: InstrumentDto,
    pub bars: Vec<BarDto>,
    pub events: Vec<EventEnvelope>,
    pub role_states: Vec<RoleStateDto>,
    /// Subscribe after this `seq`; every event up to it is in `events`.
    pub last_seq: i64,
    pub decision: Option<DecisionDto>,
    pub spend: SpendDto,
    pub waiting_for: Option<String>,
    pub live_authority: bool,
    pub position: Option<PositionDto>,
    /// `market` for a Market run; absent for a fixture run, whose responses are unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_source: Option<String>,
    /// The market facts of a Market run (FIX-MKT2); absent for a fixture run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market: Option<market_view::MarketRunViewDto>,
    /// Agent Room projection (B5), see [`crate::runs_room`].
    #[serde(flatten)]
    pub room: RoomDto,
}

/// Final usage of one role. `None` renders as "Pending", never as zero.
#[derive(Default)]
struct RoleUsage {
    input: Option<i64>,
    output: Option<i64>,
    cost: Option<Decimal>,
    real: bool,
    reported: bool,
}

struct Usage {
    roles: HashMap<String, RoleUsage>,
    settled: Decimal,
    pending: i64,
}

fn add<T: std::ops::Add<Output = T> + Default + Copy>(total: &mut Option<T>, v: Option<T>) {
    if let Some(v) = v {
        *total = Some(total.unwrap_or_default() + v);
    }
}

async fn usage(tx: &mut Tx<'_>, run: RunId) -> Result<Usage, StorageError> {
    let rows = sqlx::query(
        "SELECT role, finality, is_fixture, uncached_input_tokens, cached_input_tokens,
                cache_write_tokens, output_tokens, reasoning_tokens, reasoning_billing,
                tool_charges_usd, estimated_cost_usd, reported_cost_usd
           FROM desk.usage_attempt WHERE tenant_id = desk.current_tenant() AND run_id = $1",
    )
    .bind(run.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    let mut out = Usage {
        roles: HashMap::new(),
        settled: Decimal::ZERO,
        pending: 0,
    };
    for r in rows {
        let finality: String = r.try_get("finality")?;
        let role = out.roles.entry(r.try_get("role")?).or_default();
        role.real |= !r.try_get::<bool, _>("is_fixture")?;
        match finality.as_str() {
            "in_flight" | "pending" => out.pending += 1,
            "final" => {
                let tokens = |c: &str| r.try_get::<Option<i64>, _>(c);
                let input = [
                    tokens("uncached_input_tokens")?,
                    tokens("cached_input_tokens")?,
                    tokens("cache_write_tokens")?,
                ];
                input.into_iter().for_each(|v| add(&mut role.input, v));
                add(&mut role.output, tokens("output_tokens")?);
                if r.try_get::<Option<String>, _>("reasoning_billing")?
                    .as_deref()
                    == Some("separate")
                {
                    add(&mut role.output, tokens("reasoning_tokens")?);
                }
                let reported: Option<Decimal> = r.try_get("reported_cost_usd")?;
                role.reported |= reported.is_some();
                let cost = crate::usage::charge(
                    reported,
                    r.try_get("estimated_cost_usd")?,
                    r.try_get("tool_charges_usd")?,
                );
                add(&mut role.cost, cost);
                out.settled += cost.unwrap_or_default();
            }
            _ => {}
        }
    }
    Ok(out)
}

fn phase(status: RunStatus, index: i16) -> &'static str {
    match (status, index) {
        (RunStatus::Abstained, _) => "Skipped",
        (_, ..=6) => "Complete",
        (s, 7) if s.is_active_order() => "Monitoring",
        (RunStatus::Closed, _) => "Complete",
        _ => "Waiting",
    }
}

fn role_states(
    run: &RunDto,
    fx: &RoomSession,
    events: &[EventEnvelope],
    decision_status: Option<&str>,
    usage: &mut Usage,
) -> Vec<RoleStateDto> {
    // While research is under way a lane is queued until the role before it has reported.
    let reported = |i: i16| {
        events
            .iter()
            .any(|e| e.display.as_ref().is_some_and(|d| d.role == i))
    };
    let mut evaluating_taken = false;
    RoleKey::ALL
        .into_iter()
        .map(|role| {
            let i = role.index();
            let slot = i as usize;
            let phase = phase(run.status, i);
            let swimlane = match phase {
                "Skipped" => "blocked",
                "Monitoring" => "evaluating",
                "Waiting" => "waiting",
                _ if run.status == RunStatus::Researching && !reported(i) => {
                    if std::mem::replace(&mut evaluating_taken, true) {
                        "queued"
                    } else {
                        "evaluating"
                    }
                }
                _ if i == 6 && decision_status == Some("expired") => "expired",
                _ => "complete",
            };
            // The role's own newest tape line (a Market run has no fixture lines).
            let own_line = || {
                events
                    .iter()
                    .rev()
                    .filter_map(|e| e.display.as_ref())
                    .find(|d| d.role == i)
                    .map(|d| d.detail.clone())
            };
            let one_line = match phase {
                // FIX3-NEWS: a Market run's skipped lane says what the role did or why it made
                // no model call; a fixture run keeps the gate line.
                "Skipped" if run.run_source.is_some() => {
                    own_line().unwrap_or_else(|| SKIPPED_LINE.to_string())
                }
                "Skipped" => SKIPPED_LINE.to_string(),
                "Waiting" => WAITING_LINE.to_string(),
                _ => fx
                    .role_lines
                    .get(slot)
                    .cloned()
                    .unwrap_or_else(|| own_line().unwrap_or_default()),
            };
            let pin = run
                .profile_pins
                .as_array()
                .and_then(|pins| pins.iter().find(|p| p["role"] == role.key()));
            let tools: Vec<String> = pin
                .and_then(|p| serde_json::from_value(p["tools"].clone()).ok())
                .unwrap_or_else(|| role.allowed_tools().map(str::to_owned).to_vec());
            let used = usage.roles.remove(role.key()).unwrap_or_default();
            RoleStateDto {
                index: i,
                role,
                name: role.display_name().into(),
                duty: role.duty().into(),
                phase: phase.into(),
                swimlane_state: swimlane.into(),
                one_line,
                source: fx.role_sources.get(slot).cloned().unwrap_or_default(),
                profile_revision: pin.and_then(|p| p["revision"].as_i64()).unwrap_or_default(),
                model: pin
                    .and_then(|p| p["model"].as_str())
                    .unwrap_or_default()
                    .into(),
                tool_count: tools.len(),
                tools,
                input_tokens: used.input,
                output_tokens: used.output,
                cost: used.cost.map(decimal_str),
                usage_source: match (used.real, used.reported) {
                    // A Market run is never illustrative: no attempt means no model call.
                    (false, _) if run.run_source.is_some() => "No model call",
                    (false, _) => "Illustrative fixture",
                    (true, true) => "Provider reported",
                    (true, false) => "Estimated",
                }
                .into(),
            }
        })
        .collect()
}

async fn horizon(tx: &mut Tx<'_>, run: &RunDto) -> Result<Option<String>, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT s.horizon FROM desk.mandate_version v
           JOIN desk.strategy_version s ON s.strategy_version_id = v.strategy_version_ids[1]
          WHERE v.tenant_id = desk.current_tenant() AND v.mandate_id = $1 AND v.revision = $2",
    )
    .bind(run.mandate_id.as_uuid())
    .bind(run.mandate_revision)
    .fetch_optional(&mut **tx)
    .await?)
}

/// One projection of the run. Call it in a `tx::scoped_snapshot` transaction.
/// `fx` is the session fixture named by the run.
pub async fn snapshot(
    tx: &mut Tx<'_>,
    run: RunDto,
    fx: &SessionFixture,
    now: DateTime<Utc>,
) -> Result<RunSnapshotDto, StorageError> {
    let session = RoomSession::from_fixture(fx)?;
    snapshot_with(tx, run, &session, now, None, false).await
}

/// The snapshot of a Market run (no fixture): the same shape as a fixture run's, built from the
/// run's own trace and ingested market data, plus the `market` block. `live_operator_enabled`
/// is the API's `DESK_LIVE_TRADING` flag, for `live_authority`. Call it in a
/// `tx::scoped_snapshot` transaction.
pub async fn market_snapshot(
    tx: &mut Tx<'_>,
    run: RunDto,
    now: DateTime<Utc>,
    live_operator_enabled: bool,
) -> Result<RunSnapshotDto, StorageError> {
    let (session, market) = market_view::build(tx, &run, now).await?;
    let live_authority = run.environment == Environment::Live
        && crate::live_access::check_ready(tx, run.account_id, live_operator_enabled, now)
            .await
            .is_ok();
    snapshot_with(tx, run, &session, now, Some(market), live_authority).await
}

async fn snapshot_with(
    tx: &mut Tx<'_>,
    run: RunDto,
    fx: &RoomSession,
    now: DateTime<Utc>,
    market: Option<market_view::MarketRunViewDto>,
    live_authority: bool,
) -> Result<RunSnapshotDto, StorageError> {
    let id = run.run_id;
    let clock = clock(tx, id, now).await?;
    let bar = visible_bar(&clock);
    let events = trace::list_after(tx, id, 0, bar, EVENT_LIMIT).await?;
    let last_seq = match first_hidden(tx, id, 0, bar).await? {
        Some(hidden) => hidden - 1,
        None => events.last().map_or(0, |e| e.seq),
    };
    let decision = match run.decision_id {
        Some(decision) => Some(crate::decisions::get_decision(tx, decision).await?),
        None => None,
    };
    let mut usage = usage(tx, id).await?;
    let spend = SpendDto {
        settled: fmt2_or_finer(usage.settled),
        pending_attempts: usage.pending,
        currency: "USD".into(),
    };
    let decision_status = decision.as_ref().map(|d| d.status.as_str());
    let role_states = role_states(&run, fx, &events, decision_status, &mut usage);
    let position: Option<(i64, i64, i64)> = sqlx::query_as(
        "SELECT held_qty, confirmed_protective_qty, desired_protective_qty FROM desk.position_episode
          WHERE tenant_id = desk.current_tenant() AND run_id = $1",
    )
    .bind(id.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let waiting_for = match run.status {
        RunStatus::ReviewReady => Some("Your approval"),
        RunStatus::Accepted | RunStatus::PartialFill => Some("Entry fill"),
        RunStatus::Open | RunStatus::Exiting => Some("Exit conditions"),
        _ => None,
    };
    let fills = runs_room::fills_by(tx, id, |at| fx.at_bar(at), clock.bar).await?;
    let attempts = runs_room::attempts(tx, id).await?;
    // Ennead_8: the room reads the effective terms (an amended stop and Target 2) and names the
    // chosen and runner-up strategies from their manifests (no client joins).
    let effective = decision.as_ref().map(|d| match &d.effective {
        Some(e) => e.apply(&d.proposal),
        None => d.proposal.clone(),
    });
    let extras = room_extras(tx, id, decision.as_ref().map(|d| &d.proposal)).await?;
    let room = runs_room::project(&RoomInput {
        fx,
        environment: run.environment,
        status: run.status,
        clock_bar: clock.bar,
        events: &events,
        proposal: effective.as_ref(),
        fills: &fills,
        attempts: &attempts,
        extras: &extras,
    });
    Ok(RunSnapshotDto {
        instrument: InstrumentDto {
            instrument_id: fx.primary_instrument.clone(),
            symbol: fx.instrument_symbol.clone(),
            name: fx.instrument_name.clone(),
            horizon: horizon(tx, &run)
                .await?
                .unwrap_or_else(|| "Intraday".into()),
        },
        session_label: fx.session_label.clone(),
        bars: fx
            .bars
            .iter()
            .map(|b| BarDto {
                bar: b.0,
                open: b.1,
                high: b.2,
                low: b.3,
                close: b.4,
            })
            .collect(),
        clock,
        events,
        role_states,
        last_seq,
        decision,
        spend,
        waiting_for: waiting_for.map(str::to_owned),
        live_authority,
        run_source: market.as_ref().map(|_| "market".to_string()),
        market,
        position: position.map(|(held, confirmed, desired)| PositionDto {
            held_qty: held,
            confirmed_protective_qty: confirmed,
            desired_protective_qty: desired,
            uncovered_qty: (held - confirmed).max(0),
            avg_entry_price: runs_room::avg_entry_price(&fills),
        }),
        room,
        run,
    })
}

/// Names and crew terms for the Room (`RoomExtras`): strategy labels with their version, the
/// run's candidate symbols, and the proposal's (crew) stop and stress exit.
async fn room_extras(
    tx: &mut Tx<'_>,
    run: RunId,
    proposal: Option<&domain::proposal::Proposal>,
) -> Result<runs_room::RoomExtras, StorageError> {
    let Some(p) = proposal else {
        return Ok(runs_room::RoomExtras::default());
    };
    let mut versions = vec![p.strategy_version.clone()];
    versions.extend(p.runner_up.as_ref().map(|r| r.strategy_version.clone()));
    let strategy_names: Vec<(String, String)> = sqlx::query_as(
        "SELECT strategy_version_id, name || ' v' || version FROM desk.strategy_version
          WHERE strategy_version_id = ANY($1)",
    )
    .bind(&versions)
    .fetch_all(&mut **tx)
    .await?;
    let symbols: Vec<(String, String)> = sqlx::query_as(
        "SELECT DISTINCT instrument_id, symbol FROM desk.candidate_score
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND symbol IS NOT NULL",
    )
    .bind(run.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    let mandate_limits: Option<(Decimal, Decimal)> = sqlx::query_as(
        "SELECT planned_loss_usd, stress_limit_usd FROM desk.mandate_version
          WHERE tenant_id = desk.current_tenant() AND mandate_id = $1 AND revision = $2",
    )
    .bind(p.mandate_id.as_uuid())
    .bind(p.mandate_revision)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(runs_room::RoomExtras {
        strategy_names,
        symbols,
        crew_stop: Some(p.stop_trigger),
        crew_stress_exit: Some(p.stress_exit_price),
        mandate_limits,
    })
}

/// "0.00" for nothing spent, otherwise exact.
pub(crate) fn fmt2_or_finer(value: Decimal) -> String {
    if value.is_zero() {
        fmt2(value)
    } else {
        decimal_str(value)
    }
}

/// FIX-MKT2: the session view and `market` block of a Market run's snapshot (server side of
/// R5-2). Everything comes from the run's own row, clock and trace and from ingested market data
/// known at `now`; nothing from a fixture.
pub mod market_view {
    use super::{decimal_str, RunDto};
    use crate::market_data::{self as md, MarkSource};
    use crate::runs_room::RoomSession;
    use crate::tx::Tx;
    use crate::StorageError;
    use chrono::{DateTime, NaiveDate, Utc};
    use domain::fixture::BarRow;
    use domain::ids::ConnectionId;
    use rust_decimal::prelude::ToPrimitive;
    use rust_decimal::Decimal;
    use serde::{Deserialize, Serialize};
    use serde_json::Value;
    use uuid::Uuid;

    /// The newest quote of the run's symbol and its freshness at read time.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct MarketQuoteViewDto {
        pub bid: String,
        pub ask: String,
        pub venue_ts: DateTime<Utc>,
        pub feed: String,
        /// fresh | stale_data | no_market_data | clock_skew | symbol_not_allowed
        /// (`market::Freshness::code`).
        pub freshness: String,
        pub age_ms: Option<i64>,
        /// True when a new entry would be refused on this data.
        pub blocks_entry: bool,
        /// True for an IEX (one-exchange) quote: indicative, not the national best bid and
        /// offer; an entry needs it at most the mandate's quote age old.
        pub indicative: bool,
    }

    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct MarketMarkViewDto {
        pub price: String,
        pub source: MarkSource,
        pub observed_at: DateTime<Utc>,
    }

    /// `RunSnapshot.market`: present only for a Market run.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct MarketRunViewDto {
        pub symbol: String,
        pub connection_id: Option<ConnectionId>,
        /// The regular session the run trades (venue calendar), New York date.
        pub session_date: NaiveDate,
        pub open_at: DateTime<Utc>,
        pub close_at: Option<DateTime<Utc>>,
        /// The last bar of the session (minutes since the open of its final minute). `bars`
        /// holds bars 0..=clock.bar only: later minutes have not happened.
        pub last_bar: u32,
        /// Bars in `bars` that are stored closed venue bars; the others repeat the previous
        /// close (a minute without a trade, or not ingested).
        pub bars_from_venue: usize,
        pub quote: Option<MarketQuoteViewDto>,
        /// What an open position is valued at now (`market_data::mark`); null when nothing fresh.
        pub mark: Option<MarketMarkViewDto>,
        /// Wall-clock expiry of the run's decision and the seconds left at read time (0 once
        /// passed); null without a decision.
        pub decision_expires_at: Option<DateTime<Utc>>,
        pub decision_seconds_left: Option<i64>,
        /// The scoring source the run was started with (no score is ever invented).
        pub scoring_source: Option<String>,
        /// Plain wording for the data the run used.
        pub data_label: String,
    }

    type RunRow = (
        Option<Uuid>,
        DateTime<Utc>,
        i32,
        i32,
        Option<Value>,
        Option<DateTime<Utc>>,
    );

    /// Dense rows 0..=`clock_bar` from stored bars (`(minute, open, high, low, close, volume)`),
    /// a missing minute repeating the previous close; minutes before the first stored bar use
    /// that bar's open, or `seed` when no bar is stored. Empty when there is no price at all.
    pub fn dense_bars(
        stored: &[(u32, Decimal, Decimal, Decimal, Decimal, Decimal)],
        clock_bar: u32,
        seed: Option<Decimal>,
    ) -> Vec<BarRow> {
        let Some(mut prev) = stored.first().map(|b| b.1).or(seed) else {
            return Vec::new();
        };
        (0..=clock_bar)
            .map(|k| match stored.iter().find(|b| b.0 == k) {
                Some(&(_, o, h, l, c, v)) => {
                    prev = c;
                    BarRow(k, o, h, l, c, v.trunc().to_i64().unwrap_or(0))
                }
                None => BarRow(k, prev, prev, prev, prev, 0),
            })
            .collect()
    }

    pub async fn build(
        tx: &mut Tx<'_>,
        run: &RunDto,
        now: DateTime<Utc>,
    ) -> Result<(RoomSession, MarketRunViewDto), StorageError> {
        let symbol = run
            .market_symbol
            .clone()
            .ok_or(StorageError::NotFound("market symbol"))?;
        let (connection, open, bar, last_bar, snapshot, expires): RunRow = sqlx::query_as(
            "SELECT r.market_connection_id, c.session_start, c.bar, c.last_bar,
                    (SELECT e.payload->'snapshot' FROM desk.trace_event e
                      WHERE e.tenant_id = r.tenant_id AND e.run_id = r.run_id
                        AND e.event_type = 'run.created' ORDER BY e.seq LIMIT 1),
                    (SELECT d.expires_at FROM desk.decision d
                      WHERE d.tenant_id = r.tenant_id AND d.run_id = r.run_id
                      ORDER BY (d.status = 'superseded'), d.created_at DESC, d.decision_id
                      LIMIT 1)
               FROM desk.workflow_run r JOIN desk.run_clock c USING (tenant_id, run_id)
              WHERE r.tenant_id = desk.current_tenant() AND r.run_id = $1",
        )
        .bind(run.run_id.as_uuid())
        .fetch_one(&mut **tx)
        .await?;
        let connection = connection.map(ConnectionId::from_uuid);
        let (clock_bar, last_bar) = (bar.unsigned_abs(), last_bar.unsigned_abs());
        let session_date = open.date_naive();
        let close_at = match connection {
            Some(c) => md::sessions_between(tx, c, session_date, session_date)
                .await?
                .first()
                .map(|s| s.close_at),
            None => None,
        };
        let stored = match connection {
            Some(c) => {
                let to = open + chrono::Duration::minutes(i64::from(clock_bar));
                md::bars_between(tx, c, &symbol, open, to.min(now)).await?
            }
            None => Vec::new(),
        };
        let rows: Vec<_> = stored
            .iter()
            .filter(|b| b.is_closed(now))
            .map(|b| {
                let minute = (b.start - open).num_minutes().max(0) as u32;
                (minute, b.open, b.high, b.low, b.close, b.volume)
            })
            .collect();
        let snap = snapshot.unwrap_or(Value::Null);
        // Decimals are stored as JSON strings (never floats).
        let decimal_at = |v: &Value| -> Option<Decimal> { v.as_str().and_then(|s| s.parse().ok()) };
        let seed = decimal_at(&snap["last_close"]).or_else(|| {
            let (bid, ask) = (
                decimal_at(&snap["quote"]["bid"])?,
                decimal_at(&snap["quote"]["ask"])?,
            );
            Some((bid + ask) / Decimal::TWO)
        });
        let bars = dense_bars(&rows, clock_bar, seed);
        let quote = md::latest_quote(tx, run.account_id, &symbol).await?;
        let st = md::staleness(tx, run.account_id, &symbol, now).await?;
        let mark = md::mark(tx, run.account_id, &symbol, now).await?;
        let proposal_limit = match run.decision_id {
            Some(_) => sqlx::query_scalar::<_, Option<String>>(
                "SELECT proposal->>'limit_price' FROM desk.decision
                  WHERE tenant_id = desk.current_tenant() AND run_id = $1
                  ORDER BY (status = 'superseded'), created_at DESC, decision_id LIMIT 1",
            )
            .bind(run.run_id.as_uuid())
            .fetch_optional(&mut **tx)
            .await?
            .flatten()
            .and_then(|s| s.parse::<Decimal>().ok()),
            None => None,
        };
        let feed = quote
            .as_ref()
            .map(|q| q.feed.clone())
            .or_else(|| snap["quote"]["feed"].as_str().map(str::to_owned));
        let session = RoomSession {
            expected_entry_price: proposal_limit
                .or_else(|| bars.last().map(|b| b.4))
                .unwrap_or_default(),
            bars,
            session_start: open,
            bar_seconds: 60,
            session_label: crate::summary::market_session_label(&symbol, open),
            primary_instrument: symbol.clone(),
            instrument_symbol: symbol.clone(),
            instrument_name: symbol.clone(),
            candidate_copy: Vec::new(),
            role_lines: Vec::new(),
            role_sources: Vec::new(),
        };
        let view = MarketRunViewDto {
            connection_id: connection,
            session_date,
            open_at: open,
            close_at,
            last_bar,
            bars_from_venue: rows.iter().filter(|r| r.0 <= clock_bar).count(),
            quote: quote.map(|q| MarketQuoteViewDto {
                bid: decimal_str(q.bid),
                ask: decimal_str(q.ask),
                venue_ts: q.venue_ts,
                freshness: st.freshness.code().to_string(),
                age_ms: st.latest_venue_ts.map(|t| (now - t).num_milliseconds()),
                blocks_entry: st.blocks_entry(),
                indicative: md::indicative_feed(&q.feed),
                feed: q.feed,
            }),
            mark: mark.map(|m| MarketMarkViewDto {
                price: decimal_str(m.price),
                source: m.source,
                observed_at: m.observed_at,
            }),
            decision_expires_at: expires,
            decision_seconds_left: expires.map(|e| (e - now).num_seconds().max(0)),
            scoring_source: snap["scoring_source"].as_str().map(str::to_owned),
            data_label: format!(
                "Real market data from Alpaca ({}); vendor-reported news, not confirmed by the issuer.",
                feed.as_deref().unwrap_or("feed unknown")
            ),
            symbol,
        };
        Ok((session, view))
    }
}
