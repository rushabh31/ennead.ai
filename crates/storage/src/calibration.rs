//! Market calibration records, events and the run loader (design 6, 7.2). Package C1 owns this file;
//! P0 shipped the frozen public types and signatures. A calibration is evidence from past data; it only supplies a score and
//! never relaxes a live condition.
use crate::scoring::{Calibration, ScoringSource};
use crate::tx::Tx;
use crate::StorageError;
use chrono::{DateTime, NaiveDate, Utc};
use domain::enums::Environment;
use domain::ids::{ConnectionId, RunId, TenantId, UserId};
use market::MarketBar;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

/// The phrase prefix a person types to approve: `APPROVE CALIBRATION <label>`.
pub const APPROVE_PREFIX: &str = "APPROVE CALIBRATION ";

/// Idempotency scopes of the two person writes.
pub const APPROVE_SCOPE: &str = "approveCalibration";
pub const REVOKE_SCOPE: &str = "revokeCalibration";

/// Every column of `desk.calibration` (Decimal for numerics).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, sqlx::FromRow)]
pub struct CalibrationRow {
    pub tenant_id: Uuid,
    pub calibration_id: Uuid,
    pub digest: String,
    pub label: String,
    pub connection_id: Uuid,
    pub symbol: String,
    pub strategy_version_id: String,
    pub manifest_digest: String,
    pub method_version: String,
    pub params: serde_json::Value,
    pub cost_model: serde_json::Value,
    pub seed: i64,
    pub feed: String,
    pub universe_size: i32,
    pub data_from: NaiveDate,
    pub data_to: NaiveDate,
    pub selection_from: NaiveDate,
    pub selection_to: NaiveDate,
    pub evaluation_from: NaiveDate,
    pub evaluation_to: NaiveDate,
    pub data_digest: String,
    pub family_size: i32,
    pub signals: i32,
    pub unfilled: i32,
    pub selection_trades: i32,
    pub sample_size: i32,
    pub trade_sessions: i32,
    pub ev_net: Option<Decimal>,
    pub lower_bound: Option<Decimal>,
    pub es95: Option<Decimal>,
    pub stdev: Option<Decimal>,
    pub stress_ratio: Option<Decimal>,
    pub model_support: bool,
    pub support_reasons: Vec<String>,
    pub capacity_ok: bool,
    pub lambda: Decimal,
    pub reserved_capital: Decimal,
    pub valid_until: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
}

impl CalibrationRow {
    /// `(lower_bound - lambda * es95) / reserved_capital * 10000`, 2 dp: the scorer's formula
    /// (`strategy::score_pair`), for display and the discovery rank.
    pub fn score_bp(&self) -> Option<Decimal> {
        let (lower, es) = (self.lower_bound?, self.es95?);
        if self.reserved_capital.is_zero() {
            return None;
        }
        Some(
            ((lower - self.lambda * es) / self.reserved_capital * Decimal::from(10_000))
                .round_dp(2),
        )
    }
}

/// Derived at read time, never stored (6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalibrationStatus {
    Draft,
    Approved,
    Expired,
    Revoked,
    Suspended,
    Superseded,
    StaleManifest,
    Unsupported,
}

/// One row of `desk.calibration_event`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalibrationEvent {
    pub seq: i64,
    pub event_id: Uuid,
    pub calibration_id: Uuid,
    /// `approve_live`, `revoke` or `suspend`.
    pub action: String,
    pub actor_user_id: Option<Uuid>,
    pub actor_name: Option<String>,
    pub reason_code: Option<String>,
    pub detail: serde_json::Value,
    pub note: Option<String>,
    pub occurred_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalibrationView {
    pub row: CalibrationRow,
    pub status: CalibrationStatus,
    pub latest_event: Option<CalibrationEvent>,
    pub paper_trades: i64,
    pub live_trades: i64,
}

/// What a run's snapshot pins for one scored version (6.5), money as strings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PinnedCalibration {
    pub strategy_version: String,
    pub calibration_id: Uuid,
    pub digest: String,
    pub label: String,
    pub status: CalibrationStatus,
    pub sample_size: i32,
    pub evaluation_from: NaiveDate,
    pub evaluation_to: NaiveDate,
    pub ev_net: Option<String>,
    pub lower_bound: Option<String>,
    pub es95: Option<String>,
    pub stress_ratio: Option<String>,
    pub stress_ok: bool,
    pub capacity_ok: bool,
}

/// In-memory source of one run: the usable calibrations of one symbol for the mandate's versions.
#[derive(Debug, Clone)]
pub struct StoredCalibration {
    /// The source label of 6.5 (`calibration cal-... · N trades · OOS a..b`, or the several-form).
    pub label: String,
    /// Per scored version: the scoring statistics and what the snapshot pins.
    pub entries: Vec<(Calibration, PinnedCalibration)>,
}

impl ScoringSource for StoredCalibration {
    fn label(&self) -> &str {
        &self.label
    }

    fn calibration(&self, _instrument_id: &str, strategy_version: &str) -> Option<Calibration> {
        self.entries
            .iter()
            .find(|(_, p)| p.strategy_version == strategy_version)
            .map(|(c, _)| c.clone())
    }
}

impl StoredCalibration {
    pub fn pinned(&self) -> Vec<PinnedCalibration> {
        self.entries.iter().map(|(_, p)| p.clone()).collect()
    }
}

