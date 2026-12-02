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
    let reading = reading.clone();
    let order_symbols = order_symbols.to_vec();
    let sent_under = sent_under.clone();
    tx::with_retry(pool, tenant, move |tx| {
        let reading = reading.clone();
        let order_symbols = order_symbols.clone();
        let sent_under = sent_under.clone();
        async move {
            compare_shared_tx(tx, tenant, account, &reading, &order_symbols, &sent_under).await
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
    let pending = json!({
        "cash": cash_off.then(|| cash_diff.to_string()),
        "positions": position_diffs,
        "orders": leftovers,
    });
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
           (SELECT (EXTRACT(EPOCH FROM clock_timestamp() - max(updated_at)) * 1000)::bigint
              FROM desk.broker_cursor WHERE tenant_id = desk.current_tenant()),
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
