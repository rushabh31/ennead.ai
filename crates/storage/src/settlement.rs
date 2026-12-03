//! Owner: task G.
//! T4: match charges to attempts, allocate shared costs and publish the next receipt revision.
use crate::ledger::{environment, insert_journal};
use crate::trace::{self, NewEvent};
use crate::tx::Tx;
use crate::{receipts, usage, StorageError};
use ::ledger::{
    allocate, allocation, model_charge, project_receipt, AllocationKind, ExecutionFact,
    LotMatchFact, ReceiptInputs, BROKER_FEES, CASH_TRADE_DATE, LLM_EXPENSE,
};
use chrono::{DateTime, SecondsFormat, Utc};
use domain::enums::{Environment, RoleKey, RunStatus};
use domain::events::EventType;
use domain::fixture::SessionFixture;
use domain::ids::{AccountId, AttemptId, DecisionId, MandateId, RunId, TenantId, TradeId};
use domain::money::fmt2;
use domain::time::bar_time;
use execution::Side;
use rust_decimal::Decimal;
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use uuid::Uuid;

const DECLINED_REASON: &str = "User declined the proposal. No order was submitted.";

/// The committed fixture sessions, embedded so settlement needs no filesystem access.
pub(crate) fn session(fixture: &str) -> Result<&'static SessionFixture, StorageError> {
    static EARNINGS: OnceLock<Option<SessionFixture>> = OnceLock::new();
    static WIDE_SPREAD: OnceLock<Option<SessionFixture>> = OnceLock::new();
    static EARNINGS_T2: OnceLock<Option<SessionFixture>> = OnceLock::new();
    let (cell, source) = match fixture {
        "earnings-session" => (
            &EARNINGS,
            include_str!("../../../fixtures/earnings-session/session.json"),
        ),
        "wide-spread-session" => (
            &WIDE_SPREAD,
            include_str!("../../../fixtures/wide-spread-session/session.json"),
        ),
        "earnings-session-t2" => (
            &EARNINGS_T2,
            include_str!("../../../fixtures/earnings-session-t2/session.json"),
        ),
        _ => return Err(StorageError::NotFound("fixture session")),
    };
    cell.get_or_init(|| SessionFixture::from_json_str(source).ok())
        .as_ref()
        .ok_or(StorageError::NotFound("fixture session"))
}

/// Source versions of the primary (original, non-commentary) evidence known at `cutoff`, one per
/// evidence id (its latest known revision), in fixture order.
fn evidence_at(fx: &SessionFixture, cutoff: DateTime<Utc>) -> Vec<String> {
    let known = || {
        fx.evidence.iter().filter(move |e| {
            e.known_at <= cutoff
                && e.syndicated_of.is_none()
                && e.payload["category"] != "commentary"
        })
    };
    known()
        .filter(|e| !known().any(|n| n.evidence_id == e.evidence_id && n.revision > e.revision))
        .map(|e| e.source_version_id.clone())
        .collect()
}

struct Run {
    display_id: String,
    account: AccountId,
    environment: Environment,
    mandate: MandateId,
    mandate_revision: i32,
    full_team: bool,
    /// `None` for a Market run (0015).
    fixture: Option<String>,
    status: String,
    reason: Option<String>,
    created_at: DateTime<Utc>,
}

struct Episode {
    id: Uuid,
    closed: bool,
    strategy_version: String,
    held: i64,
    desired: i64,
    confirmed: i64,
    confirmed_at: DateTime<Utc>,
}

struct Decision {
    id: DecisionId,
    proposal: Value,
    digest: String,
    approved: bool,
}

struct Attempt {
    id: AttemptId,
    role: RoleKey,
    attempt_no: i32,
    finality: String,
    cost: Option<Decimal>,
    estimate: Decimal,
    input_tokens: i64,
    output_tokens: i64,
    model: String,
    profile_revision: i32,
    /// `usage::UPPER_BOUND` (settled at the reserved worst case) or its corrected form.
    basis: Option<String>,
}

async fn load_run(tx: &mut Tx<'_>, tenant: TenantId, run: RunId) -> Result<Run, StorageError> {
    let row = sqlx::query(
        "SELECT display_id, account_id, environment::text AS environment, mandate_id,
                mandate_revision, variant, fixture, status, reason, created_at
           FROM desk.workflow_run WHERE tenant_id = $1 AND run_id = $2 FOR UPDATE",
    )
    .bind(tenant.as_uuid())
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("run"))?;
    Ok(Run {
        display_id: row.try_get("display_id")?,
        account: AccountId::from_uuid(row.try_get("account_id")?),
        environment: environment(row.try_get("environment")?),
        mandate: MandateId::from_uuid(row.try_get("mandate_id")?),
        mandate_revision: row.try_get("mandate_revision")?,
        full_team: row.try_get::<String, _>("variant")? == "full_team",
        fixture: row.try_get("fixture")?,
        status: row.try_get("status")?,
        reason: row.try_get("reason")?,
        created_at: row.try_get("created_at")?,
    })
}

async fn load_episode(tx: &mut Tx<'_>, run: RunId) -> Result<Option<Episode>, StorageError> {
    let row = sqlx::query(
        "SELECT episode_id, state, strategy_version_id, held_qty, desired_protective_qty,
                confirmed_protective_qty, COALESCE(closed_at, opened_at) AS confirmed_at
           FROM desk.position_episode
          WHERE tenant_id = desk.current_tenant() AND run_id = $1",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    row.map(|r| {
        Ok(Episode {
            id: r.try_get("episode_id")?,
            closed: r.try_get::<String, _>("state")? == "closed",
            strategy_version: r.try_get("strategy_version_id")?,
            held: r.try_get("held_qty")?,
            desired: r.try_get("desired_protective_qty")?,
            confirmed: r.try_get("confirmed_protective_qty")?,
            confirmed_at: r.try_get("confirmed_at")?,
        })
    })
    .transpose()
}

