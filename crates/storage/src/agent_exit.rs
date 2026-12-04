//! The team in the trade (docs/superpowers/specs/2026-12-01-team-in-trade.md): the position
//! monitor asks the desk to sell part or all of the run's open position (`requestRunExit`).
//!
//! The exit goes through the supervisor's own path: the same `exit` order and `exit.ready`
//! command (`positions::insert_reducing`), the same clamp (`clamp_exits`) and the same
//! protection reduction (`protect`), so the account worker dispatches it and books the fill once.
//! An exit only ever reduces the position. Paper only. One agent exit per run: the trace event
//! (producer `account.supervisor`, key `agent_exit`) is the dedupe record and the stored result.
//!
//! The mandate's authority decides (sign-off review W9): the exit is taken only while the run's
//! mandate is on `auto_paper` ("Automatic execution") at the time of the call. On any other
//! authority a person approves every order, so the request is refused 409 `REVIEW_REQUIRED`,
//! a trace line records it (key `agent_exit_refused`) and nothing is queued. Fail closed: a
//! mandate whose authority cannot be read refuses too.
use crate::positions::{
    cancel_order, clamp_exits, emit, insert_reducing, load_episode, load_run, minute_of,
    pending_exit, protect, refresh_desired, Episode, Fact, Live, RunRef,
};
use crate::tx::{self, Tx};
use crate::StorageError;
use chrono::{DateTime, Utc};
use domain::enums::{Authority, Environment};
use domain::error::{ApiError, ErrorCode, Violation};
use domain::events::EventType;
use domain::ids::{RunId, TenantId};
use domain::proposal::ExitPolicy;
use futures::FutureExt;
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// The trace dedupe key and the rule name of the agent's exit.
pub const RULE: &str = "agent_exit";

/// The trace event kind of the request. Deliberately not `exit.triggered`: the supervisor's
/// `exited_at` treats any `exit.triggered` at a bar time as "this bar already exited" and skips
/// its rules for that bar, so a partial agent exit must not use it. `position.reviewed` is the
/// position monitor's own event (it is the monitor that asks), no DB constraint or reader of
/// the supervisor matches it, and the dedupe record is still (producer `account.supervisor`,
/// key `agent_exit`). The supervisor's own rules keep firing; the agent exit only reduces risk.
pub const REQUEST_EVENT: EventType = EventType::PositionReviewed;

/// The trace dedupe key of a refused request: never [`RULE`], which is the stored result of the
/// one exit a run may have. One line per run; a repeated refusal adds none.
pub const REFUSED: &str = "agent_exit_refused";

/// The message of the refusal on a mandate that is not on Automatic execution (409).
pub const REVIEW_REQUIRED: &str = "REVIEW_REQUIRED: the mandate is not on Automatic execution, \
     so a person approves its orders. Nothing was queued.";

/// The refusal of an agent exit while a person controls the position (409).
pub const HUMAN_CONTROL: &str = "HUMAN_CONTROL: a person has taken control of this position, \
     so the team's exit was not queued.";

/// What a request came to. A refusal is committed with its trace line and only then answered as
/// an error (an `Err` inside the transaction would roll the line back).
enum Outcome {
    Queued(ExitDto),
    ReviewRequired,
}

/// `requestRunExit` response.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ExitDto {
    pub queued: bool,
    pub quantity: i64,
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