#[derive(Debug, Clone, Default)]
pub struct ListFilter {
    pub symbol: Option<String>,
    pub strategy_version_id: Option<String>,
    pub status: Option<CalibrationStatus>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApproveCalibrationInput {
    pub confirm: String,
    pub digest: String,
    pub note: Option<String>,
}

use crate::tx;
use domain::enums::GateCode;
use domain::error::{ApiError, ErrorCode};
use futures::FutureExt;
use serde_json::json;
use std::sync::Arc;

/// Days a lineage's suspension keeps a new approval away (design 9.2).
pub const SUSPENSION_COOLDOWN_DAYS: i64 = 45;

/// 409 `reason` values of an approval (design 7.5).
pub const REASON_NOT_DRAFT: &str = "not_draft";
pub const REASON_DIGEST_MISMATCH: &str = "digest_mismatch";
pub const REASON_PAPER_RECORD: &str = "paper_record";
/// More lineages hold a selection-passed, unexpired calibration over an overlapping evaluation window than the
/// `family_size` this one was corrected for (the Bonferroni family grew after it was stored).
pub const REASON_FAMILY_GROWN: &str = "family_grown";

fn api(code: ErrorCode, message: impl Into<String>) -> StorageError {
    StorageError::Api(ApiError::new(code, message))
}

/// A 409 whose `current.reason` names the failed precondition.
fn conflict(reason: &str, message: impl Into<String>) -> StorageError {
    StorageError::Api(ApiError {
        current: Some(json!({ "reason": reason })),
        ..ApiError::new(ErrorCode::Conflict, message)
    })
}

impl CalibrationStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            CalibrationStatus::Draft => "draft",
            CalibrationStatus::Approved => "approved",
            CalibrationStatus::Expired => "expired",
            CalibrationStatus::Revoked => "revoked",
            CalibrationStatus::Suspended => "suspended",
            CalibrationStatus::Superseded => "superseded",
            CalibrationStatus::StaleManifest => "stale_manifest",
            CalibrationStatus::Unsupported => "unsupported",
        }
    }
}

/// Pure status rule of design 6.3 (first match wins). `current_digest` is the strategy version's
/// `content_digest` now; a missing version reads as a changed manifest (fail closed). For an
/// intraday version; [`derive_status_for`] takes the version's kind.
pub fn derive_status(
    row: &CalibrationRow,
    latest_action: Option<&str>,
    current_digest: Option<&str>,
    superseded: bool,
    now: DateTime<Utc>,
) -> CalibrationStatus {
    derive_status_for(row, false, latest_action, current_digest, superseded, now)
}

/// The calibration method a version is scored from (overnight design 4): the daily method
/// (`calib-d@1`) for an overnight version, the intraday one (`calib@2`) otherwise. Any other
/// pairing reads as unsupported. Same thresholds either way.
pub fn method_for(overnight: bool) -> &'static str {
    if overnight {
        ::calibration::daily::METHOD_VERSION
    } else {
        ::calibration::types::METHOD_VERSION
    }
}

/// [`derive_status`] for a version that holds overnight (`overnight`) or not.
pub fn derive_status_for(
    row: &CalibrationRow,
    overnight: bool,
    latest_action: Option<&str>,
    current_digest: Option<&str>,
    superseded: bool,
    now: DateTime<Utc>,
) -> CalibrationStatus {
    if latest_action == Some("revoke") {
        CalibrationStatus::Revoked
    } else if latest_action == Some("suspend") {
        CalibrationStatus::Suspended
    } else if now >= row.valid_until {
        CalibrationStatus::Expired
    } else if current_digest != Some(row.manifest_digest.as_str()) {
        CalibrationStatus::StaleManifest
    } else if superseded {
        CalibrationStatus::Superseded
    } else if !row.model_support || row.method_version != method_for(overnight) {
        CalibrationStatus::Unsupported
    } else if latest_action == Some("approve_live") {
        CalibrationStatus::Approved
    } else {
        CalibrationStatus::Draft
    }
}

/// A calibration row with what the status rule needs, read in one statement.
#[derive(sqlx::FromRow)]
struct Joined {
    #[sqlx(flatten)]
    row: CalibrationRow,
    latest_action: Option<String>,
    current_digest: Option<String>,
    superseded: bool,
    /// The version holds overnight (an unknown version reads as overnight: fail closed).
    overnight: bool,
}

impl Joined {
    fn status(&self, now: DateTime<Utc>) -> CalibrationStatus {
        derive_status_for(
            &self.row,
            self.overnight,
            self.latest_action.as_deref(),
            self.current_digest.as_deref(),
            self.superseded,
            now,
        )
    }
}

/// SQL: whether the `desk.strategy_version` row aliased `s` may hold overnight. Fail closed: any
/// `hold_overnight` other than absent or literal `false`, or a session time stop, counts (as
/// `live_access::check_strategy` reads it).
macro_rules! overnight_sql {
    () => {
        "(COALESCE(s.manifest#>'{session_rules,hold_overnight}', 'false'::jsonb) <> 'false'::jsonb
          OR s.manifest#>'{relative_exit,time_stop_after_entry_sessions}' IS NOT NULL)"
    };
}
pub(crate) const OVERNIGHT_SQL: &str = overnight_sql!();

const SELECT_JOINED: &str = concat!(
    "
    SELECT c.*,
      COALESCE((SELECT ",
    overnight_sql!(),
    " FROM desk.strategy_version s
        WHERE s.strategy_version_id = c.strategy_version_id), true) AS overnight,",
    "
      (SELECT e.action FROM desk.calibration_event e
        WHERE e.tenant_id = c.tenant_id AND e.calibration_id = c.calibration_id
        ORDER BY e.seq DESC LIMIT 1) AS latest_action,
      (SELECT s.content_digest FROM desk.strategy_version s
        WHERE s.strategy_version_id = c.strategy_version_id) AS current_digest,
      EXISTS (SELECT 1 FROM desk.calibration n
               WHERE n.tenant_id = c.tenant_id AND n.symbol = c.symbol
                 AND n.strategy_version_id = c.strategy_version_id
                 AND (n.data_to > c.data_to
                      OR (n.data_to = c.data_to AND n.calibration_id <> c.calibration_id))
                 AND (NOT n.model_support OR COALESCE(n.lower_bound, 0) <= 0)) AS superseded
      FROM desk.calibration c
     WHERE c.tenant_id = desk.current_tenant()"
);

fn money2(v: Option<Decimal>) -> Option<String> {
    v.map(|d| format!("{:.2}", d.round_dp(2)))
}

fn label_of(items: &[(String, NaiveDate, NaiveDate, i32)], one: bool) -> String {
    if one {
        let (label, from, to, n) = &items[0];
        format!("calibration {label} · {n} trades · OOS {from}..{to}")
    } else {
        let labels: Vec<&str> = items.iter().map(|i| i.0.as_str()).collect();
        format!(
            "stored calibrations ({}): {}",
            items.len(),
            labels.join(", ")
        )
    }
}

/// The latest `data_to` among the suspended calibrations of a lineage, if any. A suspended lineage
/// needs a calibration with a LATER `data_to` before it is usable again, so re-running the same
/// data with another seed never revives it (design 9.2).
fn suspended_through(candidates: &[Joined], now: DateTime<Utc>) -> Option<NaiveDate> {
    candidates
        .iter()
        .filter(|c| c.status(now) == CalibrationStatus::Suspended)
        .map(|c| c.row.data_to)
        .max()
}

