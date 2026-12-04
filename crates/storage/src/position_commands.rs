//! Operator position commands, paper only (migration 0046; plan 2026-12-04 W0 stub, built by S4).
//! A command only ever reduces a position, through the supervisor's own reducing exit path
//! (`agent_exit::reduce`: `clamp_exits`, `protect`, `insert_reducing`). No buy is ever placed.
//!
//! Every command runs under the account row lock (the lock order of the supervisor, dispatch and
//! booking), so it is serialised with the writer's fills. A selling command is re-driven after
//! fills it did not cause by [`advance`] (scenarios 16 and 17): the pure reducers of
//! `execution::operator` decide what is still to sell.
//!
//! Stored outcomes (an accepted command, `AlreadyFlat`, and a refusal of the reducers such as a
//! zero result) are receipts: the same key and body returns the stored receipt. A body refused
//! on its shape, a stale `expected_held_qty` (409 with a fresh preview) and a live episode (403)
//! store nothing.
use crate::agent_exit::reduce;
use crate::positions::{
    cancel_order, emit, live_orders, load_episode, load_run, minute_of, queue, Fact, Live, RunRef,
};
use crate::tx::{self, Tx};
use crate::StorageError;
use chrono::{DateTime, Utc};
use domain::enums::{CommandStatus, Controller, Environment, OperatorAction};
use domain::error::{ApiError, ErrorCode, Violation};
use domain::events::EventType;
use domain::ids::{EpisodeId, RunId, TenantId, UserId};
use execution::operator::{
    close_all, is_stale, remaining_to_sell, resolve_take_profit, TakeProfit,
};
use futures::FutureExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// Body of `POST /v1/positions/{episodeId}/operator-commands` plus its idempotency key and hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandInput {
    pub action: OperatorAction,
    pub quantity: Option<i64>,
    pub percent_bp: Option<i32>,
    pub expected_held_qty: i64,
    pub remainder_owner: Controller,
    pub idempotency_key: String,
    pub request_hash: String,
}

/// Contracts `OperatorCommandReceipt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandReceipt {
    pub command_id: Uuid,
    pub episode_id: EpisodeId,
    pub action: OperatorAction,
    pub status: CommandStatus,
    pub requested_qty: Option<i64>,
    pub requested_percent_bp: Option<i32>,
    pub accepted_start_qty: Option<i64>,
    pub desired_residual_qty: Option<i64>,
    pub remainder_owner: Controller,
    pub controller_epoch: i32,
    pub clicked_at: DateTime<Utc>,
    pub accepted_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

fn invalid(field: &str, message: &str) -> StorageError {
    StorageError::Api(ApiError {
        violations: vec![Violation {
            field: field.into(),
            message: message.into(),
        }],
        ..ApiError::new(ErrorCode::Validation, message)
    })
}

/// The receipt with its latest status, and the stored request hash.
const SELECT: &str = "SELECT c.command_id, c.episode_id, c.action, c.requested_qty,
        c.requested_percent_bp, c.accepted_start_qty, c.desired_residual_qty, c.remainder_owner,
        c.controller_epoch, c.clicked_at, c.accepted_at, c.request_hash, e.status,
        e.detail->>'message' AS message
   FROM desk.position_command c
   JOIN LATERAL (SELECT status, detail FROM desk.position_command_event x
                  WHERE x.tenant_id = c.tenant_id AND x.command_id = c.command_id
                  ORDER BY seq DESC LIMIT 1) e ON true
  WHERE c.tenant_id = desk.current_tenant()";

fn receipt_of(r: &PgRow) -> Result<(CommandReceipt, String), StorageError> {
    Ok((
        CommandReceipt {
            command_id: r.try_get("command_id")?,
            episode_id: EpisodeId::from_uuid(r.try_get("episode_id")?),
            action: r.try_get::<String, _>("action")?.parse()?,
            status: r.try_get::<String, _>("status")?.parse()?,
            requested_qty: r.try_get("requested_qty")?,
            requested_percent_bp: r.try_get("requested_percent_bp")?,
            accepted_start_qty: r.try_get("accepted_start_qty")?,
            desired_residual_qty: r.try_get("desired_residual_qty")?,
            remainder_owner: r.try_get::<String, _>("remainder_owner")?.parse()?,
            controller_epoch: r.try_get("controller_epoch")?,
            clicked_at: r.try_get("clicked_at")?,
            accepted_at: r.try_get("accepted_at")?,
            message: r.try_get("message")?,
        },
        r.try_get("request_hash")?,
    ))
}

