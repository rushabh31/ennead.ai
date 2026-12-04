//! Real desk 5.5-5.7: discovery policy, scan progress, scans and candidates, the discovery rows of
//! the connection universe, agent proposals, and which symbols a mandate may trade.
//! Frozen by P0 (signatures); bodies are package C1's.
//!
//! Owner decision D2 (2026-12-02, yes): `sync_discovery_universe` may add a symbol to a LIVE
//! connection's universe without a re-lock only when the symbol has a person-approved, usable
//! calibration (for an approved strategy version) and the live policy and limits are unchanged; it
//! refuses any other live addition. Removing a discovery row never needs a re-lock. Owner rows
//! (`origin = 'owner'`) are never touched here.
use crate::tx::Tx;
use crate::StorageError;
use chrono::{DateTime, NaiveDate, Utc};
use domain::enums::Environment;
use domain::error::{ApiError, ErrorCode};
use domain::ids::{ConnectionId, MandateId, TenantId, UserId};
use market::discovery::{DiscoveryPolicy, MAX_WATCH_CEILING};
use market::universe::{is_venue_symbol, MAX_UNIVERSE};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// `desk.tenant.workspace_kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceKind {
    Demo,
    Real,
}

impl WorkspaceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Demo => "demo",
            Self::Real => "real",
        }
    }
}

impl std::str::FromStr for WorkspaceKind {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "demo" => Ok(Self::Demo),
            "real" => Ok(Self::Real),
            other => Err(format!("workspace must be demo or real, not {other:?}")),
        }
    }
}

/// `desk.discovery_state.phase`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Idle,
    Sources,
    Filter,
    Backfill,
    Calibrate,
    Rank,
    Done,
    Failed,
}

/// One finished scan; serialises to the contract's `DiscoveryScanSummary`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanSummary {
    pub scan_id: Uuid,
    pub session_date: NaiveDate,
    pub policy_revision: i32,
    /// {"base":"ok","screener":"ok|unavailable|off","agent":"ok|none"}
    pub source_status: BTreeMap<String, String>,
    pub considered: i32,
    pub passed_filter: i32,
    pub calibrated: i32,
    pub with_edge: i32,
    pub digest: String,
    pub finished_at: DateTime<Utc>,
}

/// One row of `desk.discovery_candidate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateRow {
    pub symbol: String,
    pub name: Option<String>,
    pub origins: Vec<String>,
    pub rank: i32,
    /// `eligible` | `skipped`.
    pub state: String,
    pub reason_code: Option<String>,
    pub last_price: Option<Decimal>,
    pub prev_dollar_volume: Option<Decimal>,
    pub spread_bp: Option<Decimal>,
    pub calibration_id: Option<Uuid>,
    pub strategy_version_id: Option<String>,
    pub score_bp: Option<Decimal>,
    pub ev_net: Option<Decimal>,
    pub es95: Option<Decimal>,
    pub lower_bound: Option<Decimal>,
    pub valid_until: Option<DateTime<Utc>>,
}

/// A scan to record: the scan row and its ranked list, written in one transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewScan {
    pub session_date: NaiveDate,
    pub policy_revision: i32,
    pub policy: DiscoveryPolicy,
    pub source_status: BTreeMap<String, String>,
    pub considered: i32,
    pub passed_filter: i32,
    pub calibrated: i32,
    pub with_edge: i32,
    pub digest: String,
    pub finished_at: DateTime<Utc>,
    pub candidates: Vec<CandidateRow>,
}

fn invalid(message: impl Into<String>) -> StorageError {
    StorageError::Api(ApiError::new(ErrorCode::Validation, message))
}

fn decode(e: impl std::fmt::Display) -> StorageError {
    StorageError::Sqlx(sqlx::Error::Decode(e.to_string().into()))
}

/// Proposal reason codes (`desk.discovery_proposal.reason_code`).
const PROPOSAL_REASONS: [&str; 4] = ["news", "sector", "earnings", "other"];
/// Proposals kept per connection and session date.
const MAX_PROPOSALS: usize = 10;

