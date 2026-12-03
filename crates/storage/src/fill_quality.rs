//! `desk.fill_quality` (firm review #4, migration 0041): modelled versus realized price and the
//! filled fraction of every booked execution, and the measured slippage that may raise the cost
//! model (`calibration::cost::with_measured_slippage`). RLS scopes every row.
use crate::tx::Tx;
use crate::StorageError;
use calibration::cost::MeasuredSlippage;
use domain::ids::AccountId;
use domain::enums::Environment;
use rust_decimal::Decimal;
use uuid::Uuid;

/// Records the booked execution `execution_id` of `intent` once, in the booking transaction.
/// Modelled price: the limit of a limit order (a marketable limit can never fill worse, so its
/// cost shows as the filled fraction), the trigger of a stop, and for a supervisor's market exit
/// the rule's trigger price (`exit.triggered` `trigger_usd`); none for a flatten or agent exit.
/// shortcut: a market exit's slippage includes the spread crossed, so it may overstate cost (it can
/// only raise the model); record the bid at trigger if that over-raises in practice.
/// Slippage is signed so that worse than modelled is positive on both sides.
pub(crate) async fn record(
    tx: &mut Tx<'_>,
    account: AccountId,
    env: Environment,
    intent: Uuid,
    execution_id: &str,
) -> Result<(), StorageError> {
    sqlx::query(
        "INSERT INTO desk.fill_quality (tenant_id, account_id, environment, source_key,
            broker_execution_id, intent_id, kind, order_type, side, gateway, modelled_usd,
            realized_usd, slippage_bp, fill_qty, intent_filled_qty, intent_qty, filled_fraction,
            venue_time)
         SELECT e.tenant_id, e.account_id, e.environment, 'exec:' || e.broker_execution_id,
                e.broker_execution_id, i.intent_id, i.kind, i.order_type, e.side, i.gateway, m.px,
                e.price_usd,
                (CASE WHEN e.side = 'buy' THEN e.price_usd - m.px ELSE m.px - e.price_usd END)
                    * 10000 / NULLIF(m.px, 0),
                e.quantity, i.filled_qty, i.quantity, i.filled_qty::numeric / NULLIF(i.quantity, 0),
                e.venue_time
           FROM desk.execution e
           JOIN desk.order_intent i USING (tenant_id, account_id, environment, intent_id)
           CROSS JOIN LATERAL (SELECT CASE i.order_type WHEN 'limit' THEN i.limit_usd
                                                        WHEN 'stop' THEN i.stop_usd
                                                        WHEN 'market' THEN (
                    SELECT (t.payload ->> 'trigger_usd')::numeric FROM desk.trace_event t
                     WHERE t.tenant_id = e.tenant_id AND t.run_id = i.run_id
                       AND t.event_type = 'exit.triggered'
                       AND t.payload ->> 'intent_id' = i.intent_id::text
                     LIMIT 1) END AS px) m
          WHERE e.tenant_id = desk.current_tenant() AND e.account_id = $1
            AND e.environment = $2::desk.environment AND e.broker_execution_id = $3
            AND i.intent_id = $4
         ON CONFLICT DO NOTHING",
    )
    .bind(account.as_uuid())
    .bind(env.as_str())
    .bind(execution_id)
    .bind(intent)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Mean slippage of the account's latest `n` venue fills of `order_type` that have a modelled
/// price; `None` when there are none. Simulator fills never count, so fixture runs never move the
/// cost model.
pub async fn measured_slippage(
    tx: &mut Tx<'_>,
    account: AccountId,
    env: Environment,
    order_type: &str,
    n: u32,
) -> Result<Option<MeasuredSlippage>, StorageError> {
    let (fills, mean): (i64, Option<Decimal>) = sqlx::query_as(
        "SELECT count(*), avg(slippage_bp) FROM (
            SELECT slippage_bp FROM desk.fill_quality
             WHERE tenant_id = desk.current_tenant() AND account_id = $1
               AND environment = $2::desk.environment AND order_type = $3
               AND gateway <> 'simulator' AND slippage_bp IS NOT NULL
             ORDER BY venue_time DESC, broker_execution_id DESC
             LIMIT $4) latest",
    )
    .bind(account.as_uuid())
    .bind(env.as_str())
    .bind(order_type)
    .bind(i64::from(n))
    .fetch_one(&mut **tx)
    .await?;
    Ok(mean.map(|mean_bp| MeasuredSlippage {
        fills: u32::try_from(fills).unwrap_or(u32::MAX),
        mean_bp,
    }))
}
