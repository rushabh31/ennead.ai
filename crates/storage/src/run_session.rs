//! Overnight-paper design 9 (slice N-D): the sessions an overnight run lives through
//! (`desk.run_session`, migration 0039, append-only). Row 0 is the entry session; sessions held =
//! rows - 1, recorded, never recomputed from a calendar at read time, so a replay gives the same
//! answer. The database stamps the environment from the run and refuses a second session for a
//! live run or a run without `hold_overnight`.
//!
//! - `open_entry_session`: inserts row 0 for `run` (idempotent).
//! - `roll_fenced`: for the account's writer only (`lease::check`, else `Fenced`), and only while
//!   the run holds overnight and holds shares: records row 0 from the run's clock if nobody did,
//!   inserts one row per session of `sessions` dated after the last recorded one (three missed
//!   sessions give three rows, a repeat call gives none), then sets `run_clock` to the latest
//!   (`session_start`, `bar = 0`, `last_bar`), all in one transaction. A flat or intraday run
//!   never rolls (`Ok(0)`, no error, so the driver may offer the roll to every Market run).
//! - `roll_due_fenced`: the driver's call: the sessions of the stored venue calendar that opened
//!   after the clock's session and by `now` (`due_sessions`), then `roll_fenced`.
//! - `sessions` / `sessions_held`: the recorded rows, oldest first; `None` when the run has none
//!   (every intraday run).
//!
//! Not verified: the calendar comes from Alpaca's calendar endpoint (`ingest`), which was never
//! exercised for half days against the real service. Ingest stores today plus seven days, so a
//! worker down longer than that finds calendar gaps and under-counts sessions.
use crate::error::StorageError;
use crate::tx::{self, Tx};
use chrono::{DateTime, NaiveDate, Utc};
use domain::ids::{AccountId, ConnectionId, RunId, TenantId};
use futures::FutureExt;
use market::session::TradingSession;
use sqlx::{PgPool, Row};

/// One regular session from the venue calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionSpec {
    /// New York date.
    pub date: NaiveDate,
    /// The regular open.
    pub start: DateTime<Utc>,
    /// The session's last bar (389 on a full day, less on a half day).
    pub last_bar: u32,
}

impl SessionSpec {
    /// The session of a calendar day; the last bar is the minute before the close, as a Market
    /// run's clock is started (`market_runs`).
    pub fn from_calendar(s: &TradingSession) -> Self {
        let last = (s.close_at - chrono::Duration::minutes(1) - s.open_at).num_minutes();
        SessionSpec {
            date: s.date,
            start: s.open_at,
            last_bar: u32::try_from(last.clamp(0, 389)).unwrap_or(0),
        }
    }
}

/// One recorded `desk.run_session` row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunSessionRow {
    pub session_no: u32,
    pub session: SessionSpec,
}

/// The sessions of `calendar` that opened after `after` (the clock's session start) and by `now`,
/// oldest first. A session not yet open is never due, so it can never count as held.
pub fn due_sessions(
    calendar: &[TradingSession],
    after: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Vec<SessionSpec> {
    let mut due: Vec<SessionSpec> = calendar
        .iter()
        .filter(|s| s.open_at > after && s.open_at <= now)
        .map(SessionSpec::from_calendar)
        .collect();
    due.sort_by_key(|s| s.date);
    due
}

async fn insert(
    tx: &mut Tx<'_>,
    run: RunId,
    session_no: u32,
    s: &SessionSpec,
) -> Result<u64, StorageError> {
    // The environment is stamped by the database from the run.
    Ok(sqlx::query(
        "INSERT INTO desk.run_session (tenant_id, run_id, environment, session_no, session_date,
                session_start, last_bar)
         VALUES (desk.current_tenant(), $1, 'paper', $2, $3, $4, $5)
         ON CONFLICT DO NOTHING",
    )
    .bind(run.as_uuid())
    .bind(i32::try_from(session_no).map_err(|_| StorageError::Conflict("session_no".into()))?)
    .bind(s.date)
    .bind(s.start)
    .bind(i32::try_from(s.last_bar).map_err(|_| StorageError::Conflict("last_bar".into()))?)
    .execute(&mut **tx)
    .await?
    .rows_affected())
}

/// Records the entry session (row 0) of `run`.
pub async fn open_entry_session(
    tx: &mut Tx<'_>,
    run: RunId,
    session: &SessionSpec,
) -> Result<(), StorageError> {
    insert(tx, run, 0, session).await.map(|_| ())
}

/// Rolls `run` into each session of `sessions` (ascending) after its last recorded one.
pub async fn roll_fenced(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    epoch: i64,
    run: RunId,
    sessions: &[SessionSpec],
) -> Result<u32, StorageError> {
    let sessions = sessions.to_vec();
    tx::with_retry(pool, tenant, move |tx| {
        let sessions = sessions.clone();
        async move {
            crate::lease::check(tx, account, epoch).await?;
            roll_tx(tx, run, &sessions).await
        }
        .boxed()
    })
    .await
}

