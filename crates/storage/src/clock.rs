//! Owner: task B1.
use crate::positions::{self, Fact};
use crate::tx::{self, Tx};
use crate::{trace, StorageError};
use chrono::{DateTime, Utc};
use domain::enums::{Environment, OrderState, PaceMode, RunStatus};
use domain::error::{ApiError, ErrorCode};
use domain::events::EventType;
use domain::ids::{AccountId, RunId, TenantId};
use domain::time::bar_time;
use futures::FutureExt;
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};

/// Last bar a run may reach without a decision or an abstention.
const DECISION_BAR: u32 = 9;
/// Bar at which a proposal is reviewed.
const APPROVAL_BAR: u32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClockKind {
    Simulated,
    Wall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Awaiting {
    Decision,
    Approval,
}

/// OpenAPI `RunClock`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunClockDto {
    pub clock_kind: ClockKind,
    pub bar: u32,
    pub last_bar: u32,
    pub session_start: DateTime<Utc>,
    pub now: DateTime<Utc>,
    pub pace_mode: PaceMode,
    pub pace_ms: u32,
    /// 1, 2 or 4
    pub speed: u8,
    pub paused: bool,
    pub awaiting: Option<Awaiting>,
    pub terminal: bool,
}

/// OpenAPI `controlRunClock` request: `{"action": "...", "speed": n, "bars": n}`.
/// `bars` is not represented; a handler advancing several bars calls `control(Advance)` repeatedly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "ClockActionWire", into = "ClockActionWire")]
pub enum ClockAction {
    Pause,
    Resume,
    Speed(u8),
    Advance,
}

#[derive(Serialize, Deserialize)]
struct ClockActionWire {
    action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    speed: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bars: Option<u32>,
}

impl TryFrom<ClockActionWire> for ClockAction {
    type Error = String;
    fn try_from(w: ClockActionWire) -> Result<Self, Self::Error> {
        match (w.action.as_str(), w.speed) {
            ("pause", _) => Ok(ClockAction::Pause),
            ("resume", _) => Ok(ClockAction::Resume),
            ("advance", _) => Ok(ClockAction::Advance),
            ("speed", Some(s @ (1 | 2 | 4))) => Ok(ClockAction::Speed(s)),
            ("speed", _) => Err("speed must be 1, 2 or 4".into()),
            (other, _) => Err(format!("unknown clock action {other:?}")),
        }
    }
}

impl From<ClockAction> for ClockActionWire {
    fn from(a: ClockAction) -> Self {
        let (action, speed) = match a {
            ClockAction::Pause => ("pause", None),
            ClockAction::Resume => ("resume", None),
            ClockAction::Speed(s) => ("speed", Some(s)),
            ClockAction::Advance => ("advance", None),
        };
        ClockActionWire {
            action: action.into(),
            speed,
            bars: None,
        }
    }
}

/// Reads the clock row of `run`, locked when `lock` is set.
async fn read_clock(tx: &mut Tx<'_>, run: RunId, lock: bool) -> Result<RunClockDto, StorageError> {
    let suffix = if lock { " FOR UPDATE" } else { "" };
    let r = sqlx::query(&format!(
        "SELECT clock_kind, bar, last_bar, session_start, pace_mode, pace_ms, speed, paused,
                awaiting, terminal
           FROM desk.run_clock WHERE tenant_id = desk.current_tenant() AND run_id = $1{suffix}"
    ))
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("run"))?;
    let clock_kind = match r.try_get::<String, _>("clock_kind")?.as_str() {
        "wall" => ClockKind::Wall,
        _ => ClockKind::Simulated,
    };
    let bar = r.try_get::<i32, _>("bar")?.unsigned_abs();
    let session_start: DateTime<Utc> = r.try_get("session_start")?;
    Ok(RunClockDto {
        clock_kind,
        bar,
        last_bar: r.try_get::<i32, _>("last_bar")?.unsigned_abs(),
        session_start,
        now: match clock_kind {
            ClockKind::Simulated => bar_time(session_start, bar),
            ClockKind::Wall => Utc::now(),
        },
        pace_mode: r.try_get::<String, _>("pace_mode")?.parse()?,
        pace_ms: r.try_get::<i32, _>("pace_ms")?.unsigned_abs(),
        speed: r.try_get::<i32, _>("speed")?.clamp(1, 4) as u8,
        paused: r.try_get("paused")?,
        awaiting: match r.try_get::<Option<String>, _>("awaiting")?.as_deref() {
            Some("decision") => Some(Awaiting::Decision),
            Some("approval") => Some(Awaiting::Approval),
            _ => None,
        },
        terminal: r.try_get("terminal")?,
    })
}