/// The approved decision of the run, else its newest one that was not superseded.
async fn load_decision(tx: &mut Tx<'_>, run: RunId) -> Result<Option<Decision>, StorageError> {
    let row: Option<(Uuid, Value, String, bool)> = sqlx::query_as(
        "SELECT decision_id, proposal, proposal_digest,
                status IN ('approved','auto_authorized') AS approved
           FROM desk.decision
          WHERE tenant_id = desk.current_tenant() AND run_id = $1
          ORDER BY approved DESC, status = 'superseded', created_at DESC LIMIT 1",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let Some((id, proposal, digest, approved)) = row else {
        return Ok(None);
    };
    // Ennead_8: the receipt's approved terms are the terms in force (an amended stop and
    // Target 2); the digest stays the original proposal's.
    let proposal = crate::decisions::effective_proposal_json(tx, Some(id), proposal).await?;
    Ok(Some(Decision {
        id: DecisionId::from_uuid(id),
        proposal,
        digest,
        approved,
    }))
}

async fn load_attempts(tx: &mut Tx<'_>, run: RunId) -> Result<Vec<Attempt>, StorageError> {
    let rows = sqlx::query(
        "SELECT a.attempt_id, a.role, a.attempt_no, a.finality, a.reported_cost_usd,
                a.estimated_cost_usd, a.tool_charges_usd, r.max_cost_usd,
                COALESCE(a.uncached_input_tokens, 0) + COALESCE(a.cached_input_tokens, 0)
                  + COALESCE(a.cache_write_tokens, 0) AS input_tokens,
                COALESCE(a.output_tokens, 0)
                  + CASE WHEN a.reasoning_billing = 'separate'
                         THEN COALESCE(a.reasoning_tokens, 0) ELSE 0 END AS output_tokens,
                COALESCE(a.resolved_model, a.requested_model) AS model, a.profile_revision,
                a.cost_basis
           FROM desk.usage_attempt a
           JOIN desk.usage_reservation r USING (tenant_id, reservation_id)
          WHERE a.tenant_id = desk.current_tenant() AND a.run_id = $1
          ORDER BY a.requested_at, a.logical_invocation, a.attempt_no",
    )
    .bind(run.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    let mut attempts = Vec::with_capacity(rows.len());
    for r in rows {
        let wire: String = r.try_get("role")?;
        let role = RoleKey::ALL
            .into_iter()
            .find(|k| k.as_str() == wire)
            .ok_or_else(|| StorageError::Conflict(format!("unknown role {wire}")))?;
        let finality: String = r.try_get("finality")?;
        let estimated: Option<Decimal> = r.try_get("estimated_cost_usd")?;
        let cost = usage::charge(
            r.try_get("reported_cost_usd")?,
            estimated,
            r.try_get("tool_charges_usd")?,
        )
        .filter(|_| finality == "final");
        // Shown while billing is unknown: the estimate, else the reserved worst case.
        let estimate = match estimated.filter(|e| !e.is_zero()) {
            Some(e) => e,
            None => r.try_get("max_cost_usd")?,
        };
        attempts.push(Attempt {
            id: AttemptId::from_uuid(r.try_get("attempt_id")?),
            role,
            attempt_no: r.try_get("attempt_no")?,
            finality,
            cost,
            estimate,
            input_tokens: r.try_get("input_tokens")?,
            output_tokens: r.try_get("output_tokens")?,
            model: r.try_get("model")?,
            profile_revision: r.try_get("profile_revision")?,
            basis: r.try_get("cost_basis")?,
        });
    }
    attempts.sort_by_key(|a| (a.role.index(), a.attempt_no));
    Ok(attempts)
}

/// Books the charge of an attempt that was settled at its upper bound (`usage::cap_pending`).
/// Its amount may be corrected once by a later real figure, and the first journal `usage:<id>` is
/// posted only when the run has finished, so the amount posted here is always the difference
/// between the charge as it stands and what the ledger already holds for the attempt: the first
/// journal under `usage:<id>`, a correction under `usage:<id>:adj`. Journals are never updated.
async fn book_capped_charge(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: &Run,
    run_id: RunId,
    a: &Attempt,
    at: DateTime<Utc>,
) -> Result<(), StorageError> {
    let first = format!("usage:{}", a.id);
    let correction = format!("{first}:adj");
    let (journals, booked): (i64, Decimal) = sqlx::query_as(
        "SELECT count(DISTINCT j.journal_id), COALESCE(SUM(p.amount), 0)
           FROM desk.journal_transaction j
           JOIN desk.posting p USING (tenant_id, journal_id)
          WHERE j.tenant_id = $1 AND j.source_key IN ($2, $3) AND p.ledger_account = $4",
    )
    .bind(tenant.as_uuid())
    .bind(&first)
    .bind(&correction)
    .bind(LLM_EXPENSE)
    .fetch_one(&mut **tx)
    .await?;
    let delta = a.cost.unwrap_or_default() - booked;
    if delta.is_zero() {
        return Ok(());
    }
    let mut journal = model_charge(a.id, delta, at, run_id);
    if journals > 0 {
        journal.source_key = correction;
    }
    insert_journal(tx, tenant, run.account, run.environment, &journal).await?;
    Ok(())
}

/// Posts the allocations of a resolved trade decision once (policy `allocation-policy@1`).
async fn post_allocations(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run_id: RunId,
    run: &Run,
    decision: DecisionId,
    fx: &SessionFixture,
    at: DateTime<Utc>,
) -> Result<(), StorageError> {
    let a = &fx.allocations;
    let mut items = Vec::new();
    if run.full_team {
        let weights = BTreeMap::from([(decision.to_string(), Decimal::ONE)]);
        let shares = allocate(a.shared_research.pool_total, &weights)
            .map_err(|e| StorageError::Conflict(e.to_string()))?;
        items.push((
            a.shared_research.pool_id.clone(),
            AllocationKind::SharedResearch,
            "shared_research",
            shares.values().copied().sum::<Decimal>(),
            &a.shared_research.policy_version,
        ));
    }
    items.push((
        a.other_compute
            .pool_id
            .replace("{decision_id}", &decision.to_string()),
        AllocationKind::OtherCompute,
        "other_compute",
        a.other_compute.amount,
        &a.other_compute.policy_version,
    ));
    for (pool, kind, wire, amount, policy) in items {
        sqlx::query(
            "INSERT INTO desk.charge_allocation (tenant_id, allocation_id, pool_id, kind,
               beneficiary_decision_id, run_id, weight, amount_usd, policy_version)
             VALUES ($1,$2,$3,$4,$5,$6,1,$7,$8)
             ON CONFLICT (tenant_id, pool_id, beneficiary_decision_id) DO NOTHING",
        )
        .bind(tenant.as_uuid())
        .bind(Uuid::new_v4())
        .bind(&pool)
        .bind(wire)
        .bind(decision.as_uuid())
        .bind(run_id.as_uuid())
        .bind(amount)
        .bind(policy)
        .execute(&mut **tx)
        .await?;
        if !amount.is_zero() {
            let journal = allocation(&pool, kind, decision, amount, at, run_id);
            insert_journal(tx, tenant, run.account, run.environment, &journal).await?;
        }
    }
    Ok(())
}

