//! Owner: task G; BE-ROOM (clock_now, equity dates/changes/anchor, per-strategy costs). Read projections over the ledger: account KPIs, equity series, performance and
//! the receipt archive.
use crate::discovery::WorkspaceKind;
use crate::ledger::ledger_cash;
use crate::settlement::session;
use crate::tx::Tx;
use crate::{limits, StorageError};
use ::ledger::{BROKER_FEES, LLM_EXPENSE, OTHER_EXPENSE, REALIZED_PNL};
use chrono::{DateTime, Days, NaiveDate, Utc};
use domain::enums::{Environment, RunStatus};
use domain::error::{ApiError, ErrorCode};
use domain::fixture::SessionFixture;
use domain::ids::{AccountId, ConnectionId, MandateId, RunId, TradeId};
use domain::money::{fmt2, serde_money2, Currency};
use domain::time::bar_time;
use market::session::SessionState;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use uuid::Uuid;

domain::string_enum!(MarketSession { Regular => "regular", Closed => "closed", Synthetic => "synthetic" });
domain::string_enum!(ConnectionHealth { Ok => "ok", Degraded => "degraded", Disconnected => "disconnected" });
domain::string_enum!(ReceiptStatus { Provisional => "provisional", Final => "final" });

/// Equity points render with 6 dp (numeric.json#equity_history).
mod points6 {
    use domain::money::fmt_dp;
    pub use domain::money::serde_money2::vec::deserialize;
    use rust_decimal::Decimal;
    use serde::Serializer;

    pub fn serialize<S: Serializer>(v: &[Decimal], s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(v.iter().map(|d| fmt_dp(*d, 6)))
    }
}

/// OpenAPI `AccountSummary`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountSummaryDto {
    pub account_id: AccountId,
    pub environment: Environment,
    pub currency: Currency,
    #[serde(with = "serde_money2")]
    pub equity: Decimal,
    #[serde(with = "serde_money2")]
    pub cash: Decimal,
    #[serde(with = "serde_money2")]
    pub reserved: Decimal,
    #[serde(with = "serde_money2")]
    pub available: Decimal,
    #[serde(with = "serde_money2")]
    pub net_trade_contribution: Decimal,
    pub closed_trades: i64,
    pub open_shares: i64,
    pub active_mandates: i64,
    pub configured_mandates: i64,
    pub session_label: String,
    pub market_session: MarketSession,
    pub data_age_ms: i64,
    pub pending_approvals: i64,
    pub connection_health: ConnectionHealth,
    pub partial_fill_unprotected: bool,
    pub watermark: i64,
    /// Summed over the active mandates, `Some(None)` (`null` on the wire) without one. `None`
    /// only for a document that does not carry the optional field.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub daily_loss: Option<Option<DailyLossDto>>,
    /// Desk time (BE-ROOM): the clock of the account's newest run (sim time for a simulated run),
    /// wall time without one. Always present in responses; optional for older documents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clock_now: Option<DateTime<Utc>>,
    /// How the account's open Market lots are valued (FIX-MKT2): absent when the account holds
    /// none, so fixture books are unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market_valuation: Option<MarketValuationDto>,
    /// Real desk 3.2. Always present in responses; optional for older documents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_kind: Option<WorkspaceKind>,
}

/// Open lots of Market runs and how `equity` values them: at the newest fresh market mark
/// (`market_data::mark`) or, with no fresh mark, at cost. `net_trade_contribution` counts final
/// trade receipts only, so a Market trade without a final receipt is not in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketValuationDto {
    pub open_lots: i64,
    pub marked_lots: i64,
    pub at_cost_lots: i64,
    /// Market trades whose receipt is not final yet (not in `net_trade_contribution`).
    pub trades_without_final_receipt: i64,
}

/// Keeps an explicit `null` apart from an absent field.
fn present<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Option<DailyLossDto>>, D::Error> {
    Option::deserialize(d).map(Some)
}

/// OpenAPI `AccountSummary.daily_loss`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DailyLossDto {
    #[serde(with = "serde_money2")]
    pub used: Decimal,
    #[serde(with = "serde_money2")]
    pub limit: Decimal,
    #[serde(with = "serde_money2")]
    pub headroom: Decimal,
    pub latched: bool,
    /// BE-ROOM: when the loss day turns over. Loss days run midnight to midnight New York time
    /// (`limits::loss_day`), so this is "00:00 ET".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_label: Option<String>,
}

/// The loss-day boundary of `limits::loss_day`: midnight in America/New_York.
pub const LOSS_RESET_LABEL: &str = "00:00 ET";

/// OpenAPI `EquityHistory`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EquityHistoryDto {
    /// "1W" | "1M" | "3M"
    pub range: String,
    pub currency: Currency,
    /// False: the series is the ledger's. True is for made-up demonstration data only.
    pub illustrative: bool,
    #[serde(with = "serde_money2")]
    pub end: Decimal,
    #[serde(with = "points6")]
    pub points: Vec<Decimal>,
    pub axis_labels: Vec<String>,
    /// BE-ROOM: the day of each point, `YYYY-MM-DD`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dates: Vec<String>,
    /// BE-ROOM: each point less the one before it (the first: less the opening cash), 2 dp.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<String>,
    /// BE-ROOM: the series against the point pinned with `?anchor=<index>` (default 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<EquityAnchorDto>,
}

/// `EquityHistory.anchor`: the change from a pinned point to the end of the series.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EquityAnchorDto {
    pub index: usize,
    pub date: String,
    /// `end` less the pinned point, 2 dp half-even.
    pub change: String,
    /// `change` as a percentage of the pinned point, 2 dp half-even.
    pub change_pct: String,
    /// Per point: the point less the pinned point, 2 dp half-even (same length as `points`).
    pub changes: Vec<String>,
    /// Per point: `changes[i]` as a percentage of the pinned point, 2 dp half-even.
    pub change_pcts: Vec<String>,
}

