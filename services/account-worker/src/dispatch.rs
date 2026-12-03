//! T2 gateway loop of one account.
use crate::{booking, gateway, guards, obs, WorkerCtx};
use brokers::{
    BrokerAdapter, CancelRequest, CommandOutcome, OrderLookup, ReplaceRequest, SimOrderRole,
};
use domain::enums::GatewayKind;
use domain::ids::{AccountId, IntentId, TenantId};
use domain::live::{LiveAction, RunSource};
use domain::time::Clock as _;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use storage::clock::RunState;
use storage::dispatch::{ClaimedIntent, Recheck};
use storage::StorageError;

pub(crate) const SEND_DEADLINE: Duration = Duration::from_secs(10);
const DEADLINE: Duration = SEND_DEADLINE;
/// Bounds one drain; whatever is left is picked up by the next one.
const MAX_COMMANDS: usize = 32;
/// How long a command refused here is left alone, so that it is not claimed in a tight loop.
const LOCAL_RETRY: Duration = Duration::from_secs(5);

/// Commands refused here and when. Their rows are claimable; this process just waits.
static REFUSED: Mutex<Vec<(Instant, IntentId, String)>> = Mutex::new(Vec::new());

fn recently_refused() -> Vec<(IntentId, String)> {
    let mut refused = REFUSED.lock().unwrap_or_else(PoisonError::into_inner);
    refused.retain(|(at, ..)| at.elapsed() < LOCAL_RETRY);
    refused
        .iter()
        .map(|(_, intent, command)| (*intent, command.clone()))
        .collect()
}