/// The usable calibration of a lineage for `environment`: the newest calibration that is usable
/// there. A revoked or suspended calibration met before any usable one blocks the lineage (a
/// suspended lineage needs a new calibration with a later `data_to`; an older approval never comes
/// back to life).
fn pick_usable(
    candidates: Vec<Joined>,
    environment: Environment,
    now: DateTime<Utc>,
) -> Option<(Joined, CalibrationStatus)> {
    let suspended = suspended_through(&candidates, now);
    for c in candidates {
        let status = c.status(now);
        let usable = match (status, environment) {
            (CalibrationStatus::Revoked | CalibrationStatus::Suspended, _) => return None,
            (CalibrationStatus::Approved, _) => true,
            (CalibrationStatus::Draft, Environment::Paper) => true,
            _ => false,
        };
        if usable {
            if suspended.is_some_and(|s| c.row.data_to <= s) {
                return None;
            }
            return Some((c, status));
        }
    }
    None
}

/// Whether the lineage rule of [`pick_usable`] blocks calibration `id`: a revoked or suspended
/// calibration newer than it, or any suspension through its `data_to`.
fn lineage_blocks(candidates: &[Joined], id: Uuid, now: DateTime<Utc>) -> bool {
    let Some(target) = candidates.iter().find(|c| c.row.calibration_id == id) else {
        return true;
    };
    if suspended_through(candidates, now).is_some_and(|s| target.row.data_to <= s) {
        return true;
    }
    for c in candidates {
        if c.row.calibration_id == id {
            return false;
        }
        if matches!(
            c.status(now),
            CalibrationStatus::Revoked | CalibrationStatus::Suspended
        ) {
            return true;
        }
    }
    false
}

/// None when no version has a usable calibration (the caller keeps the fallback source).
/// `stress_ok = stress_ratio * planned_loss <= stress_limit`; `capacity_ok` as stored.
pub async fn load_for_run(
    tx: &mut Tx<'_>,
    environment: Environment,
    symbol: &str,
    versions: &[String],
    planned_loss: Decimal,
    stress_limit: Decimal,
    now: DateTime<Utc>,
) -> Result<Option<StoredCalibration>, StorageError> {
    let mut entries = Vec::new();
    let mut shown = Vec::new();
    for version in versions {
        let candidates: Vec<Joined> = sqlx::query_as(&format!(
            "{SELECT_JOINED} AND c.symbol = $1 AND c.strategy_version_id = $2
             ORDER BY c.data_to DESC, c.created_at DESC, c.calibration_id DESC"
        ))
        .bind(symbol)
        .bind(version)
        .fetch_all(&mut **tx)
        .await?;
        let Some((j, status)) = pick_usable(candidates, environment, now) else {
            continue;
        };
        let r = &j.row;
        let stress_ok = r
            .stress_ratio
            .and_then(|ratio| ratio.checked_mul(planned_loss))
            .is_some_and(|loss| loss <= stress_limit);
        let calibration = Calibration {
            ev_net: r.ev_net,
            lower_bound: r.lower_bound,
            es95: r.es95,
            model_support: r.model_support,
            capacity_ok: r.capacity_ok,
            stress_ok,
            lambda: r.lambda,
            reserved_capital: r.reserved_capital,
        };
        let pinned = PinnedCalibration {
            strategy_version: version.clone(),
            calibration_id: r.calibration_id,
            digest: r.digest.clone(),
            label: r.label.clone(),
            status,
            sample_size: r.sample_size,
            evaluation_from: r.evaluation_from,
            evaluation_to: r.evaluation_to,
            ev_net: money2(r.ev_net),
            lower_bound: money2(r.lower_bound),
            es95: money2(r.es95),
            stress_ratio: r.stress_ratio.map(|d| format!("{:.4}", d.round_dp(4))),
            stress_ok,
            capacity_ok: r.capacity_ok,
        };
        shown.push((
            r.label.clone(),
            r.evaluation_from,
            r.evaluation_to,
            r.sample_size,
        ));
        entries.push((calibration, pinned));
    }
    if entries.is_empty() {
        return Ok(None);
    }
    // One label per distinct calibration (two versions never share one, but stay safe).
    shown.dedup_by(|a, b| a.0 == b.0);
    let label = label_of(&shown, shown.len() == 1);
    Ok(Some(StoredCalibration { label, entries }))
}

/// T1 (entries only; never call it for an exit, stop, cancel or flatten): the pinned calibration of
/// the run's selected version is still usable for `environment`, and its lineage is not blocked by
/// a newer revoked or suspended calibration (the rule of [`pick_usable`]). A run whose snapshot
/// pins none is fine on paper; on live it is refused (a live entry needs an approved calibration).
/// Err: PolicyRejected on paper, LiveDisabled on live.
pub async fn check_pinned(
    tx: &mut Tx<'_>,
    run: RunId,
    environment: Environment,
    now: DateTime<Utc>,
) -> Result<(), StorageError> {
    let used: Option<Uuid> = sqlx::query_scalar(
        "SELECT calibration_id FROM desk.calibration_use
          WHERE tenant_id = desk.current_tenant() AND run_id = $1",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?;
    let refuse = |message: String| match environment {
        Environment::Paper => api(ErrorCode::PolicyRejected, message),
        Environment::Live => StorageError::Api(ApiError {
            gate: Some(GateCode::LiveDisabled),
            ..ApiError::new(ErrorCode::LiveDisabled, message)
        }),
    };
    let Some(id) = used else {
        if environment == Environment::Paper {
            return Ok(());
        }
        // Live: a run scored by a stored source carries a `calibrations` key in its snapshot and
        // must have a use row; a run scored by an injected source (tests) has neither.
        let stored: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM desk.trace_event
              WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND event_type = 'run.created'
                AND jsonb_typeof(payload->'snapshot'->'calibrations') = 'array')",
        )
        .bind(run.as_uuid())
        .fetch_one(&mut **tx)
        .await?;
        return if stored {
            Err(refuse(
                "A live entry needs an approved calibration, and this run pinned none.".to_owned(),
            ))
        } else {
            Ok(())
        };
    };
    let joined = load_joined(tx, id).await?;
    let status = match &joined {
        Some(j) => j.status(now),
        None => CalibrationStatus::Revoked,
    };
    let usable = match environment {
        Environment::Paper => matches!(
            status,
            CalibrationStatus::Draft | CalibrationStatus::Approved
        ),
        Environment::Live => status == CalibrationStatus::Approved,
    };
    if !usable {
        return Err(refuse(format!(
            "The calibration this run was scored from is no longer usable ({}).",
            status.as_str()
        )));
    }
    if let Some(j) = joined {
        let lineage: Vec<Joined> = sqlx::query_as(&format!(
            "{SELECT_JOINED} AND c.symbol = $1 AND c.strategy_version_id = $2
             ORDER BY c.data_to DESC, c.created_at DESC, c.calibration_id DESC"
        ))
        .bind(&j.row.symbol)
        .bind(&j.row.strategy_version_id)
        .fetch_all(&mut **tx)
        .await?;
        if lineage_blocks(&lineage, id, now) {
            return Err(refuse(
                "A newer calibration of this lineage was revoked or suspended.".to_owned(),
            ));
        }
    }
    Ok(())
}

