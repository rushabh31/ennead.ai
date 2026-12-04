//! The paper position agent (Rust design §8A–8C; plan 2026-12-04 D2 b, P1). The research worker's
//! position agent reads a [`PositionFrame`] and sends an exit intent naming a registered policy id
//! (`execution::exit_registry`), the frame's `position_generation` and an idempotency key. Rust
//! validates, computes every level and quantity, and acts through the supervisor's own reducing
//! path (`agent_exit::reduce`: `clamp_exits`, `protect`, `insert_reducing`) or by raising the
//! pinned stop (`protect` then replaces the working stop). Only ever reduces risk. Several intents
//! per episode are allowed; each accepted key is stored once and a repeat returns the same
//! receipt. A refusal stores nothing (409), so a later wake under the same key is judged afresh.
//!
//! Gates, in order, failing closed: the body's shape (422); a live episode is 403 `LIVE_DISABLED`
//! before anything is read; then the account lock; the key replay; paper Market runs only; the
//! mandate on Automatic execution (`auto_paper`); no human control; the frame's generation
//! (stale: 409 with the current frame); no order of unknown fate; then the registry.
use crate::agent_exit::{reduce, HUMAN_CONTROL, REVIEW_REQUIRED};
use crate::positions::{
    emit, live_orders, load_episode, load_run, minute_of, pending_exit, protect, Episode, Fact,
    RunRef,
};
use crate::tx::{self, Tx};
use crate::StorageError;
use chrono::{DateTime, Utc};
use domain::enums::{Authority, Environment};
use domain::error::{ApiError, ErrorCode, Violation};
use domain::events::EventType;
use domain::ids::{EpisodeId, RunId, TenantId};
use domain::proposal::ExitPolicy;
use execution::exit_registry::{decide, ExitAction, PolicyId, PositionFrame, TRIM_FRACTIONS_BP};
use futures::FutureExt;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// The message of an intent on anything but a paper Market run (409).
pub const MARKET_ONLY: &str =
    "MARKET_ONLY: the position agent acts on paper Market runs only. Nothing was queued.";

/// `getPositionFrame` response: the frame and what it belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameDto {
    pub episode_id: EpisodeId,
    pub run_id: RunId,
    pub instrument_id: String,
    pub controller: String,
    #[serde(flatten)]
    pub frame: PositionFrame,
}

/// Body of `POST /internal/v1/positions/{episodeId}/exit-intents`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntentInput {
    pub policy: PolicyId,
    pub fraction_bp: Option<i64>,
    pub position_generation: i64,
    pub key: String,
    pub reason: String,
}

impl IntentInput {
    /// The stored request identity: same key and same body replay; another body conflicts. The
    /// reason is not part of it: a retried job's model may word it differently and must replay.
    fn request_hash(&self, episode: EpisodeId) -> String {
        format!(
            "{episode}|{}|{:?}|{}",
            self.policy.as_str(),
            self.fraction_bp,
            self.position_generation
        )
    }
}

/// Contracts `ExitIntentReceipt`. `status`: Queued (a sell) or StopRaised.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntentReceipt {
    pub key: String,
    pub episode_id: EpisodeId,
    pub policy: String,
    pub fraction_bp: Option<i32>,
    pub position_generation: i64,
    pub status: String,
    pub quantity: Option<i64>,
    pub stop_from: Option<Decimal>,
    pub stop_to: Option<Decimal>,
    pub requested_at: DateTime<Utc>,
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

fn receipt_of(r: &PgRow) -> Result<(IntentReceipt, String), StorageError> {
    Ok((
        IntentReceipt {
            key: r.try_get("idempotency_key")?,
            episode_id: EpisodeId::from_uuid(r.try_get("episode_id")?),
            policy: r.try_get("policy_id")?,
            fraction_bp: r.try_get("fraction_bp")?,
            position_generation: r.try_get("position_generation")?,
            status: r.try_get("status")?,
            quantity: r.try_get("quantity")?,
            stop_from: r.try_get("stop_from")?,
            stop_to: r.try_get("stop_to")?,
            requested_at: r.try_get("requested_at")?,
        },
        r.try_get("request_hash")?,
    ))
}

async fn by_key(
    t: &mut Tx<'_>,
    key: &str,
) -> Result<Option<(IntentReceipt, String)>, StorageError> {
    sqlx::query(
        "SELECT * FROM desk.position_agent_intent
          WHERE tenant_id = desk.current_tenant() AND idempotency_key = $1",
    )
    .bind(key)
    .fetch_optional(&mut **t)
    .await?
    .as_ref()
    .map(receipt_of)
    .transpose()
}