/// What the last look before sending decided.
enum Preflight {
    Send(Box<RunState>, Arc<dyn BrokerAdapter>),
    /// Nothing may be sent from here; the `local:*` class of SC-1.
    Refuse(&'static str),
    /// The recheck already disposed of the claim.
    Settled,
}

/// Everything that happens before the command can reach a venue: an error here is never
/// `Unknown`.
async fn preflight(
    ctx: &WorkerCtx,
    tenant: TenantId,
    claimed: &ClaimedIntent,
) -> anyhow::Result<Preflight> {
    // Never switch venues silently.
    let mut refusal = if claimed.gateway != ctx.cfg.gateway {
        Some("local:gateway_unavailable")
    } else if claimed.run_id.is_none() {
        Some("local:no_session")
    } else {
        None
    };
    // The run's persisted source (fixture unless stored as market).
    // Read only for new risk: exits, protective orders and cancels never depend on it.
    let new_risk = is_new_risk(&claimed.event_type, &claimed.kind, claimed.request.side);
    let run_source = match claimed.run_id {
        Some(run) if refusal.is_none() && new_risk => {
            storage::market_data::run_source(&ctx.pool, tenant, run).await?
        }
        _ => RunSource::Fixture,
    };
    // A Market entry needs fresh market data at send time too. Exits, protective orders,
    // cancels and flattens are never held back by stale data.
    if refusal.is_none() && run_source == RunSource::Market && new_risk {
        refusal = market_data_refusal(ctx, tenant, claimed).await?;
    }
    // ...and a quote still inside what was decided: the bid above the stop and the ask within
    // the mandate's slippage of the snapshot's (R3-4). Entries only.
    if refusal.is_none() && run_source == RunSource::Market && new_risk {
        refusal =
            storage::dispatch::market_entry_refusal(&ctx.pool, tenant, claimed, ctx.clock.now())
                .await?;
        if let Some(code) = refusal {
            tracing::warn!(intent = %claimed.intent_id, code, "market entry held: quote moved");
        }
    }
    let ready = match claimed.run_id {
        Some(run_id) if refusal.is_none() => {
            let run = storage::clock::run_state(&ctx.pool, tenant, run_id).await?;
            let adapter = gateway::adapter_for(ctx, tenant, &run).await?;
            Some((Box::new(run), adapter))
        }
        _ => None,
    };
    // Also for a refused command: an expired or revoked entry is disposed of here.
    if storage::dispatch::recheck(&ctx.pool, tenant, claimed).await? != Recheck::Proceed {
        return Ok(Preflight::Settled);
    }
    // Finding edge 7 (X-1): an exploration-lane command never leaves a gateway that is not paper.
    if let Some(code) = gateway::exploration_refusal(ctx, tenant, claimed).await? {
        tracing::error!(intent = %claimed.intent_id, "exploration command refused: not paper");
        return Ok(Preflight::Refuse(code));
    }
    // Overnight-paper design 10, the worker's lock point: a command of an overnight intent never
    // leaves a gateway that is not paper (the exploration rule, with `hold_overnight`).
    if let Some(code) = overnight_refusal(ctx, tenant, claimed).await? {
        tracing::error!(intent = %claimed.intent_id, "overnight command refused: not paper");
        return Ok(Preflight::Refuse(code));
    }
    // Alpaca live: the live gate, read fresh for every command (never cached), and last: after
    // the market-data reads, the run state and the recheck, immediately before the send, so the
    // window between the gate and the venue call is as short as it can be (R-B 6). Whether a
    // human approved the entry is read from the persisted approval (R1-4c).
    if ready.is_some() && claimed.gateway == GatewayKind::AlpacaLive {
        let automatic = new_risk
            && storage::dispatch::entry_is_automatic(&ctx.pool, tenant, claimed.intent_id).await?;
        let action = live_action_for(
            &claimed.event_type,
            &claimed.kind,
            claimed.request.side,
            run_source,
            automatic,
        );
        let is_entry = matches!(action, LiveAction::Entry { .. });
        // User decision D3: a worker without DESK_LIVE_TRADING runs exits-only. It never sends
        // a non-exit command, whatever the database would say.
        let mut live = if !ctx.cfg.live_trading && is_entry {
            tracing::error!(intent = %claimed.intent_id,
                "live entry refused: DESK_LIVE_TRADING is off (exits only)");
            Some("local:live_disabled")
        } else {
            None
        };
        // P3 guards of a live entry (never of an exit): the symbol reaches the venue under its
        // own name, the venue was readable lately, and the venue clock says open. After the flag
        // check, so that an exits-only worker makes no venue read, and before the gate, which
        // stays last. Any read that fails refuses (fail closed).
        if live.is_none() && is_entry {
            if let Some(hold) =
                guards::entry_hold(ctx, tenant, claimed.account_id, &claimed.request.symbol).await
            {
                tracing::error!(intent = %claimed.intent_id, account = %claimed.account_id,
                    reason = %hold.reason(), "live entry held at send");
                obs::inc(hold.counter());
                live = Some(guards::HELD);
            }
        }
        // Every live command, entry or exit, needs lease runway (deadline plus margin). It is
        // bought by renewing the lease, never by refusing a stop; only a lease that cannot be
        // renewed makes the command wait. A fenced writer propagates.
        if live.is_none() {
            let runway = guards::ensure_runway(
                ctx,
                tenant,
                claimed.account_id,
                domain::enums::Environment::Live,
                claimed.writer_epoch,
                is_entry,
            )
            .await?;
            if !runway {
                live = Some("local:lease_runway");
            }
        }
        let mut live = if live.is_some() {
            live
        } else {
            live_refusal(
                ctx,
                tenant,
                claimed.account_id,
                claimed.intent_id,
                action,
                Some(outgoing(claimed)),
            )
            .await?
        };
        // Review B: an entry goes out only while the binding still names the venue account the
        // live keys were verified to reach (a database read; exits never ask).
        if live.is_none()
            && matches!(action, LiveAction::Entry { .. })
            && !storage::booking::live_verified_matches(&ctx.pool, tenant, claimed.account_id)
                .await?
        {
            tracing::error!(account = %claimed.account_id,
                "live entry refused: the binding no longer names the verified venue account");
            live = Some("local:live_disabled");
        }
        if let Some(code) = live {
            return Ok(Preflight::Refuse(code));
        }
    }
    Ok(match ready {
        Some((run, adapter)) => Preflight::Send(run, adapter),
        None => Preflight::Refuse(refusal.unwrap_or("local:preflight")),
    })
}

/// The refusal code of an overnight command sent anywhere but paper.
const OVERNIGHT_NOT_PAPER: &str = "local:overnight_not_paper";

/// `order_intent.hold_overnight` (0039 stamps it from the run), read fresh and only when the
/// command would leave a gateway that is not paper. An unknown intent reads as overnight and a
/// read error sends nothing (fail closed). The database already refuses the flag off paper; this
/// is the last look before the venue. Alpaca paper overnight holds were never exercised against
/// the real service.
async fn overnight_refusal(
    ctx: &WorkerCtx,
    tenant: TenantId,
    claimed: &ClaimedIntent,
) -> anyhow::Result<Option<&'static str>> {
    let blocks =
        |overnight| gateway::exploration_blocks(claimed.environment, claimed.gateway, overnight);
    if !blocks(true) {
        return Ok(None);
    }
    let overnight = storage::admission::exploration::intent_holds_overnight(
        &ctx.pool,
        tenant,
        claimed.intent_id,
    )
    .await?;
    Ok(blocks(overnight).then_some(OVERNIGHT_NOT_PAPER))
}

