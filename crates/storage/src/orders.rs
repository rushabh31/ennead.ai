//! Owner: task B2. Order journal and the account commands: pause, resume, cancel, flatten.
use crate::decisions::{self, api, api_retry, invalid, replay, to_json, PrincipalCtx};
use crate::research::timestamp;
use crate::trace::{self, NewEvent};
use crate::tx::{self, Tx};
use crate::{activity, admission, idempotency, reconcile, StorageError};
use chrono::{DateTime, Duration, Utc};
use domain::enums::{Environment, OrderState, RunStatus};
use domain::error::{ApiError, ErrorCode, RetryClass};
use domain::events::EventType;
use domain::ids::{AccountId, IntentId, MandateId, RunId, TenantId};
use domain::money::serde_money2;
use execution::{ExecFact, FlattenPlan, OrderView, PositionView, Side};
use futures::FutureExt;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

domain::string_enum!(IntentKind { Entry => "entry", Exit => "exit", Protective => "protective", Flatten => "flatten" });
domain::string_enum!(OrderType { Limit => "limit", Market => "market", Stop => "stop" });

/// OpenAPI `OrderSummary`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrderSummaryDto {
    pub intent_id: IntentId,
    pub kind: IntentKind,
    pub side: Side,
    pub order_type: OrderType,
    pub quantity: i64,
    pub filled_qty: i64,
    pub leaves_qty: i64,
    pub state: OrderState,
    #[serde(with = "serde_money2::option")]
    pub limit_price: Option<Decimal>,
    #[serde(with = "serde_money2::option")]
    pub stop_price: Option<Decimal>,
    pub broker_order_id: Option<String>,
    pub gateway: String,
    pub cancelable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel_disposition: Option<String>,
}

