//! Owner: task B1. Local books against the ledger and the venue.
//! Task D re-exports `ReconcileReportDto`.
use crate::idempotency::{self, Lookup};
use crate::ledger::ledger_cash;
use crate::positions;
use crate::trace::{self, NewEvent};
use crate::tx::{self, Tx};
use crate::StorageError;
use chrono::{DateTime, Utc};
use domain::enums::{Environment, GatewayKind};
use domain::error::{ApiError, ErrorCode};
use domain::events::EventType;
use domain::ids::{AccountId, RunId, TenantId, UserId};
use domain::money::serde_money2;
use futures::FutureExt;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use uuid::Uuid;

/// OpenAPI `ReconcileReport`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReconcileReportDto {
    pub account_id: AccountId,
    pub balanced: bool,
    #[serde(with = "serde_money2")]
    pub cash_ledger: Decimal,
    #[serde(with = "serde_money2")]
    pub cash_account: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cash_broker: Option<String>,
    pub unknown_submissions: i64,
    pub open_breaks: Vec<OpenBreakDto>,
    pub egress_enabled: bool,
    pub checked_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpenBreakDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub break_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<String>,
}

async fn sweep_tx(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
) -> Result<ReconcileReportDto, StorageError> {
    let (env, available, reserved, egress): (String, Decimal, Decimal, bool) = sqlx::query_as(
        "SELECT environment::text, available_usd, reserved_usd, egress_enabled FROM desk.account
          WHERE tenant_id = $1 AND account_id = $2 FOR UPDATE",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("account"))?;
    let env: Environment = env.parse()?;
    let ledger = ledger_cash(tx, account).await?;
    let cash = available + reserved;
    if cash == ledger {
        for reference in ["sweep", "booking"] {
            positions::resolve_break(tx, account, "cash_mismatch", reference, "cash balances")
                .await?;
        }
    } else {
        positions::open_break(
            tx,
            tenant,
            account,
            env,
            "cash_mismatch",
            "critical",
            "sweep",
            json!({ "cash_account": cash.to_string(), "cash_ledger": ledger.to_string() }),
        )
        .await?;
    }
    // Open lots and open positions must agree for every mandate and instrument.
    let mismatches: Vec<(String, i64, i64)> = sqlx::query_as(
        "WITH held AS (
            SELECT mandate_id, instrument_id, SUM(held_qty)::bigint AS qty FROM desk.position_episode
             WHERE tenant_id = $1 AND account_id = $2 GROUP BY 1, 2),
         lots AS (
            SELECT mandate_id, instrument_id, SUM(quantity_open)::bigint AS qty FROM desk.lot
             WHERE tenant_id = $1 AND account_id = $2 GROUP BY 1, 2)
         SELECT mandate_id::text || ':' || instrument_id, COALESCE(held.qty, 0),
                COALESCE(lots.qty, 0)
           FROM held FULL JOIN lots USING (mandate_id, instrument_id)
          WHERE COALESCE(held.qty, 0) <> COALESCE(lots.qty, 0)",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    // A position the sweep once flagged and now finds in agreement is settled.
    let flagged: Vec<String> = sqlx::query_scalar(
        "SELECT details->>'ref' FROM desk.reconciliation_break
          WHERE tenant_id = $1 AND account_id = $2 AND status = 'open'
            AND kind = 'position_mismatch' AND details->>'ref' LIKE 'sweep:%'",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    for reference in flagged {
        if !mismatches
            .iter()
            .any(|(position, ..)| reference == format!("sweep:{position}"))
        {
            positions::resolve_break(
                tx,
                account,
                "position_mismatch",
                &reference,
                "positions and lots agree",
            )
            .await?;
        }
    }
    for (position, held, lots) in &mismatches {
        positions::open_break(
            tx,
            tenant,
            account,
            env,
            "position_mismatch",
            "critical",
            &format!("sweep:{position}"),
            json!({ "position": held, "lots": lots }),
        )
        .await?;
    }
    let unknown: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM desk.order_intent
          WHERE tenant_id = $1 AND account_id = $2 AND state = 'submission_unknown'",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    let breaks: Vec<(uuid::Uuid, String, String)> = sqlx::query_as(
        "SELECT break_id, kind, severity FROM desk.reconciliation_break
          WHERE tenant_id = $1 AND account_id = $2 AND status = 'open'
          ORDER BY created_at, break_id",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    Ok(ReconcileReportDto {
        account_id: account,
        balanced: cash == ledger && mismatches.is_empty(),
        cash_ledger: ledger,
        cash_account: cash,
        cash_broker: None,
        unknown_submissions: unknown,
        open_breaks: breaks
            .into_iter()
            .map(|(id, kind, severity)| OpenBreakDto {
                break_id: Some(id.to_string()),
                kind: Some(kind),
                severity: Some(severity),
            })
            .collect(),
        egress_enabled: egress,
        checked_at: Utc::now(),
    })
}

/// Compares account cash with the ledger and positions with lots, opening breaks as needed.
pub async fn sweep(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
) -> Result<ReconcileReportDto, StorageError> {
    tx::with_retry(pool, tenant, move |tx| {
        async move { sweep_tx(tx, tenant, account).await }.boxed()
    })
    .await
}

/// Operator egress control. Enabling is refused (409) unless a sweep run now is balanced, nothing
/// is `submission_unknown` and the writer epoch has been bumped since provisioning.
pub async fn set_egress(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    enable: bool,
    disposition: &str,
) -> Result<ReconcileReportDto, StorageError> {
    // The sweep commits first, so that its breaks survive a refusal.
    let report = sweep(pool, tenant, account).await?;
    let disposition = disposition.to_owned();
    tx::with_retry(pool, tenant, move |tx| {
        let disposition = disposition.clone();
        async move {
            let mut report = sweep_tx(tx, tenant, account).await?;
            if enable {
                let epoch: i64 = sqlx::query_scalar(
                    "SELECT writer_epoch FROM desk.account
                      WHERE tenant_id = $1 AND account_id = $2",
                )
                .bind(tenant.as_uuid())
                .bind(account.as_uuid())
                .fetch_one(&mut **tx)
                .await?;
                // A restored database carries the old writer's lapsed lease: the epoch alone
                // does not show that a new writer has fenced it.
                let stale: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM desk.account_writer_lease
                      WHERE tenant_id = $1 AND account_id = $2
                        AND lease_expires_at <= clock_timestamp())",
                )
                .bind(tenant.as_uuid())
                .bind(account.as_uuid())
                .fetch_one(&mut **tx)
                .await?;
                let refusal = if !report.balanced {
                    Some("Reconciliation is not balanced.")
                } else if report.unknown_submissions > 0 {
                    Some("Unresolved submissions remain.")
                } else if epoch <= 1 {
                    Some("The writer epoch has not been bumped.")
                } else if stale {
                    Some("No running writer holds this account.")
                } else {
                    None
                };
                if let Some(message) = refusal {
                    return Err(ApiError::new(ErrorCode::Conflict, message).into());
                }
            }
            sqlx::query(
                "UPDATE desk.account SET egress_enabled = $3
                  WHERE tenant_id = $1 AND account_id = $2",
            )
            .bind(tenant.as_uuid())
            .bind(account.as_uuid())
            .bind(enable)
            .execute(&mut **tx)
            .await?;
            let state = if enable { "enabled" } else { "disabled" };
            crate::activity::log(
                tx,
                tenant,
                "Broker",
                &format!("Broker egress {state}: {disposition}"),
                Utc::now(),
                None,
            )
            .await?;
            report.egress_enabled = enable;
            Ok(report)
        }
        .boxed()
    })
    .await
    .inspect_err(|_| tracing::info!(%account, balanced = report.balanced, "egress change refused"))
}

/// Compares one session of a venue with what was booked for that run: the cash it moved since
/// `opening_cash`, and its positions. A difference opens a critical break; agreement resolves it.
/// Once the run clock has reached the last bar the result is also recorded as the end-of-session
/// statement.
pub async fn compare_venue(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    run: RunId,
    opening_cash: Decimal,
    venue_cash: Decimal,
    venue_positions: &[(String, i64)],
) -> Result<bool, StorageError> {
    let positions_seen = venue_positions.to_vec();
    tx::with_retry(pool, tenant, move |tx| {
        let seen = positions_seen.clone();
        async move {
            let env: String = sqlx::query_scalar(
                "SELECT environment::text FROM desk.account
                  WHERE tenant_id = $1 AND account_id = $2 FOR UPDATE",
            )
            .bind(tenant.as_uuid())
            .bind(account.as_uuid())
            .fetch_one(&mut **tx)
            .await?;
            let env: Environment = env.parse()?;
            let booked: Decimal = sqlx::query_scalar(
                "SELECT COALESCE(SUM(p.amount), 0) FROM desk.posting p
                   JOIN desk.journal_transaction j USING (tenant_id, journal_id)
                  WHERE j.tenant_id = $1 AND j.account_id = $2 AND j.run_id = $3
                    AND p.ledger_account = $4",
            )
            .bind(tenant.as_uuid())
            .bind(account.as_uuid())
            .bind(run.as_uuid())
            .bind(::ledger::CASH_TRADE_DATE)
            .fetch_one(&mut **tx)
            .await?;
            let held: Vec<(String, i64)> = sqlx::query_as(
                "SELECT instrument_id, held_qty FROM desk.position_episode
                  WHERE tenant_id = $1 AND run_id = $2 AND held_qty > 0 ORDER BY 1",
            )
            .bind(tenant.as_uuid())
            .bind(run.as_uuid())
            .fetch_all(&mut **tx)
            .await?;
            let cash_ok = venue_cash - opening_cash == booked;
            if !cash_ok {
                positions::open_break(
                    tx,
                    tenant,
                    account,
                    env,
                    "cash_mismatch",
                    "critical",
                    &format!("venue:{run}"),
                    json!({ "venue_cash_change": (venue_cash - opening_cash).to_string(),
                            "booked_cash_change": booked.to_string() }),
                )
                .await?;
            }
            let mut seen = seen;
            seen.sort();
            let positions_ok = seen == held;
            let reference = format!("venue:{run}");
            for (clean, kind) in [
                (cash_ok, "cash_mismatch"),
                (positions_ok, "position_mismatch"),
            ] {
                if clean {
                    positions::resolve_break(
                        tx,
                        account,
                        kind,
                        &reference,
                        "venue comparison is clean",
                    )
                    .await?;
                }
            }
            mark_rechecked(tx, account, &reference).await?;
            if !positions_ok {
                positions::open_break(
                    tx,
                    tenant,
                    account,
                    env,
                    "position_mismatch",
                    "critical",
                    &format!("venue:{run}"),
                    json!({ "venue": seen, "local": held }),
                )
                .await?;
            }
            let balanced = cash_ok && positions_ok;
            let statement = format!(
                "{}. Cash change: venue {}, books {}. Shares: venue {}, books {}.",
                if balanced { "balanced" } else { "NOT balanced" },
                amount(venue_cash - opening_cash),
                amount(booked),
                shares(&seen),
                shares(&held),
            );
            record_statement(tx, tenant, run, env, &statement).await?;
            Ok(balanced)
        }
        .boxed()
    })
    .await
}

