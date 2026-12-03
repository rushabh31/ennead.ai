//! Owner: task B1.
//! T3: one execution, its postings, the cash it moves and the position it changes, atomically.
use crate::lease;
use crate::ledger::{insert_journal, ledger_cash, post_execution, post_fee_correction};
use crate::limits;
use crate::positions::{self, Booked, Fact};
use crate::tx::{self, Tx};
use crate::StorageError;
use ::ledger::invariants::check_balanced_cash;
use ::ledger::ExecutionFact;
use chrono::{NaiveDate, NaiveTime, TimeDelta};
use domain::digest::canonical_digest;
use domain::enums::{Environment, GatewayKind, OrderState};
use domain::events::EventType;
use domain::ids::{AccountId, IntentId, MandateId, RunId, TenantId};
use execution::{apply, ApplyResult, ExecFact, OrderEvent, OrderView, Side};
use futures::FutureExt;
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::{PgPool, Row};
use uuid::Uuid;

const CONSUMER: &str = "broker.executions";
const CORRECTIONS: &str = "broker.fee_corrections";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BookOutcome {
    Booked,
    Duplicate,
    Conflict,
    External,
}

/// An order intent with everything booked against it, locked for update.
#[derive(Debug, Clone)]
pub(crate) struct Intent {
    pub id: Uuid,
    pub env: Environment,
    pub kind: String,
    pub client_order_id: String,
    pub run: Option<RunId>,
    pub mandate: Option<Uuid>,
    pub decision: Option<Uuid>,
    pub instrument: String,
    pub gateway: String,
    pub view: OrderView,
}

pub(crate) async fn load_intent(
    tx: &mut Tx<'_>,
    account: AccountId,
    intent: Option<Uuid>,
    client_order_id: Option<&str>,
) -> Result<Option<Intent>, StorageError> {
    let Some(r) = sqlx::query(
        "SELECT intent_id, environment::text AS env, kind, client_order_id, run_id, mandate_id,
                decision_id, instrument_id, gateway, side, quantity, state, filled_qty, leaves_qty,
                broker_order_id
           FROM desk.order_intent
          WHERE tenant_id = desk.current_tenant() AND account_id = $1
            AND ($2::uuid IS NULL OR intent_id = $2) AND ($3::text IS NULL OR client_order_id = $3)
          FOR UPDATE",
    )
    .bind(account.as_uuid())
    .bind(intent)
    .bind(client_order_id)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(None);
    };
    let id: Uuid = r.try_get("intent_id")?;
    let state: OrderState = r.try_get::<String, _>("state")?.parse()?;
    let executions: Vec<(String, i64, Decimal, Decimal, chrono::DateTime<chrono::Utc>)> =
        sqlx::query_as(
            "SELECT broker_execution_id, quantity, price_usd, fee_usd, venue_time FROM desk.execution
              WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND intent_id = $2
              ORDER BY received_at, broker_execution_id",
        )
        .bind(account.as_uuid())
        .bind(id)
        .fetch_all(&mut **tx)
        .await?;
    Ok(Some(Intent {
        id,
        env: r.try_get::<String, _>("env")?.parse()?,
        kind: r.try_get("kind")?,
        client_order_id: r.try_get("client_order_id")?,
        run: r
            .try_get::<Option<Uuid>, _>("run_id")?
            .map(RunId::from_uuid),
        mandate: r.try_get("mandate_id")?,
        decision: r.try_get("decision_id")?,
        instrument: r.try_get("instrument_id")?,
        gateway: r.try_get("gateway")?,
        view: OrderView {
            intent_id: IntentId::from_uuid(id),
            side: if r.try_get::<String, _>("side")? == "buy" {
                Side::Buy
            } else {
                Side::Sell
            },
            quantity: r.try_get("quantity")?,
            state,
            filled_qty: r.try_get("filled_qty")?,
            leaves_qty: r.try_get("leaves_qty")?,
            broker_order_id: r.try_get("broker_order_id")?,
            executions: executions
                .into_iter()
                .map(|(execution_id, qty, price, fee, at)| ExecFact {
                    execution_id,
                    qty,
                    price,
                    fee,
                    at,
                })
                .collect(),
            cancel_requested: state == OrderState::CancelPending,
            cancel_disposition: None,
        },
    }))
}