/// The frame of `ep` on Market run `r` at `now`, with the generation and controller read after
/// `load_episode` locked the row.
async fn frame_in_tx(
    t: &mut Tx<'_>,
    r: &RunRef,
    ep: &Episode,
    pending: i64,
    now: DateTime<Utc>,
) -> Result<(PositionFrame, String), StorageError> {
    let policy: ExitPolicy = serde_json::from_value(ep.exit_policy.clone())
        .map_err(|e| StorageError::Conflict(format!("pinned exit policy: {e}")))?;
    let (generation, controller): (i64, String) = sqlx::query_as(
        "SELECT position_generation, controller FROM desk.position_episode
          WHERE tenant_id = desk.current_tenant() AND episode_id = $1",
    )
    .bind(ep.id)
    .fetch_one(&mut **t)
    .await?;
    let avg_cost: Option<Decimal> = sqlx::query_scalar(
        "SELECT sum(e.quantity * e.price_usd) / NULLIF(sum(e.quantity), 0)
           FROM desk.execution e
           JOIN desk.order_intent i USING (tenant_id, account_id, environment, intent_id)
          WHERE i.tenant_id = desk.current_tenant() AND i.run_id = $1 AND i.kind = 'entry'
            AND e.status = 'active'",
    )
    .bind(r.run.as_uuid())
    .fetch_one(&mut **t)
    .await?;
    let mark = match &r.market {
        Some((symbol, _)) => crate::market_data::mark(t, r.account, symbol, now)
            .await?
            .map(|m| m.price),
        None => None,
    };
    Ok((
        PositionFrame {
            position_generation: generation,
            held_qty: if ep.closed { 0 } else { ep.held },
            pending_exit_qty: pending,
            avg_cost: avg_cost.unwrap_or(Decimal::ZERO),
            stop: policy.protective_stop.trigger,
            scale_out_trigger: policy.scale_out.trigger_close_gte,
            final_target: policy.final_target.map(|f| f.trigger_close_gte),
            mark,
            tick: crate::market_proposal::tick(),
        },
        controller,
    ))
}

/// `getPositionFrame`: the frame of the run's position episode at `now`. Paper Market runs only.
pub async fn frame(
    pool: &PgPool,
    tenant: TenantId,
    run: RunId,
    now: DateTime<Utc>,
) -> Result<FrameDto, StorageError> {
    tx::with_retry(pool, tenant, move |t| {
        async move {
            let r = load_run(t, run).await?;
            if r.env != Environment::Paper {
                return Err(StorageError::Api(ApiError::new(
                    ErrorCode::LiveDisabled,
                    "The position agent is paper only; live is disabled.",
                )));
            }
            if !r.is_market() {
                return Err(StorageError::Conflict(MARKET_ONLY.into()));
            }
            let ep = load_episode(t, run)
                .await?
                .ok_or(StorageError::NotFound("position episode"))?;
            let live = live_orders(t, run).await?;
            let (frame, controller) = frame_in_tx(t, &r, &ep, pending_exit(&live), now).await?;
            Ok(FrameDto {
                episode_id: EpisodeId::from_uuid(ep.id),
                run_id: run,
                instrument_id: ep.instrument.clone(),
                controller,
                frame,
            })
        }
        .boxed()
    })
    .await
}

struct Stored<'a> {
    status: &'a str,
    intent: Option<Uuid>,
    quantity: Option<i64>,
    stop: Option<(Decimal, Decimal)>,
}

async fn store(
    t: &mut Tx<'_>,
    r: &RunRef,
    episode: EpisodeId,
    c: &IntentInput,
    s: Stored<'_>,
    now: DateTime<Utc>,
) -> Result<IntentReceipt, StorageError> {
    sqlx::query(
        "INSERT INTO desk.position_agent_intent
           (tenant_id, idempotency_key, episode_id, account_id, environment, policy_id,
            fraction_bp, position_generation, request_hash, status, intent_id, quantity,
            stop_from, stop_to, reason, requested_at)
         VALUES (desk.current_tenant(), $1, $2, $3, 'paper', $4, $5, $6, $7, $8, $9, $10, $11,
                 $12, $13, $14)",
    )
    .bind(&c.key)
    .bind(episode.as_uuid())
    .bind(r.account.as_uuid())
    .bind(c.policy.as_str())
    // In TRIM_FRACTIONS_BP (`check_shape`), so the cast is exact.
    .bind(c.fraction_bp.map(|f| f as i32))
    .bind(c.position_generation)
    .bind(c.request_hash(episode))
    .bind(s.status)
    .bind(s.intent)
    .bind(s.quantity)
    .bind(s.stop.map(|(from, _)| from))
    .bind(s.stop.map(|(_, to)| to))
    .bind(&c.reason)
    .bind(now)
    .execute(&mut **t)
    .await?;
    by_key(t, &c.key)
        .await?
        .map(|(receipt, _)| receipt)
        .ok_or(StorageError::NotFound("exit intent"))
}

