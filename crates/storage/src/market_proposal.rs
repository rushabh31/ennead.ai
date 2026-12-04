//! Owner: BE-MARKET. The terms of a Market run's proposal: one real symbol, priced from the run's
//! own snapshot of ingested data, with exits resolved from the strategy's `relative_exit`.
//!
//! A Market run's proposal is built by the server at run start (`market_runs`) and checked again
//! when it is submitted, admitted (T1) or read, always from the same stored facts: the run's
//! `run.created` snapshot (RLS-scoped trace payload) and the current mandate. Nothing here reads a
//! fixture session or invents a number:
//!
//! - Selection: the pair the run's scoring source qualified at start (highest score, then the
//!   version id), recorded in the snapshot by the server. The production source is `StoredOrNone`:
//!   the tenant's stored, usable calibrations score the run (pinned in the snapshot, re-checked
//!   in T1); with none, nothing qualifies and no proposal exists.
//! - Entry limit: the latest ask of the snapshot (a marketable limit; the manifests define no other
//!   entry rule). An ask off the 2 dp grid is refused, never re-rounded.
//! - Exits: `execution::resolve_exit_policy` at the intended limit price, first with one share to
//!   get the stop (sizing needs it), then with the sized quantity for the scale-out quantity. The
//!   time stop is clamped to the session close bar, so an intraday policy never holds overnight.
//! - Sizing: the same `risk::size_long` and gates as fixture runs (`research::assess_sized`), on the
//!   current mandate (bounded by the saved live limits on a live account).
//! - Modelled inputs (documented, deterministic, no calibration): the liquidity cap is
//!   `floor(last closed bar volume * policy.max_participation_pct / 100)`, capped at the manifest
//!   capacity; the exposure cap is `floor(min(capital * policy.max_issuer_concentration_pct / 100,
//!   sector room) / limit)`, the sector room being `risk::sector::sector_cap(capital)` less the
//!   account's other exposure in the sector (D10 (a); `SYN:` fixture instruments exempt); the stress exit is one more stop distance below the stop (an overnight run: the lower
//!   of that and `limit * (1 - g)`, and the size is capped by the gap loss, design 7); the expected entry price is
//!   the limit; four venue executions are assumed (two entry fills, scale-out, exit), as in the
//!   fixture sessions; no model cost is reserved (the Market start invokes no model role).
use crate::research::{self, Assessment, MandateState};
use crate::tx::Tx;
use crate::StorageError;
use chrono::{DateTime, Duration, Utc};
use domain::enums::{Environment, RunVariant};
use domain::ids::{AccountId, MandateId, RunId};
use domain::money::Currency;
use domain::proposal::{ExitPolicy, Proposal, RunnerUp};
use execution::{resolve_exit_policy, EntryFill};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use strategy::{StrategyManifest, StrategyManifestLite};
use uuid::Uuid;

/// How long a Market decision stays valid after it was made (wall clock, plan §0.3: checked in T1
/// against the same wall clock).
pub const DECISION_TTL_SECS: i64 = 60;

/// US equities above $1 trade in whole cents.
pub fn tick() -> Decimal {
    Decimal::new(1, 2)
}

/// Assumed venue executions of one trade (two entry fills, the scale-out, the exit).
const EXPECTED_EXECUTIONS: i64 = 4;

/// The pair the run's scoring source qualified at start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selected {
    pub strategy_version: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub score_bp: Decimal,
    #[serde(default)]
    pub runner_up: Option<RunnerUp>,
}

/// The facts a Market proposal is priced from, stored in the run's snapshot (`terms`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketTerms {
    pub symbol: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub bid: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub ask: Decimal,
    pub quote_venue_ts: DateTime<Utc>,
    /// When the run saw the data (the decision time).
    pub as_of: DateTime<Utc>,
    /// Volume of the last closed bar, if any.
    #[serde(default)]
    pub last_volume: Option<i64>,
    /// Session minute of `as_of` (bar index 0..389).
    pub entry_bar: u32,
    /// Last bar of the regular session.
    pub session_close_bar: u32,
    pub selected: Option<Selected>,
    /// Overnight-paper design 3/4: the selected version's time stop in sessions when it holds
    /// overnight (paper only). Absent, and not serialised, for every intraday run, so existing
    /// snapshot digests keep their bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold_sessions: Option<u32>,
    /// Overnight-paper design 7: the symbol's gap `g` (`risk::gap::gap_fraction`) read from its
    /// stored daily bars at start. Absent for intraday, and for an overnight run whose gap could
    /// not be measured (its proposal is then unpriced, `feature_unavailable:gap_stress`).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub gap: Option<Decimal>,
    /// Firm review #9: the selected version's volatility stop offset (bp, negative) from the
    /// stored daily bars at start. Absent, and not serialised, for a version with a fixed stop.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub atr_stop_bp: Option<Decimal>,
}

