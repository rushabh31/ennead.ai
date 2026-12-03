//! Realized-trade monitoring and automatic suspension of a calibration (design 9.1, 9.2). Package G
//! owns this file. It inserts only `suspend` events (the database policy refuses anything else).
use crate::alerts::{self, AlertSeverity, NewAlert};
use crate::calibration;
use crate::tx::Tx;
use crate::StorageError;
use chrono::{DateTime, Utc};
use domain::enums::Environment;
use domain::ids::{AccountId, RunId};
use ledger::REALIZED_PNL;
use rust_decimal::Decimal;
use uuid::Uuid;

/// One closed Market run that used a calibration, normalised as in design 4.4.
#[derive(Debug, Clone, PartialEq)]
pub struct RealizedTrade {
    pub run_id: RunId,
    pub environment: Environment,
    pub closed_at: DateTime<Utc>,
    pub x: Decimal,
}

/// The `alert_outbox` kind of a suspension (the kind constants of `alerts.rs` are not this
/// package's to extend).
pub const ALERT_CALIBRATION_SUSPENDED: &str = "calibration_suspended";

/// Loss streak: the last three trades each lost more than the predicted tail.
pub const LOSS_STREAK: &str = "loss_streak";
pub const BELOW_LOWER_BOUND: &str = "below_lower_bound";
pub const DRAWDOWN: &str = "drawdown";

/// z of the below-bound test (design 9.1) and its square, kept as a constant to avoid a square root.
const Z_SQ: Decimal = Decimal::from_parts(66564, 0, 0, false, 4); // 2.58^2 = 6.6564
const MIN_TRADES_MEAN_TEST: usize = 8;

/// run, environment, closed_at, gross, entry notional, executions, reserved capital, fee per execution.
type TradeRow = (
    Uuid,
    String,
    DateTime<Utc>,
    Decimal,
    Decimal,
    i64,
    Decimal,
    Decimal,
);

/// The closed Market runs that used `calibration`, normalised as in design 4.4 and 9.1, oldest first.
/// A run whose entry never filled is not a trade. Reads the ledger the way `summary::performance`
/// does (gross realized P&L before fees).
pub async fn realized(
    tx: &mut Tx<'_>,
    calibration: Uuid,
) -> Result<Vec<RealizedTrade>, StorageError> {
    let rows: Vec<TradeRow> = sqlx::query_as(
        "WITH c AS (
               SELECT calibration_id, reserved_capital,
                      COALESCE((cost_model->>'fee_per_execution')::numeric, 0) AS fee
                 FROM desk.calibration WHERE calibration_id = $1
             )
             SELECT u.run_id, u.environment::text,
                    COALESCE((SELECT MAX(j.occurred_at) FROM desk.journal_transaction j
                               WHERE j.tenant_id = r.tenant_id AND j.run_id = r.run_id
                                 AND j.account_id = r.account_id), r.updated_at),
                    COALESCE((SELECT -SUM(p.amount)
                                FROM desk.journal_transaction j
                                JOIN desk.posting p
                                  ON p.tenant_id = j.tenant_id AND p.journal_id = j.journal_id
                               WHERE j.tenant_id = r.tenant_id AND j.run_id = r.run_id
                                 AND j.account_id = r.account_id
                                 AND p.ledger_account = $2), 0),
                    COALESCE((SELECT SUM(e.quantity * e.price_usd)
                                FROM desk.execution e
                                JOIN desk.order_intent i
                                  ON i.tenant_id = e.tenant_id AND i.account_id = e.account_id
                                 AND i.environment = e.environment AND i.intent_id = e.intent_id
                               WHERE i.tenant_id = r.tenant_id AND i.run_id = r.run_id
                                 AND i.kind = 'entry' AND e.status = 'active'), 0),
                    (SELECT COUNT(*)
                       FROM desk.execution e
                       JOIN desk.order_intent i
                         ON i.tenant_id = e.tenant_id AND i.account_id = e.account_id
                        AND i.environment = e.environment AND i.intent_id = e.intent_id
                      WHERE i.tenant_id = r.tenant_id AND i.run_id = r.run_id
                        AND e.status = 'active'),
                    c.reserved_capital, c.fee
               FROM desk.calibration_use u
               JOIN c ON c.calibration_id = u.calibration_id
               JOIN desk.workflow_run r
                 ON r.tenant_id = u.tenant_id AND r.run_id = u.run_id
              WHERE u.calibration_id = $1 AND r.status = 'Closed'
                AND r.lane = 'standard'",
    )
    .bind(calibration)
    .bind(REALIZED_PNL)
    .fetch_all(&mut **tx)
    .await?;
    let mut trades = Vec::new();
    for (run, env, closed_at, gross, notional, executions, reserved, fee) in rows {
        if notional <= Decimal::ZERO {
            continue; // the entry never filled
        }
        let environment = env.parse::<Environment>()?;
        let x = gross * reserved / notional - fee * Decimal::from(executions);
        trades.push(RealizedTrade {
            run_id: RunId::from_uuid(run),
            environment,
            closed_at,
            x,
        });
    }
    trades.sort_by(|a, b| {
        a.closed_at
            .cmp(&b.closed_at)
            .then_with(|| a.run_id.as_uuid().cmp(&b.run_id.as_uuid()))
    });
    Ok(trades)
}