async fn load_joined(tx: &mut Tx<'_>, id: Uuid) -> Result<Option<Joined>, StorageError> {
    Ok(
        sqlx::query_as(&format!("{SELECT_JOINED} AND c.calibration_id = $1"))
            .bind(id)
            .fetch_optional(&mut **tx)
            .await?,
    )
}

fn to_i32(v: u32) -> Result<i32, StorageError> {
    i32::try_from(v).map_err(|_| api(ErrorCode::Validation, "A count is out of range."))
}

/// Returns the calibration id and whether it was created (false: the same digest already existed).
pub async fn insert(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    body: &::calibration::CalibrationBody,
) -> Result<(Uuid, bool), StorageError> {
    let digest = body.digest();
    let label = body.label();
    let to_json = |v: serde_json::Result<serde_json::Value>| {
        v.map_err(|e| StorageError::from(domain::error::DomainError::Invalid(e.to_string())))
    };
    let params = to_json(serde_json::to_value(&body.params))?;
    let cost = to_json(serde_json::to_value(&body.cost_model))?;
    let seed = i64::try_from(body.seed).map_err(|_| {
        api(
            ErrorCode::Validation,
            "The seed must be at most 9223372036854775807.",
        )
    })?;
    // valid_until is part of the body and so of the digest.
    let created: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO desk.calibration (tenant_id, digest, label, connection_id, symbol,
            strategy_version_id, manifest_digest, method_version, params, cost_model, seed, feed,
            universe_size, data_from, data_to, selection_from, selection_to, evaluation_from,
            evaluation_to, data_digest, family_size, signals, unfilled, selection_trades,
            sample_size, trade_sessions, ev_net, lower_bound, es95, stdev, stress_ratio,
            model_support, support_reasons, capacity_ok, lambda, reserved_capital, valid_until)
         VALUES (desk.current_tenant(), $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,
                 $17,$18,$19,$20,$21,$22,$23,$24,$25,$26,$27,$28,$29,$30,$31,$32,$33,$34,$35,$36)
         ON CONFLICT (tenant_id, digest) DO NOTHING
         RETURNING calibration_id",
    )
    .bind(&digest)
    .bind(&label)
    .bind(connection.as_uuid())
    .bind(&body.symbol)
    .bind(&body.strategy_version_id)
    .bind(&body.manifest_digest)
    .bind(&body.method_version)
    .bind(params)
    .bind(cost)
    .bind(seed)
    .bind(&body.feed)
    .bind(to_i32(body.universe_size)?)
    .bind(body.data_from)
    .bind(body.data_to)
    .bind(body.selection_from)
    .bind(body.selection_to)
    .bind(body.evaluation_from)
    .bind(body.evaluation_to)
    .bind(&body.data_digest)
    .bind(to_i32(body.family_size)?)
    .bind(to_i32(body.signals)?)
    .bind(to_i32(body.unfilled)?)
    .bind(to_i32(body.selection_trades)?)
    .bind(to_i32(body.sample_size)?)
    .bind(to_i32(body.trade_sessions)?)
    .bind(body.ev_net)
    .bind(body.lower_bound)
    .bind(body.es95)
    .bind(body.stdev)
    .bind(body.stress_ratio)
    .bind(body.model_support)
    .bind(&body.support_reasons)
    .bind(body.capacity_ok)
    .bind(body.lambda)
    .bind(body.reserved_capital)
    .bind(body.valid_until)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(id) = created {
        return Ok((id, true));
    }
    let id: Uuid = sqlx::query_scalar(
        "SELECT calibration_id FROM desk.calibration
          WHERE tenant_id = desk.current_tenant() AND digest = $1",
    )
    .bind(&digest)
    .fetch_one(&mut **tx)
    .await?;
    Ok((id, false))
}

/// Lineages (other than `excluding`) holding an UNEXPIRED (`valid_until > now`) calibration that
/// passed selection and whose EVALUATION window overlaps `[evaluation_from, evaluation_to]`: the
/// Bonferroni family (design 4.6). Overlap, not an equal `data_to`: two pairs calibrated with a
/// different `--to` still test on the same sessions. The approval check of [`approve`] uses the
/// same count (with no exclusions).
pub async fn family_for(
    tx: &mut Tx<'_>,
    evaluation_from: NaiveDate,
    evaluation_to: NaiveDate,
    excluding: &[(String, String)],
    now: DateTime<Utc>,
) -> Result<u32, StorageError> {
    let lineages: Vec<(String, String)> = sqlx::query_as(
        "SELECT DISTINCT symbol, strategy_version_id FROM desk.calibration
          WHERE tenant_id = desk.current_tenant() AND valid_until > $3
            AND evaluation_from <= $2 AND evaluation_to >= $1
            AND NOT ('selection_failed' = ANY(support_reasons))",
    )
    .bind(evaluation_from)
    .bind(evaluation_to)
    .bind(now)
    .fetch_all(&mut **tx)
    .await?;
    let n = lineages.iter().filter(|l| !excluding.contains(l)).count();
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}