/// Writes the reducer's result back to the intent row.
pub(crate) async fn save_view(tx: &mut Tx<'_>, view: &OrderView) -> Result<(), StorageError> {
    sqlx::query(
        "UPDATE desk.order_intent SET state = $2, filled_qty = $3, leaves_qty = $4,
                broker_order_id = COALESCE(broker_order_id, $5), updated_at = now()
          WHERE tenant_id = desk.current_tenant() AND intent_id = $1",
    )
    .bind(view.intent_id.as_uuid())
    .bind(view.state.as_str())
    .bind(view.filled_qty)
    .bind(view.leaves_qty)
    .bind(&view.broker_order_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Moves cash between the columns of the account and (when given) the mandate allocation.
async fn move_cash(
    tx: &mut Tx<'_>,
    account: AccountId,
    mandate: Option<Uuid>,
    available: Decimal,
    reserved: Decimal,
) -> Result<(), StorageError> {
    // A shortfall is clamped here and surfaces as a cash break instead of losing the booking.
    sqlx::query(
        "UPDATE desk.account SET available_usd = GREATEST(0, available_usd + $2),
                reserved_usd = GREATEST(0, reserved_usd + $3)
          WHERE tenant_id = desk.current_tenant() AND account_id = $1",
    )
    .bind(account.as_uuid())
    .bind(available)
    .bind(reserved)
    .execute(&mut **tx)
    .await?;
    if let Some(mandate) = mandate {
        sqlx::query(
            "UPDATE desk.mandate_allocation SET available_usd = GREATEST(0, available_usd + $2),
                    reserved_usd = GREATEST(0, reserved_usd + $3)
              WHERE tenant_id = desk.current_tenant() AND mandate_id = $1",
        )
        .bind(mandate)
        .bind(available)
        .bind(reserved)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn held_reservation(
    tx: &mut Tx<'_>,
    intent: Uuid,
) -> Result<Option<(Uuid, Decimal)>, StorageError> {
    Ok(sqlx::query_as(
        "SELECT mandate_id, remaining_usd FROM desk.risk_reservation
          WHERE tenant_id = desk.current_tenant() AND intent_id = $1 AND state = 'held' FOR UPDATE",
    )
    .bind(intent)
    .fetch_optional(&mut **tx)
    .await?)
}

/// Terminal disposition of an entry: whatever is still reserved becomes available again.
pub(crate) async fn release_reservation(
    tx: &mut Tx<'_>,
    account: AccountId,
    intent: Uuid,
) -> Result<(), StorageError> {
    let Some((mandate, remaining)) = held_reservation(tx, intent).await? else {
        return Ok(());
    };
    move_cash(tx, account, Some(mandate), remaining, -remaining).await?;
    sqlx::query(
        "UPDATE desk.risk_reservation SET remaining_usd = 0, state = 'released',
                released_at = clock_timestamp()
          WHERE tenant_id = desk.current_tenant() AND intent_id = $1",
    )
    .bind(intent)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// A buy fill spends its reservation first; anything beyond it comes from available cash.
async fn consume_reservation(
    tx: &mut Tx<'_>,
    account: AccountId,
    intent: Uuid,
    mandate: Option<Uuid>,
    cost: Decimal,
) -> Result<(), StorageError> {
    let held = held_reservation(tx, intent).await?;
    let used = held.map_or(Decimal::ZERO, |(_, remaining)| remaining.min(cost));
    move_cash(tx, account, mandate, used - cost, -used).await?;
    sqlx::query(
        "UPDATE desk.risk_reservation SET remaining_usd = remaining_usd - $2
          WHERE tenant_id = desk.current_tenant() AND intent_id = $1 AND state = 'held'",
    )
    .bind(intent)
    .bind(used)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// `ledger::invariants` after a booking. A violation opens a critical break (blocking new exposure).
async fn check_cash(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
) -> Result<(), StorageError> {
    let ledger = ledger_cash(tx, account).await?;
    let (available, reserved, allocated): (Decimal, Decimal, Decimal) = sqlx::query_as(
        "SELECT a.available_usd, a.reserved_usd,
                COALESCE((SELECT SUM(m.available_usd + m.reserved_usd) FROM desk.mandate_allocation m
                            JOIN desk.mandate d USING (tenant_id, mandate_id)
                           WHERE d.tenant_id = a.tenant_id AND d.account_id = a.account_id), 0)
           FROM desk.account a
          WHERE a.tenant_id = desk.current_tenant() AND a.account_id = $1",
    )
    .bind(account.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    let problem = check_balanced_cash(available, reserved, ledger)
        .err()
        .or_else(|| {
            (allocated > available + reserved).then(|| {
                format!(
                    "mandate allocations {allocated} exceed account cash {}",
                    available + reserved
                )
            })
        });
    if let Some(problem) = problem {
        tracing::error!(page = "execution", %account, %problem, "cash invariant violated");
        positions::open_break(
            tx,
            tenant,
            account,
            env,
            "cash_mismatch",
            "critical",
            "booking",
            json!({ "problem": problem }),
        )
        .await?;
    }
    Ok(())
}

/// Digest of the economic terms: two deliveries of one execution must agree on these.
fn digest(fill: &brokers::BrokerFill) -> String {
    canonical_digest(&json!({
        "client_order_id": fill.client_order_id,
        "side": fill.side,
        "qty": fill.qty,
        "price": fill.price.normalize().to_string(),
        "fee": fill.fee.normalize().to_string(),
    }))
}

/// The cumulative quantity of an execution keyed `<venue order id>:<order filled qty after it>`,
/// the key Alpaca executions have on both channels (R2-6).
fn cumulative_of(execution_id: &str) -> Option<i64> {
    let id = execution_id.split('@').next().unwrap_or(execution_id);
    let (order, cum) = id.rsplit_once(':')?;
    if order.is_empty() || order.contains(':') {
        return None;
    }
    cum.parse::<i64>().ok().filter(|c| *c > 0)
}

/// R2-6 upgrade: Alpaca executions were once keyed by the activity or stream execution id; they
/// are now keyed by order and cumulative quantity, which the old keys do not show. A fill under the
/// new key is the one already booked under an old key when, in venue-time order, the order's
/// booked quantity reaches its cumulative quantity exactly at an old-keyed execution of the same
/// quantity and price. Without old-keyed executions this never matches.
fn booked_under_legacy_key(view: &OrderView, fill: &brokers::BrokerFill) -> bool {
    let Some(cum) = cumulative_of(&fill.execution_id) else {
        return false;
    };
    let mut booked: Vec<&ExecFact> = view.executions.iter().collect();
    booked.sort_by_key(|e| e.at);
    let mut filled = 0;
    booked.into_iter().any(|e| {
        filled += e.qty;
        let legacy = cumulative_of(&e.execution_id).is_none();
        legacy && filled == cum && e.qty == fill.qty && e.price == fill.price
    })
}

/// The venue order of an execution keyed `<venue order id>:<cumulative qty>`.
fn venue_order_of(execution_id: &str) -> Option<&str> {
    cumulative_of(execution_id)?;
    let id = execution_id.split('@').next().unwrap_or(execution_id);
    id.rsplit_once(':').map(|(order, _)| order)
}

/// Every venue order id an intent has had: the first acknowledged one and those its commands
/// (submits, replaces) were answered with.
async fn venue_orders_of(
    tx: &mut Tx<'_>,
    intent: Uuid,
    first: Option<&str>,
) -> Result<Vec<String>, StorageError> {
    let mut orders: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT native_order_id FROM desk.dispatch_attempt
          WHERE tenant_id = desk.current_tenant() AND intent_id = $1
            AND native_order_id IS NOT NULL",
    )
    .bind(intent)
    .fetch_all(&mut **tx)
    .await?;
    orders.extend(first.map(str::to_owned));
    orders.sort();
    orders.dedup();
    Ok(orders)
}

/// Simulated venues number executions per session, so their ids are only unique per order.
fn inbox_key(account: AccountId, intent: Option<&Intent>, execution_id: &str) -> String {
    match intent {
        Some(i) if i.gateway == "simulator" => format!("{}:{execution_id}", i.id),
        _ => format!("{account}:{execution_id}"),
    }
}

async fn inbox_digest(tx: &mut Tx<'_>, key: &str) -> Result<Option<String>, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT payload_digest FROM desk.inbox
          WHERE tenant_id = desk.current_tenant() AND consumer = $1 AND message_key = $2",
    )
    .bind(CONSUMER)
    .bind(key)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn receive(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    consumer: &str,
    key: &str,
    digest: &str,
    disposition: serde_json::Value,
) -> Result<(), StorageError> {
    sqlx::query(
        "INSERT INTO desk.inbox (tenant_id, consumer, message_key, payload_digest, disposition)
         VALUES ($1,$2,$3,$4,$5)",
    )
    .bind(tenant.as_uuid())
    .bind(consumer)
    .bind(key)
    .bind(digest)
    .bind(disposition)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn note(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    intent: &Intent,
    event_type: EventType,
    fill: &brokers::BrokerFill,
    suffix: &str,
    summary: &str,
) -> Result<(), StorageError> {
    let Some(run) = intent.run else {
        return Ok(());
    };
    let run = positions::load_run(tx, run).await?;
    positions::emit(
        tx,
        tenant,
        &run,
        Fact {
            producer: "account.gateway",
            key: format!(
                "{}:{}:{}{suffix}",
                event_type.as_str(),
                intent.id,
                fill.execution_id
            ),
            event_type,
            at: fill.venue_time,
            decision: intent.decision,
            summary: summary.into(),
            payload: json!({ "execution_id": fill.execution_id, "intent_id": intent.id,
                             "quantity": fill.qty, "price": fill.price.to_string() }),
            display: None,
        },
    )
    .await
}

/// Books one broker execution exactly once. `run_bar` is the tape bar for venues without a
/// simulated session clock; otherwise it follows from the venue time.
pub async fn book_execution(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    fill: &brokers::BrokerFill,
    run_bar: Option<u32>,
) -> Result<BookOutcome, StorageError> {
    let owned = fill.clone();
    let outcome = tx::with_retry(pool, tenant, move |tx| {
        let fill = owned.clone();
        async move { book_tx(tx, tenant, account, env, &fill, run_bar).await }.boxed()
    })
    .await?;
    latch_after_fill(pool, tenant, account, fill, outcome).await;
    Ok(outcome)
}

/// Latches a loss limit that this fill breached, without waiting for the next decision. It runs
/// after the booking commits and its failure is only logged: a fill is never lost to a risk
/// reading, and every new entry evaluates the breakers again.
async fn latch_after_fill(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    fill: &brokers::BrokerFill,
    outcome: BookOutcome,
) {
    let (BookOutcome::Booked, Some(client)) = (outcome, fill.client_order_id.clone()) else {
        return;
    };
    let at = fill.venue_time;
    let recorded = tx::with_retry(pool, tenant, move |tx| {
        let client = client.clone();
        async move {
            let mandate: Option<Uuid> = sqlx::query_scalar(
                "SELECT COALESCE(i.mandate_id, r.mandate_id)
                   FROM desk.order_intent i
                   LEFT JOIN desk.workflow_run r USING (tenant_id, run_id)
                  WHERE i.tenant_id = desk.current_tenant() AND i.account_id = $1
                    AND i.client_order_id = $2",
            )
            .bind(account.as_uuid())
            .bind(&client)
            .fetch_optional(&mut **tx)
            .await?
            .flatten();
            if let Some(mandate) = mandate {
                let mandate = MandateId::from_uuid(mandate);
                let at = limits::as_of(tx, mandate, at).await?;
                limits::loss_state(tx, mandate, at).await?;
            }
            Ok(())
        }
        .boxed()
    })
    .await;
    if let Err(error) = recorded {
        tracing::warn!(%error, "loss limits not evaluated after a fill");
    }
}

/// The cash a venue execution moved that the desk does not book as its own trade (an order it
/// never sent, or a fill that failed its booking checks): journalled once as external activity,
/// keyed by the inbox key, so the ledger matches the venue while a critical break stays open.
async fn journal_unbooked_cash(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    key: &str,
    symbol: &str,
    fill: &brokers::BrokerFill,
) -> Result<(), StorageError> {
    let journal = ::ledger::external_activity(
        format!("external:{key}"),
        symbol,
        fill.side,
        fill.qty,
        fill.price,
        fill.fee,
        fill.venue_time,
    );
    if insert_journal(tx, tenant, account, env, &journal).await? {
        let gross = Decimal::from(fill.qty) * fill.price;
        let cash = match fill.side {
            Side::Buy => -gross,
            Side::Sell => gross,
        };
        move_cash(tx, account, None, cash - fill.fee, Decimal::ZERO).await?;
    }
    Ok(())
}

async fn book_tx(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    fill: &brokers::BrokerFill,
    run_bar: Option<u32>,
) -> Result<BookOutcome, StorageError> {
    sqlx::query("SELECT 1 FROM desk.account WHERE tenant_id = $1 AND account_id = $2 FOR UPDATE")
        .bind(tenant.as_uuid())
        .bind(account.as_uuid())
        .execute(&mut **tx)
        .await?;
    let intent = match &fill.client_order_id {
        Some(c) => load_intent(tx, account, None, Some(c))
            .await?
            .filter(|i| i.env == env),
        None => None,
    };
    let key = inbox_key(account, intent.as_ref(), &fill.execution_id);
    let digest = digest(fill);
    if let Some(seen) = inbox_digest(tx, &key).await? {
        if seen == digest {
            if let Some(i) = &intent {
                note(
                    tx,
                    tenant,
                    i,
                    EventType::FillDuplicate,
                    fill,
                    "",
                    "A repeated execution report was ignored.",
                )
                .await?;
            }
            return Ok(BookOutcome::Duplicate);
        }
        positions::open_break(
            tx,
            tenant,
            account,
            env,
            "conflicting_execution",
            "critical",
            &key,
            json!({ "execution_id": fill.execution_id, "received": fill }),
        )
        .await?;
        if let Some(i) = &intent {
            note(
                tx,
                tenant,
                i,
                EventType::FillConflict,
                fill,
                &format!(":{digest}"),
                "An execution report conflicts with the booked execution; new exposure is blocked.",
            )
            .await?;
        }
        return Ok(BookOutcome::Conflict);
    }
    let Some(intent) = intent else {
        // An order the desk never sent: journal the cash it moved, then leave a critical break so
        // that an operator dispositions it before new exposure.
        journal_unbooked_cash(
            tx,
            tenant,
            account,
            env,
            &key,
            fill.symbol.as_deref().unwrap_or("unknown"),
            fill,
        )
        .await?;
        receive(
            tx,
            tenant,
            CONSUMER,
            &key,
            &digest,
            json!({ "outcome": "external" }),
        )
        .await?;
        positions::open_break(
            tx,
            tenant,
            account,
            env,
            "external_activity",
            "critical",
            &key,
            json!({ "execution": fill }),
        )
        .await?;
        check_cash(tx, tenant, account, env).await?;
        return Ok(BookOutcome::External);
    };
    if intent.gateway != "simulator" && booked_under_legacy_key(&intent.view, fill) {
        // V-5: only an intent that has only ever been the fill's venue order can tell; after a
        // replace the old-keyed execution may belong to another venue order of the same size and
        // price. Never discarded on a guess: the fill is left unbooked behind a critical break.
        let orders = venue_orders_of(tx, intent.id, intent.view.broker_order_id.as_deref()).await?;
        let fill_order = venue_order_of(&fill.execution_id);
        if fill_order.is_none()
            || orders.len() != 1
            || orders.first().map(String::as_str) != fill_order
        {
            return Err(StorageError::Conflict(format!(
                "Execution {} may already be booked under an earlier venue id, but order {} has \
                 had several venue orders: {LEGACY_KEY_UNDECIDED}.",
                fill.execution_id, intent.client_order_id
            )));
        }
        receive(
            tx,
            tenant,
            CONSUMER,
            &key,
            &digest,
            json!({ "outcome": "duplicate", "legacy_key": true }),
        )
        .await?;
        note(
            tx,
            tenant,
            &intent,
            EventType::FillDuplicate,
            fill,
            "",
            "An execution already booked under its earlier venue id was ignored.",
        )
        .await?;
        return Ok(BookOutcome::Duplicate);
    }
    let mut stored_id = fill.execution_id.clone();
    let taken: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.execution WHERE tenant_id = $1 AND account_id = $2
            AND environment = $3::desk.environment AND broker_execution_id = $4)",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .bind(env.as_str())
    .bind(&stored_id)
    .fetch_one(&mut **tx)
    .await?;
    if taken {
        stored_id = format!("{stored_id}@{}", intent.id);
    }
    let fact = ExecFact {
        execution_id: stored_id.clone(),
        qty: fill.qty,
        price: fill.price,
        fee: fill.fee,
        at: fill.venue_time,
    };
    let run = match intent.run {
        Some(id) => Some(positions::load_run(tx, id).await?),
        None => None,
    };
    let oversold = match (fill.side, &run) {
        // R-C 3: a sell before its run has an episode is early, not wrong. Nothing is received,
        // so the sync offers it again once the entry is booked (`note_unbooked_fill`).
        (Side::Sell, Some(r)) => match positions::load_episode(tx, r.run).await? {
            None => {
                return Err(StorageError::Conflict(format!(
                    "Execution {} sells before run {} has an open position; it is offered again \
                     at the next sync.",
                    fill.execution_id, r.run
                )))
            }
            Some(e) => fill.qty > e.held,
        },
        _ => false,
    };
    let applied = apply(&intent.view, &OrderEvent::Fill(fact));
    let view = match applied {
        ApplyResult::Applied { view, .. } if fill.side == intent.view.side && !oversold => view,
        _ => {
            receive(
                tx,
                tenant,
                CONSUMER,
                &key,
                &digest,
                json!({ "outcome": "conflict" }),
            )
            .await?;
            // R-C 3: the venue moved real cash. Journal it (the break stays open) so the ledger
            // is never short of it; a second offer is a duplicate by the inbox row above.
            journal_unbooked_cash(
                tx,
                tenant,
                account,
                env,
                &key,
                fill.symbol.as_deref().unwrap_or(&intent.instrument),
                fill,
            )
            .await?;
            positions::open_break(
                tx,
                tenant,
                account,
                env,
                "position_mismatch",
                "critical",
                &key,
                json!({ "intent_id": intent.id, "execution": fill }),
            )
            .await?;
            note(
                tx,
                tenant,
                &intent,
                EventType::FillConflict,
                fill,
                "",
                "An execution does not fit its order and was quarantined.",
            )
            .await?;
            check_cash(tx, tenant, account, env).await?;
            return Ok(BookOutcome::Conflict);
        }
    };
    receive(
        tx,
        tenant,
        CONSUMER,
        &key,
        &digest,
        json!({ "outcome": "booked", "execution_id": stored_id }),
    )
    .await?;
    sqlx::query(
        "INSERT INTO desk.execution (tenant_id, account_id, environment, broker_execution_id,
            intent_id, side, instrument_id, quantity, price_usd, fee_usd, venue_time, source,
            payload_digest)
         VALUES ($1,$2,$3::desk.environment,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .bind(env.as_str())
    .bind(&stored_id)
    .bind(intent.id)
    .bind(if fill.side == Side::Buy {
        "buy"
    } else {
        "sell"
    })
    .bind(&intent.instrument)
    .bind(fill.qty)
    .bind(fill.price)
    .bind(fill.fee)
    .bind(fill.venue_time)
    .bind(if intent.gateway == "simulator" {
        "simulation"
    } else {
        intent.gateway.as_str()
    })
    .bind(&digest)
    .execute(&mut **tx)
    .await?;
    let mandate = intent
        .mandate
        .or_else(|| run.as_ref().map(|r| r.mandate.as_uuid()))
        .ok_or(StorageError::NotFound("mandate of the order"))?;
    post_execution(
        tx,
        tenant,
        account,
        env,
        &ExecutionFact {
            execution_id: stored_id.clone(),
            instrument_id: intent.instrument.clone(),
            side: fill.side,
            qty: fill.qty,
            price: fill.price,
            fee: fill.fee,
            at: fill.venue_time,
            mandate_id: MandateId::from_uuid(mandate),
            run_id: intent.run,
        },
    )
    .await?;
    save_view(tx, &view).await?;
    crate::fill_quality::record(tx, account, env, intent.id, &stored_id).await?;
    let gross = Decimal::from(fill.qty) * fill.price;
    match fill.side {
        Side::Buy => {
            consume_reservation(tx, account, intent.id, Some(mandate), gross + fill.fee).await?;
        }
        Side::Sell => {
            move_cash(tx, account, Some(mandate), gross - fill.fee, Decimal::ZERO).await?;
        }
    }
    if intent.kind == "entry" && view.leaves_qty == 0 {
        release_reservation(tx, account, intent.id).await?;
    }
    if let Some(run) = &run {
        let bar = run_bar.unwrap_or_else(|| run.bar_of(fill.venue_time));
        positions::on_fill(
            tx,
            tenant,
            run,
            &Booked {
                intent: view.intent_id,
                kind: &intent.kind,
                execution_id: &stored_id,
                instrument: &intent.instrument,
                qty: fill.qty,
                price: fill.price,
                at: fill.venue_time,
                bar,
                order_leaves: view.leaves_qty,
                decision: intent.decision,
            },
        )
        .await?;
    }
    check_cash(tx, tenant, account, env).await?;
    positions::resolve_break(
        tx,
        account,
        "position_mismatch",
        &unbooked_ref(&fill.execution_id),
        "The execution is booked.",
    )
    .await?;
    Ok(BookOutcome::Booked)
}

/// `book_execution` by the writer holding `epoch`; `Fenced` books nothing.
pub async fn book_execution_fenced(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    fill: &brokers::BrokerFill,
    run_bar: Option<u32>,
    epoch: i64,
) -> Result<BookOutcome, StorageError> {
    let owned = fill.clone();
    let outcome = tx::with_retry(pool, tenant, move |tx| {
        let fill = owned.clone();
        async move {
            lease::check(tx, account, epoch).await?;
            book_tx(tx, tenant, account, env, &fill, run_bar).await
        }
        .boxed()
    })
    .await?;
    latch_after_fill(pool, tenant, account, fill, outcome).await;
    Ok(outcome)
}

/// `book_fee_correction` for a venue correction, deduplicated by its `correction_id` when the venue
/// gives one, by the writer holding `epoch`.
pub async fn book_fee_correction_fenced(
    pool: &PgPool,
    tenant: TenantId,
    run: RunId,
    correction: &brokers::BrokerFeeCorrection,
    epoch: i64,
) -> Result<bool, StorageError> {
    let correction = correction.clone();
    tx::with_retry(pool, tenant, move |tx| {
        let c = correction.clone();
        async move {
            let id = c.correction_id.as_deref();
            fee_tx(tx, tenant, run, &c.execution_id, c.fee, id, Some(epoch)).await
        }
        .boxed()
    })
    .await
}

/// A venue fee that no run can be charged with: one tied to no execution, or to an external one.
/// Where its venue date falls against the day the account was opened (US Eastern) decides:
/// - later: expensed at account level, once per activity id, and any earlier flag is resolved;
/// - earlier: it is part of the opening cash, so nothing is booked or flagged;
/// - the opening day itself: booked when the activity id's own time is after the opening instant,
///   else flagged once with a warning break for an operator (so is a fee with no date).
///
/// Returns `false` when nothing new was booked or flagged, including a fee whose execution is not
/// booked yet.
pub async fn note_unattributed_fee_fenced(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    correction: &brokers::BrokerFeeCorrection,
    epoch: i64,
) -> Result<bool, StorageError> {
    let correction = correction.clone();
    tx::with_retry(pool, tenant, move |tx| {
        let c = correction.clone();
        async move {
            lease::check(tx, account, epoch).await?;
            if !c.execution_id.is_empty()
                && inbox_digest(tx, &format!("{account}:{}", c.execution_id))
                    .await?
                    .is_none()
            {
                return Ok(false);
            }
            let id = c
                .correction_id
                .clone()
                .unwrap_or_else(|| format!("{}:{}", c.execution_id, c.fee.normalize()));
            let key = format!("{account}:fee:{id}");
            // Only a dated venue activity id is a safe source for a journal.
            let dated = c.venue_date().zip(c.correction_id.as_deref());
            if let Some((date, activity)) = dated {
                sqlx::query(
                    "SELECT 1 FROM desk.account WHERE tenant_id = $1 AND account_id = $2
                        FOR UPDATE",
                )
                .bind(tenant.as_uuid())
                .bind(account.as_uuid())
                .fetch_optional(&mut **tx)
                .await?
                .ok_or(StorageError::NotFound("account"))?;
                // A live account opens at its first GO LIVE; never unlocked, it books no venue
                // fee: every one of them is part of the cash its first unlock will read.
                let Some(opened_instant) = opened_at(tx, tenant, account).await? else {
                    return Ok(false);
                };
                let opened = opened_instant;
                let opened: NaiveDate = sqlx::query_scalar(
                    "SELECT ($1::timestamptz AT TIME ZONE 'America/New_York')::date",
                )
                .bind(opened)
                .fetch_one(&mut **tx)
                .await?;
                if date < opened {
                    positions::resolve_break(
                        tx,
                        account,
                        "external_activity",
                        &key,
                        "Dated before the account was opened: part of the opening cash.",
                    )
                    .await?;
                    return Ok(false);
                }
                // R-C 5: on the opening day the activity's own time (the venue's `transaction_time`
                // when sent, else the id stamp read as New York time) tells whether the fee came
                // after the opening instant, so after the opening cash was read.
                let stamp = activity_instant(tx, c.transaction_time, activity)
                    .await?
                    .filter(|t| *t > opened_instant);
                if date > opened || (date == opened && stamp.is_some()) {
                    // The venue gives a day only: noon UTC falls on it in New York too.
                    let day_at = date.and_time(NaiveTime::MIN).and_utc() + TimeDelta::hours(12);
                    let at = if date > opened {
                        day_at
                    } else {
                        stamp.unwrap_or(day_at)
                    };
                    let booked =
                        book_account_fee(tx, tenant, account, env, activity, c.fee, at).await?;
                    if booked && !correction_seen(tx, tenant, &key).await? {
                        receive_correction(tx, tenant, &key, c.fee, "booked").await?;
                    }
                    positions::resolve_break(
                        tx,
                        account,
                        "external_activity",
                        &key,
                        "The fee is journalled.",
                    )
                    .await?;
                    return Ok(booked);
                }
            }
            if correction_seen(tx, tenant, &key).await? {
                return Ok(false);
            }
            receive_correction(tx, tenant, &key, c.fee, "unattributed").await?;
            positions::open_break(
                tx,
                tenant,
                account,
                env,
                "external_activity",
                "warning",
                &key,
                json!({ "fee_correction": c }),
            )
            .await?;
            Ok(true)
        }
        .boxed()
    })
    .await
}

/// One candidate of a shared broker account's binding: the desk account and the venue's account
/// reference its connection carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingRow {
    pub tenant: TenantId,
    pub account: AccountId,
    pub external_account_ref: String,
}

/// Every connection that could bind the shared broker account of `gateway`, across tenants
/// (migration 0016: real broker accounts only, never a `pending:` draft; live also needs live
/// access to have chosen the connection). Only `desk_worker` may ask.
pub async fn binding_rows(
    pool: &PgPool,
    gateway: GatewayKind,
) -> Result<Vec<BindingRow>, StorageError> {
    let sql = match gateway {
        GatewayKind::AlpacaPaper => {
            "SELECT tenant_id, account_id, external_account_ref FROM desk.alpaca_paper_bindings()
              ORDER BY tenant_id, account_id"
        }
        GatewayKind::AlpacaLive => {
            "SELECT tenant_id, account_id, external_account_ref FROM desk.alpaca_live_bindings()
              ORDER BY tenant_id, account_id"
        }
        GatewayKind::Simulator | GatewayKind::RobinhoodMcp => return Ok(Vec::new()),
    };
    let rows: Vec<(Uuid, Uuid, String)> = sqlx::query_as(sql).fetch_all(pool).await?;
    Ok(rows
        .into_iter()
        .map(|(tenant, account, external_account_ref)| BindingRow {
            tenant: TenantId::from_uuid(tenant),
            account: AccountId::from_uuid(account),
            external_account_ref,
        })
        .collect())
}

/// How a desk account stands to the shared broker account of a gateway.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VenueBinding {
    /// The one account the broker account serves.
    Bound,
    /// One of several candidates: nobody knows which account the venue's activity belongs to.
    Ambiguous { candidates: usize },
    /// Another account is bound, or none is.
    NotBound,
}

/// [`VenueBinding`] of `account` for the shared broker account of `gateway`.
pub async fn venue_binding(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    gateway: GatewayKind,
) -> Result<VenueBinding, StorageError> {
    let rows = binding_rows(pool, gateway).await?;
    let mine = rows
        .iter()
        .any(|r| r.tenant == tenant && r.account == account);
    if rows.is_empty() && gateway == GatewayKind::AlpacaPaper {
        // Several accounts routed to Alpaca paper placeholders all point at the one broker
        // account the paper keys reach: nobody can tell whose its activity is.
        let routed: Vec<PaperPlaceholder> = paper_placeholders(pool)
            .await?
            .into_iter()
            .filter(|p| p.routed)
            .collect();
        let mine = routed
            .iter()
            .any(|p| p.tenant == tenant && p.account == account);
        if mine && routed.len() > 1 {
            return Ok(VenueBinding::Ambiguous {
                candidates: routed.len(),
            });
        }
    }
    Ok(match (mine, rows.len()) {
        (true, 1) => VenueBinding::Bound,
        (true, n) => VenueBinding::Ambiguous { candidates: n },
        (false, _) => VenueBinding::NotBound,
    })
}

/// A paper Alpaca connection that names no broker account yet: a seeded `local:` placeholder or a
/// `pending:` draft. Never a binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaperPlaceholder {
    pub tenant: TenantId,
    pub account: AccountId,
    /// The account's orders go to it (no active simulator connection).
    pub routed: bool,
    /// Its setup draft is saved.
    pub configured: bool,
}

/// Every [`PaperPlaceholder`], across tenants. Only `desk_worker` may ask.
pub async fn paper_placeholders(pool: &PgPool) -> Result<Vec<PaperPlaceholder>, StorageError> {
    let rows: Vec<(Uuid, Uuid, bool, bool)> = sqlx::query_as(
        "SELECT tenant_id, account_id, routed, configured FROM desk.alpaca_paper_placeholders()
          ORDER BY tenant_id, account_id",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(tenant, account, routed, configured)| PaperPlaceholder {
            tenant: TenantId::from_uuid(tenant),
            account: AccountId::from_uuid(account),
            routed,
            configured,
        })
        .collect())
}

/// Names the broker account the paper keys reach (`venue_ref`, the `GET /v2/account` id) on the
/// one placeholder connection an account is routed to, which makes it that account's binding.
/// `None` when a connection already names it, or zero or several placeholders are routed.
pub async fn adopt_paper_account(
    pool: &PgPool,
    venue_ref: &str,
) -> Result<Option<(TenantId, AccountId)>, StorageError> {
    let row: Option<(Uuid, Uuid)> =
        sqlx::query_as("SELECT tenant_id, account_id FROM desk.adopt_alpaca_paper_account($1)")
            .bind(venue_ref)
            .fetch_optional(pool)
            .await?;
    Ok(row.map(|(t, a)| (TenantId::from_uuid(t), AccountId::from_uuid(a))))
}

fn single_binding(
    rows: Vec<BindingRow>,
    venue: &str,
) -> Result<(TenantId, AccountId), StorageError> {
    match rows.as_slice() {
        [row] => Ok((row.tenant, row.account)),
        _ => Err(StorageError::Conflict(format!(
            "the Alpaca {venue} gateway needs exactly one {venue} Alpaca connection, found {}",
            rows.len()
        ))),
    }
}

/// The one desk account that the shared Alpaca paper account serves; a conflict unless exactly one
/// paper connection binds it. Only `desk_worker` may ask.
pub async fn alpaca_paper_binding(pool: &PgPool) -> Result<(TenantId, AccountId), StorageError> {
    single_binding(binding_rows(pool, GatewayKind::AlpacaPaper).await?, "paper")
}

/// Whether `account` is the account the shared Alpaca paper account serves. False when the binding
/// is missing or ambiguous.
pub async fn is_alpaca_paper_binding(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
) -> Result<bool, StorageError> {
    Ok(
        venue_binding(pool, tenant, account, GatewayKind::AlpacaPaper).await?
            == VenueBinding::Bound,
    )
}

/// The one live desk account that the Alpaca live broker account serves; a conflict unless exactly
/// one live Alpaca connection binds it (a real venue account read at GO LIVE and chosen by live
/// access). Only `desk_worker` may ask. Being bound says nothing about whether an order may go
/// out: that is the live gate's decision.
pub async fn alpaca_live_binding(pool: &PgPool) -> Result<(TenantId, AccountId), StorageError> {
    single_binding(binding_rows(pool, GatewayKind::AlpacaLive).await?, "live")
}

/// Whether `account` is the account the Alpaca live broker account serves. False when the binding
/// is missing or ambiguous.
pub async fn is_alpaca_live_binding(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
) -> Result<bool, StorageError> {
    Ok(venue_binding(pool, tenant, account, GatewayKind::AlpacaLive).await? == VenueBinding::Bound)
}

async fn account_env(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
) -> Result<Environment, StorageError> {
    let env: String = sqlx::query_scalar(
        "SELECT environment::text FROM desk.account WHERE tenant_id = $1 AND account_id = $2",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    Ok(env.parse()?)
}

/// The end of the legacy-key conflict's message (V-5): the fill waits for an operator.
pub const LEGACY_KEY_UNDECIDED: &str = "an operator must decide";

fn unbooked_ref(execution_id: &str) -> String {
    format!("unbooked:{execution_id}")
}

/// A venue execution that could not be booked: a critical break (new exposure blocked) instead
/// of a sync that stops at it. Nothing is received, so the next sync offers it again; once it is
/// booked the break resolves.
pub async fn note_unbooked_fill(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    fill: &brokers::BrokerFill,
    reason: &str,
) -> Result<bool, StorageError> {
    let (fill, reason) = (fill.clone(), reason.to_owned());
    tx::with_retry(pool, tenant, move |tx| {
        let (fill, reason) = (fill.clone(), reason.clone());
        async move {
            let env = account_env(tx, tenant, account).await?;
            let mut details = json!({ "execution": fill, "reason": reason });
            if reason.contains(LEGACY_KEY_UNDECIDED) {
                // Review G: what the operator's disposition records, so that a decided fill is
                // not offered again (only shared-venue fills reach the legacy-key check: their
                // inbox key is the account's).
                details["legacy_key"] = json!(true);
                details["inbox_key"] = json!(format!("{account}:{}", fill.execution_id));
                details["payload_digest"] = json!(digest(&fill));
            }
            positions::open_break(
                tx,
                tenant,
                account,
                env,
                "position_mismatch",
                "critical",
                &unbooked_ref(&fill.execution_id),
                details,
            )
            .await
        }
        .boxed()
    })
    .await
}

/// A venue listing the adapter could not read: a critical `schema_drift` break, one per listing.
pub async fn note_schema_drift(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    listing: &str,
    detail: &str,
) -> Result<bool, StorageError> {
    let (listing, detail) = (listing.to_owned(), detail.to_owned());
    tx::with_retry(pool, tenant, move |tx| {
        let (listing, detail) = (listing.clone(), detail.clone());
        async move {
            let env = account_env(tx, tenant, account).await?;
            positions::open_break(
                tx,
                tenant,
                account,
                env,
                "schema_drift",
                "critical",
                &format!("venue:{listing}"),
                json!({ "detail": detail }),
            )
            .await
        }
        .boxed()
    })
    .await
}

/// The `broker_cursor` stream that keeps the Alpaca live account id this worker's live keys were
/// last verified to reach (review B). Empty when not verified.
const LIVE_VERIFIED_STREAM: &str = "live_verified";

/// Review B: records, by the writer holding `epoch`, the Alpaca live account id the live keys were
/// verified to reach when the lease was taken (or at a sweep), on the live account's live_access
/// connection. `None` (unverified: unreadable, or another account) stores an empty value, which
/// [`live_verified_matches`] never accepts.
pub async fn record_live_verified(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    venue_ref: Option<&str>,
    epoch: i64,
) -> Result<(), StorageError> {
    let value = venue_ref.unwrap_or_default().to_owned();
    tx::with_retry(pool, tenant, move |tx| {
        let value = value.clone();
        async move {
            lease::check(tx, account, epoch).await?;
            sqlx::query(
                "INSERT INTO desk.broker_cursor (tenant_id, connection_id, stream, cursor_value)
                 SELECT l.tenant_id, l.connection_id, $3, $2 FROM desk.live_access l
                  WHERE l.tenant_id = desk.current_tenant() AND l.account_id = $1
                    AND l.connection_id IS NOT NULL
                 ON CONFLICT (tenant_id, connection_id, stream) DO UPDATE
                   SET cursor_value = excluded.cursor_value, updated_at = now()",
            )
            .bind(account.as_uuid())
            .bind(&value)
            .bind(LIVE_VERIFIED_STREAM)
            .execute(&mut **tx)
            .await?;
            Ok(())
        }
        .boxed()
    })
    .await
}

/// Review B: whether the live account's current binding (its live_access connection to Alpaca
/// live, not withdrawn) still names the account the live keys were verified to reach. A database
/// read only, no venue call; anything missing is `false` (fail closed). Entries only: exits never
/// ask.
pub async fn live_verified_matches(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
) -> Result<bool, StorageError> {
    let mut tx = tx::scoped_read(pool, tenant).await?;
    let matches: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.live_access l
           JOIN desk.broker_connection c
             ON c.tenant_id = l.tenant_id AND c.connection_id = l.connection_id
           JOIN desk.broker_cursor b
             ON b.tenant_id = c.tenant_id AND b.connection_id = c.connection_id AND b.stream = $2
          WHERE l.tenant_id = desk.current_tenant() AND l.account_id = $1
            AND c.broker = 'alpaca' AND c.environment = 'live'
            AND c.support_status <> 'withdrawn'
            AND b.cursor_value <> '' AND b.cursor_value = c.external_account_ref)",
    )
    .bind(account.as_uuid())
    .bind(LIVE_VERIFIED_STREAM)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(matches)
}

fn unreadable_ref(activity_id: &str) -> String {
    format!("venue:fill:{activity_id}")
}

/// FIX3-EXEC: one fill activity of a desk order (or of an order the venue does not show) that the
/// adapter could not read. It is never booked; a critical `schema_drift` break names it, and while
/// the break is open [`unreadable_fills`] holds the fill cursor at it, so that every sweep lists it
/// again. The rest of the listing is booked as usual.
pub async fn note_unreadable_fill(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    activity: &brokers::UnreadableFill,
) -> Result<bool, StorageError> {
    let activity = activity.clone();
    tx::with_retry(pool, tenant, move |tx| {
        let activity = activity.clone();
        async move {
            let env = account_env(tx, tenant, account).await?;
            positions::open_break(
                tx,
                tenant,
                account,
                env,
                "schema_drift",
                "critical",
                &unreadable_ref(&activity.activity_id),
                json!({ "activity": activity,
                        "problem": "A fill activity of a desk order could not be read: it is not \
                                    booked and the venue's listing is read again from it." }),
            )
            .await
        }
        .boxed()
    })
    .await
}

/// The open unreadable-fill breaks of `account`: `(activity id, venue time if known)`.
pub async fn unreadable_fills(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
) -> Result<Vec<(String, Option<chrono::DateTime<chrono::Utc>>)>, StorageError> {
    let mut tx = tx::scoped_read(pool, tenant).await?;
    let rows: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT details->'activity'->>'activity_id', details->'activity'->>'venue_time'
           FROM desk.reconciliation_break
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND status = 'open'
            AND kind = 'schema_drift' AND details->>'ref' LIKE 'venue:fill:%'
          ORDER BY 1",
    )
    .bind(account.as_uuid())
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(|(id, at)| {
            let at = at
                .and_then(|a| chrono::DateTime::parse_from_rfc3339(&a).ok())
                .map(|a| a.with_timezone(&chrono::Utc));
            (id, at)
        })
        .collect())
}