/// OpenAPI `Performance`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PerformanceDto {
    pub currency: Currency,
    pub closed_trades: i64,
    #[serde(with = "serde_money2")]
    pub gross_realized: Decimal,
    #[serde(with = "serde_money2")]
    pub broker_fees: Decimal,
    #[serde(with = "serde_money2")]
    pub model_charges: Decimal,
    #[serde(with = "serde_money2")]
    pub other_costs: Decimal,
    #[serde(with = "serde_money2")]
    pub net_contribution: Decimal,
    #[serde(with = "serde_money2")]
    pub unallocated_research: Decimal,
    pub pending_cost_attempts: i64,
    pub by_strategy: Vec<StrategyPerformanceDto>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StrategyPerformanceDto {
    pub strategy_label: String,
    pub closed_trades: i64,
    #[serde(with = "serde_money2")]
    pub gross: Decimal,
    #[serde(with = "serde_money2")]
    pub other_costs: Decimal,
    #[serde(with = "serde_money2")]
    pub net: Decimal,
    /// BE-ROOM: broker fees of the strategy's closed trades.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "serde_money2::option"
    )]
    pub broker_fees: Option<Decimal>,
    /// BE-ROOM: model charges plus allocated other costs (the mock's "Model + other" column).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "serde_money2::option"
    )]
    pub model_and_other: Option<Decimal>,
}

/// OpenAPI `ReceiptRow`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReceiptRowDto {
    pub run_id: RunId,
    pub display_id: String,
    /// Closed, Declined or Abstained.
    pub status: RunStatus,
    #[serde(with = "serde_money2::option")]
    pub broker_cash_change: Option<Decimal>,
    #[serde(with = "serde_money2::option")]
    pub net_contribution: Option<Decimal>,
    pub receipt_status: ReceiptStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trade_id: Option<TradeId>,
}

/// A writer lease expired for longer than this, with work pending, means disconnected.
const LEASE_GRACE_SECS: i32 = 60;
const DEFAULT_FIXTURE: &str = "earnings-session";
const BASE_STRATEGY: &str = "event-continuation@3";

struct Account {
    tenant: Uuid,
    environment: String,
    available: Decimal,
    reserved: Decimal,
    opening: Decimal,
}

async fn load_account(tx: &mut Tx<'_>, account: AccountId) -> Result<Account, StorageError> {
    let (tenant, environment, available, reserved, opening) = sqlx::query_as(
        "SELECT tenant_id, environment::text, available_usd, reserved_usd, opening_cash_usd
           FROM desk.account
          WHERE tenant_id = desk.current_tenant() AND account_id = $1",
    )
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("account"))?;
    Ok(Account {
        tenant,
        environment,
        available,
        reserved,
        opening,
    })
}

/// Open Market lots: `(open, marked from market data, carried at cost)`.
#[derive(Default)]
struct MarketLots {
    open: i64,
    marked: i64,
    at_cost: i64,
}

type OpenLotRow = (i64, Decimal, String, Option<String>, Option<i32>, bool);

#[allow(clippy::type_complexity)] // one-off row shapes
/// (open shares, their value at the mark of the owning run's current bar; unit cost without one).
/// A Market run's lot is marked from ingested market data at `now` (`market_data::mark`), at
/// cost without a fresh mark; a fixture lot never reads real market data.
async fn open_position_value(
    tx: &mut Tx<'_>,
    account: AccountId,
    now: DateTime<Utc>,
) -> Result<(i64, Decimal, MarketLots), StorageError> {
    let lots: Vec<OpenLotRow> = sqlx::query_as(
        "SELECT l.quantity_open, l.unit_cost_usd, l.instrument_id, r.fixture, c.bar,
                COALESCE(r.run_source = 'market', false)
           FROM desk.lot l
           LEFT JOIN desk.journal_transaction j
             ON j.tenant_id = l.tenant_id AND j.account_id = l.account_id
            AND j.kind = 'entry_fill'
            AND j.source_key IN ('exec:' || l.open_execution_id,
                                 'exec:' || l.open_execution_id || '@' || l.account_id)
           LEFT JOIN desk.workflow_run r ON r.tenant_id = j.tenant_id AND r.run_id = j.run_id
           LEFT JOIN desk.run_clock c ON c.tenant_id = r.tenant_id AND c.run_id = r.run_id
          WHERE l.tenant_id = desk.current_tenant() AND l.account_id = $1 AND l.quantity_open > 0",
    )
    .bind(account.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    let (mut shares, mut value) = (0, Decimal::ZERO);
    let mut market = MarketLots::default();
    for (quantity, unit_cost, instrument, fixture, bar, is_market) in lots {
        let mark: Option<Decimal> = match (fixture, bar) {
            _ if is_market => {
                let mark = crate::market_data::mark(tx, account, &instrument, now)
                    .await?
                    .map(|m| m.price);
                market.open += 1;
                if mark.is_some() {
                    market.marked += 1;
                } else {
                    market.at_cost += 1;
                }
                mark
            }
            (Some(fixture), Some(bar)) => {
                sqlx::query_scalar(
                    "SELECT price_usd FROM desk.mark
                      WHERE session_id = $1 AND instrument_id = $2 AND bar <= $3
                      ORDER BY bar DESC LIMIT 1",
                )
                .bind(&session(&fixture)?.session_id)
                .bind(&instrument)
                .bind(bar)
                .fetch_optional(&mut **tx)
                .await?
            }
            _ => None,
        };
        shares += quantity;
        value += Decimal::from(quantity) * mark.unwrap_or(unit_cost);
    }
    // Securities moved outside the desk are carried at their trade price.
    let external: Decimal = sqlx::query_scalar(
        "SELECT COALESCE(SUM(p.amount), 0) FROM desk.posting p
           JOIN desk.journal_transaction j USING (tenant_id, journal_id)
          WHERE j.tenant_id = desk.current_tenant() AND j.account_id = $1
            AND j.kind = 'external_activity' AND p.ledger_account LIKE $2 || ':%'",
    )
    .bind(account.as_uuid())
    .bind(::ledger::EXTERNAL_SECURITIES)
    .fetch_one(&mut **tx)
    .await?;
    value += external;
    Ok((shares, value, market))
}

type ActiveRunRow = (
    Option<String>,
    DateTime<Utc>,
    i32,
    Option<String>,
    DateTime<Utc>,
);

/// Age of the newest mark on the clock of the latest unfinished run; 0 without one. Synthetic data
/// is never aged against the wall clock. A Market run is aged at wall-clock `now` against its
/// symbol's newest ingested quote (`market_data::staleness`); with none, since the run started.
async fn data_age_ms(
    tx: &mut Tx<'_>,
    account: AccountId,
    now: DateTime<Utc>,
) -> Result<i64, StorageError> {
    let active: Option<ActiveRunRow> = sqlx::query_as(
        "SELECT r.fixture, c.session_start, c.bar,
                CASE WHEN r.run_source = 'market' THEN r.market_symbol END, r.created_at
           FROM desk.workflow_run r JOIN desk.run_clock c USING (tenant_id, run_id)
          WHERE r.tenant_id = desk.current_tenant() AND r.account_id = $1
            AND r.status NOT IN ('Closed','Declined','Abstained')
          ORDER BY r.created_at DESC, c.updated_at DESC LIMIT 1",
    )
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let Some((fixture, start, bar, market_symbol, created_at)) = active else {
        return Ok(0);
    };
    if let Some(symbol) = market_symbol {
        let st = crate::market_data::staleness(tx, account, &symbol, now).await?;
        let since = st.latest_venue_ts.unwrap_or(created_at);
        return Ok((now - since).num_milliseconds().max(0));
    }
    let Some(fixture) = fixture else {
        return Ok(0);
    };
    let now = bar_time(start, bar.unsigned_abs());
    let newest: Option<DateTime<Utc>> =
        sqlx::query_scalar("SELECT max(at) FROM desk.mark WHERE session_id = $1 AND at <= $2")
            .bind(&session(&fixture)?.session_id)
            .bind(now)
            .fetch_one(&mut **tx)
            .await?;
    Ok(newest.map_or(0, |at| (now - at).num_milliseconds().max(0)))
}

/// The time loss limits are read at. Simulated runs: the latest time any of the account's run
/// clocks has reached, so that no booked loss of the session is left out. Wall time while a
/// wall-clock run is unfinished, and for an account without simulated runs.
async fn loss_clock(tx: &mut Tx<'_>, account: AccountId) -> Result<DateTime<Utc>, StorageError> {
    let (wall, simulated): (Option<bool>, Option<DateTime<Utc>>) = sqlx::query_as(
        "SELECT bool_or(c.clock_kind <> 'simulated'
                          AND r.status NOT IN ('Closed','Declined','Abstained')),
                max(c.session_start + make_interval(mins => c.bar))
                  FILTER (WHERE c.clock_kind = 'simulated')
           FROM desk.workflow_run r JOIN desk.run_clock c USING (tenant_id, run_id)
          WHERE r.tenant_id = desk.current_tenant() AND r.account_id = $1",
    )
    .bind(account.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    Ok(simulated
        .filter(|_| wall != Some(true))
        .unwrap_or_else(Utc::now))
}

/// Latest receipt body of every run of the account.
async fn latest_receipts(tx: &mut Tx<'_>, account: AccountId) -> Result<Vec<Value>, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT DISTINCT ON (v.run_id) v.body
           FROM desk.receipt_revision v JOIN desk.workflow_run r USING (tenant_id, run_id)
          WHERE r.tenant_id = desk.current_tenant() AND r.account_id = $1
          ORDER BY v.run_id, v.revision DESC",
    )
    .bind(account.as_uuid())
    .fetch_all(&mut **tx)
    .await?)
}

