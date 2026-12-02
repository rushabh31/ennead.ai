//! Live-readiness W0 (frozen signatures), filled by P2 (storage) and used by P3 (worker).
//! `desk.alert_outbox` (migration 0032): rows an operator must see now. Append-only (INSERT and
//! SELECT only). The webhook or pager sender is deferred by design: the doctor and the UI read
//! the rows; nothing here sends anything anywhere. An alert never changes a gate. `payload` is a
//! JSON object and never carries key material.
use crate::tx::{self, Tx};
use crate::StorageError;
use chrono::{DateTime, Utc};
use domain::ids::{AccountId, TenantId};
use futures::FutureExt;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

/// Alert kinds (snake_case; the column CHECK accepts `^[a-z][a-z0-9_]{0,63}$`).
pub mod kind {
    /// Live shares without a protective stop at the venue.
    pub const UNPROTECTED_SHARES: &str = "unprotected_shares";
    /// A submission whose outcome the venue never confirmed.
    pub const UNKNOWN_SUBMISSION: &str = "unknown_submission";
    /// The live venue could not be read (`venue_unreadable` opened).
    pub const VENUE_UNREADABLE: &str = "venue_unreadable";
    /// A part-filled entry cancelled by the 30 s rule.
    pub const ENTRY_CANCELLED_UNPROTECTED: &str = "entry_cancelled_unprotected";
    /// A live worker stopping while its account holds exposure.
    pub const WORKER_STOPPING_WITH_EXPOSURE: &str = "worker_stopping_with_exposure";
    /// A streamed fill not yet booked (waits for the activity sync).
    pub const UNBOOKED_STREAM_FILL: &str = "unbooked_stream_fill";
}

/// The column `severity`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertSeverity {
    Info,
    Warning,
    Critical,
}

impl AlertSeverity {
    pub fn as_str(self) -> &'static str {
        match self {
            AlertSeverity::Info => "info",
            AlertSeverity::Warning => "warning",
            AlertSeverity::Critical => "critical",
        }
    }
}

/// An alert to append.
#[derive(Debug, Clone, PartialEq)]
pub struct NewAlert {
    pub account_id: AccountId,
    /// One of [`kind`].
    pub kind: &'static str,
    pub severity: AlertSeverity,
    /// A JSON object; never key material.
    pub payload: serde_json::Value,
}

/// A stored alert.
#[derive(Debug, Clone, PartialEq)]
pub struct Alert {
    pub alert_id: Uuid,
    pub account_id: AccountId,
    pub kind: String,
    pub severity: AlertSeverity,
    pub payload: serde_json::Value,
    pub created_at: DateTime<Utc>,
}

impl AlertSeverity {
    fn parse(s: &str) -> Result<Self, StorageError> {
        match s {
            "info" => Ok(AlertSeverity::Info),
            "warning" => Ok(AlertSeverity::Warning),
            "critical" => Ok(AlertSeverity::Critical),
            other => Err(StorageError::Conflict(format!(
                "unknown alert severity {other}"
            ))),
        }
    }
}

/// Appends one alert in its own transaction; returns its id.
pub async fn append(
    pool: &PgPool,
    tenant: TenantId,
    alert: &NewAlert,
) -> Result<Uuid, StorageError> {
    let alert = alert.clone();
    tx::with_retry(pool, tenant, move |tx| {
        let alert = alert.clone();
        async move { append_tx(tx, &alert).await }.boxed()
    })
    .await
}

/// [`append`] inside the caller's transaction.
pub async fn append_tx(tx: &mut Tx<'_>, alert: &NewAlert) -> Result<Uuid, StorageError> {
    if !alert.payload.is_object() {
        return Err(StorageError::Conflict(
            "an alert payload is a JSON object".into(),
        ));
    }
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO desk.alert_outbox (tenant_id, alert_id, account_id, kind, severity, payload)
         VALUES (desk.current_tenant(), $1, $2, $3, $4, $5)",
    )
    .bind(id)
    .bind(alert.account_id.as_uuid())
    .bind(alert.kind)
    .bind(alert.severity.as_str())
    .bind(&alert.payload)
    .execute(&mut **tx)
    .await?;
    tracing::error!(page = "operator", alert = alert.kind, severity = alert.severity.as_str(),
        account = %alert.account_id, "alert recorded");
    Ok(id)
}

/// The newest alerts of the tenant (of one account when given), newest first, at most `limit`.
pub async fn recent(
    tx: &mut Tx<'_>,
    account: Option<AccountId>,
    limit: i64,
) -> Result<Vec<Alert>, StorageError> {
    let rows: Vec<(Uuid, Uuid, String, String, serde_json::Value, DateTime<Utc>)> = sqlx::query_as(
        "SELECT alert_id, account_id, kind, severity, payload, created_at
               FROM desk.alert_outbox
              WHERE tenant_id = desk.current_tenant()
                AND ($1::uuid IS NULL OR account_id = $1)
              ORDER BY created_at DESC, alert_id DESC LIMIT $2",
    )
    .bind(account.map(|a| a.as_uuid()))
    .bind(limit.clamp(0, 500))
    .fetch_all(&mut **tx)
    .await?;
    rows.into_iter()
        .map(|(alert_id, account, kind, severity, payload, created_at)| {
            Ok(Alert {
                alert_id,
                account_id: AccountId::from_uuid(account),
                kind,
                severity: AlertSeverity::parse(&severity)?,
                payload,
                created_at,
            })
        })
        .collect()
}

/// m1: a live entry left in `submission_unknown` for longer than `older_than_secs` raises one
/// `unknown_submission` alert (critical) per intent. The entry itself stays blocked behind its
/// critical `unknown_submission` break (never resent); this only makes it visible to the operator.
/// Returns how many alerts were appended now; an intent already alerted is not alerted again.
pub async fn escalate_unknown_entries(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    older_than_secs: i64,
) -> Result<u64, StorageError> {
    tx::with_retry(pool, tenant, move |tx| {
        async move {
            let stale: Vec<(Uuid, String, String, i64)> = sqlx::query_as(
                "SELECT i.intent_id, i.client_order_id, i.instrument_id, i.quantity
                   FROM desk.order_intent i
                  WHERE i.tenant_id = desk.current_tenant() AND i.account_id = $1
                    AND i.environment = 'live' AND i.kind = 'entry'
                    AND i.state = 'submission_unknown'
                    AND i.updated_at < clock_timestamp() - make_interval(secs => $2)
                    AND NOT EXISTS (SELECT 1 FROM desk.alert_outbox a
                          WHERE a.tenant_id = i.tenant_id AND a.kind = $3
                            AND a.payload->>'intent_id' = i.intent_id::text)
                  ORDER BY i.created_at, i.intent_id",
            )
            .bind(account.as_uuid())
            .bind(older_than_secs as f64)
            .bind(kind::UNKNOWN_SUBMISSION)
            .fetch_all(&mut **tx)
            .await?;
            let mut raised = 0;
            for (intent, client, instrument, quantity) in stale {
                append_tx(
                    tx,
                    &NewAlert {
                        account_id: account,
                        kind: kind::UNKNOWN_SUBMISSION,
                        severity: AlertSeverity::Critical,
                        payload: serde_json::json!({
                            "intent_id": intent.to_string(),
                            "client_order_id": client,
                            "instrument_id": instrument,
                            "quantity": quantity,
                            "problem": "A live entry's outcome at the broker is still unknown.",
                        }),
                    },
                )
                .await?;
                raised += 1;
            }
            Ok(raised)
        }
        .boxed()
    })
    .await
}
