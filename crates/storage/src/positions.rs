//! Owner: task B1. Position episodes, the deterministic supervisor's orders, tape events and
//! reconciliation breaks shared by dispatch, booking and the reconciler.
use crate::trace::{self, NewEvent};
use crate::tx::{self, Tx};
use crate::StorageError;
use brokers::capabilities_for;
use chrono::{DateTime, Utc};
use domain::enums::{Environment, RunStatus};
use domain::events::{EventType, TapeDisplay};
use domain::fixture::{SessionFixture, TapeTemplate};
use domain::ids::{AccountId, DecisionId, IntentId, MandateId, RunId, TenantId};
use domain::money::fmt2;
use domain::policy::MandatePolicy;
use domain::proposal::ExitPolicy;
use domain::time::bar_time;
use execution::{plan_protection, protective_stop, ProtectionCommand, ProtectiveStop};
use futures::FutureExt;
use rust_decimal::Decimal;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// Protective commands the venue may refuse per run: the first one and a single retry.
const MAX_PROTECTION_REJECTIONS: i64 = 2;

/// Seconds shares may stay without a venue-confirmed stop, after a protective command that never
/// reached the venue, before the critical `uncovered_quantity` break opens.
const STALE_PROTECTION_SECS: i64 = 30;

/// R-A 1: how often a scale-out exit is offered to the venue in all: a scale-out that ended with
/// nothing sold (refused, cancelled or expired) is due again at a later bar close until this many
/// orders have been tried, so a venue that refuses it for good is not asked at every close.
const MAX_SCALE_OUT_ATTEMPTS: i64 = 3;

/// States in which an order can still trade.
pub(crate) const LIVE_STATES: &str =
    "('risk_accepted','ready','submitting','acknowledged','partially_filled','cancel_pending','replace_pending','submission_unknown')";

pub(crate) fn is_live(state: &str) -> bool {
    !matches!(state, "filled" | "rejected" | "expired" | "canceled")
}

/// The committed fixture sessions, embedded so booking needs no filesystem access.
pub fn session(fixture: &str) -> Result<&'static SessionFixture, StorageError> {
    crate::settlement::session(fixture)
}

/// What booking, dispatch and supervision need to know about a run.
#[derive(Debug, Clone)]
pub(crate) struct RunRef {
    pub run: RunId,
    pub account: AccountId,
    pub env: Environment,
    pub mandate: MandateId,
    /// `None` for a Market run (0015), which has no fixture session.
    pub fixture: Option<String>,
    /// The symbol and market connection of a Market run.
    pub market: Option<(String, Uuid)>,
    pub full_team: bool,
    pub status: RunStatus,
    pub bar: u32,
    /// The last bar of the run's session (23 on a fixture session, 389 on a full Market day).
    pub last_bar: u32,
    pub session_start: DateTime<Utc>,
    pub simulated: bool,
}

impl RunRef {
    /// Event time at `bar`: simulated time for fixture runs.
    pub fn time_at(&self, bar: u32) -> DateTime<Utc> {
        if self.simulated {
            bar_time(self.session_start, bar)
        } else if self.market.is_some() && self.fixture.is_none() {
            // A Market run's bar is a session minute: its close is known at the bar's end.
            bar_time(self.session_start, bar + 1)
        } else {
            Utc::now()
        }
    }

    pub fn now(&self) -> DateTime<Utc> {
        self.time_at(self.bar)
    }

    pub fn bar_of(&self, at: DateTime<Utc>) -> u32 {
        let last = if self.simulated { 23 } else { 389 };
        (at - self.session_start).num_minutes().clamp(0, last) as u32
    }

    /// A Market run: no fixture, a market symbol, the wall clock.
    pub fn is_market(&self) -> bool {
        self.fixture.is_none() && self.market.is_some() && !self.simulated
    }

    /// The fixture session of a fixture run; a Market run is refused precisely.
    pub fn session(&self) -> Result<&'static SessionFixture, StorageError> {
        session(&crate::research::require_fixture(
            self.fixture.clone(),
            self.run,
        )?)
    }
}

pub(crate) async fn load_run(tx: &mut Tx<'_>, run: RunId) -> Result<RunRef, StorageError> {
    let r = sqlx::query(
        "SELECT r.account_id, r.environment::text AS env, r.mandate_id, r.fixture, r.variant, r.status,
                r.market_symbol, r.market_connection_id, c.bar, c.last_bar, c.session_start, c.clock_kind
           FROM desk.workflow_run r JOIN desk.run_clock c USING (tenant_id, run_id)
          WHERE r.tenant_id = desk.current_tenant() AND r.run_id = $1",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("run"))?;
    Ok(RunRef {
        run,
        account: AccountId::from_uuid(r.try_get("account_id")?),
        env: r.try_get::<String, _>("env")?.parse()?,
        mandate: MandateId::from_uuid(r.try_get("mandate_id")?),
        fixture: r.try_get("fixture")?,
        market: match (
            r.try_get::<Option<String>, _>("market_symbol")?,
            r.try_get::<Option<Uuid>, _>("market_connection_id")?,
        ) {
            (Some(symbol), Some(connection)) => Some((symbol, connection)),
            _ => None,
        },
        full_team: r.try_get::<String, _>("variant")? == "full_team",
        status: r.try_get::<String, _>("status")?.parse()?,
        bar: r.try_get::<i32, _>("bar")?.unsigned_abs(),
        last_bar: r.try_get::<i32, _>("last_bar")?.unsigned_abs(),
        session_start: r.try_get("session_start")?,
        simulated: r.try_get::<String, _>("clock_kind")? == "simulated",
    })
}

/// A trace event produced by the account service.
pub(crate) struct Fact<'a> {
    pub producer: &'a str,
    pub key: String,
    pub event_type: EventType,
    pub at: DateTime<Utc>,
    pub decision: Option<Uuid>,
    pub summary: String,
    pub payload: Value,
    /// Present exactly for candle-tape events.
    pub display: Option<TapeDisplay>,
}

pub(crate) async fn emit(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: &RunRef,
    fact: Fact<'_>,
) -> Result<(), StorageError> {
    let tape = fact.display.is_some();
    trace::append(
        tx,
        tenant,
        NewEvent {
            run_id: run.run,
            account_id: run.account,
            environment: run.env,
            decision_id: fact.decision.map(DecisionId::from_uuid),
            event_type: fact.event_type,
            producer: fact.producer.into(),
            producer_key: fact.key,
            occurred_at: fact.at,
            parent_event_ids: Vec::new(),
            causation_id: None,
            strategy_version: None,
            evidence_refs: Vec::new(),
            summary: fact.summary.chars().take(400).collect(),
            payload: fact.payload,
            display: fact.display,
            tape,
        },
    )
    .await?;
    Ok(())
}

/// Renders a `gateway_tape_templates` entry. `values` fill the `{placeholders}`.
pub(crate) fn tape(
    run: &RunRef,
    name: &str,
    bar: u32,
    values: &[(&str, String)],
    qty: i64,
    price: Decimal,
) -> Result<TapeDisplay, StorageError> {
    let t: TapeTemplate = if run.is_market() {
        crate::market_tape::template(name).ok_or(StorageError::NotFound("tape template"))?
    } else {
        let entry = run
            .session()?
            .gateway_tape_templates
            .get(name)
            .or_else(|| {
                session("earnings-session")
                    .ok()
                    .and_then(|f| f.gateway_tape_templates.get(name))
            })
            .cloned()
            .ok_or(StorageError::NotFound("tape template"))?;
        serde_json::from_value(entry)
            .map_err(|e| StorageError::Conflict(format!("tape template {name}: {e}")))?
    };
    let detail = values.iter().fold(t.detail, |d, (key, value)| {
        d.replace(&format!("{{{key}}}"), value)
    });
    Ok(TapeDisplay {
        bar,
        role: t.role,
        kind: t.kind,
        title: t.title,
        detail,
        qty,
        price,
    })
}

pub(crate) fn dollars(amount: Decimal) -> String {
    format!("${}", fmt2(amount))
}

/// Opens a break unless one with the same kind and reference is already open.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn open_break(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    kind: &str,
    severity: &str,
    reference: &str,
    details: Value,
) -> Result<bool, StorageError> {
    let mut details = details;
    details["ref"] = json!(reference);
    let break_id = Uuid::new_v4();
    let opened = sqlx::query(
        "INSERT INTO desk.reconciliation_break
           (tenant_id, break_id, account_id, environment, kind, severity, details)
         SELECT $1,$2,$3,$4::desk.environment,$5,$6,$7
          WHERE NOT EXISTS (SELECT 1 FROM desk.reconciliation_break
                 WHERE tenant_id = $1 AND account_id = $3 AND status = 'open' AND kind = $5
                   AND details->>'ref' = $8)",
    )
    .bind(tenant.as_uuid())
    .bind(break_id)
    .bind(account.as_uuid())
    .bind(env.as_str())
    .bind(kind)
    .bind(severity)
    .bind(&details)
    .bind(reference)
    .execute(&mut **tx)
    .await?
    .rows_affected()
        > 0;
    if opened && severity == "critical" {
        // The paging stand-in: alerting watches for `page = "operator"`.
        tracing::error!(page = "operator", kind, %account, %break_id, reference,
            "critical reconciliation break opened");
    } else if opened {
        tracing::warn!(%account, kind, severity, reference, "reconciliation break opened");
    }
    Ok(opened)
}

