//! A live entry intent whose decision names a strategy version the tenant approved for live
//! (review E): what `live_access::check_send_intent` needs to let an entry through. Needs the live
//! account unlocked (the live entry intent guard). Shared by the storage and worker tests.
#![allow(dead_code)]

use chrono::{DateTime, Utc};
use domain::ids::{IntentId, TenantId, UserId};
use sqlx::PgPool;
use uuid::Uuid;

/// The market strategy version every helper here approves and names.
pub const VERSION: &str = "range-breakout@3";

/// Approves [`VERSION`] for live as `user` (desk_api), names it in a new decision and inserts an
/// unsent live entry intent of `live_account` for that decision (as the superuser). `now` must be
/// on or after the unlock.
pub async fn approved_live_entry(
    owner: &PgPool,
    tenant: TenantId,
    user: UserId,
    paper_account: domain::ids::AccountId,
    mandate: domain::ids::MandateId,
    live_account: domain::ids::AccountId,
    now: DateTime<Utc>,
) -> IntentId {
    let api = storage::testkit::role_pool(owner, "desk_api").await;
    let digest: String = sqlx::query_scalar(
        "SELECT content_digest FROM desk.strategy_version WHERE strategy_version_id = $1",
    )
    .bind(VERSION)
    .fetch_one(owner)
    .await
    .unwrap();
    let approved = storage::strategy_approval::approve(
        &api,
        tenant,
        user,
        VERSION,
        storage::strategy_approval::ApproveStrategyInput {
            confirm: storage::strategy_approval::approve_phrase(VERSION),
            content_digest: digest,
            note: None,
        },
        Some(format!("approve-{}", Uuid::new_v4().simple())),
        now,
    )
    .await;
    // Approved already (a second entry of the same test) is fine.
    if let Err(e) = &approved {
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM desk.strategy_approval WHERE strategy_version_id = $1)"
            )
            .bind(VERSION)
            .fetch_one(owner)
            .await
            .unwrap_or(false),
            "approve {VERSION}: {e:?}"
        );
    }
    let (run, decision, intent) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
           mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
           idempotency_key, request_hash, created_at)
         VALUES ($1, $2, $3, $4, 'paper', $5, 1, 'full_team', 'earnings-session', 'test',
           'Accepted', '[]', $6, 'h', now())",
    )
    .bind(tenant.as_uuid())
    .bind(run)
    .bind(format!("R-{}", 90_000 + run.as_u128() % 9_000))
    .bind(paper_account.as_uuid())
    .bind(mandate.as_uuid())
    .bind(format!("live-entry-{}", run.simple()))
    .execute(owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO desk.decision (tenant_id, decision_id, run_id, account_id, environment,
           mandate_id, mandate_revision, proposal, proposal_digest, authority, status, expires_at,
           created_at)
         VALUES ($1, $2, $3, $4, 'paper', $5, 1, $6, $7, 'approval_required', 'approved',
           now() + interval '1 day', now())",
    )
    .bind(tenant.as_uuid())
    .bind(decision)
    .bind(run)
    .bind(paper_account.as_uuid())
    .bind(mandate.as_uuid())
    .bind(serde_json::json!({ "strategy_version": VERSION }))
    .bind(format!("sha256:{}", decision.simple()))
    .execute(owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO desk.order_intent (tenant_id, account_id, environment, intent_id,
           client_order_id, kind, side, order_type, decision_id, decision_digest, strategy_digest,
           instrument_id, quantity, limit_usd, fee_cap_usd, expires_at, state, leaves_qty, gateway)
         VALUES ($1, $2, 'live', $3, $4, 'entry', 'buy', 'limit', $5, 'sha256:d', 'sha256:s',
           'AAPL', 1, 189.40, 1, now() + interval '1 day', 'ready', 1, 'alpaca_live')",
    )
    .bind(tenant.as_uuid())
    .bind(live_account.as_uuid())
    .bind(intent)
    .bind(format!("desk-{}", intent.simple()))
    .bind(decision)
    .execute(owner)
    .await
    .unwrap();
    IntentId::from_uuid(intent)
}

/// An intent id nothing has: for checks that refuse before the strategy is read, and for exits.
pub fn any_intent() -> IntentId {
    IntentId::from_uuid(Uuid::new_v4())
}