/// Pure: the reason code and figures of the first test that trips, or None.
pub fn verdict(
    trades: &[RealizedTrade],
    lower_bound: Decimal,
    es95: Decimal,
    stdev: Decimal,
) -> Option<(&'static str, serde_json::Value)> {
    let n = trades.len();
    if n == 0 {
        return None;
    }
    let sum: Decimal = trades.iter().map(|t| t.x).sum();
    let mean = sum / Decimal::from(n);
    let count = |env: Environment| trades.iter().filter(|t| t.environment == env).count();
    let figures = |extra: serde_json::Value| {
        let mut v = serde_json::json!({
            "trades": n,
            "paper_trades": count(Environment::Paper),
            "live_trades": count(Environment::Live),
            "mean": mean.round_dp(8).to_string(),
            "sum": sum.round_dp(8).to_string(),
            "lower_bound": lower_bound.to_string(),
            "es95": es95.to_string(),
            "stdev": stdev.to_string(),
        });
        if let (Some(o), Some(e)) = (v.as_object_mut(), extra.as_object()) {
            o.extend(e.clone());
        }
        v
    };
    let threshold = -es95;
    if n >= 3 && trades[n - 3..].iter().all(|t| t.x < threshold) {
        let last: Vec<String> = trades[n - 3..]
            .iter()
            .map(|t| t.x.round_dp(8).to_string())
            .collect();
        return Some((
            LOSS_STREAK,
            figures(serde_json::json!({ "threshold": threshold.to_string(), "last_three": last })),
        ));
    }
    if n >= MIN_TRADES_MEAN_TEST {
        // (mean - lb) / (stdev / sqrt(n)) < -2.58, squared to avoid a square root; a zero stdev
        // trips on any mean below the bound.
        let gap = mean - lower_bound;
        let trips = gap < Decimal::ZERO
            && (stdev.is_zero() || gap * gap * Decimal::from(n) > Z_SQ * stdev * stdev);
        if trips {
            return Some((
                BELOW_LOWER_BOUND,
                figures(serde_json::json!({ "z_limit": "-2.58" })),
            ));
        }
    }
    if sum <= Decimal::from(-3) * es95 {
        return Some((
            DRAWDOWN,
            figures(serde_json::json!({ "limit": (Decimal::from(-3) * es95).to_string() })),
        ));
    }
    None
}

