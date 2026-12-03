//! Firm review #6 for the acceptance fixtures: live approval needs 40 closed paper trades whose
//! normalised `x` sits around the calibration's `ev_net` (within 2 standard errors) and whose net
//! of receipt cost is above zero at 90% one-sided. `gross` alternates `ev_net ± ev_net/2` so the
//! mean is `ev_net` and the spread is real; `receipt` stores the zero model cost it is netted by.
#![allow(dead_code)]

use rust_decimal::Decimal;
use sqlx::PgPool;

/// The powered minimum (`storage::calibration_monitor::MIN_POWER_TRADES`).
pub const TRADES: i64 = 40;

/// The gross of the `n`th trade (1-based) of `notional` at entry with `executions` fills, so that
/// the monitor's `x = gross * reserved / notional - fee * executions` alternates around `ev_net`.
pub async fn gross(
    owner: &PgPool,
    calibration: uuid::Uuid,
    n: i64,
    notional: Decimal,
    executions: i64,
) -> Decimal {
    let (reserved, fee, ev_net): (Decimal, Decimal, Decimal) = sqlx::query_as(
        "SELECT reserved_capital, COALESCE((cost_model->>'fee_per_execution')::numeric, 0), ev_net
           FROM desk.calibration WHERE calibration_id = $1",
    )
    .bind(calibration)
    .fetch_one(owner)
    .await
    .expect("calibration figures");
    assert!(
        ev_net > Decimal::ZERO,
        "a powered record needs a positive ev_net"
    );
    let half = ev_net / Decimal::TWO;
    let x = if n % 2 == 0 {
        ev_net + half
    } else {
        ev_net - half
    };
    ((x + fee * Decimal::from(executions)) * notional / reserved).round_dp(8)
}

/// A final receipt for `run` with no model or allocated cost.
pub async fn receipt(owner: &PgPool, tenant: uuid::Uuid, run: uuid::Uuid) {
    sqlx::query(
        "INSERT INTO desk.receipt_revision (tenant_id, run_id, revision, trade_id, status, body,
           journal_watermark, usage_watermark)
         VALUES ($1, $2, 1, gen_random_uuid(), 'final', $3, 'w', 'w')",
    )
    .bind(tenant)
    .bind(run)
    .bind(serde_json::json!({ "llm_total": "0.00", "receipt_kind": "trade" }))
    .execute(owner)
    .await
    .expect("receipt");
}
