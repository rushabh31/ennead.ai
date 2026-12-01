//! Per-run trace events: transactional `seq`, idempotent producers, tape activity.
use crate::tx::Tx;
use crate::StorageError;
use chrono::{DateTime, Utc};
use domain::enums::Environment;
use domain::events::{EventEnvelope, EventType, TapeDisplay};
use domain::ids::{AccountId, DecisionId, EventId, RunId, TenantId};
use domain::time::bar_label_et;
use rust_decimal::Decimal;
use sqlx::Row;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct NewEvent {
    pub run_id: RunId,
    pub account_id: AccountId,
    pub environment: Environment,
    pub decision_id: Option<DecisionId>,
    pub event_type: EventType,
    pub producer: String,
    pub producer_key: String,
    pub occurred_at: DateTime<Utc>,
    pub parent_event_ids: Vec<String>,
    pub causation_id: Option<Uuid>,
    pub strategy_version: Option<String>,
    pub evidence_refs: Vec<String>,
    pub summary: String,
    pub payload: serde_json::Value,
    pub display: Option<TapeDisplay>,
    pub tape: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppendResult {
    pub seq: i64,
    pub event_id: EventId,
    pub replayed: bool,
}

/// Idempotent on (run, producer, producer_key). Locks the run row, so `seq` is gap free.
/// Writes the tape activity line at once when the run clock has already reached the display bar.
pub async fn append(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    ev: NewEvent,
) -> Result<AppendResult, StorageError> {
    let run = ev.run_id.as_uuid();
    sqlx::query("SELECT 1 FROM desk.workflow_run WHERE tenant_id = $1 AND run_id = $2 FOR UPDATE")
        .bind(tenant.as_uuid())
        .bind(run)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(StorageError::NotFound("run"))?;
    let existing: Option<(i64, Uuid)> = sqlx::query_as(
        "SELECT seq, event_id FROM desk.trace_event
          WHERE tenant_id = $1 AND run_id = $2 AND producer = $3 AND producer_key = $4",
    )
    .bind(tenant.as_uuid())
    .bind(run)
    .bind(&ev.producer)
    .bind(&ev.producer_key)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((seq, id)) = existing {
        return Ok(AppendResult {
            seq,
            event_id: EventId::from_uuid(id),
            replayed: true,
        });
    }
    let seq: i64 = sqlx::query_scalar(
        "UPDATE desk.workflow_run SET last_seq = last_seq + 1, updated_at = now()
          WHERE tenant_id = $1 AND run_id = $2 RETURNING last_seq",
    )
    .bind(tenant.as_uuid())
    .bind(run)
    .fetch_one(&mut **tx)
    .await?;
    let event_id = EventId::new_v4();
    let d = ev.display.as_ref();
    sqlx::query(
        "INSERT INTO desk.trace_event (tenant_id, run_id, seq, event_id, event_type, account_id, environment,
           decision_id, parent_event_ids, correlation_id, causation_id, producer, producer_key, occurred_at,
           strategy_version, evidence_refs, summary, payload, display_bar, display_role, display_kind,
           display_title, display_detail, display_qty, display_price, tape)
         VALUES ($1,$2,$3,$4,$5,$6,$7::desk.environment,$8,$9,$2,$10,$11,$12,$13,$14,$15,$16,$17,
           $18,$19,$20,$21,$22,$23,$24,$25)",
    )
    .bind(tenant.as_uuid())
    .bind(run)
    .bind(seq)
    .bind(event_id.as_uuid())
    .bind(ev.event_type.as_str())
    .bind(ev.account_id.as_uuid())
    .bind(ev.environment.as_str())
    .bind(ev.decision_id.map(|d| d.as_uuid()))
    .bind(&ev.parent_event_ids)
    .bind(ev.causation_id)
    .bind(&ev.producer)
    .bind(&ev.producer_key)
    .bind(ev.occurred_at)
    .bind(&ev.strategy_version)
    .bind(&ev.evidence_refs)
    .bind(&ev.summary)
    .bind(&ev.payload)
    .bind(d.map(|d| d.bar as i32))
    .bind(d.map(|d| d.role))
    .bind(d.map(|d| d.kind.as_str()))
    .bind(d.map(|d| d.title.as_str()))
    .bind(d.map(|d| d.detail.as_str()))
    .bind(d.map_or(0, |d| d.qty) as i32)
    .bind(d.map_or(Decimal::ZERO, |d| d.price))
    .bind(ev.tape)
    .execute(&mut **tx)
    .await?;
    if let (true, Some(d)) = (ev.tape, d) {
        write_activity(tx, tenant, ev.run_id, d.bar, &d.title, ev.environment).await?;
    }
    Ok(AppendResult {
        seq,
        event_id,
        replayed: false,
    })
}