/// Evaluates the verdict and suspends on a trip; returns the reason code of a new suspension.
pub async fn check(
    tx: &mut Tx<'_>,
    calibration: Uuid,
) -> Result<Option<&'static str>, StorageError> {
    let figs: Option<(Option<Decimal>, Option<Decimal>, Option<Decimal>)> = sqlx::query_as(
        "SELECT lower_bound, es95, stdev FROM desk.calibration WHERE calibration_id = $1",
    )
    .bind(calibration)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((Some(lower_bound), Some(es95), Some(stdev))) = figs else {
        return Ok(None); // unknown or without statistics: nothing to test against
    };
    let trades = realized(tx, calibration).await?;
    let Some((code, detail)) = verdict(&trades, lower_bound, es95, stdev) else {
        return Ok(None);
    };
    if !calibration::suspend(tx, calibration, code, detail.clone()).await? {
        return Ok(None);
    }
    // The Activity entry is written by `calibration::suspend`. The operator also gets one warning
    // in the alert outbox (design 9.1), on the account of the run that tripped the verdict. It
    // never changes a gate. The alert is best effort inside a savepoint: a failure to write it
    // rolls back to the savepoint and never takes the suspension with it.
    sqlx::query("SAVEPOINT calibration_alert")
        .execute(&mut **tx)
        .await?;
    match suspension_alert(tx, calibration, code, &detail, trades.last()).await {
        Ok(()) => {
            sqlx::query("RELEASE SAVEPOINT calibration_alert")
                .execute(&mut **tx)
                .await?;
        }
        Err(e) => {
            sqlx::query("ROLLBACK TO SAVEPOINT calibration_alert")
                .execute(&mut **tx)
                .await?;
            tracing::warn!(calibration = %calibration, error = %e,
                "the suspension alert could not be written; the suspension stands");
        }
    }
    Ok(Some(code))
}

async fn suspension_alert(
    tx: &mut Tx<'_>,
    calibration: Uuid,
    code: &'static str,
    detail: &serde_json::Value,
    last: Option<&RealizedTrade>,
) -> Result<(), StorageError> {
    let account: Option<Uuid> = match last {
        Some(last) => {
            sqlx::query_scalar(
                "SELECT account_id FROM desk.workflow_run
                  WHERE tenant_id = desk.current_tenant() AND run_id = $1",
            )
            .bind(last.run_id.as_uuid())
            .fetch_optional(&mut **tx)
            .await?
        }
        None => None,
    };
    let Some(account) = account else {
        return Ok(());
    };
    let label: Option<String> =
        sqlx::query_scalar("SELECT label FROM desk.calibration WHERE calibration_id = $1")
            .bind(calibration)
            .fetch_optional(&mut **tx)
            .await?;
    alerts::append_tx(
        tx,
        &NewAlert {
            account_id: AccountId::from_uuid(account),
            kind: ALERT_CALIBRATION_SUSPENDED,
            severity: AlertSeverity::Warning,
            payload: serde_json::json!({
                "calibration_id": calibration.to_string(),
                "label": label,
                "reason_code": code,
                "detail": detail,
            }),
        },
    )
    .await?;
    Ok(())
}

/// The `alert_outbox` kind of a monitor that could not run for a calibration.
pub const ALERT_CALIBRATION_MONITOR_FAILED: &str = "calibration_monitor_failed";