fn money(body: &Value, key: &str) -> Decimal {
    body[key]
        .as_str()
        .and_then(|s| s.parse().ok())
        .unwrap_or_default()
}

/// `(fixture, Market symbol, clock session start)` of the newest run.
type NewestRunRow = (Option<String>, Option<String>, Option<DateTime<Utc>>);

/// `(label, date)` of the session of the account's newest run; the default fixture session before
/// any run. A Market run (no fixture) names its real regular session, dated by its clock's
/// session start (the venue open). A real workspace (real desk 3.2) without a Market run names the
/// venue calendar's session at `now`, or "Market closed" without one: never a fixture session.
async fn current_session(
    tx: &mut Tx<'_>,
    account: AccountId,
    now: DateTime<Utc>,
) -> Result<(String, NaiveDate), StorageError> {
    let newest: Option<NewestRunRow> = sqlx::query_as(
        "SELECT r.fixture, CASE WHEN r.run_source = 'market' THEN r.market_symbol END,
                c.session_start
           FROM desk.workflow_run r
           LEFT JOIN desk.run_clock c USING (tenant_id, run_id)
          WHERE r.tenant_id = desk.current_tenant() AND r.account_id = $1
          ORDER BY r.created_at DESC, length(r.display_id) DESC, r.display_id DESC LIMIT 1",
    )
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((None, Some(symbol), Some(open))) = &newest {
        return Ok((market_session_label(symbol, *open), open.date_naive()));
    }
    if crate::discovery::workspace_kind(tx).await? == WorkspaceKind::Real {
        return Ok(match calendar_state(tx, account, now).await? {
            SessionState::Open { session }
            | SessionState::PreOpen { session }
            | SessionState::AfterClose { session } => (
                format!(
                    "{} · Market session",
                    session.open_at.format("%A, %B %-d, %Y")
                ),
                session.date,
            ),
            SessionState::NoSession => ("Market closed".into(), now.date_naive()),
        });
    }
    let fixture = newest.and_then(|(f, ..)| f);
    let fx: &SessionFixture = session(fixture.as_deref().unwrap_or(DEFAULT_FIXTURE))?;
    Ok((fx.session_label.clone(), fx.session_start.date_naive()))
}

/// The account's market session: for a book whose newest run is a Market run, its real session
/// at wall-clock `now` (`regular` inside it, else `closed`); otherwise the old rule (paper books
/// trade a synthetic session, live ones show `closed`).
pub(crate) async fn market_session_of(
    tx: &mut Tx<'_>,
    account: AccountId,
    paper: bool,
    now: DateTime<Utc>,
) -> Result<MarketSession, StorageError> {
    let symbol: Option<Option<String>> = sqlx::query_scalar(
        "SELECT CASE WHEN run_source = 'market' THEN market_symbol END FROM desk.workflow_run
          WHERE tenant_id = desk.current_tenant() AND account_id = $1
          ORDER BY created_at DESC, length(display_id) DESC, display_id DESC LIMIT 1",
    )
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    Ok(match symbol.flatten() {
        Some(symbol) => match crate::market_data::session_state(tx, account, &symbol, now).await? {
            market::session::SessionState::Open { .. } => MarketSession::Regular,
            _ => MarketSession::Closed,
        },
        None if crate::discovery::workspace_kind(tx).await? == WorkspaceKind::Real => {
            match calendar_state(tx, account, now).await? {
                SessionState::Open { .. } => MarketSession::Regular,
                _ => MarketSession::Closed,
            }
        }
        None if paper => MarketSession::Synthetic,
        None => MarketSession::Closed,
    })
}