/// Resolves the break of an unreadable fill activity the venue now lists readably (a complete
/// listing that covered it did not report it unreadable again).
pub async fn resolve_unreadable_fill(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    activity_id: &str,
) -> Result<(), StorageError> {
    let reference = unreadable_ref(activity_id);
    tx::with_retry(pool, tenant, move |tx| {
        let reference = reference.clone();
        async move {
            positions::resolve_break(
                tx,
                account,
                "schema_drift",
                &reference,
                "the venue lists the fill activity readably",
            )
            .await
        }
        .boxed()
    })
    .await
}

/// Review G: an operator dispositioned the break of a legacy-key fill (V-5). The decision is
/// durable: the execution is recorded as received, decided by the operator, so that no later sync
/// offers it again or reopens its break. Never called without an operator's disposition.
pub(crate) async fn record_operator_decision(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    details: &serde_json::Value,
    disposition: &str,
    break_id: Uuid,
) -> Result<(), StorageError> {
    if details["legacy_key"] != json!(true) {
        return Ok(());
    }
    let (Some(key), Some(digest)) = (
        details["inbox_key"].as_str(),
        details["payload_digest"].as_str(),
    ) else {
        return Ok(());
    };
    sqlx::query(
        "INSERT INTO desk.inbox (tenant_id, consumer, message_key, payload_digest, disposition)
         VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING",
    )
    .bind(tenant.as_uuid())
    .bind(CONSUMER)
    .bind(key)
    .bind(digest)
    .bind(
        json!({ "outcome": "operator_decided", "disposition": disposition,
                  "break_id": break_id }),
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

fn alpaca_env(gateway: GatewayKind) -> Option<Environment> {
    match gateway {
        GatewayKind::AlpacaPaper => Some(Environment::Paper),
        GatewayKind::AlpacaLive => Some(Environment::Live),
        GatewayKind::Simulator | GatewayKind::RobinhoodMcp => None,
    }
}

/// R2-9: where the next sync of a shared broker account's fills starts (an RFC 3339 time the
/// adapter reads as `after`), stored on the account's connection to that venue. `None`: the whole
/// history.
pub async fn fill_cursor(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    gateway: GatewayKind,
) -> Result<Option<String>, StorageError> {
    let Some(env) = alpaca_env(gateway) else {
        return Ok(None);
    };
    let mut tx = tx::scoped_read(pool, tenant).await?;
    let cursor: Option<String> = sqlx::query_scalar(
        "SELECT b.cursor_value FROM desk.broker_cursor b
           JOIN desk.broker_connection c USING (tenant_id, connection_id)
          WHERE c.tenant_id = $1 AND c.account_id = $2 AND c.broker = 'alpaca'
            AND c.environment = $3::desk.environment AND c.support_status <> 'withdrawn'
            AND b.stream = 'fills'
          ORDER BY c.connection_id LIMIT 1",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .bind(env.as_str())
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(cursor)
}

/// Stores [`fill_cursor`], by the writer holding `epoch`. The caller never moves it past a fill
/// that was not booked.
pub async fn save_fill_cursor(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    gateway: GatewayKind,
    after: chrono::DateTime<chrono::Utc>,
    epoch: i64,
) -> Result<(), StorageError> {
    let Some(env) = alpaca_env(gateway) else {
        return Ok(());
    };
    let cursor = after.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    tx::with_retry(pool, tenant, move |tx| {
        let cursor = cursor.clone();
        async move {
            lease::check(tx, account, epoch).await?;
            sqlx::query(
                "INSERT INTO desk.broker_cursor (tenant_id, connection_id, stream, cursor_value)
                 SELECT tenant_id, connection_id, 'fills', $4 FROM desk.broker_connection
                  WHERE tenant_id = $1 AND account_id = $2 AND broker = 'alpaca'
                    AND environment = $3::desk.environment AND support_status <> 'withdrawn'
                 ON CONFLICT (tenant_id, connection_id, stream) DO UPDATE
                   SET cursor_value = excluded.cursor_value, updated_at = now()",
            )
            .bind(tenant.as_uuid())
            .bind(account.as_uuid())
            .bind(env.as_str())
            .bind(&cursor)
            .execute(&mut **tx)
            .await?;
            Ok(())
        }
        .boxed()
    })
    .await
}

/// The reference of a binding break: one per gateway and account.
fn binding_ref(gateway: GatewayKind) -> String {
    format!("binding:{}", gateway.as_str())
}

/// Opens a critical break on an account the worker holds whose shared-venue binding is no longer
/// clear (ambiguous, or gone while the account still has exposure). New exposure is blocked until
/// an operator dispositions it; risk-reducing orders are not affected.
pub async fn open_binding_break(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    gateway: GatewayKind,
    problem: &str,
) -> Result<bool, StorageError> {
    let problem = problem.to_owned();
    tx::with_retry(pool, tenant, move |tx| {
        let problem = problem.clone();
        async move {
            let env: String = sqlx::query_scalar(
                "SELECT environment::text FROM desk.account
                  WHERE tenant_id = $1 AND account_id = $2",
            )
            .bind(tenant.as_uuid())
            .bind(account.as_uuid())
            .fetch_one(&mut **tx)
            .await?;
            positions::open_break(
                tx,
                tenant,
                account,
                env.parse()?,
                "external_activity",
                "critical",
                &binding_ref(gateway),
                json!({ "problem": problem, "gateway": gateway.as_str() }),
            )
            .await
        }
        .boxed()
    })
    .await
}

/// Resolves the binding break of an account once its binding is clear again.
pub async fn resolve_binding_break(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    gateway: GatewayKind,
) -> Result<(), StorageError> {
    tx::with_retry(pool, tenant, move |tx| {
        async move {
            positions::resolve_break(
                tx,
                account,
                "external_activity",
                &binding_ref(gateway),
                "The shared venue is bound to this account again.",
            )
            .await
        }
        .boxed()
    })
    .await
}

/// Opens a critical `external_activity` break under `reference` on an account of a shared venue
/// whose venue state the worker cannot accept (FIX2-EXEC: the live venue not ACTIVE, unreadable
/// or allowing shorts, V-1/V-3; an account routed to a venue that serves another account, V-11).
/// New exposure is blocked; risk-reducing orders are not affected. `false` when it is open
/// already.
pub async fn open_venue_break(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    reference: &str,
    problem: &str,
) -> Result<bool, StorageError> {
    let (reference, problem) = (reference.to_owned(), problem.to_owned());
    tx::with_retry(pool, tenant, move |tx| {
        let (reference, problem) = (reference.clone(), problem.clone());
        async move {
            let env = account_env(tx, tenant, account).await?;
            positions::open_break(
                tx,
                tenant,
                account,
                env,
                "external_activity",
                "critical",
                &reference,
                json!({ "problem": problem }),
            )
            .await
        }
        .boxed()
    })
    .await
}

/// Resolves the [`open_venue_break`] of `reference` once the venue state is acceptable again.
pub async fn resolve_venue_break(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    reference: &str,
    disposition: &str,
) -> Result<(), StorageError> {
    let (reference, disposition) = (reference.to_owned(), disposition.to_owned());
    tx::with_retry(pool, tenant, move |tx| {
        let (reference, disposition) = (reference.clone(), disposition.clone());
        async move {
            positions::resolve_break(tx, account, "external_activity", &reference, &disposition)
                .await
        }
        .boxed()
    })
    .await
}

/// The fills of a venue listing that were never received with these terms.
pub async fn unseen(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    fills: &[brokers::BrokerFill],
) -> Result<Vec<brokers::BrokerFill>, StorageError> {
    let mut tx = tx::scoped_read(pool, tenant).await?;
    let mut out = Vec::new();
    for fill in fills {
        let intent = match &fill.client_order_id {
            Some(c) => {
                sqlx::query_as::<_, (Uuid, String)>(
                    "SELECT intent_id, gateway FROM desk.order_intent
                      WHERE tenant_id = $1 AND account_id = $2 AND client_order_id = $3",
                )
                .bind(tenant.as_uuid())
                .bind(account.as_uuid())
                .bind(c)
                .fetch_optional(&mut *tx)
                .await?
            }
            None => None,
        };
        let key = match intent {
            Some((id, gateway)) if gateway == "simulator" => {
                format!("{id}:{}", fill.execution_id)
            }
            _ => format!("{account}:{}", fill.execution_id),
        };
        if inbox_digest(&mut tx, &key).await?.as_deref() != Some(digest(fill).as_str()) {
            out.push(fill.clone());
        }
    }
    tx.commit().await?;
    Ok(out)
}

/// A fee charged on top of an execution already booked for `run`: journal, cash and a new receipt
/// revision. Returns `false` when this correction was already booked.
pub async fn book_fee_correction(
    pool: &PgPool,
    tenant: TenantId,
    run: RunId,
    execution_id: &str,
    extra_fee: Decimal,
) -> Result<bool, StorageError> {
    let execution = execution_id.to_owned();
    tx::with_retry(pool, tenant, move |tx| {
        let execution = execution.clone();
        async move { fee_tx(tx, tenant, run, &execution, extra_fee, None, None).await }.boxed()
    })
    .await
}

async fn correction_seen(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    key: &str,
) -> Result<bool, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.inbox
          WHERE tenant_id = $1 AND consumer = $2 AND message_key = $3)",
    )
    .bind(tenant.as_uuid())
    .bind(CORRECTIONS)
    .bind(key)
    .fetch_one(&mut **tx)
    .await?)
}