async fn submit_in_tx(
    t: &mut Tx<'_>,
    tenant: TenantId,
    episode: EpisodeId,
    c: &IntentInput,
    now: DateTime<Utc>,
) -> Result<IntentReceipt, StorageError> {
    let head: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT run_id, environment::text FROM desk.position_episode
          WHERE tenant_id = desk.current_tenant() AND episode_id = $1",
    )
    .bind(episode.as_uuid())
    .fetch_optional(&mut **t)
    .await?;
    let (run, env) = head.ok_or(StorageError::NotFound("position episode"))?;
    // Fail closed: anything but a paper episode is refused before anything else is read.
    if env.parse::<Environment>().ok() != Some(Environment::Paper) {
        return Err(StorageError::Api(ApiError::new(
            ErrorCode::LiveDisabled,
            "The position agent is paper only; live is disabled.",
        )));
    }
    let r = load_run(t, RunId::from_uuid(run)).await?;
    // Same lock order as the supervisor, dispatch and booking: account first.
    sqlx::query("SELECT 1 FROM desk.account WHERE tenant_id = $1 AND account_id = $2 FOR UPDATE")
        .bind(tenant.as_uuid())
        .bind(r.account.as_uuid())
        .execute(&mut **t)
        .await?;
    if let Some((found, hash)) = by_key(t, &c.key).await? {
        if hash != c.request_hash(episode) {
            return Err(StorageError::Api(ApiError::new(
                ErrorCode::IdempotencyConflict,
                "This key was used with another exit intent.",
            )));
        }
        return Ok(found);
    }
    if !r.is_market() {
        return Err(StorageError::Conflict(MARKET_ONLY.into()));
    }
    let ep = load_episode(t, r.run)
        .await?
        .ok_or(StorageError::NotFound("position episode"))?;
    let at = minute_of(now);
    // The mandate's authority at its active revision, share-locked to the end of this
    // transaction. Anything but Automatic execution (or an unreadable one) refuses.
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
        return Err(StorageError::Conflict(REVIEW_REQUIRED.into()));
    }
    let mut live = live_orders(t, r.run).await?;
    let (frame, controller) = frame_in_tx(t, &r, &ep, pending_exit(&live), now).await?;
    if controller == "human" {
        return Err(StorageError::Conflict(HUMAN_CONTROL.into()));
    }
    if frame.position_generation != c.position_generation {
        return Err(StorageError::Api(ApiError {
            // The whole frame, as `getPositionFrame` serves it, so the agent can decide again.
            current: Some(
                serde_json::to_value(FrameDto {
                    episode_id: episode,
                    run_id: r.run,
                    instrument_id: ep.instrument.clone(),
                    controller: controller.clone(),
                    frame: frame.clone(),
                })
                .map_err(|e| StorageError::Conflict(e.to_string()))?,
            ),
            ..ApiError::new(
                ErrorCode::Conflict,
                "STALE_FRAME: the position changed since the frame was read; read it again.",
            )
        }));
    }
    if live
        .iter()
        .any(|o| o.kind != "entry" && o.state == "submission_unknown")
    {
        return Err(StorageError::Conflict(
            "EXIT_PENDING: an order of unknown fate must settle first.".into(),
        ));
    }
    // Queuing an exit does not move the generation, so a frame read before the agent's own exit
    // was queued would still pass: refuse every new intent until that exit is done.
    let working: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.position_agent_intent a
                          JOIN desk.order_intent i
                            ON i.tenant_id = a.tenant_id AND i.intent_id = a.intent_id
                         WHERE a.tenant_id = desk.current_tenant() AND a.episode_id = $1
                           AND i.state NOT IN ('filled','canceled','rejected','expired'))",
    )
    .bind(episode.as_uuid())
    .fetch_one(&mut **t)
    .await?;
    if working {
        return Err(StorageError::Conflict(
            "EXIT_WORKING: the agent's earlier exit is still working; wait for it to finish."
                .into(),
        ));
    }
    let policy = c.policy.as_str();
    let stored = match decide(c.policy, c.fraction_bp, &frame) {
        Err(refusal) => {
            return Err(StorageError::Conflict(format!(
                "{}: the policy {policy} has nothing it may do on this position.",
                refusal.code()
            )))
        }
        Ok(ExitAction::Sell { qty }) => match reduce(t, &r, &ep, &mut live, qty).await? {
            None => {
                return Err(StorageError::Conflict(format!(
                    "NOTHING_FREE: every share held is already being sold ({policy})."
                )))
            }
            Some((intent, qty)) => {
                emit(
                    t,
                    tenant,
                    &r,
                    Fact {
                        producer: "account.supervisor",
                        key: format!("agent_exit:{}", c.key),
                        event_type: EventType::PositionReviewed,
                        at,
                        decision: None,
                        summary: format!(
                            "The position agent sold {qty} shares by {policy}: {}",
                            c.reason
                        ),
                        // No generated id here: two replays must produce identical events.
                        payload: json!({ "rule": "agent_intent", "policy": policy,
                                         "fraction_bp": c.fraction_bp, "quantity": qty,
                                         "position_generation": frame.position_generation,
                                         "reason": c.reason }),
                        display: None,
                    },
                )
                .await?;
                Stored {
                    status: "Queued",
                    intent: Some(intent),
                    quantity: Some(qty),
                    stop: None,
                }
            }
        },
        Ok(ExitAction::RaiseStop { from, to }) => {
            let mut pinned: ExitPolicy = serde_json::from_value(ep.exit_policy.clone())
                .map_err(|e| StorageError::Conflict(format!("pinned exit policy: {e}")))?;
            // Never lowered: the registry already refused anything at or below the stop.
            pinned.protective_stop.trigger = to;
            sqlx::query(
                "UPDATE desk.position_episode SET exit_policy = $2
                  WHERE tenant_id = desk.current_tenant() AND episode_id = $1",
            )
            .bind(ep.id)
            .bind(serde_json::to_value(&pinned).map_err(|e| StorageError::Conflict(e.to_string()))?)
            .execute(&mut **t)
            .await?;
            // The working stop takes the raised trigger (replaced at the venue by dispatch).
            let venue_target = crate::dispatch::venue_stop_target(
                t,
                r.account,
                &ep.instrument,
                r.run,
                ep.held,
                (ep.held - frame.pending_exit_qty).max(0),
            )
            .await?;
            protect(
                t,
                &r,
                to,
                ep.held,
                frame.pending_exit_qty,
                &live,
                venue_target,
            )
            .await?;
            emit(
                t,
                tenant,
                &r,
                Fact {
                    producer: "account.supervisor",
                    key: format!("agent_stop:{}", c.key),
                    event_type: EventType::ProtectionUpdated,
                    at,
                    decision: None,
                    summary: format!(
                        "The position agent raised the stop from {from} to {to} by {policy}: {}",
                        c.reason
                    ),
                    payload: json!({ "kind": "stop_raised", "rule": "agent_intent",
                                     "policy": policy, "from": from.to_string(),
                                     "to": to.to_string() }),
                    display: None,
                },
            )
            .await?;
            Stored {
                status: "StopRaised",
                intent: None,
                quantity: None,
                stop: Some((from, to)),
            }
        }
    };
    store(t, &r, episode, c, stored, now).await
}

