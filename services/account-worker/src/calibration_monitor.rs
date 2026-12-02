//! Worker side of the calibration monitor (design 9.1; package G owns this file). It only ever
//! suspends: a suspension never touches an open position, whose stops, targets, time stop and
//! flatten continue as they are.
use domain::ids::{AccountId, TenantId};
use sqlx::PgPool;
use storage::calibration_monitor;

/// Called after booking has stored fills of `account` (a Market run's position may have closed) and on
/// the reconcile interval: runs `storage::calibration_monitor::check` for the calibrations in use.
pub async fn after_booking(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
) -> anyhow::Result<()> {
    let ids = {
        let mut tx = storage::tx::scoped_read(pool, tenant).await?;
        let ids =
            calibration_monitor::in_use(&mut tx, account.as_uuid(), chrono::Utc::now()).await?;
        tx.rollback().await?;
        ids
    };
    let mut failed = 0usize;
    for id in ids {
        // One transaction per calibration: a failure or conflict on one never stops another.
        let checked = storage::tx::with_retry(pool, tenant, |tx| {
            Box::pin(async move { calibration_monitor::check(tx, id).await })
        })
        .await;
        match checked {
            Ok(Some(code)) => {
                tracing::warn!(calibration = %id, reason = code, "calibration suspended by the monitor");
            }
            Ok(None) => {}
            Err(e) => {
                failed += 1;
                tracing::error!(calibration = %id, error = %e, "the calibration monitor failed for one calibration; the others continue");
                if let Err(alert_err) = calibration_monitor::alert_monitor_failed(
                    pool,
                    tenant,
                    account,
                    id,
                    &e.to_string(),
                )
                .await
                {
                    tracing::error!(calibration = %id, error = %alert_err, "the monitor-failure alert could not be written");
                }
            }
        }
    }
    if failed > 0 {
        anyhow::bail!("the calibration monitor failed for {failed} calibration(s)");
    }
    Ok(())
}