async fn receive_correction(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    key: &str,
    fee: Decimal,
    outcome: &str,
) -> Result<(), StorageError> {
    receive(
        tx,
        tenant,
        CORRECTIONS,
        key,
        &canonical_digest(&json!({ "fee": fee.normalize().to_string() })),
        json!({ "outcome": outcome }),
    )
    .await
}

/// When a venue fee activity happened: the venue's own `transaction_time` when it sent one
/// (`BrokerFeeCorrection::transaction_time`), else the instant stamped in the activity id
/// `YYYYMMDDHHMMSSmmm::<unique>`. The stamp is read as America/New_York wall time (Alpaca's
/// documented example: id `20190524113406977::...` with `transaction_time` 15:34:06.977Z),
/// converted by the database's own time zone data so that daylight saving is right. NEEDS
/// VERIFICATION against the real API: no test here reaches Alpaca; whether a FEE activity
/// carries `transaction_time`, and the zone of the id stamp, are unconfirmed.
async fn activity_instant(
    tx: &mut Tx<'_>,
    transaction_time: Option<chrono::DateTime<chrono::Utc>>,
    activity: &str,
) -> Result<Option<chrono::DateTime<chrono::Utc>>, StorageError> {
    if transaction_time.is_some() {
        return Ok(transaction_time);
    }
    let Some((stamp, _)) = activity.split_once("::") else {
        return Ok(None);
    };
    if stamp.len() != 17 || !stamp.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(None);
    }
    let Some(time) = chrono::NaiveDateTime::parse_from_str(&stamp[..14], "%Y%m%d%H%M%S").ok()
    else {
        return Ok(None);
    };
    let Ok(millis) = stamp[14..].parse::<i64>() else {
        return Ok(None);
    };
    let local = time + TimeDelta::milliseconds(millis);
    Ok(Some(
        sqlx::query_scalar("SELECT $1::timestamp AT TIME ZONE 'America/New_York'")
            .bind(local)
            .fetch_one(&mut **tx)
            .await?,
    ))
}