/// Writes '<display_id> · <HH:MM> ET · <title>' once, if the clock has reached `bar` and the run is
/// not in the instant seed phase (pace_mode 'seed', bars <= 10).
async fn write_activity(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: RunId,
    bar: u32,
    title: &str,
    env: Environment,
) -> Result<(), StorageError> {
    let clock: Option<(String, i32, String)> = sqlx::query_as(
        "SELECT r.display_id, c.bar, c.pace_mode FROM desk.workflow_run r
           JOIN desk.run_clock c USING (tenant_id, run_id)
          WHERE r.tenant_id = $1 AND r.run_id = $2",
    )
    .bind(tenant.as_uuid())
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let Some((display_id, clock_bar, pace_mode)) = clock else {
        return Ok(());
    };
    if i64::from(clock_bar) < i64::from(bar) || (pace_mode == "seed" && bar <= 10) {
        return Ok(());
    }
    let message = format!("{display_id} · {} ET · {title}", bar_label_et(bar));
    let seen: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.activity WHERE tenant_id = $1 AND kind = 'Paper trace' AND message = $2)",
    )
    .bind(tenant.as_uuid())
    .bind(&message)
    .fetch_one(&mut **tx)
    .await?;
    if !seen {
        crate::activity::log(tx, tenant, "Paper trace", &message, Utc::now(), Some(env)).await?;
    }
    Ok(())
}

/// Writes the activity lines for tape events of `bar` that were appended before the clock got there.
pub async fn activity_for_bar(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: RunId,
    bar: u32,
) -> Result<(), StorageError> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT display_title, environment::text FROM desk.trace_event
          WHERE tenant_id = $1 AND run_id = $2 AND tape AND display_bar = $3 ORDER BY seq",
    )
    .bind(tenant.as_uuid())
    .bind(run.as_uuid())
    .bind(bar as i32)
    .fetch_all(&mut **tx)
    .await?;
    for (title, env) in rows {
        write_activity(tx, tenant, run, bar, &title, env.parse()?).await?;
    }
    Ok(())
}

/// Wire form of a stored price: "0", otherwise at least two decimals ("50.00", "50.05").
fn display_price(stored: Decimal) -> Decimal {
    let mut d = stored.normalize();
    if !d.is_zero() && d.scale() < 2 {
        d.rescale(2);
    }
    d
}

/// Events with `seq > after`; with `visible_bar = Some(b)` only events without a display block or
/// with `display.bar <= b`.
pub async fn list_after(
    tx: &mut Tx<'_>,
    run: RunId,
    after: i64,
    visible_bar: Option<u32>,
    limit: i64,
) -> Result<Vec<EventEnvelope>, StorageError> {
    let rows = sqlx::query(
        "SELECT *, environment::text AS env FROM desk.trace_event
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND seq > $2
            AND ($3::int IS NULL OR display_bar IS NULL OR display_bar <= $3)
          ORDER BY seq LIMIT $4",
    )
    .bind(run.as_uuid())
    .bind(after)
    .bind(visible_bar.map(|b| b as i32))
    .bind(limit)
    .fetch_all(&mut **tx)
    .await?;
    rows.into_iter()
        .map(|r| {
            let display = match r.try_get::<Option<i32>, _>("display_bar")? {
                None => None,
                Some(bar) => Some(TapeDisplay {
                    bar: bar as u32,
                    role: r.try_get::<Option<i16>, _>("display_role")?.unwrap_or(-1),
                    kind: r
                        .try_get::<Option<String>, _>("display_kind")?
                        .unwrap_or_else(|| "Observe".into())
                        .parse()?,
                    title: r
                        .try_get::<Option<String>, _>("display_title")?
                        .unwrap_or_default(),
                    detail: r
                        .try_get::<Option<String>, _>("display_detail")?
                        .unwrap_or_default(),
                    qty: i64::from(r.try_get::<i32, _>("display_qty")?),
                    price: display_price(r.try_get("display_price")?),
                }),
            };
            Ok(EventEnvelope {
                schema_version: r.try_get::<i32, _>("schema_version")? as u32,
                event_id: EventId::from_uuid(r.try_get("event_id")?),
                event_type: r.try_get::<String, _>("event_type")?.parse::<EventType>()?,
                seq: r.try_get("seq")?,
                tenant_id: TenantId::from_uuid(r.try_get("tenant_id")?),
                account_id: AccountId::from_uuid(r.try_get("account_id")?),
                run_id: RunId::from_uuid(r.try_get("run_id")?),
                decision_id: r
                    .try_get::<Option<Uuid>, _>("decision_id")?
                    .map(DecisionId::from_uuid),
                environment: r.try_get::<String, _>("env")?.parse()?,
                parent_event_ids: r.try_get("parent_event_ids")?,
                correlation_id: r.try_get("correlation_id")?,
                causation_id: r.try_get("causation_id")?,
                producer: r.try_get("producer")?,
                occurred_at: r.try_get("occurred_at")?,
                recorded_at: r.try_get("recorded_at")?,
                strategy_version: r.try_get("strategy_version")?,
                evidence_refs: r.try_get("evidence_refs")?,
                summary: r.try_get("summary")?,
                payload: r.try_get("payload")?,
                display,
                tape: r.try_get("tape")?,
            })
        })
        .collect()
}
