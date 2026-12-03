//! Owner: MND-2 (fix wave). Loss circuit breakers of mandates (spec chapter 7, SC-7).
//!
//! - The market timezone is US Eastern and a loss day is a calendar date there. Daily loss starts
//!   again at each midnight; `loss_reset = "session"` names that boundary. Nothing here reads the
//!   wall clock: every comparison is against `at`.
//! - Daily loss is today's realized lot matches and broker fees plus the marked result of the lots
//!   open at `at`, positive for a loss. A mark is never later than the owning run's clock.
//! - Cash flows: mandate equity is its cumulative trading result (realized, marked and fees), so
//!   deposits, withdrawals and capital changes move neither equity nor the high-water mark: the
//!   mark is flow-adjusted. It is the highest result seen at an evaluation or while the mandate was
//!   flat.
//! - A closed trade is everything one run bought, once all of it is sold; it lost when its realized
//!   result less its broker fees is negative. A losing streak at the cooldown count starts a
//!   cooldown that runs to the end of the last loss's day.
//! - Latches: a breach of the daily loss, the drawdown or the cooldown seen at an evaluation blocks
//!   entries from that loss day on. Neither midnight nor a recovery clears it: only [`reset`] does.
//!   A reset clears the breakers it names and evaluates again; one that still breaches keeps its
//!   original latch. The high-water mark is never rebased, so a drawdown reset takes effect only
//!   once the result has recovered or a wider limit is active. A cooldown still breaches until its
//!   day ends. Latches block entries only; protective and reducing orders do not read them.
use crate::connections::gateway_for_account;
use crate::settlement::session;
use crate::tx::Tx;
use crate::StorageError;
use ::ledger::BROKER_FEES;
use chrono::{DateTime, Utc};
use domain::enums::{Environment, GateCode, GatewayKind};
use domain::error::{ApiError, DomainError};
use domain::ids::{AccountId, MandateId, UserId};
use domain::money::fmt2;
use domain::policy::MandatePolicy;
use domain::time::bar_time;
use rust_decimal::Decimal;
use sqlx::Row;
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct LossState {
    pub daily_loss_used: Decimal, // realized today + unrealized on open positions, >= 0 means loss
    pub daily_loss_limit: Decimal, // mandate policy daily_loss
    pub daily_headroom: Decimal,  // max(0, limit - used)
    pub latched: bool,            // daily-loss latch; stays true until reset
    pub latch_reason: Option<String>,
    pub drawdown: Decimal,
    pub drawdown_limit: Decimal,
    pub drawdown_breached: bool, // drawdown latch; stays true until reset
    pub consecutive_losses: u32,
    pub cooldown_active: bool, // cooldown latch; stays true until reset
    /// An open Market lot has no fresh market mark at `at`: its unrealized result is unknown, so
    /// the daily loss cannot be evaluated. Reported (not stored) as a latch with no headroom
    /// until a fresh mark exists; T1 refuses entries while it is set (R3-3, fails closed).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unmarked: bool,
}

/// One loss circuit breaker. The declaration order is the order of every list of them.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Breaker {
    DailyLoss,
    Drawdown,
    ConsecutiveLosses,
}

/// The `desk.mandate_risk_state` row; the default stands for a missing one.
#[derive(Debug, Clone, Default, PartialEq)]
struct RiskState {
    latched_at: Option<DateTime<Utc>>,
    latch_reason: Option<String>,
    drawdown_latched_at: Option<DateTime<Utc>>,
    high_water_mark: Decimal,
    consecutive_losses: i32,
    cooldown_latched_at: Option<DateTime<Utc>>,
}

/// The reason of a loss state that cannot be evaluated for want of a market mark.
pub const UNMARKED_MESSAGE: &str =
    "An open Market position has no fresh market mark: the daily loss cannot be evaluated.";

/// The loss day containing `t`: [start, next reset).
async fn loss_day(
    tx: &mut Tx<'_>,
    t: DateTime<Utc>,
) -> Result<(DateTime<Utc>, DateTime<Utc>), StorageError> {
    Ok(sqlx::query_as(
        "SELECT d AT TIME ZONE 'America/New_York',
                (d + interval '1 day') AT TIME ZONE 'America/New_York'
           FROM (SELECT date_trunc('day', $1::timestamptz AT TIME ZONE 'America/New_York') AS d) x",
    )
    .bind(t)
    .fetch_one(&mut **tx)
    .await?)
}

