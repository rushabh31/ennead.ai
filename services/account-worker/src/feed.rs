//! The shared broker's trade-update stream: fills and venue-side order changes as they happen.
//! The periodic sweep covers whatever the stream misses.
use crate::{booking, held_epoch, WorkerCtx};
use brokers::{BrokerEvent, BrokerFeeCorrection, CapabilityQuery, OrderLookup};
use domain::enums::Environment;
use domain::ids::{AccountId, TenantId};
use futures::stream::BoxStream;
use futures::{FutureExt, StreamExt};
use std::time::Duration;
use tokio::time::Instant;

/// Wait between subscription attempts after a refused or ended stream.
const RETRY: Duration = Duration::from_secs(5);

/// The account that external executions are booked on: the one the stream was opened for.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Target {
    pub tenant: TenantId,
    pub account: AccountId,
    pub env: Environment,
}

#[derive(Default)]
pub(crate) struct Feed {
    open: Option<(Target, BoxStream<'static, BrokerEvent>)>,
    retry_at: Option<Instant>,
}

impl Feed {
    /// Subscribes when there is no stream, then applies every event already delivered. Without a
    /// candidate, or for another account, an open stream is dropped.
    pub(crate) async fn poll(
        &mut self,
        ctx: &WorkerCtx,
        candidate: Option<Target>,
    ) -> anyhow::Result<()> {
        let account = candidate.map(|t| t.account);
        if self
            .open
            .as_ref()
            .is_some_and(|(t, _)| Some(t.account) != account)
        {
            tracing::warn!("trade update stream closed: its account is no longer served");
            self.open = None;
        }
        if self.open.is_none() {
            let Some(target) = candidate else {
                return Ok(());
            };
            if self.retry_at.is_some_and(|at| Instant::now() < at) {
                return Ok(());
            }
            self.retry_at = Some(Instant::now() + RETRY);
            let events = ctx.adapter.subscribe_events(None).await?;
            self.open = Some((target, events));
            // Whatever happened before the subscription is only in the venue's history.
            resync(ctx, target).await?;
        }
        while let Some((target, events)) = self.open.as_mut() {
            let target = *target;
            match events.next().now_or_never() {
                None => break,
                Some(None) => {
                    tracing::error!(account = %target.account, "trade update stream ended");
                    self.open = None;
                }
                Some(Some(event)) => {
                    crate::obs::inc(crate::obs::Counter::StreamEvent);
                    // M5: the stream's own age, per event and on a disconnect.
                    if let Err(error) = storage::reconcile::record_stream_event(
                        &ctx.pool,
                        target.tenant,
                        target.account,
                        ctx.cfg.gateway,
                        storage::reconcile::TRADE_UPDATES_STREAM,
                    )
                    .await
                    {
                        tracing::warn!(%error, "stream event not stamped");
                    }
                    // A failed event is recovered by the next sweep; the stream goes on.
                    if let Err(error) = apply(ctx, target, event).await {
                        if crate::is_fenced(&error) {
                            crate::release(ctx, target.account).await;
                        }
                        tracing::error!(%error, "trade update not applied");
                    }
                }
            }
        }
        Ok(())
    }
}

async fn resync(ctx: &WorkerCtx, target: Target) -> anyhow::Result<()> {
    booking::sync_shared(
        ctx,
        target.tenant,
        target.account,
        target.env,
        ctx.adapter.as_ref(),
    )
    .await?;
    check_working(ctx, target.tenant, target.account, target.env).await
}

/// Looks up every order the books consider working: the venue may have canceled, rejected or
/// replaced it without this process asking.
pub(crate) async fn check_working(
    ctx: &WorkerCtx,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
) -> anyhow::Result<()> {
    let working = storage::dispatch::working_orders(&ctx.pool, tenant, account).await?;
    if working.is_empty() {
        return Ok(());
    }
    // Fills first, once for all of them: a final order status must not release capital of
    // unbooked executions.
    booking::sync_shared(ctx, tenant, account, env, ctx.adapter.as_ref()).await?;
    for order in working {
        refresh(
            ctx,
            tenant,
            account,
            env,
            &order.client_order_id,
            Synced::Already,
        )
        .await?;
    }
    Ok(())
}

/// Whether the venue's fills were just synced for a [`refresh`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Synced {
    Already,
    No,
}

/// Applies the venue's current view of one of the desk's orders.
async fn refresh(
    ctx: &WorkerCtx,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    client_order_id: &str,
    synced: Synced,
) -> anyhow::Result<()> {
    let Some(owner) = storage::booking::order_owner(&ctx.pool, tenant, client_order_id).await?
    else {
        return Ok(());
    };
    if owner.account_id != account {
        return Ok(());
    }
    let lookup = OrderLookup::ByClientId(client_order_id.to_owned());
    // An order the venue does not show is left to the unknown-submission rules.
    let Some(found) = ctx.adapter.get_order(&lookup).await? else {
        return Ok(());
    };
    // Fills first: a final order status must not release capital of unbooked executions.
    if synced == Synced::No {
        booking::sync_shared(ctx, tenant, account, env, ctx.adapter.as_ref()).await?;
    }
    let instrument = match owner.run_id {
        Some(run) => {
            let run = storage::clock::run_state(&ctx.pool, tenant, run).await?;
            crate::gateway::run_instrument(ctx, &run)?
        }
        None => String::new(),
    };
    let capabilities = ctx
        .adapter
        .capabilities(&CapabilityQuery {
            environment: env,
            instrument_id: instrument,
            session: "regular".into(),
        })
        .await?;
    storage::dispatch::apply_lookup(
        &ctx.pool,
        tenant,
        account,
        owner.intent_id,
        Some(&found),
        capabilities.idempotent_client_order_id,
        held_epoch(ctx, account).await?,
    )
    .await?;
    Ok(())
}

async fn apply(ctx: &WorkerCtx, target: Target, event: BrokerEvent) -> anyhow::Result<()> {
    let Target {
        tenant,
        account,
        env,
    } = target;
    match event {
        BrokerEvent::Fill(fill) => {
            booking::book_shared(ctx, tenant, account, env, &fill).await?;
        }
        BrokerEvent::Canceled { client_order_id }
        | BrokerEvent::Rejected {
            client_order_id, ..
        }
        | BrokerEvent::CancelRejected {
            client_order_id, ..
        }
        | BrokerEvent::Replaced {
            client_order_id, ..
        } => refresh(ctx, tenant, account, env, &client_order_id, Synced::No).await?,
        BrokerEvent::FeeCorrection {
            execution_id,
            fee,
            correction_id,
        } => {
            let correction = BrokerFeeCorrection {
                execution_id,
                fee,
                correction_id,
                ..BrokerFeeCorrection::default()
            };
            booking::book_correction(ctx, tenant, account, env, None, &correction).await?;
        }
        BrokerEvent::Disconnected => tracing::warn!("trade update stream disconnected"),
        // Reports were lost while disconnected.
        BrokerEvent::Reconnected => resync(ctx, target).await?,
        // Command responses already record acknowledgements.
        BrokerEvent::Ack { .. } => {}
    }
    Ok(())
}
