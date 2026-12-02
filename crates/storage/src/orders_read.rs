//! Owner: BE-ROOM (B5). Marks on the order journal and the flatten preview: average entry, mark
//! price and market P&L per run, and the estimated exit price of a flatten. Read only; the
//! journal and the plan themselves come from [`crate::orders`].
use crate::orders::{self, FlattenPlanDto, JournalAccountDto, JournalRunDto, OrderJournalDto};
use crate::runs_room::{self, RoomFill};
use crate::settlement::session;
use crate::summary::MarketSession;
use crate::tx::{self, Tx};
use crate::StorageError;
use chrono::{DateTime, Utc};
use domain::enums::Environment;
use domain::fixture::SessionFixture;
use domain::ids::{AccountId, IntentId, MandateId, RunId, TenantId};
use domain::money::fmt2;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

/// OpenAPI `OrderJournal` items with the BE-ROOM marks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JournalRunReadDto {
    #[serde(flatten)]
    pub run: JournalRunDto,
    /// Average price of the run's bought shares, 2 dp; `null` before a buy.
    pub avg_entry_price: Option<String>,
    /// Close of the run's fixture at its clock's bar; `null` before a buy.
    pub mark_price: Option<String>,
    /// The run's fills after broker fees, marked at `mark_price`: the snapshot's `market_pnl`.
    pub market_pnl: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrderJournalReadDto {
    pub items: Vec<JournalRunReadDto>,
    pub account: JournalAccountDto,
    pub broker_read_at: Option<String>,
    pub open_breaks: i64,
}

/// OpenAPI `FlattenPlan` with the estimated price.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlattenPlanReadDto {
    #[serde(flatten)]
    pub plan: FlattenPlanDto,
    /// Market sells fill near the current mark: the close at the clock's bar of the newest run
    /// holding the plan's instrument. `null` without a line or with lines in several instruments.
    pub estimated_price: Option<String>,
    /// The account's market session, as `AccountSummary.market_session` reports it.
    pub market_session: MarketSession,
    /// Each order in `plan.cancels`, in the same order, with the shares still working.
    pub cancel_leaves: Vec<CancelLeavesDto>,
    /// Shares of working entries the plan cancels: `leaves_qty` summed over the `entry` rows of
    /// `cancel_leaves` (protective stops it also cancels are not counted).
    pub cancel_qty: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CancelLeavesDto {
    pub intent_id: IntentId,
    pub leaves_qty: i64,
    /// entry | exit | protective | flatten
    pub kind: String,
}

/// The mark and fills of a run: a fixture run's close at its clock's bar; a Market run's newest
/// fresh market mark at `now` (`market_data::mark`), `None` without one.
struct Marked {
    mark: Option<Decimal>,
    fills: Vec<RoomFill>,
}

type MarkedRow = (
    Option<String>,
    i32,
    i32,
    DateTime<Utc>,
    Option<String>,
    uuid::Uuid,
);

async fn marked(
    tx: &mut Tx<'_>,
    run: RunId,
    now: DateTime<Utc>,
) -> Result<Option<Marked>, StorageError> {
    let row: Option<MarkedRow> = sqlx::query_as(
        "SELECT r.fixture, c.bar, c.last_bar, c.session_start,
                CASE WHEN r.run_source = 'market' THEN r.market_symbol END, r.account_id
           FROM desk.workflow_run r
           JOIN desk.run_clock c USING (tenant_id, run_id)
          WHERE r.tenant_id = desk.current_tenant() AND r.run_id = $1",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let Some((fixture, bar, last_bar, start, market_symbol, account)) = row else {
        return Ok(None);
    };
    if let Some(symbol) = market_symbol {
        let last = last_bar.unsigned_abs();
        let fills =
            runs_room::fills_by(tx, run, |at| runs_room::wall_bar(start, last, at), last).await?;
        let mark = crate::market_data::mark(tx, AccountId::from_uuid(account), &symbol, now)
            .await?
            .map(|m| m.price);
        return Ok(Some(Marked { mark, fills }));
    }
    let Some(fixture) = fixture else {
        return Ok(None);
    };
    let fx = session(&fixture)?;
    let bar = bar.unsigned_abs();
    let fills = runs_room::fills(tx, run, fx, bar).await?;
    Ok(Some(Marked {
        mark: close_at(fx, bar),
        fills,
    }))
}

fn close_at(fx: &SessionFixture, bar: u32) -> Option<Decimal> {
    fx.bars.rows.iter().rev().find(|r| r.0 <= bar).map(|r| r.4)
}

/// `(avg entry, mark, market P&L)` of the run's fills, `None`s before a buy. Without a mark the
/// P&L is known only once the run holds nothing.
fn marks(m: &Marked) -> (Option<String>, Option<String>, Option<String>) {
    if !m.fills.iter().any(|f| f.qty > 0) {
        return (None, None, None);
    }
    let cash: Decimal = m
        .fills
        .iter()
        .map(|f| -Decimal::from(f.qty) * f.price - f.fee)
        .sum();
    let held: i64 = m.fills.iter().map(|f| f.qty).sum();
    let pnl = match m.mark {
        Some(mark) => Some(fmt2(cash + Decimal::from(held) * mark)),
        None if held == 0 => Some(fmt2(cash)),
        None => None,
    };
    (runs_room::avg_entry_price(&m.fills), m.mark.map(fmt2), pnl)
}

/// [`orders::journal`] with the marks of every run.
pub async fn journal(
    tx: &mut Tx<'_>,
    account: AccountId,
) -> Result<OrderJournalReadDto, StorageError> {
    journal_at(tx, account, Utc::now()).await
}