/// `controlRunClock`: only live simulated sessions can be controlled.
pub async fn control(
    pool: &PgPool,
    tenant: TenantId,
    run: RunId,
    action: ClockAction,
) -> Result<RunClockDto, StorageError> {
    tx::with_retry(pool, tenant, move |tx| {
        async move { control_tx(tx, tenant, run, action).await }.boxed()
    })
    .await
}

async fn control_tx(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: RunId,
    action: ClockAction,
) -> Result<RunClockDto, StorageError> {
    let clock = read_clock(tx, run, true).await?;
    let conflict = |m: &str| StorageError::Api(ApiError::new(ErrorCode::Conflict, m));
    if clock.clock_kind == ClockKind::Wall {
        return Err(conflict("A wall-clock run cannot be controlled."));
    }
    if clock.terminal {
        return Err(conflict("The run has ended."));
    }
    let update = match action {
        ClockAction::Pause => Some("paused = true"),
        ClockAction::Resume => Some("paused = false, pace_mode = 'stream'"),
        ClockAction::Speed(_) => Some("speed = $2"),
        ClockAction::Advance => None,
    };
    match update {
        Some(set) => {
            let sql = format!(
                "UPDATE desk.run_clock SET {set}, updated_at = now()
                  WHERE tenant_id = desk.current_tenant() AND run_id = $1"
            );
            let mut query = sqlx::query(&sql).bind(run.as_uuid());
            if let ClockAction::Speed(speed) = action {
                query = query.bind(i32::from(speed));
            }
            query.execute(&mut **tx).await?;
        }
        None => {
            // A manual step obeys the same holds as the driver, except the user's own pause.
            if !egress_enabled(tx, run).await? {
                return Err(conflict(
                    "The session is held until outbound access is enabled again.",
                ));
            }
            let decision = latest_decision(tx, run).await?;
            if held(clock.bar, decision.as_ref()) {
                return Err(conflict("The clock waits for the decision on this run."));
            }
            advance_bar(tx, run).await?;
        }
    }
    let after = read_clock(tx, run, false).await?;
    let info = positions::load_run(tx, run).await?;
    positions::emit(
        tx,
        tenant,
        &info,
        Fact {
            producer: "api",
            key: format!("clock.changed:{}", uuid::Uuid::new_v4()),
            event_type: EventType::ClockChanged,
            at: info.now(),
            decision: None,
            summary: "The session clock was changed.".into(),
            payload: serde_json::json!({ "action": action, "bar": after.bar,
                                         "speed": after.speed, "paused": after.paused }),
            display: None,
        },
    )
    .await?;
    Ok(after)
}

/// Moves the clock one bar forward (never past the last bar) and returns the bar.
pub async fn advance_bar(tx: &mut Tx<'_>, run: RunId) -> Result<u32, StorageError> {
    let bar: i32 = sqlx::query_scalar(
        "UPDATE desk.run_clock SET bar = LEAST(bar + 1, last_bar), updated_at = now()
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 RETURNING bar",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("run"))?;
    Ok(bar.unsigned_abs())
}

/// The driver's own advance: only from `from`, and only while nothing holds the clock.
pub async fn advance_if(
    pool: &PgPool,
    tenant: TenantId,
    run: RunId,
    from: u32,
) -> Result<bool, StorageError> {
    advance_if_with(pool, tenant, None, run, from).await
}

/// `advance_if` for the account's writer: refused with `Fenced` inside the same transaction
/// unless `epoch` is still the account's writer epoch (R-D 11).
pub async fn advance_if_fenced(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    epoch: i64,
    run: RunId,
    from: u32,
) -> Result<bool, StorageError> {
    advance_if_with(pool, tenant, Some((account, epoch)), run, from).await
}

async fn advance_if_with(
    pool: &PgPool,
    tenant: TenantId,
    fence: Option<(AccountId, i64)>,
    run: RunId,
    from: u32,
) -> Result<bool, StorageError> {
    tx::with_retry(pool, tenant, move |tx| {
        async move {
            if let Some((account, epoch)) = fence {
                crate::lease::check(tx, account, epoch).await?;
            }
            let clock = read_clock(tx, run, true).await?;
            let decision = latest_decision(tx, run).await?;
            if clock.bar != from
                || clock.paused
                || clock.terminal
                || clock.bar >= clock.last_bar
                || held(clock.bar, decision.as_ref())
            {
                return Ok(false);
            }
            if !egress_enabled(tx, run).await? {
                return Ok(false);
            }
            advance_bar(tx, run).await?;
            Ok(true)
        }
        .boxed()
    })
    .await
}

/// A simulated session stands still while nothing may leave the desk (after a restore): its venue
/// could not act on orders released past their bars.
async fn egress_enabled(tx: &mut Tx<'_>, run: RunId) -> Result<bool, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT a.egress_enabled FROM desk.workflow_run r
           JOIN desk.account a USING (tenant_id, account_id, environment)
          WHERE r.tenant_id = desk.current_tenant() AND r.run_id = $1",
    )
    .bind(run.as_uuid())
    .fetch_one(&mut **tx)
    .await?)
}