/// The connection's policy and revision; `DiscoveryPolicy::default()` and 0 before the first save,
/// except that a live connection's unsaved policy is off: its rules are a live term the owner saves,
/// so a change of the code default never changes what live trades.
pub async fn policy(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
) -> Result<(DiscoveryPolicy, i32), StorageError> {
    let row: Option<(serde_json::Value, i32)> = sqlx::query_as(
        "SELECT policy, revision FROM desk.discovery_policy
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1",
    )
    .bind(connection.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    match row {
        None => {
            let mut p = DiscoveryPolicy::default();
            // Fails closed: an unknown connection is an error (connection_environment).
            if connection_environment(tx, connection).await? == Environment::Live {
                p.enabled = false;
            }
            Ok((p, 0))
        }
        // Fails closed: an unreadable stored policy is an error, never the default.
        Some((v, rev)) => Ok((serde_json::from_value(v).map_err(decode)?, rev)),
    }
}

fn validate(p: &DiscoveryPolicy) -> Result<(), StorageError> {
    if !(1..=MAX_WATCH_CEILING).contains(&p.max_watch) {
        return Err(invalid(format!("max_watch must be 1-{MAX_WATCH_CEILING}.")));
    }
    if p.max_new_per_day > p.max_watch {
        return Err(invalid("max_new_per_day must be 0 to max_watch."));
    }
    if p.min_price <= Decimal::ZERO {
        return Err(invalid("min_price must be above 0."));
    }
    if p.max_spread_bp <= Decimal::ZERO {
        return Err(invalid("max_spread_bp must be above 0."));
    }
    if p.min_dollar_volume < Decimal::ZERO {
        return Err(invalid("min_dollar_volume cannot be negative."));
    }
    for s in p.pins.iter().chain(&p.excludes) {
        if !is_venue_symbol(s) {
            return Err(invalid(format!("{s:?} is not a venue symbol.")));
        }
    }
    if let Some(s) = p.pins.iter().find(|s| p.excludes.contains(s)) {
        return Err(invalid(format!("{s} is both pinned and excluded.")));
    }
    Ok(())
}

/// Saves the policy (a person through the API); returns the new revision.
pub async fn save_policy(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    connection: ConnectionId,
    policy: &DiscoveryPolicy,
    user: UserId,
) -> Result<i32, StorageError> {
    validate(policy)?;
    let owner: Vec<String> = sqlx::query_scalar(
        "SELECT symbol FROM desk.market_universe
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1
            AND enabled AND origin = 'owner'",
    )
    .bind(connection.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    let together: BTreeSet<&str> = owner
        .iter()
        .map(String::as_str)
        .chain(policy.pins.iter().map(String::as_str))
        .collect();
    if together.len() > MAX_UNIVERSE {
        return Err(invalid(format!(
            "Pins and the connection's own symbols come to {}; a universe holds at most {MAX_UNIVERSE}.",
            together.len()
        )));
    }
    let (current, revision) = self::policy(tx, connection).await?;
    if revision > 0 && current == *policy {
        return Ok(revision);
    }
    let value = serde_json::to_value(policy).map_err(decode)?;
    let revision: i32 = sqlx::query_scalar(
        "INSERT INTO desk.discovery_policy (tenant_id, connection_id, policy, revision, updated_by)
         VALUES (desk.current_tenant(), $1, $2, 1, $3)
         ON CONFLICT (tenant_id, connection_id) DO UPDATE
           SET policy = $2, revision = desk.discovery_policy.revision + 1,
               updated_by = $3, updated_at = now()
         RETURNING revision",
    )
    .bind(connection.as_uuid())
    .bind(value)
    .bind(user.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    let conn = crate::connections::get(tx, connection).await?;
    let actor = crate::workspace::actor_name(tx, Some(user)).await?;
    let message = format!(
        "{} · Discovery policy saved (revision {revision}): watch up to {}, {} new a day",
        conn.name, policy.max_watch, policy.max_new_per_day
    );
    crate::workspace::log_by(
        tx,
        tenant,
        "Broker",
        &message,
        Some(conn.environment),
        &actor,
    )
    .await?;
    Ok(revision)
}

fn phase_str(p: Phase) -> &'static str {
    match p {
        Phase::Idle => "idle",
        Phase::Sources => "sources",
        Phase::Filter => "filter",
        Phase::Backfill => "backfill",
        Phase::Calibrate => "calibrate",
        Phase::Rank => "rank",
        Phase::Done => "done",
        Phase::Failed => "failed",
    }
}

/// Upserts the scan progress row (worker).
pub async fn set_state(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    session_date: Option<NaiveDate>,
    phase: Phase,
    total: i32,
    done: i32,
    error: Option<&str>,
) -> Result<(), StorageError> {
    let error: Option<String> = error.map(|e| e.chars().take(500).collect());
    // Leaves scan_mode, live_mode and seen_at to `record_modes`.
    sqlx::query(
        "INSERT INTO desk.discovery_state (tenant_id, connection_id, session_date, phase, total,
                done, phase_started_at, last_error)
         VALUES (desk.current_tenant(), $1, $2, $3, $4, $5, now(), $6)
         ON CONFLICT (tenant_id, connection_id) DO UPDATE
           SET session_date = $2, phase = $3, total = $4, done = $5, last_error = $6,
               phase_started_at = CASE WHEN desk.discovery_state.phase = $3
                                       THEN desk.discovery_state.phase_started_at
                                       ELSE now() END",
    )
    .bind(connection.as_uuid())
    .bind(session_date)
    .bind(phase_str(phase))
    .bind(total)
    .bind(done)
    .bind(error)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// The worker's view of `desk.discovery_state` (rd_fix M2: read here, never as raw SQL in the
/// worker).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateRow {
    pub session_date: Option<NaiveDate>,
    pub phase: Phase,
    pub phase_started_at: DateTime<Utc>,
    pub scan_mode: String,
    pub live_mode: String,
    pub seen_at: DateTime<Utc>,
}

/// The connection's progress row; None before the first write. Fails closed: an unknown phase is
/// an error.
pub async fn state_row(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
) -> Result<Option<StateRow>, StorageError> {
    let row = sqlx::query(
        "SELECT session_date, phase, phase_started_at, scan_mode, live_mode, seen_at
           FROM desk.discovery_state
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1",
    )
    .bind(connection.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    row.map(|r| {
        let phase: String = r.try_get("phase")?;
        Ok(StateRow {
            session_date: r.try_get("session_date")?,
            phase: serde_json::from_value(serde_json::Value::String(phase)).map_err(decode)?,
            phase_started_at: r.try_get("phase_started_at")?,
            scan_mode: r.try_get("scan_mode")?,
            live_mode: r.try_get("live_mode")?,
            seen_at: r.try_get("seen_at")?,
        })
    })
    .transpose()
}

/// The connection's environment, from the database (never a flag). Fails closed: a missing
/// connection or an unknown value is an error.
pub async fn connection_environment(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
) -> Result<Environment, StorageError> {
    let env: String = sqlx::query_scalar(
        "SELECT environment::text FROM desk.broker_connection
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1",
    )
    .bind(connection.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("connection"))?;
    match env.as_str() {
        "paper" => Ok(Environment::Paper),
        "live" => Ok(Environment::Live),
        other => Err(decode(format!("connection environment {other:?}"))),
    }
}

/// Distinct US-Eastern session dates of stored calibration bars for `symbol` on `connection`.
pub async fn history_sessions(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    symbol: &str,
) -> Result<i64, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT count(DISTINCT (venue_ts AT TIME ZONE 'America/New_York')::date)
           FROM desk.calibration_bar
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1 AND symbol = $2",
    )
    .bind(connection.as_uuid())
    .bind(symbol)
    .fetch_one(&mut **tx)
    .await?)
}