pub(crate) async fn resolve_break(
    tx: &mut Tx<'_>,
    account: AccountId,
    kind: &str,
    reference: &str,
    disposition: &str,
) -> Result<(), StorageError> {
    sqlx::query(
        "UPDATE desk.reconciliation_break
            SET status = 'resolved', disposition = $4, resolved_at = clock_timestamp()
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND status = 'open'
            AND kind = $2 AND details->>'ref' = $3",
    )
    .bind(account.as_uuid())
    .bind(kind)
    .bind(reference)
    .bind(disposition)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(crate) async fn set_status(
    tx: &mut Tx<'_>,
    run: RunId,
    status: RunStatus,
) -> Result<(), StorageError> {
    sqlx::query(
        "UPDATE desk.workflow_run SET status = $2, updated_at = now()
          WHERE tenant_id = desk.current_tenant() AND run_id = $1",
    )
    .bind(run.as_uuid())
    .bind(status.as_str())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Research jobs exist only for the full team: other variants have no monitor or reviewer.
async fn enqueue(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: &RunRef,
    kind: &str,
    dedupe: &str,
) -> Result<(), StorageError> {
    if !run.full_team {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO desk.research_job (tenant_id, run_id, kind, dedupe_key)
         VALUES ($1,$2,$3,$4) ON CONFLICT (tenant_id, run_id, kind, dedupe_key) DO NOTHING",
    )
    .bind(tenant.as_uuid())
    .bind(run.run.as_uuid())
    .bind(kind)
    .bind(dedupe)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[derive(Debug, Clone)]
pub(crate) struct Episode {
    pub id: Uuid,
    pub instrument: String,
    pub exit_policy: Value,
    pub held: i64,
    pub scale_out_done: bool,
    pub closed: bool,
}

pub(crate) async fn load_episode(
    tx: &mut Tx<'_>,
    run: RunId,
) -> Result<Option<Episode>, StorageError> {
    let row = sqlx::query(
        "SELECT episode_id, instrument_id, exit_policy, held_qty, scale_out_done, state
           FROM desk.position_episode
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 FOR UPDATE",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    row.map(|r| {
        Ok(Episode {
            id: r.try_get("episode_id")?,
            instrument: r.try_get("instrument_id")?,
            exit_policy: r.try_get("exit_policy")?,
            held: r.try_get("held_qty")?,
            scale_out_done: r.try_get("scale_out_done")?,
            closed: r.try_get::<String, _>("state")? == "closed",
        })
    })
    .transpose()
}

#[derive(Debug, Clone)]
pub(crate) struct Live {
    pub intent: Uuid,
    pub kind: String,
    pub state: String,
    pub leaves: i64,
    /// The venue's own status word as last stored (`order_intent.native_status`).
    pub native: Option<String>,
}

impl Live {
    /// The venue has ended this order (its lookup said so) though the desk still holds it open
    /// until a late fill is booked: nothing of it works at the venue any more.
    pub(crate) fn venue_ended(&self) -> bool {
        self.native.as_deref().is_some_and(|n| {
            matches!(
                n.to_ascii_lowercase().as_str(),
                "canceled" | "cancelled" | "expired" | "rejected" | "done_for_day"
            )
        })
    }
}

/// The orders of a run that can still trade, oldest first.
pub(crate) async fn live_orders(tx: &mut Tx<'_>, run: RunId) -> Result<Vec<Live>, StorageError> {
    let rows: Vec<(Uuid, String, String, i64, Option<String>)> = sqlx::query_as(&format!(
        "SELECT intent_id, kind, state, leaves_qty, native_status FROM desk.order_intent
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND state IN {LIVE_STATES}
          ORDER BY created_at, intent_id FOR UPDATE"
    ))
    .bind(run.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(intent, kind, state, leaves, native)| Live {
            intent,
            kind,
            state,
            leaves,
            native,
        })
        .collect())
}

/// R-A 1: the buys of `account` on a real venue, of any run but `run`, that are or may be working
/// there (not just queued, and not ended at the venue) on the venue symbol of `instrument`, as
/// `(intent, state)`, oldest first. A real venue refuses a sell on that symbol as a wash trade
/// while any of them works.
///
/// m5: the venue symbol of each instrument is the one the connection's desk -> venue symbol map
/// sends it under ([`crate::reconcile::venue_symbol`]: `SYN:KITE -> SLB` and a plain `SLB` are
/// the same venue symbol; two instruments that only share a ticker suffix but map to different
/// venue symbols are not). A map that cannot be read falls back to the bare ticker, so that a
/// broken connection row never aborts the supervisor or dispatch (stops and exits go on).
pub(crate) async fn other_working_buys(
    tx: &mut Tx<'_>,
    account: AccountId,
    run: RunId,
    instrument: &str,
) -> Result<Vec<(Uuid, String)>, StorageError> {
    let rows: Vec<(Uuid, String, String, String)> = sqlx::query_as(
        "SELECT intent_id, state, instrument_id, environment::text FROM desk.order_intent
          WHERE tenant_id = desk.current_tenant() AND account_id = $1
            AND run_id IS DISTINCT FROM $2 AND side = 'buy' AND gateway <> 'simulator'
            AND state IN ('submitting','acknowledged','partially_filled','cancel_pending',
                          'replace_pending','submission_unknown')
            AND lower(COALESCE(native_status, '')) NOT IN
                ('canceled','cancelled','expired','rejected','done_for_day')
          ORDER BY created_at, intent_id",
    )
    .bind(account.as_uuid())
    .bind(run.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    let Some(env) = rows.first().map(|r| r.3.clone()) else {
        return Ok(Vec::new());
    };
    let map = match env.parse::<domain::enums::Environment>() {
        Ok(env) => crate::connections::alpaca_symbol_map(tx, account, env)
            .await
            .ok(),
        Err(_) => None,
    };
    let bare = |i: &str| i.rsplit(':').next().unwrap_or(i).to_owned();
    let venue = |i: &str| match &map {
        Some(map) => crate::reconcile::venue_symbol(map, i),
        None => bare(i),
    };
    let wanted = venue(instrument);
    Ok(rows
        .into_iter()
        .filter(|(_, _, other, _)| venue(other) == wanted)
        .map(|(intent, state, _, _)| (intent, state))
        .collect())
}

/// m5: the entry of another run was cancelled so that `seller` can sell on the same venue symbol.
/// The reason is written to the trace of the run that owns the cancelled entry, once per order
/// (the cancel itself is queued again on every pass until the order is gone). No tape row.
///
/// The note never costs the seller its pass: it is written under a savepoint, and a run that
/// cannot be read or a trace that cannot be written is logged and skipped. The cancel stays.
async fn note_cancelled_for_sell(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    intent: Uuid,
    seller: RunId,
    instrument: &str,
) -> Result<(), StorageError> {
    use sqlx::Acquire;
    let mut savepoint = tx.begin().await?;
    match cancelled_for_sell(&mut savepoint, tenant, intent, seller, instrument).await {
        Ok(()) => savepoint.commit().await?,
        Err(e) => {
            savepoint.rollback().await?;
            tracing::warn!(%intent, %seller, error = %e,
                "another run's entry was cancelled for a sell; the reason could not be traced");
        }
    }
    Ok(())
}

async fn cancelled_for_sell(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    intent: Uuid,
    seller: RunId,
    instrument: &str,
) -> Result<(), StorageError> {
    let owner: Option<Uuid> = sqlx::query_scalar(
        "SELECT run_id FROM desk.order_intent
          WHERE tenant_id = desk.current_tenant() AND intent_id = $1",
    )
    .bind(intent)
    .fetch_optional(&mut **tx)
    .await?
    .flatten();
    let Some(owner) = owner else {
        return Ok(());
    };
    let other = load_run(tx, RunId::from_uuid(owner)).await?;
    emit(
        tx,
        tenant,
        &other,
        Fact {
            producer: "account.supervisor",
            key: format!("entry.cancelled_for_sell:{intent}"),
            event_type: EventType::OrderCancelRequested,
            at: other.now(),
            decision: None,
            summary: format!(
                "The entry was cancelled: another run of this account is selling {instrument} \
                 on the same venue symbol, and the venue refuses that sell while a buy works."
            ),
            payload: json!({ "intent_id": intent, "reason": "other_run_sell",
                             "selling_run_id": seller, "selling_instrument_id": instrument }),
            display: None,
        },
    )
    .await
}

fn is_exit(kind: &str) -> bool {
    matches!(kind, "exit" | "flatten")
}

pub(crate) fn pending_exit(live: &[Live]) -> i64 {
    live.iter()
        .filter(|o| is_exit(&o.kind))
        .map(|o| o.leaves)
        .sum()
}

/// Queues (or re-queues) a command. A re-queued command takes a new sequence number so that it is
/// dispatched after everything queued before it.
pub(crate) async fn queue(
    tx: &mut Tx<'_>,
    intent: Uuid,
    event_type: &str,
) -> Result<(), StorageError> {
    sqlx::query(
        "INSERT INTO desk.outbox (tenant_id, account_id, environment, intent_id, event_type)
         SELECT tenant_id, account_id, environment, intent_id, $2 FROM desk.order_intent
          WHERE tenant_id = desk.current_tenant() AND intent_id = $1
         ON CONFLICT (tenant_id, account_id, environment, intent_id, event_type) DO UPDATE
           SET published_at = NULL, lease_owner = NULL, lease_epoch = NULL,
               lease_expires_at = NULL, seq = DEFAULT",
    )
    .bind(intent)
    .bind(event_type)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Asks the venue to cancel a working order.
pub(crate) async fn cancel_order(tx: &mut Tx<'_>, intent: Uuid) -> Result<(), StorageError> {
    sqlx::query(
        "UPDATE desk.order_intent SET state = 'cancel_pending', updated_at = now()
          WHERE tenant_id = desk.current_tenant() AND intent_id = $1
            AND state IN ('risk_accepted','ready','acknowledged','partially_filled')",
    )
    .bind(intent)
    .execute(&mut **tx)
    .await?;
    queue(tx, intent, "cancel.requested").await
}

/// The time in force of a protective stop: good-till-cancelled for a Market position on a venue
/// that offers it, so that a missed flatten before the close still leaves the position protected
/// overnight (lead decision on R3-2 / R2-11). Fixture runs and every other order stay `day`.
async fn stop_time_in_force(tx: &mut Tx<'_>, run: &RunRef) -> Result<&'static str, StorageError> {
    if !run.is_market() {
        return Ok("day");
    }
    let gateway: Option<String> = sqlx::query_scalar(
        "SELECT gateway FROM desk.order_intent
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND kind = 'entry'
            AND filled_qty > 0
          ORDER BY created_at LIMIT 1",
    )
    .bind(run.run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let Some(gateway) = gateway else {
        return Ok("day");
    };
    let venue = capabilities_for(gateway.parse()?, run.env);
    Ok(if venue.time_in_force.iter().any(|t| t == "gtc") {
        "gtc"
    } else {
        "day"
    })
}

/// A new sell order that reduces the position opened by the run's entry. Its intent expiry is
/// wall clock: 24 hours, except a protective stop of an overnight run (design 6), which must never
/// read as expired while the position may still be held: `2 * time_stop_session + 8` days (10
/// sessions when unknown).
/// shortcut: a calendar-free bound that always covers the last allowed session plus one day (10
/// sessions span at most 16 calendar days); compute it from `desk.market_session` if the stored
/// calendar ever reaches the whole hold (ingest stores 7 days ahead today).
pub(crate) async fn insert_reducing(
    tx: &mut Tx<'_>,
    run: &RunRef,
    kind: &str,
    quantity: i64,
    stop: Option<ProtectiveStop>,
) -> Result<Uuid, StorageError> {
    let intent = Uuid::new_v4();
    let order_type = if stop.is_some() { "stop" } else { "market" };
    let time_in_force = if stop.is_some() {
        stop_time_in_force(tx, run).await?
    } else {
        "day"
    };
    let inserted = sqlx::query(
        "INSERT INTO desk.order_intent
           (tenant_id, account_id, environment, intent_id, client_order_id, kind, side, order_type,
            mandate_id, run_id, decision_id, parent_intent_id, decision_digest, strategy_digest,
            instrument_id, quantity, stop_usd, fee_cap_usd, expires_at, state, leaves_qty, gateway,
            limit_usd, time_in_force)
         SELECT tenant_id, account_id, environment, $2, $3, $4, 'sell', $5,
                mandate_id, run_id, decision_id, intent_id, decision_digest, strategy_digest,
                instrument_id, $6, $7, 0,
                clock_timestamp() + CASE WHEN $10 AND EXISTS (
                    SELECT 1 FROM desk.workflow_run w
                     WHERE w.tenant_id = desk.current_tenant() AND w.run_id = $1 AND w.hold_overnight)
                  THEN make_interval(days => 2 * COALESCE((
                    SELECT (e.exit_policy->>'time_stop_session')::int FROM desk.position_episode e
                     WHERE e.tenant_id = desk.current_tenant() AND e.run_id = $1), 10) + 8)
                  ELSE interval '24 hours' END,
                'ready', $6, gateway, $8::numeric, $9
           FROM desk.order_intent
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND kind = 'entry' AND filled_qty > 0
          ORDER BY created_at LIMIT 1",
    )
    .bind(run.run.as_uuid())
    .bind(intent)
    .bind(format!("desk-{}", intent.simple()))
    .bind(kind)
    .bind(order_type)
    .bind(quantity)
    .bind(stop.map(|s| s.trigger))
    .bind(stop.and_then(|s| s.limit))
    .bind(time_in_force)
    .bind(stop.is_some())
    .execute(&mut **tx)
    .await?;
    if inserted.rows_affected() != 1 {
        return Err(StorageError::NotFound("filled entry order"));
    }
    queue(tx, intent, &format!("{kind}.ready")).await?;
    Ok(intent)
}

/// The protective stop the run's pinned mandate policy asks for, as far as the venue of the
/// position can express it. A policy the venue cannot honour is refused before entry; shares that
/// are held anyway are paged and covered by the plain native stop, never left without one.
async fn protective_order(
    tx: &mut Tx<'_>,
    run: &RunRef,
    trigger: Decimal,
) -> Result<ProtectiveStop, StorageError> {
    let row: Option<(Value, String)> = sqlx::query_as(
        "SELECT v.policy, i.gateway
           FROM desk.workflow_run r
           JOIN desk.mandate_version v ON v.tenant_id = r.tenant_id
                AND v.mandate_id = r.mandate_id AND v.revision = r.mandate_revision
           JOIN desk.order_intent i ON i.tenant_id = r.tenant_id AND i.run_id = r.run_id
          WHERE r.tenant_id = desk.current_tenant() AND r.run_id = $1
            AND i.kind = 'entry' AND i.filled_qty > 0
          ORDER BY i.created_at LIMIT 1",
    )
    .bind(run.run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let plain = ProtectiveStop {
        trigger,
        limit: None,
    };
    let Some((policy, gateway)) = row else {
        return Ok(plain);
    };
    let venue = capabilities_for(gateway.parse()?, run.env);
    let support = crate::decisions::stop_support(&venue);
    let wanted = serde_json::from_value::<MandatePolicy>(policy)
        .map_err(|_| "the pinned mandate policy cannot be read")
        .and_then(|p| protective_stop(&p, support, trigger));
    Ok(wanted.unwrap_or_else(|reason| {
        tracing::error!(page = "execution", run = %run.run, reason,
            "stop policy not honoured: placing the plain native stop");
        plain
    }))
}

/// SQL: the attempt `a` (of a stop `i`) was a `wash_trade` refusal that this run's own entry buy
/// caused: the entry was working when the attempt started, or ended only after it. A refusal
/// caused by anything else (another run's entry, a foreign order) is a refusal like any other.
///
/// M2: real venues only (`i.gateway <> 'simulator'`). The test compares wall-clock stamps of the
/// database, so on the simulator it is never true and a refusal counts as it always did.
const OWN_ENTRY_WASH: &str = "(i.gateway <> 'simulator'
            AND COALESCE(a.native_status, '') LIKE '%wash_trade%'
            AND EXISTS (SELECT 1 FROM desk.order_intent e
                 WHERE e.tenant_id = i.tenant_id AND e.run_id = i.run_id AND e.kind = 'entry'
                   AND e.created_at <= a.started_at
                   AND (e.state IN ('submitting','acknowledged','partially_filled','cancel_pending',
                                    'replace_pending','submission_unknown')
                        OR e.updated_at >= a.started_at)))";

/// Business rejections only: a command refused locally (`local:`) or by a transient venue error
/// (`transient:`) does not use up the retry, and neither does a `wash_trade` refusal that the
/// run's own entry buy caused (the venue refuses a stop while that entry is still working: not a
/// verdict on the stop). A `wash_trade` refusal with any other cause counts. On a real venue only
/// refusals since the latest buy fill count: new shares earn a new budget, so protection is
/// never disabled for good for shares that are still held.
///
/// M2: that window compares `dispatch_attempt.started_at` with `execution.received_at`, both
/// wall-clock stamps of the database (also for simulator fills), so it applies to real venues
/// only. On the simulator every business refusal of the run counts, as before: a pure count of
/// stored rows, the same in every replay.
async fn protection_rejections(tx: &mut Tx<'_>, run: RunId) -> Result<i64, StorageError> {
    Ok(sqlx::query_scalar(&format!(
        "SELECT count(*) FROM desk.dispatch_attempt a
           JOIN desk.order_intent i USING (tenant_id, account_id, environment, intent_id)
          WHERE i.tenant_id = desk.current_tenant() AND i.run_id = $1 AND i.kind = 'protective'
            AND a.event_type IN ('protective.ready','replace.requested') AND a.outcome = 'rejected'
            AND COALESCE(a.native_status, '') NOT LIKE 'local:%'
            AND COALESCE(a.native_status, '') NOT LIKE 'transient:%'
            AND NOT {OWN_ENTRY_WASH}
            AND (i.gateway = 'simulator'
                 OR a.started_at > COALESCE((SELECT max(x.received_at) FROM desk.execution x
                      JOIN desk.order_intent b
                        USING (tenant_id, account_id, environment, intent_id)
                     WHERE b.tenant_id = i.tenant_id AND b.run_id = i.run_id AND x.side = 'buy'),
                     '-infinity'::timestamptz))"
    ))
    .bind(run.as_uuid())
    .fetch_one(&mut **tx)
    .await?)
}

/// The venue refused a stop of this run as a wash trade that its own entry caused and the entry
/// buy is still working: the stop is placed again as soon as the entry is filled, cancelled or
/// expired.
async fn wash_trade_pending(tx: &mut Tx<'_>, run: RunId) -> Result<bool, StorageError> {
    Ok(sqlx::query_scalar(&format!(
        "SELECT EXISTS (SELECT 1 FROM desk.dispatch_attempt a
                  JOIN desk.order_intent i USING (tenant_id, account_id, environment, intent_id)
                 WHERE i.tenant_id = desk.current_tenant() AND i.run_id = $1
                   AND i.kind = 'protective' AND a.outcome = 'rejected' AND {OWN_ENTRY_WASH})
            AND EXISTS (SELECT 1 FROM desk.order_intent e
                 WHERE e.tenant_id = desk.current_tenant() AND e.run_id = $1 AND e.kind = 'entry'
                   AND e.state IN ('submitting','acknowledged','partially_filled','cancel_pending',
                                   'replace_pending','submission_unknown')
                   AND lower(COALESCE(e.native_status, '')) NOT IN
                       ('canceled','cancelled','expired','rejected','done_for_day'))"
    ))
    .bind(run.as_uuid())
    .fetch_one(&mut **tx)
    .await?)
}

/// A `wash_trade` refusal of another cause (not this run's own entry) was recorded in the current
/// wall-clock minute: no further protective order is placed until the next one, so that a foreign
/// order that keeps the venue refusing does not spend the request budget that exits and cancels
/// share. The minute is the database's, the same clock the attempt was stamped with. Real venues
/// only (M2): the simulator never waits on the wall clock.
async fn wash_refused_this_minute(tx: &mut Tx<'_>, run: RunId) -> Result<bool, StorageError> {
    Ok(sqlx::query_scalar(&format!(
        "SELECT EXISTS (SELECT 1 FROM desk.dispatch_attempt a
                  JOIN desk.order_intent i USING (tenant_id, account_id, environment, intent_id)
                 WHERE i.tenant_id = desk.current_tenant() AND i.run_id = $1
                   AND i.kind = 'protective' AND a.outcome = 'rejected'
                   AND i.gateway <> 'simulator'
                   AND COALESCE(a.native_status, '') LIKE '%wash_trade%'
                   AND NOT {OWN_ENTRY_WASH}
                   AND a.started_at >= date_trunc('minute', clock_timestamp()))"
    ))
    .bind(run.as_uuid())
    .fetch_one(&mut **tx)
    .await?)
}

/// Never offered to the venue.
fn is_unsent(state: &str) -> bool {
    matches!(state, "risk_accepted" | "ready")
}

/// Unsent, or working at the venue with no command in flight.
fn is_adjustable(state: &str) -> bool {
    is_unsent(state) || matches!(state, "acknowledged" | "partially_filled")
}

/// Keeps the live exit and flatten orders within the shares still held. An unsent order is edited
/// in place; a working one that is too large is canceled, as is any order with nothing left to
/// sell. An order with a command in flight cannot be changed: its quantity counts as taken.
/// `live` is updated to match. Returns the number of orders changed.
pub(crate) async fn clamp_exits(
    tx: &mut Tx<'_>,
    held: i64,
    live: &mut [Live],
) -> Result<usize, StorageError> {
    let taken: i64 = live
        .iter()
        .filter(|o| is_exit(&o.kind) && !is_adjustable(&o.state))
        .map(|o| o.leaves)
        .sum();
    let mut free = (held - taken).max(0);
    let mut orders: Vec<&mut Live> = live
        .iter_mut()
        .filter(|o| is_exit(&o.kind) && is_adjustable(&o.state))
        .collect();
    // What the venue already works claims its shares first; the stable sort keeps the age order.
    orders.sort_by_key(|o| is_unsent(&o.state));
    let mut changed = 0;
    for o in orders {
        if o.leaves <= free {
            free -= o.leaves;
            continue;
        }
        let unsent = is_unsent(&o.state);
        if unsent && free > 0 {
            sqlx::query(
                "UPDATE desk.order_intent SET quantity = filled_qty + $2, leaves_qty = $2,
                        updated_at = now()
                  WHERE tenant_id = desk.current_tenant() AND intent_id = $1",
            )
            .bind(o.intent)
            .bind(free)
            .execute(&mut **tx)
            .await?;
            o.leaves = free;
            free = 0;
        } else {
            cancel_order(tx, o.intent).await?;
            o.state = "cancel_pending".into();
            if unsent {
                // It can no longer sell anything.
                o.leaves = 0;
            } else {
                // It can still fill until the venue confirms the cancel.
                free = (free - o.leaves).max(0);
            }
        }
        changed += 1;
    }
    Ok(changed)
}

/// Entries a flatten had to wait for (they were being submitted) that have since settled and whose
/// shares have not been planned for yet.
async fn settled_flatten_waits(tx: &mut Tx<'_>, run: RunId) -> Result<Vec<String>, StorageError> {
    Ok(sqlx::query_scalar(&format!(
        "SELECT w.payload->>'awaiting_entry' FROM desk.trace_event w
          WHERE w.tenant_id = desk.current_tenant() AND w.run_id = $1
            AND w.event_type = 'flatten.planned' AND w.payload->>'awaiting_entry' IS NOT NULL
            AND NOT EXISTS (SELECT 1 FROM desk.trace_event d
                 WHERE d.tenant_id = w.tenant_id AND d.run_id = w.run_id
                   AND d.event_type = 'flatten.planned'
                   AND d.payload->>'replanned_entry' = w.payload->>'awaiting_entry')
            AND NOT EXISTS (SELECT 1 FROM desk.order_intent i
                 WHERE i.tenant_id = w.tenant_id
                   AND i.intent_id::text = w.payload->>'awaiting_entry'
                   AND i.state IN {LIVE_STATES})
          ORDER BY 1"
    ))
    .bind(run.as_uuid())
    .fetch_all(&mut **tx)
    .await?)
}

/// Sells what no working order covers once the awaited entries have settled, and records that
/// each wait is over.
async fn replan_flatten(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: &RunRef,
    entries: &[String],
    quantity: i64,
) -> Result<usize, StorageError> {
    let intent = if quantity > 0 {
        Some(insert_reducing(tx, run, "flatten", quantity, None).await?)
    } else {
        None
    };
    for entry in entries {
        emit(
            tx,
            tenant,
            run,
            Fact {
                producer: "account.supervisor",
                key: format!("flatten.replanned:{entry}"),
                event_type: EventType::FlattenPlanned,
                at: run.now(),
                decision: None,
                summary: format!("Flatten planned again: sell {quantity} shares."),
                payload: json!({ "replanned_entry": entry, "intent_id": intent,
                                 "sell_qty": quantity }),
                display: None,
            },
        )
        .await?;
    }
    Ok(usize::from(intent.is_some()))
}

/// Moves the live stop towards `held - pending_exit` shares, or towards `venue_target` when the
/// venue comparison has confirmed that the venue holds fewer shares than the books (V-3: a stop
/// working more shares than the venue holds would open a short or be rejected when it triggers).
pub(crate) async fn protect(
    tx: &mut Tx<'_>,
    run: &RunRef,
    trigger: Decimal,
    held: i64,
    pending: i64,
    live: &[Live],
    venue_target: Option<i64>,
) -> Result<usize, StorageError> {
    let stop = live.iter().rev().find(|o| o.kind == "protective");
    let books = (held - pending).max(0);
    let target = venue_target.map_or(books, |t| t.min(books));
    // The venue, not an exit, makes the stop smaller: it is never cancelled for a refused
    // shrink while the venue holds shares (the reconciler asks again at each comparison).
    let venue_driven = target < books;
    let plan = plan_protection(held, stop.map_or(0, |s| s.leaves), held - target);
    // One command at a time: wait until the venue has answered the previous one.
    if stop.is_some_and(|s| {
        !matches!(
            s.state.as_str(),
            "ready" | "acknowledged" | "partially_filled"
        )
    }) {
        return Ok(0);
    }
    let Some(command) = plan.command else {
        return match stop {
            Some(s) => raise_stop(tx, run, s, trigger).await,
            None => Ok(0),
        };
    };
    let mut command = command;
    if command != ProtectionCommand::Cancel && wash_trade_pending(tx, run.run).await? {
        return Ok(0);
    }
    // A smaller stop frees shares for an exit and is never held back by the minute limit.
    let shrinks = matches!(
        (&command, stop),
        (ProtectionCommand::Replace { qty }, Some(s)) if *qty < s.leaves
    );
    if command != ProtectionCommand::Cancel
        && !shrinks
        && wash_refused_this_minute(tx, run.run).await?
    {
        return Ok(0);
    }
    if command != ProtectionCommand::Cancel
        && protection_rejections(tx, run.run).await? >= MAX_PROTECTION_REJECTIONS
    {
        match (command, stop) {
            (ProtectionCommand::Replace { .. }, Some(_)) if venue_driven => return Ok(0),
            // A stop that cannot be made smaller is cancelled, or the exit could never be sent.
            (ProtectionCommand::Replace { qty }, Some(s)) if qty < s.leaves => {
                command = ProtectionCommand::Cancel;
            }
            _ => return Ok(0),
        }
    }
    match (command, stop) {
        (ProtectionCommand::Place { qty }, None) => {
            let stop = protective_order(tx, run, trigger).await?;
            insert_reducing(tx, run, "protective", qty, Some(stop)).await?;
        }
        (ProtectionCommand::Cancel, Some(s)) => cancel_order(tx, s.intent).await?,
        // An unsent stop is edited in place, at the policy's current trigger.
        (ProtectionCommand::Replace { qty } | ProtectionCommand::Place { qty }, Some(s))
            if s.state == "ready" =>
        {
            sqlx::query(
                "UPDATE desk.order_intent SET quantity = filled_qty + $2, leaves_qty = $2,
                        updated_at = now()
                  WHERE tenant_id = desk.current_tenant() AND intent_id = $1",
            )
            .bind(s.intent)
            .bind(qty)
            .execute(&mut **tx)
            .await?;
            raise_stop(tx, run, s, trigger).await?;
        }
        // A working one is replaced at the venue. Its quantity stays what the venue works until
        // the replace is sent and acknowledged, so that a fill meanwhile is still booked.
        (ProtectionCommand::Replace { .. } | ProtectionCommand::Place { .. }, Some(s)) => {
            // A raised trigger travels with the same replace (R2-12).
            raise_stop(tx, run, s, trigger).await?;
            sqlx::query(
                "UPDATE desk.order_intent SET state = 'replace_pending', updated_at = now()
                  WHERE tenant_id = desk.current_tenant() AND intent_id = $1",
            )
            .bind(s.intent)
            .execute(&mut **tx)
            .await?;
            queue(tx, s.intent, "replace.requested").await?;
        }
        (_, None) => return Ok(0),
    }
    Ok(1)
}

/// R2-12: the pinned policy's stop trigger was raised (a Market position re-resolves its exits at
/// each entry fill and only ever raises its stop) above the price the stop order carries. An
/// unsent stop takes the new trigger in place. A working one takes the new trigger on its row and
/// is replaced at the venue: dispatch builds the replace from the row (`stop_usd`, `limit_usd`:
/// FIX-EXEC1's `replace_request`), so the raised trigger is what the broker is sent. Until the
/// venue acknowledges, the order is `replace_pending` (the books show the stop being raised). One
/// replace is asked per (order, trigger), so a refused raise is never re-asked in a loop. A stop
/// is never lowered here.
async fn raise_stop(
    tx: &mut Tx<'_>,
    run: &RunRef,
    stop: &Live,
    trigger: Decimal,
) -> Result<usize, StorageError> {
    let current: Option<Decimal> = sqlx::query_scalar(
        "SELECT stop_usd FROM desk.order_intent
          WHERE tenant_id = desk.current_tenant() AND intent_id = $1",
    )
    .bind(stop.intent)
    .fetch_optional(&mut **tx)
    .await?
    .flatten();
    if current.is_none_or(|c| c >= trigger) || stop.leaves <= 0 {
        return Ok(0);
    }
    if !matches!(
        stop.state.as_str(),
        "ready" | "acknowledged" | "partially_filled"
    ) {
        return Ok(0);
    }
    let wanted = protective_order(tx, run, trigger).await?;
    if stop.state != "ready" {
        // Asked once per (order, trigger): a raise the venue refused (and dispatch put back)
        // is not asked again in a loop, and the row keeps what the venue works.
        let tenant = run_tenant(tx).await?;
        let asked = trace::append(
            tx,
            tenant,
            NewEvent {
                run_id: run.run,
                account_id: run.account,
                environment: run.env,
                decision_id: None,
                event_type: EventType::ProtectionUpdated,
                producer: "account.supervisor".into(),
                producer_key: format!("protection.raise:{}:{}", stop.intent, fmt2(trigger)),
                occurred_at: run.now(),
                parent_event_ids: Vec::new(),
                causation_id: None,
                strategy_version: None,
                evidence_refs: Vec::new(),
                summary: format!(
                    "Stop raise to {} requested from the broker.",
                    dollars(trigger)
                ),
                payload: json!({ "intent_id": stop.intent, "requested_trigger": fmt2(trigger) }),
                display: None,
                tape: false,
            },
        )
        .await?;
        if asked.replayed {
            return Ok(0);
        }
    }
    sqlx::query(
        "UPDATE desk.order_intent SET stop_usd = $2, limit_usd = $3::numeric, updated_at = now()
          WHERE tenant_id = desk.current_tenant() AND intent_id = $1",
    )
    .bind(stop.intent)
    .bind(wanted.trigger)
    .bind(wanted.limit)
    .execute(&mut **tx)
    .await?;
    if stop.state == "ready" {
        // Never offered to the venue: the new trigger is sent with the order itself.
        return Ok(0);
    }
    sqlx::query(
        "UPDATE desk.order_intent SET state = 'replace_pending', updated_at = now()
          WHERE tenant_id = desk.current_tenant() AND intent_id = $1",
    )
    .bind(stop.intent)
    .execute(&mut **tx)
    .await?;
    queue(tx, stop.intent, "replace.requested").await?;
    Ok(1)
}

async fn run_tenant(tx: &mut Tx<'_>) -> Result<TenantId, StorageError> {
    let id: Uuid = sqlx::query_scalar("SELECT desk.current_tenant()")
        .fetch_one(&mut **tx)
        .await?;
    Ok(TenantId::from_uuid(id))
}

#[derive(Debug, Clone, Copy)]
enum Rule {
    ScaleOut,
    /// Ennead_8 Target 2: after the scale-out has filled, the remainder at market on the first
    /// close at or above `final_target` (`execution::next_exit`).
    FinalTarget,
    Trailing,
    TimeStop,
    /// A Market position is flattened before the session close (never carried overnight).
    SessionClose,
    /// A Market position whose fresh bid is at or below its stop trigger is sold at once
    /// rather than left behind a stop the venue would refuse or trigger at once (R3-4).
    StopBreached,
    /// Overnight-paper design 8 (ON-1): an overnight position is sold from the last full bar of
    /// the session before an ex-date; the desk never holds through one.
    CorporateAction,
}

impl Rule {
    fn from_exit(rule: execution::ExitRule) -> Self {
        match rule {
            execution::ExitRule::ScaleOut => Rule::ScaleOut,
            execution::ExitRule::FinalTarget => Rule::FinalTarget,
            execution::ExitRule::Trailing => Rule::Trailing,
            execution::ExitRule::TimeStop => Rule::TimeStop,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Rule::ScaleOut => "scale_out",
            Rule::FinalTarget => "final_target",
            Rule::Trailing => "trailing",
            Rule::TimeStop => "time_stop",
            Rule::SessionClose => "session_close",
            Rule::StopBreached => "stop_breached",
            Rule::CorporateAction => "corporate_action",
        }
    }
}

/// The wall-clock session minute at which every held Market position is flattened: the last full
/// bar, two minutes before the regular close (lead decision on R3-2 / R2-11). New Market entries
/// whose time stop would pass it are refused at submission and T1 (`decisions::policy_context`).
pub fn market_flatten_bar(last_bar: u32) -> u32 {
    execution::exit_resolve::last_full_bar(last_bar)
}

/// The start of the wall-clock minute of `now`: the dedupe key of a Market run's exit orders, so
/// that a refused exit is tried again in the next minute, also after the close when the run's bar
/// no longer moves (R2-11).
pub(crate) fn minute_of(now: DateTime<Utc>) -> DateTime<Utc> {
    let secs = now.timestamp();
    DateTime::from_timestamp(secs - secs.rem_euclid(60), 0).unwrap_or(now)
}

/// Overnight-paper design 5 / 9: the sessions held by an overnight position, `None` for every
/// other run. Overnight needs all of: a session time stop pinned on the episode, a paper Market
/// run flagged `hold_overnight`. Its sessions are the recorded `run_session` rows; none recorded
/// yet is the entry session (0 held: row 0 is written by the first roll, at the next open). A
/// failed read or a missing condition is `None`, so the intraday rules (flatten before the
/// close) apply: fail closed.
async fn overnight_held(
    tx: &mut Tx<'_>,
    r: &RunRef,
    policy: &ExitPolicy,
) -> Result<Option<u32>, StorageError> {
    if policy.time_stop_session.is_none() || !r.is_market() || r.env != Environment::Paper {
        return Ok(None);
    }
    let flagged: Option<bool> = sqlx::query_scalar(
        "SELECT hold_overnight FROM desk.workflow_run
          WHERE tenant_id = desk.current_tenant() AND run_id = $1",
    )
    .bind(r.run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    if flagged != Some(true) {
        return Ok(None);
    }
    Ok(crate::run_session::sessions_held(tx, r.run)
        .await
        .ok()
        .map(|held| held.unwrap_or(0)))
}

/// ON-1: a corporate action of the run's symbol has its ex-date on the session after the run's
/// current one. Unknown (no next session in the stored calendar, or a failed read) counts as one:
/// the position is sold rather than carried blind.
async fn ex_date_next(tx: &mut Tx<'_>, r: &RunRef) -> Result<bool, StorageError> {
    let Some((symbol, connection)) = &r.market else {
        return Ok(true);
    };
    let connection = domain::ids::ConnectionId::from_uuid(*connection);
    // The regular open is 13:30 or 14:30 UTC, so its UTC date is its New York date.
    let today = r.session_start.date_naive();
    let next = crate::market_data::sessions_between(
        tx,
        connection,
        today + chrono::Days::new(1),
        today + chrono::Days::new(10),
    )
    .await?
    .into_iter()
    .next();
    let Some(next) = next else {
        return Ok(true);
    };
    Ok(
        crate::corporate_actions::ex_date_on(tx, connection, symbol, next.date)
            .await
            .map_or(true, |actions| !actions.is_empty()),
    )
}

/// The exit a Market position needs at wall `now`, `closed_bar` being the last closed session
/// minute: the flatten before the close, then a breached stop, then the pinned rules on the latest
/// stored bar close; the time stop is due on the wall clock even without bar data.
///
/// An overnight position (`overnight` = sessions held, design 5) sends orders inside the regular
/// session only: its session time stop, then the corporate-action sale from the last full bar,
/// then a breached stop. No flatten before the close, and no minute-bar rule: the daily engine
/// simulates only the native stop and the session time stop (design 17), so `time_stop_bar` (the
/// entry session's close) and the scale-out / trailing levels are never read.
#[allow(clippy::too_many_arguments)]
async fn market_exit(
    tx: &mut Tx<'_>,
    r: &RunRef,
    policy: &ExitPolicy,
    state: execution::ExitState,
    scale_out_again: bool,
    closed_bar: u32,
    now: DateTime<Utc>,
    open: i64,
    overnight: Option<u32>,
) -> Result<Option<(Rule, i64, Decimal, Option<Decimal>)>, StorageError> {
    if open <= 0 {
        return Ok(None);
    }
    let wall_bar = u32::try_from((now - r.session_start).num_minutes().max(0))
        .unwrap_or(u32::MAX)
        .min(r.last_bar);
    let close = market_close(tx, r, closed_bar).await?;
    let flatten_due = wall_bar >= market_flatten_bar(r.last_bar);
    let at = close.unwrap_or(Decimal::ZERO);
    if let Some(held) = overnight {
        if now < r.session_start || now >= bar_time(r.session_start, r.last_bar + 1) {
            return Ok(None);
        }
        if flatten_due && execution::overnight::flattens_at_close(policy) {
            return Ok(Some((Rule::SessionClose, open, at, close)));
        }
        if execution::overnight::time_stop_due(policy, held) {
            return Ok(Some((Rule::TimeStop, open, at, close)));
        }
        if flatten_due && ex_date_next(tx, r).await? {
            return Ok(Some((Rule::CorporateAction, open, at, close)));
        }
    } else if flatten_due {
        return Ok(Some((Rule::SessionClose, open, at, close)));
    }
    let trigger = policy.protective_stop.trigger;
    // Ennead_8: an entry filled at or below the person's amended stop is sold at once, never
    // left behind a looser stop than the one T1 validated.
    if let Some(avg) = amended_entry_at_or_below(tx, r.run, trigger).await? {
        return Ok(Some((Rule::StopBreached, open, avg, close)));
    }
    if let Some((symbol, _)) = &r.market {
        let fresh = !crate::market_data::staleness(tx, r.account, symbol, now)
            .await?
            .blocks_entry();
        if fresh {
            if let Some(q) = crate::market_data::latest_quote(tx, r.account, symbol).await? {
                if q.bid > Decimal::ZERO && q.bid <= trigger {
                    return Ok(Some((Rule::StopBreached, open, q.bid, close)));
                }
            }
        }
    }
    if overnight.is_some() {
        return Ok(None);
    }
    Ok(match close {
        Some(close) => exit_rule(policy, state, scale_out_again, closed_bar, close, open)
            .map(|(rule, qty, at)| (rule, qty, at, Some(close))),
        None if closed_bar >= policy.time_stop_bar => {
            Some((Rule::TimeStop, open, Decimal::ZERO, None))
        }
        None => None,
    })
}

/// Whether the approved proposal's strategy version declares `relative_exit.chandelier`.
async fn has_chandelier(tx: &mut Tx<'_>, proposal: &Value) -> Result<bool, StorageError> {
    let Some(version) = proposal["strategy_version"].as_str() else {
        return Ok(false);
    };
    let found: Option<bool> = sqlx::query_scalar(
        "SELECT jsonb_typeof(manifest->'relative_exit'->'chandelier') = 'object'
           FROM desk.strategy_version WHERE strategy_version_id = $1",
    )
    .bind(version)
    .fetch_optional(&mut **tx)
    .await?
    .flatten();
    Ok(found.unwrap_or(false))
}

/// The ATR chandelier trail of a held Market position (`relative_exit.chandelier` of the run's
/// approved strategy version): the pinned trailing level raised to
/// `strategy::signals::exits::chandelier_level` at the close of `closed_bar` (highest close since
/// the first entry fill less `atr_mult` ATRs over the session's stored bars, floored to the tick)
/// and stored on the episode. It is never lowered (`ratchet_trailing`); the trailing exit rule
/// then sells on the first close at or below it. A version without a chandelier, a position with
/// no entry fill yet, or a level not above the one in force leaves `policy` as it is. Pure
/// arithmetic on stored bars: the same bars give the same level on every pass. A later entry
/// fill's re-resolution carries the raised level over (`market_exit_policy`), and each raise is
/// traced (`protection.updated`, payload kind `trail_raised`). After a rally the raised trail may
/// sit above the scale-out or Target 2 trigger in the pinned episode policy: that is intended (the
/// stop < trail < scale-out < Target 2 ordering is checked on proposals and manifests, not on the
/// pinned episode), and `next_exit` still never sells more than `held - pending`.
async fn ratchet_chandelier(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    r: &RunRef,
    episode: Uuid,
    mut policy: ExitPolicy,
    closed_bar: u32,
) -> Result<ExitPolicy, StorageError> {
    let Some((symbol, connection)) = &r.market else {
        return Ok(policy);
    };
    let chandelier: Option<Value> = sqlx::query_scalar(
        "SELECT v.manifest->'relative_exit'->'chandelier' FROM desk.decision d
           JOIN desk.strategy_version v ON v.strategy_version_id = d.proposal->>'strategy_version'
          WHERE d.tenant_id = desk.current_tenant() AND d.run_id = $1
            AND d.status IN ('approved','auto_authorized')
          ORDER BY d.created_at DESC LIMIT 1",
    )
    .bind(r.run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .flatten();
    let Some(ch) = chandelier
        .filter(|v| !v.is_null())
        .and_then(|v| serde_json::from_value::<execution::RelativeChandelier>(v).ok())
    else {
        return Ok(policy);
    };
    let Ok(period) = usize::try_from(ch.atr_period) else {
        return Ok(policy);
    };
    let first: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT min(e.venue_time) FROM desk.execution e
           JOIN desk.order_intent i USING (tenant_id, account_id, environment, intent_id)
          WHERE e.tenant_id = desk.current_tenant() AND i.run_id = $1 AND i.kind = 'entry'
            AND e.status = 'active'",
    )
    .bind(r.run.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    let Some(first) = first else {
        return Ok(policy);
    };
    let stored = crate::market_data::bars_between(
        tx,
        domain::ids::ConnectionId::from_uuid(*connection),
        symbol,
        r.session_start,
        bar_time(r.session_start, closed_bar),
    )
    .await?;
    // Session minutes only (aligned, from the open, up to the bar just closed), oldest first.
    let mut bars: Vec<market::Bar> = stored
        .iter()
        .filter_map(|b| {
            let secs = (b.start - r.session_start).num_seconds();
            let bar = u32::try_from(secs / 60).ok().filter(|_| secs % 60 == 0)?;
            (bar <= closed_bar).then(|| market::Bar {
                bar,
                start: b.start,
                open: b.open,
                high: b.high,
                low: b.low,
                close: b.close,
                volume: rust_decimal::prelude::ToPrimitive::to_i64(&b.volume).unwrap_or(0),
            })
        })
        .collect();
    bars.sort_by_key(|b| b.bar);
    bars.dedup_by_key(|b| b.bar);
    let level = strategy::signals::exits::chandelier_level(
        &bars,
        r.bar_of(first),
        period,
        ch.atr_mult,
        crate::market_proposal::tick(),
    );
    let current = policy.trailing_exit.trigger_close_lte;
    let raised = strategy::signals::exits::ratchet_trailing(current, level);
    if raised > current {
        policy.trailing_exit.trigger_close_lte = raised;
        sqlx::query(
            "UPDATE desk.position_episode SET exit_policy = $3
              WHERE tenant_id = $1 AND episode_id = $2",
        )
        .bind(tenant.as_uuid())
        .bind(episode)
        .bind(serde_json::to_value(&policy).map_err(|e| StorageError::Conflict(e.to_string()))?)
        .execute(&mut **tx)
        .await?;
        emit(
            tx,
            tenant,
            r,
            Fact {
                producer: "account.supervisor",
                key: format!("trail.raised:{}:{}", r.run, fmt2(raised)),
                event_type: EventType::ProtectionUpdated,
                at: bar_time(r.session_start, closed_bar + 1),
                decision: None,
                summary: format!(
                    "Chandelier trail raised from {} to {} at the close of bar {closed_bar}.",
                    fmt2(current),
                    fmt2(raised)
                ),
                payload: json!({ "kind": "trail_raised", "rule": "chandelier",
                                 "from": fmt2(current), "to": fmt2(raised),
                                 "atr_period": ch.atr_period, "atr_mult": ch.atr_mult.to_string() }),
                display: None,
            },
        )
        .await?;
    }
    Ok(policy)
}

/// The average entry price of the run's bought shares when the run's decision carries a plan
/// amendment and that average is at or below `trigger` (the stop in force); `None` otherwise.
async fn amended_entry_at_or_below(
    tx: &mut Tx<'_>,
    run: RunId,
    trigger: Decimal,
) -> Result<Option<Decimal>, StorageError> {
    let avg: Option<Decimal> = sqlx::query_scalar(
        "SELECT sum(e.quantity * e.price_usd) / NULLIF(sum(e.quantity), 0)
           FROM desk.execution e
           JOIN desk.order_intent i USING (tenant_id, account_id, environment, intent_id)
          WHERE i.tenant_id = desk.current_tenant() AND i.run_id = $1 AND i.kind = 'entry'
            AND e.status = 'active'
            AND EXISTS (SELECT 1 FROM desk.decision_amendment a
                         WHERE a.tenant_id = i.tenant_id AND a.decision_id = i.decision_id)",
    )
    .bind(run.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    Ok(avg.filter(|a| *a <= trigger).map(|a| a.round_dp(2)))
}

/// The reference of the break a Market position held after the session close opens (V-13).
fn after_close_ref(run: RunId) -> String {
    format!("market_close:{run}")
}

/// V-13: a Market position is never carried overnight (it is flattened from the last full bar).
/// One still held at or after the regular close opens a critical break, so that new exposure is
/// blocked and an operator is paged; the exit keeps being retried every minute. The break
/// resolves itself once nothing is held.
///
/// Overnight-paper design 9: an overnight position is carried on purpose, so its break opens
/// only while no working stop at the venue covers every held share, and resolves once one does.
async fn held_after_close(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    r: &RunRef,
    episode: &Episode,
    now: DateTime<Utc>,
    overnight: bool,
) -> Result<(), StorageError> {
    let close = bar_time(r.session_start, r.last_bar + 1);
    let reference = after_close_ref(r.run);
    let covered = overnight && {
        let working: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(leaves_qty), 0)::bigint FROM desk.order_intent
              WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND kind = 'protective'
                AND state IN ('acknowledged','partially_filled')",
        )
        .bind(r.run.as_uuid())
        .fetch_one(&mut **tx)
        .await?;
        working >= episode.held
    };
    if covered {
        resolve_break(
            tx,
            r.account,
            "position_mismatch",
            &reference,
            "A working stop covers the overnight position.",
        )
        .await?;
    } else if episode.held > 0 && now >= close {
        open_break(
            tx,
            tenant,
            r.account,
            r.env,
            "position_mismatch",
            "critical",
            &reference,
            json!({
                "instrument_id": episode.instrument,
                "held": episode.held,
                "session_close": close,
                "problem": "A Market position is still held after the session close.",
            }),
        )
        .await?;
    } else if episode.held == 0 {
        resolve_break(
            tx,
            r.account,
            "position_mismatch",
            &reference,
            "The Market position was closed.",
        )
        .await?;
    }
    Ok(())
}

/// R3-8: a Market entry still working at the venue after its (wall-clock) intent expiry is
/// cancelled, so that a resting limit cannot fill hours later. Returns the cancels asked.
async fn expire_market_entries(
    tx: &mut Tx<'_>,
    run: RunId,
    now: DateTime<Utc>,
) -> Result<usize, StorageError> {
    let expired: Vec<Uuid> = sqlx::query_scalar(
        "SELECT intent_id FROM desk.order_intent
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND kind = 'entry'
            AND state IN ('acknowledged','partially_filled') AND expires_at <= $2
          ORDER BY created_at, intent_id",
    )
    .bind(run.as_uuid())
    .bind(now)
    .fetch_all(&mut **tx)
    .await?;
    for intent in &expired {
        cancel_order(tx, *intent).await?;
    }
    Ok(expired.len())
}

/// The exit the pinned policy demands at this bar close, as (rule, quantity, trigger): the pure
/// `execution::next_exit` (one rule per close, fixed precedence; Target 2 waits for the scale-out
/// fill).
///
/// R-A 1: with `scale_out_again` (an earlier scale-out order ended with nothing sold and may be
/// tried again, [`scale_out_due_again`]) the scale-out is offered once more when its level holds
/// at this close, and only when no other rule fires. Every rule is first judged exactly as before,
/// with the scale-out counted as submitted (A §5.2), so a refused scale-out never holds back or
/// displaces Target 2, the trailing exit or the time stop, which sell everything held.
fn exit_rule(
    policy: &ExitPolicy,
    state: execution::ExitState,
    scale_out_again: bool,
    bar: u32,
    close: Decimal,
    open: i64,
) -> Option<(Rule, i64, Decimal)> {
    let rearmed = execution::ExitState::default();
    execution::next_exit(policy, state, bar, close, open)
        .or_else(|| {
            scale_out_again
                .then(|| execution::next_exit(policy, rearmed, bar, close, open))
                .flatten()
                .filter(|(rule, _, _)| matches!(rule, execution::ExitRule::ScaleOut))
        })
        .map(|(rule, qty, at)| (Rule::from_exit(rule), qty, at))
}

/// R-A 1: the scale-out of the run is due again. Every scale-out exit order so far (an `exit`
/// intent whose `exit.triggered` trace event names rule `scale_out`, as in [`scale_out_working`])
/// ended rejected, cancelled or expired with nothing filled, and fewer than
/// [`MAX_SCALE_OUT_ATTEMPTS`] were tried. A scale-out that sold anything, one that is still live
/// and a position whose flag is set without any such order are all done, as before.
async fn scale_out_due_again(tx: &mut Tx<'_>, run: RunId) -> Result<bool, StorageError> {
    let (tried, unsold): (i64, i64) = sqlx::query_as(
        "SELECT count(*),
                count(*) FILTER (WHERE i.state IN ('rejected','canceled','expired')
                                   AND i.filled_qty = 0)
           FROM desk.order_intent i
          WHERE i.tenant_id = desk.current_tenant() AND i.run_id = $1 AND i.kind = 'exit'
            AND EXISTS (SELECT 1 FROM desk.trace_event t
                 WHERE t.tenant_id = i.tenant_id AND t.run_id = i.run_id
                   AND t.event_type = 'exit.triggered'
                   AND t.payload->>'rule' = 'scale_out'
                   AND t.payload->>'intent_id' = i.intent_id::text)",
    )
    .bind(run.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    Ok(tried > 0 && tried == unsold && tried < MAX_SCALE_OUT_ATTEMPTS)
}

/// A scale-out exit order of the run is still live (A §5.2): an `exit` intent not in a final
/// state whose `exit.triggered` trace event names rule `scale_out`. A partially filled scale-out
/// counts as working. No column: the rule is recovered from the trace link.
async fn scale_out_working(tx: &mut Tx<'_>, run: RunId) -> Result<bool, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (
           SELECT 1 FROM desk.order_intent i
             JOIN desk.trace_event t
               ON t.tenant_id = i.tenant_id AND t.run_id = i.run_id
              AND t.event_type = 'exit.triggered'
              AND t.payload->>'rule' = 'scale_out'
              AND t.payload->>'intent_id' = i.intent_id::text
            WHERE i.tenant_id = desk.current_tenant() AND i.run_id = $1 AND i.kind = 'exit'
              AND i.state NOT IN ('filled','rejected','expired','canceled'))",
    )
    .bind(run.as_uuid())
    .fetch_one(&mut **tx)
    .await?)
}

/// The position supervisor (role 7 lane; deterministic). With `close_of = Some(bar)` the exit rules
/// are evaluated against that bar close; protection is always brought towards the target.
/// Returns the number of new commands queued.
///
/// m7: simulator runs only. A run whose orders go to a real venue needs the caller's wall clock
/// ([`supervise_wall`], [`supervise_at`], [`supervise_fenced_at`], [`supervise_market_fenced`])
/// and is refused here
/// with a conflict: storage never reads the wall clock itself.
pub async fn supervise(
    pool: &PgPool,
    tenant: TenantId,
    run: RunId,
    close_of: Option<u32>,
) -> Result<usize, StorageError> {
    tx::with_retry(pool, tenant, move |tx| {
        async move { supervise_tx(tx, tenant, run, close_of, None, None, None).await }.boxed()
    })
    .await
}

/// [`supervise`] of a Market run at wall-clock `now` (the worker's clock): working entries past
/// their intent expiry are cancelled (R3-8), the exits are due on the wall clock, and every held
/// position is flattened before the close (R3-2 / R2-11). A fixture run ignores `now`.
pub async fn supervise_at(
    pool: &PgPool,
    tenant: TenantId,
    run: RunId,
    close_of: Option<u32>,
    now: DateTime<Utc>,
) -> Result<usize, StorageError> {
    tx::with_retry(pool, tenant, move |tx| {
        async move { supervise_tx(tx, tenant, run, close_of, None, Some(now), Some(now)).await }
            .boxed()
    })
    .await
}

/// [`supervise_at`] for the account writer: `Fenced`, with nothing queued, once `epoch` is stale.
pub async fn supervise_market_fenced(
    pool: &PgPool,
    tenant: TenantId,
    run: RunId,
    close_of: Option<u32>,
    epoch: i64,
    now: DateTime<Utc>,
) -> Result<usize, StorageError> {
    tx::with_retry(pool, tenant, move |tx| {
        async move {
            supervise_tx(tx, tenant, run, close_of, Some(epoch), Some(now), Some(now)).await
        }
        .boxed()
    })
    .await
}

/// [`supervise`] of a run whose orders may go to a real venue, with the caller's wall clock
/// `wall` (m7): how long shares have been uncovered is measured against it. Exit rules still
/// follow the run's own clock; nothing else of [`supervise_at`] applies. For a simulator run
/// `wall` is ignored. Unfenced: [`supervise_fenced_at`] is the account writer's.
pub async fn supervise_wall(
    pool: &PgPool,
    tenant: TenantId,
    run: RunId,
    close_of: Option<u32>,
    wall: DateTime<Utc>,
) -> Result<usize, StorageError> {
    tx::with_retry(pool, tenant, move |tx| {
        async move { supervise_tx(tx, tenant, run, close_of, None, None, Some(wall)).await }.boxed()
    })
    .await
}

/// [`supervise`] for the account writer: `Fenced`, with nothing queued, once `epoch` is stale.
/// Simulator runs only (m7), like [`supervise`]: a real-venue run takes [`supervise_fenced_at`].
pub async fn supervise_fenced(
    pool: &PgPool,
    tenant: TenantId,
    run: RunId,
    close_of: Option<u32>,
    epoch: i64,
) -> Result<usize, StorageError> {
    tx::with_retry(pool, tenant, move |tx| {
        async move { supervise_tx(tx, tenant, run, close_of, Some(epoch), None, None).await }
            .boxed()
    })
    .await
}

/// [`supervise_fenced`] of a fixture run whose orders go to a real venue (Alpaca paper), with the
/// worker's wall clock `wall`: the venue stamps fills in wall time, so how long shares have been
/// uncovered is measured against it, never against the run's simulated clock. Exit rules still
/// follow the run's own clock. For a simulator run `wall` is ignored.
pub async fn supervise_fenced_at(
    pool: &PgPool,
    tenant: TenantId,
    run: RunId,
    close_of: Option<u32>,
    epoch: i64,
    wall: DateTime<Utc>,
) -> Result<usize, StorageError> {
    tx::with_retry(pool, tenant, move |tx| {
        async move { supervise_tx(tx, tenant, run, close_of, Some(epoch), None, Some(wall)).await }
            .boxed()
    })
    .await
}

async fn supervise_tx(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: RunId,
    close_of: Option<u32>,
    epoch: Option<i64>,
    now: Option<DateTime<Utc>>,
    wall: Option<DateTime<Utc>>,
) -> Result<usize, StorageError> {
    let r = load_run(tx, run).await?;
    // Same lock order as dispatch and booking: account first.
    sqlx::query("SELECT 1 FROM desk.account WHERE tenant_id = $1 AND account_id = $2 FOR UPDATE")
        .bind(tenant.as_uuid())
        .bind(r.account.as_uuid())
        .execute(&mut **tx)
        .await?;
    if let Some(epoch) = epoch {
        crate::lease::check(tx, r.account, epoch).await?;
    }
    // S4: re-drive accepted operator commands after fills they did not cause (paper only).
    crate::position_commands::advance_in_tx(tx, &r).await?;
    let market_now = now.filter(|_| r.is_market());
    let expired = match market_now {
        Some(now) => expire_market_entries(tx, run, now).await?,
        None => 0,
    };
    let Some(episode) = load_episode(tx, run).await? else {
        return Ok(expired);
    };
    let policy: ExitPolicy = serde_json::from_value(episode.exit_policy.clone())
        .map_err(|e| StorageError::Conflict(format!("pinned exit policy: {e}")))?;
    let overnight = overnight_held(tx, &r, &policy).await?;
    if let Some(now) = market_now {
        held_after_close(tx, tenant, &r, &episode, now, overnight.is_some()).await?;
    }
    // On a real venue fills carry the venue's wall time: coverage is aged against the wall clock
    // the caller passes in (a Market run's clock already is). m7: it is required there; storage
    // never reads the wall clock itself. A simulator run is aged on its own clock.
    let real = run_gateway(tx, run)
        .await?
        .is_some_and(|g| g != "simulator");
    let clock = match (real, wall.or(market_now)) {
        (true, Some(wall)) => wall,
        (true, None) => {
            return Err(StorageError::Conflict(
                "A run on a real venue is supervised with the caller's wall clock \
                 (supervise_wall, supervise_at, supervise_fenced_at or supervise_market_fenced)."
                    .into(),
            ))
        }
        (false, _) => market_now.unwrap_or_else(|| r.now()),
    };
    let uncovered_secs = watch_coverage(tx, tenant, &r, clock, real).await?;
    if episode.held > 0 {
        invalidations(tx, tenant, &r, &episode.instrument).await?;
        review_due(tx, tenant, &r, &episode).await?;
    }
    let mut live = live_orders(tx, run).await?;
    // An order of unknown fate freezes everything that overlaps it.
    if live
        .iter()
        .any(|o| o.kind != "entry" && o.state == "submission_unknown")
    {
        return Ok(0);
    }
    let trigger = policy.protective_stop.trigger;
    // Reducing orders first follow the position down: no sell may exceed what is held.
    let mut commands = expired + clamp_exits(tx, episode.held, &mut live).await?;
    let mut pending = pending_exit(&live);
    let waits = settled_flatten_waits(tx, run).await?;
    let replanned = if waits.is_empty() {
        0
    } else {
        (episode.held - pending).max(0)
    };
    pending += replanned;
    let mut exit = None;
    // One exit order per bar close: a rejected one is not resubmitted until the next bar (on a
    // Market run, the next wall-clock minute).
    let exit_at = |bar: u32| market_now.map_or_else(|| r.time_at(bar), minute_of);
    let close_of = match close_of {
        Some(bar) if !exited_at(tx, run, exit_at(bar)).await? => Some(bar),
        _ => None,
    };
    let state = execution::ExitState {
        scale_out_submitted: episode.scale_out_done,
        scale_out_working: scale_out_working(tx, run).await?,
    };
    // R-A 1: a scale-out that ended with nothing sold is due again (a bounded number of times).
    let again = state.scale_out_filled() && scale_out_due_again(tx, run).await?;
    if let (Some(bar), Some(now)) = (close_of.filter(|_| !episode.closed), market_now) {
        let open = episode.held - pending;
        let policy = ratchet_chandelier(tx, tenant, &r, episode.id, policy.clone(), bar).await?;
        exit = market_exit(tx, &r, &policy, state, again, bar, now, open, overnight)
            .await?
            .map(|(rule, qty, at, close)| (bar, rule, qty, at, close));
    } else if let Some(bar) = close_of.filter(|_| !episode.closed) {
        let close = if r.is_market() {
            market_close(tx, &r, bar).await?
        } else {
            r.session()?
                .bars
                .rows
                .iter()
                .find(|row| row.0 == bar)
                .map(|row| row.4)
        };
        if let Some(close) = close {
            exit = exit_rule(&policy, state, again, bar, close, episode.held - pending)
                .map(|(rule, qty, at)| (bar, rule, qty, at, Some(close)));
        }
    }
    if let Some((_, _, qty, _, _)) = exit {
        pending += qty;
    }
    // Nothing may keep buying while the position is being sold. On a real venue a sell that is
    // already queued waits behind the working entry (a venue refuses it as a wash trade), so the
    // entry's cancel is queued again on every pass until the entry is gone: a refused cancel
    // never strands the sell. A part-filled entry whose shares have stayed without a venue stop
    // beyond `STALE_PROTECTION_SECS` is cut short for the same reason: the stop cannot rest
    // while the entry works, so the remainder is cancelled and the stop rests for the shares held.
    let sell_waiting = real && live.iter().any(|o| is_exit(&o.kind) && is_unsent(&o.state));
    let stale_partial = real && uncovered_secs.is_some_and(|s| s > STALE_PROTECTION_SECS);
    if exit.is_some() || sell_waiting || stale_partial {
        let all = exit.is_some() || sell_waiting;
        for o in live.iter().filter(|o| {
            o.kind == "entry"
                && (matches!(o.state.as_str(), "acknowledged" | "partially_filled")
                    && (all || o.state == "partially_filled"))
        }) {
            cancel_order(tx, o.intent).await?;
            commands += 1;
        }
        // On a real venue an entry with a replace in flight holds the sell back just the same
        // (`dispatch::entry_working`), and a cancel is valid for it: the cancel is queued and
        // `claim_next` moves the order to `cancel_pending` when it sends it. (No entry is
        // replaced today; the state is covered because the wash-refusal test counts it.) An
        // entry of unknown fate (`submission_unknown`) is deliberately not cancelled here: a
        // blind cancel would hide its fate (`claim_next` refuses one before a lookup). Its lookup
        // resolves it and the loop above cancels it on the next pass; the one cancel of an entry
        // the venue never showed is `dispatch::unknown_entry_cancel_due`.
        if real {
            for o in live
                .iter()
                .filter(|o| o.kind == "entry" && o.state == "replace_pending")
            {
                queue(tx, o.intent, "cancel.requested").await?;
                commands += 1;
            }
        }
    }
    // R-A 1: a real venue refuses a sell just the same while another run's buy works on the
    // symbol, so dispatch holds the sell back (`sell_frozen`). Selling comes first here too: that
    // buy is cancelled when an exit is due or waits, or when a stop of this run has waited while
    // shares stayed without a venue stop beyond `STALE_PROTECTION_SECS`.
    if real {
        let stop_waiting = live.iter().any(|o| {
            o.kind == "protective" && (is_unsent(&o.state) || o.state == "replace_pending")
        });
        if exit.is_some() || sell_waiting || (stale_partial && stop_waiting) {
            for (intent, state) in
                other_working_buys(tx, r.account, run, &episode.instrument).await?
            {
                if matches!(state.as_str(), "acknowledged" | "partially_filled") {
                    cancel_order(tx, intent).await?;
                    note_cancelled_for_sell(tx, tenant, intent, run, &episode.instrument).await?;
                    commands += 1;
                }
            }
        }
    }
    // Protection is reduced first so that stop and exit can never sell the same shares.
    let venue_target = crate::dispatch::venue_stop_target(
        tx,
        r.account,
        &episode.instrument,
        run,
        episode.held,
        (episode.held - pending).max(0),
    )
    .await?;
    commands += protect(tx, &r, trigger, episode.held, pending, &live, venue_target).await?;
    if !waits.is_empty() {
        commands += replan_flatten(tx, tenant, &r, &waits, replanned).await?;
    }
    if let Some((bar, rule, qty, at, close)) = exit {
        let intent = insert_reducing(tx, &r, "exit", qty, None).await?;
        commands += 1;
        if matches!(rule, Rule::ScaleOut) {
            sqlx::query(
                "UPDATE desk.position_episode SET scale_out_done = true
                  WHERE tenant_id = $1 AND episode_id = $2",
            )
            .bind(tenant.as_uuid())
            .bind(episode.id)
            .execute(&mut **tx)
            .await?;
        }
        let template = match rule {
            Rule::ScaleOut => Some("exit.scale_out"),
            Rule::FinalTarget => Some("exit.final_target"),
            Rule::Trailing => Some("exit.trailing"),
            Rule::TimeStop | Rule::SessionClose | Rule::StopBreached | Rule::CorporateAction => {
                None
            }
        };
        let display = template
            .map(|name| {
                tape(
                    &r,
                    name,
                    bar,
                    &[
                        ("trigger", dollars(at)),
                        ("qty", qty.to_string()),
                        ("close", close.map(dollars).unwrap_or_default()),
                    ],
                    0,
                    Decimal::ZERO,
                )
            })
            .transpose()?;
        emit(
            tx,
            tenant,
            &r,
            Fact {
                producer: "account.supervisor",
                key: format!(
                    "{}:{intent}",
                    template.map_or_else(|| format!("exit.{}", rule.name()), str::to_string)
                ),
                event_type: EventType::ExitTriggered,
                at: exit_at(bar),
                decision: None,
                summary: format!(
                    "Exit rule {} submitted a sell for {qty} shares.",
                    rule.name()
                ),
                payload: json!({ "rule": rule.name(), "quantity": qty, "intent_id": intent,
                                 "instrument_id": episode.instrument,
                                 // #4: the price the exit was modelled at (`fill_quality`).
                                 "trigger_usd": at.to_string() }),
                display,
            },
        )
        .await?;
    }
    refresh_desired(tx, run).await?;
    Ok(commands)
}

/// The position monitor looks at a position `review_after_entry_bars` bars after the entry has
/// stopped filling, so that its finding follows the fills on the tape.
async fn review_due(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    r: &RunRef,
    episode: &Episode,
) -> Result<(), StorageError> {
    let (working, last_fill): (bool, Option<DateTime<Utc>>) = sqlx::query_as(
        "SELECT COALESCE(bool_or(i.state NOT IN ('filled','canceled','rejected','expired')), false),
                max(e.venue_time)
           FROM desk.order_intent i
           LEFT JOIN desk.execution e USING (tenant_id, account_id, environment, intent_id)
          WHERE i.tenant_id = $1 AND i.run_id = $2 AND i.kind = 'entry'",
    )
    .bind(tenant.as_uuid())
    .bind(r.run.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    let policy: ExitPolicy = serde_json::from_value(episode.exit_policy.clone())
        .map_err(|e| StorageError::Conflict(format!("pinned exit policy: {e}")))?;
    let filled_at = match last_fill {
        // A Market run's watch (the position agent) wakes on paper only; live stays exits-by-rule.
        Some(at) if r.simulated || (r.is_market() && r.env == Environment::Paper) => r.bar_of(at),
        _ => r.bar,
    };
    if !working && r.bar >= filled_at + policy.review_after_entry_bars {
        release_watch(tx, tenant, r.run).await?;
    }
    Ok(())
}

/// Lets the research worker take the monitor's job.
async fn release_watch(tx: &mut Tx<'_>, tenant: TenantId, run: RunId) -> Result<(), StorageError> {
    sqlx::query(
        "UPDATE desk.research_job SET next_attempt_at = now()
          WHERE tenant_id = $1 AND run_id = $2 AND kind = 'run.watch' AND status = 'pending'
            AND next_attempt_at = 'infinity'",
    )
    .bind(tenant.as_uuid())
    .bind(run.as_uuid())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// The live monitor: a correction that became known after the decision cutoff, for an instrument
/// that is still held, opens one invalidation event. The decision keeps the evidence it saw.
async fn invalidations(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    r: &RunRef,
    instrument: &str,
) -> Result<(), StorageError> {
    // Corrections come from a fixture session's evidence; Market news has no correction feed.
    if r.is_market() {
        return Ok(());
    }
    let fx = r.session()?;
    let now = r.time_at(r.bar);
    for e in fx.evidence.iter().filter(|e| {
        e.known_at > fx.decision_cutoff
            && e.known_at <= now
            && e.instrument_id.as_deref() == Some(instrument)
    }) {
        let Some(corrected) = e.payload["correction_of"].as_str() else {
            continue;
        };
        let reference = format!("{}@{}", e.evidence_id, e.revision);
        emit(
            tx,
            tenant,
            r,
            Fact {
                producer: "account.supervisor",
                key: format!("invalidation.opened:{reference}"),
                event_type: EventType::InvalidationOpened,
                at: e.known_at,
                decision: None,
                summary: format!("A correction ({reference}) arrived while the position is open."),
                payload: json!({ "evidence_ref": reference, "correction_of": corrected,
                                 "instrument_id": instrument }),
                display: None,
            },
        )
        .await?;
    }
    Ok(())
}

async fn exited_at(tx: &mut Tx<'_>, run: RunId, at: DateTime<Utc>) -> Result<bool, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.trace_event
          WHERE tenant_id = desk.current_tenant() AND run_id = $1
            AND event_type = 'exit.triggered' AND occurred_at = $2)",
    )
    .bind(run.as_uuid())
    .bind(at)
    .fetch_one(&mut **tx)
    .await?)
}

/// `desired_protective_qty` = held shares not already covered by a working exit.
pub(crate) async fn refresh_desired(tx: &mut Tx<'_>, run: RunId) -> Result<(), StorageError> {
    sqlx::query(&format!(
        "UPDATE desk.position_episode e SET desired_protective_qty = GREATEST(0, e.held_qty -
            COALESCE((SELECT SUM(i.leaves_qty) FROM desk.order_intent i
                       WHERE i.tenant_id = e.tenant_id AND i.run_id = e.run_id
                         AND i.kind IN ('exit','flatten') AND i.state IN {LIVE_STATES}), 0))
          WHERE e.tenant_id = desk.current_tenant() AND e.run_id = $1 AND e.state <> 'closed'"
    ))
    .bind(run.as_uuid())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Records what the venue has confirmed as protected (coverage counts only after the ack).
pub(crate) async fn confirm_protection(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: &RunRef,
    key: String,
    quantity: i64,
) -> Result<(), StorageError> {
    let coverage: Option<(i64, i64)> = sqlx::query_as(
        "UPDATE desk.position_episode SET confirmed_protective_qty = LEAST(held_qty, $2)
          WHERE tenant_id = desk.current_tenant() AND run_id = $1
         RETURNING confirmed_protective_qty, held_qty",
    )
    .bind(run.run.as_uuid())
    .bind(quantity)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((confirmed, held)) = coverage else {
        return Ok(());
    };
    if confirmed >= held {
        let reference = run.run.to_string();
        resolve_break(
            tx,
            run.account,
            "uncovered_quantity",
            &reference,
            "protection covers the position",
        )
        .await?;
    }
    emit(
        tx,
        tenant,
        run,
        Fact {
            producer: "account.supervisor",
            key,
            event_type: EventType::ProtectionUpdated,
            at: run.now(),
            decision: None,
            summary: format!("Broker confirmed protection for {confirmed} shares."),
            payload: json!({ "confirmed_qty": confirmed }),
            display: None,
        },
    )
    .await
}

/// The venue refused to protect an open position: page the owner and block new exposure. A
/// refusal that leaves the venue's stop covering every held share (a refused shrink) pages nothing.
pub(crate) async fn uncovered(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: &RunRef,
    key: String,
    reason: &str,
) -> Result<(), StorageError> {
    let Some(episode) = load_episode(tx, run.run).await? else {
        return Ok(());
    };
    if episode.held == 0 {
        return Ok(());
    }
    let confirmed: i64 = sqlx::query_scalar(
        "SELECT confirmed_protective_qty FROM desk.position_episode
          WHERE tenant_id = desk.current_tenant() AND run_id = $1",
    )
    .bind(run.run.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    if confirmed >= episode.held {
        return Ok(());
    }
    page_uncovered(tx, tenant, run, episode.held, key, reason).await
}

async fn page_uncovered(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: &RunRef,
    held: i64,
    key: String,
    reason: &str,
) -> Result<(), StorageError> {
    tracing::error!(page = "execution", run = %run.run, reason, "protective order rejected: position uncovered");
    // The uncovered-shares guard: a critical break blocks new entries; switched off, the break is
    // still recorded and shown, as a warning.
    let severity = if crate::guards::current(tx, run.account).await?.uncovered {
        "critical"
    } else {
        "warning"
    };
    open_break(
        tx,
        tenant,
        run.account,
        run.env,
        "uncovered_quantity",
        severity,
        &run.run.to_string(),
        json!({ "run_id": run.run, "held_qty": held, "reason": reason }),
    )
    .await?;
    emit(
        tx,
        tenant,
        run,
        Fact {
            producer: "account.supervisor",
            key,
            event_type: EventType::ProtectionUncovered,
            at: run.now(),
            decision: None,
            summary: format!(
                "The broker rejected protection; {held} shares are not fully covered."
            ),
            payload: json!({ "held_qty": held, "reason": reason }),
            display: None,
        },
    )
    .await
}

/// The gateway the run's orders go to (its first entry's), `None` before any order exists.
pub(crate) async fn run_gateway(
    tx: &mut Tx<'_>,
    run: RunId,
) -> Result<Option<String>, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT gateway FROM desk.order_intent
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND kind = 'entry'
          ORDER BY created_at LIMIT 1",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?)
}

/// Protection that does not reach the venue raises no refusal to page on (the command was refused
/// locally or by a transient error, `local:` / `transient:`). Once shares have stayed unconfirmed
/// for [`STALE_PROTECTION_SECS`] (`clock` is the run's clock, or the wall clock for a real venue)
/// after the latest buy, the critical break opens. On a real venue (`real`) it opens whether or
/// not a refusal was recorded: shares held that no venue stop covers (a part-filled entry that
/// still rests, a stop that waits behind it) are paged all the same, and the uncovered guard
/// blocks new entries. On the simulator a refusal is still required. The break resolves when the
/// shares are covered or the position is flat. Returns how many seconds the shares have been
/// uncovered, if they are.
///
/// m3, real venues: the age runs from the EARLIEST buy fill that is not covered, not the latest:
/// the newest fills are taken to be the uncovered ones (`held - confirmed` shares), so the age
/// starts at the first fill after coverage was last complete and an entry that fills in a
/// trickle cannot keep it under the threshold.
///
/// M2, simulator: the age runs from the latest buy fill on the run's own clock against the
/// fill's simulated venue time, and any `local:` / `transient:` refusal of the run's stop counts,
/// whenever it was recorded: no wall-clock stamp (`received_at`, `started_at`) is compared, so
/// the outcome is a function of stored rows and simulated time only.
async fn watch_coverage(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: &RunRef,
    clock: DateTime<Utc>,
    real: bool,
) -> Result<Option<i64>, StorageError> {
    let Some((confirmed, held)) = sqlx::query_as::<_, (i64, i64)>(
        "SELECT confirmed_protective_qty, held_qty FROM desk.position_episode
          WHERE tenant_id = desk.current_tenant() AND run_id = $1",
    )
    .bind(run.run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(None);
    };
    if held == 0 || confirmed >= held {
        resolve_break(
            tx,
            run.account,
            "uncovered_quantity",
            &run.run.to_string(),
            if held == 0 {
                "the position is flat"
            } else {
                "protection covers the position"
            },
        )
        .await?;
        return Ok(None);
    }
    let (since, bought): (Option<DateTime<Utc>>, Option<DateTime<Utc>>) = if real {
        sqlx::query_as(
            "SELECT min(s.venue_time), min(s.received_at) FROM (
               SELECT x.venue_time, x.received_at,
                      COALESCE(SUM(x.quantity) OVER (
                        ORDER BY x.venue_time DESC, x.received_at DESC, x.broker_execution_id DESC
                        ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING), 0) AS later
                 FROM desk.execution x
                 JOIN desk.order_intent b USING (tenant_id, account_id, environment, intent_id)
                WHERE b.tenant_id = desk.current_tenant() AND b.run_id = $1
                  AND x.side = 'buy' AND x.status = 'active') s
              WHERE s.later < $2",
        )
        .bind(run.run.as_uuid())
        .bind(held - confirmed)
        .fetch_one(&mut **tx)
        .await?
    } else {
        let latest: Option<DateTime<Utc>> = sqlx::query_scalar(
            "SELECT max(x.venue_time) FROM desk.execution x
               JOIN desk.order_intent b USING (tenant_id, account_id, environment, intent_id)
              WHERE b.tenant_id = desk.current_tenant() AND b.run_id = $1
                AND x.side = 'buy' AND x.status = 'active'",
        )
        .bind(run.run.as_uuid())
        .fetch_one(&mut **tx)
        .await?;
        (latest, None)
    };
    let Some(since) = since else {
        return Ok(None);
    };
    let refused: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.dispatch_attempt a
                  JOIN desk.order_intent i USING (tenant_id, account_id, environment, intent_id)
                 WHERE i.tenant_id = desk.current_tenant() AND i.run_id = $1
                   AND i.kind = 'protective' AND a.outcome = 'rejected'
                   AND (COALESCE(a.native_status, '') LIKE 'local:%'
                        OR COALESCE(a.native_status, '') LIKE 'transient:%')
                   AND a.started_at >= COALESCE($2, '-infinity'::timestamptz))",
    )
    .bind(run.run.as_uuid())
    .bind(bought)
    .fetch_one(&mut **tx)
    .await?;
    let age = (clock - since).num_seconds();
    if (refused || real) && age > STALE_PROTECTION_SECS {
        page_uncovered(
            tx,
            tenant,
            run,
            held,
            format!("uncovered:stale:{}", run.run),
            "protective order not confirmed at the venue",
        )
        .await?;
    }
    Ok(Some(age))
}