/// The newest decision of a run that was not superseded.
#[derive(Debug, Clone, PartialEq)]
pub struct DecisionFact {
    pub status: String,
    pub symbol: String,
    pub decided_at: Option<DateTime<Utc>>,
}

/// The clock may not pass bar 9 without a decision, nor bar 10 while it awaits approval.
pub fn held(bar: u32, decision: Option<&DecisionFact>) -> bool {
    match decision {
        None => bar >= DECISION_BAR,
        Some(d) => bar >= APPROVAL_BAR && d.status == "pending_approval",
    }
}

async fn latest_decision(
    tx: &mut Tx<'_>,
    run: RunId,
) -> Result<Option<DecisionFact>, StorageError> {
    let row: Option<(String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT status, proposal->>'symbol', proposal->>'decided_at' FROM desk.decision
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND status <> 'superseded'
          ORDER BY created_at DESC LIMIT 1",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row.map(|(status, symbol, decided_at)| DecisionFact {
        status,
        symbol: symbol.unwrap_or_default(),
        decided_at: decided_at
            .and_then(|t| DateTime::parse_from_rfc3339(&t).ok())
            .map(|t| t.with_timezone(&Utc)),
    }))
}

/// What the session driver reads before and after processing a bar.
#[derive(Debug, Clone)]
pub struct RunState {
    pub run_id: RunId,
    pub account_id: AccountId,
    pub environment: Environment,
    pub status: RunStatus,
    /// `None` for a Market run (0015), which has no fixture session.
    pub fixture: Option<String>,
    /// The symbol of a Market run.
    pub market_symbol: Option<String>,
    pub seed: i64,
    pub clock: RunClockDto,
    pub decision: Option<DecisionFact>,
    /// `(state, filled_qty)` of the newest entry order.
    pub entry: Option<(OrderState, i64)>,
    /// Wall-clock time of the `run.created` event.
    pub created_recorded_at: Option<DateTime<Utc>>,
}