/// What a live command does to risk. A new or resized entry is new risk; cancels, protective
/// orders, exits and flattens reduce or protect existing risk.
#[cfg(test)]
pub(crate) fn live_action(event_type: &str, role: SimOrderRole) -> LiveAction {
    let (kind, side) = match role {
        SimOrderRole::Entry => ("entry", execution::Side::Buy),
        SimOrderRole::Protective => ("protective", execution::Side::Sell),
        SimOrderRole::Exit => ("exit", execution::Side::Sell),
    };
    live_action_for(event_type, kind, side, RunSource::Fixture, false)
}

/// [`live_action`] for a run of `run_source` (persisted at run start). `automatic` is true when
/// no human approved the entry: it then needs automatic live authority at send time too.
pub(crate) fn live_action_for(
    event_type: &str,
    kind: &str,
    side: execution::Side,
    run_source: RunSource,
    automatic: bool,
) -> LiveAction {
    if is_new_risk(event_type, kind, side) {
        LiveAction::Entry {
            run_source,
            automatic,
        }
    } else {
        LiveAction::Exit
    }
}

/// A new or resized entry; never a cancel, nor a sell of a stop, exit or flatten. Keyed on kind
/// and side together, as the database's live entry guard keys on kind (V-4): an entry sell, or a
/// buy of any other kind, is new risk (fail closed).
pub(crate) fn is_new_risk(event_type: &str, kind: &str, side: execution::Side) -> bool {
    event_type != "cancel.requested" && !(side == execution::Side::Sell && kind != "entry")
}

/// `Some("local:stale_market_data")` when the entry's symbol has no fresh market data now
/// (`storage::market_data::staleness`, wall clock, read fresh). A read error sends nothing.
async fn market_data_refusal(
    ctx: &WorkerCtx,
    tenant: TenantId,
    claimed: &ClaimedIntent,
) -> anyhow::Result<Option<&'static str>> {
    let s = storage::market_data::staleness_now(
        &ctx.pool,
        tenant,
        claimed.account_id,
        &claimed.request.symbol,
        ctx.clock.now(),
    )
    .await?;
    if s.blocks_entry() {
        tracing::warn!(
            account = %claimed.account_id,
            symbol = %claimed.request.symbol,
            state = s.code(),
            "market entry held: no fresh market data"
        );
        return Ok(Some("local:stale_market_data"));
    }
    Ok(None)
}

/// The claimed command as the venue will see it: a cancel, or an order of its side and the
/// quantity it asks the venue to work (a replace's new quantity). Exits-only bounds it by the
/// position, never by the intent's label (user decision D3).
pub(crate) fn outgoing(claimed: &ClaimedIntent) -> domain::live::OutgoingCommand {
    domain::live::OutgoingCommand {
        cancel: claimed.event_type == "cancel.requested",
        sell: claimed.request.side == execution::Side::Sell,
        qty: claimed.request.qty,
    }
}

/// `Some("local:live_disabled")` unless the live gate lets `action` go to Alpaca live now. The
/// operator flag is this worker's `DESK_LIVE_TRADING` (`cfg.live_trading`) and only for its
/// Alpaca live gateway: an `alpaca-live` worker without it is exits-only (user decision D3).
/// A read error is an error: nothing is sent.
/// The live gate of the claimed command of `intent`: for an entry, its own decision's strategy
/// approval is checked too (review E). Exits never read it.
pub(crate) async fn live_refusal(
    ctx: &WorkerCtx,
    tenant: TenantId,
    account: AccountId,
    intent: IntentId,
    action: LiveAction,
    command: Option<domain::live::OutgoingCommand>,
) -> anyhow::Result<Option<&'static str>> {
    let operator_enabled = ctx.cfg.live_trading && ctx.cfg.gateway == GatewayKind::AlpacaLive;
    let now = ctx.clock.now();
    // LS2-2: an entry also needs a venue read within 2 x DESK_RECONCILE_SECS (wall clock, as
    // `venue_health` is written); exits never read it.
    let fresh = Some(storage::live_access::VenueFreshness {
        now: domain::time::SystemClock.now(),
        max_age: guards::freshness_bound(ctx),
    });
    let checked = storage::live_access::check_send_command_fresh(
        &ctx.pool,
        tenant,
        account,
        intent,
        operator_enabled,
        now,
        action,
        command,
        fresh,
    )
    .await;
    match checked {
        Ok(()) => Ok(None),
        Err(StorageError::Api(e)) if e.code == domain::error::ErrorCode::LiveDisabled => {
            tracing::error!(%account, reason = %e.message, "live command refused");
            Ok(Some("local:live_disabled"))
        }
        Err(error) => Err(error.into()),
    }
}

