//! Owner: task B1.
//! T2: claim a queued command, send it outside any transaction, record what the venue said.
//! A command whose fate is unknown is never sent again without a venue lookup.
use crate::booking::{load_intent, release_reservation, save_view, Intent};
use crate::positions::{self, Fact, RunRef};
use crate::tx::{self, Tx};
use crate::{lease, StorageError};
use brokers::{BrokerError, BrokerOrder, CommandOutcome, OrderRequest, SimOrderRole};
use domain::enums::{Environment, GatewayKind, MissedCode, OrderState, RunStatus};
use domain::events::EventType;
use domain::ids::{AccountId, DecisionId, IntentId, RunId, TenantId};
use execution::{apply, resend_allowed, ApplyResult, OrderEvent, OrderView, Side};
use futures::FutureExt;
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::{PgPool, Row};
use uuid::Uuid;

const LEASE_SECS: f64 = 30.0;
const CANCEL: &str = "cancel.requested";
const REPLACE: &str = "replace.requested";
/// Transient venue errors an entry survives before it ends as exhausted (SC-1).
const ENTRY_TRANSIENT_CAP: i64 = 5;
const EXHAUSTED: &str = "transient:exhausted";
/// R-D 4: how long past its expiry an entry of unknown outcome that the venue has never shown is
/// still waited for (a venue that is behind answers "not found" for an order it holds).
const UNKNOWN_ENTRY_GRACE_SECS: f64 = 600.0;

#[derive(Debug, Clone)]
pub struct ClaimedIntent {
    pub intent_id: IntentId,
    pub account_id: AccountId,
    pub environment: Environment,
    pub run_id: Option<RunId>,
    pub event_type: String,
    pub attempt_no: i32,
    pub writer_epoch: i64,
    pub gateway: GatewayKind,
    pub request: brokers::OrderRequest,
    /// Venue id of an order that is cancelled or replaced.
    pub broker_order_id: Option<String>,
    /// Order state before this claim; restored when the command is given back.
    pub prior_state: OrderState,
    /// The intent's kind (`entry`, `exit`, `protective`, `flatten`): with the side, what the
    /// command does to risk (V-4).
    pub kind: String,
}

/// The gateway's last look before a command leaves the process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recheck {
    Proceed,
    /// Paused or egress disabled: the claim was given back.
    Held,
    /// The entry expired; its reservation was released.
    Expired,
    /// The mandate revision is no longer active; the entry was rejected and released.
    Revoked,
}

/// What a venue lookup settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    Resolved,
    /// Not found at a venue that deduplicates client order ids: queued again under the same id.
    Resend,
    StillUnknown,
}

/// An order whose fate the reconciler has to look up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unresolved {
    pub intent_id: IntentId,
    pub run_id: Option<RunId>,
    pub client_order_id: String,
}

async fn publish(tx: &mut Tx<'_>, intent: Uuid, event_type: &str) -> Result<(), StorageError> {
    sqlx::query(
        "UPDATE desk.outbox SET published_at = clock_timestamp()
          WHERE tenant_id = desk.current_tenant() AND intent_id = $1 AND event_type = $2",
    )
    .bind(intent)
    .bind(event_type)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Whether the venue may have seen the order.
async fn sent(tx: &mut Tx<'_>, intent: Uuid) -> Result<bool, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.dispatch_attempt
          WHERE tenant_id = desk.current_tenant() AND intent_id = $1
            AND event_type LIKE '%.ready' AND outcome <> 'rejected')",
    )
    .bind(intent)
    .fetch_one(&mut **tx)
    .await?)
}

async fn run_of(tx: &mut Tx<'_>, intent: &Intent) -> Result<Option<RunRef>, StorageError> {
    match intent.run {
        Some(run) => Ok(Some(positions::load_run(tx, run).await?)),
        None => Ok(None),
    }
}

#[allow(clippy::too_many_arguments)]
async fn trace(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    intent: &Intent,
    event_type: EventType,
    key: String,
    summary: &str,
    payload: serde_json::Value,
) -> Result<(), StorageError> {
    let Some(run) = run_of(tx, intent).await? else {
        return Ok(());
    };
    let mut payload = payload;
    payload["intent_id"] = json!(intent.id);
    payload["kind"] = json!(intent.kind);
    positions::emit(
        tx,
        tenant,
        &run,
        Fact {
            producer: "account.gateway",
            key,
            event_type,
            at: run.now(),
            decision: intent.decision,
            summary: summary.into(),
            payload,
            display: None,
        },
    )
    .await
}

fn applied(view: &OrderView, event: &OrderEvent) -> OrderView {
    match apply(view, event) {
        ApplyResult::Applied { view, .. } => view,
        _ => view.clone(),
    }
}

/// Saves a new view and does what follows from it: release a finished entry's reservation, drop
/// the coverage of a finished stop, close a flat position.
async fn settle_order(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    intent: &Intent,
    view: &OrderView,
) -> Result<(), StorageError> {
    save_view(tx, view).await?;
    let done = !positions::is_live(view.state.as_str());
    if done && intent.kind == "entry" {
        release_reservation(tx, account, intent.id).await?;
    }
    if let Some(run) = run_of(tx, intent).await? {
        if intent.kind == "protective" && done {
            positions::confirm_protection(
                tx,
                tenant,
                &run,
                format!("protection.updated:{}:done", intent.id),
                0,
            )
            .await?;
        }
        // A part-filled entry that will fill no further leaves an open position.
        if done
            && intent.kind == "entry"
            && view.filled_qty > 0
            && run.status == RunStatus::PartialFill
        {
            positions::set_status(tx, run.run, RunStatus::Open).await?;
        }
        if done {
            positions::refresh_desired(tx, run.run).await?;
            positions::close_if_flat(tx, tenant, run.run, run.now()).await?;
        }
    }
    Ok(())
}

/// Cancels an order the venue never received.
async fn cancel_locally(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    intent: &Intent,
) -> Result<(), StorageError> {
    sqlx::query(
        "UPDATE desk.outbox SET published_at = clock_timestamp()
          WHERE tenant_id = $1 AND intent_id = $2 AND published_at IS NULL",
    )
    .bind(tenant.as_uuid())
    .bind(intent.id)
    .execute(&mut **tx)
    .await?;
    trace(
        tx,
        tenant,
        intent,
        EventType::OrderCanceled,
        format!("order.canceled:{}", intent.id),
        "Order canceled before it was sent.",
        json!({ "sent": false }),
    )
    .await?;
    let view = applied(&intent.view, &OrderEvent::Canceled);
    settle_order(tx, tenant, account, intent, &view).await
}

struct Account {
    paused: bool,
    egress: bool,
}

async fn load_account(tx: &mut Tx<'_>, account: AccountId) -> Result<Account, StorageError> {
    let (paused, egress): (bool, bool) = sqlx::query_as(
        "SELECT paused, egress_enabled FROM desk.account
          WHERE tenant_id = desk.current_tenant() AND account_id = $1",
    )
    .bind(account.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    Ok(Account { paused, egress })
}

/// Whether new exposure is blocked for this entry (pause, or an open critical break).
async fn entry_blocked(
    tx: &mut Tx<'_>,
    account: &Account,
    account_id: AccountId,
    intent: &Intent,
) -> Result<bool, StorageError> {
    if account.paused || !account.egress {
        return Ok(true);
    }
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.mandate
                 WHERE tenant_id = desk.current_tenant() AND mandate_id = $1 AND paused)
             OR EXISTS (SELECT 1 FROM desk.reconciliation_break
                 WHERE tenant_id = desk.current_tenant() AND account_id = $2
                   AND status = 'open' AND severity = 'critical')",
    )
    .bind(intent.mandate)
    .bind(account_id.as_uuid())
    .fetch_one(&mut **tx)
    .await?)
}

/// A fixture entry waits until the session reaches the approval resume bar.
fn before_resume_bar(run: Option<&RunRef>) -> Result<bool, StorageError> {
    let Some(run) = run.filter(|r| r.simulated) else {
        return Ok(false);
    };
    Ok(run.bar < run.session()?.decision.approval_resume_bar)
}

/// A1: the run's entry buy is, or may be, at the venue (not just queued). The same states as the
/// wash-refusal test of `positions::OWN_ENTRY_WASH`: an entry of unknown fate
/// (`submission_unknown`) or with a command in flight (`replace_pending`) may work there too, and
/// a sell that left then would be refused. The entry's lookup (the reconcile sweep) ends the wait.
fn entry_working(live: &[positions::Live]) -> bool {
    live.iter().any(|o| {
        o.kind == "entry"
            && matches!(
                o.state.as_str(),
                "submitting"
                    | "acknowledged"
                    | "partially_filled"
                    | "cancel_pending"
                    | "replace_pending"
                    | "submission_unknown"
            )
            // The venue reported it ended (a late fill is still to be booked): a sell is no
            // wash trade then.
            && !o.venue_ended()
    })
}

/// R-A 1: on a real venue, a buy of another run of the account is, or may be, working on the
/// venue symbol of the sell `intent` of `run`. Never on the simulator, which has no such rule.
async fn other_buy_working(
    tx: &mut Tx<'_>,
    intent: &Intent,
    run: RunId,
) -> Result<bool, StorageError> {
    if intent.gateway == "simulator" {
        return Ok(false);
    }
    let account: Uuid = sqlx::query_scalar(
        "SELECT account_id FROM desk.order_intent
          WHERE tenant_id = desk.current_tenant() AND intent_id = $1",
    )
    .bind(intent.id)
    .fetch_one(&mut **tx)
    .await?;
    let buys =
        positions::other_working_buys(tx, AccountId::from_uuid(account), run, &intent.instrument)
            .await?;
    Ok(!buys.is_empty())
}