async fn state_tx(tx: &mut Tx<'_>, run: RunId) -> Result<RunState, StorageError> {
    let clock = read_clock(tx, run, false).await?;
    type Head = (
        uuid::Uuid,
        String,
        String,
        Option<String>,
        Option<String>,
        i64,
    );
    let (account, env, status, fixture, market_symbol, seed): Head = sqlx::query_as(
        "SELECT account_id, environment::text, status, fixture, market_symbol, seed
               FROM desk.workflow_run
              WHERE tenant_id = desk.current_tenant() AND run_id = $1",
    )
    .bind(run.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    let decision = latest_decision(tx, run).await?;
    let entry: Option<(String, i64)> = sqlx::query_as(
        "SELECT state, filled_qty FROM desk.order_intent
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND kind = 'entry'
          ORDER BY created_at DESC LIMIT 1",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let created_recorded_at: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT MIN(recorded_at) FROM desk.trace_event
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND event_type = 'run.created'",
    )
    .bind(run.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    Ok(RunState {
        run_id: run,
        account_id: AccountId::from_uuid(account),
        environment: env.parse()?,
        status: status.parse()?,
        fixture,
        market_symbol,
        seed,
        clock,
        decision,
        entry: entry
            .map(|(state, filled)| Ok::<_, StorageError>((state.parse()?, filled)))
            .transpose()?,
        created_recorded_at,
    })
}

pub async fn run_state(
    pool: &PgPool,
    tenant: TenantId,
    run: RunId,
) -> Result<RunState, StorageError> {
    let mut tx = tx::scoped_snapshot(pool, tenant).await?;
    let state = state_tx(&mut tx, run).await?;
    tx.commit().await?;
    Ok(state)
}

/// Brings run status and barrier flags in line with the facts at the current bar, and writes the
/// activity lines of that bar's tape events.
pub async fn settle_bar(pool: &PgPool, tenant: TenantId, run: RunId) -> Result<(), StorageError> {
    tx::with_retry(pool, tenant, move |tx| {
        async move { settle_bar_tx(tx, tenant, run).await }.boxed()
    })
    .await
}

/// `settle_bar` for the account's writer: refused with `Fenced` inside the same transaction
/// unless `epoch` is still the account's writer epoch (R-D 11).
pub async fn settle_bar_fenced(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    epoch: i64,
    run: RunId,
) -> Result<(), StorageError> {
    tx::with_retry(pool, tenant, move |tx| {
        async move {
            crate::lease::check(tx, account, epoch).await?;
            settle_bar_tx(tx, tenant, run).await
        }
        .boxed()
    })
    .await
}

async fn settle_bar_tx(tx: &mut Tx<'_>, tenant: TenantId, run: RunId) -> Result<(), StorageError> {
    read_clock(tx, run, true).await?;
    let s = state_tx(tx, run).await?;
    let bar = s.clock.bar;
    trace::activity_for_bar(tx, tenant, run, bar).await?;
    if s.status.is_terminal() {
        sqlx::query(
            "UPDATE desk.run_clock SET terminal = true, awaiting = NULL, updated_at = now()
              WHERE tenant_id = $1 AND run_id = $2 AND NOT terminal",
        )
        .bind(tenant.as_uuid())
        .bind(run.as_uuid())
        .execute(&mut **tx)
        .await?;
        return Ok(());
    }
    let unfilled = s.entry.is_none_or(|(_, filled)| filled == 0);
    if let Some(d) = &s.decision {
        let proposed = matches!(d.status.as_str(), "pending_approval" | "auto_authorized");
        // A mandate-authorised run shows 'Review ready' at bar 10 even though T1 already ran.
        if bar == APPROVAL_BAR
            && proposed
            && unfilled
            && matches!(s.status, RunStatus::Researching | RunStatus::Accepted)
        {
            positions::set_status(tx, run, RunStatus::ReviewReady).await?;
            let at = match s.clock.pace_mode {
                PaceMode::Seed => d.decided_at.unwrap_or(s.clock.now),
                _ => Utc::now(),
            };
            crate::activity::log(
                tx,
                tenant,
                "Research",
                &format!("{} proposal ready for review", d.symbol),
                at,
                Some(s.environment),
            )
            .await?;
        }
        let admitted = s
            .entry
            .is_some_and(|(state, filled)| filled == 0 && positions::is_live(state.as_str()));
        if bar > APPROVAL_BAR
            && admitted
            && matches!(s.status, RunStatus::Researching | RunStatus::ReviewReady)
        {
            positions::set_status(tx, run, RunStatus::Accepted).await?;
        }
    }
    let awaiting = match &s.decision {
        None if bar >= DECISION_BAR && s.status == RunStatus::Researching => Some("decision"),
        Some(d) if d.status == "pending_approval" => Some("approval"),
        _ => None,
    };
    sqlx::query(
        "UPDATE desk.run_clock SET awaiting = $3, updated_at = now()
          WHERE tenant_id = $1 AND run_id = $2 AND awaiting IS DISTINCT FROM $3",
    )
    .bind(tenant.as_uuid())
    .bind(run.as_uuid())
    .bind(awaiting)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Accounts of one tenant that the worker has to write for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountWork {
    pub account_id: AccountId,
    pub environment: Environment,
    /// Runs with a clock that has not ended.
    pub runs: Vec<RunId>,
}

/// Tenants with queued commands, running sessions or open positions.
pub async fn tenants_with_work(pool: &PgPool) -> Result<Vec<TenantId>, StorageError> {
    let ids: Vec<uuid::Uuid> = sqlx::query_scalar("SELECT desk.tenants_with_pending_work()")
        .fetch_all(pool)
        .await?;
    Ok(ids.into_iter().map(TenantId::from_uuid).collect())
}

/// Paper accounts with non-terminal runs or open orders.
pub async fn account_work(
    pool: &PgPool,
    tenant: TenantId,
) -> Result<Vec<AccountWork>, StorageError> {
    account_work_in(pool, tenant, Environment::Paper).await
}

/// Accounts of `env` with non-terminal runs or open orders. The Alpaca live worker reads the live
/// book with it (each order still passes the live gate at send time); every other worker reads
/// the paper book.
pub async fn account_work_in(
    pool: &PgPool,
    tenant: TenantId,
    env: Environment,
) -> Result<Vec<AccountWork>, StorageError> {
    let mut tx = tx::scoped_read(pool, tenant).await?;
    let rows: Vec<(uuid::Uuid, Option<uuid::Uuid>)> = sqlx::query_as(&format!(
        "SELECT r.account_id, r.run_id FROM desk.workflow_run r
           JOIN desk.run_clock c USING (tenant_id, run_id)
          WHERE r.tenant_id = $1 AND r.environment = $2::desk.environment AND NOT c.terminal
         UNION
         SELECT i.account_id, NULL FROM desk.order_intent i
          WHERE i.tenant_id = $1 AND i.environment = $2::desk.environment AND i.state IN {}
          ORDER BY 1, 2",
        positions::LIVE_STATES
    ))
    .bind(tenant.as_uuid())
    .bind(env.as_str())
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let mut work: Vec<AccountWork> = Vec::new();
    for (account, run) in rows {
        let account_id = AccountId::from_uuid(account);
        if work.last().is_none_or(|w| w.account_id != account_id) {
            work.push(AccountWork {
                account_id,
                environment: env,
                runs: Vec::new(),
            });
        }
        if let (Some(w), Some(run)) = (work.last_mut(), run) {
            w.runs.push(RunId::from_uuid(run));
        }
    }
    Ok(work)
}

/// Runs of an account that ever sent an order: the sessions the reconciler compares.
pub async fn traded_runs(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
) -> Result<Vec<RunId>, StorageError> {
    let mut tx = tx::scoped_read(pool, tenant).await?;
    let ids: Vec<uuid::Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT i.run_id FROM desk.order_intent i
           JOIN desk.run_clock c USING (tenant_id, run_id)
          WHERE i.tenant_id = $1 AND i.account_id = $2
            AND EXISTS (SELECT 1 FROM desk.dispatch_attempt a
                         WHERE a.tenant_id = i.tenant_id AND a.intent_id = i.intent_id)
          ORDER BY 1",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(ids.into_iter().map(RunId::from_uuid).collect())
}

/// The clock's session as the overnight roll reads it (`run_session`), row locked.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ClockSession {
    pub session_start: DateTime<Utc>,
    pub last_bar: u32,
    pub terminal: bool,
    pub hold_overnight: bool,
}

/// Locks the clock row of a wall-clock run and reads its session; `None` for a simulated clock
/// (a fixture run never rolls).
pub(crate) async fn lock_session(
    tx: &mut Tx<'_>,
    run: RunId,
) -> Result<Option<ClockSession>, StorageError> {
    let row: Option<(DateTime<Utc>, i32, bool, bool)> = sqlx::query_as(
        "SELECT c.session_start, c.last_bar, c.terminal, r.hold_overnight
           FROM desk.run_clock c JOIN desk.workflow_run r USING (tenant_id, run_id)
          WHERE c.tenant_id = desk.current_tenant() AND c.run_id = $1 AND c.clock_kind = 'wall'
          FOR UPDATE OF c",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row.map(
        |(session_start, last_bar, terminal, hold_overnight)| ClockSession {
            session_start,
            last_bar: last_bar.unsigned_abs(),
            terminal,
            hold_overnight,
        },
    ))
}

/// Overnight-paper design 9: moves a held overnight run's wall clock to a new regular session
/// (`bar = 0`, the session's own last bar, so a half day is right). Only the roll calls it. Between
/// sessions nothing moves the clock: `market_tick` rests it at the last bar, and the run stays
/// open while it holds shares.
pub(crate) async fn set_session(
    tx: &mut Tx<'_>,
    run: RunId,
    session_start: DateTime<Utc>,
    last_bar: u32,
) -> Result<(), StorageError> {
    let last_bar =
        i32::try_from(last_bar).map_err(|_| StorageError::Conflict("last_bar".into()))?;
    let n = sqlx::query(
        "UPDATE desk.run_clock SET session_start = $2, bar = 0, last_bar = $3, updated_at = now()
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND clock_kind = 'wall'
            AND NOT terminal",
    )
    .bind(run.as_uuid())
    .bind(session_start)
    .bind(last_bar)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if n == 1 {
        Ok(())
    } else {
        Err(StorageError::NotFound("run"))
    }
}

/// What the wall-clock driver of a Market run reads after a tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarketTick {
    /// The session minute at `now` (0..=last bar).
    pub bar: u32,
    /// The last bar whose close is known at `now` (`bar - 1`), if any.
    pub closed_bar: Option<u32>,
    pub last_bar: u32,
    pub terminal: bool,
}

