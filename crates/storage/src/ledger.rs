//! Owner: task G.
use crate::tx::Tx;
use crate::StorageError;
use ::ledger::{ExecutionFact, JournalEntry, JournalKind, LotMatchFact, LotView, NewLot};
use chrono::{DateTime, Utc};
use domain::enums::Environment;
use domain::ids::{AccountId, MandateId, RunId, TenantId};
use execution::Side;
use rust_decimal::Decimal;
use uuid::Uuid;

/// `false` when `source_key` already exists.
pub async fn insert_journal(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    j: &JournalEntry,
) -> Result<bool, StorageError> {
    if j.kind != JournalKind::Opening {
        ensure_opening(tx, tenant, account).await?;
    }
    write_journal(tx, tenant, account, env, j).await
}

#[allow(clippy::too_many_arguments)]
pub async fn insert_lot(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    mandate: MandateId,
    instrument: &str,
    opened_at: DateTime<Utc>,
    lot: &NewLot,
) -> Result<Uuid, StorageError> {
    let lot_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO desk.lot (tenant_id, lot_id, account_id, environment, mandate_id, instrument_id,
           open_execution_id, opened_at, quantity_initial, quantity_open, unit_cost_usd)
         VALUES ($1,$2,$3,$4::desk.environment,$5,$6,$7,$8,$9,$9,$10)",
    )
    .bind(tenant.as_uuid())
    .bind(lot_id)
    .bind(account.as_uuid())
    .bind(env.as_str())
    .bind(mandate.as_uuid())
    .bind(instrument)
    .bind(&lot.open_execution_id)
    .bind(opened_at)
    .bind(lot.qty)
    .bind(lot.unit_cost)
    .execute(&mut **tx)
    .await?;
    Ok(lot_id)
}

pub async fn open_lots_fifo(
    tx: &mut Tx<'_>,
    account: AccountId,
    mandate: MandateId,
    instrument: &str,
) -> Result<Vec<LotView>, StorageError> {
    open_lots_for(tx, account, mandate, instrument, None).await
}

/// The open lots a sell of `run` closes, in order: the run's own lots first (the lot is its
/// run's when the run booked the entry fill that opened it), then the rest of the mandate's
/// lots, each group oldest first. Without a run, the mandate's lots oldest first. Two runs of one
/// mandate that hold the same instrument therefore never close each other's lots.
pub async fn open_lots_for(
    tx: &mut Tx<'_>,
    account: AccountId,
    mandate: MandateId,
    instrument: &str,
    run: Option<RunId>,
) -> Result<Vec<LotView>, StorageError> {
    let rows: Vec<(Uuid, String, DateTime<Utc>, i64, Decimal)> = sqlx::query_as(
        "SELECT l.lot_id, l.open_execution_id, l.opened_at, l.quantity_open, l.unit_cost_usd
           FROM desk.lot l
          WHERE l.account_id = $1 AND l.mandate_id = $2 AND l.instrument_id = $3
            AND l.quantity_open > 0
          ORDER BY CASE WHEN $4::uuid IS NOT NULL AND EXISTS (
                     SELECT 1 FROM desk.journal_transaction j
                      WHERE j.tenant_id = l.tenant_id AND j.account_id = l.account_id
                        AND j.kind = 'entry_fill' AND j.run_id = $4
                        AND j.source_key IN ('exec:' || l.open_execution_id,
                                             'exec:' || l.open_execution_id || '@' || l.account_id))
                   THEN 0 ELSE 1 END,
                   l.opened_at, l.open_execution_id
          FOR UPDATE OF l",
    )
    .bind(account.as_uuid())
    .bind(mandate.as_uuid())
    .bind(instrument)
    .bind(run.map(|r| r.as_uuid()))
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(lot_id, open_execution_id, opened_at, qty_open, unit_cost)| LotView {
                lot_id,
                open_execution_id,
                opened_at,
                qty_open,
                unit_cost,
            },
        )
        .collect())
}