/// What one run (or a lot without a run) bought.
#[derive(Default)]
struct Trade {
    open_qty: i64,
    result: Decimal,
    closed_at: Option<DateTime<Utc>>,
}

/// The mandate's books as of `at`.
#[derive(Default)]
struct Books {
    realized_today: Decimal,
    fees_today: Decimal,
    realized: Decimal,
    unrealized: Decimal,
    /// Highest cumulative result at a moment without an open position.
    flat_peak: Decimal,
    /// Length of the trailing losing streak and the close of its last trade.
    streak: u32,
    last_loss_at: Option<DateTime<Utc>>,
    /// An open Market lot without a fresh mark (carried at cost here).
    unmarked: bool,
}

/// One booked change: cash result and shares added to or removed from the position.
struct Change {
    at: DateTime<Utc>,
    result: Decimal,
    qty: i64,
}

async fn books(
    tx: &mut Tx<'_>,
    mandate: MandateId,
    at: DateTime<Utc>,
    today: DateTime<Utc>,
) -> Result<Books, StorageError> {
    let lots = sqlx::query(
        "SELECT l.lot_id, l.account_id, l.instrument_id, l.opened_at, l.quantity_initial,
                l.unit_cost_usd, j.run_id, r.fixture, r.run_source, c.clock_kind,
                c.session_start, c.bar
           FROM desk.lot l
           LEFT JOIN desk.journal_transaction j
             ON j.tenant_id = l.tenant_id AND j.account_id = l.account_id AND j.kind = 'entry_fill'
            AND j.source_key IN ('exec:' || l.open_execution_id,
                                 'exec:' || l.open_execution_id || '@' || l.account_id)
           LEFT JOIN desk.workflow_run r ON r.tenant_id = j.tenant_id AND r.run_id = j.run_id
           LEFT JOIN desk.run_clock c ON c.tenant_id = r.tenant_id AND c.run_id = r.run_id
          WHERE l.tenant_id = desk.current_tenant() AND l.mandate_id = $1 AND l.opened_at <= $2
          ORDER BY l.opened_at, l.open_execution_id",
    )
    .bind(mandate.as_uuid())
    .bind(at)
    .fetch_all(&mut **tx)
    .await?;
    let matches: Vec<(Uuid, i64, Decimal, DateTime<Utc>)> = sqlx::query_as(
        "SELECT m.lot_id, m.quantity, m.realized_usd, j.occurred_at
           FROM desk.lot_match m
           JOIN desk.lot l ON l.tenant_id = m.tenant_id AND l.lot_id = m.lot_id
           JOIN desk.journal_transaction j
             ON j.tenant_id = l.tenant_id AND j.account_id = l.account_id AND j.kind = 'exit_fill'
            AND j.source_key IN ('exec:' || m.close_execution_id,
                                 'exec:' || m.close_execution_id || '@' || l.account_id)
          WHERE l.tenant_id = desk.current_tenant() AND l.mandate_id = $1 AND j.occurred_at <= $2",
    )
    .bind(mandate.as_uuid())
    .bind(at)
    .fetch_all(&mut **tx)
    .await?;
    let fees: Vec<(Option<Uuid>, DateTime<Utc>, Decimal)> = sqlx::query_as(
        "SELECT j.run_id, j.occurred_at, p.amount
           FROM desk.posting p JOIN desk.journal_transaction j USING (tenant_id, journal_id)
          WHERE p.tenant_id = desk.current_tenant() AND p.mandate_id = $1
            AND p.ledger_account = $2 AND j.occurred_at <= $3",
    )
    .bind(mandate.as_uuid())
    .bind(BROKER_FEES)
    .bind(at)
    .fetch_all(&mut **tx)
    .await?;

    let mut books = Books::default();
    let mut changes = Vec::new();
    let mut trades: BTreeMap<Uuid, Trade> = BTreeMap::new();
    for lot in lots {
        let lot_id: Uuid = lot.try_get("lot_id")?;
        let run: Option<Uuid> = lot.try_get("run_id")?;
        let initial: i64 = lot.try_get("quantity_initial")?;
        let trade = trades.entry(run.unwrap_or(lot_id)).or_default();
        let mut open = initial;
        changes.push(Change {
            at: lot.try_get("opened_at")?,
            result: Decimal::ZERO,
            qty: initial,
        });
        for &(_, qty, realized, closed_at) in matches.iter().filter(|m| m.0 == lot_id) {
            open -= qty;
            trade.result += realized;
            trade.closed_at = trade.closed_at.max(Some(closed_at));
            books.realized += realized;
            if closed_at >= today {
                books.realized_today += realized;
            }
            changes.push(Change {
                at: closed_at,
                result: realized,
                qty: -qty,
            });
        }
        trade.open_qty += open;
        if open == 0 {
            continue;
        }
        // A Market lot is marked from ingested market data: the newest fresh observation at or
        // before `at` (`market_data::mark`). Without one its result is unknown: flagged, so the
        // limits fail closed (R3-3).
        if lot.try_get::<Option<String>, _>("run_source")?.as_deref() == Some("market") {
            let account = AccountId::from_uuid(lot.try_get("account_id")?);
            let symbol: String = lot.try_get("instrument_id")?;
            match crate::market_data::mark(tx, account, &symbol, at).await? {
                Some(mark) => {
                    let cost: Decimal = lot.try_get("unit_cost_usd")?;
                    books.unrealized += Decimal::from(open) * (mark.price - cost);
                }
                None => books.unmarked = true,
            }
            continue;
        }
        // Without a mark (no run, or a venue that publishes none) the lot is carried at cost.
        let Some(fixture) = lot.try_get::<Option<String>, _>("fixture")? else {
            continue;
        };
        let mut until = at;
        if lot.try_get::<Option<String>, _>("clock_kind")?.as_deref() == Some("simulated") {
            let bar: i32 = lot.try_get("bar")?;
            until = until.min(bar_time(lot.try_get("session_start")?, bar.unsigned_abs()));
        }
        let mark: Option<Decimal> = sqlx::query_scalar(
            "SELECT price_usd FROM desk.mark
              WHERE session_id = $1 AND instrument_id = $2 AND at <= $3
              ORDER BY at DESC LIMIT 1",
        )
        .bind(&session(&fixture)?.session_id)
        .bind(lot.try_get::<String, _>("instrument_id")?)
        .bind(until)
        .fetch_optional(&mut **tx)
        .await?;
        if let Some(mark) = mark {
            let cost: Decimal = lot.try_get("unit_cost_usd")?;
            books.unrealized += Decimal::from(open) * (mark - cost);
        }
    }
    for (run, booked_at, fee) in fees {
        if booked_at >= today {
            books.fees_today += fee;
        }
        books.realized -= fee;
        if let Some(trade) = run.and_then(|r| trades.get_mut(&r)) {
            trade.result -= fee;
        }
        changes.push(Change {
            at: booked_at,
            result: -fee,
            qty: 0,
        });
    }

    changes.sort_by_key(|c| c.at);
    let (mut result, mut held) = (Decimal::ZERO, 0);
    for (i, change) in changes.iter().enumerate() {
        result += change.result;
        held += change.qty;
        let moment_complete = changes.get(i + 1).is_none_or(|next| next.at != change.at);
        if moment_complete && held == 0 {
            books.flat_peak = books.flat_peak.max(result);
        }
    }

    let mut closed: Vec<(DateTime<Utc>, Uuid, Decimal)> = trades
        .iter()
        .filter(|(_, t)| t.open_qty == 0)
        .filter_map(|(key, t)| Some((t.closed_at?, *key, t.result)))
        .collect();
    closed.sort_by_key(|&(closed_at, key, _)| (closed_at, key));
    let losses = closed.iter().rev().take_while(|t| t.2 < Decimal::ZERO);
    books.streak = u32::try_from(losses.count()).unwrap_or(u32::MAX);
    if books.streak > 0 {
        books.last_loss_at = closed.last().map(|t| t.0);
    }
    Ok(books)
}