/// Sell orders must never be able to sell the same shares twice.
async fn sell_frozen(tx: &mut Tx<'_>, intent: &Intent) -> Result<bool, StorageError> {
    let Some(run) = intent.run else {
        return Ok(false);
    };
    let live = positions::live_orders(tx, run).await?;
    let unknown = live
        .iter()
        .any(|o| o.kind != "entry" && o.state == "submission_unknown");
    if unknown {
        return Ok(true);
    }
    // A1: a venue refuses a sell while the same run's entry buy still works there (Alpaca:
    // `wash_trade`), so no sell leaves until the entry is no longer working. A cancel of that
    // entry is not a sell and never passes through here.
    if intent.gateway != "simulator" && entry_working(&live) {
        return Ok(true);
    }
    // R-A 1: the venue refuses it just the same while another run's buy of the account works on
    // the symbol. The supervisor cancels that buy when a sell has to go (`supervise_tx`).
    if other_buy_working(tx, intent, run).await? {
        return Ok(true);
    }
    if intent.kind == "protective" {
        return Ok(false);
    }
    let stops = live.iter().filter(|o| o.kind == "protective");
    if stops
        .clone()
        .any(|o| matches!(o.state.as_str(), "cancel_pending" | "replace_pending"))
    {
        return Ok(true);
    }
    // A stop that is not sent yet cannot sell anything.
    let covered: i64 = stops.filter(|o| o.state != "ready").map(|o| o.leaves).sum();
    let exits: i64 = live
        .iter()
        .filter(|o| matches!(o.kind.as_str(), "exit" | "flatten"))
        .map(|o| o.leaves)
        .sum();
    // V-3: a sell of a run that holds nothing (no episode yet) could only open a short.
    let held = positions::load_episode(tx, run).await?.map(|e| e.held);
    Ok(held.is_none_or(|held| covered + exits > held))
}

/// V-3: the shares a desk sell of `intent` may still ask the venue for, when the shared-venue
/// comparison has confirmed (an open `position_mismatch` break) that the venue holds fewer shares
/// of the instrument than the books: the venue's latest reported quantity less what the desk's
/// other sells already work there. `None` when the venue is not short of the books.
async fn venue_sell_cap(
    tx: &mut Tx<'_>,
    account: AccountId,
    intent: &Intent,
) -> Result<Option<i64>, StorageError> {
    let Some(venue) = venue_short(tx, account, &intent.instrument).await? else {
        return Ok(None);
    };
    let working: i64 = sqlx::query_scalar(&format!(
        "SELECT COALESCE(SUM(leaves_qty), 0)::bigint FROM desk.order_intent
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND instrument_id = $2
            AND side = 'sell' AND intent_id <> $3 AND state IN {}
            AND state NOT IN ('ready','risk_accepted')",
        positions::LIVE_STATES
    ))
    .bind(account.as_uuid())
    .bind(&intent.instrument)
    .bind(intent.id)
    .fetch_one(&mut **tx)
    .await?;
    Ok(Some((venue.max(0) - working).max(0)))
}

/// V-3: the shares of `instrument` the venue holds, when the shared-venue comparison shows that
/// it holds fewer than the books: either the latest reported quantity, confirmed by an open
/// `position_mismatch` break `venue:shared:<instrument>` (or one an operator resolved since that
/// comparison), or, after an operator accepted such a
/// difference (the comparison's baseline then carries a negative offset, confirmed or accepted),
/// the books' open lots plus that offset. A write-off therefore never lifts the sell cap while the
/// books still show the shares. `None` when the venue is not short of the books.
pub(crate) async fn venue_short(
    tx: &mut Tx<'_>,
    account: AccountId,
    instrument: &str,
) -> Result<Option<i64>, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT COALESCE(
            (SELECT (v.pending->'positions'->$2->>'venue')::bigint
              WHERE (v.pending->'positions'->$2->>'venue')::bigint
                    < (v.pending->'positions'->$2->>'desk')::bigint
                AND EXISTS (SELECT 1 FROM desk.reconciliation_break b
                     WHERE b.tenant_id = v.tenant_id AND b.account_id = v.account_id
                       AND b.kind = 'position_mismatch'
                       AND b.details->>'ref' = 'venue:shared:' || $2
                       AND (b.status = 'open'
                            -- written off since the last comparison: still short until the
                            -- comparison has reset its baseline.
                            OR (b.resolved_by IS NOT NULL AND b.resolved_at >= v.compared_at)))),
            (SELECT GREATEST(0, COALESCE((SELECT SUM(l.quantity_open) FROM desk.lot l
                                          WHERE l.tenant_id = v.tenant_id
                                            AND l.account_id = v.account_id
                                            AND l.instrument_id = $2), 0)
                                + (v.position_baseline->$2->>'offset')::bigint)::bigint
              WHERE (v.position_baseline->$2->>'offset')::bigint < 0
                AND (COALESCE((v.position_baseline->$2->>'confirmed')::boolean, false)
                     OR COALESCE((v.position_baseline->$2->>'accepted')::boolean, false))))
           FROM desk.venue_comparison v
          WHERE v.tenant_id = desk.current_tenant() AND v.account_id = $1",
    )
    .bind(account.as_uuid())
    .bind(instrument)
    .fetch_optional(&mut **tx)
    .await?
    .flatten())
}

/// V-3 leftover: the most shares the protective stop of `run` may work at the venue while the
/// comparison confirms that the venue holds fewer shares of `instrument` than the books: the
/// venue's shares less what the desk's other runs already sell there (sent orders), never more
/// than `held`, less the run's own working exits (`held - desired`). `None` when the venue is not
/// short of the books. Shared by the supervisor (the stop's target), the claim of a stop replace
/// and the reconciler, so that all three reach the same quantity.
pub(crate) async fn venue_stop_target(
    tx: &mut Tx<'_>,
    account: AccountId,
    instrument: &str,
    run: RunId,
    held: i64,
    desired: i64,
) -> Result<Option<i64>, StorageError> {
    let Some(venue) = venue_short(tx, account, instrument).await? else {
        return Ok(None);
    };
    let others: i64 = sqlx::query_scalar(&format!(
        "SELECT COALESCE(SUM(leaves_qty), 0)::bigint FROM desk.order_intent
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND instrument_id = $2
            AND side = 'sell' AND run_id IS DISTINCT FROM $3 AND state IN {}
            AND state NOT IN ('ready','risk_accepted')",
        positions::LIVE_STATES
    ))
    .bind(account.as_uuid())
    .bind(instrument)
    .bind(run.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    let shares = (venue.max(0) - others).max(0).min(held.max(0));
    let exits = (held - desired).max(0);
    Ok(Some((shares - exits).max(0).min(desired.max(0))))
}

async fn unresolved_break(tx: &mut Tx<'_>, intent: Uuid) -> Result<bool, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.reconciliation_break
          WHERE tenant_id = desk.current_tenant() AND status = 'open'
            AND kind = 'unknown_submission' AND details->>'ref' = $1)",
    )
    .bind(intent.to_string())
    .fetch_one(&mut **tx)
    .await?)
}

/// Whether an entry goes out on mandate authority alone: true unless a human approved its
/// decision (an `approved` approval with an actor). Read fresh at send time from the persisted
/// approval, so that an entry authorised automatically needs automatic live authority when it
/// is sent, not only when it was decided (R1-4c). No decision or no approval reads as automatic,
/// the stricter answer.
pub async fn entry_is_automatic(
    pool: &PgPool,
    tenant: TenantId,
    intent: IntentId,
) -> Result<bool, StorageError> {
    let mut tx = tx::scoped_read(pool, tenant).await?;
    let human: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.order_intent i
                  JOIN desk.approval a ON a.tenant_id = i.tenant_id
                       AND a.decision_id = i.decision_id
                 WHERE i.tenant_id = desk.current_tenant() AND i.intent_id = $1
                   AND a.disposition = 'approved' AND a.actor_user_id IS NOT NULL)",
    )
    .bind(intent.as_uuid())
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(!human)
}

/// The send-time quote check of a Market entry (R3-4), pure: `Some(local:* class)` when the
/// entry must not go out now. `quote` is the newest `(bid, ask)`, `fresh` whether it is fresh
/// and executable; `limit` is the decision's entry limit (the snapshot's ask), `stop` its stop
/// trigger. Refuses with no fresh quote (fail closed), a bid at or below the stop (the stop would
/// trigger on arrival), or an ask more than `max_slippage_bp` above the snapshot's.
pub fn entry_quote_refusal(
    quote: Option<(Decimal, Decimal)>,
    fresh: bool,
    limit: Decimal,
    stop: Decimal,
    max_slippage_bp: Decimal,
) -> Option<&'static str> {
    let Some((bid, ask)) = quote.filter(|_| fresh) else {
        return Some("local:stale_market_data");
    };
    if bid <= Decimal::ZERO || ask <= Decimal::ZERO || limit <= Decimal::ZERO {
        return Some("local:stale_market_data");
    }
    if bid <= stop {
        return Some("local:bid_at_or_below_stop");
    }
    let drift_bp = (ask - limit) / limit * Decimal::from(10_000);
    if drift_bp > max_slippage_bp {
        return Some("local:slippage_exceeded");
    }
    None
}

fn json_decimal(v: &serde_json::Value) -> Option<Decimal> {
    match v {
        serde_json::Value::String(s) => s.parse().ok(),
        serde_json::Value::Number(n) => n.to_string().parse().ok(),
        _ => None,
    }
}

/// S3: the missed-opportunity code of an entry that expired unsent, from the last quote refusal
/// its held attempts closed with (a later `local:held` does not hide it). Only the three quote refusals have their own code.
pub fn missed_code(last_local_status: Option<&str>) -> MissedCode {
    match last_local_status {
        Some("local:slippage_exceeded") => MissedCode::SkippedPrice,
        Some("local:bid_at_or_below_stop") => MissedCode::BidAtStop,
        Some("local:stale_market_data") => MissedCode::StaleData,
        _ => MissedCode::EntryExpired,
    }
}