struct Fills {
    executions: Vec<ExecutionFact>,
    source: Option<String>,
    lot_matches: Vec<LotMatchFact>,
    entry_reservation: Option<Decimal>,
}

async fn load_fills(tx: &mut Tx<'_>, run_id: RunId, run: &Run) -> Result<Fills, StorageError> {
    let rows = sqlx::query(
        "SELECT e.broker_execution_id, e.instrument_id, e.side, e.quantity, e.price_usd,
                e.fee_usd, e.venue_time, e.source
           FROM desk.execution e
           JOIN desk.order_intent i USING (tenant_id, account_id, environment, intent_id)
          WHERE e.tenant_id = desk.current_tenant() AND i.run_id = $1 AND e.status <> 'busted'
          ORDER BY e.venue_time, e.received_at, e.broker_execution_id",
    )
    .bind(run_id.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    let mut executions = Vec::with_capacity(rows.len());
    let mut source = None;
    for r in rows {
        source = Some(r.try_get("source")?);
        executions.push(ExecutionFact {
            execution_id: r.try_get("broker_execution_id")?,
            instrument_id: r.try_get("instrument_id")?,
            side: if r.try_get::<String, _>("side")? == "buy" {
                Side::Buy
            } else {
                Side::Sell
            },
            qty: r.try_get("quantity")?,
            price: r.try_get("price_usd")?,
            fee: r.try_get("fee_usd")?,
            at: r.try_get("venue_time")?,
            mandate_id: run.mandate,
            run_id: Some(run_id),
        });
    }
    let ids = |side: Side| -> Vec<String> {
        executions
            .iter()
            .filter(|e| e.side == side)
            .map(|e| e.execution_id.clone())
            .collect()
    };
    let matches: Vec<(Uuid, i64, Decimal, Decimal, Decimal)> = sqlx::query_as(
        "SELECT m.lot_id, m.quantity, m.basis_usd, m.proceeds_usd, m.realized_usd
           FROM desk.lot_match m
           JOIN desk.lot l USING (tenant_id, lot_id)
          WHERE m.tenant_id = desk.current_tenant() AND l.account_id = $1
            AND m.close_execution_id = ANY($2) AND l.open_execution_id = ANY($3)
          ORDER BY l.opened_at, l.open_execution_id",
    )
    .bind(run.account.as_uuid())
    .bind(ids(Side::Sell))
    .bind(ids(Side::Buy))
    .fetch_all(&mut **tx)
    .await?;
    let entry_reservation = sqlx::query_scalar(
        "SELECT v.reserved_usd FROM desk.risk_reservation v
           JOIN desk.order_intent i USING (tenant_id, account_id, environment, intent_id)
          WHERE v.tenant_id = desk.current_tenant() AND i.run_id = $1 AND i.kind = 'entry'
          ORDER BY i.filled_qty DESC, i.created_at DESC LIMIT 1",
    )
    .bind(run_id.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    Ok(Fills {
        executions,
        source,
        lot_matches: matches
            .into_iter()
            .map(|(lot_id, qty, basis, proceeds, realized)| LotMatchFact {
                lot_id,
                qty,
                basis,
                proceeds,
                realized,
            })
            .collect(),
        entry_reservation,
    })
}

/// Mandate allocation when the run first booked: the revision's capital plus the mandate's broker
/// cash movements of other runs between activation and this run's first journal.
async fn opening_allocation(
    tx: &mut Tx<'_>,
    run_id: RunId,
    run: &Run,
) -> Result<Decimal, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT v.capital_usd + COALESCE((
             SELECT SUM(p.amount) FROM desk.posting p
               JOIN desk.journal_transaction j USING (tenant_id, journal_id)
              WHERE j.tenant_id = v.tenant_id AND j.account_id = $4
                AND p.mandate_id = v.mandate_id AND p.ledger_account = $5
                AND j.run_id IS DISTINCT FROM $3
                AND j.created_at >= COALESCE(v.activated_at, '-infinity')
                AND j.created_at < (SELECT MIN(created_at) FROM desk.journal_transaction
                                     WHERE tenant_id = v.tenant_id AND run_id = $3)
           ), 0)
           FROM desk.mandate_version v
          WHERE v.tenant_id = desk.current_tenant() AND v.mandate_id = $1 AND v.revision = $2",
    )
    .bind(run.mandate.as_uuid())
    .bind(run.mandate_revision)
    .bind(run_id.as_uuid())
    .bind(run.account.as_uuid())
    .bind(CASH_TRADE_DATE)
    .fetch_one(&mut **tx)
    .await?)
}

#[allow(clippy::type_complexity)] // one-off row shapes
async fn rejected_alternatives(
    tx: &mut Tx<'_>,
    run: RunId,
    selected: Option<(&str, &str)>,
) -> Result<Vec<Value>, StorageError> {
    let rows: Vec<(
        String,
        String,
        Option<Decimal>,
        String,
        Option<String>,
        String,
    )> = sqlx::query_as(
        "SELECT instrument_id, strategy_version_id, score_bp, state, rejection_code, why
               FROM desk.candidate_score
              WHERE tenant_id = desk.current_tenant() AND run_id = $1
              ORDER BY candidate_rank, pair_rank",
    )
    .bind(run.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows
        .into_iter()
        .filter(|r| selected != Some((r.0.as_str(), r.1.as_str())))
        .map(|(instrument, version, score, state, code, why)| {
            json!({
                "instrument_id": instrument, "strategy_version": version,
                "score_bp": score.map(fmt2), "state": state, "rejection_code": code, "why": why,
            })
        })
        .collect())
}