pub async fn apply_lot_matches(
    tx: &mut Tx<'_>,
    close_execution_id: &str,
    m: &[LotMatchFact],
) -> Result<(), StorageError> {
    for matched in m {
        let updated = sqlx::query(
            "UPDATE desk.lot SET quantity_open = quantity_open - $2
              WHERE lot_id = $1 AND quantity_open >= $2",
        )
        .bind(matched.lot_id)
        .bind(matched.qty)
        .execute(&mut **tx)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(StorageError::Conflict(format!(
                "lot {} cannot close {} shares",
                matched.lot_id, matched.qty
            )));
        }
        sqlx::query(
            "INSERT INTO desk.lot_match (tenant_id, match_id, lot_id, close_execution_id, quantity,
               basis_usd, proceeds_usd, realized_usd)
             SELECT tenant_id, $1, lot_id, $3, $4, $5, $6, $7 FROM desk.lot WHERE lot_id = $2",
        )
        .bind(Uuid::new_v4())
        .bind(matched.lot_id)
        .bind(close_execution_id)
        .bind(matched.qty)
        .bind(matched.basis)
        .bind(matched.proceeds)
        .bind(matched.realized)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

/// Calls `ensure_opening`, then sums `cash:broker:trade_date`.
pub async fn ledger_cash(tx: &mut Tx<'_>, account: AccountId) -> Result<Decimal, StorageError> {
    let tenant: Uuid =
        sqlx::query_scalar("SELECT tenant_id FROM desk.account WHERE account_id = $1")
            .bind(account.as_uuid())
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(StorageError::NotFound("account"))?;
    ensure_opening(tx, TenantId::from_uuid(tenant), account).await?;
    Ok(sqlx::query_scalar(
        "SELECT COALESCE(SUM(p.amount), 0) FROM desk.posting p
           JOIN desk.journal_transaction j USING (tenant_id, journal_id)
          WHERE j.tenant_id = $1 AND j.account_id = $2 AND p.ledger_account = $3",
    )
    .bind(tenant)
    .bind(account.as_uuid())
    .bind(::ledger::CASH_TRADE_DATE)
    .fetch_one(&mut **tx)
    .await?)
}