/// S3: an entry whose intent expiry passed unsent: one `desk.missed_opportunity` row and one
/// `entry.skipped` event, in the transaction that disposes of it. The entry cap is the decision's
/// (effective) limit price, the tolerance the pinned mandate's `max_slippage_bp`; the quote is
/// the newest one stored (none for a fixture run).
async fn record_missed(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    claimed: &ClaimedIntent,
    intent: &Intent,
) -> Result<(), StorageError> {
    let (Some(run), Some(decision)) = (intent.run, intent.decision) else {
        return Ok(());
    };
    let (last, refusals, at): (Option<String>, i64, chrono::DateTime<chrono::Utc>) =
        sqlx::query_as(
            "SELECT (SELECT native_status FROM desk.dispatch_attempt
                      WHERE tenant_id = desk.current_tenant() AND intent_id = $1
                        AND event_type = $2 AND outcome = 'rejected'
                        AND native_status IN ('local:slippage_exceeded',
                              'local:bid_at_or_below_stop', 'local:stale_market_data')
                      ORDER BY attempt_no DESC LIMIT 1),
                    (SELECT count(*) FROM desk.dispatch_attempt
                      WHERE tenant_id = desk.current_tenant() AND intent_id = $1
                        AND event_type = $2 AND outcome = 'rejected'
                        AND native_status LIKE 'local:%'),
                    clock_timestamp()",
        )
        .bind(intent.id)
        .bind(&claimed.event_type)
        .fetch_one(&mut **tx)
        .await?;
    let terms: Option<(serde_json::Value, serde_json::Value)> = sqlx::query_as(
        "SELECT d.proposal, v.policy FROM desk.decision d
           JOIN desk.mandate_version v ON v.tenant_id = d.tenant_id
                AND v.mandate_id = d.mandate_id AND v.revision = d.mandate_revision
          WHERE d.tenant_id = desk.current_tenant() AND d.decision_id = $1",
    )
    .bind(decision)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((proposal, policy)) = terms else {
        return Ok(());
    };
    let proposal = crate::decisions::effective_proposal_json(tx, Some(decision), proposal).await?;
    let (Some(entry_cap), Some(max_slippage_bp)) = (
        json_decimal(&proposal["limit_price"]),
        json_decimal(&policy["max_slippage_bp"]),
    ) else {
        // The row needs both; a decision without them was never a priced entry.
        return Ok(());
    };
    let symbol = claimed.request.symbol.clone();
    let quote = crate::market_data::latest_quote(tx, claimed.account_id, &symbol).await?;
    let code = missed_code(last.as_deref());
    let refusals = i32::try_from(refusals).unwrap_or(i32::MAX);
    crate::missed::record(
        tx,
        &crate::missed::MissedRow {
            intent_id: claimed.intent_id,
            run_id: run,
            decision_id: DecisionId::from_uuid(decision),
            account_id: claimed.account_id,
            environment: intent.env,
            symbol,
            code,
            entry_cap,
            max_slippage_bp,
            bid: quote.as_ref().map(|q| q.bid),
            ask: quote.as_ref().map(|q| q.ask),
            quote_at: quote.as_ref().map(|q| q.venue_ts),
            refusals,
            at,
        },
    )
    .await?;
    trace(
        tx,
        tenant,
        intent,
        EventType::EntrySkipped,
        format!("entry.skipped:{}", intent.id),
        "The entry expired unsent; it is recorded as a missed opportunity.",
        json!({ "code": code.as_str(), "refusals": refusals }),
    )
    .await
}

/// [`entry_quote_refusal`] for a claimed Market entry, read fresh in its own transaction: the
/// newest quote of the entry's symbol (wall clock `now`), the decision's limit and stop, and the
/// pinned mandate's `max_slippage_bp`. Anything missing refuses. Entries only: the caller never
/// asks for stops, exits, cancels or flattens.
pub async fn market_entry_refusal(
    pool: &PgPool,
    tenant: TenantId,
    claimed: &ClaimedIntent,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<Option<&'static str>, StorageError> {
    let mut tx = tx::scoped_read(pool, tenant).await?;
    let terms: Option<(uuid::Uuid, serde_json::Value, serde_json::Value)> = sqlx::query_as(
        "SELECT d.decision_id, d.proposal, v.policy FROM desk.order_intent i
           JOIN desk.decision d ON d.tenant_id = i.tenant_id AND d.decision_id = i.decision_id
           JOIN desk.workflow_run r ON r.tenant_id = i.tenant_id AND r.run_id = i.run_id
           JOIN desk.mandate_version v ON v.tenant_id = r.tenant_id
                AND v.mandate_id = r.mandate_id AND v.revision = r.mandate_revision
          WHERE i.tenant_id = desk.current_tenant() AND i.intent_id = $1",
    )
    .bind(claimed.intent_id.as_uuid())
    .fetch_optional(&mut *tx)
    .await?;
    // Ennead_8: the stop in force is the decision's effective (possibly amended) one.
    let terms = match terms {
        Some((id, proposal, policy)) => Some((
            crate::decisions::effective_proposal_json(&mut tx, Some(id), proposal).await?,
            policy,
        )),
        None => None,
    };
    let symbol = &claimed.request.symbol;
    let staleness = crate::market_data::staleness(&mut tx, claimed.account_id, symbol, now).await?;
    let quote = crate::market_data::latest_quote(&mut tx, claimed.account_id, symbol).await?;
    tx.commit().await?;
    let number = json_decimal;
    let Some((proposal, policy)) = terms else {
        return Ok(Some("local:no_decision"));
    };
    let (Some(limit), Some(stop), Some(max_bp)) = (
        number(&proposal["limit_price"]),
        number(&proposal["stop_trigger"]),
        number(&policy["max_slippage_bp"]),
    ) else {
        return Ok(Some("local:no_decision"));
    };
    Ok(entry_quote_refusal(
        quote.map(|q| (q.bid, q.ask)),
        !staleness.blocks_entry(),
        limit,
        stop,
        max_bp,
    ))
}

/// The one run of `account` that sold `symbol` on the trading day `date` (New York), and its
/// newest sell execution there: where an undated regulatory fee (SEC/TAF, charged on sells) that
/// names the symbol and day belongs. `None` when no run, or more than one, sold it that day: the
/// fee then stays at account level.
pub async fn sole_seller_on(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    symbol: &str,
    date: chrono::NaiveDate,
) -> Result<Option<(RunId, String)>, StorageError> {
    let mut tx = tx::scoped_read(pool, tenant).await?;
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT DISTINCT ON (i.run_id) i.run_id, e.broker_execution_id
           FROM desk.execution e
           JOIN desk.order_intent i USING (tenant_id, account_id, environment, intent_id)
          WHERE e.tenant_id = desk.current_tenant() AND e.account_id = $1 AND e.side = 'sell'
            AND e.status = 'active' AND i.run_id IS NOT NULL
            AND (e.instrument_id = $2 OR e.instrument_id LIKE '%:' || $2)
            AND (e.venue_time AT TIME ZONE 'America/New_York')::date = $3
          ORDER BY i.run_id, e.venue_time DESC, e.broker_execution_id DESC",
    )
    .bind(account.as_uuid())
    .bind(symbol)
    .bind(date)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(match rows.as_slice() {
        [(run, execution)] => Some((RunId::from_uuid(*run), execution.clone())),
        _ => None,
    })
}

/// Claims the oldest command that may be sent now. `Err(Fenced)` when `epoch` is stale.
pub async fn claim_next(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    worker_id: &str,
    epoch: i64,
) -> Result<Option<ClaimedIntent>, StorageError> {
    claim_next_skipping(pool, tenant, account, worker_id, epoch, &[]).await
}

/// `claim_next` that passes over the `(intent, command)` pairs in `skip`.
pub async fn claim_next_skipping(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    worker_id: &str,
    epoch: i64,
    skip: &[(IntentId, String)],
) -> Result<Option<ClaimedIntent>, StorageError> {
    let worker = worker_id.to_owned();
    let skip = skip.to_vec();
    tx::with_retry(pool, tenant, move |tx| {
        let worker = worker.clone();
        let skip = skip.clone();
        async move { claim_tx(tx, tenant, account, &worker, epoch, &skip).await }.boxed()
    })
    .await
}

async fn claim_tx(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    worker: &str,
    epoch: i64,
    skip: &[(IntentId, String)],
) -> Result<Option<ClaimedIntent>, StorageError> {
    lease::check(tx, account, epoch).await?;
    let acct = load_account(tx, account).await?;
    let pending: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT intent_id, event_type FROM desk.outbox
          WHERE tenant_id = $1 AND account_id = $2 AND published_at IS NULL
            AND (lease_expires_at IS NULL OR lease_expires_at < clock_timestamp()
                 OR lease_epoch < $3)
          ORDER BY seq FOR UPDATE SKIP LOCKED",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .bind(epoch)
    .fetch_all(&mut **tx)
    .await?;
    for (id, event_type) in pending {
        if skip
            .iter()
            .any(|(i, e)| i.as_uuid() == id && *e == event_type)
        {
            continue;
        }
        // A flatten order may belong to no run: it joins the run that holds the position.
        sqlx::query(
            "UPDATE desk.order_intent i SET run_id = e.run_id
               FROM desk.position_episode e
              WHERE i.tenant_id = $1 AND i.intent_id = $2 AND i.run_id IS NULL
                AND e.tenant_id = i.tenant_id AND e.account_id = i.account_id
                AND e.mandate_id = i.mandate_id AND e.instrument_id = i.instrument_id
                AND e.state <> 'closed'",
        )
        .bind(tenant.as_uuid())
        .bind(id)
        .execute(&mut **tx)
        .await?;
        let Some(intent) = load_intent(tx, account, Some(id), None).await? else {
            continue;
        };
        if !positions::is_live(intent.view.state.as_str()) {
            publish(tx, id, &event_type).await?;
            continue;
        }
        let submit = event_type.ends_with(".ready");
        let was_sent = sent(tx, id).await?;
        if !was_sent {
            let cancel: bool = event_type == CANCEL
                || intent.view.state == OrderState::CancelPending
                || sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM desk.outbox WHERE tenant_id = $1
                        AND intent_id = $2 AND event_type = $3 AND published_at IS NULL)",
                )
                .bind(tenant.as_uuid())
                .bind(id)
                .bind(CANCEL)
                .fetch_one(&mut **tx)
                .await?;
            if cancel {
                cancel_locally(tx, tenant, account, &intent).await?;
                continue;
            }
        }
        if !acct.egress {
            continue;
        }
        let state = intent.view.state;
        // The quantity a replace asks the venue to work from now on.
        let mut resize = None;
        let next = if submit {
            match state {
                OrderState::Ready | OrderState::RiskAccepted => {}
                OrderState::Submitting | OrderState::SubmissionUnknown => continue,
                _ => {
                    publish(tx, id, &event_type).await?;
                    continue;
                }
            }
            if intent.kind == "entry" {
                let run = run_of(tx, &intent).await?;
                // An expired entry is claimed so that the recheck can dispose of it.
                let expired: bool = sqlx::query_scalar(
                    "SELECT expires_at <= clock_timestamp() FROM desk.order_intent
                      WHERE tenant_id = $1 AND intent_id = $2",
                )
                .bind(tenant.as_uuid())
                .bind(id)
                .fetch_one(&mut **tx)
                .await?;
                if !expired
                    && (before_resume_bar(run.as_ref())?
                        || entry_blocked(tx, &acct, account, &intent).await?)
                {
                    continue;
                }
            } else if sell_frozen(tx, &intent).await? {
                continue;
            } else if let Some(cap) = venue_sell_cap(tx, account, &intent).await? {
                // V-3: never ask the venue to sell more than it reports holding.
                if cap <= 0 {
                    continue;
                }
                if intent.view.leaves_qty > cap {
                    sqlx::query(
                        "UPDATE desk.order_intent SET quantity = filled_qty + $2, leaves_qty = $2,
                                updated_at = now()
                          WHERE tenant_id = $1 AND intent_id = $3",
                    )
                    .bind(tenant.as_uuid())
                    .bind(cap)
                    .bind(id)
                    .execute(&mut **tx)
                    .await?;
                    tracing::warn!(intent = %id, cap, "desk sell capped at the venue's shares");
                }
            }
            OrderState::Submitting
        } else if event_type == CANCEL {
            // R-D 4: the one cancel of an entry the venue never showed, past its expiry and the
            // grace period, goes out by client order id and leaves the order's fate unknown: the
            // next lookup that still finds nothing ends it.
            if state == OrderState::SubmissionUnknown
                && unknown_entry_cancel_due(tx, &intent).await?
            {
                OrderState::SubmissionUnknown
            } else {
                // Cancelling an order of unknown fate would hide that fate: look it up first.
                if matches!(
                    state,
                    OrderState::Submitting | OrderState::SubmissionUnknown
                ) || unresolved_break(tx, id).await?
                {
                    continue;
                }
                OrderState::CancelPending
            }
        } else if event_type == REPLACE {
            match state {
                OrderState::ReplacePending => {
                    let target = replace_target(tx, id).await?;
                    resize = target.map(|(desired, _)| desired);
                    // V-3: never more than the venue holds for this stop once the comparison
                    // has confirmed the venue is short of the books. The cap counts the shares
                    // the venue holds now: the stop's own fills already left it (FIX3 C).
                    if intent.view.side == Side::Sell {
                        if let (Some((desired, held)), Some(run)) = (target, intent.run) {
                            if let Some(cap) = venue_stop_target(
                                tx,
                                account,
                                &intent.instrument,
                                run,
                                held,
                                desired,
                            )
                            .await?
                            {
                                resize = Some(desired.min(cap));
                            }
                        }
                    }
                    // A1: growing a stop is a new sell order: it waits while the entry works.
                    if let (Some(qty), Some(run), true) =
                        (resize, intent.run, intent.gateway != "simulator")
                    {
                        let confirmed: i64 = sqlx::query_scalar(
                            "SELECT confirmed_protective_qty FROM desk.position_episode
                              WHERE tenant_id = desk.current_tenant() AND run_id = $1",
                        )
                        .bind(run.as_uuid())
                        .fetch_optional(&mut **tx)
                        .await?
                        .unwrap_or(0);
                        if qty > confirmed
                            && (entry_working(&positions::live_orders(tx, run).await?)
                                || other_buy_working(tx, &intent, run).await?)
                        {
                            continue;
                        }
                    }
                    if resize.is_some_and(|qty| qty <= 0) {
                        // Nothing is left to protect: the supervisor cancels the stop.
                        publish(tx, id, &event_type).await?;
                        let mut view = intent.view.clone();
                        view.state = working(view.filled_qty);
                        save_view(tx, &view).await?;
                        continue;
                    }
                    OrderState::ReplacePending
                }
                OrderState::Submitting | OrderState::SubmissionUnknown => continue,
                _ => {
                    publish(tx, id, &event_type).await?;
                    continue;
                }
            }
        } else {
            continue;
        };
        let send_qty = resize.map(|qty| intent.view.filled_qty + qty);
        return claim_row(
            tx,
            tenant,
            account,
            worker,
            epoch,
            &intent,
            &event_type,
            next,
            send_qty,
        )
        .await
        .map(Some);
    }
    Ok(None)
}