pub async fn record_use(
    tx: &mut Tx<'_>,
    run: RunId,
    pinned: &PinnedCalibration,
    symbol: &str,
    environment: Environment,
    now: DateTime<Utc>,
) -> Result<(), StorageError> {
    sqlx::query(
        "INSERT INTO desk.calibration_use (tenant_id, run_id, calibration_id, calibration_digest,
            symbol, strategy_version_id, environment, used_at)
         VALUES (desk.current_tenant(), $1, $2, $3, $4, $5, $6::desk.environment, $7)
         ON CONFLICT (tenant_id, run_id) DO NOTHING",
    )
    .bind(run.as_uuid())
    .bind(pinned.calibration_id)
    .bind(&pinned.digest)
    .bind(symbol)
    .bind(&pinned.strategy_version)
    .bind(environment.as_str())
    .bind(now)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

type EventRow = (
    i64,
    Uuid,
    Uuid,
    String,
    Option<Uuid>,
    Option<String>,
    Option<String>,
    serde_json::Value,
    Option<String>,
    DateTime<Utc>,
);

/// Latest event of each calibration, with the actor's display name.
async fn latest_events(
    tx: &mut Tx<'_>,
    ids: &[Uuid],
) -> Result<std::collections::HashMap<Uuid, CalibrationEvent>, StorageError> {
    let rows: Vec<EventRow> = sqlx::query_as(
        "SELECT DISTINCT ON (e.calibration_id) e.seq, e.event_id, e.calibration_id, e.action,
                e.actor_user_id, u.display_name, e.reason_code, e.detail, e.note, e.occurred_at
           FROM desk.calibration_event e
           LEFT JOIN desk.app_user u
                  ON u.tenant_id = e.tenant_id AND u.user_id = e.actor_user_id
          WHERE e.tenant_id = desk.current_tenant() AND e.calibration_id = ANY($1)
          ORDER BY e.calibration_id, e.seq DESC",
    )
    .bind(ids)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            (
                r.2,
                CalibrationEvent {
                    seq: r.0,
                    event_id: r.1,
                    calibration_id: r.2,
                    action: r.3,
                    actor_user_id: r.4,
                    actor_name: r.5,
                    reason_code: r.6,
                    detail: r.7,
                    note: r.8,
                    occurred_at: r.9,
                },
            )
        })
        .collect())
}

/// Closed Market runs of each calibration with an entry fill, split by environment
/// (the definition of design 9.1; the figures there are not needed here).
async fn trade_counts(
    tx: &mut Tx<'_>,
    ids: &[Uuid],
) -> Result<std::collections::HashMap<(Uuid, String), i64>, StorageError> {
    let rows: Vec<(Uuid, String, i64)> = sqlx::query_as(
        "SELECT u.calibration_id, u.environment::text, count(*)
           FROM desk.calibration_use u
           JOIN desk.workflow_run r ON r.tenant_id = u.tenant_id AND r.run_id = u.run_id
          WHERE u.tenant_id = desk.current_tenant() AND u.calibration_id = ANY($1)
            AND r.status = 'Closed'
            AND EXISTS (SELECT 1 FROM desk.execution e
                          JOIN desk.order_intent i
                            ON i.tenant_id = e.tenant_id AND i.account_id = e.account_id
                           AND i.environment = e.environment AND i.intent_id = e.intent_id
                         WHERE i.tenant_id = u.tenant_id AND i.run_id = u.run_id
                           AND i.kind = 'entry' AND e.status = 'active')
          GROUP BY 1, 2",
    )
    .bind(ids)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows.into_iter().map(|(c, e, n)| ((c, e), n)).collect())
}

async fn views(
    tx: &mut Tx<'_>,
    joined: Vec<Joined>,
    now: DateTime<Utc>,
) -> Result<Vec<CalibrationView>, StorageError> {
    let ids: Vec<Uuid> = joined.iter().map(|j| j.row.calibration_id).collect();
    let mut events = latest_events(tx, &ids).await?;
    let counts = trade_counts(tx, &ids).await?;
    Ok(joined
        .into_iter()
        .map(|j| {
            let id = j.row.calibration_id;
            let count = |env: &str| counts.get(&(id, env.to_owned())).copied().unwrap_or(0);
            CalibrationView {
                status: j.status(now),
                latest_event: events.remove(&id),
                paper_trades: count("paper"),
                live_trades: count("live"),
                row: j.row,
            }
        })
        .collect())
}

pub async fn list(
    pool: &PgPool,
    tenant: TenantId,
    filter: ListFilter,
    now: DateTime<Utc>,
) -> Result<Vec<CalibrationView>, StorageError> {
    let mut t = tx::scoped_read(pool, tenant).await?;
    let out = list_in(&mut t, filter, now).await?;
    t.commit().await?;
    Ok(out)
}

/// [`list`] inside the caller's transaction.
pub async fn list_in(
    tx: &mut Tx<'_>,
    filter: ListFilter,
    now: DateTime<Utc>,
) -> Result<Vec<CalibrationView>, StorageError> {
    let joined: Vec<Joined> = sqlx::query_as(&format!(
        "{SELECT_JOINED}
            AND ($1::text IS NULL OR c.symbol = $1)
            AND ($2::text IS NULL OR c.strategy_version_id = $2)
          ORDER BY c.created_at DESC, c.calibration_id DESC"
    ))
    .bind(filter.symbol)
    .bind(filter.strategy_version_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut out = views(tx, joined, now).await?;
    if let Some(status) = filter.status {
        out.retain(|v| v.status == status);
    }
    Ok(out)
}

async fn view_in_tx(
    tx: &mut Tx<'_>,
    id: Uuid,
    now: DateTime<Utc>,
) -> Result<CalibrationView, StorageError> {
    let j = load_joined(tx, id)
        .await?
        .ok_or_else(|| api(ErrorCode::NotFound, "Calibration not found."))?;
    Ok(views(tx, vec![j], now).await?.remove(0))
}

pub async fn get(
    pool: &PgPool,
    tenant: TenantId,
    id: Uuid,
    now: DateTime<Utc>,
) -> Result<CalibrationView, StorageError> {
    let mut t = tx::scoped_read(pool, tenant).await?;
    let v = view_in_tx(&mut t, id, now).await?;
    t.commit().await?;
    Ok(v)
}

/// The acting user must be a person of this tenant: a service token or a worker has none.
async fn human(tx: &mut Tx<'_>, user: UserId) -> Result<(), StorageError> {
    let known: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.app_user
          WHERE tenant_id = desk.current_tenant() AND user_id = $1)",
    )
    .bind(user.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    if known {
        Ok(())
    } else {
        Err(api(
            ErrorCode::Forbidden,
            "Only a signed-in person can approve or revoke a calibration.",
        ))
    }
}