/// An execution booked against an order of `run`.
pub(crate) struct Booked<'a> {
    pub intent: IntentId,
    pub kind: &'a str,
    pub execution_id: &'a str,
    pub instrument: &'a str,
    pub qty: i64,
    pub price: Decimal,
    pub at: DateTime<Utc>,
    pub bar: u32,
    pub order_leaves: i64,
    pub decision: Option<Uuid>,
}

/// The close of a Market run's bar at session minute `bar`, from ingested market data: the latest
/// stored bar of the session that starts at or before that minute (R2-11: a minute with no bar,
/// sparse IEX data, still has a close to evaluate the exits against).
async fn market_close(
    tx: &mut Tx<'_>,
    r: &RunRef,
    bar: u32,
) -> Result<Option<Decimal>, StorageError> {
    let Some((symbol, connection)) = &r.market else {
        return Ok(None);
    };
    // The newest stored bar whose minute ended by the end of minute `bar` (one indexed read,
    // `market_data::latest_bar_at_or_before`), never one from before this session.
    let latest = crate::market_data::latest_bar_at_or_before(
        tx,
        domain::ids::ConnectionId::from_uuid(*connection),
        symbol,
        bar_time(r.session_start, bar + 1),
    )
    .await?;
    Ok(latest
        .filter(|b| b.start >= r.session_start)
        .map(|b| b.close))
}