/// OpenAPI `OrderJournal`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrderJournalDto {
    pub items: Vec<JournalRunDto>,
    pub account: JournalAccountDto,
    pub broker_read_at: Option<String>,
    pub open_breaks: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JournalRunDto {
    pub run_id: RunId,
    pub display_id: String,
    pub instrument: String,
    pub status: RunStatus,
    pub shares_held: i64,
    pub orders: Vec<OrderSummaryDto>,
    pub protection: ProtectionDto,
    pub reservation: ReservationStateDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unknown_submissions: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProtectionDto {
    pub confirmed_qty: i64,
    pub desired_qty: i64,
    pub uncovered_qty: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_confirmed_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReservationStateDto {
    #[serde(with = "serde_money2")]
    pub reserved: Decimal,
    #[serde(with = "serde_money2")]
    pub remaining: Decimal,
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JournalAccountDto {
    pub paused: bool,
    pub pause_epoch: i64,
    pub egress_enabled: bool,
}

/// OpenAPI `PauseResult`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PauseResultDto {
    pub account_id: AccountId,
    pub paused: bool,
    pub pause_epoch: i64,
    pub in_flight: i64,
}

/// OpenAPI `FlattenPlan`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlattenPlanDto {
    pub plan_digest: String,
    pub account_id: AccountId,
    pub lines: Vec<FlattenLineDto>,
    pub cancels: Vec<IntentId>,
    pub blocked_reasons: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlattenLineDto {
    pub instrument_id: String,
    pub sell_qty: i64,
    pub held_qty: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mandate_id: Option<MandateId>,
}

/// States of an order that may still trade.
const OPEN_STATES: [OrderState; 8] = [
    OrderState::RiskAccepted,
    OrderState::Ready,
    OrderState::Submitting,
    OrderState::Acknowledged,
    OrderState::PartiallyFilled,
    OrderState::CancelPending,
    OrderState::ReplacePending,
    OrderState::SubmissionUnknown,
];

/// States a user cancel can target. A submission in progress or of unknown outcome must first be
/// resolved by the worker.
fn cancelable_state(state: OrderState) -> bool {
    matches!(
        state,
        OrderState::RiskAccepted
            | OrderState::Ready
            | OrderState::Acknowledged
            | OrderState::PartiallyFilled
    )
}

fn open_states() -> Vec<String> {
    OPEN_STATES.iter().map(|s| s.as_str().to_string()).collect()
}

/// Protective orders belong to the supervisor and cannot be cancelled by a user.
const SUMMARY_SQL: &str =
    "SELECT i.intent_id, i.run_id, i.kind, i.side, i.order_type, i.quantity, i.filled_qty,
            i.leaves_qty, i.state, i.limit_usd, i.stop_usd, i.broker_order_id, i.gateway,
            i.mandate_id, i.account_id, i.environment::text AS env, i.updated_at,
            EXISTS (SELECT 1 FROM desk.outbox o
                     WHERE o.tenant_id = i.tenant_id AND o.account_id = i.account_id
                       AND o.environment = i.environment AND o.intent_id = i.intent_id
                       AND o.event_type = 'cancel.requested') AS cancel_requested
       FROM desk.order_intent i
      WHERE i.tenant_id = desk.current_tenant()";

fn side(s: &str) -> Side {
    if s == "sell" {
        Side::Sell
    } else {
        Side::Buy
    }
}

fn disposition(state: OrderState, cancel_requested: bool) -> Option<String> {
    match state {
        OrderState::Filled if cancel_requested => Some("too_late_filled".into()),
        OrderState::Canceled if cancel_requested => Some("canceled".into()),
        _ => None,
    }
}

fn summary(r: &PgRow) -> Result<OrderSummaryDto, StorageError> {
    let state: OrderState = r.try_get::<String, _>("state")?.parse()?;
    let kind: IntentKind = r.try_get::<String, _>("kind")?.parse()?;
    Ok(OrderSummaryDto {
        intent_id: IntentId::from_uuid(r.try_get("intent_id")?),
        kind,
        side: side(r.try_get::<String, _>("side")?.as_str()),
        order_type: r.try_get::<String, _>("order_type")?.parse()?,
        quantity: r.try_get("quantity")?,
        filled_qty: r.try_get("filled_qty")?,
        leaves_qty: r.try_get("leaves_qty")?,
        state,
        limit_price: r.try_get("limit_usd")?,
        stop_price: r.try_get("stop_usd")?,
        broker_order_id: r.try_get("broker_order_id")?,
        gateway: r.try_get("gateway")?,
        cancelable: kind != IntentKind::Protective && cancelable_state(state),
        cancel_disposition: disposition(state, r.try_get("cancel_requested")?),
    })
}

async fn run_orders(tx: &mut Tx<'_>, run: RunId) -> Result<Vec<PgRow>, StorageError> {
    let sql = format!("{SUMMARY_SQL} AND i.run_id = $1 ORDER BY i.created_at, i.intent_id");
    Ok(sqlx::query(&sql)
        .bind(run.as_uuid())
        .fetch_all(&mut **tx)
        .await?)
}

async fn journal_run(
    tx: &mut Tx<'_>,
    run: RunId,
    display_id: String,
    instrument: Option<String>,
    status: RunStatus,
) -> Result<JournalRunDto, StorageError> {
    let rows = run_orders(tx, run).await?;
    let orders = rows.iter().map(summary).collect::<Result<Vec<_>, _>>()?;
    let signed = |o: &OrderSummaryDto| match o.side {
        Side::Buy => o.filled_qty,
        Side::Sell => -o.filled_qty,
    };
    let episode: Option<(i64, i64)> = sqlx::query_as(
        "SELECT held_qty, confirmed_protective_qty FROM desk.position_episode
          WHERE tenant_id = desk.current_tenant() AND run_id = $1",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let (held, confirmed) = episode.unwrap_or_else(|| (orders.iter().map(signed).sum(), 0));
    // Shares an open exit already covers need no stop (accounting.json#protection_vectors).
    let pending_exit: i64 = orders
        .iter()
        .filter(|o| matches!(o.kind, IntentKind::Exit | IntentKind::Flatten))
        .filter(|o| OPEN_STATES.contains(&o.state))
        .map(|o| o.leaves_qty)
        .sum();
    let desired = (held - pending_exit).max(0);
    let last_confirmed: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT MAX(updated_at) FROM desk.order_intent
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND kind = 'protective'
            AND broker_order_id IS NOT NULL",
    )
    .bind(run.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    let reservation: Option<(Decimal, Decimal, String)> = sqlx::query_as(
        "SELECT v.reserved_usd, v.remaining_usd, v.state FROM desk.risk_reservation v
           JOIN desk.order_intent i USING (tenant_id, account_id, environment, intent_id)
          WHERE v.tenant_id = desk.current_tenant() AND i.run_id = $1 AND i.kind = 'entry'
          ORDER BY i.created_at DESC LIMIT 1",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let (reserved, remaining, state) =
        reservation.unwrap_or_else(|| (Decimal::ZERO, Decimal::ZERO, "released".into()));
    let unknown = orders
        .iter()
        .filter(|o| o.state == OrderState::SubmissionUnknown)
        .count() as i64;
    Ok(JournalRunDto {
        run_id: run,
        display_id,
        instrument: instrument.unwrap_or_default(),
        status,
        shares_held: held,
        protection: ProtectionDto {
            confirmed_qty: confirmed,
            desired_qty: desired,
            uncovered_qty: (desired - confirmed).max(0),
            last_confirmed_at: last_confirmed.map(timestamp),
        },
        reservation: ReservationStateDto {
            reserved,
            remaining,
            state,
        },
        unknown_submissions: Some(unknown),
        orders,
    })
}

async fn account_row(
    tx: &mut Tx<'_>,
    account: AccountId,
    lock: bool,
) -> Result<(Environment, JournalAccountDto), StorageError> {
    let sql = format!(
        "SELECT environment::text, paused, pause_epoch, egress_enabled FROM desk.account
          WHERE tenant_id = desk.current_tenant() AND account_id = $1{}",
        if lock { " FOR UPDATE" } else { "" }
    );
    let (env, paused, pause_epoch, egress_enabled): (String, bool, i64, bool) =
        sqlx::query_as(&sql)
            .bind(account.as_uuid())
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(StorageError::NotFound("account"))?;
    Ok((
        env.parse()?,
        JournalAccountDto {
            paused,
            pause_epoch,
            egress_enabled,
        },
    ))
}

/// Runs with an active or closed order lifecycle, newest first.
/// The journal items of the account's runs that reached an order (`only`: that one run), newest
/// first.
pub(crate) async fn journal_runs(
    tx: &mut Tx<'_>,
    account: AccountId,
    only: Option<RunId>,
) -> Result<Vec<JournalRunDto>, StorageError> {
    let runs: Vec<(Uuid, String, String, Option<String>)> = sqlx::query_as(
        "SELECT r.run_id, r.display_id, r.status,
                (SELECT d.proposal->>'symbol' FROM desk.decision d
                  WHERE d.tenant_id = r.tenant_id AND d.run_id = r.run_id
                    AND d.status IN ('approved','auto_authorized') LIMIT 1)
           FROM desk.workflow_run r
          WHERE r.tenant_id = desk.current_tenant() AND r.account_id = $1
            AND r.status IN ('Accepted','Partial fill','Open','Exiting','Closed')
            AND ($2::uuid IS NULL OR r.run_id = $2)
          ORDER BY r.created_at DESC, length(r.display_id) DESC, r.display_id DESC",
    )
    .bind(account.as_uuid())
    .bind(only.map(|r| r.as_uuid()))
    .fetch_all(&mut **tx)
    .await?;
    let mut items = Vec::with_capacity(runs.len());
    for (run, display_id, status, symbol) in runs {
        let item = journal_run(
            tx,
            RunId::from_uuid(run),
            display_id,
            symbol,
            status.parse()?,
        )
        .await?;
        items.push(item);
    }
    Ok(items)
}

pub async fn journal(tx: &mut Tx<'_>, account: AccountId) -> Result<OrderJournalDto, StorageError> {
    let (_, state) = account_row(tx, account, false).await?;
    let items = journal_runs(tx, account, None).await?;
    let broker_read_at: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT MAX(c.updated_at) FROM desk.broker_cursor c
           JOIN desk.broker_connection b USING (tenant_id, connection_id)
          WHERE c.tenant_id = desk.current_tenant() AND b.account_id = $1",
    )
    .bind(account.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    let open_breaks: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM desk.reconciliation_break
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND status = 'open'",
    )
    .bind(account.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    Ok(OrderJournalDto {
        items,
        account: state,
        broker_read_at: broker_read_at.map(timestamp),
        open_breaks,
    })
}

// ---------------------------------------------------------------------------------------------
// pause / resume
// ---------------------------------------------------------------------------------------------

struct Command {
    key: String,
    reason: String,
}

async fn pause_in_tx(
    tx: &mut Tx<'_>,
    p: &PrincipalCtx,
    account: AccountId,
    c: &Command,
    pause: bool,
) -> Result<PauseResultDto, StorageError> {
    let action = if pause { "pause" } else { "resume" };
    let scope = format!("POST /v1/accounts/{account}/{action}");
    let hash = idempotency::request_hash(&json!({ "reason": c.reason }));
    if let Some(prior) = replay(tx, &scope, &c.key, &hash).await? {
        return Ok(prior);
    }
    let (env, state) = account_row(tx, account, true).await?;
    if !pause {
        if !state.egress_enabled {
            return Err(api_retry(
                ErrorCode::Paused,
                "Broker egress is disabled. Reconcile before resuming.",
                RetryClass::AfterReconcile,
            ));
        }
        if admission::critical_break(tx, account).await? {
            return Err(api_retry(
                ErrorCode::Paused,
                "A critical reconciliation break is open. Resolve it before resuming.",
                RetryClass::AfterReconcile,
            ));
        }
        if reconcile::awaits_venue_recheck(tx, account).await? {
            return Err(api_retry(
                ErrorCode::Paused,
                "A written-off venue difference has not been compared again. Wait for the account worker's next reconciliation.",
                RetryClass::AfterReconcile,
            ));
        }
    }
    // Orders already at the broker cannot be recalled by a pause.
    let in_flight: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM desk.order_intent
          WHERE tenant_id = desk.current_tenant() AND account_id = $1
            AND state IN ('submitting','acknowledged','partially_filled','submission_unknown')",
    )
    .bind(account.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    let mut epoch = state.pause_epoch;
    if state.paused != pause {
        epoch += 1;
        sqlx::query(
            "UPDATE desk.account SET paused = $2, pause_epoch = $3
              WHERE tenant_id = desk.current_tenant() AND account_id = $1",
        )
        .bind(account.as_uuid())
        .bind(pause)
        .bind(epoch)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "INSERT INTO desk.pause_event (tenant_id, account_id, environment, pause_epoch,
               action, scope, reason, actor_user_id, in_flight)
             VALUES ($1,$2,$3::desk.environment,$4,$5,'account',$6,$7,$8)",
        )
        .bind(p.tenant.as_uuid())
        .bind(account.as_uuid())
        .bind(env.as_str())
        .bind(epoch)
        .bind(action)
        .bind(&c.reason)
        .bind(p.user.map(|u| u.as_uuid()))
        .bind(i32::try_from(in_flight).map_err(|e| invalid(e.to_string()))?)
        .execute(&mut **tx)
        .await?;
        // The Ennead activity row (kind Risk), once per change, with who and why.
        let actor = crate::workspace::actor_name(tx, p.user).await?;
        let what = if pause {
            "Paused all new entries"
        } else {
            "Resumed entries"
        };
        let message = format!(
            "{} · {what} by {actor}: {}",
            crate::workspace::book_label(env),
            c.reason
        );
        crate::workspace::log_by(tx, p.tenant, "Risk", &message, Some(env), &actor).await?;
    }
    let result = PauseResultDto {
        account_id: account,
        paused: pause,
        pause_epoch: epoch,
        in_flight,
    };
    let body = to_json(&result)?;
    idempotency::store(tx, p.tenant, &scope, &c.key, &hash, 200, &body).await?;
    Ok(result)
}

/// Pauses (`pause = true`) or resumes new exposure on an account. Protection keeps running.
pub async fn pause_account(
    pool: &PgPool,
    p: &PrincipalCtx,
    account: AccountId,
    reason: &str,
    idem_key: &str,
    pause: bool,
) -> Result<PauseResultDto, StorageError> {
    if reason.is_empty() {
        return Err(api(ErrorCode::Validation, "A reason is required."));
    }
    let p = *p;
    if !pause {
        // Resume only on books that balance now: the sweep reopens the critical break of a
        // difference that is still there, whatever was dispositioned, and commits it.
        reconcile::sweep(pool, p.tenant, account).await?;
    }
    let command = Arc::new(Command {
        key: idem_key.into(),
        reason: reason.into(),
    });
    tx::with_retry(pool, p.tenant, move |t| {
        let c = command.clone();
        async move { pause_in_tx(t, &p, account, &c, pause).await }.boxed()
    })
    .await
}

// ---------------------------------------------------------------------------------------------
// cancel
// ---------------------------------------------------------------------------------------------

async fn order_row(tx: &mut Tx<'_>, intent: IntentId) -> Result<PgRow, StorageError> {
    let sql = format!("{SUMMARY_SQL} AND i.intent_id = $1");
    sqlx::query(&sql)
        .bind(intent.as_uuid())
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(StorageError::NotFound("order"))
}

/// A trace event for a run's order, if the order belongs to a run.
async fn order_event(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: RunId,
    event_type: EventType,
    key: String,
    summary: String,
    payload: Value,
) -> Result<(), StorageError> {
    let row = decisions::load_run(tx, run).await?;
    let ev: NewEvent = decisions::account_event(&row, None, event_type, key, summary, payload);
    trace::append(tx, tenant, ev).await?;
    Ok(())
}

/// State `cancel_pending` plus a `cancel.requested` outbox row. The worker resolves it, locally
/// when the order was never sent.
async fn mark_cancel(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    intent: IntentId,
) -> Result<(), StorageError> {
    let row = order_row(tx, intent).await?;
    let account: Uuid = row.try_get("account_id")?;
    let env: String = row.try_get("env")?;
    let run: Option<Uuid> = row.try_get("run_id")?;
    sqlx::query(
        "UPDATE desk.order_intent SET state = 'cancel_pending', updated_at = now()
          WHERE tenant_id = desk.current_tenant() AND intent_id = $1",
    )
    .bind(intent.as_uuid())
    .execute(&mut **tx)
    .await?;
    // A cancel the broker rejected earlier is queued again.
    sqlx::query(
        "INSERT INTO desk.outbox (tenant_id, account_id, environment, intent_id, event_type)
         VALUES ($1,$2,$3::desk.environment,$4,'cancel.requested')
         ON CONFLICT (tenant_id, account_id, environment, intent_id, event_type)
         DO UPDATE SET published_at = NULL, lease_owner = NULL, lease_epoch = NULL,
                       lease_expires_at = NULL, seq = DEFAULT",
    )
    .bind(tenant.as_uuid())
    .bind(account)
    .bind(env)
    .bind(intent.as_uuid())
    .execute(&mut **tx)
    .await?;
    if let Some(run) = run {
        order_event(
            tx,
            tenant,
            RunId::from_uuid(run),
            EventType::OrderCancelRequested,
            format!("{intent}:{}", Uuid::new_v4().simple()),
            "Cancel requested.".into(),
            json!({ "intent_id": intent }),
        )
        .await?;
    }
    Ok(())
}

async fn cancel_in_tx(
    tx: &mut Tx<'_>,
    p: &PrincipalCtx,
    intent: IntentId,
    key: &str,
) -> Result<OrderSummaryDto, StorageError> {
    let scope = format!("POST /v1/orders/{intent}/cancel");
    let hash = idempotency::request_hash(&json!({}));
    if let Some(prior) = replay(tx, &scope, key, &hash).await? {
        return Ok(prior);
    }
    let head = order_row(tx, intent).await?;
    account_row(tx, AccountId::from_uuid(head.try_get("account_id")?), true).await?;
    let current = summary(&order_row(tx, intent).await?)?;
    if current.state != OrderState::CancelPending {
        if !current.cancelable {
            return Err(StorageError::Conflict(format!(
                "A {} order in state {} cannot be canceled.",
                current.kind, current.state
            )));
        }
        mark_cancel(tx, p.tenant, intent).await?;
        // One Execution row per cancel request (a repeat finds it cancel-pending: no row).
        let run: Option<String> = sqlx::query_scalar(
            "SELECT r.display_id FROM desk.order_intent i
               JOIN desk.workflow_run r ON r.tenant_id = i.tenant_id AND r.run_id = i.run_id
              WHERE i.tenant_id = desk.current_tenant() AND i.intent_id = $1",
        )
        .bind(intent.as_uuid())
        .fetch_optional(&mut **tx)
        .await?;
        let actor = crate::workspace::actor_name(tx, p.user).await?;
        let env: Environment = head.try_get::<String, _>("env")?.parse()?;
        let message = format!(
            "{} · Working order cancel requested by {actor} ({} order, {} shares open)",
            run.as_deref().unwrap_or("Order"),
            current.kind,
            current.leaves_qty
        );
        crate::workspace::log_by(tx, p.tenant, "Execution", &message, Some(env), &actor).await?;
    }
    let result = summary(&order_row(tx, intent).await?)?;
    let body = to_json(&result)?;
    idempotency::store(tx, p.tenant, &scope, key, &hash, 202, &body).await?;
    Ok(result)
}

/// Requests the cancel of one working order; the broker's acknowledgement completes it.
pub async fn request_cancel(
    pool: &PgPool,
    p: &PrincipalCtx,
    intent: IntentId,
    idem_key: &str,
) -> Result<OrderSummaryDto, StorageError> {
    let (p, key) = (*p, Arc::new(idem_key.to_string()));
    tx::with_retry(pool, p.tenant, move |t| {
        let key = key.clone();
        async move { cancel_in_tx(t, &p, intent, &key).await }.boxed()
    })
    .await
}

// ---------------------------------------------------------------------------------------------
// flatten
// ---------------------------------------------------------------------------------------------

/// What the pure planner reads: held positions, working orders and whether the market is open.
async fn flatten_inputs(
    tx: &mut Tx<'_>,
    account: AccountId,
    mandate: Option<MandateId>,
) -> Result<(Vec<PositionView>, Vec<OrderView>, bool), StorageError> {
    let mandate = mandate.map(|m| m.as_uuid());
    let held: Vec<(String, Uuid, i64)> = sqlx::query_as(
        "SELECT instrument_id, mandate_id, SUM(held_qty)::bigint FROM desk.position_episode
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND state <> 'closed'
            AND held_qty > 0 AND ($2::uuid IS NULL OR mandate_id = $2)
          GROUP BY instrument_id, mandate_id ORDER BY instrument_id, mandate_id",
    )
    .bind(account.as_uuid())
    .bind(mandate)
    .fetch_all(&mut **tx)
    .await?;
    let positions = held
        .into_iter()
        .map(|(instrument_id, mandate, held_qty)| PositionView {
            instrument_id,
            mandate_id: MandateId::from_uuid(mandate),
            held_qty,
        })
        .collect();
    let sql = format!(
        "{SUMMARY_SQL} AND i.account_id = $1 AND i.state = ANY($2)
           AND ($3::uuid IS NULL OR i.mandate_id = $3)
         ORDER BY i.created_at, i.intent_id"
    );
    let rows = sqlx::query(&sql)
        .bind(account.as_uuid())
        .bind(open_states())
        .bind(mandate)
        .fetch_all(&mut **tx)
        .await?;
    let mut orders = Vec::with_capacity(rows.len());
    for r in &rows {
        let o = summary(r)?;
        let executions: Vec<(String, i64, Decimal, Decimal, DateTime<Utc>)> = sqlx::query_as(
            "SELECT broker_execution_id, quantity, price_usd, fee_usd, venue_time
               FROM desk.execution
              WHERE tenant_id = desk.current_tenant() AND intent_id = $1 AND status <> 'busted'
              ORDER BY venue_time, broker_execution_id",
        )
        .bind(o.intent_id.as_uuid())
        .fetch_all(&mut **tx)
        .await?;
        orders.push(OrderView {
            intent_id: o.intent_id,
            side: o.side,
            quantity: o.quantity,
            state: o.state,
            filled_qty: o.filled_qty,
            leaves_qty: o.leaves_qty,
            broker_order_id: o.broker_order_id,
            executions: executions
                .into_iter()
                .map(|(execution_id, qty, price, fee, at)| ExecFact {
                    execution_id,
                    qty,
                    price,
                    fee,
                    at,
                })
                .collect(),
            cancel_requested: r.try_get("cancel_requested")?,
            cancel_disposition: o.cancel_disposition,
        });
    }
    // A simulated session is closed once every run holding a simulator position has ended its
    // clock. A position at a real venue is never gated by its run's clock (R-D 6): a flatten only
    // reduces risk, the venue keeps its own hours and a sell sent while it is shut is queued
    // there. The venue is the one the position's entry went to, as `execute_flatten` reads it; an
    // unknown venue is not a simulator either.
    let (holding, trading): (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COUNT(*) FILTER (WHERE NOT c.terminal AND c.bar < c.last_bar)
           FROM (SELECT e.tenant_id, e.run_id,
                        (SELECT i.gateway FROM desk.order_intent i
                          WHERE i.tenant_id = e.tenant_id AND i.run_id = e.run_id
                            AND i.instrument_id = e.instrument_id
                          ORDER BY (i.kind = 'entry' AND i.filled_qty > 0) DESC,
                                   (i.kind = 'entry') DESC, i.created_at
                          LIMIT 1) AS gateway
                   FROM desk.position_episode e
                  WHERE e.tenant_id = desk.current_tenant() AND e.account_id = $1
                    AND e.state <> 'closed' AND e.held_qty > 0
                    AND ($2::uuid IS NULL OR e.mandate_id = $2)) h
           JOIN desk.run_clock c USING (tenant_id, run_id)
          WHERE h.gateway = 'simulator'",
    )
    .bind(account.as_uuid())
    .bind(mandate)
    .fetch_one(&mut **tx)
    .await?;
    Ok((positions, orders, holding == trading))
}

fn plan_dto(account: AccountId, plan: &FlattenPlan, status: Option<Value>) -> FlattenPlanDto {
    FlattenPlanDto {
        plan_digest: plan.digest.clone(),
        account_id: account,
        lines: plan
            .lines
            .iter()
            .map(|l| FlattenLineDto {
                instrument_id: l.instrument_id.clone(),
                sell_qty: l.sell_qty,
                held_qty: l.held_qty,
                mandate_id: Some(l.mandate_id),
            })
            .collect(),
        cancels: plan.cancels.clone(),
        blocked_reasons: plan.blocked_reasons.clone(),
        status,
    }
}

async fn current_plan(
    tx: &mut Tx<'_>,
    account: AccountId,
    mandate: Option<MandateId>,
) -> Result<FlattenPlan, StorageError> {
    let (positions, orders, market_open) = flatten_inputs(tx, account, mandate).await?;
    Ok(execution::plan_flatten(&positions, &orders, market_open))
}

/// A risk-reducing liquidation plan on current quantities. No effect.
pub async fn preview_flatten(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    mandate: Option<MandateId>,
) -> Result<FlattenPlanDto, StorageError> {
    let mut t = tx::scoped_snapshot(pool, tenant).await?;
    account_row(&mut t, account, false).await?;
    let plan = current_plan(&mut t, account, mandate).await?;
    Ok(plan_dto(account, &plan, None))
}

/// The plan whose digest the user confirmed: the account-wide one or one of a single mandate.
async fn confirmed_plan(
    tx: &mut Tx<'_>,
    account: AccountId,
    digest: &str,
) -> Result<FlattenPlan, StorageError> {
    let all = current_plan(tx, account, None).await?;
    if all.digest == digest {
        return Ok(all);
    }
    let mandates: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT mandate_id FROM desk.position_episode
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND state <> 'closed'
          ORDER BY mandate_id",
    )
    .bind(account.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    for mandate in mandates {
        let plan = current_plan(tx, account, Some(MandateId::from_uuid(mandate))).await?;
        if plan.digest == digest {
            return Ok(plan);
        }
    }
    Err(StorageError::Api(ApiError {
        current: Some(to_json(&plan_dto(account, &all, None))?),
        ..ApiError::new(
            ErrorCode::Conflict,
            "Quantities changed since the preview. Preview the flatten again.",
        )
    }))
}

/// An entry that is being submitted cannot be canceled yet and may still fill. Its cancel is
/// queued (dispatch holds it until the venue answers) and the supervisor sells whatever it bought
/// once it has settled.
async fn await_entry(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    intent: IntentId,
    plan: &FlattenPlan,
    reason: &str,
) -> Result<(), StorageError> {
    crate::positions::queue(tx, intent.as_uuid(), "cancel.requested").await?;
    let run: Option<Uuid> = order_row(tx, intent).await?.try_get("run_id")?;
    let Some(run) = run else {
        return Ok(());
    };
    order_event(
        tx,
        tenant,
        RunId::from_uuid(run),
        EventType::FlattenPlanned,
        format!("await:{intent}"),
        "Flatten waits for an entry that is being submitted.".into(),
        json!({ "awaiting_entry": intent, "plan_digest": plan.digest, "reason": reason }),
    )
    .await
}

/// Queues the plan: cancels first, then one market sell per line, all through the outbox.
#[cfg(test)]
async fn apply_plan(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    plan: &FlattenPlan,
    reason: &str,
) -> Result<FlattenPlanDto, StorageError> {
    apply_plan_gated(tx, tenant, account, plan, reason, (false, Utc::now())).await
}

/// [`apply_plan`] with `(operator_enabled, wall-clock now)`. A live account's flatten is an exit:
/// it goes out while the operator flag is on, even after the live authority expired or was
/// revoked, and (user decision D3, exits-only) with the flag off while the account has live
/// exposure (`live_access::check_exit`). With the flag off and nothing exposed it is refused.
async fn apply_plan_gated(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    plan: &FlattenPlan,
    reason: &str,
    (operator_enabled, now): (bool, DateTime<Utc>),
) -> Result<FlattenPlanDto, StorageError> {
    let (env, state) = account_row(tx, account, true).await?;
    if env == Environment::Live {
        crate::live_access::check_exit(tx, account, operator_enabled, now).await?;
    }
    if !state.egress_enabled {
        return Err(api_retry(
            ErrorCode::Paused,
            "Broker egress is disabled. Reconcile before flattening.",
            RetryClass::AfterReconcile,
        ));
    }
    if !plan.blocked_reasons.is_empty() {
        return Err(StorageError::Conflict(format!(
            "Flatten is blocked: {}",
            plan.blocked_reasons.join("; ")
        )));
    }
    for intent in &plan.cancels {
        let current = summary(&order_row(tx, *intent).await?)?;
        // Includes protective orders: the flatten replaces them.
        if cancelable_state(current.state) {
            mark_cancel(tx, tenant, *intent).await?;
        } else if current.state == OrderState::Submitting && current.kind == IntentKind::Entry {
            await_entry(tx, tenant, *intent, plan, reason).await?;
        }
    }
    let mut sent = 0;
    for line in plan.lines.iter().filter(|l| l.sell_qty > 0) {
        let pending: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM desk.order_intent
              WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND mandate_id = $2
                AND instrument_id = $3 AND kind = 'flatten' AND state = ANY($4))",
        )
        .bind(account.as_uuid())
        .bind(line.mandate_id.as_uuid())
        .bind(&line.instrument_id)
        .bind(open_states())
        .fetch_one(&mut **tx)
        .await?;
        if pending {
            return Err(StorageError::Conflict(format!(
                "A flatten order for {} is already working.",
                line.instrument_id
            )));
        }
        // The sell goes to the venue that holds the shares: the one the position's entry was sent
        // to (reducing orders inherit it), whatever the account's connection says now.
        let (run, strategy_digest, gateway): (Uuid, Option<String>, Option<String>) =
            sqlx::query_as(
                "SELECT e.run_id,
                    (SELECT i.strategy_digest FROM desk.order_intent i
                      WHERE i.tenant_id = e.tenant_id AND i.run_id = e.run_id AND i.kind = 'entry'
                      ORDER BY i.created_at DESC LIMIT 1),
                    (SELECT i.gateway FROM desk.order_intent i
                      WHERE i.tenant_id = e.tenant_id AND i.run_id = e.run_id
                        AND i.instrument_id = e.instrument_id
                      ORDER BY (i.kind = 'entry' AND i.filled_qty > 0) DESC,
                               (i.kind = 'entry') DESC, i.created_at
                      LIMIT 1)
               FROM desk.position_episode e
              WHERE e.tenant_id = desk.current_tenant() AND e.account_id = $1
                AND e.mandate_id = $2 AND e.instrument_id = $3 AND e.state <> 'closed'
              ORDER BY e.opened_at LIMIT 1",
            )
            .bind(account.as_uuid())
            .bind(line.mandate_id.as_uuid())
            .bind(&line.instrument_id)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(StorageError::NotFound("open position"))?;
        // Never guessed: a position whose venue is unknown is not sold anywhere.
        let gateway = gateway.ok_or(StorageError::NotFound("order of the open position"))?;
        let intent = IntentId::new_v4();
        sqlx::query(
            "INSERT INTO desk.order_intent
               (tenant_id, account_id, environment, intent_id, client_order_id, kind, side,
                order_type, mandate_id, run_id, decision_digest, strategy_digest, instrument_id,
                quantity, fee_cap_usd, expires_at, state, leaves_qty, gateway)
             VALUES ($1,$2,$3::desk.environment,$4,$5,'flatten','sell','market',$6,$7,$8,$9,$10,
                     $11,0,$12,'ready',$11,$13)",
        )
        .bind(tenant.as_uuid())
        .bind(account.as_uuid())
        .bind(env.as_str())
        .bind(intent.as_uuid())
        .bind(format!("desk-{}", intent.as_uuid().simple()))
        .bind(line.mandate_id.as_uuid())
        .bind(run)
        .bind(&plan.digest)
        .bind(strategy_digest.unwrap_or_else(|| plan.digest.clone()))
        .bind(&line.instrument_id)
        .bind(line.sell_qty)
        .bind(Utc::now() + Duration::hours(24))
        .bind(gateway)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "INSERT INTO desk.outbox (tenant_id, account_id, environment, intent_id, event_type)
             VALUES ($1,$2,$3::desk.environment,$4,'flatten.ready')",
        )
        .bind(tenant.as_uuid())
        .bind(account.as_uuid())
        .bind(env.as_str())
        .bind(intent.as_uuid())
        .execute(&mut **tx)
        .await?;
        order_event(
            tx,
            tenant,
            RunId::from_uuid(run),
            EventType::FlattenPlanned,
            intent.to_string(),
            format!("Flatten: sell {} shares.", line.sell_qty),
            json!({
                "intent_id": intent, "plan_digest": plan.digest, "sell_qty": line.sell_qty,
                "reason": reason,
            }),
        )
        .await?;
        sent += 1;
    }
    activity::log(
        tx,
        tenant,
        "Risk",
        &format!("Flatten submitted · {reason}"),
        Utc::now(),
        Some(env),
    )
    .await?;
    let remaining: i64 = plan.lines.iter().map(|l| l.held_qty).sum();
    let status = json!({
        "sent": sent, "acknowledged": 0, "partially_executed": 0,
        "remaining_exposure": remaining,
    });
    Ok(plan_dto(account, plan, Some(status)))
}