/// One tick of a Market run's wall clock (BE-MARKET4): the bar is the minute of the regular
/// session at wall `now` (from the venue calendar's open, `run_clock.session_start`). A decision
/// still pending past its (wall-clock) expiry expires and the run abstains; at the session close a
/// run that never traded abstains. A terminal run ends its clock. Fixture runs are refused: their
/// clock is the simulated session driver's.
pub async fn market_tick(
    pool: &PgPool,
    tenant: TenantId,
    run: RunId,
    now: DateTime<Utc>,
) -> Result<MarketTick, StorageError> {
    tx::with_retry(pool, tenant, move |tx| {
        async move { market_tick_tx(tx, tenant, run, now).await }.boxed()
    })
    .await
}

/// `market_tick` for the account's writer: refused with `Fenced` inside the same transaction
/// unless `epoch` is still the account's writer epoch (R-D 11).
pub async fn market_tick_fenced(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    epoch: i64,
    run: RunId,
    now: DateTime<Utc>,
) -> Result<MarketTick, StorageError> {
    tx::with_retry(pool, tenant, move |tx| {
        async move {
            crate::lease::check(tx, account, epoch).await?;
            market_tick_tx(tx, tenant, run, now).await
        }
        .boxed()
    })
    .await
}

async fn market_tick_tx(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: RunId,
    now: DateTime<Utc>,
) -> Result<MarketTick, StorageError> {
    let clock = read_clock(tx, run, true).await?;
    let s = state_tx(tx, run).await?;
    if clock.clock_kind != ClockKind::Wall || s.fixture.is_some() || s.market_symbol.is_none() {
        return Err(StorageError::Conflict(format!(
            "Run {run} is not a Market run: its clock is not the wall clock."
        )));
    }
    let minutes = (now - clock.session_start).num_minutes();
    let bar = u32::try_from(minutes.max(0))
        .unwrap_or(0)
        .min(clock.last_bar);
    let tick = |terminal: bool, bar: u32| MarketTick {
        bar,
        closed_bar: bar.checked_sub(1),
        last_bar: clock.last_bar,
        terminal,
    };
    if clock.terminal {
        return Ok(tick(true, clock.bar.max(bar)));
    }
    sqlx::query(
        "UPDATE desk.run_clock SET bar = GREATEST(bar, $3), updated_at = now()
          WHERE tenant_id = $1 AND run_id = $2 AND clock_kind = 'wall'",
    )
    .bind(tenant.as_uuid())
    .bind(run.as_uuid())
    .bind(i32::try_from(bar).unwrap_or(0))
    .execute(&mut **tx)
    .await?;
    let mut status = s.status;
    if !status.is_terminal() {
        // A decision nobody approved in time expires on the wall clock (plan §0.3).
        let expired: Option<uuid::Uuid> = sqlx::query_scalar(
            "UPDATE desk.decision SET status = 'expired', decided_at = now()
              WHERE tenant_id = desk.current_tenant() AND run_id = $1
                AND status = 'pending_approval' AND expires_at <= $2
             RETURNING decision_id",
        )
        .bind(run.as_uuid())
        .bind(now)
        .fetch_optional(&mut **tx)
        .await?;
        let untraded = s
            .entry
            .is_none_or(|(state, filled)| filled == 0 && !positions::is_live(state.as_str()));
        let reason = if expired.is_some() {
            Some(("EXPIRED", "The decision expired before approval."))
        } else if bar >= clock.last_bar && untraded {
            Some((
                "SESSION_CLOSED",
                "The regular session closed before any fill.",
            ))
        } else {
            None
        };
        if let Some((code, message)) = reason {
            if untraded {
                crate::decisions::abstain_run_in_tx(tx, tenant, run, code, message).await?;
                status = RunStatus::Abstained;
            }
        }
    }
    if status.is_terminal() {
        sqlx::query(
            "UPDATE desk.run_clock SET terminal = true, awaiting = NULL, updated_at = now()
              WHERE tenant_id = $1 AND run_id = $2 AND NOT terminal",
        )
        .bind(tenant.as_uuid())
        .bind(run.as_uuid())
        .execute(&mut **tx)
        .await?;
    }
    Ok(tick(status.is_terminal(), bar))
}
