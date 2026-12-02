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
    let mut deferred: Option<anyhow::Error> = None;
    let mut fills_failed = false;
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
            // R-D 7: a failed read of the venue is remembered, not fatal: the unresolved
            // orders of the sessions below are still looked up, and the sweep reports the
            // failure at its end (without stamping a broker read).
            let fills = booking::sync_shared(ctx, tenant, account, env, ctx.adapter.as_ref()).await;
            if let Err(error) = fills {
                // The order lookups below would settle orders before their fills are booked:
                // they wait for a sweep whose fill sync worked.
                fills_failed = true;
                deferred = defer(deferred, error)?;
            }
            if let Err(error) = crate::feed::check_working(ctx, tenant, account, env).await {
                deferred = defer(deferred, error)?;
            }
            // Only a clear binding is compared: an ambiguous one already holds a break open.
            if binding == storage::booking::VenueBinding::Bound {
                // W10-2: a venue whose account, positions or open orders cannot be read was
                // not compared: the sweep failed (no broker read is stamped, and the caller
                // holds `venue:sweep_failed`). The order lookups below still run.
                match compare_shared(ctx, tenant, account).await {
                    Ok(cash) => cash_broker = Some(cash),
                    Err(error) => deferred = defer(deferred, error)?,
                }
            }
        }
    }
    // Only sessions traded here: after a routing switch this venue knows nothing of the others.
    for run_id in
        storage::connections::venue_runs(&ctx.pool, tenant, account, ctx.cfg.gateway).await?
    {
        if fills_failed {
            break;
        }
        match venue_run(ctx, tenant, account, run_id, epoch).await {
            Ok(()) => {}
            Err(error) => deferred = defer(deferred, error)?,
        }
    }
    if let Some(error) = deferred {
        // The local books are still checked (a break opened there is the point of the sweep),
        // but no broker read is recorded for a sweep that could not read the venue.
        if let Err(books) = sweep(&ctx.pool, tenant, account).await {
            tracing::warn!(%books, %account, "local books not checked after a failed venue sweep");
        }
        return Err(error);
    }
    storage::reconcile::record_broker_read(&ctx.pool, tenant, account, ctx.cfg.gateway).await?;
    let mut report = sweep(&ctx.pool, tenant, account).await?;
    report.cash_broker = cash_broker.or(report.cash_broker);
    Ok(report)
}

/// Keeps the first failure of a sweep to report at its end; a fence ends the sweep at once.
fn defer(
    deferred: Option<anyhow::Error>,
    error: anyhow::Error,
) -> anyhow::Result<Option<anyhow::Error>> {
    if crate::is_fenced(&error) {
        return Err(error);
    }
    tracing::warn!(error = %format!("{error:#}"), "venue sweep step failed");
    Ok(deferred.or(Some(error)))
}

/// The part of a sweep that belongs to one session traded on this venue.
async fn venue_run(
    ctx: &WorkerCtx,
    tenant: TenantId,
    account: AccountId,
    run_id: domain::ids::RunId,
    epoch: i64,
) -> anyhow::Result<()> {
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
    Ok(())
}

/// R4-B: reads, by client order id, each acknowledged live stop the open-order listing did not
/// show. The listing itself was complete (an order it could not read fails the whole reading).
/// A stop is `Gone` when the venue has no such order or it ended without filling (canceled,
/// expired, rejected); a read that fails leaves the stop out, so it is never written off.
async fn stop_checks(
    ctx: &WorkerCtx,
    tenant: TenantId,
    account: AccountId,
    open_orders: &[String],
) -> storage::reconcile::VenueChecks {
    use storage::reconcile::{StopRead, VenueChecks};
    let missing =
        match storage::reconcile::missing_stops(&ctx.pool, tenant, account, open_orders).await {
            Ok(missing) => missing,
            Err(error) => {
                tracing::warn!(%error, %account, "stops missing from the listing not read");
                return VenueChecks::default();
            }
        };
    let mut stops = std::collections::BTreeMap::new();
    for client in missing {
        let lookup = OrderLookup::ByClientId(client.clone());
        match ctx.adapter.get_order(&lookup).await {
            Ok(None) => {
                stops.insert(client, StopRead::Gone);
            }
            Ok(Some(order)) => {
                let ended = matches!(order.status.as_str(), "canceled" | "expired" | "rejected");
                stops.insert(
                    client,
                    if ended {
                        StopRead::Gone
                    } else {
                        StopRead::Working
                    },
                );
            }
            Err(error) => {
                tracing::warn!(%error, %account, "stop not point-read; it is not written off");
            }
        }
    }
    VenueChecks {
        listing_complete: true,
        stops,
    }
}

/// R2-7: reads the shared broker account's cash, positions and open orders and compares them with
/// the books. Returns the broker's cash. A venue that cannot be read, or a comparison that could
/// not be made, is an error (an unreadable listing also opens a schema-drift break): the sweep
/// that asked for it failed, since nothing was compared. The caller defers the error, so recovery
/// and the protection of open positions never wait for a comparison.
pub(crate) async fn compare_shared(
    ctx: &WorkerCtx,
    tenant: TenantId,
    account: AccountId,
) -> anyhow::Result<String> {
    let adapter = ctx.adapter.as_ref();
    let read = async {
        let read = adapter.read_account().await?;
        // R-A 10: a paper account that would accept a short sale is a warning, never a block.
        if let Err(error) =
            storage::reconcile::note_paper_shorting(&ctx.pool, tenant, account, read.no_shorting)
                .await
        {
            tracing::warn!(%error, %account, "short-sale setting not recorded");
        }
        let account = read;
        let positions = adapter.list_positions().await?;
        let open_orders = adapter.list_open_orders().await?;
        // R-A 6: each order's desk symbol, when the venue reports one (a missing one fails
        // closed in the comparison).
        let order_symbols: Vec<(String, String)> = open_orders
            .iter()
            .filter_map(|o| Some((o.client_order_id.clone(), o.symbol.clone()?)))
            .collect();
        Ok::<_, BrokerError>((
            SharedVenueReading {
                cash: account.cash,
                // R-A 2: under the venue's own symbol; the comparison maps each desk
                // instrument forward to it.
                positions: positions
                    .into_iter()
                    .map(|p| (p.venue_key().to_owned(), p.qty))
                    .collect(),
                open_orders: open_orders.into_iter().map(|o| o.client_order_id).collect(),
            },
            order_symbols,
        ))
    };
    let (reading, order_symbols) = match read.await {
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
            return Err(anyhow::Error::new(error).context("shared venue not read"));
        }
    };
    let cash = reading.cash.round_dp(2).to_string();
    // The map this worker's adapter sends under (configured, extended by the connection's).
    let sent_under = ctx
        .cfg
        .alpaca
        .as_ref()
        .map(|alpaca| alpaca.symbol_map.clone())
        .unwrap_or_default();
    // R4-B: a live stop the listing lacks is point-read before reconcile may write it off.
    let checks = stop_checks(ctx, tenant, account, &reading.open_orders).await;
    let compared = storage::reconcile::compare_shared_venue_checked(
        &ctx.pool,
        tenant,
        account,
        &reading,
        &order_symbols,
        &sent_under,
        &checks,
    )
    .await;
    match compared {
        Ok(balanced) => {
            tracing::debug!(%account, balanced, "shared venue compared");
        }
        Err(error) => {
            tracing::error!(%error, %account, "shared venue comparison failed");
            return Err(anyhow::Error::new(error).context("shared venue not compared"));
        }
    }
    Ok(cash)
}