/// `(desired, held)`: the shares a stop should still cover (held and not already being sold) and
/// the shares held. `None` without a position.
async fn replace_target(tx: &mut Tx<'_>, intent: Uuid) -> Result<Option<(i64, i64)>, StorageError> {
    Ok(sqlx::query_as(
        "SELECT e.desired_protective_qty, e.held_qty FROM desk.order_intent i
           JOIN desk.position_episode e ON e.tenant_id = i.tenant_id AND e.run_id = i.run_id
          WHERE i.tenant_id = desk.current_tenant() AND i.intent_id = $1",
    )
    .bind(intent)
    .fetch_optional(&mut **tx)
    .await?)
}

#[allow(clippy::too_many_arguments)]
async fn claim_row(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    worker: &str,
    epoch: i64,
    intent: &Intent,
    event_type: &str,
    next: OrderState,
    send_qty: Option<i64>,
) -> Result<ClaimedIntent, StorageError> {
    let attempt_no: i32 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(attempt_no), 0) + 1 FROM desk.dispatch_attempt
          WHERE tenant_id = $1 AND intent_id = $2 AND event_type = $3",
    )
    .bind(tenant.as_uuid())
    .bind(intent.id)
    .bind(event_type)
    .fetch_one(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO desk.dispatch_attempt
           (tenant_id, account_id, environment, intent_id, event_type, attempt_no, worker_id,
            writer_epoch, client_order_id, outcome)
         VALUES ($1,$2,$3::desk.environment,$4,$5,$6,$7,$8,$9,'in_flight')",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .bind(intent.env.as_str())
    .bind(intent.id)
    .bind(event_type)
    .bind(attempt_no)
    .bind(worker)
    .bind(epoch)
    .bind(&intent.client_order_id)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE desk.outbox SET lease_owner = $4, lease_epoch = $5, attempts = attempts + 1,
                lease_expires_at = clock_timestamp() + make_interval(secs => $6)
          WHERE tenant_id = $1 AND intent_id = $2 AND event_type = $3",
    )
    .bind(tenant.as_uuid())
    .bind(intent.id)
    .bind(event_type)
    .bind(worker)
    .bind(epoch)
    .bind(LEASE_SECS)
    .execute(&mut **tx)
    .await?;
    if let Some(qty) = send_qty {
        // From here the venue may work a larger quantity, and fill it before it answers. A
        // smaller one counts only once acknowledged.
        sqlx::query(
            "UPDATE desk.order_intent SET quantity = GREATEST(quantity, $3),
                    leaves_qty = GREATEST(quantity, $3) - filled_qty
              WHERE tenant_id = $1 AND intent_id = $2",
        )
        .bind(tenant.as_uuid())
        .bind(intent.id)
        .bind(qty)
        .execute(&mut **tx)
        .await?;
    }
    let row = sqlx::query(
        "SELECT quantity, order_type, limit_usd, stop_usd, time_in_force FROM desk.order_intent
          WHERE tenant_id = $1 AND intent_id = $2",
    )
    .bind(tenant.as_uuid())
    .bind(intent.id)
    .fetch_one(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE desk.order_intent SET state = $3, updated_at = now()
          WHERE tenant_id = $1 AND intent_id = $2",
    )
    .bind(tenant.as_uuid())
    .bind(intent.id)
    .bind(next.as_str())
    .execute(&mut **tx)
    .await?;
    let (event, verb) = if event_type == CANCEL {
        (EventType::OrderCancelRequested, "Cancel requested.")
    } else {
        (EventType::OrderSubmitted, "Command sent to the broker.")
    };
    trace(
        tx,
        tenant,
        intent,
        event,
        format!("claim:{}:{event_type}:{attempt_no}", intent.id),
        verb,
        json!({ "command": event_type, "attempt_no": attempt_no }),
    )
    .await?;
    let price = |name: &str| row.try_get::<Option<Decimal>, _>(name);
    Ok(ClaimedIntent {
        intent_id: IntentId::from_uuid(intent.id),
        account_id: account,
        environment: intent.env,
        run_id: intent.run,
        event_type: event_type.into(),
        attempt_no,
        writer_epoch: epoch,
        gateway: intent.gateway.parse()?,
        broker_order_id: intent.view.broker_order_id.clone(),
        prior_state: intent.view.state,
        kind: intent.kind.clone(),
        request: OrderRequest {
            client_order_id: intent.client_order_id.clone(),
            instrument_id: intent.instrument.clone(),
            symbol: intent
                .instrument
                .rsplit(':')
                .next()
                .unwrap_or_default()
                .into(),
            side: intent.view.side,
            qty: match send_qty {
                Some(qty) => qty,
                None => row.try_get("quantity")?,
            },
            // A stop that carries a limit price is the venue's stop-limit order.
            order_type: match (row.try_get::<String, _>("order_type")?, price("limit_usd")?) {
                (kind, Some(_)) if kind == "stop" => "stop_limit".into(),
                (kind, _) => kind,
            },
            limit_price: price("limit_usd")?,
            stop_price: price("stop_usd")?,
            time_in_force: row.try_get("time_in_force")?,
            role: match (intent.kind.as_str(), intent.view.side) {
                ("protective", _) => SimOrderRole::Protective,
                (_, Side::Buy) => SimOrderRole::Entry,
                (_, Side::Sell) => SimOrderRole::Exit,
            },
        },
    })
}

#[allow(clippy::too_many_arguments)]
async fn finish_attempt(
    tx: &mut Tx<'_>,
    claimed: &ClaimedIntent,
    outcome: &str,
    native_order_id: Option<&str>,
    native_status: Option<&str>,
    digest: Option<&str>,
) -> Result<bool, StorageError> {
    Ok(sqlx::query(
        "UPDATE desk.dispatch_attempt SET outcome = $4, native_order_id = $5, native_status = $6,
                response_digest = $7, completed_at = clock_timestamp()
          WHERE tenant_id = desk.current_tenant() AND intent_id = $1 AND event_type = $2
            AND attempt_no = $3 AND outcome = 'in_flight'",
    )
    .bind(claimed.intent_id.as_uuid())
    .bind(&claimed.event_type)
    .bind(claimed.attempt_no)
    .bind(outcome)
    .bind(native_order_id)
    .bind(native_status)
    .bind(digest)
    .execute(&mut **tx)
    .await?
    .rows_affected()
        == 1)
}

