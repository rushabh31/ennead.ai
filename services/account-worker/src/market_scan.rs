//! Deterministic Market scan (calibration design section 8, package I; this file is I's).
//!
//! Nothing starts a Market run without a person today (M1), and a backtest enters at every signal
//! bar while a run evaluates the signal only at the minute it starts (M2). This scan closes both:
//! after an ingest poll that stored a new closed bar, it evaluates, for the connection's account,
//! every active unpaused `AutoPaper` mandate (and, real desk 7.5 D3, every `review` mandate that
//! follows the shortlist) without a working order or position, symbol by
//! symbol in sorted order, keyed per mandate, symbol and bar. It involves no model and no text.
//!
//! Inert unless `DESK_MARKET_SCAN` is `paper` or `paper+live` (default off; anything unreadable is
//! off). `paper+live` is its own operator setting, separate from `DESK_LIVE_TRADING`: a live
//! mandate is scanned only when the setting is `paper+live` AND the worker's operator flag is on.
//! The scan adds no live path: a started run still goes through the live gate at submission, T1
//! and send, which all fail closed.
//!
//! The dry [`ScanPort::verdict`] runs first and only a run that would select a pair is started
//! (`trigger = "scan"`, `StoredOrNone` scoring, idempotency key
//! `scan:{mandate_id}:{symbol}:{session_date}:{bar}`). A "no" is archived in
//! `desk.selection_funnel` (S1) with its per-pair codes, but only when the outcome changed since
//! the last row of that mandate, symbol and day, so an idle minute normally writes nothing.
use crate::ingest::IngestConfig;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use domain::enums::{Authority, Environment};
use domain::ids::{AccountId, ConnectionId, MandateId, TenantId};
use sqlx::PgPool;
use std::path::PathBuf;
use std::sync::Arc;
use storage::funnel::{self, FunnelRow};
use storage::market_data as md;
use storage::market_runs::{self, MarketRunStart, ScanVerdict, StartMarketRunInput};
use storage::scoring::{ScoringSource, StoredOrNone};
use storage::{research, tx, StorageError};

/// The operator setting `DESK_MARKET_SCAN`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanMode {
    /// Default. The scan does nothing.
    Off,
    /// Paper mandates only.
    Paper,
    /// Paper mandates, and live mandates when the worker's `DESK_LIVE_TRADING` flag is also on.
    PaperLive,
}

impl ScanMode {
    /// Exactly `paper` or `paper+live` turn the scan on; anything else (unset, empty, a typo) is
    /// off: failing closed.
    pub fn parse(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some("paper") => Self::Paper,
            Some("paper+live") => Self::PaperLive,
            _ => Self::Off,
        }
    }

    pub fn from_env() -> Self {
        Self::parse(std::env::var("DESK_MARKET_SCAN").ok().as_deref())
    }

    /// Whether a mandate of `environment` is scanned. A live mandate needs `paper+live` and the
    /// operator flag; neither alone is enough.
    pub fn scans(self, environment: Environment, live_trading: bool) -> bool {
        match (self, environment) {
            (Self::Off, _) => false,
            (_, Environment::Paper) => true,
            (Self::PaperLive, Environment::Live) => live_trading,
            (Self::Paper, Environment::Live) => false,
        }
    }
}