/// A Market position's exit policy, resolved from the strategy's `relative_exit` at the run's
/// entry fills so far (`execution::exit_resolve::resolve_exit_policy_for_fills`). The protective
/// stop is the highest of the new resolution and the previous policy (`previous`, else the
/// approved proposal's): a held position only ever raises its stop (`execution::check_revision`).
///
/// Runs inside the booking transaction, so it never fails on the resolution itself (R3-1): a
/// policy that cannot be re-resolved keeps the previous one (else the approved proposal's) and
/// pages. Only a database error, or a first fill with neither, fails the booking.
///
/// R3-4: at the first fill, an approved stop at or above the average fill price (the market fell
/// through the stop between the snapshot and the fill) is not kept: the stop resolved from the
/// fills alone, below what was paid by construction, is used instead.
async fn market_exit_policy(
    tx: &mut Tx<'_>,
    run: &RunRef,
    decision: Option<Uuid>,
    previous: Option<&Value>,
) -> Result<Value, StorageError> {
    let bad = |what: String| StorageError::Conflict(format!("Market exit policy: {what}"));
    let row: Option<(Uuid, Value)> = sqlx::query_as(
        "SELECT decision_id, proposal FROM desk.decision
          WHERE tenant_id = desk.current_tenant() AND run_id = $1
            AND ($2::uuid IS NULL OR decision_id = $2)
            AND status IN ('approved','auto_authorized')
          ORDER BY created_at DESC LIMIT 1",
    )
    .bind(run.run.as_uuid())
    .bind(decision)
    .fetch_optional(&mut **tx)
    .await?;
    // Ennead_8: the approved terms are the effective ones (an amended stop and Target 2).
    let (amendment, proposal) = match row {
        Some((id, p)) => {
            let a = crate::decisions::amendment(tx, domain::ids::DecisionId::from_uuid(id)).await?;
            let p = crate::decisions::effective_proposal_json(tx, Some(id), p).await?;
            (a, Some(p))
        }
        None => (None, None),
    };
    let amended_stop = amendment.as_ref().map(|a| a.stop_trigger);
    let first_fill = previous.is_none();
    let earlier: Option<ExitPolicy> = previous
        .cloned()
        .or_else(|| proposal.as_ref().map(|p| p["exit_policy"].clone()))
        .and_then(|v| serde_json::from_value(v).ok());
    let resolved = match &proposal {
        Some(p) => resolve_market_exit(tx, run, p).await?,
        None => Err("no approved decision".to_string()),
    };
    // A raised chandelier trail (`ratchet_chandelier`) is carried over a re-resolution: the
    // fill-relative level a later entry fill resolves to never lowers it. Only versions with a
    // chandelier; every other version re-resolves its trail exactly as before.
    let carried_trail = match (previous.is_some(), earlier.as_ref(), &proposal) {
        (true, Some(e), Some(p)) if has_chandelier(tx, p).await? => {
            Some(e.trailing_exit.trigger_close_lte)
        }
        _ => None,
    };
    let policy = match (resolved, earlier) {
        (Ok((mut policy, anchor)), Some(earlier)) => {
            let stop = policy
                .protective_stop
                .trigger
                .max(earlier.protective_stop.trigger);
            if first_fill && stop >= anchor && amended_stop.is_none() {
                // The approved stop is at or above what was paid: keep the fills' own stop.
                tracing::warn!(run = %run.run, %anchor, approved = %earlier.protective_stop.trigger,
                    "first fill at or below the approved stop: stop resolved from the fills");
                policy
            } else if stop >= policy.trailing_exit.trigger_close_lte
                || stop >= policy.scale_out.trigger_close_gte
            {
                // The higher stop would cross a target: keep the earlier geometry whole.
                earlier
            } else {
                policy.protective_stop.trigger = stop;
                policy
            }
        }
        (Ok((policy, _)), None) => policy,
        (Err(reason), Some(earlier)) => {
            tracing::error!(page = "execution", run = %run.run, reason,
                "Market exit policy not re-resolved: the previous policy is kept");
            earlier
        }
        (Err(reason), None) => return Err(bad(reason)),
    };
    let mut policy = policy;
    if let Some(trail) = carried_trail {
        policy.trailing_exit.trigger_close_lte = policy.trailing_exit.trigger_close_lte.max(trail);
    }
    // Ennead_8: the person's amended stop is applied explicitly. The venue stop is the amended
    // stop, or tighter only when the fills' resolution is tighter; it is never looser. A first
    // fill at or below it is not given a looser stop: the supervisor exits it at once
    // (`amended_stop_breached`).
    if let Some(stop) = amended_stop {
        policy.protective_stop.trigger = policy.protective_stop.trigger.max(stop);
    }
    // An amended Target 2 is the person's absolute level, kept over the fill-relative one, but
    // only while it is still above the resolved scale-out (`check_final_target`); otherwise the
    // crew's resolved Target 2 stays and the reason is traced.
    if let (Some(ft), Some(t2)) = (
        policy.final_target.clone(),
        amendment.as_ref().and_then(|a| a.target2),
    ) {
        let mut candidate = policy.clone();
        if let Some(c) = candidate.final_target.as_mut() {
            c.trigger_close_gte = t2;
        }
        let quantity = proposal
            .as_ref()
            .and_then(|p| p["quantity"].as_i64())
            .unwrap_or(i64::MAX);
        match strategy::check_final_target(&candidate, quantity) {
            Ok(()) => policy = candidate,
            Err(e) => {
                tracing::warn!(run = %run.run, amended = %t2, crew = %ft.trigger_close_gte,
                    reason = %e, "amended Target 2 no longer fits the resolved exits");
                let tenant: Uuid = sqlx::query_scalar("SELECT desk.current_tenant()")
                    .fetch_one(&mut **tx)
                    .await?;
                emit(
                    tx,
                    TenantId::from_uuid(tenant),
                    run,
                    Fact {
                        producer: "account.supervisor",
                        key: format!("final_target.kept:{}:{}", run.run, ft.trigger_close_gte),
                        event_type: EventType::ProtectionUpdated,
                        at: Utc::now(),
                        decision,
                        summary: format!(
                            "The amended Target 2 {t2} no longer fits the resolved exits ({e}); \
                             the resolved Target 2 {} is kept.",
                            ft.trigger_close_gte
                        ),
                        payload: json!({ "kind": "final_target_kept",
                                         "amended_target2": fmt2(t2),
                                         "kept_target2": fmt2(ft.trigger_close_gte),
                                         "reason": e.to_string() }),
                        display: None,
                    },
                )
                .await?;
            }
        }
    }
    serde_json::to_value(policy).map_err(|e| bad(e.to_string()))
}