async fn set_native_status(
    tx: &mut Tx<'_>,
    intent: Uuid,
    status: &str,
) -> Result<(), StorageError> {
    sqlx::query(
        "UPDATE desk.order_intent SET native_status = $2
          WHERE tenant_id = desk.current_tenant() AND intent_id = $1",
    )
    .bind(intent)
    .bind(status)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Returns a claimed command to the queue and clears the lease. With `backoff` (a transient venue
/// error) the command may not be claimed again for `min(2^attempts, 60)` seconds. The order gets
/// its earlier state back (unless a venue report has moved it since), except that a cancel or
/// replace that is backing off stays pending: it is still wanted, and no second command may be
/// queued on the order meanwhile.
async fn give_back(
    tx: &mut Tx<'_>,
    claimed: &ClaimedIntent,
    backoff: bool,
) -> Result<(), StorageError> {
    let id = claimed.intent_id.as_uuid();
    let claimed_as = match claimed.event_type.as_str() {
        CANCEL => OrderState::CancelPending,
        REPLACE => OrderState::ReplacePending,
        _ => OrderState::Submitting,
    };
    sqlx::query(
        "UPDATE desk.outbox SET lease_owner = NULL, lease_epoch = NULL,
                lease_expires_at = CASE WHEN $3 THEN clock_timestamp()
                    + make_interval(secs => LEAST(power(2::float8, LEAST(attempts, 6)), 60)) END
          WHERE tenant_id = desk.current_tenant() AND intent_id = $1 AND event_type = $2",
    )
    .bind(id)
    .bind(&claimed.event_type)
    .bind(backoff)
    .execute(&mut **tx)
    .await?;
    if backoff && claimed_as != OrderState::Submitting {
        return Ok(());
    }
    sqlx::query(
        "UPDATE desk.order_intent SET state = $2, updated_at = now()
          WHERE tenant_id = desk.current_tenant() AND intent_id = $1 AND state = $3",
    )
    .bind(id)
    .bind(claimed.prior_state.as_str())
    .bind(claimed_as.as_str())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn refuse_tx(
    tx: &mut Tx<'_>,
    claimed: &ClaimedIntent,
    status: &str,
) -> Result<(), StorageError> {
    if finish_attempt(tx, claimed, "rejected", None, Some(status), None).await? {
        give_back(tx, claimed, false).await?;
    }
    Ok(())
}

/// Records that a claimed command was refused here and nothing was sent to a venue. `status` is
/// a `local:*` class (SC-1). The command stays queued.
pub async fn refuse_locally(
    pool: &PgPool,
    tenant: TenantId,
    claimed: &ClaimedIntent,
    status: &str,
) -> Result<(), StorageError> {
    let claimed = claimed.clone();
    let status = status.to_owned();
    tx::with_retry(pool, tenant, move |tx| {
        let claimed = claimed.clone();
        let status = status.clone();
        async move {
            lease::check(tx, claimed.account_id, claimed.writer_epoch).await?;
            refuse_tx(tx, &claimed, &status).await
        }
        .boxed()
    })
    .await
}

pub async fn recheck(
    pool: &PgPool,
    tenant: TenantId,
    claimed: &ClaimedIntent,
) -> Result<Recheck, StorageError> {
    let claimed = claimed.clone();
    tx::with_retry(pool, tenant, move |tx| {
        let claimed = claimed.clone();
        async move { recheck_tx(tx, tenant, &claimed).await }.boxed()
    })
    .await
}

async fn recheck_tx(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    claimed: &ClaimedIntent,
) -> Result<Recheck, StorageError> {
    let account = claimed.account_id;
    lease::check(tx, account, claimed.writer_epoch).await?;
    let id = claimed.intent_id.as_uuid();
    let intent = load_intent(tx, account, Some(id), None)
        .await?
        .ok_or(StorageError::NotFound("order"))?;
    let acct = load_account(tx, account).await?;
    let submit = claimed.event_type.ends_with(".ready");
    if submit && intent.kind == "entry" {
        let (expired, revoked): (bool, bool) = sqlx::query_as(
            "SELECT i.expires_at <= clock_timestamp(),
                    COALESCE(m.active_revision IS DISTINCT FROM
                             COALESCE(d.mandate_revision, r.mandate_revision), false)
               FROM desk.order_intent i
               LEFT JOIN desk.workflow_run r ON r.tenant_id = i.tenant_id AND r.run_id = i.run_id
               LEFT JOIN desk.decision d
                 ON d.tenant_id = i.tenant_id AND d.decision_id = i.decision_id
               LEFT JOIN desk.mandate m ON m.tenant_id = r.tenant_id AND m.mandate_id = r.mandate_id
              WHERE i.tenant_id = $1 AND i.intent_id = $2",
        )
        .bind(tenant.as_uuid())
        .bind(id)
        .fetch_one(&mut **tx)
        .await?;
        if expired || revoked {
            let (reason, event, result) = if expired {
                (
                    "expired_before_dispatch",
                    OrderEvent::Expired,
                    Recheck::Expired,
                )
            } else {
                (
                    "mandate_revoked",
                    OrderEvent::Rejected {
                        reason: "mandate revoked".into(),
                    },
                    Recheck::Revoked,
                )
            };
            finish_attempt(tx, claimed, "rejected", None, Some(reason), None).await?;
            publish(tx, id, &claimed.event_type).await?;
            set_native_status(tx, id, reason).await?;
            trace(
                tx,
                tenant,
                &intent,
                EventType::OrderRejected,
                format!("order.rejected:{id}"),
                "The entry was not sent; its reservation was released.",
                json!({ "reason": reason }),
            )
            .await?;
            // The claim moved the order to `submitting`; either disposition ends it unsent.
            let view = applied(&intent.view, &event);
            settle_order(tx, tenant, account, &intent, &view).await?;
            // A revoked entry was withdrawn, not missed: only an expiry is recorded.
            if result == Recheck::Expired {
                // A record, not a gate: its failure must not undo the disposal (the entry would
                // stay `submitting` with its cash reserved). A serialization failure still retries.
                sqlx::query("SAVEPOINT missed_record")
                    .execute(&mut **tx)
                    .await?;
                match record_missed(tx, tenant, claimed, &intent).await {
                    Ok(()) => {
                        sqlx::query("RELEASE SAVEPOINT missed_record")
                            .execute(&mut **tx)
                            .await?;
                    }
                    Err(e @ StorageError::Retryable(_)) => return Err(e),
                    Err(e) => {
                        sqlx::query("ROLLBACK TO SAVEPOINT missed_record")
                            .execute(&mut **tx)
                            .await?;
                        tracing::warn!(intent = %intent.id, error = %e, "missed-opportunity record skipped");
                    }
                }
            }
            return Ok(result);
        }
    }
    let blocked = if submit && intent.kind == "entry" {
        entry_blocked(tx, &acct, account, &intent).await?
    } else {
        !acct.egress
    };
    if blocked {
        refuse_tx(tx, claimed, "local:held").await?;
        return Ok(Recheck::Held);
    }
    Ok(Recheck::Proceed)
}

/// The acknowledgement of an entry is a tape event; so is the run becoming `Accepted`.
async fn entry_acknowledged(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    intent: &Intent,
) -> Result<(), StorageError> {
    let Some(run) = run_of(tx, intent).await? else {
        return Ok(());
    };
    if matches!(run.status, RunStatus::Researching | RunStatus::ReviewReady) {
        positions::set_status(tx, run.run, RunStatus::Accepted).await?;
    }
    let display = positions::tape(
        &run,
        "order.acknowledged",
        run.bar,
        &[("qty", intent.view.quantity.to_string())],
        0,
        Decimal::ZERO,
    )?;
    positions::emit(
        tx,
        tenant,
        &run,
        Fact {
            producer: "account.gateway",
            key: format!("order.acknowledged:{}", intent.id),
            event_type: EventType::OrderAcknowledged,
            at: run.now(),
            decision: intent.decision,
            summary: display.detail.clone(),
            payload: json!({ "intent_id": intent.id, "kind": intent.kind,
                             "quantity": intent.view.quantity }),
            display: Some(display),
        },
    )
    .await
}

/// Follow-up of an accepted order: tape for entries, confirmed coverage for stops.
async fn acknowledged(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    intent: &Intent,
    view: &OrderView,
    key: String,
) -> Result<(), StorageError> {
    if intent.kind == "entry" {
        return entry_acknowledged(tx, tenant, intent).await;
    }
    trace(
        tx,
        tenant,
        intent,
        EventType::OrderAcknowledged,
        format!("order.acknowledged:{}", intent.id),
        "The broker acknowledged the order.",
        json!({}),
    )
    .await?;
    if intent.kind == "protective" {
        if let Some(run) = run_of(tx, intent).await? {
            positions::confirm_protection(tx, tenant, &run, key, view.leaves_qty).await?;
        }
    }
    Ok(())
}

async fn unknown_break(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    intent: &Intent,
    command: &str,
    reason: &str,
) -> Result<(), StorageError> {
    tracing::error!(page = "execution", intent = %intent.id, command, reason, "broker write outcome unknown");
    positions::open_break(
        tx,
        tenant,
        account,
        intent.env,
        "unknown_submission",
        "critical",
        &intent.id.to_string(),
        json!({ "intent_id": intent.id, "command": command, "reason": reason }),
    )
    .await?;
    trace(
        tx,
        tenant,
        intent,
        EventType::OrderUnknown,
        format!("order.unknown:{}:{command}", intent.id),
        "The broker outcome is unknown; the reservation is held until it is reconciled.",
        json!({ "command": command }),
    )
    .await
}

/// Records the venue's answer to a claimed command.
pub async fn record_outcome(
    pool: &PgPool,
    tenant: TenantId,
    claimed: &ClaimedIntent,
    outcome: &brokers::CommandOutcome,
) -> Result<(), StorageError> {
    let claimed = claimed.clone();
    let outcome = outcome.clone();
    tx::with_retry(pool, tenant, move |tx| {
        let claimed = claimed.clone();
        let outcome = outcome.clone();
        async move { record_tx(tx, tenant, &claimed, &outcome).await }.boxed()
    })
    .await
}

/// The `native_status` code stored for a venue refusal. The two live-arm refusals have explicit
/// codes (never the Display text, which carries the venue's message): `positions.rs` matches
/// `native_status LIKE '%wash_trade%'`.
pub const WASH_TRADE_CODE: &str = "wash_trade";
pub const INSUFFICIENT_QTY_CODE: &str = "insufficient_qty";

fn error_code(error: &BrokerError) -> String {
    match error {
        BrokerError::Rejected { code, .. } => code.clone(),
        BrokerError::WashTrade { .. } => WASH_TRADE_CODE.to_owned(),
        BrokerError::InsufficientQty { .. } => INSUFFICIENT_QTY_CODE.to_owned(),
        other => other.to_string(),
    }
}

/// SC-1 class of an error after which the same command may be sent again.
fn transient_class(error: &BrokerError) -> Option<&'static str> {
    match error {
        BrokerError::Throttled { .. } => Some("transient:throttled"),
        BrokerError::AuthExpired => Some("transient:auth_expired"),
        BrokerError::RetryableRead(_) => Some("transient:retryable"),
        _ => None,
    }
}

/// Whether this transient rejection of an entry submission is the last one it gets. Cancels,
/// protective and exit commands retry without limit.
async fn exhausts_entry(tx: &mut Tx<'_>, claimed: &ClaimedIntent) -> Result<bool, StorageError> {
    if claimed.event_type != "entry.ready" {
        return Ok(false);
    }
    let earlier: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM desk.dispatch_attempt
          WHERE tenant_id = desk.current_tenant() AND intent_id = $1 AND event_type = $2
            AND attempt_no < $3 AND native_status LIKE 'transient:%'",
    )
    .bind(claimed.intent_id.as_uuid())
    .bind(&claimed.event_type)
    .bind(claimed.attempt_no)
    .fetch_one(&mut **tx)
    .await?;
    Ok(earlier + 1 >= ENTRY_TRANSIENT_CAP)
}

async fn record_tx(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    claimed: &ClaimedIntent,
    outcome: &CommandOutcome,
) -> Result<(), StorageError> {
    let account = claimed.account_id;
    lease::check(tx, account, claimed.writer_epoch).await?;
    let id = claimed.intent_id.as_uuid();
    let intent = load_intent(tx, account, Some(id), None)
        .await?
        .ok_or(StorageError::NotFound("order"))?;
    let command = claimed.event_type.as_str();
    let mut exhausted = false;
    if let CommandOutcome::Rejected {
        error,
        response_digest,
    } = outcome
    {
        if let Some(class) = transient_class(error) {
            exhausted = exhausts_entry(tx, claimed).await?;
            if !exhausted {
                let digest = response_digest.as_deref();
                if finish_attempt(tx, claimed, "rejected", None, Some(class), digest).await? {
                    tracing::warn!(intent = %id, command, class, "transient venue error; will retry");
                    give_back(tx, claimed, true).await?;
                }
                return Ok(());
            }
        }
    }
    let rejection = |error: &BrokerError| {
        if exhausted {
            EXHAUSTED.to_owned()
        } else {
            error_code(error)
        }
    };
    let fresh = match outcome {
        CommandOutcome::Accepted {
            broker_order_id,
            native_status,
            response_digest,
        } => {
            finish_attempt(
                tx,
                claimed,
                "accepted",
                Some(broker_order_id),
                Some(native_status),
                Some(response_digest),
            )
            .await?
        }
        CommandOutcome::Rejected {
            error,
            response_digest,
        } => {
            finish_attempt(
                tx,
                claimed,
                "rejected",
                None,
                Some(&rejection(error)),
                response_digest.as_deref(),
            )
            .await?
        }
        CommandOutcome::Unknown {
            response_digest, ..
        } => {
            finish_attempt(
                tx,
                claimed,
                "unknown",
                None,
                None,
                response_digest.as_deref(),
            )
            .await?
        }
    };
    // Already recorded, or abandoned as unknown: the reconciler owns it now.
    if !fresh {
        return Ok(());
    }
    publish(tx, id, command).await?;
    let key = format!("protection.updated:{id}:{command}:{}", claimed.attempt_no);
    let live = positions::is_live(intent.view.state.as_str());
    match outcome {
        CommandOutcome::Accepted {
            broker_order_id,
            native_status,
            ..
        } => {
            set_native_status(tx, id, native_status).await?;
            if command == CANCEL && live && pending_request(native_status) {
                // The venue took the request (Alpaca: 204). The order may still fill until the
                // venue reports it canceled (trade update or lookup): the reservation and the
                // stop's coverage stay, and exits stay frozen behind the pending cancel (R2-2).
                tracing::info!(intent = %id, native_status, "cancel accepted; awaiting the venue's confirmation");
            } else if command == REPLACE && live && pending_request(native_status) {
                // A replace is a new venue order; later commands go to its id (R2-1). The venue
                // confirms it with its `replaced` report (or a lookup): until then coverage keeps
                // its confirmed size and exits stay frozen behind the pending replace (R2-10).
                set_broker_order_id(tx, id, broker_order_id).await?;
            } else if command == CANCEL {
                if live {
                    let view = applied(&intent.view, &OrderEvent::Canceled);
                    trace(
                        tx,
                        tenant,
                        &intent,
                        EventType::OrderCanceled,
                        format!("order.canceled:{id}"),
                        "The broker canceled the order.",
                        json!({ "filled_qty": view.filled_qty }),
                    )
                    .await?;
                    settle_order(tx, tenant, account, &intent, &view).await?;
                }
            } else if command == REPLACE {
                if live {
                    set_broker_order_id(tx, id, broker_order_id).await?;
                    let mut view = intent.view.clone();
                    set_quantity(tx, &mut view, claimed.request.qty).await?;
                    if view.leaves_qty == 0 {
                        view.state = OrderState::Filled;
                        settle_order(tx, tenant, account, &intent, &view).await?;
                    } else {
                        view.state = working(view.filled_qty);
                        save_view(tx, &view).await?;
                        if let Some(run) = run_of(tx, &intent).await? {
                            positions::confirm_protection(tx, tenant, &run, key, view.leaves_qty)
                                .await?;
                        }
                    }
                }
            } else {
                let view = applied(
                    &intent.view,
                    &OrderEvent::Acknowledged {
                        broker_order_id: broker_order_id.clone(),
                    },
                );
                save_view(tx, &view).await?;
                acknowledged(tx, tenant, &intent, &view, key).await?;
            }
        }
        CommandOutcome::Rejected { error, .. } => {
            let reason = rejection(error);
            if command == CANCEL {
                set_native_status(tx, id, &format!("cancel_rejected:{reason}")).await?;
                if live {
                    let view = applied(&intent.view, &OrderEvent::CancelRejected { reason });
                    save_view(tx, &view).await?;
                }
            } else if command == REPLACE {
                // The venue still works the old quantity. A refused reduction never changed the
                // row; a refused increase goes back to what the venue has confirmed.
                if claimed.request.qty >= intent.view.quantity {
                    sqlx::query(
                        "UPDATE desk.order_intent i SET
                                quantity = GREATEST(1, i.filled_qty + e.confirmed_protective_qty),
                                leaves_qty = e.confirmed_protective_qty, state = $3, updated_at = now()
                           FROM desk.position_episode e
                          WHERE i.tenant_id = $1 AND i.intent_id = $2 AND e.tenant_id = i.tenant_id
                            AND e.run_id = i.run_id AND i.state = 'replace_pending'",
                    )
                    .bind(tenant.as_uuid())
                    .bind(id)
                    .bind(working(intent.view.filled_qty).as_str())
                    .execute(&mut **tx)
                    .await?;
                } else if intent.view.state == OrderState::ReplacePending {
                    let mut view = intent.view.clone();
                    view.state = working(view.filled_qty);
                    save_view(tx, &view).await?;
                }
                // A refused shrink leaves the stop covering more than needed, never less.
                if claimed.request.qty >= intent.view.quantity {
                    if let Some(run) = run_of(tx, &intent).await? {
                        positions::uncovered(tx, tenant, &run, format!("uncovered:{key}"), &reason)
                            .await?;
                    }
                }
            } else if live {
                trace(
                    tx,
                    tenant,
                    &intent,
                    EventType::OrderRejected,
                    format!("order.rejected:{id}"),
                    "The broker rejected the order.",
                    json!({ "reason": reason }),
                )
                .await?;
                set_native_status(tx, id, &reason).await?;
                let view = applied(
                    &intent.view,
                    &OrderEvent::Rejected {
                        reason: reason.clone(),
                    },
                );
                settle_order(tx, tenant, account, &intent, &view).await?;
                if intent.kind == "protective" {
                    if let Some(run) = run_of(tx, &intent).await? {
                        positions::uncovered(tx, tenant, &run, format!("uncovered:{key}"), &reason)
                            .await?;
                    }
                } else if intent.kind != "entry" {
                    tracing::error!(page = "execution", intent = %id, %reason, "reducing order rejected");
                }
            }
        }
        CommandOutcome::Unknown { reason, .. } => {
            if command.ends_with(".ready") {
                // A fill or a venue id that arrived first already proves the venue has the order.
                let proven = intent.view.broker_order_id.is_some() || intent.view.filled_qty > 0;
                if !proven && live {
                    if intent.view.state == OrderState::Submitting {
                        let view = applied(&intent.view, &OrderEvent::SendTimedOut);
                        save_view(tx, &view).await?;
                    }
                    unknown_break(tx, tenant, account, &intent, command, reason).await?;
                }
            } else if live {
                unknown_break(tx, tenant, account, &intent, command, reason).await?;
            }
        }
    }
    Ok(())
}

/// Whether an accepted cancel or replace is only a request the venue took and still has to
/// confirm: the adapter says so with `pending_cancel` / `pending_replace` (Alpaca: a cancel's
/// 204, a replace's new order). Any other status (the simulator's `canceled` / `replaced`) means
/// the venue has done it.
pub fn pending_request(native_status: &str) -> bool {
    matches!(native_status, "pending_cancel" | "pending_replace")
}

/// The venue's current id of the order. Replaces the stored one: after a replace the venue works
/// the order under a new id (R2-1). `save_view` only fills an empty id.
async fn set_broker_order_id(
    tx: &mut Tx<'_>,
    intent: Uuid,
    broker_order_id: &str,
) -> Result<(), StorageError> {
    sqlx::query(
        "UPDATE desk.order_intent SET broker_order_id = $2
          WHERE tenant_id = desk.current_tenant() AND intent_id = $1",
    )
    .bind(intent)
    .bind(broker_order_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Takes the stop trigger and (for a stop-limit) the limit a venue reports for the order. A
/// venue that reports none (the simulator) changes nothing.
async fn set_venue_prices(
    tx: &mut Tx<'_>,
    intent: Uuid,
    order: &BrokerOrder,
) -> Result<(), StorageError> {
    let Some(stop) = order.stop_price.filter(|p| *p > Decimal::ZERO) else {
        return Ok(());
    };
    sqlx::query(
        "UPDATE desk.order_intent SET stop_usd = $2,
                limit_usd = CASE WHEN limit_usd IS NOT NULL AND $3::numeric > 0
                                 THEN $3::numeric ELSE limit_usd END
          WHERE tenant_id = desk.current_tenant() AND intent_id = $1 AND order_type = 'stop'",
    )
    .bind(intent)
    .bind(stop)
    .bind(order.limit_price)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Takes the venue's total quantity for a replaced order, never below what has filled.
async fn set_quantity(tx: &mut Tx<'_>, view: &mut OrderView, qty: i64) -> Result<(), StorageError> {
    view.quantity = qty.max(view.filled_qty);
    view.leaves_qty = view.quantity - view.filled_qty;
    // One statement: filled + leaves may never exceed the quantity.
    sqlx::query(
        "UPDATE desk.order_intent SET quantity = $2, leaves_qty = $3
          WHERE tenant_id = desk.current_tenant() AND intent_id = $1",
    )
    .bind(view.intent_id.as_uuid())
    .bind(view.quantity)
    .bind(view.leaves_qty)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

fn working(filled: i64) -> OrderState {
    if filled > 0 {
        OrderState::PartiallyFilled
    } else {
        OrderState::Acknowledged
    }
}

/// Commands left in flight by a writer at or before `epoch` become unknown (restart, shutdown).
pub async fn abandon_in_flight(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    epoch: i64,
) -> Result<usize, StorageError> {
    tx::with_retry(pool, tenant, move |tx| {
        async move {
            let rows: Vec<(Uuid, String, i32)> = sqlx::query_as(
                "SELECT intent_id, event_type, attempt_no FROM desk.dispatch_attempt
                  WHERE tenant_id = $1 AND account_id = $2 AND outcome = 'in_flight'
                    AND writer_epoch <= $3 ORDER BY started_at FOR UPDATE",
            )
            .bind(tenant.as_uuid())
            .bind(account.as_uuid())
            .bind(epoch)
            .fetch_all(&mut **tx)
            .await?;
            abandon_rows(tx, tenant, account, &rows, "writer stopped").await?;
            Ok(rows.len())
        }
        .boxed()
    })
    .await
}

/// R-D 3: commands of the current writer that have been in flight for longer than `older_than`
/// become unknown, as at a restart. Recording the venue's answer can fail after the call went out
/// (a database error, a dropped connection); the attempt would then stay `in_flight` and the
/// order `submitting` until the next restart. `older_than` is the send deadline plus a margin; the
/// worker calls this from its periodic sweep (the reconciler tick) with the current epoch. A late
/// answer that still arrives finds the attempt no longer in flight and is ignored (the reconciler
/// owns the order then).
pub async fn abandon_stale_in_flight(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    epoch: i64,
    older_than: std::time::Duration,
) -> Result<usize, StorageError> {
    let secs = older_than.as_secs_f64();
    tx::with_retry(pool, tenant, move |tx| {
        async move {
            let rows: Vec<(Uuid, String, i32)> = sqlx::query_as(
                "SELECT intent_id, event_type, attempt_no FROM desk.dispatch_attempt
                  WHERE tenant_id = $1 AND account_id = $2 AND outcome = 'in_flight'
                    AND writer_epoch = $3
                    AND started_at <= clock_timestamp() - make_interval(secs => $4)
                  ORDER BY started_at FOR UPDATE",
            )
            .bind(tenant.as_uuid())
            .bind(account.as_uuid())
            .bind(epoch)
            .bind(secs)
            .fetch_all(&mut **tx)
            .await?;
            abandon_rows(tx, tenant, account, &rows, "no outcome recorded").await?;
            Ok(rows.len())
        }
        .boxed()
    })
    .await
}

async fn abandon_rows(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    rows: &[(Uuid, String, i32)],
    reason: &str,
) -> Result<(), StorageError> {
    for (id, command, attempt) in rows {
        sqlx::query(
            "UPDATE desk.dispatch_attempt SET outcome = 'unknown',
                    completed_at = clock_timestamp()
              WHERE tenant_id = $1 AND intent_id = $2 AND event_type = $3
                AND attempt_no = $4",
        )
        .bind(tenant.as_uuid())
        .bind(id)
        .bind(command)
        .bind(attempt)
        .execute(&mut **tx)
        .await?;
        publish(tx, *id, command).await?;
        let Some(intent) = load_intent(tx, account, Some(*id), None).await? else {
            continue;
        };
        if !positions::is_live(intent.view.state.as_str()) {
            continue;
        }
        if intent.view.state == OrderState::Submitting {
            let view = applied(&intent.view, &OrderEvent::SendTimedOut);
            save_view(tx, &view).await?;
        }
        unknown_break(tx, tenant, account, &intent, command, reason).await?;
    }
    Ok(())
}

/// Orders with an unresolved broker outcome.
pub async fn unresolved(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
) -> Result<Vec<Unresolved>, StorageError> {
    let mut tx = tx::scoped_read(pool, tenant).await?;
    let rows: Vec<(Uuid, Option<Uuid>, String)> = sqlx::query_as(
        "SELECT i.intent_id, i.run_id, i.client_order_id FROM desk.order_intent i
          WHERE i.tenant_id = $1 AND i.account_id = $2
            AND (i.state = 'submission_unknown' OR EXISTS (
                 SELECT 1 FROM desk.reconciliation_break b
                  WHERE b.tenant_id = i.tenant_id AND b.account_id = i.account_id
                    AND b.status = 'open' AND b.kind = 'unknown_submission'
                    AND b.details->>'ref' = i.intent_id::text))
          ORDER BY i.created_at, i.intent_id",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(|(intent, run, client_order_id)| Unresolved {
            intent_id: IntentId::from_uuid(intent),
            run_id: run.map(RunId::from_uuid),
            client_order_id,
        })
        .collect())
}

/// Orders the books still consider working at the venue.
pub async fn working_orders(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
) -> Result<Vec<Unresolved>, StorageError> {
    let mut tx = tx::scoped_read(pool, tenant).await?;
    let rows: Vec<(Uuid, Option<Uuid>, String)> = sqlx::query_as(
        "SELECT intent_id, run_id, client_order_id FROM desk.order_intent
          WHERE tenant_id = $1 AND account_id = $2
            AND state IN ('acknowledged','partially_filled','cancel_pending','replace_pending')
          ORDER BY created_at, intent_id",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(|(intent, run, client_order_id)| Unresolved {
            intent_id: IntentId::from_uuid(intent),
            run_id: run.map(RunId::from_uuid),
            client_order_id,
        })
        .collect())
}

/// Applies the answer of a venue lookup (`found`) to an unresolved order.
pub async fn apply_lookup(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    intent: IntentId,
    found: Option<&BrokerOrder>,
    idempotent_client_order_id: bool,
    epoch: i64,
) -> Result<Resolution, StorageError> {
    let found = found.cloned();
    tx::with_retry(pool, tenant, move |tx| {
        let found = found.clone();
        async move {
            lease::check(tx, account, epoch).await?;
            lookup_tx(
                tx,
                tenant,
                account,
                intent.as_uuid(),
                found.as_ref(),
                idempotent_client_order_id,
                epoch,
            )
            .await
        }
        .boxed()
    })
    .await
}

async fn lookup_tx(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    id: Uuid,
    found: Option<&BrokerOrder>,
    idempotent: bool,
    epoch: i64,
) -> Result<Resolution, StorageError> {
    let intent = load_intent(tx, account, Some(id), None)
        .await?
        .ok_or(StorageError::NotFound("order"))?;
    let reference = id.to_string();
    let live = positions::is_live(intent.view.state.as_str());
    let Some(order) = found else {
        if !live {
            positions::resolve_break(
                tx,
                account,
                "unknown_submission",
                &reference,
                "order is final",
            )
            .await?;
            return Ok(Resolution::Resolved);
        }
        // R-D 4: an entry the venue has never shown, past its wall-clock expiry plus a grace
        // period, is over: it can no longer be sent (the recheck would expire it), so it ends as
        // not sent, its reservation is released and the break is resolved.
        if intent.kind == "entry"
            && intent.view.state == OrderState::SubmissionUnknown
            && intent.view.filled_qty == 0
            && intent.view.broker_order_id.is_none()
        {
            let lapsed: bool = sqlx::query_scalar(
                "SELECT expires_at + make_interval(secs => $3) <= clock_timestamp()
                   FROM desk.order_intent WHERE tenant_id = $1 AND intent_id = $2",
            )
            .bind(tenant.as_uuid())
            .bind(id)
            .bind(UNKNOWN_ENTRY_GRACE_SECS)
            .fetch_one(&mut **tx)
            .await?;
            if lapsed {
                // R-D 4: try to cancel it by client order id first (the venue may hold an order
                // it answered "not found" for); end it only on a lookup that still finds nothing
                // after that cancel went out.
                let (tried, any) = unknown_cancel_attempts(tx, id).await?;
                if !tried {
                    if !any {
                        positions::queue(tx, id, CANCEL).await?;
                    }
                    return Ok(Resolution::StillUnknown);
                }
                sqlx::query(
                    "UPDATE desk.outbox SET published_at = clock_timestamp()
                      WHERE tenant_id = $1 AND intent_id = $2 AND published_at IS NULL",
                )
                .bind(tenant.as_uuid())
                .bind(id)
                .execute(&mut **tx)
                .await?;
                set_native_status(tx, id, "expired_not_sent").await?;
                trace(
                    tx,
                    tenant,
                    &intent,
                    EventType::OrderRejected,
                    format!("order.rejected:{id}"),
                    "The entry was never found at the venue and has expired; its reservation was released.",
                    json!({ "reason": "expired_not_sent" }),
                )
                .await?;
                let view = applied(&intent.view, &OrderEvent::Expired);
                settle_order(tx, tenant, account, &intent, &view).await?;
                positions::resolve_break(
                    tx,
                    account,
                    "unknown_submission",
                    &reference,
                    "not found at the venue after the intent expired; ended as not sent",
                )
                .await?;
                return Ok(Resolution::Resolved);
            }
        }
        // A protective, exit or flatten order is sent again (R2-3): a duplicate is answered with
        // the venue's order, and leaving it unknown would freeze every sell of the run. An entry
        // at a real venue is not: a venue that is behind answers "not found" for an order it
        // holds, and a resent entry could outlive its expiry and release capital the venue still
        // uses. Its capital stays held until a lookup finds it. The simulator's lookups are
        // authoritative.
        let idempotent = idempotent && (intent.kind != "entry" || intent.gateway == "simulator");
        if !resend_allowed(&intent.view, idempotent) {
            return Ok(Resolution::StillUnknown);
        }
        sqlx::query(
            "UPDATE desk.order_intent SET state = 'ready', updated_at = now()
              WHERE tenant_id = $1 AND intent_id = $2",
        )
        .bind(tenant.as_uuid())
        .bind(id)
        .execute(&mut **tx)
        .await?;
        let command = match intent.kind.as_str() {
            "entry" => "entry.ready",
            "protective" => "protective.ready",
            "flatten" => "flatten.ready",
            _ => "exit.ready",
        };
        positions::queue(tx, id, command).await?;
        positions::resolve_break(
            tx,
            account,
            "unknown_submission",
            &reference,
            "not found at the venue; resending the same client order id",
        )
        .await?;
        return Ok(Resolution::Resend);
    };
    // R-D 1: the venue ended the order, but it filled more than the desk has booked. Ending it
    // now would release the reservation and make the run terminal before the late fill opens a
    // position nothing supervises. The order stays as it is (the venue knows it, so the id is
    // kept) until the fill sync has booked those shares; the next lookup ends it.
    if live
        && order.filled_qty > intent.view.filled_qty
        && matches!(
            order.status.as_str(),
            "canceled" | "expired" | "rejected" | "done_for_day"
        )
    {
        set_broker_order_id(tx, id, &order.broker_order_id).await?;
        // The venue's final word: the order no longer works there, so nothing of the run waits
        // behind it (`entry_working`); a fill that can never be booked must not freeze the
        // run's stop, exits and flatten for good.
        set_native_status(tx, id, &order.status).await?;
        return Ok(Resolution::StillUnknown);
    }
    positions::resolve_break(
        tx,
        account,
        "unknown_submission",
        &reference,
        &format!("resolved by lookup: {}", order.status),
    )
    .await?;
    sqlx::query(
        "UPDATE desk.outbox SET published_at = clock_timestamp()
          WHERE tenant_id = $1 AND intent_id = $2 AND published_at IS NULL
            AND event_type LIKE '%.ready'",
    )
    .bind(tenant.as_uuid())
    .bind(id)
    .execute(&mut **tx)
    .await?;
    if !live {
        return Ok(Resolution::Resolved);
    }
    // The newest order of the chain: later commands go to its id (R2-1).
    set_broker_order_id(tx, id, &order.broker_order_id).await?;
    let mut view = applied(
        &intent.view,
        &OrderEvent::LookupFound {
            broker_order_id: order.broker_order_id.clone(),
            status: order.status.clone(),
        },
    );
    // The venue has not finished the cancel or replace yet: nothing is settled (R2-2, R2-10).
    let still_pending = match view.state {
        OrderState::CancelPending => order.status == "pending_cancel",
        OrderState::ReplacePending => {
            matches!(order.status.as_str(), "pending_replace" | "pending_cancel")
        }
        _ => false,
    };
    if still_pending {
        save_view(tx, &view).await?;
        return Ok(Resolution::Resolved);
    }
    // The prices the venue works are the truth: after a refused replace the row goes back from
    // the raised trigger to the one the broker holds.
    if intent.kind == "protective" {
        set_venue_prices(tx, id, order).await?;
    }
    let was_replacing = view.state == OrderState::ReplacePending;
    if positions::is_live(view.state.as_str())
        && matches!(
            view.state,
            OrderState::CancelPending | OrderState::ReplacePending
        )
    {
        // The venue still works the order, so the cancel or replace did not take (or only the
        // replaced quantity did): the venue's quantity is the truth.
        if view.state == OrderState::ReplacePending && order.qty > 0 {
            set_quantity(tx, &mut view, order.qty).await?;
        }
        // R-D 5: the venue still works an order whose cancel had an unknown outcome (or was
        // abandoned): the cancel did not happen, and it is safe to send again.
        if view.state == OrderState::CancelPending && last_cancel_unknown(tx, id).await? {
            positions::queue(tx, id, CANCEL).await?;
        } else {
            view.state = working(view.filled_qty);
        }
    }
    let accepted = view.state != OrderState::Rejected;
    // A stop the venue rejected after accepting it (R2-14).
    let rejected_stop = intent.kind == "protective" && view.state == OrderState::Rejected;
    settle_order(tx, tenant, account, &intent, &view).await?;
    if accepted && positions::is_live(view.state.as_str()) || view.state == OrderState::Filled {
        let key = format!("protection.updated:{id}:lookup:{}", view.leaves_qty);
        acknowledged(tx, tenant, &intent, &view, key).await?;
    }
    if let Some(run) = run_of(tx, &intent).await? {
        if rejected_stop {
            venue_rejection(tx, &intent, &order.status, epoch).await?;
            let key = format!("uncovered:{id}:lookup:rejected");
            positions::uncovered(
                tx,
                tenant,
                &run,
                key,
                "rejected by the venue after acceptance",
            )
            .await?;
        } else if was_replacing && intent.kind == "protective" && accepted {
            // A replace that was to grow the stop and did not take leaves shares uncovered: the
            // venue works less than the claim asked for, and less than the position needs.
            let desired = replace_target(tx, id).await?.map(|(desired, _)| desired);
            let refused_growth = order.qty < intent.view.quantity;
            if refused_growth && desired.is_some_and(|d| view.leaves_qty < d) {
                let key = format!("uncovered:{id}:lookup:{}", view.leaves_qty);
                positions::uncovered(tx, tenant, &run, key, "the venue did not grow the stop")
                    .await?;
            }
        }
    }
    Ok(Resolution::Resolved)
}

/// `(tried, any)` for the cancel of an entry of unknown fate: whether a cancel attempt has gone
/// to the venue and been answered (a local or transient refusal does not count: it never
/// reached it), and whether any cancel attempt, in flight or not, exists.
async fn unknown_cancel_attempts(
    tx: &mut Tx<'_>,
    intent: Uuid,
) -> Result<(bool, bool), StorageError> {
    Ok(sqlx::query_as(
        "SELECT COALESCE(bool_or(outcome <> 'in_flight'
                    AND COALESCE(native_status, '') NOT LIKE 'transient:%'
                    AND COALESCE(native_status, '') NOT LIKE 'local:%'), false),
                count(*) > 0
           FROM desk.dispatch_attempt
          WHERE tenant_id = desk.current_tenant() AND intent_id = $1 AND event_type = $2",
    )
    .bind(intent)
    .bind(CANCEL)
    .fetch_one(&mut **tx)
    .await?)
}