/// Takes the session-level scan lock `key` on `conn` without waiting; true when taken. The lock
/// lives as long as the session: release it with [`release_scan_lock`] or close the connection.
pub async fn try_scan_lock(conn: &mut sqlx::PgConnection, key: &str) -> Result<bool, StorageError> {
    Ok(
        sqlx::query_scalar("SELECT pg_try_advisory_lock(hashtextextended($1, 0))")
            .bind(key)
            .fetch_one(conn)
            .await?,
    )
}

/// Releases the scan lock `key` held by `conn`; true when it was held.
pub async fn release_scan_lock(
    conn: &mut sqlx::PgConnection,
    key: &str,
) -> Result<bool, StorageError> {
    Ok(
        sqlx::query_scalar("SELECT pg_advisory_unlock(hashtextextended($1, 0))")
            .bind(key)
            .fetch_one(conn)
            .await?,
    )
}

/// Records this worker's own `scan_mode` (`off|paper|paper+live`) and `live_mode`
/// (`off|exits_only|enabled`) and `seen_at = now`, each tick, so the status read never guesses
/// another process's settings.
pub async fn record_modes(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    scan_mode: &str,
    live_mode: &str,
    now: DateTime<Utc>,
) -> Result<(), StorageError> {
    sqlx::query(
        "INSERT INTO desk.discovery_state (tenant_id, connection_id, phase, phase_started_at,
                scan_mode, live_mode, seen_at)
         VALUES (desk.current_tenant(), $1, 'idle', $4, $2, $3, $4)
         ON CONFLICT (tenant_id, connection_id) DO UPDATE
           SET scan_mode = $2, live_mode = $3, seen_at = $4",
    )
    .bind(connection.as_uuid())
    .bind(scan_mode)
    .bind(live_mode)
    .bind(now)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

const SCAN_COLUMNS: &str =
    "SELECT scan_id, session_date, policy_revision, source_status, considered,
        passed_filter, calibrated, with_edge, digest, finished_at
   FROM desk.discovery_scan
  WHERE tenant_id = desk.current_tenant() AND connection_id = $1";

fn scan_row(r: sqlx::postgres::PgRow) -> Result<ScanSummary, StorageError> {
    Ok(ScanSummary {
        scan_id: r.try_get("scan_id")?,
        session_date: r.try_get("session_date")?,
        policy_revision: r.try_get("policy_revision")?,
        source_status: serde_json::from_value(r.try_get("source_status")?).map_err(decode)?,
        considered: r.try_get("considered")?,
        passed_filter: r.try_get("passed_filter")?,
        calibrated: r.try_get("calibrated")?,
        with_edge: r.try_get("with_edge")?,
        digest: r.try_get("digest")?,
        finished_at: r.try_get("finished_at")?,
    })
}

pub async fn scan_for(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    session_date: NaiveDate,
) -> Result<Option<ScanSummary>, StorageError> {
    sqlx::query(&format!("{SCAN_COLUMNS} AND session_date = $2"))
        .bind(connection.as_uuid())
        .bind(session_date)
        .fetch_optional(&mut **tx)
        .await?
        .map(scan_row)
        .transpose()
}