/// The journal and cash of a fee no run is charged with. Returns `false` when the venue activity is
/// already in the books, whether at account level or on an execution.
async fn book_account_fee(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    activity: &str,
    fee: Decimal,
    at: chrono::DateTime<chrono::Utc>,
) -> Result<bool, StorageError> {
    let Some(journal) = ::ledger::venue_fee(account, activity, fee, at) else {
        return Ok(false);
    };
    // The key `post_fee_correction` gives the same activity on an execution ends like this.
    let attributed: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.journal_transaction
          WHERE tenant_id = $1 AND account_id = $2 AND kind = 'adjustment'
            AND starts_with(source_key, 'fee:') AND right(source_key, length($3)) = $3)",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .bind(format!(":{activity}@{account}"))
    .fetch_one(&mut **tx)
    .await?;
    if attributed || !insert_journal(tx, tenant, account, env, &journal).await? {
        return Ok(false);
    }
    move_cash(tx, account, None, -fee, Decimal::ZERO).await?;
    check_cash(tx, tenant, account, env).await?;
    Ok(true)
}

/// R2-13: a venue fee activity that the venue canceled after the desk booked it. Every journal of
/// that activity (expensed at account level, or charged to a run's execution) is reversed once,
/// its cash returned (to the mandate allocation too for a run's fee) and the run's receipt
/// settled again. Returns `false` when nothing of it was booked or it is already reversed. By the
/// writer holding `epoch`.
pub async fn reverse_venue_fee_fenced(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    activity: &str,
    epoch: i64,
) -> Result<bool, StorageError> {
    let activity = activity.to_owned();
    tx::with_retry(pool, tenant, move |tx| {
        let activity = activity.clone();
        async move {
            lease::check(tx, account, epoch).await?;
            reverse_fee_tx(tx, tenant, account, &activity).await
        }
        .boxed()
    })
    .await
}