/// The venue call. From here on, whether the venue saw the command may be unknown.
async fn send(
    ctx: &WorkerCtx,
    tenant: TenantId,
    claimed: &ClaimedIntent,
    run: &RunState,
    adapter: &dyn BrokerAdapter,
) -> CommandOutcome {
    let request = &claimed.request;
    let outcome = tokio::time::timeout(DEADLINE, async {
        match claimed.event_type.as_str() {
            "cancel.requested" => {
                adapter
                    .cancel(
                        &CancelRequest {
                            client_order_id: request.client_order_id.clone(),
                            broker_order_id: claimed.broker_order_id.clone(),
                        },
                        DEADLINE,
                    )
                    .await
            }
            "replace.requested" => adapter.replace(&replace_request(claimed), DEADLINE).await,
            _ => adapter.submit(request, DEADLINE).await,
        }
    })
    .await
    .unwrap_or_else(|_| CommandOutcome::Unknown {
        reason: "deadline exceeded".into(),
        response_digest: None,
    });
    // A cancel can race fills: book them before the reservation is released. Only a cancel
    // the venue reports done releases it now; a cancel request it merely took (Alpaca's 204)
    // releases nothing until the venue confirms, so a failed read there changes nothing (R2-2).
    if claimed.event_type == "cancel.requested" {
        if let Err(error) = booking::sync_fills(ctx, tenant, run, adapter).await {
            tracing::error!(%error, "fills not read after a cancel");
            if done_at_venue(&outcome) {
                return CommandOutcome::Unknown {
                    reason: "fills could not be read after the cancel".into(),
                    response_digest: None,
                };
            }
        }
    }
    outcome
}

/// The replace of a claimed order. A protective stop carries its trigger (and the limit of a
/// stop-limit) from the order row, so that a raised stop reaches the venue (R2-12); unchanged,
/// it is the trigger the venue already works.
fn replace_request(claimed: &ClaimedIntent) -> ReplaceRequest {
    let request = &claimed.request;
    let protective = request.role == SimOrderRole::Protective;
    ReplaceRequest {
        client_order_id: request.client_order_id.clone(),
        broker_order_id: claimed.broker_order_id.clone(),
        new_qty: request.qty,
        stop_price: request.stop_price.filter(|_| protective),
        limit_price: request
            .limit_price
            .filter(|_| protective && request.order_type == "stop_limit"),
    }
}

/// A venue error after which the same command is simply retried (nothing to look up).
fn transient(error: &brokers::BrokerError) -> bool {
    use brokers::BrokerError as E;
    matches!(
        error,
        E::Throttled { .. } | E::AuthExpired | E::RetryableRead(_)
    )
}

/// Whether the venue finished an accepted cancel or replace; otherwise it only took the request
/// ([`storage::dispatch::pending_request`]).
fn done_at_venue(outcome: &CommandOutcome) -> bool {
    matches!(outcome, CommandOutcome::Accepted { native_status, .. }
        if !storage::dispatch::pending_request(native_status))
}

/// After the venue took a cancel or replace request, one look at the order: a venue that
/// finished it at once settles it now instead of at the next report or sweep. Best effort:
/// the trade update stream and the working-order sweep settle it otherwise.
async fn settle_now(
    ctx: &WorkerCtx,
    tenant: TenantId,
    claimed: &ClaimedIntent,
    run: &RunState,
    adapter: &dyn BrokerAdapter,
) {
    let lookup = OrderLookup::ByClientId(claimed.request.client_order_id.clone());
    let found = match adapter.get_order(&lookup).await {
        Ok(Some(found)) => found,
        Ok(None) => return,
        Err(error) => {
            tracing::warn!(%error, intent = %claimed.intent_id, "order not read after a request");
            return;
        }
    };
    // Fills first: a final status must not release capital of unbooked executions.
    if let Err(error) = booking::sync_fills(ctx, tenant, run, adapter).await {
        tracing::warn!(%error, intent = %claimed.intent_id, "fills not read after a request");
        return;
    }
    let idempotent =
        brokers::capabilities_for(adapter.kind(), claimed.environment).idempotent_client_order_id;
    let applied = async {
        let epoch = crate::held_epoch(ctx, claimed.account_id).await?;
        storage::dispatch::apply_lookup(
            &ctx.pool,
            tenant,
            claimed.account_id,
            claimed.intent_id,
            Some(&found),
            idempotent,
            epoch,
        )
        .await?;
        anyhow::Ok(())
    };
    if let Err(error) = applied.await {
        tracing::warn!(%error, intent = %claimed.intent_id, "lookup not applied after a request");
    }
}