/// Best effort: one warning that the monitor itself failed for `calibration`, on `account`, in its
/// own transaction. Its own failure is returned for the caller to log, never to propagate. A
/// calibration whose monitor keeps failing (every booking pass) gets one such alert per UTC day,
/// not one per pass: `Ok(false)` when today's alert already exists.
pub async fn alert_monitor_failed(
    pool: &sqlx::PgPool,
    tenant: domain::ids::TenantId,
    account: AccountId,
    calibration: Uuid,
    error: &str,
) -> Result<bool, StorageError> {
    let error: String = error.chars().take(300).collect();
    crate::tx::with_retry(pool, tenant, move |tx| {
        let error = error.clone();
        Box::pin(async move {
            let today: bool = sqlx::query_scalar(
                "SELECT EXISTS (
                   SELECT 1 FROM desk.alert_outbox
                    WHERE tenant_id = desk.current_tenant() AND kind = $1
                      AND payload->>'calibration_id' = $2
                      AND (created_at AT TIME ZONE 'UTC')::date
                          = (clock_timestamp() AT TIME ZONE 'UTC')::date)",
            )
            .bind(ALERT_CALIBRATION_MONITOR_FAILED)
            .bind(calibration.to_string())
            .fetch_one(&mut **tx)
            .await?;
            if today {
                return Ok(false);
            }
            alerts::append_tx(
                tx,
                &NewAlert {
                    account_id: account,
                    kind: ALERT_CALIBRATION_MONITOR_FAILED,
                    severity: AlertSeverity::Warning,
                    payload: serde_json::json!({
                        "calibration_id": calibration.to_string(),
                        "error": error,
                    }),
                },
            )
            .await?;
            Ok(true)
        })
    })
    .await
}

/// The calibration's own closed paper trades (9.2).
pub async fn paper_record(
    tx: &mut Tx<'_>,
    calibration: Uuid,
) -> Result<Vec<RealizedTrade>, StorageError> {
    let mut trades = realized(tx, calibration).await?;
    trades.retain(|t| t.environment == Environment::Paper);
    Ok(trades)
}

/// Whether any calibration of the lineage was suspended since `since`.
pub async fn lineage_suspended_since(
    tx: &mut Tx<'_>,
    symbol: &str,
    strategy_version_id: &str,
    since: DateTime<Utc>,
) -> Result<bool, StorageError> {
    let (hit,): (bool,) = sqlx::query_as(
        "SELECT EXISTS (
           SELECT 1 FROM desk.calibration_event e
             JOIN desk.calibration c
               ON c.tenant_id = e.tenant_id AND c.calibration_id = e.calibration_id
            WHERE c.symbol = $1 AND c.strategy_version_id = $2
              AND e.action = 'suspend' AND e.occurred_at >= $3)",
    )
    .bind(symbol)
    .bind(strategy_version_id)
    .bind(since)
    .fetch_one(&mut **tx)
    .await?;
    Ok(hit)
}

/// A calibration used within this many days stays watched after it expires: its positions and
/// closing trades still count against it.
pub const RECENT_USE_DAYS: i64 = 30;

/// Calibrations used by runs of `account` that are neither suspended nor revoked and are either
/// unexpired at `now` or were used within [`RECENT_USE_DAYS`]: the ones the monitor still has to
/// watch.
pub async fn in_use(
    tx: &mut Tx<'_>,
    account: Uuid,
    now: DateTime<Utc>,
) -> Result<Vec<Uuid>, StorageError> {
    let ids: Vec<(Uuid,)> = sqlx::query_as(
        "SELECT DISTINCT u.calibration_id
           FROM desk.calibration_use u
           JOIN desk.calibration c
             ON c.tenant_id = u.tenant_id AND c.calibration_id = u.calibration_id
           JOIN desk.workflow_run r ON r.tenant_id = u.tenant_id AND r.run_id = u.run_id
          WHERE r.account_id = $1
            AND (c.valid_until > $2 OR u.used_at >= $2 - make_interval(days => $3::int))
            AND COALESCE((SELECT e.action FROM desk.calibration_event e
                           WHERE e.tenant_id = u.tenant_id AND e.calibration_id = u.calibration_id
                           ORDER BY e.seq DESC LIMIT 1), '') NOT IN ('suspend','revoke')",
    )
    .bind(account)
    .bind(now)
    .bind(RECENT_USE_DAYS as i32)
    .fetch_all(&mut **tx)
    .await?;
    Ok(ids.into_iter().map(|(i,)| i).collect())
}