async fn roll_tx(
    tx: &mut Tx<'_>,
    run: RunId,
    sessions: &[SessionSpec],
) -> Result<u32, StorageError> {
    // Locks in the order of `market_tick`: lease, clock, then the position.
    let Some(clock) = crate::clock::lock_session(tx, run).await? else {
        return Ok(0);
    };
    if clock.terminal || !clock.hold_overnight {
        return Ok(0);
    }
    let held: Option<i64> = sqlx::query_scalar(
        "SELECT held_qty FROM desk.position_episode
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND state <> 'closed'
          FOR UPDATE",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    if held.unwrap_or(0) <= 0 {
        return Ok(0);
    }
    let mut rows = sessions_tx(tx, run).await?;
    if rows.is_empty() {
        // Nobody recorded the entry session: it is the one the clock still shows.
        let date: NaiveDate =
            sqlx::query_scalar("SELECT ($1::timestamptz AT TIME ZONE 'America/New_York')::date")
                .bind(clock.session_start)
                .fetch_one(&mut **tx)
                .await?;
        let entry = SessionSpec {
            date,
            start: clock.session_start,
            last_bar: clock.last_bar,
        };
        insert(tx, run, 0, &entry).await?;
        rows.push(RunSessionRow {
            session_no: 0,
            session: entry,
        });
    }
    let Some(mut last) = rows.last().copied() else {
        return Ok(0);
    };
    let mut rolled = 0;
    for s in sessions {
        if s.date <= last.session.date || s.start <= last.session.start {
            continue;
        }
        let next = RunSessionRow {
            session_no: last.session_no + 1,
            session: *s,
        };
        if insert(tx, run, next.session_no, s).await? == 0 {
            return Err(StorageError::Conflict(format!(
                "run {run}: session {} was recorded concurrently",
                s.date
            )));
        }
        last = next;
        rolled += 1;
    }
    if rolled > 0 {
        crate::clock::set_session(tx, run, last.session.start, last.session.last_bar).await?;
    }
    Ok(rolled)
}

/// The driver's roll at wall-clock `now`: every session of the stored calendar of the run's
/// connection that opened since the clock's session. A run without `hold_overnight` reads
/// nothing and rolls nothing.
pub async fn roll_due_fenced(
    pool: &PgPool,
    tenant: TenantId,
    account: AccountId,
    epoch: i64,
    run: RunId,
    now: DateTime<Utc>,
) -> Result<u32, StorageError> {
    let mut tx = tx::scoped_read(pool, tenant).await?;
    let row: Option<(Option<uuid::Uuid>, DateTime<Utc>)> = sqlx::query_as(
        "SELECT r.market_connection_id, c.session_start
           FROM desk.workflow_run r JOIN desk.run_clock c USING (tenant_id, run_id)
          WHERE r.tenant_id = desk.current_tenant() AND r.run_id = $1 AND r.hold_overnight
            AND NOT c.terminal",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut *tx)
    .await?;
    let Some((Some(connection), start)) = row else {
        tx.commit().await?;
        return Ok(0);
    };
    let calendar = crate::market_data::sessions_between(
        &mut tx,
        ConnectionId::from_uuid(connection),
        start.date_naive(),
        now.date_naive(),
    )
    .await?;
    tx.commit().await?;
    let due = due_sessions(&calendar, start, now);
    if due.is_empty() {
        return Ok(0);
    }
    roll_fenced(pool, tenant, account, epoch, run, &due).await
}

async fn sessions_tx(tx: &mut Tx<'_>, run: RunId) -> Result<Vec<RunSessionRow>, StorageError> {
    let rows = sqlx::query(
        "SELECT session_no, session_date, session_start, last_bar FROM desk.run_session
          WHERE tenant_id = desk.current_tenant() AND run_id = $1
          ORDER BY session_no",
    )
    .bind(run.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    rows.into_iter()
        .map(|r| {
            Ok(RunSessionRow {
                session_no: r.try_get::<i32, _>("session_no")?.unsigned_abs(),
                session: SessionSpec {
                    date: r.try_get("session_date")?,
                    start: r.try_get("session_start")?,
                    last_bar: r.try_get::<i32, _>("last_bar")?.unsigned_abs(),
                },
            })
        })
        .collect()
}

/// The recorded sessions of `run`, oldest first.
pub async fn sessions(tx: &mut Tx<'_>, run: RunId) -> Result<Vec<RunSessionRow>, StorageError> {
    sessions_tx(tx, run).await
}

/// Sessions held by `run` (rows - 1); `None` when no session is recorded.
pub async fn sessions_held(tx: &mut Tx<'_>, run: RunId) -> Result<Option<u32>, StorageError> {
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM desk.run_session
          WHERE tenant_id = desk.current_tenant() AND run_id = $1",
    )
    .bind(run.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    Ok(u32::try_from(n - 1).ok())
}

/// The venue connection and symbol of a Market run (`None` for a fixture run): what the worker
/// reads corporate actions for after a roll.
pub async fn market_source(
    pool: &PgPool,
    tenant: TenantId,
    run: RunId,
) -> Result<Option<(ConnectionId, String)>, StorageError> {
    let mut tx = tx::scoped_read(pool, tenant).await?;
    let row: Option<(Option<uuid::Uuid>, Option<String>)> = sqlx::query_as(
        "SELECT market_connection_id, market_symbol FROM desk.workflow_run
          WHERE tenant_id = desk.current_tenant() AND run_id = $1",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(match row {
        Some((Some(c), Some(symbol))) => Some((ConnectionId::from_uuid(c), symbol)),
        _ => None,
    })
}