/// A live command whose outcome the venue never confirmed: an alert row, once per command
/// (best effort, never delays the pass). The order's fate is settled by its lookup; the row tells
/// the operator that real shares may exist that the books do not show yet.
async fn alert_unknown_submission(
    ctx: &WorkerCtx,
    tenant: TenantId,
    claimed: &ClaimedIntent,
    reason: &str,
) {
    obs::inc(obs::Counter::UnknownSubmission);
    tracing::error!(page = "operator", account = %claimed.account_id, intent = %claimed.intent_id,
        event = %claimed.event_type, reason, "live submission outcome unknown");
    let key = format!(
        "unknown_submission:{}:{}:{}",
        claimed.intent_id, claimed.event_type, claimed.attempt_no
    );
    obs::raise(
        &ctx.pool,
        tenant,
        claimed.account_id,
        &key,
        storage::alerts::kind::UNKNOWN_SUBMISSION,
        storage::alerts::AlertSeverity::Critical,
        serde_json::json!({
            "intent_id": claimed.intent_id.to_string(),
            "event": claimed.event_type,
            "kind": claimed.kind,
            "symbol": claimed.request.symbol,
            "reason": reason,
        }),
    )
    .await;
}

/// Pre-flight, send and record of one claimed command.
async fn execute(ctx: &WorkerCtx, tenant: TenantId, claimed: &ClaimedIntent) -> anyhow::Result<()> {
    let refusal = match preflight(ctx, tenant, claimed).await {
        Ok(Preflight::Send(run, adapter)) => {
            let outcome = send(ctx, tenant, claimed, &run, adapter.as_ref()).await;
            storage::dispatch::record_outcome(&ctx.pool, tenant, claimed, &outcome).await?;
            if claimed.gateway == GatewayKind::AlpacaLive {
                if let CommandOutcome::Unknown { reason, .. } = &outcome {
                    alert_unknown_submission(ctx, tenant, claimed, reason).await;
                }
            }
            let request = matches!(
                claimed.event_type.as_str(),
                "cancel.requested" | "replace.requested"
            );
            let pending =
                matches!(outcome, CommandOutcome::Accepted { .. }) && !done_at_venue(&outcome);
            // A refused replace: the row may carry a raised trigger the broker does not hold;
            // the lookup puts back the prices and quantity the venue works.
            let refused_replace = claimed.event_type == "replace.requested"
                && matches!(&outcome, CommandOutcome::Rejected { error, .. } if !transient(error));
            if (request && pending) || refused_replace {
                settle_now(ctx, tenant, claimed, &run, adapter.as_ref()).await;
            }
            return Ok(());
        }
        Ok(Preflight::Settled) => return Ok(()),
        Ok(Preflight::Refuse(status)) => {
            tracing::error!(page = "execution", status, intent = %claimed.intent_id, "command refused before sending");
            status
        }
        Err(error) => {
            if matches!(
                error.downcast_ref::<StorageError>(),
                Some(StorageError::Fenced)
            ) {
                return Err(error);
            }
            tracing::error!(page = "execution", %error, intent = %claimed.intent_id, "dispatch pre-flight failed");
            "local:preflight"
        }
    };
    REFUSED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((
            Instant::now(),
            claimed.intent_id,
            claimed.event_type.clone(),
        ));
    storage::dispatch::refuse_locally(&ctx.pool, tenant, claimed, refusal).await?;
    Ok(())
}

/// Sends every command of the account that may be sent now. Returns how many were claimed.
pub(crate) async fn drain(
    ctx: &WorkerCtx,
    tenant: TenantId,
    account: AccountId,
) -> anyhow::Result<usize> {
    drain_with(ctx, tenant, account, true).await
}