fn approved_terms(proposal: &Value) -> Value {
    const KEYS: [&str; 15] = [
        "instrument_id",
        "symbol",
        "side",
        "order_type",
        "quantity",
        "limit_price",
        "stop_trigger",
        "fee_reserve",
        "cash_reservation",
        "planned_loss",
        "stress_loss",
        "expected_model_cost",
        "strategy_version",
        "expires_at",
        "exit_policy",
    ];
    Value::Object(
        KEYS.iter()
            .filter_map(|k| Some((k.to_string(), proposal.get(k)?.clone())))
            .collect(),
    )
}

/// The fixture session's mark of the proposal's instrument at `decided_at`.
async fn fixture_decision_mark(
    tx: &mut Tx<'_>,
    proposal: &Value,
    session_id: &str,
    decided_at: DateTime<Utc>,
) -> Result<Option<Decimal>, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT price_usd FROM desk.mark
          WHERE session_id = $1 AND instrument_id = $2 AND at <= $3 ORDER BY at DESC LIMIT 1",
    )
    .bind(session_id)
    .bind(proposal["instrument_id"].as_str())
    .bind(decided_at)
    .fetch_optional(&mut **tx)
    .await?)
}

/// Selected pair, with the implementation shortfall diagnostic (fills against the decision mark).
fn selected_strategy(
    proposal: &Value,
    mark: Option<Decimal>,
    executions: &[ExecutionFact],
) -> Value {
    let mut selected = json!({
        "strategy_version": proposal["strategy_version"],
        "instrument_id": proposal["instrument_id"],
        "score_bp": proposal["score_bp"],
        "runner_up": proposal["runner_up"],
    });
    let buys = || executions.iter().filter(|e| e.side == Side::Buy);
    let quantity: i64 = buys().map(|e| e.qty).sum();
    if let (Some(mark), true) = (mark, quantity > 0) {
        let basis: Decimal = buys().map(|e| Decimal::from(e.qty) * e.price).sum();
        selected["implementation_shortfall"] = json!({
            "decision_mark": fmt2(mark),
            "average_entry_price": fmt2(basis / Decimal::from(quantity)),
            "amount": fmt2(basis - mark * Decimal::from(quantity)),
        });
    }
    selected
}

/// What a Market run's receipt says instead of zero allocations (lead decision): no shared
/// research or compute pool exists outside fixture sessions, so nothing is allocated.
pub const MARKET_ALLOCATION_NOTE: &str =
    "No allocations: shared research and compute pools are defined only for fixture sessions.";

/// A Market run's receipt drops the allocation amounts (never charged) and says why.
fn market_body(mut body: Value, market: bool) -> Value {
    if let (true, Some(o)) = (market, body.as_object_mut()) {
        o.remove("llm_allocated");
        o.remove("other_allocated");
        o.insert("allocation_note".into(), json!(MARKET_ALLOCATION_NOTE));
    }
    body
}