/// What the worker read from a shared broker account (Alpaca paper or live) for
/// [`compare_shared_venue`].
#[derive(Debug, Clone, PartialEq)]
pub struct SharedVenueReading {
    pub cash: Decimal,
    /// Venue positions keyed by the venue's own symbol (`BrokerPosition::venue_key`, R-A 2): the
    /// comparison goes forward from each desk instrument to the venue symbol it maps to. A
    /// position keyed by a desk instrument id is still read for that instrument.
    pub positions: Vec<(String, i64)>,
    /// Client order ids (the original ones) of every order open at the venue.
    pub open_orders: Vec<String>,
}

/// What a point read, by client order id, said about one desk stop the listing did not show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopRead {
    /// The venue still has the order working, or it is filled (the booking path handles that),
    /// or its status is not known to be final: never written off.
    Working,
    /// The venue has no such order, or it ended without filling (canceled, expired, rejected).
    Gone,
}

/// R4-B: what the worker learned beyond the listing, for the lost-stop write-off. The default
/// (no checks) never writes a stop off: a missing fact fails closed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VenueChecks {
    /// The open-order listing left out no order it could not read (a schema-drift omission makes
    /// it a failed reading for the write-off, not an absent order).
    pub listing_complete: bool,
    /// The point read of each desk stop the listing did not show, by client order id. A stop whose
    /// read failed has no entry.
    pub stops: BTreeMap<String, StopRead>,
}

/// R4-B: the client order ids of the live account's acknowledged protective stops (and, on
/// paper, those of overnight runs: overnight-paper design 6) that `open_orders` does not list: the ones the worker point-reads before reconcile may write them off.
pub async fn missing_stops(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    open_orders: &[String],
) -> Result<Vec<String>, StorageError> {
    let open_orders = open_orders.to_vec();
    tx::with_retry(pool, tenant, move |tx| {
        let open_orders = open_orders.clone();
        async move {
            let ids: Vec<String> = sqlx::query_scalar(
                "SELECT client_order_id FROM desk.order_intent
                  WHERE tenant_id = desk.current_tenant() AND account_id = $1
                    AND kind = 'protective' AND state IN ('acknowledged','partially_filled')
                    AND (environment = 'live' OR hold_overnight)
                    AND NOT (client_order_id = ANY($2))
                  ORDER BY client_order_id",
            )
            .bind(account.as_uuid())
            .bind(&open_orders)
            .fetch_all(&mut **tx)
            .await?;
            Ok(ids)
        }
        .boxed()
    })
    .await
}

const SHARED_CASH_REF: &str = "venue:shared:cash";

fn shared_position_ref(instrument: &str) -> String {
    format!("venue:shared:{instrument}")
}

fn venue_order_ref(client_order_id: &str) -> String {
    format!("venue:order:{client_order_id}")
}

/// Fee tolerance of the cash comparison: venue regulatory fees leave the broker's cash with the
/// trade but are listed (and booked) as FEE activities later. One dollar plus 0.1% of the sells
/// of the last three days.
async fn cash_tolerance(tx: &mut Tx<'_>, account: AccountId) -> Result<Decimal, StorageError> {
    let sold: Decimal = sqlx::query_scalar(
        "SELECT COALESCE(SUM(quantity * price_usd), 0) FROM desk.execution
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND side = 'sell'
            AND venue_time > clock_timestamp() - interval '3 days'",
    )
    .bind(account.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    Ok(Decimal::ONE + sold * Decimal::new(1, 3))
}

/// Whether an operator resolved this break after `since`: the difference is then accepted and the
/// comparison starts again from the current reading.
async fn accepted_since(
    tx: &mut Tx<'_>,
    account: AccountId,
    kind: &str,
    reference: &str,
    since: DateTime<Utc>,
) -> Result<bool, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.reconciliation_break
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND kind = $2
            AND details->>'ref' = $3 AND status = 'resolved' AND resolved_by IS NOT NULL
            AND resolved_at > $4)",
    )
    .bind(account.as_uuid())
    .bind(kind)
    .bind(reference)
    .bind(since)
    .fetch_one(&mut **tx)
    .await?)
}

/// The venue symbols a desk instrument's shares are held under (R-A 2), going forward through the
/// desk -> venue symbol `map`: a mapped instrument is held under its venue symbol; any other
/// under its own id or its symbol (the part after the venue prefix, `SYN:KITE` -> `KITE`; a plain
/// ticker is itself). A position keyed by the instrument id itself is always read too.
fn venue_keys(map: &BTreeMap<String, String>, instrument: &str) -> Vec<String> {
    let symbol = instrument.rsplit(':').next().unwrap_or(instrument);
    let mut keys = vec![instrument.to_owned()];
    match map.get(instrument).or_else(|| map.get(symbol)) {
        Some(venue) => keys.push(venue.clone()),
        None => keys.push(symbol.to_owned()),
    }
    keys.dedup();
    keys
}

/// The one venue symbol the orders of a desk instrument are sent under, going forward through the
/// desk -> venue symbol `map` the way [`venue_keys`] does (and the Alpaca adapter): the mapped
/// symbol of the instrument id or of its ticker, else the ticker itself.
pub(crate) fn venue_symbol(map: &BTreeMap<String, String>, instrument: &str) -> String {
    let symbol = instrument.rsplit(':').next().unwrap_or(instrument);
    map.get(instrument)
        .or_else(|| map.get(symbol))
        .cloned()
        .unwrap_or_else(|| symbol.to_owned())
}

/// The venue quantity of a desk instrument: the positions under its [`venue_keys`]. When another
/// desk instrument of `held` is held under one of the same venue symbols (a mapped fixture
/// instrument and the plain ticker it maps to; an entry that would hold both at once is refused
/// as `venue_symbol_taken`), the venue's shares are attributed to the books first: this
/// instrument sees what the others' open lots leave, never less than nothing.
fn venue_qty(
    positions: &[(String, i64)],
    map: &BTreeMap<String, String>,
    held: &[(String, i64)],
    instrument: &str,
) -> i64 {
    let keys = venue_keys(map, instrument);
    let total: i64 = positions
        .iter()
        .filter(|(key, _)| keys.contains(key))
        .map(|(_, qty)| qty)
        .sum();
    let others: i64 = held
        .iter()
        .filter(|(other, _)| other != instrument)
        .filter(|(other, _)| venue_keys(map, other).iter().any(|k| keys.contains(k)))
        .map(|(_, qty)| (*qty).max(0))
        .sum();
    if others == 0 {
        total
    } else {
        (total - others).max(0)
    }
}

/// R2-7: compares a shared broker account with the books of the desk account it serves, and
/// returns whether they agree.
/// - Cash: the broker's change since a baseline must match the ledger's change since then, within
///   [`cash_tolerance`]. The baseline is the first reading (paper cash is seeded, not Alpaca's).
/// - Positions: for every instrument the desk has traded on the account, the venue quantity minus
///   the open lots must stay what it was when the instrument was first seen (shares held before
///   the desk traded it are not the desk's). Other venue holdings are not compared.
/// - Open orders: an order open at the venue that is not a live desk order (a leftover stop that
///   could sell shares no longer held, or an order nobody at the desk sent).
///
/// A fill can land between the venue read and the books' sync, so a difference opens a critical
/// break only when the previous comparison saw it too; a clean comparison resolves it. A break
/// an operator resolves restarts that comparison from the current reading.
pub async fn compare_shared_venue(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    reading: &SharedVenueReading,
) -> Result<bool, StorageError> {
    compare_shared_venue_with(pool, tenant, account, reading, &[]).await
}

/// [`compare_shared_venue_with`] for a worker whose adapter sends under `sent_under`, its own
/// desk -> venue symbol map (the configured one extended by the connection's, read at start).
/// The comparison goes forward through it. Where it and the connection's current map disagree
/// it wins: the shares are under the symbol the adapter sent the orders with. The connection's
/// map only fills in what it does not name.
pub async fn compare_shared_venue_mapped(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    reading: &SharedVenueReading,
    order_symbols: &[(String, String)],
    sent_under: &BTreeMap<String, String>,
) -> Result<bool, StorageError> {
    compare_shared_venue_checked(
        pool,
        tenant,
        account,
        reading,
        order_symbols,
        sent_under,
        &VenueChecks::default(),
    )
    .await
}

/// [`compare_shared_venue_mapped`] with what the worker point-read beyond the listing
/// ([`VenueChecks`]); without it a live stop is never written off as lost.
pub async fn compare_shared_venue_checked(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    reading: &SharedVenueReading,
    order_symbols: &[(String, String)],
    sent_under: &BTreeMap<String, String>,
    checks: &VenueChecks,
) -> Result<bool, StorageError> {
    let reading = reading.clone();
    let order_symbols = order_symbols.to_vec();
    let sent_under = sent_under.clone();
    let checks = checks.clone();
    tx::with_retry(pool, tenant, move |tx| {
        let reading = reading.clone();
        let order_symbols = order_symbols.clone();
        let sent_under = sent_under.clone();
        let checks = checks.clone();
        async move {
            compare_shared_tx(
                tx,
                tenant,
                account,
                &reading,
                &order_symbols,
                &sent_under,
                &checks,
            )
            .await
        }
        .boxed()
    })
    .await
}