async fn reverse_fee_tx(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    activity: &str,
) -> Result<bool, StorageError> {
    sqlx::query("SELECT 1 FROM desk.account WHERE tenant_id = $1 AND account_id = $2 FOR UPDATE")
        .bind(tenant.as_uuid())
        .bind(account.as_uuid())
        .execute(&mut **tx)
        .await?;
    let env = account_env(tx, tenant, account).await?;
    type Journal = (
        Uuid,
        String,
        Option<Uuid>,
        Option<Uuid>,
        chrono::DateTime<chrono::Utc>,
    );
    // The keys `book_account_fee` and `post_fee_correction` give the activity.
    let journals: Vec<Journal> = sqlx::query_as(
        "SELECT j.journal_id, j.source_key, j.mandate_id, j.run_id, j.occurred_at
           FROM desk.journal_transaction j
          WHERE j.tenant_id = $1 AND j.account_id = $2
            AND (j.source_key = $3
                 OR (j.kind = 'adjustment' AND starts_with(j.source_key, 'fee:')
                     AND right(j.source_key, length($4)) = $4))
            AND NOT EXISTS (SELECT 1 FROM desk.journal_transaction r
                             WHERE r.tenant_id = j.tenant_id
                               AND r.source_key = 'reversal:' || j.source_key)
          ORDER BY j.occurred_at, j.journal_id",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .bind(format!("venue_fee:{account}:{activity}"))
    .bind(format!(":{activity}@{account}"))
    .fetch_all(&mut **tx)
    .await?;
    let mut reversed = false;
    for (journal_id, source_key, mandate, run, occurred_at) in journals {
        type Line = (String, Decimal, Option<Uuid>, Option<String>);
        let lines: Vec<Line> = sqlx::query_as(
            "SELECT ledger_account, amount, mandate_id, instrument_id FROM desk.posting
              WHERE tenant_id = $1 AND journal_id = $2 ORDER BY line",
        )
        .bind(tenant.as_uuid())
        .bind(journal_id)
        .fetch_all(&mut **tx)
        .await?;
        let original = ::ledger::JournalEntry {
            source_key: source_key.clone(),
            kind: ::ledger::JournalKind::Adjustment,
            occurred_at,
            mandate_id: mandate.map(MandateId::from_uuid),
            run_id: run.map(RunId::from_uuid),
            postings: lines
                .into_iter()
                .map(|(account, amount, mandate, instrument)| ::ledger::Posting {
                    account,
                    amount,
                    currency: domain::money::Currency::Usd,
                    mandate_id: mandate.map(MandateId::from_uuid),
                    instrument_id: instrument,
                })
                .collect(),
        };
        // The cash the fee took, given back.
        let refund: Decimal = -original
            .postings
            .iter()
            .filter(|p| p.account == ::ledger::CASH_TRADE_DATE)
            .map(|p| p.amount)
            .sum::<Decimal>();
        // Dated like the fee it takes back: the same loss day, and a receipt that nets to zero.
        let reversal = ::ledger::reversal(&original, format!("reversal:{source_key}"), occurred_at);
        if !insert_journal(tx, tenant, account, env, &reversal).await? {
            continue;
        }
        move_cash(tx, account, mandate, refund, Decimal::ZERO).await?;
        if let Some(run) = run {
            crate::settlement::settle_receipt(tx, tenant, RunId::from_uuid(run)).await?;
        }
        reversed = true;
    }
    if reversed {
        check_cash(tx, tenant, account, env).await?;
    }
    // A fee only flagged (never journalled) needs no reversal, only its flag resolved.
    positions::resolve_break(
        tx,
        account,
        "external_activity",
        &format!("{account}:fee:{activity}"),
        "The venue canceled the fee.",
    )
    .await?;
    Ok(reversed)
}

/// Whether the venue activity is already expensed at account level.
async fn expensed_on_account(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    activity: &str,
) -> Result<bool, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.journal_transaction
          WHERE tenant_id = $1 AND source_key = $2)",
    )
    .bind(tenant.as_uuid())
    .bind(format!("venue_fee:{account}:{activity}"))
    .fetch_one(&mut **tx)
    .await?)
}