/// The stored row of the mandate.
async fn load(tx: &mut Tx<'_>, mandate: MandateId) -> Result<RiskState, StorageError> {
    let row = sqlx::query(
        "SELECT latched_at, latch_reason, drawdown_latched_at, high_water_mark, consecutive_losses,
                cooldown_latched_at
           FROM desk.mandate_risk_state
          WHERE tenant_id = desk.current_tenant() AND mandate_id = $1",
    )
    .bind(mandate.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let Some(r) = row else {
        return Ok(RiskState::default());
    };
    Ok(RiskState {
        latched_at: r.try_get("latched_at")?,
        latch_reason: r.try_get("latch_reason")?,
        drawdown_latched_at: r.try_get("drawdown_latched_at")?,
        high_water_mark: r.try_get("high_water_mark")?,
        consecutive_losses: r.try_get("consecutive_losses")?,
        cooldown_latched_at: r.try_get("cooldown_latched_at")?,
    })
}

/// The state at `at`, starting from `stored`, and the row that records it.
async fn evaluate(
    tx: &mut Tx<'_>,
    mandate: MandateId,
    at: DateTime<Utc>,
    stored: &RiskState,
) -> Result<(LossState, RiskState), StorageError> {
    // Limits come from the revision in force; a mandate never activated uses its draft. A live
    // mandate's ceiling is also bounded by the daily loss saved in live-access step 3. With none
    // saved the mandate's own value applies here (a zero would latch a breach on any read);
    // sizing is zero then (`MandateState::bounded_by_live`), so nothing can be entered.
    let (limit, policy): (Decimal, serde_json::Value) = sqlx::query_as(
        "SELECT CASE WHEN m.environment = 'live' AND l.daily_loss_usd IS NOT NULL
                     THEN LEAST(v.daily_loss_usd, l.daily_loss_usd)
                     ELSE v.daily_loss_usd END,
                v.policy
           FROM desk.mandate m
           JOIN desk.mandate_version v
             ON v.tenant_id = m.tenant_id AND v.mandate_id = m.mandate_id
            AND v.revision = COALESCE(m.active_revision, m.current_revision)
           LEFT JOIN desk.live_access l
             ON l.tenant_id = m.tenant_id AND l.account_id = m.account_id
            AND m.environment = 'live'
          WHERE m.tenant_id = desk.current_tenant() AND m.mandate_id = $1",
    )
    .bind(mandate.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("mandate"))?;
    let policy: MandatePolicy = serde_json::from_value(policy)
        .map_err(|e| DomainError::Invalid(format!("stored mandate policy: {e}")))?;
    let (today, tomorrow) = loss_day(tx, at).await?;
    let books = books(tx, mandate, at, today).await?;
    let mut next = stored.clone();
    // A latch is in force from its loss day on.
    let held = |latch: Option<DateTime<Utc>>| latch.is_some_and(|t| t < tomorrow);
    // A new breach is stored unless a latch is already in force; one stored for a later day is
    // moved back to this one.
    let latch = |stored: Option<DateTime<Utc>>, breach: bool| {
        if breach && !held(stored) {
            Some(at)
        } else {
            stored
        }
    };

    let used = books.fees_today - books.realized_today - books.unrealized;
    let breach = used >= limit;
    let latch_reason = if held(stored.latched_at) {
        stored.latch_reason.clone()
    } else {
        breach.then(|| {
            format!(
                "Daily loss {} reached the limit {}.",
                fmt2(used),
                fmt2(limit)
            )
        })
    };
    next.latched_at = latch(stored.latched_at, breach);
    if next.latched_at != stored.latched_at {
        next.latch_reason.clone_from(&latch_reason);
    }

    let equity = books.realized + books.unrealized;
    next.high_water_mark = stored.high_water_mark.max(books.flat_peak).max(equity);
    let drawdown = next.high_water_mark - equity;
    // A zero limit allows no drawdown, but no drawdown is not a breach.
    let too_deep = drawdown > Decimal::ZERO && drawdown >= policy.drawdown_limit;
    next.drawdown_latched_at = latch(stored.drawdown_latched_at, too_deep);

    let count = policy.consecutive_loss_cooldown;
    let mut cooling = false;
    if let Some(last) = books.last_loss_at {
        if count > 0 && books.streak >= count {
            cooling = at < loss_day(tx, last).await?.1;
        }
    }
    next.cooldown_latched_at = latch(stored.cooldown_latched_at, cooling);
    next.consecutive_losses = i32::try_from(books.streak).unwrap_or(i32::MAX);

    // An unmarked Market lot: no headroom and a reported (never stored) latch.
    let latch_reason = if books.unmarked && !held(next.latched_at) {
        Some(UNMARKED_MESSAGE.to_string())
    } else {
        latch_reason
    };
    let state = LossState {
        daily_loss_used: used,
        daily_loss_limit: limit,
        daily_headroom: if books.unmarked {
            Decimal::ZERO
        } else {
            (limit - used).max(Decimal::ZERO)
        },
        latched: held(next.latched_at) || books.unmarked,
        unmarked: books.unmarked,
        latch_reason,
        drawdown,
        drawdown_limit: policy.drawdown_limit,
        drawdown_breached: held(next.drawdown_latched_at),
        consecutive_losses: books.streak,
        cooldown_active: held(next.cooldown_latched_at),
    };
    Ok((state, next))
}

/// Writes the row; `reset_at` and `reset_by` are left to [`reset`].
async fn save(
    tx: &mut Tx<'_>,
    mandate: MandateId,
    row: &RiskState,
    at: DateTime<Utc>,
) -> Result<(), StorageError> {
    sqlx::query(
        "INSERT INTO desk.mandate_risk_state (tenant_id, mandate_id, latched_at, latch_reason,
           drawdown_latched_at, high_water_mark, consecutive_losses, cooldown_latched_at,
           updated_at)
         VALUES (desk.current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8)
         ON CONFLICT (tenant_id, mandate_id) DO UPDATE SET
           latched_at = $2, latch_reason = $3, drawdown_latched_at = $4, high_water_mark = $5,
           consecutive_losses = $6, cooldown_latched_at = $7, updated_at = $8",
    )
    .bind(mandate.as_uuid())
    .bind(row.latched_at)
    .bind(&row.latch_reason)
    .bind(row.drawdown_latched_at)
    .bind(row.high_water_mark)
    .bind(row.consecutive_losses)
    .bind(row.cooldown_latched_at)
    .bind(at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// The mandate's loss state at `at`, recording latches and the high-water mark in
/// `mandate_risk_state` (not in a read-only transaction). The record lasts only if the caller
/// commits. `at` is the run clock time for simulated runs (determinism) and wall time otherwise.
pub async fn loss_state(
    tx: &mut Tx<'_>,
    mandate: MandateId,
    at: DateTime<Utc>,
) -> Result<LossState, StorageError> {
    let stored = load(tx, mandate).await?;
    let (state, next) = evaluate(tx, mandate, at, &stored).await?;
    if next == stored {
        return Ok(state);
    }
    let read_only: bool =
        sqlx::query_scalar("SELECT current_setting('transaction_read_only') = 'on'")
            .fetch_one(&mut **tx)
            .await?;
    if !read_only {
        save(tx, mandate, &next, at).await?;
    }
    Ok(state)
}

/// The time the breakers of `mandate` are read at when the caller's clock says `clock`: never
/// before its latest booked change or latch. A shared paper venue dates fills in wall time while
/// its runs keep a session clock, so an account routed to one is read in wall time. An account
/// cannot route back from it once it has filled there (`connections::switch_routing`).
pub(crate) async fn as_of(
    tx: &mut Tx<'_>,
    mandate: MandateId,
    clock: DateTime<Utc>,
) -> Result<DateTime<Utc>, StorageError> {
    let latest: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT GREATEST(
           (SELECT max(j.occurred_at) FROM desk.posting p
              JOIN desk.journal_transaction j USING (tenant_id, journal_id)
             WHERE p.tenant_id = desk.current_tenant() AND p.mandate_id = $1),
           (SELECT GREATEST(latched_at, drawdown_latched_at, cooldown_latched_at)
              FROM desk.mandate_risk_state
             WHERE tenant_id = desk.current_tenant() AND mandate_id = $1))",
    )
    .bind(mandate.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    let account: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT account_id, environment::text FROM desk.mandate
          WHERE tenant_id = desk.current_tenant() AND mandate_id = $1",
    )
    .bind(mandate.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let mut at = latest.map_or(clock, |latest| latest.max(clock));
    if let Some((account, env)) = account {
        let env: Environment = env.parse()?;
        if env == Environment::Paper
            && gateway_for_account(tx, AccountId::from_uuid(account), env).await?
                != GatewayKind::Simulator
        {
            at = at.max(Utc::now());
        }
    }
    Ok(at)
}

/// The time a reset evaluates at: the clock of the mandate's latest run if that is simulated and
/// `now` otherwise, moved up as [`as_of`] does.
async fn reset_clock(
    tx: &mut Tx<'_>,
    mandate: MandateId,
    now: DateTime<Utc>,
) -> Result<DateTime<Utc>, StorageError> {
    let latest: Option<(String, DateTime<Utc>, i32)> = sqlx::query_as(
        "SELECT c.clock_kind, c.session_start, c.bar
           FROM desk.workflow_run r
           JOIN desk.run_clock c ON c.tenant_id = r.tenant_id AND c.run_id = r.run_id
          WHERE r.tenant_id = desk.current_tenant() AND r.mandate_id = $1
          ORDER BY r.created_at DESC, c.bar DESC LIMIT 1",
    )
    .bind(mandate.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let clock = match latest {
        Some((kind, start, bar)) if kind == "simulated" => bar_time(start, bar.unsigned_abs()),
        _ => now,
    };
    as_of(tx, mandate, clock).await
}

/// #10, graded drawdown throttle: the planned loss sizing and the entry gates use
/// (`decisions::gate_context`), so an amendment cannot widen the stop back past it. The drawdown is read (never
/// recorded) at the run's clock, or without a run as a reset reads it; from half the drawdown limit
/// on, or while an open Market lot has no fresh mark (fails closed), it is half `planned_loss`.
pub(crate) async fn sizing_planned_loss(
    tx: &mut Tx<'_>,
    mandate: MandateId,
    run: Option<domain::ids::RunId>,
    planned_loss: Decimal,
) -> Result<Decimal, StorageError> {
    // A run that is not stored (yet) reads as a reset does.
    let clock = match run {
        Some(run) => match crate::decisions::load_run(tx, run).await {
            Ok(row) => Some(row.now()),
            Err(StorageError::NotFound(_)) => None,
            Err(e) => return Err(e),
        },
        None => None,
    };
    let at = match clock {
        Some(clock) => as_of(tx, mandate, clock).await?,
        // Wall clock only without a stored run: a simulated run must pass `Some(run)` to replay.
        None => reset_clock(tx, mandate, Utc::now()).await?,
    };
    let stored = load(tx, mandate).await?;
    let (state, _) = evaluate(tx, mandate, at, &stored).await?;
    Ok(if state.unmarked {
        planned_loss / Decimal::TWO
    } else {
        risk::sizing::throttled_planned_loss(planned_loss, state.drawdown, state.drawdown_limit)
    })
}

/// #10: open lots at cost and the unfilled part of every working entry of other runs, across
/// every mandate of the account (`decisions::mandate_book` without the mandate filter).
pub(crate) async fn account_exposure(
    tx: &mut Tx<'_>,
    account: AccountId,
    run: domain::ids::RunId,
) -> Result<Decimal, StorageError> {
    let sum: Option<Decimal> = sqlx::query_scalar(
        "SELECT COALESCE((SELECT sum(quantity_open * unit_cost_usd) FROM desk.lot
                           WHERE tenant_id = desk.current_tenant() AND account_id = $1
                             AND quantity_open > 0), 0)
              + COALESCE((SELECT sum((quantity - filled_qty) * COALESCE(limit_usd, stop_usd, 0))
                            FROM desk.order_intent
                           WHERE tenant_id = desk.current_tenant() AND account_id = $1
                             AND kind = 'entry' AND run_id IS DISTINCT FROM $2
                             AND quantity > filled_qty
                             AND state IN ('risk_accepted','ready','submitting','acknowledged',
                                           'partially_filled','cancel_pending','replace_pending',
                                           'submission_unknown')), 0)",
    )
    .bind(account.as_uuid())
    .bind(run.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    Ok(sum.unwrap_or_default())
}

/// Clears the named latches and evaluates again (module documentation), recording `now` and `by`.
/// Returns the breakers latched afterwards. The caller authorises, locks the account and mandate,
/// and commits.
pub(crate) async fn reset(
    tx: &mut Tx<'_>,
    mandate: MandateId,
    breakers: &[Breaker],
    by: UserId,
    now: DateTime<Utc>,
) -> Result<Vec<Breaker>, StorageError> {
    let stored = load(tx, mandate).await?;
    let at = reset_clock(tx, mandate, now).await?;
    let named = |b| breakers.contains(&b);
    let mut cleared = stored.clone();
    if named(Breaker::DailyLoss) {
        (cleared.latched_at, cleared.latch_reason) = (None, None);
    }
    if named(Breaker::Drawdown) {
        cleared.drawdown_latched_at = None;
    }
    if named(Breaker::ConsecutiveLosses) {
        cleared.cooldown_latched_at = None;
    }
    let (_, mut next) = evaluate(tx, mandate, at, &cleared).await?;
    // A breach that still holds keeps its original latch.
    if next.latched_at.is_some() && stored.latched_at.is_some() {
        next.latched_at = stored.latched_at;
        next.latch_reason = stored.latch_reason;
    }
    if next.drawdown_latched_at.is_some() {
        next.drawdown_latched_at = stored.drawdown_latched_at.or(next.drawdown_latched_at);
    }
    if next.cooldown_latched_at.is_some() {
        next.cooldown_latched_at = stored.cooldown_latched_at.or(next.cooldown_latched_at);
    }
    save(tx, mandate, &next, at).await?;
    sqlx::query(
        "UPDATE desk.mandate_risk_state SET reset_at = $2, reset_by = $3
          WHERE tenant_id = desk.current_tenant() AND mandate_id = $1",
    )
    .bind(mandate.as_uuid())
    .bind(now)
    .bind(by.as_uuid())
    .execute(&mut **tx)
    .await?;
    Ok([
        (Breaker::DailyLoss, next.latched_at),
        (Breaker::Drawdown, next.drawdown_latched_at),
        (Breaker::ConsecutiveLosses, next.cooldown_latched_at),
    ]
    .into_iter()
    .filter_map(|(breaker, latch)| latch.map(|_| breaker))
    .collect())
}

/// Sum over the account's active mandates (paused ones included); `None` without one. Amounts and
/// headroom add up, flags are set when any mandate sets them, the streak is the longest one. A
/// read: it records nothing.
pub async fn account_loss_headroom(
    tx: &mut Tx<'_>,
    account: AccountId,
    env: Environment,
    at: DateTime<Utc>,
) -> Result<Option<LossState>, StorageError> {
    let mandates: Vec<Uuid> = sqlx::query_scalar(
        "SELECT mandate_id FROM desk.mandate
          WHERE tenant_id = desk.current_tenant() AND account_id = $1
            AND environment = $2::desk.environment AND active_revision IS NOT NULL
          ORDER BY created_at, mandate_id",
    )
    .bind(account.as_uuid())
    .bind(env.as_str())
    .fetch_all(&mut **tx)
    .await?;
    let mut sum: Option<LossState> = None;
    // Account-level venue fees count once toward the account's daily loss (R4-10).
    let venue_fees = account_fees_today(tx, account, at).await?;
    for mandate in mandates {
        let mandate = MandateId::from_uuid(mandate);
        let stored = load(tx, mandate).await?;
        let read_at = as_of(tx, mandate, at).await?;
        let (one, _) = evaluate(tx, mandate, read_at, &stored).await?;
        let total = sum.get_or_insert_with(LossState::default);
        total.daily_loss_used += one.daily_loss_used;
        total.daily_loss_limit += one.daily_loss_limit;
        total.daily_headroom += one.daily_headroom;
        total.latched |= one.latched;
        total.latch_reason = total.latch_reason.take().or(one.latch_reason);
        total.drawdown += one.drawdown;
        total.drawdown_limit += one.drawdown_limit;
        total.drawdown_breached |= one.drawdown_breached;
        total.consecutive_losses = total.consecutive_losses.max(one.consecutive_losses);
        total.cooldown_active |= one.cooldown_active;
        total.unmarked |= one.unmarked;
    }
    if let Some(total) = sum.as_mut().filter(|_| !venue_fees.is_zero()) {
        total.daily_loss_used += venue_fees;
        total.daily_headroom = if total.unmarked {
            Decimal::ZERO
        } else {
            (total.daily_loss_limit - total.daily_loss_used).max(Decimal::ZERO)
        };
    }
    // A live account has one daily ceiling (live-access step 3), shared by all its mandates: the
    // limit is that ceiling, not the sum of the mandates' bounded copies of it (R4-1).
    if let (Some(total), Environment::Live) = (sum.as_mut(), env) {
        if let Some(ceiling) = live_ceilings(tx, account).await?.map(|l| l.daily_loss) {
            total.daily_loss_limit = total.daily_loss_limit.min(ceiling);
            total.daily_headroom = if total.unmarked {
                Decimal::ZERO
            } else {
                (total.daily_loss_limit - total.daily_loss_used).max(Decimal::ZERO)
            };
        }
    }
    Ok(sum)
}

/// The limits saved in live-access step 3 of a live account, if any.
async fn live_ceilings(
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

/// Broker fees of `account` booked on the loss day of `at` (up to `at`) that belong to no mandate:
/// account-level venue fees (`venue_fee:<account>:<activity>` journals, negative for a rebate) and
/// their reversals. Mandate books never see them, so the account's daily loss adds them (R4-10).
pub async fn account_fees_today(
    tx: &mut Tx<'_>,
    account: AccountId,
    at: DateTime<Utc>,
) -> Result<Decimal, StorageError> {
    let (today, _) = loss_day(tx, at).await?;
    let fees: Option<Decimal> = sqlx::query_scalar(
        "SELECT sum(p.amount)
           FROM desk.posting p JOIN desk.journal_transaction j USING (tenant_id, journal_id)
          WHERE p.tenant_id = desk.current_tenant() AND j.account_id = $1
            AND p.ledger_account = $2 AND p.mandate_id IS NULL
            AND j.occurred_at >= $3 AND j.occurred_at <= $4",
    )
    .bind(account.as_uuid())
    .bind(BROKER_FEES)
    .bind(today)
    .bind(at)
    .fetch_one(&mut **tx)
    .await?;
    Ok(fees.unwrap_or_default())
}

/// What the live account has committed against its live allocation: the remaining amount of
/// every held reservation plus the cost basis of every open lot, across all its mandates.
pub async fn live_committed(tx: &mut Tx<'_>, account: AccountId) -> Result<Decimal, StorageError> {
    let committed: Option<Decimal> = sqlx::query_scalar(
        "SELECT COALESCE((SELECT sum(remaining_usd) FROM desk.risk_reservation
                           WHERE tenant_id = desk.current_tenant() AND account_id = $1
                             AND environment = 'live' AND state = 'held'), 0)
              + COALESCE((SELECT sum(quantity_open * unit_cost_usd) FROM desk.lot
                           WHERE tenant_id = desk.current_tenant() AND account_id = $1
                             AND environment = 'live' AND quantity_open > 0), 0)",
    )
    .bind(account.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    Ok(committed.unwrap_or_default())
}

/// The live account's daily loss at `at` across all its mandates (active or not): realized
/// today, broker fees today and the marked result of open lots, positive for a loss; and whether
/// an open Market lot had no fresh mark.
pub async fn live_daily_loss(
    tx: &mut Tx<'_>,
    account: AccountId,
    at: DateTime<Utc>,
) -> Result<(Decimal, bool), StorageError> {
    let mandates: Vec<Uuid> = sqlx::query_scalar(
        "SELECT mandate_id FROM desk.mandate
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND environment = 'live'
          ORDER BY created_at, mandate_id",
    )
    .bind(account.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    let (today, _) = loss_day(tx, at).await?;
    let (mut used, mut unmarked) = (account_fees_today(tx, account, at).await?, false);
    for mandate in mandates {
        let b = books(tx, MandateId::from_uuid(mandate), at, today).await?;
        used += b.fees_today - b.realized_today - b.unrealized;
        unmarked |= b.unmarked;
    }
    Ok((used, unmarked))
}

/// Whether an open Market lot of `mandate` has no fresh market mark at `at` (R3-3). T1 refuses a
/// Market entry while it holds, whatever the guards say: the loss limits cannot be evaluated.
pub async fn unmarked_market_lots(
    tx: &mut Tx<'_>,
    mandate: MandateId,
    at: DateTime<Utc>,
) -> Result<bool, StorageError> {
    let (today, _) = loss_day(tx, at).await?;
    Ok(books(tx, mandate, at, today).await?.unmarked)
}

/// R1-3 / R4-1: the live limits are account-level. Refuses a live entry (at T1, under the
/// admission lock) unless
/// * live-access step 3 is saved (`LIVE_DISABLED` otherwise),
/// * what the account has committed plus `cash_reservation` stays within the live allocation
///   (`INSUFFICIENT_CAPITAL`),
/// * every open Market lot has a fresh mark, and the account's daily loss plus the entry's
///   `planned_loss` stays below the live daily ceiling (`DAILY_LOSS_LATCHED`).
///
/// `at` is wall clock.
pub async fn check_live_account(
    tx: &mut Tx<'_>,
    account: AccountId,
    cash_reservation: Decimal,
    planned_loss: Decimal,
    at: DateTime<Utc>,
) -> Result<(), StorageError> {
    let Some(limits) = live_ceilings(tx, account).await? else {
        return Err(crate::live_access::refused(
            domain::live::LiveRefusal::NoLimits,
        ));
    };
    let committed = live_committed(tx, account).await?;
    if committed + cash_reservation > limits.capital {
        let gate = GateCode::InsufficientCapital;
        return Err(StorageError::Api(ApiError::policy(
            gate,
            gate.message(Some(cash_reservation), None),
        )));
    }
    let (used, unmarked) = live_daily_loss(tx, account, at).await?;
    if unmarked {
        return Err(StorageError::Api(ApiError::policy(
            GateCode::DailyLossLatched,
            UNMARKED_MESSAGE.to_string(),
        )));
    }
    if used + planned_loss > limits.daily_loss {
        return Err(StorageError::Api(ApiError::policy(
            GateCode::DailyLossLatched,
            format!(
                "Live daily loss {} plus this entry's planned loss {} would exceed the live ceiling {}.",
                fmt2(used),
                fmt2(planned_loss),
                fmt2(limits.daily_loss)
            ),
        )));
    }
    Ok(())
}