async fn by_key(
    t: &mut Tx<'_>,
    key: &str,
) -> Result<Option<(CommandReceipt, String)>, StorageError> {
    sqlx::query(&format!("{SELECT} AND c.idempotency_key = $1"))
        .bind(key)
        .fetch_optional(&mut **t)
        .await?
        .as_ref()
        .map(receipt_of)
        .transpose()
}

/// The body's shape: the quantity field the action needs and no other.
fn check_shape(c: &CommandInput) -> Result<(), StorageError> {
    let take_qty = c.action == OperatorAction::TakeProfitQty;
    let take_pct = c.action == OperatorAction::TakeProfitPercent;
    match c.quantity {
        Some(_) if !take_qty => {
            return Err(invalid("quantity", "quantity is only for TakeProfitQty."))
        }
        Some(q) if q < 1 => return Err(invalid("quantity", "quantity must be at least 1.")),
        None if take_qty => return Err(invalid("quantity", "TakeProfitQty needs a quantity.")),
        _ => {}
    }
    match c.percent_bp {
        Some(_) if !take_pct => Err(invalid(
            "percent_bp",
            "percent_bp is only for TakeProfitPercent.",
        )),
        Some(p) if !(1..=10_000).contains(&p) => {
            Err(invalid("percent_bp", "percent_bp must be 1 to 10000."))
        }
        None if take_pct => Err(invalid("percent_bp", "TakeProfitPercent needs percent_bp.")),
        _ if c.expected_held_qty < 0 => Err(invalid(
            "expected_held_qty",
            "expected_held_qty must be at least 0.",
        )),
        _ => Ok(()),
    }
}

/// The episode's controller and epoch, read after `load_episode` locked the row.
async fn control(t: &mut Tx<'_>, episode: Uuid) -> Result<(Controller, i32), StorageError> {
    let (controller, epoch): (String, i32) = sqlx::query_as(
        "SELECT controller, controller_epoch FROM desk.position_episode
          WHERE tenant_id = desk.current_tenant() AND episode_id = $1",
    )
    .bind(episode)
    .fetch_one(&mut **t)
    .await?;
    Ok((controller.parse()?, epoch))
}

/// The leaves of the working discretionary sells of the episode: the operator commands' own
/// exits, the team's agent exit and every exit intent of the position agent (`position_agent`).
/// Never the protective stop or the supervisor's rule exits, so a take-profit does not resolve to
/// 0 because another rule is selling.
async fn discretionary_pending(
    t: &mut Tx<'_>,
    r: &RunRef,
    episode: Uuid,
    live: &[Live],
) -> Result<i64, StorageError> {
    let ours: Vec<Uuid> = sqlx::query_scalar(
        "SELECT (e.detail->>'intent_id')::uuid FROM desk.position_command_event e
           JOIN desk.position_command c USING (tenant_id, command_id)
          WHERE c.tenant_id = desk.current_tenant() AND c.episode_id = $1 AND e.detail ? 'intent_id'
         UNION ALL
         SELECT (payload->>'intent_id')::uuid FROM desk.trace_event
          WHERE tenant_id = desk.current_tenant() AND run_id = $2
            AND producer = 'account.supervisor' AND producer_key = $3 AND payload ? 'intent_id'
         UNION ALL
         SELECT intent_id FROM desk.position_agent_intent
          WHERE tenant_id = desk.current_tenant() AND episode_id = $1 AND intent_id IS NOT NULL",
    )
    .bind(episode)
    .bind(r.run.as_uuid())
    .bind(crate::agent_exit::RULE)
    .fetch_all(&mut **t)
    .await?;
    Ok(live
        .iter()
        .filter(|o| o.kind == "exit" && ours.contains(&o.intent))
        .map(|o| o.leaves)
        .sum())
}

/// Cancels the run's working entries (CloseAll); entries with a command in flight get their
/// cancel queued behind it. `live` is updated to match.
async fn cancel_entries(t: &mut Tx<'_>, live: &mut [Live]) -> Result<(), StorageError> {
    for o in live.iter_mut().filter(|o| o.kind == "entry") {
        match o.state.as_str() {
            "risk_accepted" | "ready" | "acknowledged" | "partially_filled" => {
                cancel_order(t, o.intent).await?;
                o.state = "cancel_pending".into();
            }
            "submitting" | "replace_pending" => queue(t, o.intent, "cancel.requested").await?,
            _ => {}
        }
    }
    Ok(())
}