pub async fn latest_scan(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
) -> Result<Option<ScanSummary>, StorageError> {
    sqlx::query(&format!(
        "{SCAN_COLUMNS} ORDER BY session_date DESC LIMIT 1"
    ))
    .bind(connection.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .map(scan_row)
    .transpose()
}

/// The newest scan of any of the account's connections, whether or not it added a symbol to the
/// universe (Opportunities on a real desk).
pub async fn latest_scan_for_account(
    tx: &mut Tx<'_>,
    account: domain::ids::AccountId,
) -> Result<Option<ScanSummary>, StorageError> {
    sqlx::query(
        "SELECT s.scan_id, s.session_date, s.policy_revision, s.source_status, s.considered,
                s.passed_filter, s.calibrated, s.with_edge, s.digest, s.finished_at
           FROM desk.discovery_scan s
           JOIN desk.broker_connection c
             ON c.tenant_id = s.tenant_id AND c.connection_id = s.connection_id
          WHERE s.tenant_id = desk.current_tenant() AND c.account_id = $1
          ORDER BY s.finished_at DESC, s.scan_id LIMIT 1",
    )
    .bind(account.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .map(scan_row)
    .transpose()
}

/// Idempotent on (connection, session_date): a second call returns the existing scan id.
/// The stored digest is computed here, the canonical digest of `{policy, candidates}` with each
/// candidate's `calibration_id` (a database uuid) replaced by that calibration's content digest,
/// so the same inputs give the same digest on any database; the caller's `scan.digest` is not used.
pub async fn record_scan(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    scan: NewScan,
) -> Result<Uuid, StorageError> {
    if let Some(existing) = scan_for(tx, connection, scan.session_date).await? {
        return Ok(existing.scan_id);
    }
    let ids: Vec<Uuid> = scan
        .candidates
        .iter()
        .filter_map(|c| c.calibration_id)
        .collect();
    let content: BTreeMap<Uuid, String> = sqlx::query_as(
        "SELECT calibration_id, digest FROM desk.calibration
          WHERE tenant_id = desk.current_tenant() AND calibration_id = ANY($1)",
    )
    .bind(&ids)
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .collect();
    let mut hashed = serde_json::to_value(&scan.candidates).map_err(decode)?;
    for (item, c) in hashed
        .as_array_mut()
        .into_iter()
        .flatten()
        .zip(&scan.candidates)
    {
        if let Some(id) = c.calibration_id {
            // Fails closed: a candidate naming an unknown calibration is not recorded.
            let digest = content
                .get(&id)
                .ok_or_else(|| invalid(format!("unknown calibration {id}")))?;
            item["calibration_id"] = serde_json::Value::String(digest.clone());
        }
    }
    let digest = domain::digest::canonical_digest(&serde_json::json!({
        "policy": scan.policy,
        "candidates": hashed,
    }));
    let inserted: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO desk.discovery_scan (tenant_id, connection_id, session_date, policy_revision,
                policy, source_status, considered, passed_filter, calibrated, with_edge, digest,
                finished_at)
         VALUES (desk.current_tenant(), $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
         ON CONFLICT (tenant_id, connection_id, session_date) DO NOTHING
         RETURNING scan_id",
    )
    .bind(connection.as_uuid())
    .bind(scan.session_date)
    .bind(scan.policy_revision)
    .bind(serde_json::to_value(&scan.policy).map_err(decode)?)
    .bind(serde_json::to_value(&scan.source_status).map_err(decode)?)
    .bind(scan.considered)
    .bind(scan.passed_filter)
    .bind(scan.calibrated)
    .bind(scan.with_edge)
    .bind(&digest)
    .bind(scan.finished_at)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(scan_id) = inserted else {
        // A concurrent writer won the date: its scan stands, ours writes nothing.
        return scan_for(tx, connection, scan.session_date)
            .await?
            .map(|s| s.scan_id)
            .ok_or(StorageError::NotFound("discovery scan"));
    };
    for c in &scan.candidates {
        sqlx::query(
            "INSERT INTO desk.discovery_candidate (tenant_id, scan_id, symbol, name, origins, rank,
                    state, reason_code, last_price, prev_dollar_volume, spread_bp, calibration_id,
                    strategy_version_id, score_bp, ev_net, es95, lower_bound, valid_until)
             VALUES (desk.current_tenant(), $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12,
                     $13, $14, $15, $16, $17)",
        )
        .bind(scan_id)
        .bind(&c.symbol)
        .bind(&c.name)
        .bind(&c.origins)
        .bind(c.rank)
        .bind(&c.state)
        .bind(&c.reason_code)
        .bind(c.last_price)
        .bind(c.prev_dollar_volume)
        .bind(c.spread_bp)
        .bind(c.calibration_id)
        .bind(&c.strategy_version_id)
        .bind(c.score_bp)
        .bind(c.ev_net)
        .bind(c.es95)
        .bind(c.lower_bound)
        .bind(c.valid_until)
        .execute(&mut **tx)
        .await?;
    }
    Ok(scan_id)
}

/// Every calibrated pair of `symbol` (design 6.1 `pairs`): per strategy version, the newest
/// calibration the scan's rank reads (draft, approved or unsupported), in version order; `best`,
/// the scan's stored pair, always stands for its own version.
pub async fn symbol_pairs(
    tx: &mut Tx<'_>,
    symbol: &str,
    best: Option<Uuid>,
    now: DateTime<Utc>,
) -> Result<Vec<crate::calibration::CalibrationRow>, StorageError> {
    use crate::calibration::{CalibrationStatus as S, ListFilter};
    let filter = ListFilter {
        symbol: Some(symbol.to_owned()),
        ..Default::default()
    };
    let mut out = BTreeMap::new();
    // Newest first.
    for v in crate::calibration::list_in(tx, filter, now).await? {
        let version = v.row.strategy_version_id.clone();
        if best == Some(v.row.calibration_id) {
            out.insert(version, v.row);
        } else if matches!(v.status, S::Draft | S::Approved | S::Unsupported) {
            out.entry(version).or_insert(v.row);
        }
    }
    Ok(out.into_values().collect())
}

/// Eligible first, then skipped; each in rank order.
pub async fn candidates(tx: &mut Tx<'_>, scan_id: Uuid) -> Result<Vec<CandidateRow>, StorageError> {
    let rows = sqlx::query(
        "SELECT symbol, name, origins, rank, state, reason_code, last_price, prev_dollar_volume,
                spread_bp, calibration_id, strategy_version_id, score_bp, ev_net, es95,
                lower_bound, valid_until
           FROM desk.discovery_candidate
          WHERE tenant_id = desk.current_tenant() AND scan_id = $1
          ORDER BY (state = 'eligible') DESC, rank, symbol",
    )
    .bind(scan_id)
    .fetch_all(&mut **tx)
    .await?;
    rows.into_iter()
        .map(|r| {
            Ok(CandidateRow {
                symbol: r.try_get("symbol")?,
                name: r.try_get("name")?,
                origins: r.try_get("origins")?,
                rank: r.try_get("rank")?,
                state: r.try_get("state")?,
                reason_code: r.try_get("reason_code")?,
                last_price: r.try_get("last_price")?,
                prev_dollar_volume: r.try_get("prev_dollar_volume")?,
                spread_bp: r.try_get("spread_bp")?,
                calibration_id: r.try_get("calibration_id")?,
                strategy_version_id: r.try_get("strategy_version_id")?,
                score_bp: r.try_get("score_bp")?,
                ev_net: r.try_get("ev_net")?,
                es95: r.try_get("es95")?,
                lower_bound: r.try_get("lower_bound")?,
                valid_until: r.try_get("valid_until")?,
            })
        })
        .collect()
}

/// D2, "the live policy and limits are unchanged": `connection` is the live-access connection of
/// `account` and that access is unlocked, unrevoked and unexpired at `now`, with valid limits
/// (`live_ready` with the operator flag taken as on: the flag gates orders, not this list). Saving
/// a live discovery policy, a pin or a limit re-locks (the routes), so an unlocked access means
/// nothing changed since a person typed GO LIVE. Anything unreadable or missing is no.
pub(crate) async fn live_unchanged(
    tx: &mut Tx<'_>,
    account: Uuid,
    connection: ConnectionId,
    now: DateTime<Utc>,
) -> Result<bool, StorageError> {
    let chosen: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.live_access
                         WHERE tenant_id = desk.current_tenant() AND account_id = $1
                           AND connection_id = $2)",
    )
    .bind(account)
    .bind(connection.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    if !chosen {
        return Ok(false);
    }
    let facts =
        crate::live_access::facts(tx, domain::ids::AccountId::from_uuid(account), true).await?;
    Ok(domain::live::live_ready(&facts, now).is_ok())
}