/// The body's shape: a registered fraction for a trim and none for any other policy.
fn check_shape(c: &IntentInput) -> Result<(), StorageError> {
    let message = match (c.policy, c.fraction_bp) {
        (PolicyId::Trim, Some(bp)) if TRIM_FRACTIONS_BP.contains(&bp) => None,
        (PolicyId::Trim, _) => Some("trim/v1 needs fraction_bp 2500, 5000 or 7500."),
        (_, Some(_)) => Some("fraction_bp is only for trim/v1."),
        _ => None,
    };
    match message {
        Some(m) => Err(invalid("fraction_bp", m)),
        None => Ok(()),
    }
}

/// `submitExitIntent`. Refusals are 409 and store nothing; a stale generation is 409 with the
/// current frame.
pub async fn submit(
    pool: &PgPool,
    tenant: TenantId,
    episode: EpisodeId,
    c: IntentInput,
    now: DateTime<Utc>,
) -> Result<IntentReceipt, StorageError> {
    let key_len = c.key.chars().count();
    if c.key.trim().is_empty() || key_len > 200 {
        return Err(invalid("key", "key must be 1 to 200 characters."));
    }
    let n = c.reason.chars().count();
    if c.reason.trim().is_empty() || n > 200 {
        return Err(invalid("reason", "reason must be 1 to 200 characters."));
    }
    if c.position_generation < 0 {
        return Err(invalid(
            "position_generation",
            "position_generation must be at least 0.",
        ));
    }
    check_shape(&c)?;
    tx::with_retry(pool, tenant, move |t| {
        let c = c.clone();
        async move { submit_in_tx(t, tenant, episode, &c, now).await }.boxed()
    })
    .await
}

/// Whether `key` is already stored for `episode` (the route answers 200 for a replay).
pub async fn exists(
    pool: &PgPool,
    tenant: TenantId,
    episode: EpisodeId,
    key: &str,
) -> Result<bool, StorageError> {
    let mut t = tx::scoped_read(pool, tenant).await?;
    Ok(by_key(&mut t, key)
        .await?
        .is_some_and(|(r, _)| r.episode_id == episode))
}