/// [`journal`] with Market runs marked at wall-clock `now`.
pub async fn journal_at(
    tx: &mut Tx<'_>,
    account: AccountId,
    now: DateTime<Utc>,
) -> Result<OrderJournalReadDto, StorageError> {
    let OrderJournalDto {
        items,
        account: acct,
        broker_read_at,
        open_breaks,
    } = orders::journal(tx, account).await?;
    let mut out = Vec::with_capacity(items.len());
    for run in items {
        let (avg_entry_price, mark_price, market_pnl) = match marked(tx, run.run_id, now).await? {
            Some(m) => marks(&m),
            None => (None, None, None),
        };
        out.push(JournalRunReadDto {
            run,
            avg_entry_price,
            mark_price,
            market_pnl,
        });
    }
    Ok(OrderJournalReadDto {
        items: out,
        account: acct,
        broker_read_at,
        open_breaks,
    })
}

/// One run's [`journal_at`] item, or None when the run never reached an order.
pub(crate) async fn journal_run_at(
    tx: &mut Tx<'_>,
    account: AccountId,
    run: RunId,
    now: DateTime<Utc>,
) -> Result<Option<JournalRunReadDto>, StorageError> {
    let Some(run) = orders::journal_runs(tx, account, Some(run)).await?.pop() else {
        return Ok(None);
    };
    let (avg_entry_price, mark_price, market_pnl) = match marked(tx, run.run_id, now).await? {
        Some(m) => marks(&m),
        None => (None, None, None),
    };
    Ok(Some(JournalRunReadDto {
        run,
        avg_entry_price,
        mark_price,
        market_pnl,
    }))
}

/// [`orders::preview_flatten`] with the estimated price of its sells.
pub async fn preview_flatten(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    mandate: Option<MandateId>,
) -> Result<FlattenPlanReadDto, StorageError> {
    preview_flatten_at(pool, tenant, account, mandate, Utc::now()).await
}

/// [`preview_flatten`] with a Market position's price judged at wall-clock `now`.
pub async fn preview_flatten_at(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    mandate: Option<MandateId>,
    now: DateTime<Utc>,
) -> Result<FlattenPlanReadDto, StorageError> {
    let plan = orders::preview_flatten(pool, tenant, account, mandate).await?;
    let mut instruments: Vec<&str> = plan
        .lines
        .iter()
        .map(|l| l.instrument_id.as_str())
        .collect();
    instruments.dedup();
    let mut t = tx::scoped_snapshot(pool, tenant).await?;
    let estimated_price = match instruments.as_slice() {
        [instrument] => estimated_price(&mut t, account, instrument, now).await?,
        _ => None,
    };
    let environment: String = sqlx::query_scalar(
        "SELECT environment::text FROM desk.account
          WHERE tenant_id = desk.current_tenant() AND account_id = $1",
    )
    .bind(account.as_uuid())
    .fetch_one(&mut *t)
    .await?;
    let market_session = crate::summary::market_session_of(
        &mut t,
        account,
        environment == Environment::Paper.as_str(),
        now,
    )
    .await?;
    let ids: Vec<uuid::Uuid> = plan.cancels.iter().map(|i| i.as_uuid()).collect();
    let leaves: Vec<(uuid::Uuid, i64, String)> = sqlx::query_as(
        "SELECT intent_id, leaves_qty, kind FROM desk.order_intent
          WHERE tenant_id = desk.current_tenant() AND intent_id = ANY($1)",
    )
    .bind(&ids)
    .fetch_all(&mut *t)
    .await?;
    t.commit().await?;
    let cancel_leaves: Vec<CancelLeavesDto> = plan
        .cancels
        .iter()
        .map(|id| {
            let row = leaves.iter().find(|(i, ..)| i == &id.as_uuid());
            CancelLeavesDto {
                intent_id: *id,
                leaves_qty: row.map_or(0, |r| r.1),
                kind: row.map_or_else(String::new, |r| r.2.clone()),
            }
        })
        .collect();
    Ok(FlattenPlanReadDto {
        estimated_price,
        // The rule of `summary::account_summary`.
        market_session,
        cancel_qty: cancel_leaves
            .iter()
            .filter(|c| c.kind == "entry")
            .map(|c| c.leaves_qty)
            .sum(),
        cancel_leaves,
        plan,
    })
}

/// The close at the clock of the newest run of `account` that holds `instrument`; for a Market
/// run, the newest fresh market mark at `now` (a market sell fills near the bid), `None` without
/// one.
async fn estimated_price(
    tx: &mut Tx<'_>,
    account: AccountId,
    instrument: &str,
    now: DateTime<Utc>,
) -> Result<Option<String>, StorageError> {
    let row: Option<(Option<String>, i32, bool)> = sqlx::query_as(
        "SELECT r.fixture, c.bar, COALESCE(r.run_source = 'market', false)
           FROM desk.position_episode e
           JOIN desk.workflow_run r USING (tenant_id, run_id)
           JOIN desk.run_clock c USING (tenant_id, run_id)
          WHERE e.tenant_id = desk.current_tenant() AND e.account_id = $1
            AND e.instrument_id = $2 AND e.held_qty > 0
          ORDER BY r.created_at DESC LIMIT 1",
    )
    .bind(account.as_uuid())
    .bind(instrument)
    .fetch_optional(&mut **tx)
    .await?;
    match row {
        Some((_, _, true)) => Ok(crate::market_data::mark(tx, account, instrument, now)
            .await?
            .map(|m| fmt2(m.price))),
        Some((Some(fixture), bar, false)) => {
            Ok(close_at(session(&fixture)?, bar.unsigned_abs()).map(fmt2))
        }
        _ => Ok(None),
    }
}