/// [`compare_shared_venue`] with the venue symbol of each open order, `(client order id, symbol)`.
/// R-A 6, paper accounts only: a foreign open order is a critical break (it blocks entries) only
/// when it carries the desk's `desk-` client id prefix or is on an instrument the desk holds or
/// works; any other is a warning. An order whose symbol is not given is treated as on such an
/// instrument: failing closed. On a live account every foreign open order is critical (M1).
pub async fn compare_shared_venue_with(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    reading: &SharedVenueReading,
    order_symbols: &[(String, String)],
) -> Result<bool, StorageError> {
    let reading = reading.clone();
    let order_symbols = order_symbols.to_vec();
    tx::with_retry(pool, tenant, move |tx| {
        let reading = reading.clone();
        let order_symbols = order_symbols.clone();
        async move {
            compare_shared_tx(
                tx,
                tenant,
                account,
                &reading,
                &order_symbols,
                &BTreeMap::new(),
                &VenueChecks::default(),
            )
            .await
        }
        .boxed()
    })
    .await
}

async fn compare_shared_tx(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    reading: &SharedVenueReading,
    order_symbols: &[(String, String)],
    sent_under: &BTreeMap<String, String>,
    checks: &VenueChecks,
) -> Result<bool, StorageError> {
    let env: String = sqlx::query_scalar(
        "SELECT environment::text FROM desk.account
          WHERE tenant_id = $1 AND account_id = $2 FOR UPDATE",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    let env: Environment = env.parse()?;
    let ledger = ledger_cash(tx, account).await?;
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut **tx)
        .await?;
    // Desk holdings of every instrument the desk traded here.
    let held: Vec<(String, i64)> = sqlx::query_as(
        "WITH traded AS (
            SELECT DISTINCT instrument_id FROM desk.order_intent i
             WHERE i.tenant_id = $1 AND i.account_id = $2
               AND EXISTS (SELECT 1 FROM desk.dispatch_attempt a
                            WHERE a.tenant_id = i.tenant_id AND a.intent_id = i.intent_id)
            UNION
            SELECT DISTINCT instrument_id FROM desk.lot
             WHERE tenant_id = $1 AND account_id = $2 AND quantity_open > 0)
         SELECT t.instrument_id,
                COALESCE((SELECT SUM(l.quantity_open) FROM desk.lot l
                           WHERE l.tenant_id = $1 AND l.account_id = $2
                             AND l.instrument_id = t.instrument_id), 0)::bigint
           FROM traded t ORDER BY 1",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    let live_orders: Vec<String> = sqlx::query_scalar(&format!(
        "SELECT client_order_id FROM desk.order_intent
          WHERE tenant_id = $1 AND account_id = $2 AND state IN {}",
        positions::LIVE_STATES
    ))
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    type Row = (Decimal, Decimal, DateTime<Utc>, bool, Value, Value);
    let row: Option<Row> = sqlx::query_as(
        "SELECT broker_cash_baseline, ledger_cash_baseline, cash_baseline_at,
                cash_baseline_confirmed, position_baseline, pending
           FROM desk.venue_comparison WHERE tenant_id = $1 AND account_id = $2 FOR UPDATE",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let first = row.is_none();
    let (mut broker_base, mut ledger_base, mut cash_at, mut cash_confirmed, mut baseline, previous) =
        row.unwrap_or((reading.cash, ledger, now, false, json!({}), json!({})));
    if !first && accepted_since(tx, account, "cash_mismatch", SHARED_CASH_REF, cash_at).await? {
        (broker_base, ledger_base, cash_at, cash_confirmed) = (reading.cash, ledger, now, false);
    }
    // Cash.
    let tolerance = cash_tolerance(tx, account).await?;
    let cash_diff = (reading.cash - broker_base) - (ledger - ledger_base);
    if !cash_confirmed && !first {
        if cash_diff.abs() <= tolerance {
            cash_confirmed = true;
        } else {
            (broker_base, ledger_base, cash_at) = (reading.cash, ledger, now);
        }
    }
    let cash_off = cash_confirmed && cash_diff.abs() > tolerance;
    // The desk -> venue symbol map (R-A 2): the connection's own, overridden by the one the
    // worker's adapter actually sends under (read at its start: the shares are where it sent
    // the orders, whatever the connection says now). A venue position is reported under the venue's symbol, and a
    // foreign order under the venue's own symbol (a mapped fixture instrument, SYN:KITE -> SLB)
    // can sell the desk's shares as well as one reported under the instrument id. A connection
    // map that cannot be read leaves every foreign order critical (when in doubt, critical); the
    // positions are then compared through the worker's map alone.
    let (mut venue_symbols, map_readable) =
        match crate::connections::alpaca_symbol_map(tx, account, env).await {
            Ok(map) => (map, true),
            Err(_) => (BTreeMap::new(), false),
        };
    venue_symbols.extend(sent_under.clone());
    // Positions.
    let mut position_diffs = serde_json::Map::new();
    for (instrument, desk_qty) in &held {
        let venue = venue_qty(&reading.positions, &venue_symbols, &held, instrument);
        let reference = shared_position_ref(instrument);
        let seen = &baseline[instrument.as_str()];
        let since = seen["at"]
            .as_str()
            .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
            .map(|at| at.with_timezone(&Utc));
        let reset = match since {
            None => true,
            Some(at) => accepted_since(tx, account, "position_mismatch", &reference, at).await?,
        };
        let offset = seen["offset"].as_i64().unwrap_or(0);
        let diff = venue - desk_qty - offset;
        let confirmed = seen["confirmed"].as_bool().unwrap_or(false);
        if reset || (!confirmed && diff != 0) {
            // An operator accepted the difference (a disposition after the baseline): the new
            // baseline is marked so, and a venue short of the books keeps capping desk sells
            // until it is confirmed (FIX3: a write-off never lifts the sell cap while the books
            // still show the shares; see `dispatch::venue_short`).
            let accepted = (since.is_some() && reset)
                || (!reset && seen["accepted"].as_bool().unwrap_or(false));
            baseline[instrument.as_str()] = json!({ "offset": venue - desk_qty,
                                                    "at": now.to_rfc3339(), "confirmed": false,
                                                    "accepted": accepted });
            continue;
        }
        if !confirmed {
            baseline[instrument.as_str()]["confirmed"] = json!(true);
        }
        if diff != 0 {
            position_diffs.insert(
                instrument.clone(),
                json!({ "venue": venue, "desk": desk_qty, "offset": offset }),
            );
        }
    }
    // Open orders.
    let mut leftovers: Vec<String> = reading
        .open_orders
        .iter()
        .filter(|client| !live_orders.contains(client))
        .cloned()
        .collect();
    leftovers.sort();
    leftovers.dedup();
    let mut pending = json!({
        "cash": cash_off.then(|| cash_diff.to_string()),
        "positions": position_diffs,
        "orders": leftovers,
    });
    // Live readiness: unprotected shares and the GO LIVE baseline (live account only).
    if env == Environment::Live {
        pending["live"] = compare_live(
            tx,
            tenant,
            account,
            reading,
            &held,
            &venue_symbols,
            &previous["live"],
            checks,
            tolerance,
            now,
        )
        .await?;
    } else {
        let (unprotected, stop_missing, _) = protection_check(
            tx,
            tenant,
            account,
            env,
            reading,
            &previous["overnight"],
            checks,
            now,
        )
        .await?;
        if !unprotected.is_empty() || !stop_missing.is_empty() {
            pending["overnight"] =
                json!({ "unprotected": unprotected, "stop_missing": stop_missing });
        }
    }
    // Cash break.
    if cash_off && previous["cash"].is_string() {
        positions::open_break(
            tx,
            tenant,
            account,
            env,
            "cash_mismatch",
            "critical",
            SHARED_CASH_REF,
            json!({ "venue_cash_change": (reading.cash - broker_base).to_string(),
                    "booked_cash_change": (ledger - ledger_base).to_string(),
                    "venue_cash": reading.cash.to_string(), "baseline_at": cash_at }),
        )
        .await?;
    } else if !cash_off {
        positions::resolve_break(
            tx,
            account,
            "cash_mismatch",
            SHARED_CASH_REF,
            "venue comparison is clean",
        )
        .await?;
    }
    // Position breaks.
    for (instrument, detail) in &position_diffs {
        if previous["positions"].get(instrument).is_some() {
            positions::open_break(
                tx,
                tenant,
                account,
                env,
                "position_mismatch",
                "critical",
                &shared_position_ref(instrument),
                json!({ "instrument_id": instrument, "venue": detail["venue"],
                        "local": detail["desk"], "offset": detail["offset"] }),
            )
            .await?;
        }
    }
    // V-3 leftover: a stop working more shares than the venue now holds is shrunk to them.
    // Every traded instrument: after a write-off the difference is in the baseline, not in
    // `position_diffs`, and a refused shrink must still be asked again (`venue_short` decides).
    for (instrument, _) in &held {
        shrink_oversized_stops(tx, account, instrument).await?;
    }
    let flagged: Vec<String> = sqlx::query_scalar(
        "SELECT details->>'ref' FROM desk.reconciliation_break
          WHERE tenant_id = $1 AND account_id = $2 AND status = 'open'
            AND ((kind = 'position_mismatch' AND details->>'ref' LIKE 'venue:shared:%')
              OR (kind = 'external_activity' AND details->>'ref' LIKE 'venue:order:%'))",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    for reference in flagged {
        let still = match reference.strip_prefix("venue:order:") {
            Some(client) => leftovers.iter().any(|l| l == client),
            None => position_diffs
                .keys()
                .any(|i| shared_position_ref(i) == reference),
        };
        if !still {
            let kind = if reference.starts_with("venue:order:") {
                "external_activity"
            } else {
                "position_mismatch"
            };
            positions::resolve_break(tx, account, kind, &reference, "venue comparison is clean")
                .await?;
        }
    }
    // Order breaks.
    let seen_before: Vec<&str> = previous["orders"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    // Instruments the desk holds or works: a foreign order there could sell or buy its shares.
    let worked: Vec<String> = sqlx::query_scalar(&format!(
        "SELECT DISTINCT instrument_id FROM desk.order_intent
          WHERE tenant_id = $1 AND account_id = $2 AND state IN {}",
        positions::LIVE_STATES
    ))
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    let ours = |instrument: &str| {
        if !map_readable {
            return true;
        }
        let bare = |i: &str| i.rsplit(':').next().unwrap_or(i).to_owned();
        let wanted = [instrument.to_owned(), bare(instrument)];
        held.iter()
            .filter(|(_, qty)| *qty > 0)
            .map(|(i, _)| i)
            .chain(worked.iter())
            .any(|i| {
                let names = [
                    Some(i.clone()),
                    Some(bare(i)),
                    venue_symbols.get(i).cloned(),
                    venue_symbols.get(&bare(i)).cloned(),
                ];
                names.iter().flatten().any(|n| wanted.contains(n))
            })
    };
    for client in leftovers
        .iter()
        .filter(|c| seen_before.contains(&c.as_str()))
    {
        // M1: only an account that is explicitly paper has the relaxed rule. On a live account
        // (or any environment that is not paper) every foreign open order is critical, as it
        // always was: it blocks entries until an operator has looked at it.
        let severity = if env != Environment::Paper || client.starts_with("desk-") {
            "critical"
        } else {
            match order_symbols.iter().find(|(c, _)| c == client) {
                Some((_, symbol)) if !ours(symbol) => "warning",
                _ => "critical",
            }
        };
        if severity == "critical" {
            // The desk may have come to hold or work the instrument since a warning was raised.
            sqlx::query(
                "UPDATE desk.reconciliation_break SET severity = 'critical'
                  WHERE tenant_id = $1 AND account_id = $2 AND status = 'open'
                    AND kind = 'external_activity' AND severity <> 'critical'
                    AND details->>'ref' = $3",
            )
            .bind(tenant.as_uuid())
            .bind(account.as_uuid())
            .bind(venue_order_ref(client))
            .execute(&mut **tx)
            .await?;
        }
        positions::open_break(
            tx,
            tenant,
            account,
            env,
            "external_activity",
            severity,
            &venue_order_ref(client),
            json!({ "open_venue_order": client,
                    "problem": "An order is open at the venue that is not a live desk order." }),
        )
        .await?;
    }
    sqlx::query(
        "INSERT INTO desk.venue_comparison (tenant_id, account_id, environment,
           broker_cash_baseline, ledger_cash_baseline, cash_baseline_at, position_baseline,
           pending, compared_at, cash_baseline_confirmed)
         VALUES ($1, $2, $3::desk.environment, $4, $5, $6, $7, $8, $9, $10)
         ON CONFLICT (tenant_id, account_id) DO UPDATE
           SET broker_cash_baseline = excluded.broker_cash_baseline,
               ledger_cash_baseline = excluded.ledger_cash_baseline,
               cash_baseline_at = excluded.cash_baseline_at,
               cash_baseline_confirmed = excluded.cash_baseline_confirmed,
               position_baseline = excluded.position_baseline,
               pending = excluded.pending, compared_at = excluded.compared_at",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .bind(env.as_str())
    .bind(broker_base)
    .bind(ledger_base)
    .bind(cash_at)
    .bind(&baseline)
    .bind(&pending)
    .bind(now)
    .bind(cash_confirmed)
    .execute(&mut **tx)
    .await?;
    Ok(!cash_off && position_diffs.is_empty() && leftovers.is_empty())
}

/// The `details.ref` of the `live_baseline_drift` break.
pub const DRIFT_REF: &str = "live_baseline:drift";

fn foreign_ref(symbol: &str) -> String {
    format!("live_baseline:foreign:{symbol}")
}

/// The unprotected-shares check and the lost-stop write-off (LS1-3, R4-B) of the account's open
/// positions in `env`: every live one, and on paper only those of runs that hold overnight
/// (overnight-paper design 6: the stop resting across the gap is checked at every reading, so at
/// the open too). Returns the unprotected runs and the stops found gone (both for the next
/// reading), and the open positions checked as (run, instrument, held).
#[allow(clippy::too_many_arguments)]
async fn protection_check(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    reading: &SharedVenueReading,
    previous: &Value,
    checks: &VenueChecks,
    now: DateTime<Utc>,
) -> Result<(Vec<String>, Vec<Uuid>, Vec<(Uuid, String, i64)>), StorageError> {
    use domain::live::break_kind;
    let problem = match env {
        Environment::Live => "A live position has no protective stop at the broker.",
        Environment::Paper => "An overnight position has no protective stop at the broker.",
    };
    // Unprotected shares.
    let episodes: Vec<(Uuid, String, i64)> = sqlx::query_as(
        "SELECT run_id, instrument_id, held_qty FROM desk.position_episode
          WHERE tenant_id = desk.current_tenant() AND account_id = $1
            AND environment = $2::desk.environment AND state <> 'closed' AND held_qty > 0
            AND ($2 = 'live' OR run_id IN (
                 SELECT run_id FROM desk.workflow_run
                  WHERE tenant_id = desk.current_tenant() AND hold_overnight))
          ORDER BY run_id",
    )
    .bind(account.as_uuid())
    .bind(env.as_str())
    .fetch_all(&mut **tx)
    .await?;
    let mut unprotected: Vec<String> = Vec::new();
    let mut unprotected_detail = serde_json::Map::new();
    for (run, instrument, qty) in &episodes {
        let covered: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(leaves_qty), 0)::bigint FROM desk.order_intent
              WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND kind = 'protective'
                AND state IN ('acknowledged','partially_filled','replace_pending')
                AND client_order_id = ANY($2)",
        )
        .bind(run)
        .bind(&reading.open_orders)
        .fetch_one(&mut **tx)
        .await?;
        let exiting: i64 = sqlx::query_scalar(&format!(
            "SELECT COALESCE(SUM(leaves_qty), 0)::bigint FROM desk.order_intent
              WHERE tenant_id = desk.current_tenant() AND run_id = $1
                AND kind IN ('exit','flatten') AND state IN {}",
            positions::LIVE_STATES
        ))
        .bind(run)
        .fetch_one(&mut **tx)
        .await?;
        if covered + exiting < *qty {
            unprotected.push(run.to_string());
            unprotected_detail.insert(
                run.to_string(),
                json!({ "instrument_id": instrument, "held_qty": qty,
                        "stop_at_venue_qty": covered, "exit_working_qty": exiting }),
            );
        }
    }
    let seen_before: Vec<&str> = previous["unprotected"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    // R4-B: the stops of unprotected runs the venue's listing lacks and a point read found gone
    // (not found, or ended without filling). A write-off needs the same stop gone on two
    // readings in a row: this reading's set is kept in `pending` for the next.
    let mut stop_missing: Vec<Uuid> = Vec::new();
    for run in &unprotected {
        if let Ok(run_id) = run.parse::<Uuid>() {
            stop_missing.extend(gone_stops(tx, account, run_id, reading, checks).await?);
        }
    }
    let stop_missing_before: Vec<Uuid> = previous["stop_missing"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str()?.parse::<Uuid>().ok())
                .collect()
        })
        .unwrap_or_default();
    let confirmed_lost: Vec<Uuid> = stop_missing
        .iter()
        .filter(|i| stop_missing_before.contains(i))
        .copied()
        .collect();
    for run in &unprotected {
        if seen_before.contains(&run.as_str()) {
            let opened = positions::open_break(
                tx,
                tenant,
                account,
                env,
                break_kind::UNPROTECTED_POSITION,
                break_kind::CRITICAL,
                run,
                json!({ "run_id": run, "position": unprotected_detail[run.as_str()],
                        "problem": problem }),
            )
            .await?;
            if opened {
                crate::alerts::append_tx(
                    tx,
                    &crate::alerts::NewAlert {
                        account_id: account,
                        kind: crate::alerts::kind::UNPROTECTED_SHARES,
                        severity: crate::alerts::AlertSeverity::Critical,
                        payload: json!({ "run_id": run, "position": unprotected_detail[run.as_str()] }),
                    },
                )
                .await?;
            }
            // LS1-3: the break blocks entries; re-arming the protection is what ends it.
            if let Ok(run_id) = run.parse::<Uuid>() {
                rearm_lost_stops(
                    tx,
                    tenant,
                    account,
                    run_id,
                    &reading.open_orders,
                    &confirmed_lost,
                    now,
                )
                .await?;
            }
        }
    }
    let open_unprotected: Vec<String> = sqlx::query_scalar(
        "SELECT details->>'ref' FROM desk.reconciliation_break
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND status = 'open'
            AND kind = 'unprotected_position'",
    )
    .bind(account.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    for reference in open_unprotected {
        if !unprotected.contains(&reference) {
            positions::resolve_break(
                tx,
                account,
                break_kind::UNPROTECTED_POSITION,
                &reference,
                "protection covers the position",
            )
            .await?;
        }
    }
    Ok((unprotected, stop_missing, episodes))
}