impl MarketTerms {
    pub fn mid(&self) -> Option<Decimal> {
        self.bid
            .checked_add(self.ask)
            .and_then(|s| s.checked_div(Decimal::TWO))
    }

    /// Age of the quote when the run saw it.
    pub fn quote_age_ms(&self) -> i64 {
        (self.as_of - self.quote_venue_ts).num_milliseconds().max(0)
    }

    pub fn expires_at(&self) -> DateTime<Utc> {
        self.as_of + Duration::seconds(DECISION_TTL_SECS)
    }
}

/// A Market run's snapshot as stored in its `run.created` event.
#[derive(Debug, Clone)]
pub struct MarketSnapshot {
    pub snapshot_id: String,
    pub digest: String,
    pub evidence_refs: Vec<String>,
    pub terms: MarketTerms,
    /// D10 (a): the account's open plus pending notional in the symbol's sector, other runs
    /// only, read now in the caller's transaction (not stored in the snapshot).
    pub sector_held: Decimal,
}

pub fn snapshot_id(run: RunId) -> String {
    format!("market:{run}")
}

/// The snapshot of a Market run, from its own (RLS-scoped) trace.
pub(crate) async fn snapshot(tx: &mut Tx<'_>, run: RunId) -> Result<MarketSnapshot, StorageError> {
    let payload: Option<Value> = sqlx::query_scalar(
        "SELECT payload -> 'snapshot' FROM desk.trace_event
          WHERE tenant_id = desk.current_tenant() AND run_id = $1 AND event_type = 'run.created'
          ORDER BY seq LIMIT 1",
    )
    .bind(run.as_uuid())
    .fetch_optional(&mut **tx)
    .await?
    .flatten();
    let snap = payload.ok_or(StorageError::NotFound("market snapshot"))?;
    let bad = |what: &str| StorageError::Conflict(format!("Market snapshot of {run}: {what}."));
    let terms: MarketTerms = serde_json::from_value(snap["terms"].clone())
        .map_err(|e| bad(&format!("unreadable terms ({e})")))?;
    let digest = snap["digest"]
        .as_str()
        .ok_or_else(|| bad("no digest"))?
        .to_string();
    let account: Uuid = sqlx::query_scalar(
        "SELECT account_id FROM desk.workflow_run
          WHERE tenant_id = desk.current_tenant() AND run_id = $1",
    )
    .bind(run.as_uuid())
    .fetch_one(&mut **tx)
    .await?;
    // An unmapped symbol is its own sector.
    let sector = crate::sectors::sector_of(tx, &terms.symbol)
        .await?
        .unwrap_or_else(|| terms.symbol.clone());
    let sector_held =
        crate::sectors::sector_exposure(tx, AccountId::from_uuid(account), run, &sector).await?;
    let evidence_refs = snap["evidence_refs"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Ok(MarketSnapshot {
        snapshot_id: snapshot_id(run),
        digest,
        evidence_refs,
        terms,
        sector_held,
    })
}

/// Why a Market proposal cannot be priced (an abstention, never a 500).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unpriced {
    pub code: String,
    pub message: String,
}

fn unpriced(code: &str, message: impl Into<String>) -> Unpriced {
    Unpriced {
        code: code.into(),
        message: message.into(),
    }
}