/// D2: whether `symbol` may join a LIVE universe without a re-lock: some strategy version that
/// passes the live strategy gate has a person-approved calibration usable for live at `now`.
pub(crate) async fn live_approved(
    tx: &mut Tx<'_>,
    symbol: &str,
    now: DateTime<Utc>,
) -> Result<bool, StorageError> {
    let versions: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT strategy_version_id FROM desk.calibration
          WHERE tenant_id = desk.current_tenant() AND symbol = $1
          ORDER BY 1",
    )
    .bind(symbol)
    .fetch_all(&mut **tx)
    .await?;
    let mut approved = Vec::new();
    for v in versions {
        match crate::live_access::check_strategy(tx, &v).await {
            Ok(()) => approved.push(v),
            // A refusal (or any API-level no) leaves the version out: unknown means no.
            Err(StorageError::Api(_)) => {}
            Err(e) => return Err(e),
        }
    }
    if approved.is_empty() {
        return Ok(false);
    }
    // Only presence matters here; planned loss and stress limit shape `stress_ok`, not usability.
    Ok(crate::calibration::load_for_run(
        tx,
        Environment::Live,
        symbol,
        &approved,
        Decimal::ZERO,
        Decimal::ZERO,
        now,
    )
    .await?
    .is_some())
}

/// Inserts `origin = 'discovery'` rows for `watch` and deletes discovery rows that left it and
/// hold no open position or working order. Live connections: see the module note (D2). Returns the
/// number of rows changed.
/// `now` decides calibration usability on a live connection (`calibration::pick_usable`).
///
/// Never touches an owner row (it neither inserts over nor deletes one, so an owner-disabled
/// symbol stays disabled), never adds an excluded symbol, and keeps the enabled rows at or below
/// `MAX_UNIVERSE` (owner rows first, then held discovery rows, then `watch` in its order; a held
/// row is never deleted, even past the cap). On live (D2) a symbol is kept only while the live
/// access is unlocked on this connection and the symbol has a person-approved calibration; every
/// other discovery row that is not held is deleted.
pub async fn sync_discovery_universe(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    watch: &[String],
    now: DateTime<Utc>,
) -> Result<u64, StorageError> {
    sync_discovery_universe_for(tx, connection, watch, now, false).await
}