/// Live readiness, one reading of a live account (design M3, B1): returns the `live` part of the
/// comparison's pending state, which the next reading reads back as `previous` (the two-readings
/// grace: a difference that a fill or a stop placement can explain opens a break only when the
/// previous reading saw the same difference).
///
/// - `unprotected_position` (critical): an open live position whose shares are not all covered by
///   a protective order the venue lists as open plus the exits already working. Opened on the
///   second reading in a row. Nothing is cancelled or sent here: exits and the supervisor's own
///   stop placement carry on (entries are what the break blocks).
/// - `live_baseline_drift` (critical): against the newest GO LIVE baseline, a baseline holding
///   that the desk does not trade whose venue quantity moved, a holding of an instrument the desk
///   trades that differs from baseline plus the books, a venue holding that is neither in the
///   baseline nor an instrument the desk traded, or cash that moved while the desk booked no
///   execution since GO LIVE. A disposition by a person of the tenant accepts what is drifting at
///   that moment (the same difference does not reopen).
/// - `foreign_holding` (warning): a baseline holding outside the desk's instruments that is still
///   there. Blocks nothing.
///
/// A venue quantity is read in whole shares, so a difference under one share is no difference.
#[allow(clippy::too_many_arguments)]
async fn compare_live(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    reading: &SharedVenueReading,
    held: &[(String, i64)],
    venue_symbols: &BTreeMap<String, String>,
    previous: &Value,
    checks: &VenueChecks,
    tolerance: Decimal,
    now: DateTime<Utc>,
) -> Result<Value, StorageError> {
    use domain::live::break_kind;
    let whole = |a: Decimal, b: Decimal| (a - b).abs() < Decimal::ONE;
    let (unprotected, stop_missing, episodes) = protection_check(
        tx,
        tenant,
        account,
        Environment::Live,
        reading,
        previous,
        checks,
        now,
    )
    .await?;
    // The GO LIVE baseline.
    let mut drift = serde_json::Map::new();
    if let Some(baseline) = crate::live_baseline::latest(tx, account).await? {
        // An instrument with an open live position is the desk's even before its lots are read.
        let desk_traded = |symbol: &str| {
            held.iter()
                .map(|(i, _)| i)
                .chain(episodes.iter().map(|(_, i, _)| i))
                .any(|i| venue_keys(venue_symbols, i).iter().any(|k| k == symbol))
        };
        let maps_to = |instrument: &str, symbol: &str| {
            venue_keys(venue_symbols, instrument)
                .iter()
                .any(|k| k == symbol)
        };
        let venue_now = |symbol: &str| {
            Decimal::from(
                reading
                    .positions
                    .iter()
                    .filter(|(k, _)| k == symbol)
                    .map(|(_, q)| q)
                    .sum::<i64>(),
            )
        };
        let mut foreign_open: Vec<String> = Vec::new();
        for position in &baseline.positions {
            let symbol = position.symbol.as_str();
            let now_qty = venue_now(symbol);
            let desk_total: i64 = held
                .iter()
                .filter(|(i, _)| maps_to(i, symbol))
                .map(|(_, q)| (*q).max(0))
                .sum();
            let traded = desk_traded(symbol);
            if traded {
                let expected = position.qty + Decimal::from(desk_total);
                if !whole(now_qty, expected) {
                    drift.insert(
                        format!("pos:{symbol}"),
                        json!(format!(
                            "venue {now_qty}, baseline {} plus books {desk_total}",
                            position.qty
                        )),
                    );
                }
            } else {
                if !whole(now_qty, position.qty) {
                    drift.insert(
                        format!("foreign:{symbol}"),
                        json!(format!("venue {now_qty}, baseline {}", position.qty)),
                    );
                }
                if now_qty != Decimal::ZERO {
                    foreign_open.push(foreign_ref(symbol));
                    positions::open_break(
                        tx,
                        tenant,
                        account,
                        Environment::Live,
                        break_kind::FOREIGN_HOLDING,
                        break_kind::WARNING,
                        &foreign_ref(symbol),
                        json!({ "symbol": symbol, "baseline_qty": position.qty.to_string(),
                                "venue_qty": now_qty.to_string(),
                                "problem": "The live account holds shares outside the desk's instruments." }),
                    )
                    .await?;
                }
            }
        }
        // LS1-1: a desk-traded instrument the baseline does not list held nothing at GO LIVE:
        // the venue must show exactly the books (a missing baseline entry counts as 0), so
        // "GO LIVE with no AAPL, books 5, venue 7" (or 3) is drift. This runs on the live
        // reading itself, so the generic comparison's first-sight offset (which absorbs a
        // difference into its own baseline) cannot hide it.
        let mut checked: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for instrument in held
            .iter()
            .map(|(i, _)| i)
            .chain(episodes.iter().map(|(_, i, _)| i))
        {
            let keys = venue_keys(venue_symbols, instrument);
            if baseline.positions.iter().any(|p| keys.contains(&p.symbol)) {
                continue;
            }
            let symbol = venue_symbol(venue_symbols, instrument);
            if !checked.insert(symbol.clone()) {
                continue;
            }
            let now_qty = Decimal::from(
                reading
                    .positions
                    .iter()
                    .filter(|(k, _)| keys.contains(k))
                    .map(|(_, q)| q)
                    .sum::<i64>(),
            );
            let desk_total: i64 = held
                .iter()
                .filter(|(i, _)| {
                    venue_keys(venue_symbols, i)
                        .iter()
                        .any(|k| keys.contains(k))
                })
                .map(|(_, q)| (*q).max(0))
                .sum();
            if !whole(now_qty, Decimal::from(desk_total)) {
                drift.insert(
                    format!("pos:{symbol}"),
                    json!(format!(
                        "venue {now_qty}, baseline 0 plus books {desk_total}"
                    )),
                );
            }
        }
        for (symbol, qty) in &reading.positions {
            let known =
                baseline.positions.iter().any(|p| &p.symbol == symbol) || desk_traded(symbol);
            if *qty != 0 && !known {
                drift.insert(format!("unknown:{symbol}"), json!(format!("venue {qty}")));
            }
        }
        let booked: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM desk.execution
              WHERE tenant_id = desk.current_tenant() AND account_id = $1
                AND (venue_time >= $2 OR received_at >= $2))",
        )
        .bind(account.as_uuid())
        .bind(baseline.captured_at)
        .fetch_one(&mut **tx)
        .await?;
        if !booked && (reading.cash - baseline.cash).abs() > tolerance {
            drift.insert(
                "cash".into(),
                json!(format!(
                    "venue {}, baseline {}",
                    reading.cash, baseline.cash
                )),
            );
        }
        // A foreign warning whose holding is gone resolves.
        let open_foreign: Vec<String> = sqlx::query_scalar(
            "SELECT details->>'ref' FROM desk.reconciliation_break
              WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND status = 'open'
                AND kind = 'foreign_holding'",
        )
        .bind(account.as_uuid())
        .fetch_all(&mut **tx)
        .await?;
        for reference in open_foreign {
            if !foreign_open.contains(&reference) {
                positions::resolve_break(
                    tx,
                    account,
                    break_kind::FOREIGN_HOLDING,
                    &reference,
                    "the holding is gone",
                )
                .await?;
            }
        }
        // A person's disposition of a drift break accepts what is drifting now.
        let mut accepted = previous["accepted"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        let since = previous["accepted_at"]
            .as_str()
            .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
            .map_or(DateTime::<Utc>::UNIX_EPOCH, |at| at.with_timezone(&Utc));
        let mut accepted_at = previous["accepted_at"].clone();
        if accepted_since(
            tx,
            account,
            break_kind::LIVE_BASELINE_DRIFT,
            DRIFT_REF,
            since,
        )
        .await?
        {
            accepted = previous["drift"].as_object().cloned().unwrap_or_default();
            accepted_at = json!(now.to_rfc3339());
        }
        drift.retain(|k, v| accepted.get(k) != Some(v));
        let confirmed: serde_json::Map<String, Value> = drift
            .iter()
            .filter(|(k, v)| previous["drift"].get(k.as_str()) == Some(*v))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        if confirmed.is_empty() {
            positions::resolve_break(
                tx,
                account,
                break_kind::LIVE_BASELINE_DRIFT,
                DRIFT_REF,
                "the live broker account matches its GO LIVE baseline",
            )
            .await?;
        } else {
            let opened = positions::open_break(
                tx,
                tenant,
                account,
                Environment::Live,
                break_kind::LIVE_BASELINE_DRIFT,
                break_kind::CRITICAL,
                DRIFT_REF,
                json!({ "items": confirmed, "baseline_at": baseline.captured_at,
                        "problem": "The live broker account no longer matches what it held at GO LIVE." }),
            )
            .await?;
            if opened {
                tracing::error!(page = "operator", %account, items = ?confirmed,
                    "live account drifted from its GO LIVE baseline");
            }
        }
        return Ok(json!({ "unprotected": unprotected, "drift": drift,
                          "accepted": accepted, "accepted_at": accepted_at,
                          "stop_missing": stop_missing }));
    }
    Ok(json!({ "unprotected": unprotected, "stop_missing": stop_missing }))
}