/// Cancels the command's own exits that still work (its intents named in its event details), so a
/// command that completed or expired leaves nothing of its own selling.
async fn cancel_own_exits(
    t: &mut Tx<'_>,
    command: Uuid,
    live: &mut [Live],
) -> Result<(), StorageError> {
    let ours: Vec<Uuid> = sqlx::query_scalar(
        "SELECT (detail->>'intent_id')::uuid FROM desk.position_command_event
          WHERE tenant_id = desk.current_tenant() AND command_id = $1 AND detail ? 'intent_id'",
    )
    .bind(command)
    .fetch_all(&mut **t)
    .await?;
    for o in live
        .iter_mut()
        .filter(|o| o.kind == "exit" && o.leaves > 0 && ours.contains(&o.intent))
    {
        match o.state.as_str() {
            "risk_accepted" | "ready" | "acknowledged" | "partially_filled" => {
                cancel_order(t, o.intent).await?;
                o.state = "cancel_pending".into();
            }
            "submitting" | "replace_pending" => queue(t, o.intent, "cancel.requested").await?,
            _ => {}
        }
    }
    Ok(())
}

async fn append(
    t: &mut Tx<'_>,
    command: Uuid,
    status: CommandStatus,
    detail: Value,
    at: DateTime<Utc>,
) -> Result<(), StorageError> {
    sqlx::query(
        "INSERT INTO desk.position_command_event (tenant_id, command_id, seq, status, detail, at)
         SELECT desk.current_tenant(), $1, COALESCE(max(seq), 0) + 1, $2, $3, $4
           FROM desk.position_command_event
          WHERE tenant_id = desk.current_tenant() AND command_id = $1",
    )
    .bind(command)
    .bind(status.as_str())
    .bind(detail)
    .bind(at)
    .execute(&mut **t)
    .await?;
    Ok(())
}

fn event_time(r: &RunRef, now: DateTime<Utc>) -> DateTime<Utc> {
    if r.is_market() {
        minute_of(now)
    } else {
        r.time_at(r.bar)
    }
}