/// R-D 4: an entry that was never shown by the venue, has no venue id and no fill, is past its
/// wall-clock expiry plus the grace period and has not yet had its one cancel answered.
async fn unknown_entry_cancel_due(tx: &mut Tx<'_>, intent: &Intent) -> Result<bool, StorageError> {
    if intent.kind != "entry"
        || intent.view.filled_qty != 0
        || intent.view.broker_order_id.is_some()
    {
        return Ok(false);
    }
    let lapsed: bool = sqlx::query_scalar(
        "SELECT expires_at + make_interval(secs => $2) <= clock_timestamp()
           FROM desk.order_intent WHERE tenant_id = desk.current_tenant() AND intent_id = $1",
    )
    .bind(intent.id)
    .bind(UNKNOWN_ENTRY_GRACE_SECS)
    .fetch_one(&mut **tx)
    .await?;
    Ok(lapsed && !unknown_cancel_attempts(tx, intent.id).await?.0)
}

/// Whether the newest cancel attempt of the order ended with an unknown outcome.
async fn last_cancel_unknown(tx: &mut Tx<'_>, intent: Uuid) -> Result<bool, StorageError> {
    let outcome: Option<String> = sqlx::query_scalar(
        "SELECT outcome FROM desk.dispatch_attempt
          WHERE tenant_id = desk.current_tenant() AND intent_id = $1 AND event_type = $2
          ORDER BY attempt_no DESC LIMIT 1",
    )
    .bind(intent)
    .bind(CANCEL)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(outcome.as_deref() == Some("unknown"))
}