/// LS1-3: how many acknowledged stops of one run the desk writes off as lost at the venue and
/// replaces (the scale-out cap: a venue that never keeps a stop is not asked for ever).
const MAX_STOP_REARMS: i64 = 3;

/// The alert kind of a re-placed stop the venue refused, or of an exhausted re-arm budget.
pub const REARM_REFUSED_ALERT: &str = "protection_rearm_refused";

/// R4-B: the acknowledged stops of one run that this reading's listing lacks and that the worker's
/// point read found gone at the venue (not found, or ended without filling). Empty unless the
/// listing was complete: a listing that left out an order it could not read proves nothing.
async fn gone_stops(
    tx: &mut Tx<'_>,
    account: AccountId,
    run: Uuid,
    reading: &SharedVenueReading,
    checks: &VenueChecks,
) -> Result<Vec<Uuid>, StorageError> {
    if !checks.listing_complete {
        return Ok(Vec::new());
    }
    let missing: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT intent_id, client_order_id FROM desk.order_intent
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND run_id = $2
            AND kind = 'protective' AND state IN ('acknowledged','partially_filled')
            AND NOT (client_order_id = ANY($3))
          ORDER BY created_at, intent_id",
    )
    .bind(account.as_uuid())
    .bind(run)
    .bind(&reading.open_orders)
    .fetch_all(&mut **tx)
    .await?;
    Ok(missing
        .into_iter()
        .filter(|(_, client)| checks.stops.get(client) == Some(&StopRead::Gone))
        .map(|(intent, _)| intent)
        .collect())
}