async fn submit_in_tx(
    t: &mut Tx<'_>,
    tenant: TenantId,
    user: UserId,
    episode: EpisodeId,
    c: &CommandInput,
    now: DateTime<Utc>,
) -> Result<CommandReceipt, StorageError> {
    let head: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT run_id, environment::text FROM desk.position_episode
          WHERE tenant_id = desk.current_tenant() AND episode_id = $1",
    )
    .bind(episode.as_uuid())
    .fetch_optional(&mut **t)
    .await?;
    let (run, env) = head.ok_or(StorageError::NotFound("position episode"))?;
    // Fail closed: anything but a paper episode is refused before anything is read or written.
    if env.parse::<Environment>().ok() != Some(Environment::Paper) {
        return Err(StorageError::Api(ApiError::new(
            ErrorCode::LiveDisabled,
            "Operator commands are paper only; live is disabled.",
        )));
    }
    let r = load_run(t, RunId::from_uuid(run)).await?;
    // Same lock order as the supervisor, dispatch and booking: account first.
    sqlx::query("SELECT 1 FROM desk.account WHERE tenant_id = $1 AND account_id = $2 FOR UPDATE")
        .bind(tenant.as_uuid())
        .bind(r.account.as_uuid())
        .execute(&mut **t)
        .await?;
    if let Some((found, hash)) = by_key(t, &c.idempotency_key).await? {
        if found.episode_id != episode || hash != c.request_hash {
            return Err(StorageError::Api(ApiError::new(
                ErrorCode::IdempotencyConflict,
                "This Idempotency-Key was used with another request.",
            )));
        }
        return Ok(found);
    }
    let ep = load_episode(t, r.run)
        .await?
        .ok_or(StorageError::NotFound("position episode"))?;
    let (controller, epoch) = control(t, ep.id).await?;
    let mut live = live_orders(t, r.run).await?;
    let held = if ep.closed { 0 } else { ep.held };
    let working_entry = live.iter().any(|o| o.kind == "entry");
    let all_pending = crate::positions::pending_exit(&live);
    if c.expected_held_qty != held {
        return Err(StorageError::Api(ApiError {
            current: Some(json!({
                "episode_id": episode, "held_qty": held, "pending_exit_qty": all_pending,
                "working_entry": working_entry, "controller": controller.as_str(),
                "controller_epoch": epoch,
            })),
            ..ApiError::new(
                ErrorCode::Conflict,
                "The position changed since it was shown; review the current holding.",
            )
        }));
    }
    let sells = matches!(
        c.action,
        OperatorAction::TakeProfitQty
            | OperatorAction::TakeProfitPercent
            | OperatorAction::CloseAll
    );
    if sells
        && live
            .iter()
            .any(|o| o.kind != "entry" && o.state == "submission_unknown")
    {
        return Err(StorageError::Conflict(
            "EXIT_PENDING: an order of unknown fate must settle first.".into(),
        ));
    }
    // (status, accepted_start, desired_residual, sell, message)
    let (status, start, residual, sell, message) = match c.action {
        OperatorAction::TakeProfitQty | OperatorAction::TakeProfitPercent => {
            let ask = match (c.quantity, c.percent_bp) {
                (Some(q), _) => TakeProfit::Qty(q),
                (_, Some(p)) => TakeProfit::PercentBp(i64::from(p)),
                _ => return Err(invalid("quantity", "a quantity or percent_bp is needed.")),
            };
            match resolve_take_profit(held, ask) {
                Err(refusal) => (
                    CommandStatus::Rejected,
                    None,
                    None,
                    0,
                    Some(format!(
                        "{}: the take profit resolves to no shares that can be sold.",
                        refusal.code()
                    )),
                ),
                Ok(q) => {
                    let pending = discretionary_pending(t, &r, ep.id, &live).await?;
                    let sell = remaining_to_sell(held, held - q, held, pending);
                    (
                        CommandStatus::Working,
                        Some(held),
                        Some(held - q),
                        sell,
                        None,
                    )
                }
            }
        }
        OperatorAction::CloseAll => {
            let plan = close_all(held, all_pending, working_entry);
            if plan.already_flat {
                (CommandStatus::AlreadyFlat, Some(0), Some(0), 0, None)
            } else {
                if plan.cancel_entry {
                    cancel_entries(t, &mut live).await?;
                }
                (CommandStatus::Working, Some(held), Some(0), plan.sell, None)
            }
        }
        OperatorAction::TakeControl | OperatorAction::ResumeAuto => {
            (CommandStatus::Completed, None, None, 0, None)
        }
    };
    // Who manages what remains: TakeControl and ResumeAuto set it; a selling command may take
    // control (remainder_owner human) but never hands it back implicitly.
    let next = match c.action {
        _ if status == CommandStatus::Rejected => controller,
        OperatorAction::TakeControl => Controller::Human,
        OperatorAction::ResumeAuto => Controller::Agent,
        _ if c.remainder_owner == Controller::Human => Controller::Human,
        _ => controller,
    };
    let control_changes = matches!(
        c.action,
        OperatorAction::TakeControl | OperatorAction::ResumeAuto
    ) || next != controller;
    let next_epoch = if control_changes && status != CommandStatus::Rejected {
        epoch + 1
    } else {
        epoch
    };
    let command = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO desk.position_command
           (tenant_id, command_id, episode_id, account_id, environment, action, requested_qty,
            requested_percent_bp, accepted_start_qty, desired_residual_qty, remainder_owner,
            actor_user_id, clicked_at, accepted_at, request_hash, idempotency_key, controller_epoch)
         VALUES (desk.current_tenant(), $1, $2, $3, 'paper', $4, $5, $6, $7, $8, $9, $10, $11, $12,
                 $13, $14, $15)",
    )
    .bind(command)
    .bind(episode.as_uuid())
    .bind(r.account.as_uuid())
    .bind(c.action.as_str())
    .bind(c.quantity)
    .bind(c.percent_bp)
    .bind(start)
    .bind(residual)
    .bind(next.as_str())
    .bind(user.as_uuid())
    .bind(now)
    .bind((status != CommandStatus::Rejected).then_some(now))
    .bind(&c.request_hash)
    .bind(&c.idempotency_key)
    .bind(next_epoch)
    .execute(&mut **t)
    .await?;
    // The controller changes only in the transaction that stored the (paper-only) command row.
    if next_epoch != epoch {
        sqlx::query(
            "UPDATE desk.position_episode SET controller = $2, controller_epoch = $3
              WHERE tenant_id = desk.current_tenant() AND episode_id = $1",
        )
        .bind(ep.id)
        .bind(next.as_str())
        .bind(next_epoch)
        .execute(&mut **t)
        .await?;
    }
    let placed = if sell > 0 {
        reduce(t, &r, &ep, &mut live, sell).await?
    } else {
        None
    };
    let mut detail = json!({});
    if let Some((intent, qty)) = placed {
        detail = json!({ "intent_id": intent, "qty": qty });
    }
    if let Some(m) = &message {
        detail["message"] = json!(m);
    }
    append(t, command, status, detail, now).await?;
    let qty = placed.map_or(0, |(_, q)| q);
    emit(
        t,
        tenant,
        &r,
        Fact {
            producer: "api",
            key: format!("operator_command:{}", c.idempotency_key),
            event_type: EventType::OperatorCommand,
            at: event_time(&r, now),
            decision: None,
            summary: format!(
                "Operator {}: {} ({qty} shares to sell).",
                c.action.as_str(),
                status.as_str()
            ),
            // No generated id here: two replays must produce identical events.
            payload: json!({ "action": c.action.as_str(), "status": status.as_str(), "qty": qty }),
            display: None,
        },
    )
    .await?;
    by_key(t, &c.idempotency_key)
        .await?
        .map(|(receipt, _)| receipt)
        .ok_or(StorageError::NotFound("operator command"))
}