/// The account's venue calendar at `now`, from the connection that ingested it most recently;
/// `NoSession` when none has.
async fn calendar_state(
    tx: &mut Tx<'_>,
    account: AccountId,
    now: DateTime<Utc>,
) -> Result<SessionState, StorageError> {
    let connection: Option<Uuid> = sqlx::query_scalar(
        "SELECT s.connection_id FROM desk.market_session s
           JOIN desk.broker_connection c USING (tenant_id, connection_id)
          WHERE s.tenant_id = desk.current_tenant() AND c.account_id = $1
          ORDER BY s.fetched_at DESC LIMIT 1",
    )
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let Some(connection) = connection else {
        return Ok(SessionState::NoSession);
    };
    let sessions = crate::market_data::sessions_between(
        tx,
        ConnectionId::from_uuid(connection),
        (now - chrono::Duration::days(2)).date_naive(),
        (now + chrono::Duration::days(2)).date_naive(),
    )
    .await?;
    Ok(market::session::session_state(&sessions, now))
}

/// "Tuesday, December 1, 2026 · Market session · AAPL": a real regular session (the fixture
/// labels say "Synthetic market session").
pub fn market_session_label(symbol: &str, open: DateTime<Utc>) -> String {
    format!(
        "{} · Market session · {symbol}",
        open.format("%A, %B %-d, %Y")
    )
}

/// Writes the opening journal if it is missing, so the transaction must not be read only.
pub async fn account_summary(
    tx: &mut Tx<'_>,
    account: AccountId,
) -> Result<AccountSummaryDto, StorageError> {
    account_summary_at(tx, account, Utc::now()).await
}

/// [`account_summary`] with Market lots and data age judged at wall-clock `now`.
pub async fn account_summary_at(
    tx: &mut Tx<'_>,
    account: AccountId,
    now: DateTime<Utc>,
) -> Result<AccountSummaryDto, StorageError> {
    let a = load_account(tx, account).await?;
    let cash = ledger_cash(tx, account).await?;
    if let Err(mismatch) = ::ledger::invariants::check_balanced_cash(a.available, a.reserved, cash)
    {
        // Opening a break is the reconciler's job; a read must still answer.
        tracing::warn!(%account, %mismatch, "account and ledger cash differ");
    }
    let (open_shares, position_value, market_lots) = open_position_value(tx, account, now).await?;
    let net_trade_contribution = latest_receipts(tx, account)
        .await?
        .iter()
        .filter(|r| r["receipt_kind"] == "trade" && r["status"] == "final")
        .map(|r| money(r, "net_contribution"))
        .sum();
    let counts: (i64, bool, i64, i64, i64, i64, bool, bool) = sqlx::query_as(
        "WITH runs AS (SELECT * FROM desk.workflow_run
                        WHERE tenant_id = desk.current_tenant() AND account_id = $1)
         SELECT
           (SELECT count(*) FROM runs WHERE status = 'Closed'),
           EXISTS (SELECT 1 FROM runs WHERE status = 'Partial fill'),
           (SELECT count(*) FROM desk.mandate WHERE tenant_id = desk.current_tenant()
              AND account_id = $1 AND active_revision IS NOT NULL AND NOT paused),
           (SELECT count(*) FROM desk.mandate
              WHERE tenant_id = desk.current_tenant() AND account_id = $1),
           (SELECT count(*) FROM desk.decision WHERE tenant_id = desk.current_tenant()
              AND account_id = $1 AND status = 'pending_approval'),
           (SELECT COALESCE(max(e.seq), 0) FROM desk.trace_event e
              JOIN runs r USING (tenant_id, run_id)),
           EXISTS (SELECT 1 FROM desk.reconciliation_break WHERE tenant_id = desk.current_tenant()
              AND account_id = $1 AND status = 'open' AND severity = 'critical'),
           EXISTS (SELECT 1 FROM desk.account_writer_lease l
              WHERE l.tenant_id = desk.current_tenant() AND l.account_id = $1
                AND l.lease_expires_at < clock_timestamp() - make_interval(secs => $2))
             AND EXISTS (SELECT 1 FROM runs
              WHERE status NOT IN ('Closed','Declined','Abstained'))",
    )
    .bind(account.as_uuid())
    .bind(f64::from(LEASE_GRACE_SECS))
    .fetch_one(&mut **tx)
    .await?;
    let (closed, partial, active, configured, pending, watermark, broken, disconnected) = counts;
    let synthetic = a.environment == Environment::Paper.as_str();
    let at = loss_clock(tx, account).await?;
    let environment = crate::ledger::environment(&a.environment);
    let daily_loss = limits::account_loss_headroom(tx, account, environment, at)
        .await?
        .map(|s| DailyLossDto {
            used: s.daily_loss_used,
            limit: s.daily_loss_limit,
            headroom: s.daily_headroom,
            latched: s.latched,
            reset_label: Some(LOSS_RESET_LABEL.into()),
        });
    Ok(AccountSummaryDto {
        account_id: account,
        environment,
        currency: Currency::Usd,
        equity: cash + position_value,
        cash,
        reserved: a.reserved,
        available: a.available,
        net_trade_contribution,
        closed_trades: closed,
        open_shares,
        active_mandates: active,
        configured_mandates: configured,
        session_label: current_session(tx, account, now).await?.0,
        market_session: market_session_of(tx, account, synthetic, now).await?,
        data_age_ms: data_age_ms(tx, account, now).await?,
        pending_approvals: pending,
        connection_health: if disconnected {
            ConnectionHealth::Disconnected
        } else if broken {
            ConnectionHealth::Degraded
        } else {
            ConnectionHealth::Ok
        },
        partial_fill_unprotected: partial,
        watermark,
        daily_loss: Some(daily_loss),
        clock_now: Some(clock_now(tx, account).await?),
        market_valuation: market_valuation(tx, account, market_lots).await?,
        workspace_kind: Some(crate::discovery::workspace_kind(tx).await?),
    })
}