/// [`sync_discovery_universe`] with the calling worker's operator flag (`DESK_LIVE_TRADING`):
/// while it is off (`live_trading` false; exits-only included) nothing is added to a LIVE
/// universe; removals still happen. Paper ignores it.
pub async fn sync_discovery_universe_for(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    watch: &[String],
    now: DateTime<Utc>,
    live_trading: bool,
) -> Result<u64, StorageError> {
    let account: Uuid = sqlx::query_scalar(
        "SELECT account_id FROM desk.broker_connection
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1",
    )
    .bind(connection.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(StorageError::NotFound("connection"))?;
    let live = connection_environment(tx, connection).await? == Environment::Live;
    let live_ok = live && live_unchanged(tx, account, connection, now).await?;
    let (policy, _) = policy(tx, connection).await?;
    let rows: Vec<(String, String, bool)> = sqlx::query_as(
        "SELECT symbol, origin, enabled FROM desk.market_universe
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1",
    )
    .bind(connection.as_uuid())
    .fetch_all(&mut **tx)
    .await?;
    let held = held_symbols(tx, account).await?;

    let owner: BTreeSet<&str> = rows
        .iter()
        .filter(|(_, o, _)| o == "owner")
        .map(|(s, _, _)| s.as_str())
        .collect();
    let owner_enabled = rows.iter().filter(|(_, o, e)| o == "owner" && *e).count();
    let discovery: BTreeSet<&str> = rows
        .iter()
        .filter(|(_, o, _)| o == "discovery")
        .map(|(s, _, _)| s.as_str())
        .collect();
    let mut slots = MAX_UNIVERSE.saturating_sub(owner_enabled);
    let mut keep: BTreeSet<String> = BTreeSet::new();
    // A held discovery row stays whatever the list says (its exits never read the universe, but
    // its quotes do).
    for s in discovery.iter().filter(|s| held.contains(**s)) {
        if slots == 0 {
            break;
        }
        keep.insert((*s).to_string());
        slots -= 1;
    }
    for s in watch {
        if slots == 0 {
            break;
        }
        if keep.contains(s)
            || owner.contains(s.as_str())
            || !is_venue_symbol(s)
            || policy.excludes.contains(s)
        {
            continue;
        }
        // Live rows are re-vetted every sync: an expired or revoked approval drops the symbol.
        // With the worker's flag off a live row may stay (re-vetted) but never be added.
        let may_add = live_trading || discovery.contains(s.as_str());
        if live && !(may_add && live_ok && live_approved(tx, s, now).await?) {
            continue;
        }
        keep.insert(s.clone());
        slots -= 1;
    }

    let mut changed = 0;
    let gone: Vec<&str> = discovery
        .iter()
        .copied()
        .filter(|s| !keep.contains(*s) && !held.contains(*s))
        .collect();
    if !gone.is_empty() {
        let gone: Vec<String> = gone.into_iter().map(str::to_owned).collect();
        changed += delete_unheld_discovery_rows(tx, connection, &gone).await?;
    }
    let feed = crate::market_data::universe_feed(tx, connection).await?;
    for s in keep.iter().filter(|s| !discovery.contains(s.as_str())) {
        // DO NOTHING: the worker holds no UPDATE, and an existing row (owner's) is never changed.
        changed += sqlx::query(
            "INSERT INTO desk.market_universe (tenant_id, connection_id, symbol, feed, origin)
             VALUES (desk.current_tenant(), $1, $2, $3, 'discovery')
             ON CONFLICT (tenant_id, connection_id, symbol) DO NOTHING",
        )
        .bind(connection.as_uuid())
        .bind(s)
        .bind(&feed)
        .execute(&mut **tx)
        .await?
        .rows_affected();
    }
    Ok(changed)
}

/// Order intent states that count as a working order (held).
const WORKING: &str = "('risk_accepted','ready','submitting','acknowledged','partially_filled',
                        'cancel_pending','replace_pending','submission_unknown')";

/// SQL condition: `account` (an expression) holds or has an order working in `symbol` (an
/// expression); the same test as [`held_symbols`], for use inside one statement.
pub(crate) fn held_sql(account: &str, symbol: &str) -> String {
    format!(
        "(EXISTS (SELECT 1 FROM desk.lot hl
                   WHERE hl.tenant_id = desk.current_tenant() AND hl.account_id = {account}
                     AND hl.instrument_id = {symbol} AND hl.quantity_open > 0)
          OR EXISTS (SELECT 1 FROM desk.position_episode he
                      WHERE he.tenant_id = desk.current_tenant() AND he.account_id = {account}
                        AND he.instrument_id = {symbol} AND he.state <> 'closed')
          OR EXISTS (SELECT 1 FROM desk.order_intent hi
                      WHERE hi.tenant_id = desk.current_tenant() AND hi.account_id = {account}
                        AND hi.instrument_id = {symbol} AND hi.state IN {WORKING}))"
    )
}

/// The account of `connection`, as a SQL expression on bind `$1`.
pub(crate) const CONNECTION_ACCOUNT: &str = "(SELECT bc.account_id FROM desk.broker_connection bc
     WHERE bc.tenant_id = desk.current_tenant() AND bc.connection_id = $1)";

/// Deletes the connection's discovery rows for `symbols` that are not held, checked inside the
/// DELETE itself, so a position or order opened after the caller read its held set (a concurrent
/// T1) keeps its row. Returns rows deleted. Worker role.
pub async fn delete_unheld_discovery_rows(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    symbols: &[String],
) -> Result<u64, StorageError> {
    let sql = format!(
        "DELETE FROM desk.market_universe u
          WHERE u.tenant_id = desk.current_tenant() AND u.connection_id = $1
            AND u.origin = 'discovery' AND u.symbol = ANY($2)
            AND NOT {}",
        held_sql(CONNECTION_ACCOUNT, "u.symbol")
    );
    Ok(sqlx::query(&sql)
        .bind(connection.as_uuid())
        .bind(symbols)
        .execute(&mut **tx)
        .await?
        .rows_affected())
}

/// Symbols the account holds or has an order working in: a discovery row for one is never
/// deleted, and the owner's universe save counts it against the cap.
pub async fn held_symbols(
    tx: &mut Tx<'_>,
    account: Uuid,
) -> Result<BTreeSet<String>, StorageError> {
    Ok(sqlx::query_scalar(&format!(
        "SELECT instrument_id FROM desk.lot
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND quantity_open > 0
         UNION
         SELECT instrument_id FROM desk.position_episode
          WHERE tenant_id = desk.current_tenant() AND account_id = $1 AND state <> 'closed'
         UNION
         SELECT instrument_id FROM desk.order_intent
          WHERE tenant_id = desk.current_tenant() AND account_id = $1
            AND state IN {WORKING}"
    ))
    .bind(account)
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .collect())
}