/// LS1-3: reconcile has seen, on two readings in a row, that a live run holds shares whose
/// acknowledged protective stop the venue does not list as open. R4-B: the stop is written off
/// only when a point read by client order id also found it gone (not found, canceled, expired or
/// rejected) on two readings in a row, and only from a complete listing. The stop is written off as lost
/// at the venue (`state = 'canceled'`, `native_status = 'lost_at_venue'`, a `protection.updated`
/// trace event: nothing append-only is updated), so the supervisor's protect path places a fresh
/// stop for the full held quantity, exactly as it does when a run has no live stop. Nothing
/// blocks it: no cancel is sent first (a cancel of an order the venue does not know could only
/// come back refused), and the venue refuses a second sell above the held quantity
/// (`insufficient_qty`) if it does still hold the old stop; that refusal is not retried here, it
/// writes one alert, and the critical break stays open (entries stay blocked) until a reading
/// shows the position covered. At most [`MAX_STOP_REARMS`] stops of a run are written off.
async fn rearm_lost_stops(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    run: Uuid,
    open_orders: &[String],
    confirmed_lost: &[Uuid],
    now: DateTime<Utc>,
) -> Result<(), StorageError> {
    let lost: Vec<(Uuid, String, i64)> = sqlx::query_as(
        "SELECT intent_id, client_order_id, leaves_qty FROM desk.order_intent
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND run_id = $2
            AND kind = 'protective' AND state IN ('acknowledged','partially_filled')
            AND NOT (client_order_id = ANY($3)) AND intent_id = ANY($4)
          ORDER BY created_at, intent_id FOR UPDATE",
    )
    .bind(account.as_uuid())
    .bind(run)
    .bind(open_orders)
    .bind(confirmed_lost)
    .fetch_all(&mut **tx)
    .await?;
    let mut used: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM desk.order_intent
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND kind = 'protective'
            AND native_status = 'lost_at_venue'",
    )
    .bind(run)
    .fetch_one(&mut **tx)
    .await?;
    for (intent, client, leaves) in lost {
        if used >= MAX_STOP_REARMS {
            note_rearm(
                tx,
                tenant,
                account,
                run,
                format!("protection.rearm_exhausted:{run}"),
                "Stop re-placement stopped: the venue has lost this position's stop too often.",
                json!({ "run_id": run, "attempts": used }),
                now,
                true,
            )
            .await?;
            break;
        }
        let marked = sqlx::query(
            "UPDATE desk.order_intent SET state = 'canceled', native_status = 'lost_at_venue',
                    updated_at = now()
              WHERE tenant_id = desk.current_tenant() AND intent_id = $1
                AND state IN ('acknowledged','partially_filled')",
        )
        .bind(intent)
        .execute(&mut **tx)
        .await?
        .rows_affected();
        if marked == 0 {
            continue;
        }
        used += 1;
        sqlx::query(
            "UPDATE desk.position_episode
                SET confirmed_protective_qty = GREATEST(0, confirmed_protective_qty - $2)
              WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND state <> 'closed'",
        )
        .bind(run)
        .bind(leaves)
        .execute(&mut **tx)
        .await?;
        note_rearm(
            tx,
            tenant,
            account,
            run,
            format!("protection.lost:{intent}"),
            "A protective stop the venue no longer lists was written off; a new one is placed.",
            json!({ "run_id": run, "intent_id": intent, "client_order_id": client,
                    "leaves_qty": leaves }),
            now,
            false,
        )
        .await?;
    }
    // The re-placed stop was refused for want of shares: the venue still holds the old one.
    let refused: Vec<(Uuid,)> = sqlx::query_as(
        "SELECT intent_id FROM desk.order_intent
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND run_id = $2
            AND kind = 'protective' AND state = 'rejected'
            AND native_status = 'insufficient_qty'
          ORDER BY created_at, intent_id",
    )
    .bind(account.as_uuid())
    .bind(run)
    .fetch_all(&mut **tx)
    .await?;
    for (intent,) in refused {
        note_rearm(
            tx,
            tenant,
            account,
            run,
            format!("protection.rearm_refused:{intent}"),
            "The venue refused the re-placed stop for want of shares; the old stop may still work.",
            json!({ "run_id": run, "intent_id": intent }),
            now,
            true,
        )
        .await?;
    }
    Ok(())
}

/// One append-only `protection.updated` trace event (idempotent on its key; a run that has no
/// trace row, as in a bare test, simply has no event) and, when `alert`, one critical alert the
/// first time.
#[allow(clippy::too_many_arguments)]
async fn note_rearm(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    run: Uuid,
    key: String,
    summary: &str,
    payload: Value,
    now: DateTime<Utc>,
    alert: bool,
) -> Result<(), StorageError> {
    let appended = crate::trace::append(
        tx,
        tenant,
        crate::trace::NewEvent {
            run_id: domain::ids::RunId::from_uuid(run),
            account_id: account,
            environment: Environment::Live,
            decision_id: None,
            event_type: domain::events::EventType::ProtectionUpdated,
            producer: "account.reconciler".into(),
            producer_key: key,
            occurred_at: now,
            parent_event_ids: Vec::new(),
            causation_id: None,
            strategy_version: None,
            evidence_refs: Vec::new(),
            summary: summary.into(),
            payload: payload.clone(),
            display: None,
            tape: false,
        },
    )
    .await;
    let first = match appended {
        Ok(done) => !done.replayed,
        // No trace row for this run: the alert (once per reading pass) is the record.
        Err(StorageError::NotFound(_)) => true,
        Err(e) => return Err(e),
    };
    if alert && first {
        crate::alerts::append_tx(
            tx,
            &crate::alerts::NewAlert {
                account_id: account,
                kind: REARM_REFUSED_ALERT,
                severity: crate::alerts::AlertSeverity::Critical,
                payload,
            },
        )
        .await?;
    }
    Ok(())
}

/// V-3 leftover: once the comparison has confirmed (an open `venue:shared:<instrument>` break)
/// that the venue holds fewer shares of `instrument` than the books, every protective stop working
/// more shares than the venue holds for it is shrunk through the normal replace path: it goes to
/// `replace_pending` with a `replace.requested` command, and the claim sizes the replace with the
/// same [`crate::dispatch::venue_stop_target`]. A replace is risk-reducing and routes after a
/// revoke or an expiry. A refused replace leaves the stop as the venue works it and is asked again
/// at the next comparison; the break stays open meanwhile. A stop is cancelled only when the
/// venue holds no shares at all; with shares left it is never cancelled here.
async fn shrink_oversized_stops(
    tx: &mut Tx<'_>,
    account: AccountId,
    instrument: &str,
) -> Result<(), StorageError> {
    let Some(venue) = crate::dispatch::venue_short(tx, account, instrument).await? else {
        return Ok(());
    };
    let stops: Vec<(Uuid, Uuid, i64, i64, i64)> = sqlx::query_as(&format!(
        "SELECT i.intent_id, i.run_id, i.leaves_qty, e.held_qty,
                GREATEST(0, e.held_qty - COALESCE((SELECT SUM(x.leaves_qty) FROM desk.order_intent x
                    WHERE x.tenant_id = e.tenant_id AND x.run_id = e.run_id
                      AND x.kind IN ('exit','flatten') AND x.state IN {}), 0))::bigint
           FROM desk.order_intent i
           JOIN desk.position_episode e ON e.tenant_id = i.tenant_id AND e.run_id = i.run_id
          WHERE i.tenant_id = desk.current_tenant() AND i.account_id = $1
            AND i.instrument_id = $2 AND i.kind = 'protective' AND e.state <> 'closed'
            AND i.state IN ('acknowledged','partially_filled')
          ORDER BY i.created_at, i.intent_id FOR UPDATE OF i",
        positions::LIVE_STATES
    ))
    .bind(account.as_uuid())
    .bind(instrument)
    .fetch_all(&mut **tx)
    .await?;
    for (intent, run, leaves, held, desired) in stops {
        let run = RunId::from_uuid(run);
        let Some(target) =
            crate::dispatch::venue_stop_target(tx, account, instrument, run, held, desired).await?
        else {
            continue;
        };
        if leaves <= target {
            continue;
        }
        if target > 0 {
            sqlx::query(
                "UPDATE desk.order_intent SET state = 'replace_pending', updated_at = now()
                  WHERE tenant_id = desk.current_tenant() AND intent_id = $1",
            )
            .bind(intent)
            .execute(&mut **tx)
            .await?;
            positions::queue(tx, intent, "replace.requested").await?;
            tracing::warn!(%intent, leaves, target, "stop larger than the venue's shares: shrinking");
        } else if venue <= 0 {
            positions::cancel_order(tx, intent).await?;
            tracing::warn!(%intent, "the venue holds no shares: stop cancelled");
        }
    }
    Ok(())
}

/// Notes on the operator's written-off breaks of one venue session that it has been compared
/// again. A difference that is still there is open as a new break.
async fn mark_rechecked(
    tx: &mut Tx<'_>,
    account: AccountId,
    reference: &str,
) -> Result<(), StorageError> {
    sqlx::query(
        "UPDATE desk.reconciliation_break
            SET details = details || jsonb_build_object('rechecked_at', clock_timestamp())
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND status = 'resolved'
            AND disposition LIKE 'written\\_off:%' AND details->>'ref' = $2
            AND NOT details ? 'rechecked_at'",
    )
    .bind(account.as_uuid())
    .bind(reference)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Whether a written-off difference of a venue session awaits the worker's next comparison. Only
/// sessions the worker compares count: those with an order that was sent.
pub(crate) async fn awaits_venue_recheck(
    tx: &mut Tx<'_>,
    account: AccountId,
) -> Result<bool, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.reconciliation_break b
           JOIN desk.order_intent i
             ON i.tenant_id = b.tenant_id AND i.account_id = b.account_id
            AND b.details->>'ref' = 'venue:' || i.run_id::text
          WHERE b.tenant_id = desk.current_tenant() AND b.account_id = $1
            AND b.status = 'resolved' AND b.resolved_by IS NOT NULL
            AND b.severity = 'critical' AND b.disposition LIKE 'written\\_off:%'
            AND b.kind IN ('cash_mismatch','position_mismatch')
            AND NOT b.details ? 'rechecked_at'
            AND EXISTS (SELECT 1 FROM desk.dispatch_attempt a
                         WHERE a.tenant_id = i.tenant_id AND a.intent_id = i.intent_id))",
    )
    .bind(account.as_uuid())
    .fetch_one(&mut **tx)
    .await?)
}

fn amount(value: Decimal) -> String {
    let mut value = value.normalize();
    if value.scale() < 2 {
        value.rescale(2);
    }
    value.to_string()
}

fn shares(positions: &[(String, i64)]) -> String {
    if positions.is_empty() {
        return "none".into();
    }
    let lines: Vec<String> = positions
        .iter()
        .map(|(instrument, qty)| format!("{instrument} {qty}"))
        .collect();
    lines.join(", ")
}