/// The `market_valuation` block: `None` for an account that never traded in a Market run.
async fn market_valuation(
    tx: &mut Tx<'_>,
    account: AccountId,
    lots: MarketLots,
) -> Result<Option<MarketValuationDto>, StorageError> {
    let (traded, without_final): (i64, i64) = sqlx::query_as(
        "SELECT count(*),
                count(*) FILTER (WHERE NOT EXISTS (
                  SELECT 1 FROM desk.receipt_revision v
                   WHERE v.tenant_id = r.tenant_id AND v.run_id = r.run_id
                     AND v.status = 'final'))
           FROM desk.workflow_run r
          WHERE r.tenant_id = desk.current_tenant() AND r.account_id = $1
            AND r.run_source = 'market'
            AND EXISTS (SELECT 1 FROM desk.position_episode e
                         WHERE e.tenant_id = r.tenant_id AND e.run_id = r.run_id)",
    )
    .bind(account.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    if traded == 0 && lots.open == 0 {
        return Ok(None);
    }
    Ok(Some(MarketValuationDto {
        open_lots: lots.open,
        marked_lots: lots.marked,
        at_cost_lots: lots.at_cost,
        trades_without_final_receipt: without_final,
    }))
}

/// The clock of the account's newest run: sim time on a simulated clock, else wall time.
async fn clock_now(tx: &mut Tx<'_>, account: AccountId) -> Result<DateTime<Utc>, StorageError> {
    let newest: Option<(String, DateTime<Utc>, i32)> = sqlx::query_as(
        "SELECT c.clock_kind, c.session_start, c.bar
           FROM desk.workflow_run r JOIN desk.run_clock c USING (tenant_id, run_id)
          WHERE r.tenant_id = desk.current_tenant() AND r.account_id = $1
          ORDER BY r.created_at DESC, length(r.display_id) DESC, r.display_id DESC LIMIT 1",
    )
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    Ok(match newest {
        Some((kind, start, bar)) if kind == "simulated" => bar_time(start, bar.unsigned_abs()),
        _ => Utc::now(),
    })
}

/// (time, price) of every mark of one fixture instrument, oldest first.
type Marks = Vec<(DateTime<Utc>, Decimal)>;
/// `desk.lot` with the fixture and clock of its run, in the field order of [`LotHistory`].
type LotRow = (
    Uuid,
    i64,
    Decimal,
    String,
    Option<String>,
    DateTime<Utc>,
    Option<DateTime<Utc>>,
);

/// A lot, or part of it, as the ledger held it between two journals.
struct LotHistory {
    id: Uuid,
    quantity: i64,
    unit_cost: Decimal,
    instrument: String,
    /// Fixture of the run that opened it; `None` for a lot no run owns.
    fixture: Option<String>,
    opened_at: DateTime<Utc>,
    /// Time the clock of that run has reached: later marks have not happened yet.
    clock: Option<DateTime<Utc>>,
}

/// Equity at the end of each of `days`: opening cash, the cash postings so far and the open lots at
/// the newest mark known by then (unit cost without one).
async fn equity_at(
    tx: &mut Tx<'_>,
    account: AccountId,
    opening: Decimal,
    days: &[NaiveDate],
) -> Result<Vec<Decimal>, StorageError> {
    // The opening journal carries the wall-clock time the account was seeded, so it is the base of
    // the series and not one of its events.
    let cash: Vec<(DateTime<Utc>, String, Decimal)> = sqlx::query_as(
        "SELECT j.occurred_at, p.ledger_account, p.amount FROM desk.posting p
           JOIN desk.journal_transaction j USING (tenant_id, journal_id)
          WHERE j.tenant_id = desk.current_tenant() AND j.account_id = $1 AND j.kind <> 'opening'
            AND (p.ledger_account = $2
                 OR (j.kind = 'external_activity' AND p.ledger_account LIKE $3 || ':%'))",
    )
    .bind(account.as_uuid())
    .bind(::ledger::CASH_TRADE_DATE)
    .bind(::ledger::EXTERNAL_SECURITIES)
    .fetch_all(&mut **tx)
    .await?;
    let lots: Vec<LotRow> = sqlx::query_as(
        "SELECT l.lot_id, l.quantity_initial, l.unit_cost_usd, l.instrument_id, r.fixture,
                l.opened_at, c.session_start + make_interval(mins => c.bar)
           FROM desk.lot l
           LEFT JOIN desk.journal_transaction j
             ON j.tenant_id = l.tenant_id AND j.account_id = l.account_id
            AND j.kind = 'entry_fill'
            AND j.source_key IN ('exec:' || l.open_execution_id,
                                 'exec:' || l.open_execution_id || '@' || l.account_id)
           LEFT JOIN desk.workflow_run r ON r.tenant_id = j.tenant_id AND r.run_id = j.run_id
           LEFT JOIN desk.run_clock c ON c.tenant_id = r.tenant_id AND c.run_id = r.run_id
          WHERE l.tenant_id = desk.current_tenant() AND l.account_id = $1",
    )
    .bind(account.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    let closes: Vec<(Uuid, i64, DateTime<Utc>)> = sqlx::query_as(
        "SELECT m.lot_id, m.quantity, j.occurred_at
           FROM desk.lot_match m
           JOIN desk.lot l ON l.tenant_id = m.tenant_id AND l.lot_id = m.lot_id
           JOIN desk.journal_transaction j
             ON j.tenant_id = l.tenant_id AND j.account_id = l.account_id AND j.kind = 'exit_fill'
            AND j.source_key IN ('exec:' || m.close_execution_id,
                                 'exec:' || m.close_execution_id || '@' || l.account_id)
          WHERE m.tenant_id = desk.current_tenant() AND l.account_id = $1",
    )
    .bind(account.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    let lots: Vec<LotHistory> = lots
        .into_iter()
        .map(
            |(id, quantity, unit_cost, instrument, fixture, opened_at, clock)| LotHistory {
                id,
                quantity,
                unit_cost,
                instrument,
                fixture,
                opened_at,
                clock,
            },
        )
        .collect();
    let mut marks: BTreeMap<(&str, &str), Marks> = BTreeMap::new();
    for lot in &lots {
        let Some(fixture) = lot.fixture.as_deref() else {
            continue;
        };
        let key = (fixture, lot.instrument.as_str());
        if marks.contains_key(&key) {
            continue;
        }
        let rows = sqlx::query_as(
            "SELECT at, price_usd FROM desk.mark
              WHERE session_id = $1 AND instrument_id = $2 ORDER BY at",
        )
        .bind(&session(fixture)?.session_id)
        .bind(&lot.instrument)
        .fetch_all(&mut **tx)
        .await?;
        marks.insert(key, rows);
    }
    Ok(days
        .iter()
        .map(|day| {
            let known = |at: DateTime<Utc>| at.date_naive() <= *day;
            let moved: Decimal = cash
                .iter()
                .filter(|(at, ..)| known(*at))
                .map(|(.., amount)| *amount)
                .sum();
            let held: Decimal = lots
                .iter()
                .filter(|l| known(l.opened_at))
                .map(|l| {
                    let closed: i64 = closes
                        .iter()
                        .filter(|(id, _, at)| *id == l.id && known(*at))
                        .map(|(_, quantity, _)| *quantity)
                        .sum();
                    let mark = l.fixture.as_deref().and_then(|fixture| {
                        marks
                            .get(&(fixture, l.instrument.as_str()))?
                            .iter()
                            .rev()
                            .find(|(at, _)| known(*at) && l.clock.is_none_or(|now| *at <= now))
                            .map(|(_, price)| *price)
                    });
                    Decimal::from(l.quantity - closed) * mark.unwrap_or(l.unit_cost)
                })
                .sum();
            opening + moved + held
        })
        .collect())
}

/// Daily equity from the journals and marks, ending on the later of the synthetic session date and
/// the newest journal. The last point is current equity, marked as the account summary marks it.
pub async fn equity_history(
    tx: &mut Tx<'_>,
    account: AccountId,
    range: &str,
) -> Result<EquityHistoryDto, StorageError> {
    equity_history_anchored(tx, account, range, None).await
}

/// [`equity_history_anchored`] with today's Market lots marked at wall-clock `now`.
pub async fn equity_history_at(
    tx: &mut Tx<'_>,
    account: AccountId,
    range: &str,
    anchor: Option<usize>,
    now: DateTime<Utc>,
) -> Result<EquityHistoryDto, StorageError> {
    equity_history_inner(tx, account, range, anchor, now).await
}

/// [`equity_history`] plus the series against the point at `anchor` (BE-ROOM; `None` is the
/// first point). An index outside the series is a validation error.
pub async fn equity_history_anchored(
    tx: &mut Tx<'_>,
    account: AccountId,
    range: &str,
    anchor: Option<usize>,
) -> Result<EquityHistoryDto, StorageError> {
    equity_history_inner(tx, account, range, anchor, Utc::now()).await
}

async fn equity_history_inner(
    tx: &mut Tx<'_>,
    account: AccountId,
    range: &str,
    anchor: Option<usize>,
    now: DateTime<Utc>,
) -> Result<EquityHistoryDto, StorageError> {
    let n: u64 = match range {
        "1W" => 7,
        "1M" => 30,
        "3M" => 65,
        _ => {
            return Err(ApiError::new(ErrorCode::Validation, "range must be 1W, 1M or 3M.").into())
        }
    };
    let a = load_account(tx, account).await?;
    let newest: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT max(occurred_at) FROM desk.journal_transaction
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND kind <> 'opening'",
    )
    .bind(account.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    let session_date = current_session(tx, account, Utc::now()).await?.1;
    let last = newest.map_or(session_date, |at| at.date_naive().max(session_date));
    let days = (0..n)
        .rev()
        .map(|back| last.checked_sub_days(Days::new(back)))
        .collect::<Option<Vec<NaiveDate>>>()
        .ok_or_else(|| StorageError::Conflict("equity dates are out of range".into()))?;
    let mut points = equity_at(tx, account, a.opening, &days).await?;
    // Today's lots carry the mark of their run's current bar, never a later one.
    let end =
        a.opening + cash_moved(tx, account).await? + open_position_value(tx, account, now).await?.1;
    if let Some(today) = points.last_mut() {
        *today = end;
    }
    let axis_labels = [0, (days.len() - 1) / 2, days.len() - 1]
        .map(|i| days[i].format("%b %d").to_string())
        .to_vec();
    let dates: Vec<String> = days
        .iter()
        .map(|d| d.format("%Y-%m-%d").to_string())
        .collect();
    let changes = std::iter::once(a.opening)
        .chain(points.iter().copied())
        .zip(points.iter())
        .map(|(before, now)| fmt2(*now - before))
        .collect();
    let i = anchor.unwrap_or(0);
    let base = *points.get(i).ok_or_else(|| {
        ApiError::new(
            ErrorCode::Validation,
            format!(
                "anchor must be a point index from 0 to {}.",
                points.len() - 1
            ),
        )
    })?;
    let pct = |change: Decimal| {
        if base.is_zero() {
            Decimal::ZERO
        } else {
            change / base * Decimal::ONE_HUNDRED
        }
    };
    let anchor = Some(EquityAnchorDto {
        index: i,
        date: dates[i].clone(),
        change: fmt2(end - base),
        change_pct: fmt2(pct(end - base)),
        changes: points.iter().map(|p| fmt2(*p - base)).collect(),
        change_pcts: points.iter().map(|p| fmt2(pct(*p - base))).collect(),
    });
    Ok(EquityHistoryDto {
        range: range.into(),
        currency: Currency::Usd,
        illustrative: false,
        end,
        points,
        axis_labels,
        dates,
        changes,
        anchor,
    })
}

/// Broker cash moved since the account was opened.
async fn cash_moved(tx: &mut Tx<'_>, account: AccountId) -> Result<Decimal, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT COALESCE(SUM(p.amount), 0) FROM desk.posting p
           JOIN desk.journal_transaction j USING (tenant_id, journal_id)
          WHERE j.tenant_id = desk.current_tenant() AND j.account_id = $1 AND j.kind <> 'opening'
            AND p.ledger_account = $2",
    )
    .bind(account.as_uuid())
    .bind(::ledger::CASH_TRADE_DATE)
    .fetch_one(&mut **tx)
    .await?)
}

#[derive(Default, Clone, Copy)]
struct Economics {
    closed: i64,
    gross: Decimal,
    fees: Decimal,
    model: Decimal,
    other: Decimal,
}

impl Economics {
    fn add(&mut self, o: Economics) {
        self.closed += o.closed;
        self.gross += o.gross;
        self.fees += o.fees;
        self.model += o.model;
        self.other += o.other;
    }
    fn net(&self) -> Decimal {
        self.gross - self.fees - self.model - self.other
    }
}

#[allow(clippy::type_complexity)] // one-off row shapes
/// Ledger truth: expense and realized P&L postings, attributed to closed runs.
pub async fn performance(
    tx: &mut Tx<'_>,
    account: AccountId,
) -> Result<PerformanceDto, StorageError> {
    let a = load_account(tx, account).await?;
    let runs: Vec<(String, String, Decimal, Decimal, Decimal, Decimal)> = sqlx::query_as(
        "SELECT r.status,
                COALESCE(
                  (SELECT e.strategy_version_id FROM desk.position_episode e
                    WHERE e.tenant_id = r.tenant_id AND e.run_id = r.run_id),
                  (SELECT d.proposal->>'strategy_version' FROM desk.decision d
                    WHERE d.tenant_id = r.tenant_id AND d.run_id = r.run_id
                      AND d.status IN ('approved','auto_authorized') LIMIT 1),
                  (SELECT m.strategy_version_ids[1] FROM desk.mandate_version m
                    WHERE m.tenant_id = r.tenant_id AND m.mandate_id = r.mandate_id
                      AND m.revision = r.mandate_revision)),
                COALESCE(-SUM(p.amount) FILTER (WHERE p.ledger_account = $3), 0),
                COALESCE(SUM(p.amount) FILTER (WHERE p.ledger_account = $4), 0),
                COALESCE(SUM(p.amount) FILTER (WHERE p.ledger_account = $5), 0),
                COALESCE(SUM(p.amount) FILTER (WHERE p.ledger_account = $6), 0)
           FROM desk.workflow_run r
           LEFT JOIN desk.journal_transaction j
             ON j.tenant_id = r.tenant_id AND j.run_id = r.run_id AND j.account_id = r.account_id
           LEFT JOIN desk.posting p
             ON p.tenant_id = j.tenant_id AND p.journal_id = j.journal_id
          WHERE r.tenant_id = $1 AND r.account_id = $2
            AND r.status IN ('Closed','Declined','Abstained')
          GROUP BY r.tenant_id, r.run_id",
    )
    .bind(a.tenant)
    .bind(account.as_uuid())
    .bind(REALIZED_PNL)
    .bind(BROKER_FEES)
    .bind(LLM_EXPENSE)
    .bind(OTHER_EXPENSE)
    .fetch_all(&mut **tx)
    .await?;
    let mut total = Economics::default();
    let mut unallocated = Decimal::ZERO;
    let mut strategies = BTreeMap::from([(BASE_STRATEGY.to_string(), Economics::default())]);
    for (status, strategy, gross, fees, model, other) in runs {
        if status != RunStatus::Closed.as_str() {
            unallocated += model;
            continue;
        }
        let run = Economics {
            closed: 1,
            gross,
            fees,
            model,
            other,
        };
        total.add(run);
        strategies.entry(strategy).or_default().add(run);
    }
    let names: Vec<(String, String, i32)> =
        sqlx::query_as("SELECT strategy_version_id, name, version FROM desk.strategy_version")
            .fetch_all(&mut **tx)
            .await?;
    let by_strategy = strategies
        .into_iter()
        .map(|(id, e)| {
            let label = names
                .iter()
                .find(|(i, ..)| *i == id)
                .map_or(id, |(_, name, version)| format!("{name} v{version}"));
            StrategyPerformanceDto {
                strategy_label: label,
                closed_trades: e.closed,
                gross: e.gross,
                // Prototype column: allocated compute only; fees and model cost are in `net`.
                other_costs: e.other,
                net: e.net(),
                broker_fees: Some(e.fees),
                model_and_other: Some(e.model + e.other),
            }
        })
        .collect();
    let pending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM desk.usage_attempt a
           JOIN desk.workflow_run r USING (tenant_id, run_id)
          WHERE r.tenant_id = $1 AND r.account_id = $2 AND a.finality = 'pending'",
    )
    .bind(a.tenant)
    .bind(account.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    Ok(PerformanceDto {
        currency: Currency::Usd,
        closed_trades: total.closed,
        gross_realized: total.gross,
        broker_fees: total.fees,
        model_charges: total.model,
        other_costs: total.other,
        net_contribution: total.net(),
        unallocated_research: unallocated,
        pending_cost_attempts: pending,
        by_strategy,
    })
}

/// OpenAPI `OutcomeStats` (G1, Rust design §17; report only, decision D9 (a)).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutcomeStatsDto {
    /// Null on the account total.
    pub mandate_id: Option<MandateId>,
    pub closed_positions: i64,
    pub wins: i64,
    #[serde(with = "serde_money2")]
    pub net: Decimal,
    /// Ratios render with 6 dp half-even; null when the denominator is zero.
    pub win_rate: Option<String>,
    pub win_rate_lower_bound: Option<String>,
    pub above_half: Option<bool>,
    pub eligible: i64,
    pub filled: i64,
    pub abstained: i64,
    pub fill_rate: Option<String>,
    pub abstention_rate: Option<String>,
    #[serde(with = "serde_money2::option")]
    pub net_per_opportunity: Option<Decimal>,
}

