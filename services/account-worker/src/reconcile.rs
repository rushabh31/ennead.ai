//! Owner: task B1. Reconciliation sweeps and egress control (also used by the API admin routes).
use crate::{booking, gateway, WorkerCtx};
use brokers::{BrokerError, CapabilityQuery, OrderLookup};
use domain::enums::GatewayKind;
use domain::ids::{AccountId, TenantId};
use sqlx::PgPool;
use storage::reconcile::{ReconcileReportDto, SharedVenueReading};
use storage::StorageError;

pub async fn sweep(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
) -> Result<ReconcileReportDto, StorageError> {
    storage::reconcile::sweep(pool, tenant, account).await
}

pub async fn set_egress(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    enable: bool,
    disposition: &str,
) -> Result<ReconcileReportDto, StorageError> {
    storage::reconcile::set_egress(pool, tenant, account, enable, disposition).await
}

/// The worker's full sweep: read every session's venue, book missed fills, look up unresolved
/// orders, compare cash and positions, then check the local books.
pub(crate) async fn venue(
    ctx: &WorkerCtx,
    tenant: TenantId,
    account: AccountId,
) -> anyhow::Result<ReconcileReportDto> {
    let epoch = crate::held_epoch(ctx, account).await?;
    // V-1/V-3: the live venue's status and no-shorting setting, read again at every sweep.
    if ctx.cfg.gateway == GatewayKind::AlpacaLive
        && !crate::sweep_live_venue(ctx, tenant, account).await?
    {
        anyhow::bail!("the live keys reach another Alpaca account: live lease released");
    }
    let mut cash_broker = None;
    let binding = if crate::shared(ctx.cfg.gateway) {
        crate::shared_binding_of(ctx, tenant, account).await?
    } else {
        storage::booking::VenueBinding::NotBound
    };
    if binding != storage::booking::VenueBinding::NotBound {
        // External activity and venue-side order changes, with or without a live run.
        if let Some(env) = storage::lease::leased_accounts(&ctx.pool, tenant)
            .await?
            .into_iter()
            .find_map(|(a, env)| (a == account).then_some(env))
        {
            booking::sync_shared(ctx, tenant, account, env, ctx.adapter.as_ref()).await?;
            crate::feed::check_working(ctx, tenant, account, env).await?;
            // Only a clear binding is compared: an ambiguous one already holds a break open.
            if binding == storage::booking::VenueBinding::Bound {
                cash_broker = compare_shared(ctx, tenant, account).await;
            }
        }
    }
    // Only sessions traded here: after a routing switch this venue knows nothing of the others.
    for run_id in
        storage::connections::venue_runs(&ctx.pool, tenant, account, ctx.cfg.gateway).await?
    {
        let run = storage::clock::run_state(&ctx.pool, tenant, run_id).await?;
        let adapter = gateway::adapter_for(ctx, tenant, &run).await?;
        // A shared broker account was synced once above, for every run at once.
        if ctx.cfg.gateway == GatewayKind::Simulator {
            booking::sync_fills(ctx, tenant, &run, adapter.as_ref()).await?;
        }
        let unresolved = storage::dispatch::unresolved(&ctx.pool, tenant, account).await?;
        for order in unresolved.iter().filter(|o| o.run_id == Some(run_id)) {
            let lookup = OrderLookup::ByClientId(order.client_order_id.clone());
            // A failed read leaves the order unresolved for the next sweep.
            let found = match adapter.get_order(&lookup).await {
                Ok(found) => found,
                Err(error) => {
                    tracing::warn!(%error, intent = %order.intent_id, "order lookup failed");
                    continue;
                }
            };
            let capabilities = adapter
                .capabilities(&CapabilityQuery {
                    environment: run.environment,
                    instrument_id: gateway::run_instrument(ctx, &run)?,
                    session: "regular".into(),
                })
                .await?;
            storage::dispatch::apply_lookup(
                &ctx.pool,
                tenant,
                account,
                order.intent_id,
                found.as_ref(),
                capabilities.idempotent_client_order_id,
                epoch,
            )
            .await?;
        }
        // Each simulated session is its own venue account starting at the opening cash; a shared
        // broker account has no per-run view to compare.
        if ctx.cfg.gateway == GatewayKind::Simulator {
            let snapshot = adapter.reconcile().await?;
            let opening = gateway::run_fixture(ctx, &run)?
                .seed_workspace
                .paper_opening_cash;
            let positions: Vec<(String, i64)> = snapshot
                .positions
                .iter()
                .map(|p| (p.instrument_id.clone(), p.qty))
                .collect();
            storage::reconcile::compare_venue(
                &ctx.pool,
                tenant,
                account,
                run_id,
                opening,
                snapshot.account.cash,
                &positions,
            )
            .await?;
        }
    }
    storage::reconcile::record_broker_read(&ctx.pool, tenant, account, ctx.cfg.gateway).await?;
    let mut report = sweep(&ctx.pool, tenant, account).await?;
    report.cash_broker = cash_broker.or(report.cash_broker);
    Ok(report)
}

/// R2-7: reads the shared broker account's cash, positions and open orders and compares them with
/// the books. Returns the broker's cash. A venue that cannot be read is only logged (an
/// unreadable listing also opens a schema-drift break): recovery and the protection of open
/// positions must not wait for a comparison.
async fn compare_shared(ctx: &WorkerCtx, tenant: TenantId, account: AccountId) -> Option<String> {
    let adapter = ctx.adapter.as_ref();
    let read = async {
        let account = adapter.read_account().await?;
        let positions = adapter.list_positions().await?;
        let open_orders = adapter.list_open_orders().await?;
        Ok::<_, BrokerError>(SharedVenueReading {
            cash: account.cash,
            positions: positions
                .into_iter()
                .map(|p| (p.instrument_id, p.qty))
                .collect(),
            open_orders: open_orders.into_iter().map(|o| o.client_order_id).collect(),
        })
    };
    let reading = match read.await {
        Ok(reading) => reading,
        Err(error) => {
            tracing::warn!(%error, %account, "shared venue not compared");
            if let BrokerError::SchemaDrift(detail) = &error {
                let noted = storage::booking::note_schema_drift(
                    &ctx.pool,
                    tenant,
                    account,
                    "positions",
                    detail,
                )
                .await;
                if let Err(error) = noted {
                    tracing::error!(%error, %account, "schema drift not recorded");
                }
            }
            return None;
        }
    };
    let cash = Some(reading.cash.round_dp(2).to_string());
    match storage::reconcile::compare_shared_venue(&ctx.pool, tenant, account, &reading).await {
        Ok(balanced) => {
            tracing::debug!(%account, balanced, "shared venue compared");
        }
        Err(error) => tracing::error!(%error, %account, "shared venue comparison failed"),
    }
    cash
}