/// Writes the statement of a closed session when the run has none yet or its result differs from
/// the latest one, so a result that returns to an earlier one is recorded again. It goes to the
/// activity log because the event contract has no `reconcile.statement` type.
async fn record_statement(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: RunId,
    env: Environment,
    statement: &str,
) -> Result<(), StorageError> {
    let closed: Option<String> = sqlx::query_scalar(
        "SELECT r.display_id FROM desk.workflow_run r
           JOIN desk.run_clock c USING (tenant_id, run_id)
          WHERE r.tenant_id = $1 AND r.run_id = $2 AND c.bar >= c.last_bar",
    )
    .bind(tenant.as_uuid())
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let Some(display_id) = closed else {
        return Ok(());
    };
    let prefix = format!("End-of-session statement {display_id}: ");
    let message = format!("{prefix}{statement}");
    // The caller holds the account row lock, so two sweeps cannot both write it.
    let latest: Option<String> = sqlx::query_scalar(
        "SELECT message FROM desk.activity
          WHERE tenant_id = $1 AND kind = 'Broker' AND starts_with(message, $2)
          ORDER BY activity_id DESC LIMIT 1",
    )
    .bind(tenant.as_uuid())
    .bind(&prefix)
    .fetch_optional(&mut **tx)
    .await?;
    if latest.as_ref() != Some(&message) {
        crate::activity::log(tx, tenant, "Broker", &message, Utc::now(), Some(env)).await?;
    }
    Ok(())
}

/// Stamps a completed read of the venue on the account's connection to that broker
/// (`broker_read_at` of the order journal).
pub async fn record_broker_read(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    gateway: GatewayKind,
) -> Result<(), StorageError> {
    let broker = match gateway {
        GatewayKind::Simulator => "simulator",
        GatewayKind::AlpacaPaper | GatewayKind::AlpacaLive => "alpaca",
        GatewayKind::RobinhoodMcp => "robinhood_mcp",
    };
    tx::with_retry(pool, tenant, move |tx| {
        async move {
            sqlx::query(
                "INSERT INTO desk.broker_cursor (tenant_id, connection_id, stream, cursor_value)
                 SELECT tenant_id, connection_id, 'reconcile', clock_timestamp()::text
                   FROM desk.broker_connection
                  WHERE tenant_id = $1 AND account_id = $2 AND broker = $3
                 ON CONFLICT (tenant_id, connection_id, stream) DO UPDATE
                   SET cursor_value = excluded.cursor_value, updated_at = now()",
            )
            .bind(tenant.as_uuid())
            .bind(account.as_uuid())
            .bind(broker)
            .execute(&mut **tx)
            .await?;
            Ok(())
        }
        .boxed()
    })
    .await
}

/// The `broker_cursor` stream of the venue's order-update socket (`trade_updates`).
pub const TRADE_UPDATES_STREAM: &str = "trade_updates";

/// M5: stamps `stream` of the account's Alpaca connection (of `gateway`) as read now: the worker
/// calls it on every stream event and on a disconnect, so that [`stream_lags`] and the health
/// report show the stream's own age, never masked by the reconcile cursor.
pub async fn record_stream_event(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    gateway: GatewayKind,
    stream: &str,
) -> Result<(), StorageError> {
    let broker = match gateway {
        GatewayKind::Simulator => "simulator",
        GatewayKind::AlpacaPaper | GatewayKind::AlpacaLive => "alpaca",
        GatewayKind::RobinhoodMcp => "robinhood_mcp",
    };
    let stream = stream.to_owned();
    tx::with_retry(pool, tenant, move |tx| {
        let stream = stream.clone();
        async move {
            sqlx::query(
                "INSERT INTO desk.broker_cursor (tenant_id, connection_id, stream, cursor_value)
                 SELECT tenant_id, connection_id, $4, clock_timestamp()::text
                   FROM desk.broker_connection
                  WHERE tenant_id = $1 AND account_id = $2 AND broker = $3
                    AND support_status <> 'withdrawn'
                 ON CONFLICT (tenant_id, connection_id, stream) DO UPDATE
                   SET cursor_value = excluded.cursor_value, updated_at = now()",
            )
            .bind(tenant.as_uuid())
            .bind(account.as_uuid())
            .bind(broker)
            .bind(&stream)
            .execute(&mut **tx)
            .await?;
            Ok(())
        }
        .boxed()
    })
    .await
}

/// Age in milliseconds of one broker stream of an account's connections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamLag {
    pub stream: String,
    pub lag_ms: i64,
}

/// M5: the age of every stream cursor of `account`'s connections (`reconcile`, `fills`,
/// `trade_updates`, ...), newest reading per stream, oldest-lagging first.
pub async fn stream_lags(
    tx: &mut Tx<'_>,
    account: AccountId,
) -> Result<Vec<StreamLag>, StorageError> {
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT b.stream,
                (EXTRACT(EPOCH FROM clock_timestamp() - max(b.updated_at)) * 1000)::bigint
           FROM desk.broker_cursor b
           JOIN desk.broker_connection c USING (tenant_id, connection_id)
          WHERE c.tenant_id = desk.current_tenant() AND c.account_id = $1
          GROUP BY b.stream ORDER BY 2 DESC, 1",
    )
    .bind(account.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(stream, lag_ms)| StreamLag { stream, lag_ms })
        .collect())
}

/// The reference of the warning [`note_paper_shorting`] keeps. Not under `venue:shared:` or
/// `venue:order:`, which the venue comparison resolves by itself.
pub const PAPER_SHORTING_REF: &str = "venue:config:no_shorting";

/// R-A 10: what the paper account's configuration says about short sales. `Some(false)` (the
/// venue would accept a short sale, so a sell beyond the shares held opens a short instead of
/// being refused) keeps a warning `external_activity` break open; `Some(true)` resolves it;
/// `None` (not read) changes nothing. A warning only: it is never critical and blocks nothing.
/// Returns whether a break was opened.
pub async fn note_paper_shorting(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    no_shorting: Option<bool>,
) -> Result<bool, StorageError> {
    let Some(no_shorting) = no_shorting else {
        return Ok(false);
    };
    tx::with_retry(pool, tenant, move |tx| {
        async move {
            if no_shorting {
                positions::resolve_break(
                    tx,
                    account,
                    "external_activity",
                    PAPER_SHORTING_REF,
                    "The venue account refuses short sales again.",
                )
                .await?;
                return Ok(false);
            }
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
                "warning",
                PAPER_SHORTING_REF,
                json!({ "detail": "The venue account allows short selling (no_shorting is off): \
                                   set no_shorting on the Alpaca account." }),
            )
            .await
        }
        .boxed()
    })
    .await
}

/// Records that a stale writer tried to act. A warning: the current writer is unaffected.
pub async fn writer_conflict(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    worker_id: &str,
) -> Result<(), StorageError> {
    let worker = worker_id.to_owned();
    tx::with_retry(pool, tenant, move |tx| {
        let worker = worker.clone();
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
                "writer_conflict",
                "warning",
                &worker,
                json!({ "fenced_worker": worker }),
            )
            .await?;
            Ok(())
        }
        .boxed()
    })
    .await
}

/// OpenAPI `ReconciliationBreak`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BreakDto {
    pub break_id: Uuid,
    pub account_id: AccountId,
    pub kind: String,
    pub severity: String,
    pub status: String,
    pub details: Value,
    pub disposition: Option<String>,
    pub created_at: DateTime<Utc>,
    pub resolved_at: Option<DateTime<Utc>>,
    pub resolved_by: Option<Uuid>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BreakFilter {
    #[default]
    Open,
    Resolved,
    All,
}

/// What an operator decided about a break (SC-4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Disposition {
    Acknowledged,
    BookedCorrection,
    VenueConfirmed,
    WrittenOff,
}

impl Disposition {
    pub fn as_str(self) -> &'static str {
        match self {
            Disposition::Acknowledged => "acknowledged",
            Disposition::BookedCorrection => "booked_correction",
            Disposition::VenueConfirmed => "venue_confirmed",
            Disposition::WrittenOff => "written_off",
        }
    }
}

#[derive(Debug, Clone)]
pub struct DisposeInput {
    pub disposition: Disposition,
    /// 10 to 500 characters.
    pub reason: String,
    pub user: UserId,
    pub idempotency_key: String,
    pub request_hash: String,
}

const BREAK_COLUMNS: &str =
    "break_id, account_id, environment::text AS env, kind, severity, status,
    details, disposition, created_at, resolved_at, resolved_by";

fn break_dto(row: &sqlx::postgres::PgRow) -> Result<BreakDto, StorageError> {
    Ok(BreakDto {
        break_id: row.try_get("break_id")?,
        account_id: AccountId::from_uuid(row.try_get("account_id")?),
        kind: row.try_get("kind")?,
        severity: row.try_get("severity")?,
        status: row.try_get("status")?,
        details: row.try_get("details")?,
        disposition: row.try_get("disposition")?,
        created_at: row.try_get("created_at")?,
        resolved_at: row.try_get("resolved_at")?,
        resolved_by: row.try_get("resolved_by")?,
    })
}

/// The account's breaks, oldest first.
pub async fn list_breaks(
    tx: &mut Tx<'_>,
    account: AccountId,
    filter: BreakFilter,
) -> Result<Vec<BreakDto>, StorageError> {
    let status = match filter {
        BreakFilter::Open => Some("open"),
        BreakFilter::Resolved => Some("resolved"),
        BreakFilter::All => None,
    };
    let rows = sqlx::query(&format!(
        "SELECT {BREAK_COLUMNS} FROM desk.reconciliation_break
          WHERE tenant_id = desk.current_tenant() AND account_id = $1
            AND ($2::text IS NULL OR status = $2)
          ORDER BY created_at, break_id"
    ))
    .bind(account.as_uuid())
    .bind(status)
    .fetch_all(&mut **tx)
    .await?;
    rows.iter().map(break_dto).collect()
}

fn conflict(message: &str) -> StorageError {
    ApiError::new(ErrorCode::Conflict, message).into()
}