async fn flatten_in_tx(
    tx: &mut Tx<'_>,
    p: &PrincipalCtx,
    account: AccountId,
    digest: &str,
    c: &Command,
    gate: (bool, DateTime<Utc>),
) -> Result<FlattenPlanDto, StorageError> {
    let scope = format!("POST /v1/accounts/{account}/flatten");
    let hash = idempotency::request_hash(&json!({ "plan_digest": digest, "reason": c.reason }));
    if let Some(prior) = replay(tx, &scope, &c.key, &hash).await? {
        return Ok(prior);
    }
    account_row(tx, account, true).await?;
    let plan = confirmed_plan(tx, account, digest).await?;
    let result = apply_plan_gated(tx, p.tenant, account, &plan, &c.reason, gate).await?;
    let body = to_json(&result)?;
    idempotency::store(tx, p.tenant, &scope, &c.key, &hash, 202, &body).await?;
    Ok(result)
}

/// Executes a previewed plan; 409 when quantities changed since the preview. Live trading off: a
/// live account's flatten is refused.
pub async fn execute_flatten(
    pool: &PgPool,
    p: &PrincipalCtx,
    account: AccountId,
    plan_digest: &str,
    reason: &str,
    idem_key: &str,
) -> Result<FlattenPlanDto, StorageError> {
    let gate = (false, Utc::now());
    execute_flatten_gated(pool, p, account, plan_digest, reason, idem_key, gate).await
}