/// The resolved exit policy of `quantity` shares entered at `limit`.
pub fn resolved_exit(
    manifest: &StrategyManifest,
    limit: Decimal,
    quantity: i64,
    entry_bar: u32,
    session_close_bar: u32,
    atr_stop_bp: Option<Decimal>,
) -> Result<ExitPolicy, Unpriced> {
    let rel = manifest.relative_exit.as_ref().ok_or_else(|| {
        unpriced(
            "NO_RELATIVE_EXIT",
            format!("{} has no relative exit.", manifest.strategy_version_id),
        )
    })?;
    // Same JSON shape in both crates (they do not depend on each other).
    let mut rel: execution::RelativeExitPolicy = serde_json::to_value(rel)
        .and_then(serde_json::from_value)
        .map_err(|e| unpriced("NO_RELATIVE_EXIT", format!("relative exit: {e}")))?;
    // #9: a volatility-stop version sizes from its ATR stop, never from the fixed cap.
    if manifest.atr_stop().is_some() {
        rel.protective_stop.offset_bp = atr_stop_bp.ok_or_else(|| {
            unpriced(
                "ATR_STOP_UNAVAILABLE",
                "The volatility stop cannot be measured from the stored daily bars.",
            )
        })?;
    }
    resolve_exit_policy(
        &rel,
        &[EntryFill {
            quantity,
            price: limit,
        }],
        tick(),
        manifest.sizing.lot_size,
        entry_bar,
        session_close_bar,
    )
    .map_err(|e| {
        unpriced(
            "EXIT_UNRESOLVED",
            format!("The exits cannot be resolved: {e}."),
        )
    })
}

const GAP_STRESS: &str = "feature_unavailable:gap_stress";

fn gap_unavailable() -> Unpriced {
    unpriced(
        GAP_STRESS,
        "The overnight gap stress cannot be measured from the stored daily bars.",
    )
}

/// Overnight (design 7): `input` sized with the gap-stress cap, then gated as every Market
/// proposal is. The gates see the capped size (the cap enters as the ceiling); the reported sizing
/// is `risk::sizing::size_long_capped`, so the binding reads `stress` where the cap binds.
fn assess_overnight(
    m: &MandateState,
    strategy_version: String,
    input: risk::SizingInput,
) -> Result<Assessment, Unpriced> {
    let cap = risk::gap::stress_cap_qty(
        m.stress_limit,
        input.expected_entry_price,
        input.stress_exit_price,
        input.lot_size,
    )
    .map_err(|_| gap_unavailable())?;
    let gated = risk::SizingInput {
        sizing_ceiling_qty: input.sizing_ceiling_qty.min(cap),
        ..input.clone()
    };
    let mut assessment = research::assess_sized(m, strategy_version, gated);
    // R1 explains the original input with the stress cap, sized or refused (the gated input
    // would read `ceiling` and carry no `stress` cap).
    assessment.explained = Some((input.clone(), risk::explain_long(&input, Some(cap))));
    if let Some((stored, sizing)) = assessment.sizing.as_mut() {
        let capped =
            risk::sizing::size_long_capped(&input, Some(cap)).map_err(|_| gap_unavailable())?;
        // Same caps, same quantity: only the binding's name may differ.
        if capped.quantity != sizing.quantity {
            return Err(gap_unavailable());
        }
        *sizing = capped;
        *stored = input;
    }
    Ok(assessment)
}