/// The calibration a Market run was scored from (its `calibration_use` row): label and digest, for
/// the receipt (design 11.6). None for a run scored without a stored calibration, so the receipt
/// of a fixture run, and its digest, are unchanged.
async fn calibration_fact(tx: &mut Tx<'_>, run: RunId) -> Result<Option<Value>, StorageError> {
    let row: Option<(String, String)> = sqlx::query_as(
        "SELECT c.label, c.digest
           FROM desk.calibration_use u
           JOIN desk.calibration c
             ON c.tenant_id = u.tenant_id AND c.calibration_id = u.calibration_id
          WHERE u.tenant_id = desk.current_tenant() AND u.run_id = $1",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row.map(|(label, digest)| json!({ "label": label, "digest": digest })))
}

/// Adds the optional `calibration` fact; omitted when there is none.
fn with_calibration(mut body: Value, fact: &Option<Value>) -> Value {
    if let (Some(f), Some(o)) = (fact, body.as_object_mut()) {
        o.insert("calibration".into(), f.clone());
    }
    body
}

/// Finding edge 7 (X-1): an exploration run's receipt says so (`lane`); every other receipt, and
/// its digest, is unchanged.
fn with_lane(mut body: Value, exploring: bool) -> Value {
    if let (true, Some(o)) = (exploring, body.as_object_mut()) {
        o.insert("lane".into(), json!(crate::admission::exploration::LANE));
    }
    body
}

/// Overnight-paper design 11 (`receipt.v1.json#/properties/overnight`): the receipt of a run that
/// holds overnight (paper only) and has an entry fill. `None` for every other run, so intraday
/// receipts and their digests are unchanged. Every value is a recorded fact read in SQL:
/// - `entry_date` / `exit_date`: New York dates of the first buy fill and, once `closed`, the last
///   sell fill.
/// - `sessions_held`: `desk.run_session` rows - 1 (0 while none is recorded).
/// - `exit_rule`: a fill of the resting stop is `stop`; otherwise the rule of the `exit.triggered`
///   event that named the filling intent, kept only when the contract names it (`time_stop`,
///   `stop_breached` -> `stop`, `corporate_action`, `signal`). A person's flatten, a scale-out or
///   a trailing exit has no contract value, so the field is omitted, never invented.
/// - `entry_vs_open_bp`: (average entry - official open) / open x 10000, 2 dp half-even, from the
///   stored daily bar of the entry date (`calibration_bar_daily`, adjusted prices; sip preferred).
///   Omitted when no bar is stored, never zero.
///
/// Alpaca paper overnight holds, gtc stops and corporate actions were never exercised against the
/// real service.
pub async fn overnight_fact(
    tx: &mut Tx<'_>,
    run: RunId,
    closed: bool,
) -> Result<Option<Value>, StorageError> {
    let head: Option<(bool, Option<Uuid>, Option<String>)> = sqlx::query_as(
        "SELECT hold_overnight, market_connection_id, market_symbol FROM desk.workflow_run
          WHERE tenant_id = desk.current_tenant() AND run_id = $1",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let Some((true, connection, symbol)) = head else {
        return Ok(None);
    };
    let fills = "FROM desk.execution e
           JOIN desk.order_intent i USING (tenant_id, account_id, environment, intent_id)
          WHERE e.tenant_id = desk.current_tenant() AND i.run_id = $1 AND e.status <> 'busted'";
    let entry: Option<(Option<String>, Option<Decimal>)> = sqlx::query_as(&format!(
        "SELECT (array_agg(to_char(e.venue_time AT TIME ZONE 'America/New_York', 'YYYY-MM-DD')
                           ORDER BY e.venue_time, e.received_at, e.broker_execution_id))[1],
                SUM(e.quantity * e.price_usd) / NULLIF(SUM(e.quantity), 0)
         {fills} AND e.side = 'buy'"
    ))
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let Some((Some(entry_date), average)) = entry else {
        return Ok(None);
    };
    let rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM desk.run_session
          WHERE tenant_id = desk.current_tenant() AND run_id = $1",
    )
    .bind(run.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    let mut fact = json!({ "entry_date": entry_date, "sessions_held": (rows - 1).max(0) });
    if closed {
        let last: Option<(String, String, Uuid)> = sqlx::query_as(&format!(
            "SELECT to_char(e.venue_time AT TIME ZONE 'America/New_York', 'YYYY-MM-DD'),
                    i.kind, i.intent_id
             {fills} AND e.side = 'sell'
             ORDER BY e.venue_time DESC, e.received_at DESC, e.broker_execution_id DESC LIMIT 1"
        ))
        .bind(run.as_uuid())
        .fetch_optional(&mut **tx)
        .await?;
        if let Some((exit_date, kind, intent)) = last {
            fact["exit_date"] = json!(exit_date);
            let rule: Option<String> = if kind == "protective" {
                Some("stop".into())
            } else {
                sqlx::query_scalar(
                    "SELECT payload->>'rule' FROM desk.trace_event
                      WHERE tenant_id = desk.current_tenant() AND run_id = $1
                        AND event_type = $2 AND payload->>'intent_id' = $3
                      ORDER BY seq DESC LIMIT 1",
                )
                .bind(run.as_uuid())
                .bind(EventType::ExitTriggered.as_str())
                .bind(intent.to_string())
                .fetch_optional(&mut **tx)
                .await?
                .flatten()
            };
            let rule = match rule.as_deref() {
                Some("stop" | "stop_breached") => Some("stop"),
                Some("time_stop") => Some("time_stop"),
                Some("corporate_action") => Some("corporate_action"),
                Some("signal") => Some("signal"),
                _ => None,
            };
            if let Some(rule) = rule {
                fact["exit_rule"] = json!(rule);
            }
        }
    }
    if let (Some(connection), Some(symbol), Some(average)) = (connection, symbol, average) {
        let open: Option<Decimal> = sqlx::query_scalar(
            "SELECT open FROM desk.calibration_bar_daily
              WHERE tenant_id = desk.current_tenant() AND connection_id = $1 AND symbol = $2
                AND session_date = $3::date
              ORDER BY feed DESC LIMIT 1",
        )
        .bind(connection)
        .bind(symbol)
        .bind(&entry_date)
        .fetch_optional(&mut **tx)
        .await?;
        if let Some(open) = open.filter(|o| o.is_sign_positive() && !o.is_zero()) {
            fact["entry_vs_open_bp"] = json!(fmt2((average - open) / open * Decimal::from(10_000)));
        }
    }
    Ok(Some(fact))
}

/// Adds the optional `overnight` fact; omitted when there is none. A bp figure already published
/// is kept, and once a receipt is final its presence is frozen too: the daily bar is adjusted data
/// that may arrive or be restated later, which must not read as a correction of a final receipt.
fn with_overnight(mut body: Value, fact: &Option<Value>, previous: Option<&Value>) -> Value {
    if let (Some(f), Some(o)) = (fact, body.as_object_mut()) {
        let mut f = f.clone();
        let published = previous.and_then(|p| p["overnight"].get("entry_vs_open_bp"));
        let final_ = previous.is_some_and(|p| p["status"] == "final");
        match (published, f.as_object_mut()) {
            (Some(bp), Some(m)) => {
                m.insert("entry_vs_open_bp".into(), bp.clone());
            }
            (None, Some(m)) if final_ => {
                m.remove("entry_vs_open_bp");
            }
            _ => {}
        }
        o.insert("overnight".into(), f);
    }
    body
}

/// Evidence a Market run saw at its start: the vendor-news refs of its `run.created` snapshot.
async fn market_evidence(tx: &mut Tx<'_>, run: RunId) -> Result<Vec<String>, StorageError> {
    let refs: Option<Value> = sqlx::query_scalar(
        "SELECT payload->'snapshot'->'evidence_refs' FROM desk.trace_event
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND event_type = $2
          ORDER BY seq LIMIT 1",
    )
    .bind(run.as_uuid())
    .bind(EventType::RunCreated.as_str())
    .fetch_optional(&mut **tx)
    .await?
    .flatten();
    Ok(refs
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect())
}

/// When a run without a trade was declined or abstained, from its terminal event.
async fn ended_at(tx: &mut Tx<'_>, run: RunId) -> Result<Option<DateTime<Utc>>, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT occurred_at FROM desk.trace_event
          WHERE tenant_id = desk.current_tenant() AND run_id = $1
            AND event_type = ANY($2)
          ORDER BY seq DESC LIMIT 1",
    )
    .bind(run.as_uuid())
    .bind(vec![
        EventType::RunAbstained.as_str(),
        EventType::ApprovalDeclined.as_str(),
    ])
    .fetch_optional(&mut **tx)
    .await?)
}