/// [`drain`]; `stop_on_shutdown: false` keeps sending after the shutdown token fired (the
/// shutdown cancels of working entries; the caller bounds it by a deadline).
pub(crate) async fn drain_with(
    ctx: &WorkerCtx,
    tenant: TenantId,
    account: AccountId,
    stop_on_shutdown: bool,
) -> anyhow::Result<usize> {
    let epoch = crate::held_epoch(ctx, account).await?;
    let mut claimed_count = 0;
    while claimed_count < MAX_COMMANDS && !(stop_on_shutdown && ctx.shutdown.is_cancelled()) {
        // Live: a drain of many commands, each with a deadline of its own, outlasts a 30 s lease,
        // so the lease is renewed inside the drain (design M4). A fenced writer ends the drain.
        if ctx.cfg.gateway == GatewayKind::AlpacaLive {
            crate::lease::renew_in_drain(
                &ctx.pool,
                tenant,
                account,
                domain::enums::Environment::Live,
                epoch,
                &ctx.cfg.worker_id,
            )
            .await?;
        }
        let Some(claimed) = storage::dispatch::claim_next_skipping(
            &ctx.pool,
            tenant,
            account,
            &ctx.cfg.worker_id,
            epoch,
            &recently_refused(),
        )
        .await?
        else {
            break;
        };
        claimed_count += 1;
        // On shutdown the call is dropped; the attempt stays in flight and is marked unknown.
        if stop_on_shutdown {
            tokio::select! {
                done = execute(ctx, tenant, &claimed) => done?,
                () = ctx.shutdown.cancelled() => break,
            }
        } else {
            execute(ctx, tenant, &claimed).await?;
        }
    }
    Ok(claimed_count)
}

#[cfg(test)]
#[allow(clippy::duplicate_mod)] // the supervisor's unit tests load the same helpers
#[path = "../../../crates/storage/tests/b1/support.rs"]
mod support;

/// Here because `drain` and its pre-flight are private to the crate.
#[cfg(test)]
mod tests {
    use super::support::*;
    use super::*;
    use crate::WorkerConfig;
    use async_trait::async_trait;
    use brokers::*;
    use domain::enums::GatewayKind;
    use futures::stream::BoxStream;
    use sqlx::PgPool;
    use std::collections::VecDeque;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use tokio_util::sync::CancellationToken;

    /// A shared venue that answers submissions from a script.
    #[derive(Default)]
    struct Scripted(Mutex<VecDeque<CommandOutcome>>);