/// The sizing input of a Market proposal (see the module docs for each modelled value).
pub fn sizing_input(
    terms: &MarketTerms,
    manifest: &StrategyManifest,
    m: &MandateState,
    sector_held: Decimal,
) -> Result<risk::SizingInput, Unpriced> {
    let limit = terms.ask;
    if limit <= Decimal::ZERO || limit.normalize().scale() > 2 || terms.bid <= Decimal::ZERO {
        return Err(unpriced(
            "NO_EXECUTABLE_QUOTE",
            format!(
                "The {} quote cannot be priced in whole cents.",
                terms.symbol
            ),
        ));
    }
    let lite = StrategyManifestLite::from(manifest);
    // The stop depends only on the anchor price; the ceiling quantity keeps the scale-out
    // resolvable whatever the sized quantity turns out to be.
    let stop = resolved_exit(
        manifest,
        limit,
        lite.sizing_ceiling_qty.max(1),
        terms.entry_bar,
        terms.session_close_bar,
        terms.atr_stop_bp,
    )?
    .protective_stop
    .trigger;
    let pct = |v: Decimal, p: Decimal| v * p / Decimal::ONE_HUNDRED;
    let floor_qty = |v: Decimal| v.floor().to_i64().unwrap_or(0).max(0);
    let capacity = manifest.capacity.max_qty;
    let liquidity = terms.last_volume.map_or(0, |v| {
        floor_qty(pct(Decimal::from(v), m.policy.max_participation_pct)).min(capacity)
    });
    // D10 (a): the sector room left under `risk::sector` also caps the exposure; a fixture
    // instrument (`SYN:`) is exempt, as in the gate. Overflow sizes nothing.
    let issuer = pct(m.capital, m.policy.max_issuer_concentration_pct);
    let room = if terms.symbol.starts_with("SYN:") {
        Some(issuer)
    } else {
        risk::sector::sector_cap(m.capital)
            .and_then(|cap| cap.checked_sub(sector_held))
            .map(|room| issuer.min(room.max(Decimal::ZERO)))
    };
    let exposure = room.and_then(|r| r.checked_div(limit)).map_or(0, floor_qty);
    let stress_exit = (stop - (limit - stop)).max(tick());
    let mut stress_exit = stress_exit;
    stress_exit.rescale(2);
    // Overnight (design 7): the lower of today's rule and `limit * (1 - g)`.
    if terms.hold_sessions.is_some() {
        let gap = terms.gap.ok_or_else(gap_unavailable)?;
        stress_exit =
            risk::gap::gap_stress_exit(stress_exit, limit, gap).map_err(|_| gap_unavailable())?;
        stress_exit.rescale(2);
    }
    Ok(risk::SizingInput {
        allocation_available: research::sizing_allocation(m),
        fee_reserve: m.policy.fee_buffer,
        entry_limit: limit,
        stop_trigger: stop,
        adverse_execution_per_share: lite.adverse_execution_per_share,
        planned_loss: m.sizing_planned_loss,
        liquidity_cap_qty: liquidity,
        exposure_cap_qty: exposure,
        sizing_ceiling_qty: lite.sizing_ceiling_qty,
        lot_size: lite.lot_size,
        stress_exit_price: stress_exit,
        expected_entry_price: limit,
        fee_per_execution: lite.fee_per_execution,
        expected_executions: EXPECTED_EXECUTIONS,
        expected_model_cost: Decimal::ZERO,
        other_allocated_cost: Decimal::ZERO,
    })
}

/// The server's terms of a Market proposal on the current mandate: the sizing, the first failing
/// gate and the resolved exit policy of the sized quantity.
pub struct MarketRecomputed {
    pub selected: Option<(String, String)>,
    pub assessment: Assessment,
    pub exit_policy: Option<ExitPolicy>,
}

pub fn recompute(
    terms: &MarketTerms,
    manifest: Option<&StrategyManifest>,
    m: &MandateState,
    sector_held: Decimal,
) -> MarketRecomputed {
    let none = |code: &str, message: String| MarketRecomputed {
        selected: None,
        assessment: Assessment {
            sizing: None,
            gate: Some((leak(code), message)),
            gate_code: None,
            explained: None,
        },
        exit_policy: None,
    };
    let (Some(selected), Some(manifest)) = (&terms.selected, manifest) else {
        return none(
            "NO_ELIGIBLE_SCORE",
            format!("No strategy qualified for {}.", terms.symbol),
        );
    };
    let input = match sizing_input(terms, manifest, m, sector_held) {
        Ok(input) => input,
        Err(u) => return none(&u.code, u.message),
    };
    let limit = input.entry_limit;
    let assessment = if terms.hold_sessions.is_some() {
        match assess_overnight(m, selected.strategy_version.clone(), input) {
            Ok(a) => a,
            Err(u) => return none(&u.code, u.message),
        }
    } else {
        research::assess_sized(m, selected.strategy_version.clone(), input)
    };
    let exit_policy = match assessment.sizing.as_ref() {
        Some((_, sizing)) => match resolved_exit(
            manifest,
            limit,
            sizing.quantity,
            terms.entry_bar,
            terms.session_close_bar,
            terms.atr_stop_bp,
        ) {
            Ok(policy) => Some(policy),
            Err(u) => return none(&u.code, u.message),
        },
        None => None,
    };
    MarketRecomputed {
        selected: Some((terms.symbol.clone(), selected.strategy_version.clone())),
        assessment,
        exit_policy,
    }
}