/// Resolves an open break by operator decision: the break, one activity row and, when the break
/// belongs to a run, one `break.dispositioned` trace event. Egress is not touched and nothing is
/// unpaused. An open critical break blocks new exposure, so resolving one leaves the account
/// paused: the books may still disagree, and only a deliberate resume lifts the pause.
pub async fn dispose_break(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    break_id: Uuid,
    input: DisposeInput,
) -> Result<BreakDto, StorageError> {
    let length = input.reason.trim().chars().count();
    if length < 10 || input.reason.chars().count() > 500 {
        return Err(ApiError::new(
            ErrorCode::Validation,
            "Reason must be 10 to 500 characters.",
        )
        .into());
    }
    tx::with_retry(pool, tenant, move |tx| {
        let input = input.clone();
        async move { dispose_tx(tx, tenant, account, break_id, input).await }.boxed()
    })
    .await
}

async fn dispose_tx(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    break_id: Uuid,
    input: DisposeInput,
) -> Result<BreakDto, StorageError> {
    // Serialises with the sweeps and with a concurrent replay of this request.
    sqlx::query("SELECT 1 FROM desk.account WHERE tenant_id = $1 AND account_id = $2 FOR UPDATE")
        .bind(tenant.as_uuid())
        .bind(account.as_uuid())
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(StorageError::NotFound("account"))?;
    let scope = format!("break.disposition:{account}:{break_id}");
    match idempotency::lookup(tx, &scope, &input.idempotency_key, &input.request_hash).await? {
        Lookup::Hit { body, .. } => {
            return serde_json::from_value(body)
                .map_err(|e| StorageError::Conflict(format!("stored response: {e}")));
        }
        Lookup::Conflict => {
            return Err(ApiError::new(
                ErrorCode::IdempotencyConflict,
                "Idempotency-Key was already used with a different request.",
            )
            .into());
        }
        Lookup::Miss => {}
    }
    let row = sqlx::query(&format!(
        "SELECT {BREAK_COLUMNS} FROM desk.reconciliation_break
          WHERE tenant_id = $1 AND account_id = $2 AND break_id = $3 FOR UPDATE"
    ))
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .bind(break_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("break"))?;
    let env: Environment = row.try_get::<String, _>("env")?.parse()?;
    let found = break_dto(&row)?;
    if found.kind == "unknown_submission" {
        return Err(conflict(
            "Unknown submissions are resolved by a venue lookup.",
        ));
    }
    if found.status != "open" {
        return Err(conflict("The break is already resolved."));
    }
    let decided = input.disposition.as_str();
    let row = sqlx::query(&format!(
        "UPDATE desk.reconciliation_break
            SET status = 'resolved', disposition = $3, resolved_at = clock_timestamp(),
                resolved_by = $4
          WHERE tenant_id = $1 AND break_id = $2
        RETURNING {BREAK_COLUMNS}"
    ))
    .bind(tenant.as_uuid())
    .bind(break_id)
    .bind(format!("{decided}: {}", input.reason))
    .bind(input.user.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    let resolved = break_dto(&row)?;
    // Review G: a legacy-key fill the operator decided is not offered again.
    crate::booking::record_operator_decision(tx, tenant, &resolved.details, decided, break_id)
        .await?;
    if resolved.severity == "critical" {
        hold_account(tx, tenant, account, env, &resolved.kind, input.user).await?;
    }
    crate::activity::log(
        tx,
        tenant,
        "Broker",
        &format!(
            "Break dispositioned ({}) {decided}: {}",
            resolved.kind, input.reason
        ),
        Utc::now(),
        Some(env),
    )
    .await?;
    if let Some(run) = run_of_break(tx, account, &resolved.details).await? {
        let at = positions::load_run(tx, run).await?.now();
        trace::append(
            tx,
            tenant,
            NewEvent {
                run_id: run,
                account_id: account,
                environment: env,
                decision_id: None,
                event_type: EventType::BreakDispositioned,
                producer: "api".into(),
                producer_key: format!("break.dispositioned:{break_id}"),
                occurred_at: at,
                parent_event_ids: Vec::new(),
                causation_id: None,
                strategy_version: None,
                evidence_refs: Vec::new(),
                summary: "Operator resolved a reconciliation break.".into(),
                payload: json!({ "break_id": break_id, "kind": resolved.kind,
                                 "disposition": decided }),
                display: None,
                tape: false,
            },
        )
        .await?;
    }
    let body =
        serde_json::to_value(&resolved).map_err(|e| StorageError::Conflict(e.to_string()))?;
    idempotency::store(
        tx,
        tenant,
        &scope,
        &input.idempotency_key,
        &input.request_hash,
        200,
        &body,
    )
    .await?;
    Ok(resolved)
}

/// Pauses new exposure on an account that is not already paused, as an operator pause does.
async fn hold_account(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    kind: &str,
    user: UserId,
) -> Result<(), StorageError> {
    let epoch: Option<i64> = sqlx::query_scalar(
        "UPDATE desk.account SET paused = true, pause_epoch = pause_epoch + 1
          WHERE tenant_id = $1 AND account_id = $2 AND NOT paused
        RETURNING pause_epoch",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let Some(epoch) = epoch else {
        return Ok(());
    };
    sqlx::query(
        "INSERT INTO desk.pause_event (tenant_id, account_id, environment, pause_epoch, action,
           scope, reason, actor_user_id, in_flight)
         SELECT $1, $2, $3::desk.environment, $4, 'pause', 'account', $5, $6, count(*)::int
           FROM desk.order_intent
          WHERE tenant_id = $1 AND account_id = $2
            AND state IN ('submitting','acknowledged','partially_filled','submission_unknown')",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .bind(env.as_str())
    .bind(epoch)
    .bind(format!("Critical {kind} break dispositioned."))
    .bind(user.as_uuid())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// The run a break's details point at (its id, `venue:<run>` reference or order), if any. Account
/// level breaks have none and so no trace event.
async fn run_of_break(
    tx: &mut Tx<'_>,
    account: AccountId,
    details: &Value,
) -> Result<Option<RunId>, StorageError> {
    let uuid = |value: &Value| value.as_str().and_then(|s| Uuid::parse_str(s).ok());
    let venue = details["ref"]
        .as_str()
        .and_then(|r| r.strip_prefix("venue:"))
        .and_then(|r| Uuid::parse_str(r).ok());
    let client = ["received", "execution"]
        .iter()
        .find_map(|key| details[*key]["client_order_id"].as_str());
    let run: Option<Uuid> = sqlx::query_scalar(
        "SELECT r.run_id FROM desk.workflow_run r
           JOIN desk.run_clock c USING (tenant_id, run_id)
          WHERE r.tenant_id = desk.current_tenant() AND r.account_id = $1
            AND (r.run_id = $2 OR r.run_id = $3 OR r.run_id IN (
                 SELECT run_id FROM desk.order_intent
                  WHERE tenant_id = desk.current_tenant() AND account_id = $1
                    AND (intent_id = $4 OR client_order_id = $5)))
          LIMIT 1",
    )
    .bind(account.as_uuid())
    .bind(uuid(&details["run_id"]))
    .bind(venue)
    .bind(uuid(&details["intent_id"]))
    .bind(client)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(run.map(RunId::from_uuid))
}

/// What the account worker has left behind, for the health report.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkerStatus {
    /// Gateway and epoch of the newest lease on a standard account; `None` before any lease.
    pub gateway: Option<GatewayKind>,
    pub writer_epoch: Option<i64>,
    /// Newest lease expiry of any account.
    pub lease_expires_at: Option<DateTime<Utc>>,
    /// An unsent command, a running clock or an open position.
    pub has_work: bool,
    /// Age of the newest broker cursor; `None` when no broker stream has been read.
    pub stream_lag_ms: Option<i64>,
    pub schema_drift: bool,
}

pub async fn worker_status(tx: &mut Tx<'_>) -> Result<WorkerStatus, StorageError> {
    let lease: Option<(Option<String>, i64)> = sqlx::query_as(
        "SELECT l.gateway, l.writer_epoch FROM desk.account_writer_lease l
           JOIN desk.account a USING (tenant_id, account_id, environment)
          WHERE l.tenant_id = desk.current_tenant() AND a.account_kind = 'standard'
          ORDER BY l.lease_expires_at DESC, l.account_id LIMIT 1",
    )
    .fetch_optional(&mut **tx)
    .await?;
    let (lease_expires_at, has_work, stream_lag_ms, schema_drift): (
        Option<DateTime<Utc>>,
        bool,
        Option<i64>,
        bool,
    ) = sqlx::query_as(
        "SELECT
           (SELECT max(lease_expires_at) FROM desk.account_writer_lease
             WHERE tenant_id = desk.current_tenant()),
           EXISTS (SELECT 1 FROM desk.outbox
             WHERE tenant_id = desk.current_tenant() AND published_at IS NULL)
           OR EXISTS (SELECT 1 FROM desk.run_clock
             WHERE tenant_id = desk.current_tenant() AND NOT terminal)
           OR EXISTS (SELECT 1 FROM desk.position_episode
             WHERE tenant_id = desk.current_tenant() AND state <> 'closed'),
           -- M5: the order-update stream's own age when a worker keeps one (a fresh reconcile
           -- cursor must not mask a dead stream); else the newest cursor of any stream.
           COALESCE(
             (SELECT (EXTRACT(EPOCH FROM clock_timestamp() - max(updated_at)) * 1000)::bigint
                FROM desk.broker_cursor
               WHERE tenant_id = desk.current_tenant() AND stream = 'trade_updates'),
             (SELECT (EXTRACT(EPOCH FROM clock_timestamp() - max(updated_at)) * 1000)::bigint
                FROM desk.broker_cursor WHERE tenant_id = desk.current_tenant())),
           EXISTS (SELECT 1 FROM desk.reconciliation_break
             WHERE tenant_id = desk.current_tenant() AND status = 'open'
               AND kind = 'schema_drift')",
    )
    .fetch_one(&mut **tx)
    .await?;
    let (gateway, writer_epoch) = match lease {
        Some((gateway, epoch)) => (gateway.map(|g| g.parse()).transpose()?, Some(epoch)),
        None => (None, None),
    };
    Ok(WorkerStatus {
        gateway,
        writer_epoch,
        lease_expires_at,
        has_work,
        stream_lag_ms,
        schema_drift,
    })
}