    #[async_trait]
    impl BrokerAdapter for Scripted {
        fn kind(&self) -> GatewayKind {
            GatewayKind::AlpacaPaper
        }
        async fn capabilities(&self, q: &CapabilityQuery) -> Result<Capabilities, BrokerError> {
            Ok(capabilities_for(self.kind(), q.environment))
        }
        async fn read_account(&self) -> Result<AccountSnapshot, BrokerError> {
            Err(BrokerError::Unsupported("test".into()))
        }
        async fn list_positions(&self) -> Result<Vec<BrokerPosition>, BrokerError> {
            Ok(Vec::new())
        }
        async fn list_open_orders(&self) -> Result<Vec<BrokerOrder>, BrokerError> {
            Ok(Vec::new())
        }
        async fn get_order(&self, _l: &OrderLookup) -> Result<Option<BrokerOrder>, BrokerError> {
            Ok(None)
        }
        async fn list_fills(&self, _c: Option<String>) -> Result<FillPage, BrokerError> {
            Err(BrokerError::Unsupported("test".into()))
        }
        async fn preview(&self, _r: &OrderRequest) -> Result<OrderPreview, BrokerError> {
            Err(BrokerError::Unsupported("test".into()))
        }
        async fn submit(&self, _r: &OrderRequest, _d: Duration) -> CommandOutcome {
            self.0
                .lock()
                .expect("script")
                .pop_front()
                .expect("scripted")
        }
        async fn cancel(&self, _r: &CancelRequest, _d: Duration) -> CommandOutcome {
            self.0
                .lock()
                .expect("script")
                .pop_front()
                .expect("scripted")
        }
        async fn replace(&self, _r: &ReplaceRequest, _d: Duration) -> CommandOutcome {
            self.0
                .lock()
                .expect("script")
                .pop_front()
                .expect("scripted")
        }
        async fn subscribe_events(
            &self,
            _from: Option<String>,
        ) -> Result<BoxStream<'static, BrokerEvent>, BrokerError> {
            Err(BrokerError::Unsupported("test".into()))
        }
        async fn reconcile(&self) -> Result<ReconcileSnapshot, BrokerError> {
            Err(BrokerError::Unsupported("test".into()))
        }
    }

    fn repo(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(name)
    }

    async fn context(
        w: &World,
        gateway: GatewayKind,
        dir: &Path,
        fixtures_dir: PathBuf,
        adapter: Arc<Scripted>,
    ) -> WorkerCtx {
        let ctx = WorkerCtx {
            pool: w.pool.clone(),
            cfg: Arc::new(WorkerConfig {
                database_url: String::new(),
                worker_id: "w1".into(),
                gateway,
                sim_state_dir: dir.to_path_buf(),
                fixtures_dir,
                strategies_dir: repo("strategies"),
                alpaca: None,
                reconcile_interval: Duration::from_secs(30),
                sim_faults: sim::SimFaults::default(),
                decision_deadline: Duration::from_secs(345),
                live_trading: gateway == GatewayKind::AlpacaLive,
            }),
            clock: Arc::new(domain::time::SystemClock),
            adapter,
            sims: Arc::default(),
            epochs: Arc::default(),
            shutdown: CancellationToken::new(),
        };
        let epoch = storage::lease::acquire(&w.pool, w.tenant(), w.account(), World::ENV, "w1")
            .await
            .expect("lease");
        ctx.epochs.lock().await.insert(w.account(), epoch);
        ctx
    }

    async fn run_drain(ctx: &WorkerCtx, w: &World) -> usize {
        drain(ctx, w.tenant(), w.account()).await.expect("drain")
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_preflight_error_is_not_unknown(owner: PgPool) {
        let w = world(owner).await;
        let run = w.run(2001, 11, "approved").await;
        let entry = w.entry(&run).await;
        let dir = tempfile::tempdir().expect("tempdir");
        // No session file: the adapter of the run cannot be built.
        let ctx = context(
            &w,
            GatewayKind::Simulator,
            dir.path(),
            dir.path().to_path_buf(),
            Arc::default(),
        )
        .await;

        assert_eq!(run_drain(&ctx, &w).await, 1);
        assert_eq!(run_drain(&ctx, &w).await, 0, "waits before looking again");

        assert!(w.open_breaks().await.is_empty());
        assert_eq!(
            w.text("SELECT native_status FROM desk.dispatch_attempt")
                .await,
            "local:preflight"
        );
        assert_eq!(w.text("SELECT state FROM desk.order_intent").await, "ready");
        let epoch = w.epoch().await;
        let again = storage::dispatch::claim_next(&w.pool, w.tenant(), w.account(), "w1", epoch)
            .await
            .expect("claim")
            .expect("claimable again");
        assert_eq!(again.intent_id, entry.id);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_order_without_a_run_is_refused_locally(owner: PgPool) {
        let w = world(owner).await;
        let run = w.run(2001, 11, "approved").await;
        w.entry(&run).await;
        // Only a flatten order can lack a run.
        sqlx::query("UPDATE desk.order_intent SET run_id = NULL, kind = 'flatten', side = 'sell'")
            .execute(&w.owner)
            .await
            .expect("no run");
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = context(
            &w,
            GatewayKind::Simulator,
            dir.path(),
            repo("fixtures"),
            Arc::default(),
        )
        .await;

        run_drain(&ctx, &w).await;

        assert_eq!(
            w.text("SELECT native_status FROM desk.dispatch_attempt")
                .await,
            "local:no_session"
        );
        assert_eq!(w.text("SELECT state FROM desk.order_intent").await, "ready");
    }

    /// Overnight-paper design 10, the worker's lock point: an overnight command on a gateway that
    /// is not paper (the database allows the flag only on a paper account, so: Robinhood) makes no
    /// venue request; the same command without the flag goes out.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_overnight_command_never_leaves_a_gateway_that_is_not_paper(owner: PgPool) {
        let w = world(owner).await;
        let run = w.run(2001, 11, "approved").await;
        w.entry(&run).await;
        sqlx::query(
            "UPDATE desk.order_intent SET gateway = 'robinhood_mcp', hold_overnight = true",
        )
        .execute(&w.owner)
        .await
        .expect("overnight intent");
        // An empty script: any venue request panics.
        let venue = Arc::new(Scripted::default());
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = context(
            &w,
            GatewayKind::RobinhoodMcp,
            dir.path(),
            repo("fixtures"),
            venue.clone(),
        )
        .await;

        assert_eq!(run_drain(&ctx, &w).await, 1);

        assert_eq!(
            w.text("SELECT native_status FROM desk.dispatch_attempt")
                .await,
            OVERNIGHT_NOT_PAPER
        );
        assert_eq!(w.text("SELECT state FROM desk.order_intent").await, "ready");
        assert!(venue.0.lock().expect("script").is_empty());
    }

    /// The same Robinhood command without the flag is sent: the refusal is the flag's.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_command_that_does_not_hold_overnight_is_sent(owner: PgPool) {
        let w = world(owner).await;
        let run = w.run(2001, 11, "approved").await;
        w.entry(&run).await;
        sqlx::query("UPDATE desk.order_intent SET gateway = 'robinhood_mcp'")
            .execute(&w.owner)
            .await
            .expect("gateway");
        let venue = Arc::new(Scripted(Mutex::new(VecDeque::from([
            CommandOutcome::Accepted {
                broker_order_id: "V-1".into(),
                native_status: "accepted".into(),
                response_digest: "sha256:r".into(),
            },
        ]))));
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = context(
            &w,
            GatewayKind::RobinhoodMcp,
            dir.path(),
            repo("fixtures"),
            venue.clone(),
        )
        .await;

        assert_eq!(run_drain(&ctx, &w).await, 1);

        assert_eq!(
            w.text("SELECT state FROM desk.order_intent").await,
            "acknowledged"
        );
        assert!(venue.0.lock().expect("script").is_empty(), "sent once");
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_twice_throttled_venue_accepts_on_the_third_claim(owner: PgPool) {
        let w = world(owner).await;
        let run = w.run(2001, 11, "approved").await;
        w.entry(&run).await;
        sqlx::query("UPDATE desk.order_intent SET gateway = 'alpaca_paper'")
            .execute(&w.owner)
            .await
            .expect("gateway");
        let throttled = CommandOutcome::Rejected {
            error: BrokerError::Throttled { retry_after_ms: 1 },
            response_digest: None,
        };
        let venue = Arc::new(Scripted(Mutex::new(VecDeque::from([
            throttled.clone(),
            throttled,
            CommandOutcome::Accepted {
                broker_order_id: "V-1".into(),
                native_status: "accepted".into(),
                response_digest: "sha256:r".into(),
            },
        ]))));
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = context(
            &w,
            GatewayKind::AlpacaPaper,
            dir.path(),
            repo("fixtures"),
            venue,
        )
        .await;

        for _ in 0..3 {
            assert_eq!(run_drain(&ctx, &w).await, 1);
            assert_eq!(run_drain(&ctx, &w).await, 0, "backing off or done");
            sqlx::query(
                "UPDATE desk.outbox SET lease_expires_at = clock_timestamp() - interval '1 ms'
                  WHERE published_at IS NULL",
            )
            .execute(&w.owner)
            .await
            .expect("elapse");
        }

        assert_eq!(
            w.text("SELECT state FROM desk.order_intent").await,
            "acknowledged"
        );
        assert_eq!(
            w.count("SELECT count(*) FROM desk.dispatch_attempt").await,
            3
        );
        assert!(w.open_breaks().await.is_empty());
    }
}