/// Records a rejection the venue reported after it had accepted the order, as a business
/// rejection of the order's submission, so that the supervisor's protection retry limit counts
/// it like a synchronous one.
async fn venue_rejection(
    tx: &mut Tx<'_>,
    intent: &Intent,
    status: &str,
    epoch: i64,
) -> Result<(), StorageError> {
    let command = format!("{}.ready", intent.kind);
    sqlx::query(
        "INSERT INTO desk.dispatch_attempt
           (tenant_id, account_id, environment, intent_id, event_type, attempt_no, worker_id,
            writer_epoch, client_order_id, outcome, native_status, completed_at)
         SELECT tenant_id, account_id, environment, intent_id, $2,
                COALESCE((SELECT MAX(attempt_no) FROM desk.dispatch_attempt a
                           WHERE a.tenant_id = i.tenant_id AND a.intent_id = i.intent_id
                             AND a.event_type = $2), 0) + 1,
                'venue', $3, client_order_id, 'rejected', $4, clock_timestamp()
           FROM desk.order_intent i
          WHERE tenant_id = desk.current_tenant() AND intent_id = $1",
    )
    .bind(intent.id)
    .bind(command)
    .bind(epoch)
    .bind(format!("venue_rejected:{status}"))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    /// R3-4: a Market entry goes out only while the quote is fresh, the bid above the stop and
    /// the ask within the mandate's slippage of the snapshot's ask.
    #[test]
    fn a_market_entry_needs_a_quote_inside_the_decision() {
        let check =
            |quote, fresh| entry_quote_refusal(quote, fresh, dec!(100.00), dec!(98.00), dec!(20));
        assert_eq!(check(Some((dec!(99.95), dec!(100.05))), true), None);
        assert_eq!(
            check(Some((dec!(99.95), dec!(100.20))), true),
            None,
            "exactly 20 bp"
        );
        assert_eq!(
            check(Some((dec!(99.95), dec!(100.21))), true),
            Some("local:slippage_exceeded")
        );
        assert_eq!(
            check(Some((dec!(98.00), dec!(98.10))), true),
            Some("local:bid_at_or_below_stop")
        );
        assert_eq!(check(None, true), Some("local:stale_market_data"));
        assert_eq!(
            check(Some((dec!(99.95), dec!(100.05))), false),
            Some("local:stale_market_data")
        );
        assert_eq!(
            check(Some((dec!(0), dec!(100.05))), true),
            Some("local:stale_market_data")
        );
    }

    /// LS2-9: the two live-arm refusals have explicit codes, never the Display text (which
    /// carries the venue's message); `positions.rs` still matches `%wash_trade%`.
    #[test]
    fn wash_trade_and_insufficient_qty_store_explicit_codes() {
        let wash = BrokerError::WashTrade {
            message: "potential wash trade detected, symbol AAPL".into(),
        };
        let qty = BrokerError::InsufficientQty {
            message: "insufficient qty available for order".into(),
        };
        assert_eq!(error_code(&wash), "wash_trade");
        assert_eq!(error_code(&qty), "insufficient_qty");
        assert!(error_code(&wash).contains("wash_trade"));
        let rejected = BrokerError::Rejected {
            code: "halted".into(),
            message: "m".into(),
        };
        assert_eq!(error_code(&rejected), "halted");
    }
}
