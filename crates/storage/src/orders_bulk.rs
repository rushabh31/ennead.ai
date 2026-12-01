//! `POST /v1/accounts/{accountId}/orders/cancel-working`: requests the cancel of every unfilled
//! working entry order of an account. Filled shares, protective stops and exits are untouched.
//!
//! Each order goes through `orders::request_cancel` (same checks, trace event and outbox row as a
//! single cancel) under a key derived from the request key, so a retried or concurrent bulk cancel
//! never queues a second cancel. The answer is stored under the request key and replayed.
use crate::decisions::{replay, to_json, PrincipalCtx};
use crate::orders::{self, OrderSummaryDto};
use crate::tx::{self, Tx};
use crate::{activity, idempotency, StorageError};
use chrono::Utc;
use domain::enums::Environment;
use domain::ids::{AccountId, IntentId};
use futures::FutureExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// States a user cancel can target (as `orders::cancelable_state`).
const CANCELABLE: [&str; 4] = ["risk_accepted", "ready", "acknowledged", "partially_filled"];
/// Working entries whose submission must be resolved by the worker before a cancel.
const IN_FLIGHT: [&str; 2] = ["submitting", "submission_unknown"];

/// An entry the request could not cancel now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkippedOrderDto {
    pub intent_id: IntentId,
    pub state: String,
    pub reason: String,
}

/// 202 body of the bulk cancel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CancelWorkingDto {
    pub account_id: AccountId,
    pub canceled: Vec<OrderSummaryDto>,
    pub skipped: Vec<SkippedOrderDto>,
}

fn scope(account: AccountId) -> String {
    format!("POST /v1/accounts/{account}/orders/cancel-working")
}

fn request_hash() -> String {
    idempotency::request_hash(&json!({}))
}

/// The account's environment, its cancelable entries and its in-flight entries with their state.
type Work = (Environment, Vec<Uuid>, Vec<(Uuid, String)>);

/// The prior answer for this key, or the work to do.
async fn plan(
    tx: &mut Tx<'_>,
    account: AccountId,
    key: &str,
) -> Result<Result<CancelWorkingDto, Work>, StorageError> {
    if let Some(prior) =
        replay::<CancelWorkingDto>(tx, &scope(account), key, &request_hash()).await?
    {
        return Ok(Ok(prior));
    }
    let env: String = sqlx::query_scalar(
        "SELECT environment::text FROM desk.account
          WHERE tenant_id = desk.current_tenant() AND account_id = $1
          ORDER BY environment = 'live' DESC LIMIT 1",
    )
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("account"))?;
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT intent_id, state FROM desk.order_intent
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND kind = 'entry'
            AND quantity > filled_qty AND (state = ANY($2) OR state = ANY($3))
          ORDER BY created_at, intent_id",
    )
    .bind(account.as_uuid())
    .bind(&CANCELABLE[..])
    .bind(&IN_FLIGHT[..])
    .fetch_all(&mut **tx)
    .await?;
    let (cancel, in_flight): (Vec<_>, Vec<_>) = rows
        .into_iter()
        .partition(|(_, state)| CANCELABLE.contains(&state.as_str()));
    Ok(Err((
        env.parse()?,
        cancel.into_iter().map(|(id, _)| id).collect(),
        in_flight,
    )))
}

/// Requests the cancel of every unfilled working entry order of `account`. Idempotent per key.
pub async fn cancel_working(
    pool: &PgPool,
    p: &PrincipalCtx,
    account: AccountId,
    idem_key: &str,
) -> Result<CancelWorkingDto, StorageError> {
    let p = *p;
    let key = Arc::new(idem_key.to_string());
    let planned = {
        let mut t = tx::scoped_read(pool, p.tenant).await?;
        let planned = plan(&mut t, account, &key).await?;
        t.commit().await?;
        planned
    };
    let (env, cancel, in_flight) = match planned {
        Ok(prior) => return Ok(prior),
        Err(work) => work,
    };
    // One derived key per order: a repeat of this request replays each single cancel.
    let tag = idempotency::request_hash(&json!({ "bulk": key.as_str() }));
    let tag = &tag[tag.len().saturating_sub(24)..];
    let mut canceled = Vec::new();
    let mut skipped: Vec<SkippedOrderDto> = in_flight
        .into_iter()
        .map(|(id, state)| SkippedOrderDto {
            intent_id: IntentId::from_uuid(id),
            state,
            reason: "The submission is still being resolved by the account worker.".into(),
        })
        .collect();
    for id in cancel {
        let intent = IntentId::from_uuid(id);
        let derived = format!("cw-{}-{tag}", id.simple());
        match orders::request_cancel(pool, &p, intent, &derived).await {
            Ok(order) => canceled.push(order),
            // Filled, canceled or sent meanwhile: nothing to cancel any more.
            Err(StorageError::Conflict(reason)) => skipped.push(SkippedOrderDto {
                intent_id: intent,
                state: "changed".into(),
                reason,
            }),
            Err(e) => return Err(e),
        }
    }
    let result = CancelWorkingDto {
        account_id: account,
        canceled,
        skipped,
    };
    let stored = Arc::new(result.clone());
    tx::with_retry(pool, p.tenant, move |t| {
        let (key, stored) = (key.clone(), stored.clone());
        async move {
            let scope = scope(account);
            if let Some(prior) =
                replay::<CancelWorkingDto>(t, &scope, &key, &request_hash()).await?
            {
                // A concurrent request with this key answered first.
                return Ok(prior);
            }
            if !stored.canceled.is_empty() {
                let message = format!("Working orders cancelled: {}", stored.canceled.len());
                activity::log(t, p.tenant, "Execution", &message, Utc::now(), Some(env)).await?;
            }
            let body = to_json(&*stored)?;
            idempotency::store(t, p.tenant, &scope, &key, &request_hash(), 202, &body).await?;
            Ok((*stored).clone())
        }
        .boxed()
    })
    .await
}