/// [`execute_flatten`] with `(operator_enabled, wall-clock now)` for a live account's flatten.
pub async fn execute_flatten_gated(
    pool: &PgPool,
    p: &PrincipalCtx,
    account: AccountId,
    plan_digest: &str,
    reason: &str,
    idem_key: &str,
    gate: (bool, DateTime<Utc>),
) -> Result<FlattenPlanDto, StorageError> {
    let p = *p;
    let args = Arc::new((
        plan_digest.to_string(),
        Command {
            key: idem_key.into(),
            reason: reason.into(),
        },
    ));
    tx::with_retry(pool, p.tenant, move |t| {
        let args = args.clone();
        async move { flatten_in_tx(t, &p, account, &args.0, &args.1, gate).await }.boxed()
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{role_pool, seeded};
    use execution::FlattenLine;

    /// A held position with a working protective stop, as booking would leave it.
    async fn position(pool: &PgPool, ids: &crate::seed::SeedIds) -> (RunId, IntentId) {
        let (run, protective) = (RunId::new_v4(), IntentId::new_v4());
        let (t, a, m) = (
            ids.tenant.as_uuid(),
            ids.paper_account.as_uuid(),
            ids.mandate.as_uuid(),
        );
        sqlx::query(
            "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
               mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
               idempotency_key, request_hash, created_at)
             VALUES ($1,$2,'R-2001',$3,'paper',$4,1,'baseline','earnings-session','test','Open',
               '[]','flatten-run','h',now())",
        )
        .bind(t)
        .bind(run.as_uuid())
        .bind(a)
        .bind(m)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO desk.run_clock (tenant_id, run_id, clock_kind, session_start, bar, pace_mode)
             VALUES ($1,$2,'simulated','2026-11-20T15:00:00Z',13,'stream')",
        )
        .bind(t).bind(run.as_uuid())
        .execute(pool).await.unwrap();
        sqlx::query(
            "INSERT INTO desk.position_episode (tenant_id, episode_id, account_id, environment,
               mandate_id, run_id, instrument_id, strategy_version_id, exit_policy, held_qty,
               desired_protective_qty, confirmed_protective_qty, state, opened_at)
             VALUES ($1,gen_random_uuid(),$2,'paper',$3,$4,'SYN:KITE','event-continuation@3','{}',
               40,40,40,'open',now())",
        )
        .bind(t)
        .bind(a)
        .bind(m)
        .bind(run.as_uuid())
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO desk.order_intent (tenant_id, account_id, environment, intent_id,
               client_order_id, kind, side, order_type, mandate_id, run_id, decision_digest,
               strategy_digest, instrument_id, quantity, stop_usd, fee_cap_usd, expires_at, state,
               leaves_qty, broker_order_id, gateway)
             VALUES ($1,$2,'paper',$3,'stop-1','protective','sell','stop',$4,$5,'d','s','SYN:KITE',
               40,49.50,0,now() + interval '1 day','acknowledged',40,'SIM-9','simulator')",
        )
        .bind(t)
        .bind(a)
        .bind(protective.as_uuid())
        .bind(m)
        .bind(run.as_uuid())
        .execute(pool)
        .await
        .unwrap();
        (run, protective)
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn orders_flatten_executes_only_the_previewed_quantities(pool: PgPool) {
        let ids = seeded(&pool).await.ids;
        let (_, protective) = position(&pool, &ids).await;
        let api = role_pool(&pool, "desk_api").await;
        let (account, who) = (
            ids.paper_account,
            PrincipalCtx {
                tenant: ids.tenant,
                user: Some(ids.user),
            },
        );
        let preview = preview_flatten(&api, ids.tenant, account, None)
            .await
            .unwrap();
        assert_eq!(preview.cancels, [protective]);
        assert_eq!(
            (preview.lines[0].sell_qty, preview.lines[0].held_qty),
            (40, 40)
        );
        assert!(preview.blocked_reasons.is_empty());
        assert_eq!(preview.status, None);

        sqlx::query(
            "UPDATE desk.position_episode SET held_qty = 15, confirmed_protective_qty = 15",
        )
        .execute(&pool)
        .await
        .unwrap();
        let stale = execute_flatten(
            &api,
            &who,
            account,
            &preview.plan_digest,
            "x",
            "flatten-001",
        )
        .await;
        let Err(StorageError::Api(e)) = stale else {
            panic!("a changed quantity must refuse the old digest");
        };
        assert_eq!(e.code, ErrorCode::Conflict);
        assert_eq!(e.current.unwrap()["lines"][0]["sell_qty"], 15);

        // A preview of one mandate is executable too.
        let fresh = preview_flatten(&api, ids.tenant, account, Some(ids.mandate))
            .await
            .unwrap();
        let run = || execute_flatten(&api, &who, account, &fresh.plan_digest, "x", "flatten-002");
        let done = run().await.unwrap();
        assert_eq!(done.status.as_ref().unwrap()["sent"], 1);
        assert_eq!(run().await.unwrap(), done);
        let sells: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM desk.order_intent WHERE kind = 'flatten' AND quantity = 15",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(sells, 1);
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn orders_flatten_effects_queue_cancels_before_the_market_sell(pool: PgPool) {
        let ids = seeded(&pool).await.ids;
        let (run, protective) = position(&pool, &ids).await;
        let api = role_pool(&pool, "desk_api").await;
        let plan = FlattenPlan {
            lines: vec![FlattenLine {
                instrument_id: "SYN:KITE".into(),
                mandate_id: ids.mandate,
                sell_qty: 40,
                held_qty: 40,
            }],
            cancels: vec![protective],
            blocked_reasons: Vec::new(),
            digest: "sha256:plan".into(),
        };
        let mut t = tx::scoped(&api, ids.tenant).await.unwrap();
        let out = apply_plan(&mut t, ids.tenant, ids.paper_account, &plan, "risk off")
            .await
            .unwrap();
        assert_eq!(
            out.status,
            Some(json!({"sent":1,"acknowledged":0,"partially_executed":0,"remaining_exposure":40}))
        );
        // A second flatten of the same line would oversell.
        let again = apply_plan(&mut t, ids.tenant, ids.paper_account, &plan, "again").await;
        assert!(matches!(again, Err(StorageError::Conflict(_))), "{again:?}");
        t.commit().await.unwrap();

        let outbox: Vec<String> = sqlx::query_scalar(
            "SELECT event_type FROM desk.outbox WHERE tenant_id = $1 AND published_at IS NULL
             ORDER BY seq",
        )
        .bind(ids.tenant.as_uuid())
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(outbox, ["cancel.requested", "flatten.ready"]);
        let mut t = tx::scoped_snapshot(&api, ids.tenant).await.unwrap();
        let book = journal(&mut t, ids.paper_account).await.unwrap();
        let item = &book.items[0];
        assert_eq!((item.run_id, item.shares_held), (run, 40));
        assert_eq!(
            (item.protection.desired_qty, item.protection.confirmed_qty),
            (0, 40)
        );
        assert_eq!(item.orders.len(), 2);

        let mut blocked = plan.clone();
        blocked.blocked_reasons = vec!["market closed".into()];
        let mut t = tx::scoped(&api, ids.tenant).await.unwrap();
        let refused = apply_plan(&mut t, ids.tenant, ids.paper_account, &blocked, "no").await;
        assert!(matches!(refused, Err(StorageError::Conflict(_))));
        let live = apply_plan(&mut t, ids.tenant, ids.live_account, &plan, "no").await;
        let Err(StorageError::Api(e)) = live else {
            panic!("live flatten must be refused");
        };
        assert_eq!(e.code, ErrorCode::LiveDisabled);
    }
}