async fn fee_tx(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run_id: RunId,
    execution_id: &str,
    fee: Decimal,
    correction_id: Option<&str>,
    epoch: Option<i64>,
) -> Result<bool, StorageError> {
    let run = positions::load_run(tx, run_id).await?;
    if let Some(epoch) = epoch {
        lease::check(tx, run.account, epoch).await?;
    }
    sqlx::query("SELECT 1 FROM desk.account WHERE tenant_id = $1 AND account_id = $2 FOR UPDATE")
        .bind(tenant.as_uuid())
        .bind(run.account.as_uuid())
        .execute(&mut **tx)
        .await?;
    let row = sqlx::query(
        "SELECT e.broker_execution_id, e.side, e.instrument_id, e.quantity, e.price_usd,
                e.venue_time, i.mandate_id, i.intent_id
           FROM desk.execution e
           JOIN desk.order_intent i USING (tenant_id, account_id, environment, intent_id)
          WHERE e.tenant_id = $1 AND i.run_id = $2
            AND e.broker_execution_id IN ($3, $3 || '@' || i.intent_id::text)",
    )
    .bind(tenant.as_uuid())
    .bind(run_id.as_uuid())
    .bind(execution_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("execution"))?;
    let stored: String = row.try_get("broker_execution_id")?;
    let intent: Uuid = row.try_get("intent_id")?;
    // Without a venue id, equal amounts on one execution are taken for one correction.
    let key = match correction_id {
        Some(id) => format!("{intent}:{execution_id}:{id}"),
        None => format!("{intent}:{execution_id}:{}", fee.normalize()),
    };
    if correction_seen(tx, tenant, &key).await? {
        return Ok(false);
    }
    // First listed without its execution: the books have it, and it is not charged again.
    if let Some(activity) = correction_id {
        if expensed_on_account(tx, tenant, run.account, activity).await? {
            return Ok(false);
        }
    }
    receive_correction(tx, tenant, &key, fee, "booked").await?;
    let mandate = row
        .try_get::<Option<Uuid>, _>("mandate_id")?
        .unwrap_or_else(|| run.mandate.as_uuid());
    let fact = ExecutionFact {
        execution_id: stored,
        instrument_id: row.try_get("instrument_id")?,
        side: if row.try_get::<String, _>("side")? == "buy" {
            Side::Buy
        } else {
            Side::Sell
        },
        qty: row.try_get("quantity")?,
        price: row.try_get("price_usd")?,
        fee,
        at: row.try_get("venue_time")?,
        mandate_id: MandateId::from_uuid(mandate),
        run_id: Some(run_id),
    };
    let correction =
        correction_id.map_or_else(|| format!("late:{}", fee.normalize()), str::to_owned);
    if !post_fee_correction(tx, tenant, run.account, run.env, &fact, &correction).await? {
        return Ok(false);
    }
    move_cash(tx, run.account, Some(mandate), -fee, Decimal::ZERO).await?;
    crate::settlement::settle_receipt(tx, tenant, run_id).await?;
    check_cash(tx, tenant, run.account, run.env).await?;
    Ok(true)
}