/// `submitOperatorCommand`. The route answers 200 for a replay (it checks [`receipt`] first),
/// 202 otherwise; a `Rejected` receipt is answered 422 with its message, on replay too.
pub async fn submit(
    pool: &PgPool,
    tenant: TenantId,
    user: UserId,
    episode: EpisodeId,
    c: CommandInput,
    now: DateTime<Utc>,
) -> Result<CommandReceipt, StorageError> {
    check_shape(&c)?;
    tx::with_retry(pool, tenant, move |t| {
        let c = c.clone();
        async move { submit_in_tx(t, tenant, user, episode, &c, now).await }.boxed()
    })
    .await
}

/// The stored receipt of `key` on `episode`, with its latest status.
pub async fn receipt(
    pool: &PgPool,
    tenant: TenantId,
    episode: EpisodeId,
    key: &str,
) -> Result<Option<CommandReceipt>, StorageError> {
    let mut t = tx::scoped_read(pool, tenant).await?;
    Ok(by_key(&mut t, key)
        .await?
        .map(|(r, _)| r)
        .filter(|r| r.episode_id == episode))
}

/// `listOperatorCommands`: the episode's commands with their latest status, newest first.
pub async fn list(
    pool: &PgPool,
    tenant: TenantId,
    episode: EpisodeId,
) -> Result<Vec<CommandReceipt>, StorageError> {
    let mut t = tx::scoped_read(pool, tenant).await?;
    let exists: Option<i32> = sqlx::query_scalar(
        "SELECT 1 FROM desk.position_episode
          WHERE tenant_id = desk.current_tenant() AND episode_id = $1",
    )
    .bind(episode.as_uuid())
    .fetch_optional(&mut *t)
    .await?;
    exists.ok_or(StorageError::NotFound("position episode"))?;
    sqlx::query(&format!(
        "{SELECT} AND c.episode_id = $1 ORDER BY c.recorded_at DESC, c.clicked_at DESC, c.command_id"
    ))
    .bind(episode.as_uuid())
    .fetch_all(&mut *t)
    .await?
    .iter()
    .map(|r| receipt_of(r).map(|(receipt, _)| receipt))
    .collect()
}

/// Re-drives the run's open selling commands after fills they did not cause (scenarios 16, 17):
/// sells what the reducers still ask for, completes a command once its residual is reached (or,
/// for CloseAll, once flat with no working entry), and expires a command whose controller epoch
/// is stale. Returns the number of orders queued. Takes the account lock like `submit`.
pub async fn advance(pool: &PgPool, tenant: TenantId, run: RunId) -> Result<usize, StorageError> {
    tx::with_retry(pool, tenant, move |t| {
        async move {
            let r = load_run(t, run).await?;
            sqlx::query(
                "SELECT 1 FROM desk.account WHERE tenant_id = $1 AND account_id = $2 FOR UPDATE",
            )
            .bind(tenant.as_uuid())
            .bind(r.account.as_uuid())
            .execute(&mut **t)
            .await?;
            advance_in_tx(t, &r).await
        }
        .boxed()
    })
    .await
}