/// The parts of a body whose change warrants a new revision.
fn substance(body: &Value) -> Value {
    let mut body = body.clone();
    if let Some(o) = body.as_object_mut() {
        for key in [
            "revision",
            "reconciled_at",
            "journal_watermark",
            "usage_watermark",
            "adjustments",
        ] {
            o.remove(key);
        }
    }
    body
}

async fn review_submitted(tx: &mut Tx<'_>, run: RunId) -> Result<bool, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.projection_watermark
                         WHERE tenant_id = desk.current_tenant() AND projection = $1)",
    )
    .bind(review_projection(run))
    .fetch_one(&mut **tx)
    .await?)
}

fn review_projection(run: RunId) -> String {
    format!("outcome_review:{run}")
}

/// Stores the outcome reviewer's result, settles, and returns the latest `(revision, status)`.
pub async fn submit_review(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run_id: RunId,
    research_ticket: Option<&str>,
) -> Result<(i32, String), StorageError> {
    let run = load_run(tx, tenant, run_id).await?;
    if run.status != RunStatus::Closed.as_str() {
        return Err(StorageError::Conflict(
            "the outcome review needs a closed run".into(),
        ));
    }
    if let Some(hypothesis) = research_ticket.filter(|t| !t.trim().is_empty()) {
        sqlx::query(
            "INSERT INTO desk.research_ticket (tenant_id, ticket_id, run_id, hypothesis)
             SELECT $1, $2, $3, $4 WHERE NOT EXISTS (
                 SELECT 1 FROM desk.research_ticket
                  WHERE tenant_id = $1 AND run_id = $3 AND hypothesis = $4)",
        )
        .bind(tenant.as_uuid())
        .bind(Uuid::new_v4())
        .bind(run_id.as_uuid())
        .bind(hypothesis)
        .execute(&mut **tx)
        .await?;
    }
    sqlx::query(
        "INSERT INTO desk.projection_watermark (tenant_id, projection, watermark) VALUES ($1,$2,1)
         ON CONFLICT (tenant_id, projection) DO NOTHING",
    )
    .bind(tenant.as_uuid())
    .bind(review_projection(run_id))
    .execute(&mut **tx)
    .await?;
    settle_receipt(tx, tenant, run_id).await?;
    sqlx::query_as(
        "SELECT revision, status FROM desk.receipt_revision
          WHERE tenant_id = $1 AND run_id = $2 ORDER BY revision DESC LIMIT 1",
    )
    .bind(tenant.as_uuid())
    .bind(run_id.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| StorageError::Conflict("the run has no closed position to settle".into()))
}