/// Source key `opening:<account_id>`, amount `account.opening_cash_usd`; idempotent.
pub async fn ensure_opening(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
) -> Result<(), StorageError> {
    let (env, cash, created_at): (String, Decimal, DateTime<Utc>) = sqlx::query_as(
        "SELECT environment::text, opening_cash_usd, created_at FROM desk.account
          WHERE tenant_id = $1 AND account_id = $2",
    )
    .bind(tenant.as_uuid())
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("account"))?;
    // An empty account has nothing to post (zero postings are forbidden).
    if cash.is_zero() {
        return Ok(());
    }
    let opening = ::ledger::opening(account, cash, created_at);
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.journal_transaction
                         WHERE tenant_id = $1 AND source_key = $2)",
    )
    .bind(tenant.as_uuid())
    .bind(&opening.source_key)
    .fetch_one(&mut **tx)
    .await?;
    if !exists {
        write_journal(tx, tenant, account, environment(&env), &opening).await?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
pub enum PostOutcome {
    Posted {
        lot_id: Option<Uuid>,
        realized: Decimal,
    },
    AlreadyPosted,
}

/// The only ledger entry point of T3. Idempotent by source key; runs in the caller's transaction.
pub async fn post_execution(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    fact: &ExecutionFact,
) -> Result<PostOutcome, StorageError> {
    // Execution ids are unique per account at the broker, journal source keys per tenant: a second
    // account reusing an id gets an account qualified key instead of being dropped as a duplicate.
    let plain = format!("exec:{}", fact.execution_id);
    let suffix = format!("@{account}");
    let owners: Vec<Uuid> = sqlx::query_scalar(
        "SELECT account_id FROM desk.journal_transaction
          WHERE tenant_id = $1 AND source_key = ANY($2)",
    )
    .bind(tenant.as_uuid())
    .bind(vec![plain.clone(), format!("{plain}{suffix}")])
    .fetch_all(&mut **tx)
    .await?;
    if owners.contains(&account.as_uuid()) {
        return Ok(PostOutcome::AlreadyPosted);
    }
    let suffix = if owners.is_empty() { "" } else { &suffix };
    let keyed = |mut j: JournalEntry| {
        j.source_key.push_str(suffix);
        j
    };

    let (lot_id, realized) = match fact.side {
        Side::Buy => {
            let (journal, lot) = ::ledger::entry_fill(fact);
            if !insert_journal(tx, tenant, account, env, &keyed(journal)).await? {
                return Ok(PostOutcome::AlreadyPosted);
            }
            let lot_id = insert_lot(
                tx,
                tenant,
                account,
                env,
                fact.mandate_id,
                &fact.instrument_id,
                fact.at,
                &lot,
            )
            .await?;
            (Some(lot_id), Decimal::ZERO)
        }
        Side::Sell => {
            let lots = open_lots_for(
                tx,
                account,
                fact.mandate_id,
                &fact.instrument_id,
                fact.run_id,
            )
            .await?;
            let (journal, matches) = ::ledger::exit_fill(fact, &lots)
                .map_err(|e| StorageError::Conflict(e.to_string()))?;
            if !insert_journal(tx, tenant, account, env, &keyed(journal)).await? {
                return Ok(PostOutcome::AlreadyPosted);
            }
            apply_lot_matches(tx, &fact.execution_id, &matches).await?;
            (None, matches.iter().map(|m| m.realized).sum())
        }
    };
    if let Some(journal) = ::ledger::fee(fact) {
        insert_journal(tx, tenant, account, env, &keyed(journal)).await?;
    }
    Ok(PostOutcome::Posted { lot_id, realized })
}

/// Books a broker fee correction: `fact.fee` is the amount charged on top of what is already
/// booked for the execution (negative for a rebate), never a replacement. `correction_id` is the
/// immutable source of the correction; returns `false` when it was already posted. The caller then
/// moves the cash columns and calls `settle_receipt` for the new revision.
pub async fn post_fee_correction(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    fact: &ExecutionFact,
    correction_id: &str,
) -> Result<bool, StorageError> {
    let Some(mut journal) = ::ledger::fee(fact) else {
        return Ok(false);
    };
    journal.kind = JournalKind::Adjustment;
    journal.source_key = format!("{}:{correction_id}@{account}", journal.source_key);
    insert_journal(tx, tenant, account, env, &journal).await
}

pub(crate) fn environment(wire: &str) -> Environment {
    if wire == Environment::Live.as_str() {
        Environment::Live
    } else {
        Environment::Paper
    }
}

fn kind_str(kind: JournalKind) -> &'static str {
    match kind {
        JournalKind::Opening => "opening",
        JournalKind::EntryFill => "entry_fill",
        JournalKind::ExitFill => "exit_fill",
        JournalKind::Fee => "fee",
        JournalKind::ModelCharge => "model_charge",
        JournalKind::Allocation => "allocation",
        JournalKind::Reversal => "reversal",
        JournalKind::Adjustment => "adjustment",
        JournalKind::ExternalActivity => "external_activity",
    }
}

/// One journal and its postings. Balance is enforced by the deferred database trigger at commit.
async fn write_journal(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
    j: &JournalEntry,
) -> Result<bool, StorageError> {
    let journal_id = Uuid::new_v4();
    let inserted = sqlx::query(
        "INSERT INTO desk.journal_transaction (tenant_id, journal_id, account_id, environment,
           source_key, kind, mandate_id, run_id, occurred_at)
         VALUES ($1,$2,$3,$4::desk.environment,$5,$6,$7,$8,$9)
         ON CONFLICT (tenant_id, source_key) DO NOTHING",
    )
    .bind(tenant.as_uuid())
    .bind(journal_id)
    .bind(account.as_uuid())
    .bind(env.as_str())
    .bind(&j.source_key)
    .bind(kind_str(j.kind))
    .bind(j.mandate_id.map(|m| m.as_uuid()))
    .bind(j.run_id.map(|r| r.as_uuid()))
    .bind(j.occurred_at)
    .execute(&mut **tx)
    .await?;
    if inserted.rows_affected() == 0 {
        return Ok(false);
    }
    for (line, p) in (1i32..).zip(&j.postings) {
        sqlx::query(
            "INSERT INTO desk.posting (tenant_id, journal_id, line, ledger_account, currency, amount,
               mandate_id, instrument_id)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8)",
        )
        .bind(tenant.as_uuid())
        .bind(journal_id)
        .bind(line)
        .bind(&p.account)
        .bind(p.currency.as_str())
        .bind(p.amount)
        .bind(p.mandate_id.map(|m| m.as_uuid()))
        .bind(&p.instrument_id)
        .execute(&mut **tx)
        .await?;
    }
    Ok(true)
}
