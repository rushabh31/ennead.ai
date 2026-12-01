//! Owner: Ennead_8 A3. `GET /v1/accounts/{accountId}/attention` (A §4.6): the single source of
//! the desk queue and "What needs me". Read-only; run it in a `tx::scoped_snapshot` transaction.
//! Order: decisions (soonest expiry first), unprotected positions, entries paused, mandates
//! paused, models staged.
use crate::tx::Tx;
use crate::StorageError;
use chrono::{DateTime, Utc};
use domain::enums::Environment;
use domain::ids::AccountId;
use domain::money::serde_money2;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// OpenAPI `AttentionItem` (a `oneOf` keyed by `kind`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AttentionItemDto {
    Decision {
        run_id: Uuid,
        display_id: String,
        decision_id: Uuid,
        symbol: String,
        expires_at: DateTime<Utc>,
        environment: Environment,
    },
    Unprotected {
        run_id: Uuid,
        display_id: String,
        symbol: String,
        held_qty: i64,
        confirmed_protective_qty: i64,
        working_qty: i64,
        #[serde(with = "serde_money2::option")]
        working_limit_price: Option<Decimal>,
    },
    EntriesPaused {
        environment: Environment,
    },
    MandatePaused {
        mandate_id: Uuid,
        mandate_name: String,
    },
    ModelsStaged {
        staged: i64,
        environment: Environment,
    },
}

/// OpenAPI `Attention`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttentionDto {
    pub account_id: AccountId,
    pub environment: Environment,
    /// Highest trace seq of the account's runs reflected here.
    pub watermark: i64,
    pub items: Vec<AttentionItemDto>,
}

pub async fn get(tx: &mut Tx<'_>, account: AccountId) -> Result<AttentionDto, StorageError> {
    let (env, paused, watermark): (String, bool, i64) = sqlx::query_as(
        "SELECT a.environment::text, a.paused,
                (SELECT COALESCE(max(e.seq), 0) FROM desk.trace_event e
                   JOIN desk.workflow_run r USING (tenant_id, run_id)
                  WHERE r.tenant_id = a.tenant_id AND r.account_id = a.account_id)
           FROM desk.account a
          WHERE a.tenant_id = desk.current_tenant() AND a.account_id = $1",
    )
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("account"))?;
    let environment: Environment = env.parse()?;
    let mut items = Vec::new();

    type DecisionRow = (Uuid, String, Uuid, Option<String>, DateTime<Utc>);
    let decisions: Vec<DecisionRow> = sqlx::query_as(
        "SELECT r.run_id, r.display_id, d.decision_id, d.proposal->>'symbol', d.expires_at
           FROM desk.decision d
           JOIN desk.workflow_run r ON r.tenant_id = d.tenant_id AND r.run_id = d.run_id
          WHERE d.tenant_id = desk.current_tenant() AND d.account_id = $1
            AND d.status = 'pending_approval'
          ORDER BY d.expires_at, d.decision_id",
    )
    .bind(account.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    items.extend(decisions.into_iter().map(
        |(run_id, display_id, decision_id, symbol, expires_at)| AttentionItemDto::Decision {
            run_id,
            display_id,
            decision_id,
            symbol: symbol.unwrap_or_default(),
            expires_at,
            environment,
        },
    ));

    type UnprotectedRow = (Uuid, String, String, i64, i64, i64, Option<Decimal>);
    let unprotected: Vec<UnprotectedRow> = sqlx::query_as(
        "SELECT r.run_id, r.display_id,
                COALESCE(d.proposal->>'symbol', r.market_symbol, p.instrument_id),
                p.held_qty, p.confirmed_protective_qty,
                COALESCE((SELECT sum(i.leaves_qty) FROM desk.order_intent i
                           WHERE i.tenant_id = p.tenant_id AND i.run_id = p.run_id
                             AND i.kind = 'entry'
                             AND i.state IN ('acknowledged','partially_filled')), 0)::bigint,
                (SELECT i.limit_usd FROM desk.order_intent i
                  WHERE i.tenant_id = p.tenant_id AND i.run_id = p.run_id AND i.kind = 'entry'
                    AND i.state IN ('acknowledged','partially_filled')
                  ORDER BY i.created_at DESC LIMIT 1)
           FROM desk.position_episode p
           JOIN desk.workflow_run r ON r.tenant_id = p.tenant_id AND r.run_id = p.run_id
           LEFT JOIN LATERAL (SELECT x.proposal FROM desk.decision x
                               WHERE x.tenant_id = r.tenant_id AND x.run_id = r.run_id
                                 AND x.status IN ('approved','auto_authorized')
                               ORDER BY x.created_at DESC LIMIT 1) d ON true
          WHERE p.tenant_id = desk.current_tenant() AND p.account_id = $1
            AND p.state <> 'closed' AND p.held_qty > p.confirmed_protective_qty
          ORDER BY r.created_at, r.run_id",
    )
    .bind(account.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    items.extend(unprotected.into_iter().map(
        |(run_id, display_id, symbol, held, confirmed, working, limit)| {
            AttentionItemDto::Unprotected {
                run_id,
                display_id,
                symbol,
                held_qty: held,
                confirmed_protective_qty: confirmed,
                working_qty: working,
                working_limit_price: limit.map(|l| l.round_dp(2)),
            }
        },
    ));

    if paused {
        items.push(AttentionItemDto::EntriesPaused { environment });
    }

    let mandates: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT m.mandate_id, COALESCE(v.name, '')
           FROM desk.mandate m
           LEFT JOIN desk.mandate_version v ON v.tenant_id = m.tenant_id
                AND v.mandate_id = m.mandate_id AND v.revision = m.active_revision
          WHERE m.tenant_id = desk.current_tenant() AND m.account_id = $1 AND m.paused
          ORDER BY v.name, m.mandate_id",
    )
    .bind(account.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    items.extend(mandates.into_iter().map(|(mandate_id, mandate_name)| {
        AttentionItemDto::MandatePaused {
            mandate_id,
            mandate_name,
        }
    }));

    // Staged model drafts for this account's book (the routing summary is per environment).
    let staged = crate::model_routing::summary(tx, environment).await?.staged;
    if staged > 0 {
        items.push(AttentionItemDto::ModelsStaged {
            staged,
            environment,
        });
    }
    Ok(AttentionDto {
        account_id: account,
        environment,
        watermark,
        items,
    })
}