/// Agent-proposed symbols for the session date.
pub async fn proposals(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    session_date: NaiveDate,
) -> Result<Vec<String>, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT symbol FROM desk.discovery_proposal
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1 AND session_date = $2
          ORDER BY proposed_at, symbol",
    )
    .bind(connection.as_uuid())
    .bind(session_date)
    .fetch_all(&mut **tx)
    .await?)
}

/// Stores proposals; duplicates ignored; at most 10 per session date (more is a 422 and stores
/// nothing). Returns rows inserted.
pub async fn record_proposals(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    session_date: NaiveDate,
    symbols: &[String],
    reason_code: &str,
) -> Result<u64, StorageError> {
    if !PROPOSAL_REASONS.contains(&reason_code) {
        return Err(invalid(
            "reason_code must be news, sector, earnings or other.",
        ));
    }
    if let Some(s) = symbols.iter().find(|s| !is_venue_symbol(s)) {
        return Err(invalid(format!("{s:?} is not a venue symbol.")));
    }
    let existing: BTreeSet<String> = sqlx::query_scalar(
        "SELECT symbol FROM desk.discovery_proposal
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1 AND session_date = $2",
    )
    .bind(connection.as_uuid())
    .bind(session_date)
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .collect();
    let fresh: BTreeSet<&String> = symbols.iter().filter(|s| !existing.contains(*s)).collect();
    // Refused whole (422), never cut silently: a duplicate does not count against the cap.
    if existing.len() + fresh.len() > MAX_PROPOSALS {
        return Err(invalid(format!(
            "At most {MAX_PROPOSALS} proposals per session date; {} are stored and {} are new.",
            existing.len(),
            fresh.len()
        )));
    }
    let mut inserted = 0;
    for s in fresh {
        inserted += sqlx::query(
            "INSERT INTO desk.discovery_proposal (tenant_id, connection_id, session_date, symbol,
                    reason_code)
             VALUES (desk.current_tenant(), $1, $2, $3, $4)
             ON CONFLICT DO NOTHING",
        )
        .bind(connection.as_uuid())
        .bind(session_date)
        .bind(s)
        .bind(reason_code)
        .execute(&mut **tx)
        .await?
        .rows_affected();
    }
    Ok(inserted)
}