fn check_note(note: Option<&str>) -> Result<Option<String>, StorageError> {
    let note = note.map(str::trim).filter(|n| !n.is_empty());
    match note {
        Some(n) if n.chars().count() > 500 => Err(api(
            ErrorCode::Validation,
            "Keep the note to 500 characters.",
        )),
        n => Ok(n.map(str::to_owned)),
    }
}

struct NewEvent<'a> {
    id: Uuid,
    action: &'a str,
    actor: Option<UserId>,
    reason: Option<&'a str>,
    detail: serde_json::Value,
    note: Option<&'a str>,
    now: DateTime<Utc>,
}

async fn insert_event(tx: &mut Tx<'_>, ev: NewEvent<'_>) -> Result<(), StorageError> {
    let NewEvent {
        id,
        action,
        actor,
        reason,
        detail,
        note,
        now,
    } = ev;
    sqlx::query(
        "INSERT INTO desk.calibration_event (tenant_id, calibration_id, action, actor_user_id,
            reason_code, detail, note, occurred_at)
         VALUES (desk.current_tenant(), $1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(id)
    .bind(action)
    .bind(actor.map(|u| u.as_uuid()))
    .bind(reason)
    .bind(detail)
    .bind(note)
    .bind(now)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

type Idem = Option<(&'static str, String, String)>;

/// One person's write: idempotency lookup, `f`, the resulting view, idempotency store; one
/// serializable transaction with retry.
async fn write<F>(
    pool: &PgPool,
    tenant: TenantId,
    user: UserId,
    id: Uuid,
    idem: Idem,
    now: DateTime<Utc>,
    f: F,
) -> Result<CalibrationView, StorageError>
where
    F: for<'c> Fn(&'c mut Tx<'static>) -> futures::future::BoxFuture<'c, Result<(), StorageError>>
        + Send
        + Sync
        + 'static,
{
    if let Some((_, key, _)) = &idem {
        if key.len() < 8 || key.len() > 200 {
            return Err(api(
                ErrorCode::Validation,
                "Idempotency-Key must be 8 to 200 characters.",
            ));
        }
    }
    let f = Arc::new(f);
    let idem = Arc::new(idem);
    tx::with_retry(pool, tenant, move |tx| {
        let (f, idem) = (f.clone(), idem.clone());
        async move {
            human(tx, user).await?;
            if let Some((scope, key, hash)) = idem.as_ref() {
                match crate::idempotency::lookup(tx, scope, key, hash).await? {
                    crate::idempotency::Lookup::Miss => {}
                    crate::idempotency::Lookup::Hit { body, .. } => {
                        return serde_json::from_value(body).map_err(|e| {
                            domain::error::DomainError::Invalid(format!("stored response: {e}"))
                                .into()
                        });
                    }
                    crate::idempotency::Lookup::Conflict => {
                        return Err(api(
                            ErrorCode::IdempotencyConflict,
                            "This Idempotency-Key was used with a different request.",
                        ));
                    }
                }
            }
            f(tx).await?;
            let view = view_in_tx(tx, id, now).await?;
            if let Some((scope, key, hash)) = idem.as_ref() {
                let body = serde_json::to_value(&view)
                    .map_err(|e| domain::error::DomainError::Invalid(e.to_string()))?;
                crate::idempotency::store(tx, tenant, scope, key, hash, 200, &body).await?;
            }
            Ok(view)
        }
        .boxed()
    })
    .await
}

/// Approves a draft calibration for live entries (design 6.4). 404 unknown; 403 when `user` is
/// not a person of the tenant; 422 when `confirm` is not `APPROVE CALIBRATION <label>` or the
/// digest is missing; 409 (`current.reason` = `not_draft`, `digest_mismatch`, `family_grown` or `paper_record`)
/// otherwise. Never unlocks live, changes limits or sends an order. No idempotency key: use
/// [`approve_idem`].
pub async fn approve(
    pool: &PgPool,
    tenant: TenantId,
    user: UserId,
    id: Uuid,
    input: ApproveCalibrationInput,
    min_paper_trades: u32,
    now: DateTime<Utc>,
) -> Result<CalibrationView, StorageError> {
    approve_idem(pool, tenant, user, id, input, min_paper_trades, None, now).await
}

/// [`approve`] with the request's `Idempotency-Key` (scope [`APPROVE_SCOPE`]).
#[allow(clippy::too_many_arguments)]
pub async fn approve_idem(
    pool: &PgPool,
    tenant: TenantId,
    user: UserId,
    id: Uuid,
    input: ApproveCalibrationInput,
    min_paper_trades: u32,
    idempotency_key: Option<String>,
    now: DateTime<Utc>,
) -> Result<CalibrationView, StorageError> {
    let note = check_note(input.note.as_deref())?;
    let idem = idempotency_key.map(|k| {
        let hash = crate::idempotency::request_hash(&json!({
            "calibration_id": id, "confirm": input.confirm, "digest": input.digest, "note": note,
        }));
        (APPROVE_SCOPE, k, hash)
    });
    let (confirm, reviewed) = (input.confirm.clone(), input.digest.clone());
    write(pool, tenant, user, id, idem, now, move |tx| {
        let (confirm, reviewed, note) = (confirm.clone(), reviewed.clone(), note.clone());
        async move {
            let j = load_joined(tx, id)
                .await?
                .ok_or_else(|| api(ErrorCode::NotFound, "Calibration not found."))?;
            let phrase = format!("{APPROVE_PREFIX}{}", j.row.label);
            if confirm != phrase {
                return Err(api(
                    ErrorCode::Validation,
                    format!("Type {phrase} to approve this calibration."),
                ));
            }
            if reviewed.trim().is_empty() {
                return Err(api(
                    ErrorCode::Validation,
                    "Send the digest of the calibration you reviewed.",
                ));
            }
            // Overnight-paper design 10: a daily calibration of an overnight version scores paper
            // runs only; live approval is refused (the version itself is never live).
            if j.overnight {
                let gate = GateCode::OvernightNotPaper;
                return Err(StorageError::Api(ApiError {
                    gate: Some(gate),
                    ..ApiError::new(ErrorCode::Forbidden, gate.message(None, None))
                }));
            }
            let status = j.status(now);
            if status != CalibrationStatus::Draft {
                return Err(conflict(
                    REASON_NOT_DRAFT,
                    format!(
                        "Only a draft calibration can be approved (this one is {}).",
                        status.as_str()
                    ),
                ));
            }
            if reviewed != j.row.digest {
                return Err(conflict(
                    REASON_DIGEST_MISMATCH,
                    "This calibration is not the one you reviewed. Review it again before approving.",
                ));
            }
            let family = family_for(tx, j.row.evaluation_from, j.row.evaluation_to, &[], now).await?;
            if i64::from(j.row.family_size) < i64::from(family) {
                return Err(conflict(
                    REASON_FAMILY_GROWN,
                    format!(
                        "This calibration was corrected for {} candidate lineages; {family} now hold one for the same data. Recalibrate before approving.",
                        j.row.family_size
                    ),
                ));
            }
            let trades = crate::calibration_monitor::paper_record(tx, id).await?;
            let r = &j.row;
            let verdict = match (r.lower_bound, r.es95, r.stdev) {
                (Some(lb), Some(es), Some(sd)) => {
                    crate::calibration_monitor::verdict(&trades, lb, es, sd).map(|v| v.0)
                }
                _ => Some("no_statistics"),
            };
            let have = trades.len() as u64;
            // Review #6: any nonzero requirement is at least the powered minimum; 0 (no record
            // required) is unchanged and never reachable from the API, whose floor is 40.
            let required = match min_paper_trades {
                0 => 0,
                m => m.max(crate::calibration_monitor::MIN_POWER_TRADES as u32),
            };
            if have < u64::from(required) {
                return Err(conflict(
                    REASON_PAPER_RECORD,
                    format!(
                        "This calibration has {have} closed paper trades; {required} are required before live approval."
                    ),
                ));
            }
            if let Some(code) = verdict {
                return Err(conflict(
                    REASON_PAPER_RECORD,
                    format!("The paper record of this calibration fails the monitor ({code})."),
                ));
            }
            if required > 0 {
                let mut record = Vec::with_capacity(trades.len());
                for t in &trades {
                    // the final receipt only: a draft revision may not carry all model cost yet
                    let receipt: Option<serde_json::Value> = sqlx::query_scalar(
                        "SELECT body FROM desk.receipt_revision
                          WHERE tenant_id = desk.current_tenant() AND run_id = $1
                            AND status = 'final'
                          ORDER BY revision DESC LIMIT 1",
                    )
                    .bind(t.run_id.as_uuid())
                    .fetch_optional(&mut **tx)
                    .await?;
                    let Some(cost) = receipt
                        .as_ref()
                        .and_then(crate::calibration_monitor::receipt_overhead)
                    else {
                        return Err(conflict(
                            REASON_PAPER_RECORD,
                            format!(
                                "Paper run {} has no readable receipt, so its model and allocated cost is unknown.",
                                t.run_id
                            ),
                        ));
                    };
                    // model cost is per run, not per notional: deliberately not rescaled
                    record.push((t.x, t.x - cost));
                }
                let ev_net = r.ev_net.ok_or_else(|| {
                    conflict(
                        REASON_PAPER_RECORD,
                        "This calibration has no ev_net to test its paper record against.",
                    )
                })?;
                crate::calibration_monitor::paper_power(&record, ev_net)
                    .map_err(|m| conflict(REASON_PAPER_RECORD, m))?;
            }
            let since = now - chrono::Duration::days(SUSPENSION_COOLDOWN_DAYS);
            if crate::calibration_monitor::lineage_suspended_since(
                tx,
                &r.symbol,
                &r.strategy_version_id,
                since,
            )
            .await?
            {
                return Err(conflict(
                    REASON_PAPER_RECORD,
                    format!(
                        "A calibration of this lineage was suspended in the last {SUSPENSION_COOLDOWN_DAYS} days."
                    ),
                ));
            }
            insert_event(
                tx,
                NewEvent {
                    id,
                    action: "approve_live",
                    actor: Some(user),
                    reason: None,
                    detail: json!({ "digest": r.digest, "paper_trades": have }),
                    note: note.as_deref(),
                    now,
                },
            )
            .await?;
            crate::activity::log(
                tx,
                tenant,
                "Live",
                &format!("Calibration {} approved for live entries", r.label),
                now,
                Some(Environment::Live),
            )
            .await
        }
        .boxed()
    })
    .await
}

/// Revokes a calibration (one request, no phrase). Revoking a revoked calibration records
/// nothing. No idempotency key: use [`revoke_idem`].
pub async fn revoke(
    pool: &PgPool,
    tenant: TenantId,
    user: UserId,
    id: Uuid,
    note: Option<String>,
    now: DateTime<Utc>,
) -> Result<CalibrationView, StorageError> {
    revoke_idem(pool, tenant, user, id, note, None, now).await
}

/// [`revoke`] with the request's `Idempotency-Key` (scope [`REVOKE_SCOPE`]).
pub async fn revoke_idem(
    pool: &PgPool,
    tenant: TenantId,
    user: UserId,
    id: Uuid,
    note: Option<String>,
    idempotency_key: Option<String>,
    now: DateTime<Utc>,
) -> Result<CalibrationView, StorageError> {
    let note = check_note(note.as_deref())?;
    let idem = idempotency_key.map(|k| {
        let hash = crate::idempotency::request_hash(&json!({ "calibration_id": id, "note": note }));
        (REVOKE_SCOPE, k, hash)
    });
    write(pool, tenant, user, id, idem, now, move |tx| {
        let note = note.clone();
        async move {
            let j = load_joined(tx, id)
                .await?
                .ok_or_else(|| api(ErrorCode::NotFound, "Calibration not found."))?;
            if j.latest_action.as_deref() == Some("revoke") {
                return Ok(());
            }
            insert_event(
                tx,
                NewEvent {
                    id,
                    action: "revoke",
                    actor: Some(user),
                    reason: None,
                    detail: json!({}),
                    note: note.as_deref(),
                    now,
                },
            )
            .await?;
            // Only a calibration that was approved for live is a Live matter; revoking a paper
            // draft is a Risk entry with no environment (like a suspension).
            let (kind, env) = if j.latest_action.as_deref() == Some("approve_live") {
                ("Live", Some(Environment::Live))
            } else {
                ("Risk", None)
            };
            crate::activity::log(
                tx,
                tenant,
                kind,
                &format!("Calibration {} revoked", j.row.label),
                now,
                env,
            )
            .await
        }
        .boxed()
    })
    .await
}

fn suspension_text(reason_code: &str) -> &'static str {
    match reason_code {
        "loss_streak" => "three tail-sized losses in a row",
        "below_lower_bound" => "realized trades fell below its lower bound",
        "drawdown" => "realized losses reached three times its tail loss",
        _ => "a monitor test tripped",
    }
}

/// False when the calibration is already suspended or revoked.
pub async fn suspend(
    tx: &mut Tx<'_>,
    id: Uuid,
    reason_code: &str,
    detail: serde_json::Value,
) -> Result<bool, StorageError> {
    let Some(j) = load_joined(tx, id).await? else {
        return Err(api(ErrorCode::NotFound, "Calibration not found."));
    };
    if matches!(j.latest_action.as_deref(), Some("suspend" | "revoke")) {
        return Ok(false);
    }
    let (tenant, now): (Uuid, DateTime<Utc>) =
        sqlx::query_as("SELECT desk.current_tenant(), now()")
            .fetch_one(&mut **tx)
            .await?;
    insert_event(
        tx,
        NewEvent {
            id,
            action: "suspend",
            actor: None,
            reason: Some(reason_code),
            detail,
            note: None,
            now,
        },
    )
    .await?;
    crate::activity::log(
        tx,
        TenantId::from_uuid(tenant),
        "Risk",
        &format!(
            "Calibration {} suspended: {}",
            j.row.label,
            suspension_text(reason_code)
        ),
        now,
        None,
    )
    .await?;
    Ok(true)
}

/// `ON CONFLICT DO NOTHING`; returns the rows stored.
pub async fn record_bars(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    bars: &[MarketBar],
) -> Result<u64, StorageError> {
    let mut stored = 0;
    for chunk in bars.chunks(1000) {
        let symbols: Vec<&str> = chunk.iter().map(|b| b.symbol.as_str()).collect();
        let feeds: Vec<&str> = chunk.iter().map(|b| b.feed.as_str()).collect();
        let ts: Vec<DateTime<Utc>> = chunk.iter().map(|b| b.start).collect();
        let col = |f: fn(&MarketBar) -> Decimal| -> Vec<Decimal> { chunk.iter().map(f).collect() };
        let counts: Vec<Option<i64>> = chunk.iter().map(|b| b.trade_count).collect();
        let vwaps: Vec<Option<Decimal>> = chunk.iter().map(|b| b.vwap).collect();
        let received: Vec<DateTime<Utc>> = chunk.iter().map(|b| b.received_at).collect();
        stored += sqlx::query(
            "INSERT INTO desk.calibration_bar (tenant_id, connection_id, symbol, feed, venue_ts,
                open, high, low, close, volume, trade_count, vwap, received_at)
             SELECT desk.current_tenant(), $1, * FROM UNNEST($2::text[], $3::text[],
                $4::timestamptz[], $5::numeric[], $6::numeric[], $7::numeric[], $8::numeric[],
                $9::numeric[], $10::bigint[], $11::numeric[], $12::timestamptz[])
             ON CONFLICT DO NOTHING",
        )
        .bind(connection.as_uuid())
        .bind(&symbols)
        .bind(&feeds)
        .bind(&ts)
        .bind(col(|b| b.open))
        .bind(col(|b| b.high))
        .bind(col(|b| b.low))
        .bind(col(|b| b.close))
        .bind(col(|b| b.volume))
        .bind(&counts)
        .bind(&vwaps)
        .bind(&received)
        .execute(&mut **tx)
        .await?
        .rows_affected();
    }
    Ok(stored)
}

/// Stored one-minute bars of `symbol` in `[from, to)`, oldest first.
pub async fn bars_between(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    symbol: &str,
    feed: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<Vec<MarketBar>, StorageError> {
    type BarRow = (
        String,
        DateTime<Utc>,
        Decimal,
        Decimal,
        Decimal,
        Decimal,
        Decimal,
        Option<i64>,
        Option<Decimal>,
        DateTime<Utc>,
        String,
    );
    let rows: Vec<BarRow> = sqlx::query_as(
        "SELECT symbol, venue_ts, open, high, low, close, volume, trade_count, vwap, received_at,
                feed
           FROM desk.calibration_bar
          WHERE tenant_id = desk.current_tenant() AND connection_id = $1 AND symbol = $2
            AND feed = $3 AND venue_ts >= $4 AND venue_ts < $5
          ORDER BY venue_ts",
    )
    .bind(connection.as_uuid())
    .bind(symbol)
    .bind(feed)
    .bind(from)
    .bind(to)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| MarketBar {
            symbol: r.0,
            start: r.1,
            open: r.2,
            high: r.3,
            low: r.4,
            close: r.5,
            volume: r.6,
            trade_count: r.7,
            vwap: r.8,
            received_at: r.9,
            feed: r.10,
        })
        .collect())
}

/// The median stored half-spread in basis points and the quote count it rests on.
/// Executable quotes only; `[from, to)`; the lower median (`percentile_disc`), so no float.
pub async fn median_half_spread_bp(
    tx: &mut Tx<'_>,
    connection: ConnectionId,
    symbol: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<Option<(Decimal, i64)>, StorageError> {
    let (median, n): (Option<Decimal>, i64) = sqlx::query_as(
        "SELECT percentile_disc(0.5) WITHIN GROUP (ORDER BY hs), count(*)
           FROM (SELECT (ask - bid) / (ask + bid) * 10000 AS hs
                   FROM desk.market_observation
                  WHERE tenant_id = desk.current_tenant() AND connection_id = $1
                    AND symbol = $2 AND kind = 'quote' AND executable
                    AND venue_ts >= $3 AND venue_ts < $4) q",
    )
    .bind(connection.as_uuid())
    .bind(symbol)
    .bind(from)
    .bind(to)
    .fetch_one(&mut **tx)
    .await?;
    Ok(median.map(|m| (m, n)))
}
