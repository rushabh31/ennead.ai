//! Owner: task G. Receipt revisions and the export download.
use crate::tx::Tx;
use crate::StorageError;
use domain::enums::RoleKey;
use domain::ids::{RunId, TradeId};
use domain::money::fmt2;
use domain::policy::strategy_label_for_id;
use domain::time::bar_label_et;
use rust_decimal::Decimal;
use serde_json::{json, Value};

/// Latest receipt body (receipt.v1.json).
pub async fn latest(
    tx: &mut Tx<'_>,
    run: RunId,
) -> Result<Option<serde_json::Value>, StorageError> {
    revision(tx, run, None).await
}

/// One revision, or the latest when `revision` is `None`.
pub async fn revision(
    tx: &mut Tx<'_>,
    run: RunId,
    revision: Option<i32>,
) -> Result<Option<Value>, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT body FROM desk.receipt_revision
          WHERE tenant_id = desk.current_tenant() AND run_id = $1
            AND ($2::int IS NULL OR revision = $2)
          ORDER BY revision DESC LIMIT 1",
    )
    .bind(run.as_uuid())
    .bind(revision)
    .fetch_optional(&mut **tx)
    .await?)
}

/// The receipt of a trade (position episode).
pub async fn by_trade(
    tx: &mut Tx<'_>,
    trade: TradeId,
    revision: Option<i32>,
) -> Result<Option<Value>, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT body FROM desk.receipt_revision
          WHERE tenant_id = desk.current_tenant() AND trade_id = $1
            AND ($2::int IS NULL OR revision = $2)
          ORDER BY revision DESC LIMIT 1",
    )
    .bind(trade.as_uuid())
    .bind(revision)
    .fetch_optional(&mut **tx)
    .await?)
}

fn actor(role: i16) -> &'static str {
    RoleKey::from_index(role).map_or("Paper gateway", RoleKey::display_name)
}

/// `(display_id, body)`: the latest receipt merged over the prototype export fields. Receipt keys
/// win, except `run_id`, which is the display id (the UUID moves to `run_uuid`).
pub async fn export(tx: &mut Tx<'_>, run: RunId) -> Result<Option<(String, Value)>, StorageError> {
    let Some(receipt) = latest(tx, run).await? else {
        return Ok(None);
    };
    let (display_id, environment, status, pins, bar): (String, String, String, Value, Option<i32>) =
        sqlx::query_as(
            "SELECT r.display_id, r.environment::text, r.status, r.profile_pins, c.bar
               FROM desk.workflow_run r
               LEFT JOIN desk.run_clock c USING (tenant_id, run_id)
              WHERE r.tenant_id = desk.current_tenant() AND r.run_id = $1",
        )
        .bind(run.as_uuid())
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(StorageError::NotFound("run"))?;
    let tape: Vec<(i32, i16, String, Option<String>, i32, Decimal)> = sqlx::query_as(
        "SELECT display_bar, display_role, display_title, display_detail, display_qty, display_price
           FROM desk.trace_event
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND tape
            AND ($2::int IS NULL OR display_bar <= $2)
          ORDER BY display_bar,
                   CASE WHEN producer IN ('research.outcome_reviewer', 'research.position_monitor') THEN 7
                        WHEN producer LIKE 'research.%' THEN 0
                        WHEN producer = 'api' THEN 1
                        WHEN producer = 'market.resolve' THEN 2
                        WHEN producer = 'account.admission' THEN 3
                        WHEN producer = 'account.supervisor' THEN 4
                        WHEN producer = 'account.gateway' THEN 5
                        WHEN producer = 'account.settlement' THEN 6
                        ELSE 8 END,
                   producer, seq",
    )
    .bind(run.as_uuid())
    .bind(bar)
    .fetch_all(&mut **tx)
    .await?;
    let traces: Vec<Value> = tape
        .into_iter()
        .map(|(bar, role, title, detail, qty, price)| {
            json!({
                "minute_et": bar_label_et(bar.unsigned_abs()), "actor": actor(role),
                "event": title, "summary": detail.unwrap_or_default(), "shares": qty,
                "price": (!price.is_zero()).then(|| fmt2(price)),
            })
        })
        .collect();
    let profiles: Vec<Value> = pins
        .as_array()
        .into_iter()
        .flatten()
        .map(|pin| {
            let role = pin["role"].as_str().unwrap_or_default();
            let name = RoleKey::ALL
                .into_iter()
                .find(|r| r.as_str() == role)
                .map_or_else(|| role.to_string(), |r| r.display_name().to_string());
            json!({"role": name, "revision": pin["revision"], "model": pin["model"]})
        })
        .collect();
    let version = receipt["strategy_version"].as_str().unwrap_or_default();
    let strategy = strategy_label_for_id(version).map_or_else(
        || version.to_string(),
        |label| match version.split_once('@') {
            Some((_, v)) => format!("{label} v{v}"),
            None => label.to_string(),
        },
    );
    let mut body = json!({
        "mode": environment, "status": status, "traces": traces, "strategy": strategy,
        "profile_revisions": profiles,
    });
    if let Some(quantity) = receipt["approved_terms"].get("quantity") {
        body["quantity"] = quantity.clone();
    }
    if let (Some(out), Some(keys)) = (body.as_object_mut(), receipt.as_object()) {
        out.extend(keys.clone());
        out.insert("run_id".into(), json!(display_id));
        out.insert("run_uuid".into(), json!(run));
    }
    Ok(Some((display_id, body)))
}