/// OpenAPI `OutcomeReport`: one account, so one book (paper or live; there is no shadow book).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutcomeReportDto {
    pub environment: Environment,
    pub z_one_sided: String,
    pub total: OutcomeStatsDto,
    pub by_mandate: Vec<OutcomeStatsDto>,
}

/// One-sided 95% critical value: the existing `norm_inv(0.95)`, never a 6 dp literal.
fn z95() -> Decimal {
    calibration::stats::bonferroni_z(Decimal::new(5, 2), 1).expect("norm_inv(0.95) is finite")
}

/// Win numbers from closed positions' nets (breakevens count as closed, not won); coverage from
/// the opportunity counts and `eligible_net`, the net of every eligible run (model spend on
/// abstained and unfilled runs included).
pub fn outcome_stats(
    mandate_id: Option<MandateId>,
    nets: &[Decimal],
    eligible: u32,
    filled: u32,
    abstained: u32,
    eligible_net: Decimal,
) -> OutcomeStatsDto {
    let w = calibration::win_rate::win_rate(nets, z95());
    let c = calibration::win_rate::coverage(eligible, filled, abstained, eligible_net);
    let r6 = |d: Option<Decimal>| d.map(|d| domain::money::fmt_dp(d, 6));
    OutcomeStatsDto {
        mandate_id,
        closed_positions: w.closed.into(),
        wins: w.wins.into(),
        net: w.net,
        win_rate: r6(w.rate),
        win_rate_lower_bound: r6(w.lower_bound),
        above_half: w.above_half,
        eligible: eligible.into(),
        filled: filled.into(),
        abstained: abstained.into(),
        fill_rate: r6(c.as_ref().and_then(|c| c.fill_rate)),
        abstention_rate: r6(c.as_ref().and_then(|c| c.abstention_rate)),
        net_per_opportunity: c.and_then(|c| c.net_per_opportunity),
    }
}