/// Where a venue order belongs: the account, and the run whose clock dates its fills.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OrderOwner {
    pub account_id: AccountId,
    pub intent_id: IntentId,
    pub run_id: Option<RunId>,
}

/// The tenant's order with this client order id, if the desk sent one.
pub async fn order_owner(
    pool: &PgPool,
    tenant: TenantId,
    client_order_id: &str,
) -> Result<Option<OrderOwner>, StorageError> {
    let mut tx = tx::scoped_read(pool, tenant).await?;
    let row: Option<(Uuid, Uuid, Option<Uuid>)> = sqlx::query_as(
        "SELECT account_id, intent_id, run_id FROM desk.order_intent
          WHERE tenant_id = $1 AND client_order_id = $2",
    )
    .bind(tenant.as_uuid())
    .bind(client_order_id)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(row.map(|(account, intent, run)| OrderOwner {
        account_id: AccountId::from_uuid(account),
        intent_id: IntentId::from_uuid(intent),
        run_id: run.map(RunId::from_uuid),
    }))
}

/// Whether a fill reported by a shared broker account is to be booked on `account`: its own order,
/// or an external execution on a standard account since that account was opened (earlier history is
/// part of the opening cash).
pub async fn belongs_to_account(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    fill: &brokers::BrokerFill,
) -> Result<bool, StorageError> {
    belongs_to_account_on(pool, tenant, account, fill, GatewayKind::AlpacaPaper).await
}

/// [`belongs_to_account`] for the broker account of `gateway`: Alpaca paper or Alpaca live.
pub async fn belongs_to_account_on(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    fill: &brokers::BrokerFill,
    gateway: GatewayKind,
) -> Result<bool, StorageError> {
    // A shared broker account serves one desk account only. While the binding is ambiguous only
    // the account's own orders are booked: they were sent to this venue by its writer. Nobody can
    // tell whose an external execution is (the caller holds a binding break open meanwhile).
    let binding = venue_binding(pool, tenant, account, gateway).await?;
    if binding == VenueBinding::NotBound {
        return Ok(false);
    }
    if let Some(client) = &fill.client_order_id {
        if let Some(owner) = order_owner(pool, tenant, client).await? {
            return Ok(owner.account_id == account);
        }
    }
    if binding != VenueBinding::Bound {
        return Ok(false);
    }
    let mut tx = tx::scoped_read(pool, tenant).await?;
    let opened = opened_at(&mut tx, tenant, account).await?;
    tx.commit().await?;
    Ok(opened.is_some_and(|opened| opened <= fill.venue_time))
}

/// From when a standard account books its shared broker account's activity; anything earlier is
/// part of its opening cash. A paper account: when it was created. A live account: its first GO
/// LIVE, when the opening cash was read from the venue (`live_access_event` is append-only;
/// relock, revoke and expiry clear the account's own unlock time). `None` (a live account never
/// unlocked, or an evaluation account) books no external activity at all.
async fn opened_at(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
) -> Result<Option<chrono::DateTime<chrono::Utc>>, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT CASE WHEN a.environment = 'paper' THEN a.created_at
                     ELSE (SELECT min(e.occurred_at) FROM desk.live_access_event e
                            WHERE e.tenant_id = a.tenant_id AND e.account_id = a.account_id
                              AND e.step = 'unlock') END
           FROM desk.account a
          WHERE a.tenant_id = $1 AND a.account_id = $2 AND a.account_kind = 'standard'",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .flatten())
}

/// The run that owns a booked execution of this account, for a later fee correction.
pub async fn execution_run(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    execution_id: &str,
) -> Result<Option<RunId>, StorageError> {
    let mut tx = tx::scoped_read(pool, tenant).await?;
    let run: Option<Uuid> = sqlx::query_scalar(
        "SELECT i.run_id FROM desk.execution e
           JOIN desk.order_intent i USING (tenant_id, account_id, environment, intent_id)
          WHERE e.tenant_id = $1 AND e.account_id = $2 AND i.run_id IS NOT NULL
            AND e.broker_execution_id IN ($3, $3 || '@' || i.intent_id::text)
          LIMIT 1",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .bind(execution_id)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(run.map(RunId::from_uuid))
}