/// The pure resolution of [`market_exit_policy`] with the average fill price, or why it failed.
/// Only database errors are `Err` on the outside.
async fn resolve_market_exit(
    tx: &mut Tx<'_>,
    run: &RunRef,
    proposal: &Value,
) -> Result<Result<(ExitPolicy, Decimal), String>, StorageError> {
    let Some(version) = proposal["strategy_version"].as_str() else {
        return Ok(Err("no strategy version".into()));
    };
    let manifest: Option<Value> = sqlx::query_scalar(
        "SELECT manifest FROM desk.strategy_version WHERE strategy_version_id = $1",
    )
    .bind(version)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(manifest) = manifest else {
        return Ok(Err(format!("strategy version {version} not found")));
    };
    let lot = manifest["sizing"]["lot_size"].as_i64().unwrap_or(1);
    let rel: execution::RelativeExitPolicy =
        match serde_json::from_value(manifest["relative_exit"].clone()) {
            Ok(rel) => rel,
            Err(e) => return Ok(Err(format!("relative exit: {e}"))),
        };
    let fills: Vec<(i64, Decimal, DateTime<Utc>)> = sqlx::query_as(
        "SELECT e.quantity, e.price_usd, e.venue_time FROM desk.execution e
           JOIN desk.order_intent i USING (tenant_id, account_id, environment, intent_id)
          WHERE e.tenant_id = desk.current_tenant() AND i.run_id = $1 AND i.kind = 'entry'
            AND e.status = 'active'
          ORDER BY e.venue_time, e.broker_execution_id",
    )
    .bind(run.run.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    let Some(first) = fills.first().map(|f| f.2) else {
        return Ok(Err("no entry fill".into()));
    };
    let entry: Vec<execution::EntryFill> = fills
        .iter()
        .map(|(quantity, price, _)| execution::EntryFill {
            quantity: *quantity,
            price: *price,
        })
        .collect();
    let approved = proposal["quantity"].as_i64().unwrap_or(0);
    let resolved = execution::exit_resolve::resolve_exit_policy_for_fills(
        &rel,
        &entry,
        crate::market_proposal::tick(),
        lot,
        run.bar_of(first),
        run.last_bar,
        approved,
    )
    .and_then(|policy| Ok((policy, execution::average_entry_price(&entry)?)));
    Ok(resolved.map_err(|e| e.to_string()))
}

/// Position, run status, tape and (when flat) closing, in the booking transaction.
pub(crate) async fn on_fill(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: &RunRef,
    f: &Booked<'_>,
) -> Result<(), StorageError> {
    let buy = f.kind == "entry";
    let existing = load_episode(tx, run.run).await?;
    let held = existing.as_ref().map_or(0, |e| e.held) + if buy { f.qty } else { -f.qty };
    match &existing {
        None => open_episode(tx, tenant, run, f).await?,
        Some(e) => {
            // A Market position re-resolves its exits from all entry fills so far; the stop never
            // moves down.
            if buy && run.is_market() {
                let policy = market_exit_policy(tx, run, f.decision, Some(&e.exit_policy)).await?;
                sqlx::query(
                    "UPDATE desk.position_episode SET exit_policy = $3
                      WHERE tenant_id = $1 AND episode_id = $2",
                )
                .bind(tenant.as_uuid())
                .bind(e.id)
                .bind(policy)
                .execute(&mut **tx)
                .await?;
            }
            // A late entry fill reopens a closed episode; the shares are real.
            sqlx::query(
                "UPDATE desk.position_episode
                    SET held_qty = $3, confirmed_protective_qty = LEAST(confirmed_protective_qty, $3),
                        state = $4, closed_at = NULL
                  WHERE tenant_id = $1 AND episode_id = $2",
            )
            .bind(tenant.as_uuid())
            .bind(e.id)
            .bind(held)
            .bind(if buy { "open" } else { "closing" })
            .execute(&mut **tx)
            .await?;
        }
    }
    let status = if !buy {
        Some(RunStatus::Exiting)
    } else if run.status == RunStatus::Exiting {
        None
    } else if f.order_leaves > 0 {
        Some(RunStatus::PartialFill)
    } else {
        Some(RunStatus::Open)
    };
    if let Some(status) = status {
        set_status(tx, run.run, status).await?;
    }
    if buy && held > 0 {
        // A late buy fill on a run that already ended: the shares are real, so the run is
        // supervised again (the status above is no longer terminal; the clock steps once more and
        // the supervisor places protection). Only ever reopens a run that holds shares.
        sqlx::query(
            "UPDATE desk.run_clock SET terminal = false, updated_at = now()
              WHERE tenant_id = $1 AND run_id = $2 AND terminal",
        )
        .bind(tenant.as_uuid())
        .bind(run.run.as_uuid())
        .execute(&mut **tx)
        .await?;
    }
    let template = match (buy, buy && f.order_leaves > 0, !buy && held > 0) {
        (true, true, _) => "fill.partial",
        (true, false, _) => "fill.entry_complete",
        (false, _, true) => "fill.first_exit",
        (false, _, false) => "fill.closed",
    };
    let signed = if buy { f.qty } else { -f.qty };
    let display = tape(
        run,
        template,
        f.bar,
        &[
            ("fill_qty", f.qty.to_string()),
            ("price", dollars(f.price)),
            ("leaves_qty", f.order_leaves.to_string()),
            ("held_qty", held.to_string()),
        ],
        signed,
        f.price,
    )?;
    emit(
        tx,
        tenant,
        run,
        Fact {
            producer: "account.gateway",
            key: format!("{template}:{}", f.execution_id),
            event_type: EventType::FillBooked,
            at: f.at,
            decision: f.decision,
            summary: display.detail.clone(),
            payload: json!({ "execution_id": f.execution_id, "intent_id": f.intent,
                             "side": if buy { "buy" } else { "sell" }, "quantity": f.qty,
                             "price": fmt2(f.price), "held_qty": held,
                             "leaves_qty": f.order_leaves }),
            display: Some(display),
        },
    )
    .await?;
    refresh_desired(tx, run.run).await?;
    if buy {
        // A stop still waiting to be sent (it waits while the entry works) carries every share
        // held when it leaves, never the smaller quantity it was queued with: the booking that
        // completes the entry resizes it in the same transaction. A simulator stop is resized
        // by the supervisor as before.
        sqlx::query(
            "UPDATE desk.order_intent p SET quantity = e.desired_protective_qty,
                    leaves_qty = e.desired_protective_qty, updated_at = now()
               FROM desk.position_episode e
              WHERE p.tenant_id = desk.current_tenant() AND p.run_id = $1 AND p.kind = 'protective'
                AND p.state = 'ready' AND p.gateway <> 'simulator' AND p.filled_qty = 0
                AND e.tenant_id = p.tenant_id AND e.run_id = p.run_id
                AND e.desired_protective_qty > p.quantity",
        )
        .bind(run.run.as_uuid())
        .execute(&mut **tx)
        .await?;
    }
    if !buy && held == 0 {
        close_if_flat(tx, tenant, run.run, f.at).await?;
    }
    Ok(())
}

async fn open_episode(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: &RunRef,
    f: &Booked<'_>,
) -> Result<(), StorageError> {
    // The policy is pinned at the first fill: from the approved proposal, else the session.
    let proposed: Option<Value> = sqlx::query_scalar(
        "SELECT proposal->'exit_policy' FROM desk.decision WHERE tenant_id = $1 AND decision_id = $2",
    )
    .bind(tenant.as_uuid())
    .bind(f.decision)
    .fetch_optional(&mut **tx)
    .await?
    .flatten();
    // Ennead_8: the episode pins the effective policy (the amended stop and Target 2,
    // `negotiate::effective_policy`), never the crew's when the person changed the plan.
    let proposed = match (proposed, f.decision) {
        (Some(mut p), Some(id)) => {
            if let Some(a) =
                crate::decisions::amendment(tx, domain::ids::DecisionId::from_uuid(id)).await?
            {
                crate::decisions::apply_to_policy_json(&mut p, &a);
            }
            Some(p)
        }
        (p, _) => p,
    };
    let policy = if run.is_market() {
        // A Market run resolves its strategy's relative exits from its own fills.
        market_exit_policy(tx, run, f.decision, None).await?
    } else {
        let fx = run.session()?;
        match proposed.filter(|p| serde_json::from_value::<ExitPolicy>(p.clone()).is_ok()) {
            Some(p) => p,
            None => serde_json::to_value(&fx.exit_policy)
                .map_err(|e| StorageError::Conflict(e.to_string()))?,
        }
    };
    let strategy: String = sqlx::query_scalar(
        "SELECT COALESCE(
            (SELECT proposal->>'strategy_version' FROM desk.decision
              WHERE tenant_id = $1 AND decision_id = $2),
            (SELECT v.strategy_version_ids[1] FROM desk.mandate_version v
               JOIN desk.workflow_run r ON r.tenant_id = v.tenant_id AND r.mandate_id = v.mandate_id
                    AND r.mandate_revision = v.revision
              WHERE r.tenant_id = $1 AND r.run_id = $3))",
    )
    .bind(tenant.as_uuid())
    .bind(f.decision)
    .bind(run.run.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    let episode = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO desk.position_episode
           (tenant_id, episode_id, account_id, environment, mandate_id, run_id, instrument_id,
            strategy_version_id, exit_policy, held_qty, desired_protective_qty,
            confirmed_protective_qty, state, opened_at)
         VALUES ($1,$2,$3,$4::desk.environment,$5,$6,$7,$8,$9,$10,$10,0,'open',$11)",
    )
    .bind(tenant.as_uuid())
    .bind(episode)
    .bind(run.account.as_uuid())
    .bind(run.env.as_str())
    .bind(run.mandate.as_uuid())
    .bind(run.run.as_uuid())
    .bind(f.instrument)
    .bind(strategy)
    .bind(policy)
    .bind(f.qty)
    .bind(f.at)
    .execute(&mut **tx)
    .await?;
    emit(
        tx,
        tenant,
        run,
        Fact {
            producer: "account.gateway",
            key: format!("position.opened:{episode}"),
            event_type: EventType::PositionOpened,
            at: f.at,
            decision: f.decision,
            summary: format!("Position opened with {} shares.", f.qty),
            payload: json!({ "episode_id": episode, "quantity": f.qty }),
            display: None,
        },
    )
    .await?;
    // Queued now, but not leasable before the review bar (`release_watch`).
    enqueue(tx, tenant, run, "run.watch", "watch").await?;
    sqlx::query(
        "UPDATE desk.research_job SET next_attempt_at = 'infinity'
          WHERE tenant_id = $1 AND run_id = $2 AND kind = 'run.watch' AND status = 'pending'",
    )
    .bind(tenant.as_uuid())
    .bind(run.run.as_uuid())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Closes the episode once nothing is held and the entry can no longer fill: run `Closed`, receipt
/// settled, outcome review queued.
pub(crate) async fn close_if_flat(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run_id: RunId,
    at: DateTime<Utc>,
) -> Result<(), StorageError> {
    let run = load_run(tx, run_id).await?;
    let Some(episode) = load_episode(tx, run_id).await? else {
        return Ok(());
    };
    // S4 (Fable wave-2 #1): a booked fill may finish an operator command, also when it closes the
    // run, after which no supervise tick re-drives it.
    crate::position_commands::advance_in_tx(tx, &run).await?;
    if episode.held == 0 {
        // Nothing is left to protect: the uncovered-shares page is over.
        resolve_break(
            tx,
            run.account,
            "uncovered_quantity",
            &run_id.to_string(),
            "the position is flat",
        )
        .await?;
    }
    if episode.closed {
        return Ok(());
    }
    let live = live_orders(tx, run_id).await?;
    if episode.held > 0 {
        return Ok(());
    }
    // Nothing is left to sell: no stop or exit may stay live or waiting in the outbox.
    for o in live.iter().filter(|o| o.kind != "entry") {
        if is_adjustable(&o.state) {
            cancel_order(tx, o.intent).await?;
        } else if matches!(o.state.as_str(), "submitting" | "replace_pending") {
            // Claimed once the venue has answered the command in flight.
            queue(tx, o.intent, "cancel.requested").await?;
        }
    }
    if let Some(entry) = live.iter().find(|o| o.kind == "entry") {
        if matches!(entry.state.as_str(), "acknowledged" | "partially_filled") {
            cancel_order(tx, entry.intent).await?;
        }
        return Ok(());
    }
    // Nothing was ever sold: a cancelled entry without fills is not a closed trade.
    let sold: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.order_intent WHERE tenant_id = $1 AND run_id = $2
            AND side = 'sell' AND filled_qty > 0)",
    )
    .bind(tenant.as_uuid())
    .bind(run_id.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    if !sold {
        return Ok(());
    }
    sqlx::query(
        "UPDATE desk.position_episode SET state = 'closed', held_qty = 0, desired_protective_qty = 0,
                confirmed_protective_qty = 0, closed_at = $3
          WHERE tenant_id = $1 AND episode_id = $2",
    )
    .bind(tenant.as_uuid())
    .bind(episode.id)
    .bind(at)
    .execute(&mut **tx)
    .await?;
    set_status(tx, run_id, RunStatus::Closed).await?;
    emit(
        tx,
        tenant,
        &run,
        Fact {
            producer: "account.gateway",
            key: format!("position.closed:{}", episode.id),
            event_type: EventType::PositionClosed,
            at,
            decision: None,
            summary: "Position closed; the account holds no shares for this run.".into(),
            payload: json!({ "episode_id": episode.id }),
            display: None,
        },
    )
    .await?;
    crate::settlement::settle_receipt(tx, tenant, run_id).await?;
    // A position closed before its review bar still gets the monitor's step first.
    release_watch(tx, tenant, run_id).await?;
    enqueue(tx, tenant, &run, "run.review", "review").await
}