/// Returns the new receipt revision, if one was written. Does nothing for a run that is neither
/// terminal nor has a closed position, and when nothing changed since the last revision.
pub async fn settle_receipt(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    run: RunId,
) -> Result<Option<i32>, StorageError> {
    let run_id = run;
    let run = load_run(tx, tenant, run_id).await?;
    // A fixture run's receipt uses its session's economics (allocations, evidence, marks). A
    // Market run (no fixture) gets the same receipt from its own facts: real model charges, its
    // fills and ledger, the vendor evidence of its snapshot and the market mark at decision. It
    // gets no allocations: their pool amounts exist only in fixture sessions, and none is
    // invented. This runs inside booking transactions, so the Market path never adds a failure.
    let fx = match run.fixture.as_deref() {
        Some(fixture) => Some(session(fixture)?),
        None => None,
    };
    let episode = load_episode(tx, run_id).await?;
    let kind = if run.status == RunStatus::Declined.as_str() {
        "declined"
    } else if run.status == RunStatus::Abstained.as_str() {
        "abstained"
    } else if episode.as_ref().is_some_and(|e| e.closed) {
        "trade"
    } else {
        return Ok(None);
    };
    let trade = kind == "trade";
    let clock: Option<(String, DateTime<Utc>, i32)> = sqlx::query_as(
        "SELECT clock_kind, session_start, bar FROM desk.run_clock
          WHERE tenant_id = $1 AND run_id = $2",
    )
    .bind(tenant.as_uuid())
    .bind(run_id.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    // Fixture economics are stamped in simulated time, at the moment the run ended: a late charge
    // must not depend on the bar the clock has reached by the time it arrives.
    let at = match clock {
        Some((kind, start, bar)) if kind == "simulated" => {
            let ended = match &episode {
                Some(e) if trade => Some(e.confirmed_at),
                _ => ended_at(tx, run_id).await?,
            };
            // Without a closing fact the run's clock stopped when the run ended.
            ended.unwrap_or_else(|| bar_time(start, bar.unsigned_abs()))
        }
        _ => Utc::now(),
    };
    let decision = load_decision(tx, run_id).await?;
    let attempts = load_attempts(tx, run_id).await?;

    for a in &attempts {
        if a.basis.is_some() {
            book_capped_charge(tx, tenant, &run, run_id, a, at).await?;
        } else if let Some(cost) = a.cost.filter(|c| !c.is_zero()) {
            let journal = model_charge(a.id, cost, at, run_id);
            insert_journal(tx, tenant, run.account, run.environment, &journal).await?;
        }
    }
    if let (Some(d), Some(fx)) = (decision.as_ref().filter(|d| trade && d.approved), fx) {
        post_allocations(tx, tenant, run_id, &run, d.id, fx, at).await?;
    }
    let allocated: Vec<(String, Decimal)> = sqlx::query_as(
        "SELECT kind, SUM(amount_usd) FROM desk.charge_allocation
          WHERE tenant_id = $1 AND run_id = $2 GROUP BY kind",
    )
    .bind(tenant.as_uuid())
    .bind(run_id.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    let allocated_of = |kind: &str| -> Decimal {
        allocated
            .iter()
            .filter(|(k, _)| k == kind)
            .map(|(_, v)| *v)
            .sum()
    };

    let fills = load_fills(tx, run_id, &run).await?;
    let previous = receipts::latest(tx, run_id).await?;

    let snapshot_as_of: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT s.as_of FROM desk.workflow_run r JOIN desk.snapshot s USING (snapshot_id)
          WHERE r.tenant_id = $1 AND r.run_id = $2",
    )
    .bind(tenant.as_uuid())
    .bind(run_id.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let decided_at = decision
        .as_ref()
        .and_then(|d| d.proposal["decided_at"].as_str())
        .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
        .map(|t| t.with_timezone(&Utc))
        .or(snapshot_as_of)
        .unwrap_or(fx.map_or(run.created_at, |fx| fx.decision_cutoff));

    let strategy_version = match decision
        .as_ref()
        .and_then(|d| d.proposal["strategy_version"].as_str())
        .map(str::to_owned)
        .or_else(|| episode.as_ref().map(|e| e.strategy_version.clone()))
    {
        Some(v) => v,
        None => {
            sqlx::query_scalar(
                "SELECT strategy_version_ids[1] FROM desk.mandate_version
              WHERE tenant_id = $1 AND mandate_id = $2 AND revision = $3",
            )
            .bind(tenant.as_uuid())
            .bind(run.mandate.as_uuid())
            .bind(run.mandate_revision)
            .fetch_one(&mut **tx)
            .await?
        }
    };

    // Later revisions keep the allocation recorded at first settlement.
    let opening = match previous
        .as_ref()
        .filter(|_| trade)
        .and_then(|p| p["opening_broker_cash"].as_str())
        .and_then(|s| s.parse().ok())
    {
        Some(v) => v,
        None => opening_allocation(tx, run_id, &run).await?,
    };

    let journal_fees: Decimal = sqlx::query_scalar(
        "SELECT COALESCE(SUM(p.amount), 0) FROM desk.posting p
           JOIN desk.journal_transaction j USING (tenant_id, journal_id)
          WHERE j.tenant_id = $1 AND j.run_id = $2 AND p.ledger_account = $3",
    )
    .bind(tenant.as_uuid())
    .bind(run_id.as_uuid())
    .bind(BROKER_FEES)
    .fetch_one(&mut **tx)
    .await?;
    let execution_fees: Decimal = fills.executions.iter().map(|e| e.fee).sum();

    let unresolved = attempts
        .iter()
        .any(|a| a.finality == "pending" || a.finality == "in_flight");
    // No outcome reviewer runs for a Market run (its research worker is not resumed), so its
    // receipt does not wait for one.
    let awaiting_review =
        trade && run.full_team && fx.is_some() && !review_submitted(tx, run_id).await?;
    let status = if unresolved || awaiting_review {
        "provisional"
    } else {
        "final"
    };

    let usage_rows: Vec<Value> = attempts
        .iter()
        .map(|a| {
            let (cost, finality) = match (a.cost, a.finality.as_str()) {
                (Some(c), _) => (c, "final"),
                (None, "failed_unbilled") => (Decimal::ZERO, "failed_unbilled"),
                (None, f) => (a.estimate, f),
            };
            let mut row = json!({
                "role": a.role, "input_tokens": a.input_tokens,
                "output_tokens": a.output_tokens, "cost": fmt2(cost), "finality": finality,
                "model": a.model, "profile_revision": a.profile_revision,
            });
            // Only a charge that is the reserved worst case says so: every other row, and so
            // every fixture receipt, is unchanged.
            if a.basis.as_deref() == Some(usage::UPPER_BOUND) && a.cost.is_some() {
                row["cost_basis"] = json!(usage::UPPER_BOUND);
            }
            row
        })
        .collect();

    let source = fills.source.clone().unwrap_or_else(|| "none".into());
    let live = run.environment == Environment::Live;
    let simulation_label = match (source.as_str(), fx) {
        ("simulation", Some(fx)) => format!(
            "Paper receipt · Simulated execution (local simulator, seeded fill schedule {})",
            fx.session_id
        ),
        ("alpaca_paper", None) => {
            "Paper receipt · Alpaca paper execution · Real market data".into()
        }
        ("alpaca_paper", _) => "Paper receipt · Alpaca paper execution".into(),
        ("alpaca_live", _) => "Live receipt · Alpaca live execution · Real money".into(),
        ("robinhood_mcp", _) => "Receipt · Robinhood MCP execution".into(),
        (_, None) if live => "Live receipt · No order was submitted".into(),
        (_, None) => "Paper receipt · Real market data · No order was submitted".into(),
        _ => "Paper receipt · No order was submitted".into(),
    };
    let selected = match &decision {
        Some(d) => {
            let mark = match fx {
                Some(fx) => {
                    fixture_decision_mark(tx, &d.proposal, &fx.session_id, decided_at).await?
                }
                None => match d.proposal["instrument_id"].as_str() {
                    Some(symbol) => crate::market_data::mark(tx, run.account, symbol, decided_at)
                        .await?
                        .map(|m| m.price),
                    None => None,
                },
            };
            Some(selected_strategy(&d.proposal, mark, &fills.executions))
        }
        None => None,
    };
    let pair = decision.as_ref().and_then(|d| {
        Some((
            d.proposal["instrument_id"].as_str()?,
            d.proposal["strategy_version"].as_str()?,
        ))
    });
    let alternatives = rejected_alternatives(tx, run_id, pair).await?;

    let (journals, final_attempts) = (
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM desk.journal_transaction WHERE tenant_id = $1 AND run_id = $2",
        )
        .bind(tenant.as_uuid())
        .bind(run_id.as_uuid())
        .fetch_one(&mut **tx)
        .await?,
        attempts.iter().filter(|a| a.finality == "final").count(),
    );
    let revision = 1 + previous
        .as_ref()
        .and_then(|p| p["revision"].as_i64())
        .and_then(|r| i32::try_from(r).ok())
        .unwrap_or(0);

    let reservation = fills.entry_reservation.or_else(|| {
        decision
            .as_ref()
            .filter(|d| d.approved)
            .and_then(|d| d.proposal["cash_reservation"].as_str())
            .and_then(|s| s.parse().ok())
    });
    let mut inputs = ReceiptInputs {
        run_id,
        display_id: run.display_id.clone(),
        trade_id: episode
            .as_ref()
            .filter(|_| trade)
            .map(|e| TradeId::from_uuid(e.id)),
        decision_id: decision.as_ref().map(|d| d.id),
        proposal_digest: decision.as_ref().map(|d| d.digest.clone()),
        kind: kind.into(),
        status: status.into(),
        environment: run.environment,
        simulation_label,
        execution_source: source,
        strategy_version: strategy_version.clone(),
        evidence_at_decision: match fx {
            Some(fx) => evidence_at(fx, decided_at),
            None => market_evidence(tx, run_id).await?,
        },
        opening_broker_cash: opening,
        entry_reservation: reservation.unwrap_or_default(),
        executions: fills.executions,
        lot_matches: fills.lot_matches,
        usage: usage_rows,
        llm_direct: attempts.iter().filter_map(|a| a.cost).sum(),
        llm_allocated: allocated_of("shared_research"),
        other_allocated: allocated_of("other_compute"),
        fee_adjustment: if trade {
            journal_fees - execution_fees
        } else {
            Decimal::ZERO
        },
        protection: episode.as_ref().filter(|_| trade).map(|e| {
            json!({
                "confirmed_qty": e.confirmed, "desired_qty": e.desired,
                "uncovered_qty": (e.held - e.confirmed).max(0),
                "last_confirmed_at": e.confirmed_at.to_rfc3339_opts(SecondsFormat::AutoSi, true),
            })
        }),
        approved_terms: decision
            .as_ref()
            .filter(|d| d.approved)
            .map(|d| approved_terms(&d.proposal)),
        selected_strategy: selected,
        rejected_alternatives: alternatives,
        adjustments: previous
            .as_ref()
            .and_then(|p| p["adjustments"].as_array().cloned())
            .unwrap_or_default(),
        policy_revision: run.mandate_revision,
        journal_watermark: format!("journals:{journals}"),
        usage_watermark: format!("attempts:{final_attempts}/{}", attempts.len()),
        revision,
        reason: match kind {
            "declined" => run.reason.clone().or_else(|| Some(DECLINED_REASON.into())),
            "abstained" => run.reason.clone(),
            _ => None,
        },
        reconciled_at: (status == "final").then_some(at),
    };
    let calibration = calibration_fact(tx, run_id).await?;
    let exploring = crate::admission::exploration::run_is_exploration(tx, run_id).await?;
    let overnight = overnight_fact(tx, run_id, trade).await?;
    let mut body = with_overnight(
        with_lane(
            with_calibration(
                market_body(project_receipt(&inputs), fx.is_none()),
                &calibration,
            ),
            exploring,
        ),
        &overnight,
        previous.as_ref(),
    );
    if previous
        .as_ref()
        .is_some_and(|p| substance(p) == substance(&body))
    {
        return Ok(None);
    }
    // A change to an already final receipt is an adjustment linked to its event.
    let adjusted = previous.as_ref().filter(|p| p["status"] == "final");
    if let Some(p) = adjusted {
        inputs.adjustments.push(json!({
            "revision": revision,
            "supersedes_revision": p["revision"],
            "reason": "Late fee or cost correction",
            "previous_net_contribution": p["net_contribution"],
            "net_contribution": body["net_contribution"],
        }));
        body = with_overnight(
            with_lane(
                with_calibration(
                    market_body(project_receipt(&inputs), fx.is_none()),
                    &calibration,
                ),
                exploring,
            ),
            &overnight,
            previous.as_ref(),
        );
    }
    let event = trace::append(
        tx,
        tenant,
        NewEvent {
            run_id,
            account_id: run.account,
            environment: run.environment,
            decision_id: inputs.decision_id,
            event_type: EventType::ReceiptPublished,
            producer: "account.settlement".into(),
            producer_key: format!("receipt:{revision}"),
            occurred_at: at,
            parent_event_ids: Vec::new(),
            causation_id: None,
            strategy_version: Some(strategy_version),
            evidence_refs: Vec::new(),
            summary: format!("Receipt revision {revision} published ({status})."),
            payload: json!({
                "revision": revision, "status": status, "receipt_kind": kind,
                "net_contribution": body["net_contribution"],
            }),
            display: None,
            tape: false,
        },
    )
    .await?;
    sqlx::query(
        "INSERT INTO desk.receipt_revision (tenant_id, run_id, revision, trade_id, status, body,
           journal_watermark, usage_watermark, adjusting_event_id)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)",
    )
    .bind(tenant.as_uuid())
    .bind(run_id.as_uuid())
    .bind(revision)
    .bind(inputs.trade_id.map(|t| t.as_uuid()))
    .bind(status)
    .bind(&body)
    .bind(&inputs.journal_watermark)
    .bind(&inputs.usage_watermark)
    .bind(adjusted.map(|_| event.event_id.as_uuid()))
    .execute(&mut **tx)
    .await?;
    Ok(Some(revision))
}