#[cfg(test)]
mod market_tests {
    use super::*;

    #[test]
    fn a_market_entry_carries_its_run_source_and_exits_are_never_entries() {
        let entry = live_action_for(
            "entry.ready",
            "entry",
            execution::Side::Buy,
            RunSource::Market,
            false,
        );
        assert_eq!(
            entry,
            LiveAction::Entry {
                run_source: RunSource::Market,
                automatic: false
            }
        );
        assert_eq!(
            live_action("entry.ready", SimOrderRole::Entry),
            LiveAction::Entry {
                run_source: RunSource::Fixture,
                automatic: false
            }
        );
        use execution::Side::{Buy, Sell};
        assert!(!is_new_risk("cancel.requested", "entry", Buy));
        for kind in ["protective", "exit", "flatten"] {
            assert!(!is_new_risk("protective.ready", kind, Sell));
            assert!(!is_new_risk("replace.requested", kind, Sell));
            assert_eq!(
                live_action_for("exit.ready", kind, Sell, RunSource::Market, true),
                LiveAction::Exit
            );
        }
    }

    /// V-4: risk is read from kind and side together. An entry that sells, or a buy of any other
    /// kind, is new risk (the live gate applies); only a cancel is never new risk.
    #[test]
    fn an_entry_sell_or_a_non_entry_buy_is_new_risk() {
        use execution::Side::{Buy, Sell};
        assert!(is_new_risk("entry.ready", "entry", Sell));
        assert!(is_new_risk("replace.requested", "entry", Sell));
        for kind in ["protective", "exit", "flatten"] {
            assert!(is_new_risk("exit.ready", kind, Buy), "{kind}");
            assert!(!is_new_risk("cancel.requested", kind, Buy), "{kind}");
        }
        assert_eq!(
            live_action_for("entry.ready", "entry", Sell, RunSource::Market, false),
            LiveAction::Entry {
                run_source: RunSource::Market,
                automatic: false
            }
        );
    }
}