#[derive(Default)]
struct OutcomeAcc {
    nets: Vec<Decimal>,
    eligible_net: Decimal,
    eligible: u32,
    filled: u32,
    abstained: u32,
}

impl OutcomeAcc {
    fn stats(&self, mandate: Option<MandateId>) -> OutcomeStatsDto {
        outcome_stats(
            mandate,
            &self.nets,
            self.eligible,
            self.filled,
            self.abstained,
            self.eligible_net,
        )
    }
}

#[allow(clippy::type_complexity)] // one-off row shapes
/// Per account and per mandate. A closed position is a closed episode, its net the run's
/// ledger net (as in `performance`). Eligible: runs that ended or filled; filled: runs with an
/// episode; abstained: Abstained or Declined runs.
pub async fn outcomes(
    tx: &mut Tx<'_>,
    account: AccountId,
) -> Result<OutcomeReportDto, StorageError> {
    let a = load_account(tx, account).await?;
    let mut mandates: BTreeMap<Uuid, OutcomeAcc> = sqlx::query_scalar(
        "SELECT mandate_id FROM desk.mandate
          WHERE tenant_id = $1 AND account_id = $2 AND environment::text = $3",
    )
    .bind(a.tenant)
    .bind(account.as_uuid())
    .bind(&a.environment)
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .map(|m| (m, OutcomeAcc::default()))
    .collect();
    let runs: Vec<(
        Uuid,
        String,
        Option<String>,
        Decimal,
        Decimal,
        Decimal,
        Decimal,
    )> = sqlx::query_as(
        "SELECT r.mandate_id, r.status, e.state,
                    COALESCE(-SUM(p.amount) FILTER (WHERE p.ledger_account = $4), 0),
                    COALESCE(SUM(p.amount) FILTER (WHERE p.ledger_account = $5), 0),
                    COALESCE(SUM(p.amount) FILTER (WHERE p.ledger_account = $6), 0),
                    COALESCE(SUM(p.amount) FILTER (WHERE p.ledger_account = $7), 0)
               FROM desk.workflow_run r
               LEFT JOIN desk.position_episode e
                 ON e.tenant_id = r.tenant_id AND e.run_id = r.run_id
               LEFT JOIN desk.journal_transaction j
                 ON j.tenant_id = r.tenant_id AND j.run_id = r.run_id
                AND j.account_id = r.account_id
               LEFT JOIN desk.posting p
                 ON p.tenant_id = j.tenant_id AND p.journal_id = j.journal_id
              WHERE r.tenant_id = $1 AND r.account_id = $2 AND r.environment::text = $3
              GROUP BY r.tenant_id, r.run_id, e.state",
    )
    .bind(a.tenant)
    .bind(account.as_uuid())
    .bind(&a.environment)
    .bind(REALIZED_PNL)
    .bind(BROKER_FEES)
    .bind(LLM_EXPENSE)
    .bind(OTHER_EXPENSE)
    .fetch_all(&mut **tx)
    .await?;
    let mut total = OutcomeAcc::default();
    for (mandate, status, episode, gross, fees, model, other) in runs {
        let abstained =
            status == RunStatus::Abstained.as_str() || status == RunStatus::Declined.as_str();
        let terminal = abstained || status == RunStatus::Closed.as_str();
        if !terminal && episode.is_none() {
            continue; // still undecided: not yet an opportunity outcome
        }
        let net = Economics {
            closed: 1,
            gross,
            fees,
            model,
            other,
        }
        .net();
        for acc in [&mut total, mandates.entry(mandate).or_default()] {
            acc.eligible += 1;
            acc.eligible_net += net;
            acc.filled += u32::from(episode.is_some());
            acc.abstained += u32::from(abstained);
            if episode.as_deref() == Some("closed") {
                acc.nets.push(net);
            }
        }
    }
    Ok(OutcomeReportDto {
        environment: a
            .environment
            .parse()
            .map_err(|_| StorageError::NotFound("account"))?,
        z_one_sided: domain::money::fmt_dp(z95(), 8),
        total: total.stats(None),
        by_mandate: mandates
            .iter()
            .map(|(m, acc)| acc.stats(Some(MandateId::from_uuid(*m))))
            .collect(),
    })
}