pub async fn set_follow(
    tx: &mut Tx<'_>,
    tenant: TenantId,
    mandate: MandateId,
    follow: bool,
    user: UserId,
) -> Result<(), StorageError> {
    let _ = tenant; // RLS scopes the row; the tenant is the transaction's.
    sqlx::query(
        "INSERT INTO desk.mandate_discovery (tenant_id, mandate_id, follow_discovery, updated_by)
         VALUES (desk.current_tenant(), $1, $2, $3)
         ON CONFLICT (tenant_id, mandate_id) DO UPDATE
           SET follow_discovery = $2, updated_by = $3, updated_at = now()",
    )
    .bind(mandate.as_uuid())
    .bind(follow)
    .bind(user.as_uuid())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// False when no row exists.
pub async fn follows(tx: &mut Tx<'_>, mandate: MandateId) -> Result<bool, StorageError> {
    Ok(sqlx::query_scalar::<_, bool>(
        "SELECT follow_discovery FROM desk.mandate_discovery
          WHERE tenant_id = desk.current_tenant() AND mandate_id = $1",
    )
    .bind(mandate.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .unwrap_or(false))
}

/// The one function that decides a mandate's tradable symbols (5.6): `policy.allowed_symbols`,
/// plus, when the mandate follows discovery, the symbols eligible in its connection's newest scan;
/// excludes removed. Sorted, unique.
///
/// The active revision's list (none active: nothing). The connection is the account's market
/// connection as `market_data::symbol_connection` resolves it (non-withdrawn Alpaca of the
/// account's environment; on the live book the live-access connection), lowest id first. Only the
/// newest scan counts, and only its eligible rows with `valid_until > now`; a mandate in the
/// paper-only exploration lane also gets that scan's calibrated skipped (no-edge) rows, unexpired
/// (spec 2026-12-04-exploration-watches-shortlist-design).
pub async fn mandate_symbols(
    tx: &mut Tx<'_>,
    mandate: MandateId,
    now: DateTime<Utc>,
) -> Result<Vec<String>, StorageError> {
    let row: Option<(Uuid, bool, Option<serde_json::Value>)> = sqlx::query_as(
        "SELECT m.account_id, m.exploration, v.policy
           FROM desk.mandate m
           LEFT JOIN desk.mandate_version v
             ON v.tenant_id = m.tenant_id AND v.mandate_id = m.mandate_id
            AND v.revision = m.active_revision
          WHERE m.tenant_id = desk.current_tenant() AND m.mandate_id = $1",
    )
    .bind(mandate.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let (account, exploration, Some(policy)) = row.ok_or(StorageError::NotFound("mandate"))? else {
        return Ok(Vec::new());
    };
    let policy: domain::policy::MandatePolicy = serde_json::from_value(policy).map_err(decode)?;
    let mut symbols: BTreeSet<String> = policy.allowed_symbols.into_iter().collect();
    let connection: Option<Uuid> = sqlx::query_scalar(
        "SELECT c.connection_id
           FROM desk.broker_connection c
           JOIN desk.account a ON a.tenant_id = c.tenant_id AND a.account_id = c.account_id
          WHERE c.tenant_id = desk.current_tenant() AND c.account_id = $1
            AND c.broker = 'alpaca' AND c.support_status <> 'withdrawn'
            AND c.environment = a.environment
            AND (a.environment = 'paper'
                 OR EXISTS (SELECT 1 FROM desk.live_access l
                             WHERE l.tenant_id = c.tenant_id AND l.account_id = c.account_id
                               AND l.connection_id = c.connection_id))
          ORDER BY c.connection_id
          LIMIT 1",
    )
    .bind(account)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(connection) = connection.map(ConnectionId::from_uuid) else {
        return Ok(symbols.into_iter().collect());
    };
    if follows(tx, mandate).await? {
        if let Some(scan) = latest_scan(tx, connection).await? {
            let eligible: Vec<String> = sqlx::query_scalar(
                "SELECT symbol FROM desk.discovery_candidate
                  WHERE tenant_id = desk.current_tenant() AND scan_id = $1
                    AND valid_until > $2
                    AND (state = 'eligible'
                         -- Exploration lane (paper only, DB CHECK mandate_exploration_paper): it
                         -- trades when nothing shows an edge, so it also watches calibrated
                         -- no-edge pairs (spec 2026-12-04-exploration-watches-shortlist-design).
                         OR ($3 AND state = 'skipped' AND calibration_id IS NOT NULL))",
            )
            .bind(scan.scan_id)
            .bind(now)
            .bind(exploration)
            .fetch_all(&mut **tx)
            .await?;
            symbols.extend(eligible);
        }
    }
    let (discovery_policy, _) = self::policy(tx, connection).await?;
    for s in &discovery_policy.excludes {
        symbols.remove(s);
    }
    Ok(symbols.into_iter().collect())
}

/// The scoped tenant's workspace kind. Fails closed: an unreadable value is an error, not demo.
pub async fn workspace_kind(tx: &mut Tx<'_>) -> Result<WorkspaceKind, StorageError> {
    let kind: String = sqlx::query_scalar(
        "SELECT workspace_kind FROM desk.tenant WHERE tenant_id = desk.current_tenant()",
    )
    .fetch_one(&mut **tx)
    .await?;
    kind.parse()
        .map_err(|e: String| StorageError::Sqlx(sqlx::Error::Decode(e.into())))
}

// ---------- intraday spread re-check (spec 2026-12-04-intraday-spread-recheck-design) ----------

/// One symbol's intraday re-check (`desk.discovery_spread_recheck`). `spread_bp` None: too few
/// quotes (fails closed, never passed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecheckRow {
    pub symbol: String,
    pub spread_bp: Option<Decimal>,
    pub samples: i32,
    pub passed: bool,
}

/// Stores one slot's re-checks. Append-only and idempotent per (session, slot, symbol): a repeated
/// slot keeps the first rows. Returns the rows written.
pub async fn record_rechecks(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    session_date: NaiveDate,
    slot: i16,
    checked_at: DateTime<Utc>,
    rows: &[RecheckRow],
) -> Result<u64, StorageError> {
    let mut written = 0;
    for r in rows {
        written += sqlx::query(
            "INSERT INTO desk.discovery_spread_recheck
                    (tenant_id, connection_id, session_date, slot, symbol, checked_at, spread_bp,
                     samples, passed)
             VALUES (desk.current_tenant(), $1, $2, $3, $4, $5, $6, $7, $8)
             ON CONFLICT DO NOTHING",
        )
        .bind(connection.as_uuid())
        .bind(session_date)
        .bind(slot)
        .bind(&r.symbol)
        .bind(checked_at)
        .bind(r.spread_bp)
        .bind(r.samples)
        .bind(r.passed)
        .execute(&mut **tx)
        .await?
        .rows_affected();
    }
    Ok(written)
}

/// True when `slot` of `session_date` was already re-checked on `connection`.
pub async fn recheck_slot_done(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    session_date: NaiveDate,
    slot: i16,
) -> Result<bool, StorageError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.discovery_spread_recheck
                         WHERE tenant_id = desk.current_tenant() AND connection_id = $1
                           AND session_date = $2 AND slot = $3)",
    )
    .bind(connection.as_uuid())
    .bind(session_date)
    .bind(slot)
    .fetch_one(&mut **tx)
    .await?)
}

/// Symbols that already passed a re-check on `session_date` (not asked again that day).
pub async fn passed_rechecks_on(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    session_date: NaiveDate,
) -> Result<BTreeSet<String>, StorageError> {
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT symbol FROM desk.discovery_spread_recheck
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1
            AND session_date = $2 AND passed",
    )
    .bind(connection.as_uuid())
    .bind(session_date)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows.into_iter().collect())
}

/// What a scan for `before` reads: for the most recent session date earlier than `before` that has
/// re-checks on `connection`, each symbol's newest measured spread (latest slot with a measurement).
/// The newest, not the best, so a name that widened again later in the day does not pass.
pub async fn recheck_spreads_before(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    before: NaiveDate,
) -> Result<BTreeMap<String, Decimal>, StorageError> {
    let rows: Vec<(String, Decimal)> = sqlx::query_as(
        "SELECT DISTINCT ON (symbol) symbol, spread_bp
           FROM desk.discovery_spread_recheck
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1
            AND spread_bp IS NOT NULL
            AND session_date = (SELECT max(session_date) FROM desk.discovery_spread_recheck
                                 WHERE tenant_id = desk.current_tenant() AND connection_id = $1
                                   AND session_date < $2)
          ORDER BY symbol, slot DESC",
    )
    .bind(connection.as_uuid())
    .bind(before)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows.into_iter().collect())
}