async fn request_in_tx(
    t: &mut Tx<'_>,
    tenant: TenantId,
    run: RunId,
    quantity: i64,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<Outcome, StorageError> {
    let r = load_run(t, run).await?;
    if r.env != Environment::Paper {
        return Err(StorageError::Api(ApiError::new(
            ErrorCode::LiveDisabled,
            "Agent exits are paper only; live is disabled.",
        )));
    }
    // Same lock order as the supervisor, dispatch and booking: account first.
    sqlx::query("SELECT 1 FROM desk.account WHERE tenant_id = $1 AND account_id = $2 FOR UPDATE")
        .bind(tenant.as_uuid())
        .bind(r.account.as_uuid())
        .execute(&mut **t)
        .await?;
    // One agent exit per run: a repeat returns the stored result and queues nothing.
    let stored: Option<Value> = sqlx::query_scalar(
        "SELECT payload FROM desk.trace_event
          WHERE tenant_id = $1 AND run_id = $2 AND producer = 'account.supervisor'
            AND producer_key = $3",
    )
    .bind(tenant.as_uuid())
    .bind(run.as_uuid())
    .bind(RULE)
    .fetch_optional(&mut **t)
    .await?;
    if let Some(payload) = stored {
        let quantity = payload["quantity"]
            .as_i64()
            .filter(|q| *q >= 1)
            .ok_or_else(|| {
                StorageError::Conflict(
                    "AGENT_EXIT_UNREADABLE: the stored exit has no quantity.".into(),
                )
            })?;
        return Ok(Outcome::Queued(ExitDto {
            queued: true,
            quantity,
        }));
    }
    // Under human control (`TakeControl`) the team's discretionary exit is refused; stops,
    // targets, the time stop and account flatten are the supervisor's and still fire.
    let controller: Option<String> = sqlx::query_scalar(
        "SELECT controller FROM desk.position_episode
          WHERE tenant_id = desk.current_tenant() AND run_id = $1",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **t)
    .await?;
    if controller.as_deref() == Some("human") {
        return Err(StorageError::Conflict(HUMAN_CONTROL.into()));
    }
    let at = if r.is_market() {
        minute_of(now)
    } else {
        r.time_at(r.bar)
    };
    // The mandate's authority at its active revision, now. Anything but Automatic execution
    // (and an authority that cannot be read) refuses: a model never sells where a person
    // approves every order. The mandate row is share-locked to the end of this transaction, so a
    // concurrent change of its authority (a new active revision) is ordered before or after
    // this exit, never in between.
    let authority: Option<String> = sqlx::query_scalar(
        "SELECT v.authority FROM desk.mandate m
           JOIN desk.mandate_version v
             ON v.tenant_id = m.tenant_id AND v.mandate_id = m.mandate_id
            AND v.revision = m.active_revision
          WHERE m.tenant_id = $1 AND m.mandate_id = $2
            FOR SHARE OF m",
    )
    .bind(tenant.as_uuid())
    .bind(r.mandate.as_uuid())
    .fetch_optional(&mut **t)
    .await?;
    if authority.as_deref().and_then(|a| a.parse().ok()) != Some(Authority::AutoPaper) {
        emit(
            t,
            tenant,
            &r,
            Fact {
                producer: "account.supervisor",
                key: REFUSED.to_string(),
                event_type: REQUEST_EVENT,
                at,
                decision: None,
                summary: format!(
                    "The team asked to exit {quantity} shares; refused, the mandate is not on \
                     Automatic execution: {}",
                    reason.chars().take(200).collect::<String>()
                ),
                payload: json!({ "rule": REFUSED, "requested": quantity,
                                 "authority": authority, "reason": reason }),
                display: None,
            },
        )
        .await?;
        return Ok(Outcome::ReviewRequired);
    }
    let episode = load_episode(t, run)
        .await?
        .filter(|e| !e.closed && e.held > 0)
        .ok_or_else(|| StorageError::Conflict("NO_POSITION: the run holds no shares.".into()))?;
    if quantity > episode.held {
        return Err(invalid(
            "quantity",
            "quantity exceeds the shares the run holds.",
        ));
    }
    let mut live = crate::positions::live_orders(t, run).await?;
    // An order of unknown fate freezes everything that overlaps it.
    if live
        .iter()
        .any(|o| o.kind != "entry" && o.state == "submission_unknown")
    {
        return Err(StorageError::Conflict(
            "EXIT_PENDING: an order of unknown fate must settle first.".into(),
        ));
    }
    let (intent, qty) = reduce(t, &r, &episode, &mut live, quantity)
        .await?
        .ok_or_else(|| {
            StorageError::Conflict(
                "EXIT_PENDING: an exit for the whole position is already pending.".into(),
            )
        })?;
    // No tape row: like the time stop, the agent exit has no gateway tape template (the
    // enumerated ones are the target and trailing rules). The trace event carries it.
    emit(
        t,
        tenant,
        &r,
        Fact {
            producer: "account.supervisor",
            key: RULE.to_string(),
            event_type: REQUEST_EVENT,
            at,
            decision: None,
            summary: format!(
                "The team asked to exit {qty} shares: {}",
                reason.chars().take(200).collect::<String>()
            ),
            payload: json!({ "rule": RULE, "quantity": qty, "requested": quantity,
                             "intent_id": intent, "instrument_id": episode.instrument,
                             "reason": reason }),
            display: None,
        },
    )
    .await?;
    Ok(Outcome::Queued(ExitDto {
        queued: true,
        quantity: qty,
    }))
}

/// `requestRunExit`: queues a sell exit for `quantity` shares (clamped to what is free) of the
/// run's open position, once per run, while the run's mandate is on Automatic execution.
pub async fn request(
    pool: &PgPool,
    tenant: TenantId,
    run: RunId,
    quantity: i64,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<ExitDto, StorageError> {
    if quantity < 1 {
        return Err(invalid("quantity", "quantity must be at least 1."));
    }
    let n = reason.chars().count();
    if reason.trim().is_empty() || n > 200 {
        return Err(invalid("reason", "reason must be 1 to 200 characters."));
    }
    let reason = Arc::new(reason.to_string());
    let outcome = tx::with_retry(pool, tenant, move |t| {
        let reason = reason.clone();
        async move { request_in_tx(t, tenant, run, quantity, &reason, now).await }.boxed()
    })
    .await?;
    match outcome {
        Outcome::Queued(dto) => Ok(dto),
        // Committed with its trace line; nothing was queued.
        Outcome::ReviewRequired => Err(StorageError::Conflict(REVIEW_REQUIRED.into())),
    }
}

/// The supervisor's reducing exit, shared by the agent exit and the operator commands: keeps the
/// live exits within what is held (`clamp_exits`), cancels any working entry, reduces the
/// protective stop first (`protect`) and queues one market `exit` (`insert_reducing`) for `qty`
/// clamped to the shares not already being sold. `None` when nothing is free to sell. Only ever
/// reduces the position.
pub(crate) async fn reduce(
    t: &mut Tx<'_>,
    r: &RunRef,
    episode: &Episode,
    live: &mut [Live],
    qty: i64,
) -> Result<Option<(Uuid, i64)>, StorageError> {
    clamp_exits(t, episode.held, live).await?;
    let pending = pending_exit(live);
    // Never more than held minus exits already pending.
    let qty = qty.min(episode.held - pending);
    if qty <= 0 {
        return Ok(None);
    }
    let policy: ExitPolicy = serde_json::from_value(episode.exit_policy.clone())
        .map_err(|e| StorageError::Conflict(format!("pinned exit policy: {e}")))?;
    // Nothing may keep buying while the position is being sold.
    for o in live.iter_mut().filter(|o| {
        o.kind == "entry" && matches!(o.state.as_str(), "acknowledged" | "partially_filled")
    }) {
        cancel_order(t, o.intent).await?;
        o.state = "cancel_pending".into();
    }
    // Protection is reduced first so that stop and exit can never sell the same shares.
    let venue_target = crate::dispatch::venue_stop_target(
        t,
        r.account,
        &episode.instrument,
        r.run,
        episode.held,
        (episode.held - pending - qty).max(0),
    )
    .await?;
    protect(
        t,
        r,
        policy.protective_stop.trigger,
        episode.held,
        pending + qty,
        live,
        venue_target,
    )
    .await?;
    let intent = insert_reducing(t, r, "exit", qty, None).await?;
    refresh_desired(t, r.run).await?;
    Ok(Some((intent, qty)))
}