/// The two storage calls the scan makes; a seam so the scan's own rules are testable without a
/// calibration.
#[async_trait]
pub trait ScanPort: Send + Sync {
    /// Read-only: would a Market run of (mandate, symbol) at `now` select a pair?
    async fn would_qualify(
        &self,
        tenant: TenantId,
        mandate: MandateId,
        symbol: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, StorageError>;

    async fn start(
        &self,
        tenant: TenantId,
        input: StartMarketRunInput,
        now: DateTime<Utc>,
    ) -> Result<MarketRunStart, StorageError>;

    /// The verdict with its per-pair codes (S1). Default: `would_qualify` with no codes.
    async fn verdict(
        &self,
        tenant: TenantId,
        mandate: MandateId,
        symbol: &str,
        now: DateTime<Utc>,
    ) -> Result<ScanVerdict, StorageError> {
        Ok(ScanVerdict {
            qualified: self.would_qualify(tenant, mandate, symbol, now).await?,
            reason_code: None,
            pairs: Vec::new(),
            inputs: serde_json::json!({}),
        })
    }

    /// Archives a scan "no" in its own short transaction; `false`: unchanged since the last row.
    /// Default: writes nothing.
    async fn archive(&self, _tenant: TenantId, _row: &FunnelRow) -> Result<bool, StorageError> {
        Ok(false)
    }
}

/// Production port: C2's `would_qualify` and `start_market_run`.
pub struct StoragePort {
    pub pool: PgPool,
    pub strategies_dir: PathBuf,
    pub live_trading: bool,
    pub scoring: Arc<dyn ScoringSource>,
    /// The connection and data client that read corporate actions before an overnight paper
    /// start (overnight-paper design 8). `None`: an overnight start is refused (fail closed).
    pub corporate_actions: Option<(ConnectionId, Arc<brokers::alpaca_data::AlpacaDataClient>)>,
}

impl StoragePort {
    pub fn new(pool: PgPool, strategies_dir: PathBuf, live_trading: bool) -> Self {
        Self {
            pool,
            strategies_dir,
            live_trading,
            scoring: Arc::new(StoredOrNone),
            corporate_actions: None,
        }
    }
}

/// Calendar days a corporate-action read reaches past today: the longest hold (10 sessions,
/// ON-3) plus one, with weekend and holiday margin.
pub const CORPORATE_ACTION_DAYS: i64 = 16;

impl StoragePort {
    /// Overnight-paper design 8: before a paper run of a mandate that pins an overnight version
    /// starts, the symbol's corporate actions are read through today + [`CORPORATE_ACTION_DAYS`]
    /// (New York date), so the entry gate has a fresh read. No client or a failed read starts
    /// nothing (gate `CORPORATE_ACTION`). Other mandates read nothing. The Alpaca
    /// corporate-actions path was never exercised against the real service.
    async fn read_corporate_actions(
        &self,
        tenant: TenantId,
        input: &StartMarketRunInput,
        now: DateTime<Utc>,
    ) -> Result<(), StorageError> {
        let state = {
            let mut t = tx::scoped_read(&self.pool, tenant).await?;
            research::mandate_state(&mut t, input.mandate_id, None, None).await?
        };
        if state.environment != Environment::Paper {
            return Ok(());
        }
        let manifests = overnight_manifests(&self.strategies_dir).unwrap_or_default();
        // `strategies`: the widened paper list, so an unpinned overnight version gets its read too.
        let overnight = state.strategies.iter().any(|id| {
            manifests
                .iter()
                .any(|m| &m.strategy_version_id == id && m.session_rules.hold_overnight)
        });
        if !overnight {
            return Ok(());
        }
        let refused = |why: String| {
            tracing::warn!(mandate = %input.mandate_id, symbol = %input.symbol, %why,
                "overnight start refused: corporate actions not read");
            StorageError::Api(domain::error::ApiError::policy(
                domain::enums::GateCode::CorporateAction,
                format!(
                    "Corporate actions for {} could not be read: {why}",
                    input.symbol
                ),
            ))
        };
        let Some((connection, data)) = &self.corporate_actions else {
            return Err(refused("no market data client".into()));
        };
        let today = now
            .with_timezone(&domain::live::us_eastern_offset(now.date_naive()))
            .date_naive();
        let through = today + chrono::Duration::days(CORPORATE_ACTION_DAYS);
        crate::corporate_actions::read_once(
            &self.pool,
            data,
            tenant,
            *connection,
            std::slice::from_ref(&input.symbol),
            now,
            through,
        )
        .await
        .map_err(|e| refused(e.to_string()))?;
        Ok(())
    }
}

#[async_trait]
impl ScanPort for StoragePort {
    async fn would_qualify(
        &self,
        tenant: TenantId,
        mandate: MandateId,
        symbol: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, StorageError> {
        Ok(self.verdict(tenant, mandate, symbol, now).await?.qualified)
    }

    async fn verdict(
        &self,
        tenant: TenantId,
        mandate: MandateId,
        symbol: &str,
        now: DateTime<Utc>,
    ) -> Result<ScanVerdict, StorageError> {
        // Overnight-paper design 10: the scan never starts an overnight run for a live account.
        let state = {
            let mut t = tx::scoped_read(&self.pool, tenant).await?;
            research::mandate_state(&mut t, mandate, None, None).await?
        };
        if state.environment != Environment::Paper {
            let manifests = overnight_manifests(&self.strategies_dir);
            if live_overnight_refused(
                state.environment,
                &state.pinned_strategies,
                manifests.as_deref(),
            ) {
                tracing::warn!(%mandate, "scan refused: a live mandate allows an overnight version");
                return Ok(ScanVerdict {
                    qualified: false,
                    reason_code: Some("OVERNIGHT_NOT_PAPER".into()),
                    pairs: Vec::new(),
                    inputs: serde_json::json!({}),
                });
            }
        }
        market_runs::evaluate_for_scan(
            &self.pool,
            tenant,
            mandate,
            symbol,
            &self.strategies_dir,
            now,
        )
        .await
    }

    async fn archive(&self, tenant: TenantId, row: &FunnelRow) -> Result<bool, StorageError> {
        let mut t = tx::scoped(&self.pool, tenant).await?;
        let wrote = funnel::archive(&mut t, row).await?;
        t.commit().await?;
        Ok(wrote)
    }

    async fn start(
        &self,
        tenant: TenantId,
        input: StartMarketRunInput,
        now: DateTime<Utc>,
    ) -> Result<MarketRunStart, StorageError> {
        self.read_corporate_actions(tenant, &input, now).await?;
        market_runs::start_market_run(
            &self.pool,
            tenant,
            input,
            &self.strategies_dir,
            self.scoring.clone(),
            now,
            self.live_trading,
        )
        .await
    }
}

/// Every manifest on disk (fixture and Market versions); `None` when they cannot be read.
fn overnight_manifests(dir: &std::path::Path) -> Option<Vec<strategy::StrategyManifest>> {
    let mut all = strategy::load_manifests(dir).ok()?;
    all.extend(strategy::manifest::load_manifests_for(dir, domain::live::RunSource::Market).ok()?);
    Some(all)
}

/// Overnight-paper design 10: whether a mandate of `environment` that pins `pinned` (widened to
/// the Market versions it allows) is refused by the scan. Only a mandate that is not paper is;
/// a version with `session_rules.hold_overnight`, an unknown version or unreadable manifests
/// (`None`) refuse it (fail closed). Pure.
pub fn live_overnight_refused(
    environment: Environment,
    pinned: &[String],
    manifests: Option<&[strategy::StrategyManifest]>,
) -> bool {
    environment != Environment::Paper
        && domain::policy::market_strategies_for(pinned)
            .iter()
            .any(|id| {
                manifests
                    .and_then(|all| all.iter().find(|m| &m.strategy_version_id == id))
                    .is_none_or(|m| m.session_rules.hold_overnight)
            })
}

/// What one scan did, for tests and logs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanReport {
    /// (mandate, symbol) pairs that were asked `would_qualify`.
    pub evaluated: u32,
    /// The idempotency keys of runs that were started.
    pub started: Vec<String>,
    /// Mandates skipped (not AutoPaper, outstanding, live without the settings, ...).
    pub skipped_mandates: u32,
    /// Starts that failed; the scan carries on with the next mandate.
    pub errors: Vec<String>,
    /// Scan "no" rows written to the selection funnel (S1).
    pub archived: u32,
}

/// One (mandate, symbol) to evaluate at the newest closed bar.
struct Candidate {
    mandate: MandateId,
    symbol: String,
    key: String,
    account: AccountId,
    environment: Environment,
    session_date: chrono::NaiveDate,
    /// The newest closed bar, minutes after the open.
    bar: i32,
}

/// Called by the ingest loop after a poll that stored at least one new closed bar for the
/// connection. Reads `DESK_MARKET_SCAN`, `DESK_LIVE_TRADING` and `DESK_STRATEGIES_DIR`; with the
/// scan off it returns before touching the database.
pub async fn after_poll(
    pool: &PgPool,
    cfg: &IngestConfig,
    now: DateTime<Utc>,
) -> anyhow::Result<()> {
    let mode = ScanMode::from_env();
    if mode == ScanMode::Off {
        return Ok(());
    }
    let live_trading = std::env::var("DESK_LIVE_TRADING").as_deref() == Ok("enabled");
    let strategies_dir = std::env::var("DESK_STRATEGIES_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("strategies"));
    let mut port = StoragePort::new(pool.clone(), strategies_dir, live_trading);
    port.corporate_actions = cfg.discovery.data.clone().map(|d| (cfg.connection, d));
    let report = scan(
        pool,
        cfg.tenant,
        cfg.connection,
        mode,
        live_trading,
        &port,
        now,
    )
    .await?;
    for key in &report.started {
        tracing::info!(key, "market scan started a run");
    }
    for error in &report.errors {
        tracing::warn!(%error, "market scan start failed");
    }
    Ok(())
}

/// The scan itself. At most one start per mandate per bar; symbols in sorted order; the next
/// symbol is tried only if the first start abstained.
pub async fn scan(
    pool: &PgPool,
    tenant: TenantId,
    connection: ConnectionId,
    mode: ScanMode,
    live_trading: bool,
    port: &dyn ScanPort,
    now: DateTime<Utc>,
) -> Result<ScanReport, StorageError> {
    let mut report = ScanReport::default();
    if mode == ScanMode::Off {
        return Ok(report);
    }
    let plan = plan(
        pool,
        tenant,
        connection,
        mode,
        live_trading,
        now,
        &mut report,
    )
    .await?;
    for (_, candidates) in plan {
        for c in candidates {
            report.evaluated += 1;
            let verdict = match port.verdict(tenant, c.mandate, &c.symbol, now).await {
                Ok(v) => v,
                Err(e) => {
                    report.errors.push(format!("{}: {e}", c.key));
                    continue;
                }
            };
            if !verdict.qualified {
                // A started run writes its own row (inside its start); a "no" is written here.
                let row = FunnelRow {
                    mandate_id: c.mandate,
                    account_id: c.account,
                    environment: c.environment,
                    symbol: c.symbol.clone(),
                    session_date: c.session_date,
                    bar: c.bar,
                    scan_key: c.key.clone(),
                    qualified: false,
                    codes_digest: funnel::codes_digest(
                        &verdict.pairs,
                        false,
                        verdict.reason_code.as_deref(),
                    ),
                    reason_code: verdict.reason_code,
                    pairs: serde_json::json!(verdict.pairs),
                    inputs: verdict.inputs,
                    run_id: None,
                    as_of: now,
                };
                match port.archive(tenant, &row).await {
                    Ok(true) => report.archived += 1,
                    Ok(false) => {}
                    // The archive is a record, never a gate: the scan carries on.
                    Err(e) => report.errors.push(format!("{} (funnel): {e}", c.key)),
                }
                continue;
            }
            let input = StartMarketRunInput {
                mandate_id: c.mandate,
                symbol: c.symbol.clone(),
                trigger: "scan".into(),
                idempotency_key: c.key.clone(),
            };
            match port.start(tenant, input, now).await {
                Ok(out) if out.decision_id.is_some() => {
                    report.started.push(c.key);
                    break;
                }
                // Abstained (or a repeat of the same bar): try the next symbol.
                Ok(_) => {}
                Err(e) => {
                    report.errors.push(format!("{}: {e}", c.key));
                    break;
                }
            }
        }
    }
    Ok(report)
}

/// Read-only: the scannable mandates of the connection's account and, per mandate, the symbols
/// (sorted) that are in the universe of this connection, inside the open session and have a
/// stored closed bar, each with its per-bar key.
async fn plan(
    pool: &PgPool,
    tenant: TenantId,
    connection: ConnectionId,
    mode: ScanMode,
    live_trading: bool,
    now: DateTime<Utc>,
    report: &mut ScanReport,
) -> Result<Vec<(MandateId, Vec<Candidate>)>, StorageError> {
    let mut t = tx::scoped_read(pool, tenant).await?;
    let mandates = storage::scan::scannable_mandates(&mut t, connection).await?;
    let mut out = Vec::new();
    for mandate in mandates {
        // A run still in flight (even before its first order) blocks a new one.
        if storage::scan::has_open_run(&mut t, mandate).await? {
            report.skipped_mandates += 1;
            continue;
        }
        let state = research::mandate_state(&mut t, mandate, None, None).await?;
        // Real desk 7.5 (D3): a `review` mandate that follows the shortlist is scanned too; its
        // run is an ordinary approval-required proposal. `research_only` is never scanned.
        let review = state.authority == Authority::Review
            && storage::discovery::follows(&mut t, mandate).await?;
        if !(state.authority == Authority::AutoPaper || review)
            || state.paused
            || state.account_paused
            || state.outstanding_order
            || !mode.scans(state.environment, live_trading)
        {
            report.skipped_mandates += 1;
            continue;
        }
        // Sorted, unique: `allowed_symbols` plus a followed shortlist, excludes removed (5.6).
        let symbols = storage::discovery::mandate_symbols(&mut t, mandate, now).await?;
        let mut candidates = Vec::new();
        for symbol in symbols {
            // Only symbols of this connection's own universe.
            let Some((conn, _)) = md::symbol_connection(&mut t, state.account_id, &symbol).await?
            else {
                continue;
            };
            if conn != connection {
                continue;
            }
            let market::session::SessionState::Open { session } =
                md::session_state(&mut t, state.account_id, &symbol, now).await?
            else {
                continue;
            };
            let Some(bar) = md::latest_bar_at_or_before(&mut t, connection, &symbol, now).await?
            else {
                continue;
            };
            if bar.start < session.open_at {
                continue;
            }
            let index = (bar.start - session.open_at).num_minutes().clamp(0, 389);
            let date = session.date.to_string();
            let key = if review {
                let key = scan_review_key(mandate, &symbol, &date);
                if storage::scan::key_taken(&mut t, &key).await? {
                    continue;
                }
                // Only abstained runs hold the day key: this bar retries under its own key.
                if storage::scan::key_used(&mut t, &key).await? {
                    format!("{key}:{index}")
                } else {
                    key
                }
            } else {
                scan_key(mandate, &symbol, &date, index)
            };
            candidates.push(Candidate {
                key,
                mandate,
                symbol,
                account: state.account_id,
                environment: state.environment,
                session_date: session.date,
                bar: index as i32,
            });
        }
        if !candidates.is_empty() {
            out.push((mandate, candidates));
        }
    }
    drop(t);
    Ok(out)
}

/// `scan:{mandate_id}:{symbol}:{session_date}:{bar}`: a repeated poll of the same bar is the same
/// request.
pub fn scan_key(mandate: MandateId, symbol: &str, session_date: &str, bar: i64) -> String {
    format!("scan:{}:{symbol}:{session_date}:{bar}", mandate.as_uuid())
}

/// `scan-review:{mandate_id}:{symbol}:{session_date}`: at most one scan-started proposal per
/// review mandate, symbol and day (real desk 7.5); a retry after an abstained run appends `:{bar}`.
pub fn scan_review_key(mandate: MandateId, symbol: &str, session_date: &str) -> String {
    format!("scan-review:{}:{symbol}:{session_date}", mandate.as_uuid())
}