#[allow(clippy::type_complexity)] // one-off row shapes
/// Terminal runs, newest first. Money is present for trades only.
pub async fn receipts_list(
    tx: &mut Tx<'_>,
    account: AccountId,
) -> Result<Vec<ReceiptRowDto>, StorageError> {
    load_account(tx, account).await?;
    let rows: Vec<(Uuid, String, String, Option<Value>, Option<Uuid>)> = sqlx::query_as(
        "SELECT r.run_id, r.display_id, r.status, v.body, v.trade_id
           FROM desk.workflow_run r
           LEFT JOIN LATERAL (
             SELECT body, trade_id FROM desk.receipt_revision
              WHERE tenant_id = r.tenant_id AND run_id = r.run_id
              ORDER BY revision DESC LIMIT 1) v ON true
          WHERE r.tenant_id = desk.current_tenant() AND r.account_id = $1
            AND r.status IN ('Closed','Declined','Abstained')
          ORDER BY r.created_at DESC, length(r.display_id) DESC, r.display_id DESC",
    )
    .bind(account.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    rows.into_iter()
        .map(|(run_id, display_id, status, body, trade_id)| {
            let status = RunStatus::ALL
                .into_iter()
                .find(|s| s.as_str() == status)
                .ok_or_else(|| StorageError::Conflict(format!("unknown run status {status}")))?;
            let body = body.unwrap_or_default();
            let trade = |key: &str| (body["receipt_kind"] == "trade").then(|| money(&body, key));
            Ok(ReceiptRowDto {
                run_id: RunId::from_uuid(run_id),
                display_id,
                status,
                broker_cash_change: trade("broker_cash_change"),
                net_contribution: trade("net_contribution"),
                receipt_status: if body["status"] == "final" {
                    ReceiptStatus::Final
                } else {
                    ReceiptStatus::Provisional
                },
                trade_id: trade_id.map(TradeId::from_uuid),
            })
        })
        .collect()
}