#[cfg(test)]
mod overnight_tests {
    use super::*;

    #[test]
    fn the_overnight_fact_is_omitted_when_absent_and_keeps_a_published_open_gap() {
        let body = json!({ "net_contribution": "1.00" });
        assert_eq!(with_overnight(body.clone(), &None, None), body);
        let fact = Some(json!({ "entry_date": "2026-12-01", "sessions_held": 1,
                                "entry_vs_open_bp": "12.00" }));
        let out = with_overnight(body.clone(), &fact, None);
        assert_eq!(out["overnight"]["entry_vs_open_bp"], "12.00");
        // A restated daily bar never changes a figure already on the receipt.
        let previous = json!({ "overnight": { "entry_vs_open_bp": "9.00" } });
        let out = with_overnight(body.clone(), &fact, Some(&previous));
        assert_eq!(out["overnight"]["entry_vs_open_bp"], "9.00");
        assert_eq!(out["overnight"]["sessions_held"], 1);
        // A bar stored after the receipt went final adds nothing to it.
        let final_without = json!({ "status": "final", "overnight": { "sessions_held": 1 } });
        let out = with_overnight(body.clone(), &fact, Some(&final_without));
        assert!(out["overnight"].get("entry_vs_open_bp").is_none());
        // A provisional receipt still picks it up.
        let provisional = json!({ "status": "provisional", "overnight": { "sessions_held": 1 } });
        let out = with_overnight(body, &fact, Some(&provisional));
        assert_eq!(out["overnight"]["entry_vs_open_bp"], "12.00");
    }
}