/// (command id, action, accepted start qty, desired residual qty, controller epoch, entry status)
type OpenCommand = (Uuid, String, Option<i64>, Option<i64>, i32, String);

/// [`advance`] inside a transaction that already holds the account lock (the supervisor's).
pub(crate) async fn advance_in_tx(t: &mut Tx<'_>, r: &RunRef) -> Result<usize, StorageError> {
    if r.env != Environment::Paper {
        return Ok(0);
    }
    let open: Vec<OpenCommand> = sqlx::query_as(
        "SELECT c.command_id, c.action, c.accepted_start_qty, c.desired_residual_qty,
                c.controller_epoch, e.status
           FROM desk.position_command c
           JOIN desk.position_episode p USING (tenant_id, episode_id)
           JOIN LATERAL (SELECT status FROM desk.position_command_event x
                          WHERE x.tenant_id = c.tenant_id AND x.command_id = c.command_id
                          ORDER BY seq DESC LIMIT 1) e ON true
          WHERE c.tenant_id = desk.current_tenant() AND p.run_id = $1
            AND e.status IN ('Accepted','Working','PartFilled')
          ORDER BY c.recorded_at, c.command_id",
    )
    .bind(r.run.as_uuid())
    .fetch_all(&mut **t)
    .await?;
    if open.is_empty() {
        return Ok(0);
    }
    let Some(ep) = load_episode(t, r.run).await? else {
        return Ok(0);
    };
    let (_, epoch) = control(t, ep.id).await?;
    let held = if ep.closed { 0 } else { ep.held };
    // A Market run's event time is the wall-clock minute, as in `submit`.
    let now = event_time(r, Utc::now());
    let mut placed_orders = 0;
    for (command, action, start, residual, command_epoch, last) in open {
        let last: CommandStatus = last.parse()?;
        let mut live = live_orders(t, r.run).await?;
        if is_stale(i64::from(command_epoch), i64::from(epoch)) {
            let message =
                "Control of the position changed hands; this command is no longer driven.";
            cancel_own_exits(t, command, &mut live).await?;
            append(
                t,
                command,
                CommandStatus::Expired,
                json!({ "message": message }),
                now,
            )
            .await?;
            continue;
        }
        if live
            .iter()
            .any(|o| o.kind != "entry" && o.state == "submission_unknown")
        {
            continue;
        }
        let (start, residual) = (start.unwrap_or(0), residual.unwrap_or(0));
        let (done, sell) = match action.parse::<OperatorAction>()? {
            OperatorAction::CloseAll => {
                let working_entry = live.iter().any(|o| o.kind == "entry");
                if working_entry {
                    cancel_entries(t, &mut live).await?;
                }
                let plan = close_all(held, crate::positions::pending_exit(&live), working_entry);
                (held == 0 && !working_entry, plan.sell)
            }
            OperatorAction::TakeProfitQty | OperatorAction::TakeProfitPercent => {
                let pending = discretionary_pending(t, r, ep.id, &live).await?;
                (
                    held <= residual,
                    remaining_to_sell(start, residual, held, pending),
                )
            }
            OperatorAction::TakeControl | OperatorAction::ResumeAuto => (true, 0),
        };
        if done {
            cancel_own_exits(t, command, &mut live).await?;
            append(t, command, CommandStatus::Completed, json!({}), now).await?;
            continue;
        }
        let placed = if sell > 0 {
            reduce(t, r, &ep, &mut live, sell).await?
        } else {
            None
        };
        let status = if held < start {
            CommandStatus::PartFilled
        } else {
            CommandStatus::Working
        };
        if let Some((intent, qty)) = placed {
            placed_orders += 1;
            append(
                t,
                command,
                status,
                json!({ "intent_id": intent, "qty": qty }),
                now,
            )
            .await?;
        } else if status != last {
            append(t, command, status, json!({}), now).await?;
        }
    }
    Ok(placed_orders)
}