/// S2: the refused risk decision of a Market proposal `build` could not make (`code`, `message`
/// are its `Unpriced`), or `None` when nothing was sized. The caller records it in the
/// abstention's transaction (`market_runs::propose`).
pub fn refused_risk_decision(
    run_id: RunId,
    snap: &MarketSnapshot,
    manifest: &StrategyManifest,
    m: &MandateState,
    refusal: (&str, &str),
    now: DateTime<Utc>,
) -> Result<Option<crate::risk_decision::RiskDecisionRow>, StorageError> {
    let server = recompute(&snap.terms, Some(manifest), m, snap.sector_held);
    server
        .assessment
        .explained
        .as_ref()
        .map(|e| {
            crate::risk_decision::RiskDecisionRow::of(
                run_id,
                None,
                e,
                Some(refusal),
                &m.policy_digest,
                now,
            )
        })
        .transpose()
}

/// Reason codes are `&'static str` in `Assessment`; Market codes come from this fixed set.
fn leak(code: &str) -> &'static str {
    match code {
        "NO_RELATIVE_EXIT" => "NO_RELATIVE_EXIT",
        "EXIT_UNRESOLVED" => "EXIT_UNRESOLVED",
        "NO_EXECUTABLE_QUOTE" => "NO_EXECUTABLE_QUOTE",
        GAP_STRESS => GAP_STRESS,
        _ => "NO_ELIGIBLE_SCORE",
    }
}

/// Who and what a Market proposal is for.
pub struct ProposalHead {
    pub run_id: RunId,
    pub account_id: AccountId,
    pub environment: Environment,
    pub mandate_id: MandateId,
}

/// The proposal the server makes for a Market run, or why it cannot.
pub fn build(
    head: &ProposalHead,
    snap: &MarketSnapshot,
    manifest: &StrategyManifest,
    m: &MandateState,
) -> Result<Proposal, Unpriced> {
    let terms = &snap.terms;
    let selected = terms
        .selected
        .as_ref()
        .ok_or_else(|| unpriced("NO_ELIGIBLE_SCORE", "No strategy qualified."))?;
    let server = recompute(terms, Some(manifest), m, snap.sector_held);
    let (Some((input, sizing)), Some(exit_policy)) =
        (server.assessment.sizing.as_ref(), server.exit_policy)
    else {
        let (code, message) = server
            .assessment
            .gate
            .clone()
            .unwrap_or(("NO_ELIGIBLE_SCORE", "No trade can be sized.".into()));
        return Err(unpriced(
            server.assessment.gate_code.map_or(code, |c| c.as_str()),
            message,
        ));
    };
    // A failing gate still produces a decision (rejected with its message) in `submit_in_tx`,
    // exactly as for fixture runs.
    Ok(Proposal {
        schema_version: 1,
        run_id: head.run_id,
        account_id: head.account_id,
        environment: head.environment,
        mandate_id: head.mandate_id,
        mandate_revision: m.revision,
        policy_digest: m.policy_digest.clone(),
        instrument_id: terms.symbol.clone(),
        symbol: terms.symbol.clone(),
        side: "buy".into(),
        order_type: "limit".into(),
        quantity: sizing.quantity,
        limit_price: input.entry_limit,
        stop_trigger: input.stop_trigger,
        fee_reserve: input.fee_reserve,
        cash_reservation: sizing.cash_reservation,
        planned_loss: sizing.planned_loss_at_stop,
        stress_exit_price: input.stress_exit_price,
        stress_loss: sizing.stress_loss,
        expected_model_cost: input.expected_model_cost,
        currency: Currency::Usd,
        strategy_version: selected.strategy_version.clone(),
        strategy_digest: manifest.content_digest.clone(),
        snapshot_id: snap.snapshot_id.clone(),
        snapshot_digest: snap.digest.clone(),
        score_bp: selected.score_bp,
        runner_up: selected.runner_up.clone(),
        evidence_refs: snap.evidence_refs.clone(),
        decided_at: terms.as_of,
        expires_at: terms.expires_at(),
        exit_policy,
        variant: RunVariant::FullTeam,
    })
}
