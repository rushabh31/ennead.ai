//! Owner: task A. contracts/schemas/strategy-manifest.v1.json.
//!
//! BE-STRAT additions (all optional; absent means today's behaviour, and absent fields are never
//! serialised, so existing manifests keep their bytes and digests): `evidence_policy`,
//! `run_sources`, `relative_exit` and `notes`. Market-only versions live under
//! `<strategies_dir>/market/<name>/manifest.json`, a level the fixture loaders never read.
use crate::StrategyError;
use domain::digest::canonical_digest;
use domain::live::RunSource;
use domain::proposal::ExitPolicy;
use market::policy::NewsVerificationPolicy;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Parameter {
    pub value: Decimal,
    pub min: Decimal,
    pub max: Decimal,
    pub unit: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionRules {
    pub regular_session_only: bool,
    /// Optional (overnight-paper design, L-1): the version may hold a position past the session
    /// close. Absent (false) is never serialised, so existing manifests keep their bytes. Parsed
    /// only: no execution path reads it yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hold_overnight: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CostAssumptions {
    pub fee_per_execution: Decimal,
    pub adverse_execution_per_share: Decimal,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SizingRule {
    pub method: String,
    pub lot_size: i64,
    pub sizing_ceiling_qty: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Capacity {
    pub max_participation_pct: Decimal,
    pub max_qty: i64,
}

/// Which news a strategy accepts as its event evidence. Accepting vendor-reported news never
/// relabels it as issuer-confirmed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvidencePolicy {
    pub news_verification: NewsVerificationPolicy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelativeStop {
    /// Basis points from the average entry price (exact decimal string); negative.
    #[serde(with = "rust_decimal::serde::str")]
    pub offset_bp: Decimal,
    pub order_type: String,
    pub native_required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelativeScaleOut {
    #[serde(with = "rust_decimal::serde::str")]
    pub trigger_offset_bp: Decimal,
    /// Share of the filled quantity sold at the scale-out, in (0, 1].
    #[serde(with = "rust_decimal::serde::str")]
    pub fraction_of_filled: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelativeTrailing {
    pub after_scale_out: bool,
    #[serde(with = "rust_decimal::serde::str")]
    pub trigger_offset_bp: Decimal,
}

/// Target 2 relative to the average entry price: after the scale-out, sell the remainder on the
/// first close at or above this many bp from the entry anchor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelativeFinalTarget {
    #[serde(with = "rust_decimal::serde::str")]
    pub trigger_offset_bp: Decimal,
}

/// Exits relative to the average entry price and to minutes after entry. Same JSON shape as
/// `execution::RelativeExitPolicy`, which resolves it to an absolute `ExitPolicy` from the fills.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelativeExitPolicy {
    pub protective_stop: RelativeStop,
    pub scale_out: RelativeScaleOut,
    pub trailing_exit: RelativeTrailing,
    pub review_after_entry_bars: u32,
    pub time_stop_after_entry_minutes: u32,
    /// Optional Target 2. Absent is never serialised, so existing manifests keep their bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_target: Option<RelativeFinalTarget>,
    /// Optional ATR chandelier trail. Absent is never serialised, so existing manifests keep their
    /// bytes and their fixed trailing level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chandelier: Option<RelativeChandelier>,
    /// Optional time stop in whole sessions after entry, 1..=10 (overnight-paper design, L-1).
    /// Absent is never serialised. Parsed and bounded only: no execution path reads it yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_stop_after_entry_sessions: Option<u32>,
}

/// ATR chandelier trail (LeBeau): at each bar close of a held Market position the trailing level
/// is raised to `highest close since entry - atr_mult * ATR(atr_period)`, never lowered
/// (`signals::exits::chandelier_level`). The trailing exit then sells the remainder on the first
/// close at or below it, so a move in the position's favour is locked in as it happens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelativeChandelier {
    pub atr_period: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub atr_mult: Decimal,
}

/// Bounds of a chandelier trail: `2 <= atr_period <= 100`, `0 < atr_mult <= 10`.
pub fn check_chandelier(ch: &RelativeChandelier) -> Result<(), &'static str> {
    if !(2..=100).contains(&ch.atr_period) {
        return Err("chandelier.atr_period must be in [2, 100]");
    }
    if ch.atr_mult <= Decimal::ZERO || ch.atr_mult > Decimal::from(10) {
        return Err("chandelier.atr_mult must be in (0, 10]");
    }
    Ok(())
}

/// The 422 VALIDATION message for a final target with nothing left after the scale-out.
pub const FINAL_TARGET_NEEDS_REMAINDER: &str =
    "A final target needs shares left after the scale-out.";

/// Why an exit policy's final target is refused (manifest load and proposal submit).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FinalTargetError {
    #[error("the exit levels must be ordered stop < trailing exit < scale-out < final target")]
    Ordering,
    #[error("an exit price has more than 2 decimal places")]
    NotTwoDecimals,
    #[error("A final target needs shares left after the scale-out.")]
    NoRemainder,
}

fn two_places(d: Decimal) -> bool {
    d.round_dp(2) == d
}

/// Validates the final target of `policy` for a position of `quantity` shares. A policy without
/// a final target passes unchanged (old proposals and manifests are not re-validated here).
/// With one: `stop < trailing < scale-out < final target`, every level at two decimals, and
/// `scale_out.quantity < quantity` so there is a remainder to sell at Target 2.
pub fn check_final_target(policy: &ExitPolicy, quantity: i64) -> Result<(), FinalTargetError> {
    let Some(ft) = &policy.final_target else {
        return Ok(());
    };
    let stop = policy.protective_stop.trigger;
    let trail = policy.trailing_exit.trigger_close_lte;
    let t1 = policy.scale_out.trigger_close_gte;
    let t2 = ft.trigger_close_gte;
    if ![stop, trail, t1, t2].into_iter().all(two_places) {
        return Err(FinalTargetError::NotTwoDecimals);
    }
    if !(stop < trail && trail < t1 && t1 < t2) {
        return Err(FinalTargetError::Ordering);
    }
    if policy.scale_out.quantity >= quantity {
        return Err(FinalTargetError::NoRemainder);
    }
    Ok(())
}

/// The relative form: `stop < trailing < scale-out < final target` in bp, the final offset at
/// two decimals, and a scale-out fraction below 1 so a remainder exists.
pub fn check_relative_final_target(rel: &RelativeExitPolicy) -> Result<(), FinalTargetError> {
    let Some(ft) = &rel.final_target else {
        return Ok(());
    };
    let stop = rel.protective_stop.offset_bp;
    let trail = rel.trailing_exit.trigger_offset_bp;
    let t1 = rel.scale_out.trigger_offset_bp;
    let t2 = ft.trigger_offset_bp;
    if !two_places(t2) {
        return Err(FinalTargetError::NotTwoDecimals);
    }
    if !(stop < trail && trail < t1 && t1 < t2) {
        return Err(FinalTargetError::Ordering);
    }
    if rel.scale_out.fraction_of_filled >= Decimal::ONE {
        return Err(FinalTargetError::NoRemainder);
    }
    Ok(())
}

/// Volatility stop (firm review #9): the initial stop of a new Market version sits
/// `stop_atr_mult` x ATR(`stop_atr_period`, Wilder) below the entry, measured on the bars the
/// signal saw. Held in `parameters` because `relative_exit` mirrors `execution::RelativeExitPolicy`
/// (unknown fields refused); `relative_exit.protective_stop.offset_bp` stays the widest stop allowed
/// (the cap the hurdle's stop floor is computed from).
pub const STOP_ATR_PERIOD: &str = "stop_atr_period";
pub const STOP_ATR_MULT: &str = "stop_atr_mult";
/// k: the finding-edge design names no multiple, so the brief's 1.5 x ATR is the minimum.
pub const MIN_STOP_ATR_MULT: Decimal = Decimal::from_parts(15, 0, 0, false, 1);
/// The feature a path that computed the ATR stop hands to `market_signal` (negative bp from the
/// entry, [`atr_stop_offset_bp`]). A path that cannot compute it makes the version abstain.
pub const ATR_STOP_FEATURE: &str = "atr_stop_bp";

/// Market versions that existed before #9 (2026-12-03): they keep their fixed-bp stop and load
/// unchanged. Every other Market version needs a volatility stop. Never add an id here.
pub const FIXED_STOP_GRANDFATHERED: [&str; 15] = [
    "daily-reversal@1",
    "ema-crossover@1",
    "event-continuation@4",
    "event-continuation@6",
    "intraday-momentum@1",
    "macd-adx-trend@1",
    "news-reaction@1",
    "opening-range-breakout@1",
    "range-breakout@3",
    "relative-strength@1",
    "rsi-bollinger-reversion@1",
    "squeeze-breakout@1",
    "trend-following@5",
    "vwap-reversion@1",
    "zscore-reversion@1",
];

/// The stop offset in bp (negative, two decimals, rounded away from zero so it is never tighter
/// than k x ATR) for an entry after the last of `bars`: `-k * ATR(period) / last close * 10000`.
/// Pure: only the bars passed in. `None` without a volatility stop, without enough bars, or when
/// the distance is beyond the `relative_exit` cap (then the version does not enter).
pub fn atr_stop_offset_bp(manifest: &StrategyManifest, bars: &[market::Bar]) -> Option<Decimal> {
    let (period, k) = manifest.atr_stop()?;
    let atr = features::ta::volatility::atr(bars, period)?;
    let close = bars.last()?.close;
    if close <= Decimal::ZERO {
        return None;
    }
    let off = -k
        .checked_mul(atr)?
        .checked_mul(Decimal::from(10_000))?
        .checked_div(close)?
        .round_dp_with_strategy(2, rust_decimal::RoundingStrategy::AwayFromZero);
    let cap = manifest.relative_exit.as_ref()?.protective_stop.offset_bp;
    (off < Decimal::ZERO && off >= cap).then_some(off)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrategyManifest {
    pub schema_version: u32,
    pub strategy_uuid: uuid::Uuid,
    pub strategy_version_id: String,
    pub name: String,
    pub semver: String,
    pub version: u32,
    pub implementation: String,
    pub source_commit: String,
    pub build_toolchain: String,
    pub feature_dependencies: Vec<String>,
    pub instrument_class: String,
    pub horizon: String,
    pub parameters: BTreeMap<String, Parameter>,
    pub warmup_bars: u32,
    pub session_rules: SessionRules,
    pub cost_assumptions: CostAssumptions,
    pub sizing: SizingRule,
    pub exit_policy: ExitPolicy,
    pub requires_native_protection: bool,
    pub training_window: String,
    pub validation_window: String,
    pub calibration_artifact: String,
    pub monitoring_rules: Vec<String>,
    pub capacity: Capacity,
    pub status: String,
    pub reviewer: String,
    pub content_digest: String,
    pub signature: String,
    /// Absent: issuer-confirmed news only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_policy: Option<EvidencePolicy>,
    /// Absent: fixture runs only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_sources: Option<Vec<RunSource>>,
    /// Required for a version that runs on Market data. For such a version `exit_policy` is only
    /// the fixture reference geometry the distances were derived from: a Market run must resolve
    /// `relative_exit` from its own fills (`execution::resolve_exit_policy`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_exit: Option<RelativeExitPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

impl StrategyManifest {
    /// The run sources this version may be selected for (absent: fixture only).
    pub fn run_sources(&self) -> Vec<RunSource> {
        self.run_sources
            .clone()
            .unwrap_or_else(|| vec![RunSource::Fixture])
    }

    pub fn runs_on(&self, source: RunSource) -> bool {
        self.run_sources().contains(&source)
    }

    pub fn news_verification(&self) -> NewsVerificationPolicy {
        self.evidence_policy
            .as_ref()
            .map(|p| p.news_verification)
            .unwrap_or_default()
    }

    /// `(stop_atr_period, stop_atr_mult)` when both parameters are present and well formed
    /// (period a whole number in 2..=100, multiple positive).
    pub fn atr_stop(&self) -> Option<(usize, Decimal)> {
        let period = crate::market_run::usize_param(self, STOP_ATR_PERIOD)
            .filter(|p| (2..=100).contains(p))?;
        let k = self.parameters.get(STOP_ATR_MULT)?.value;
        (k > Decimal::ZERO).then_some((period, k))
    }

    fn check(&self) -> Result<(), StrategyError> {
        let invalid = |why: &str| {
            Err(StrategyError::Invalid(format!(
                "{}: {why}",
                self.strategy_version_id
            )))
        };
        if self.run_sources.as_ref().is_some_and(|s| s.is_empty()) {
            return invalid("run_sources is empty");
        }
        if self.runs_on(RunSource::Market) && self.relative_exit.is_none() {
            return invalid("a market version needs relative_exit (absolute fixture prices)");
        }
        if self.runs_on(RunSource::Market)
            && !FIXED_STOP_GRANDFATHERED.contains(&self.strategy_version_id.as_str())
        {
            if self.atr_stop().is_none() {
                return invalid("a new market version needs a volatility stop: parameters stop_atr_period (2 to 100) and stop_atr_mult");
            }
            if self
                .parameters
                .get(STOP_ATR_MULT)
                .is_some_and(|p| p.value < MIN_STOP_ATR_MULT || p.min < MIN_STOP_ATR_MULT)
            {
                return invalid("stop_atr_mult (and its min) must be at least 1.5");
            }
        }
        // The manifest's remainder is checked against the sizing ceiling, the most a proposal
        // can buy; each proposal is checked again at submit with its own quantity.
        if let Err(e) = check_final_target(&self.exit_policy, self.sizing.sizing_ceiling_qty) {
            return invalid(&format!("exit_policy.final_target: {e}"));
        }
        if let Some(rel) = &self.relative_exit {
            if let Err(e) = check_relative_final_target(rel) {
                return invalid(&format!("relative_exit.final_target: {e}"));
            }
            if let Some(ch) = &rel.chandelier {
                if let Err(e) = check_chandelier(ch) {
                    return invalid(&format!("relative_exit.{e}"));
                }
            }
            if rel
                .time_stop_after_entry_sessions
                .is_some_and(|n| !(1..=10).contains(&n))
            {
                return invalid("relative_exit.time_stop_after_entry_sessions must be in [1, 10]");
            }
        }
        // Overnight-paper design 3: both fields or neither; a held-overnight version counts its
        // time stop in sessions only (minutes 0), has no chandelier (it needs minute bars), never
        // runs on a fixture (the simulator stays intraday), and holds as long as the daily engine
        // simulates (`max_hold_sessions`, calibration::daily).
        let sessions = self
            .relative_exit
            .as_ref()
            .and_then(|r| r.time_stop_after_entry_sessions);
        if self.session_rules.hold_overnight != sessions.is_some() {
            return invalid(
                "session_rules.hold_overnight and relative_exit.time_stop_after_entry_sessions go together",
            );
        }
        if let (Some(rel), Some(n)) = (&self.relative_exit, sessions) {
            if rel.time_stop_after_entry_minutes != 0 {
                return invalid("an overnight version needs time_stop_after_entry_minutes 0");
            }
            if rel.chandelier.is_some() {
                return invalid("an overnight version cannot have a chandelier");
            }
            if self.runs_on(RunSource::Fixture) {
                return invalid("an overnight version never runs on a fixture");
            }
            if self
                .parameters
                .get("max_hold_sessions")
                .is_some_and(|p| p.value != Decimal::from(n))
            {
                return invalid("time_stop_after_entry_sessions must equal max_hold_sessions");
            }
        }
        Ok(())
    }
}

/// Ids of the versions selectable for a run of `source`, in the given order. Fixture runs never
/// see market-only versions and Market runs never see fixture-only versions.
pub fn approved_for(manifests: &[StrategyManifest], source: RunSource) -> Vec<String> {
    manifests
        .iter()
        .filter(|m| m.runs_on(source))
        .map(|m| m.strategy_version_id.clone())
        .collect()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StrategyManifestLite {
    pub id: String,
    pub name: String,
    pub version: u32,
    pub content_digest: String,
    pub exit_policy: ExitPolicy,
    pub fee_per_execution: Decimal,
    pub adverse_execution_per_share: Decimal,
    pub sizing_ceiling_qty: i64,
    pub lot_size: i64,
    pub requires_native_protection: bool,
}

impl From<&StrategyManifest> for StrategyManifestLite {
    fn from(m: &StrategyManifest) -> Self {
        Self {
            id: m.strategy_version_id.clone(),
            name: m.name.clone(),
            version: m.version,
            content_digest: m.content_digest.clone(),
            exit_policy: m.exit_policy.clone(),
            fee_per_execution: m.cost_assumptions.fee_per_execution,
            adverse_execution_per_share: m.cost_assumptions.adverse_execution_per_share,
            sizing_ceiling_qty: m.sizing.sizing_ceiling_qty,
            lot_size: m.sizing.lot_size,
            requires_native_protection: m.requires_native_protection,
        }
    }
}

/// Subdirectory of the strategies directory that holds Market-run versions.
pub const MARKET_SUBDIR: &str = "market";

fn manifest_paths(dir: &Path, out: &mut Vec<std::path::PathBuf>) -> Result<(), StrategyError> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path().join("manifest.json");
        if path.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

/// Loads the fixture-run versions: `load_manifests_for(dir, RunSource::Fixture)`.
pub fn load_manifests(strategies_dir: &Path) -> Result<Vec<StrategyManifest>, StrategyError> {
    load_manifests_for(strategies_dir, RunSource::Fixture)
}

/// Loads `strategies_dir/*/manifest.json` (and, for a Market load only,
/// `strategies_dir/market/*/manifest.json`), verifies each content digest, and keeps the
/// versions that run on `source`, sorted by version id. A broken market manifest therefore never
/// stops fixture runs (R3-12), and one version id in two files is refused.
pub fn load_manifests_for(
    strategies_dir: &Path,
    source: RunSource,
) -> Result<Vec<StrategyManifest>, StrategyError> {
    let mut paths = Vec::new();
    manifest_paths(strategies_dir, &mut paths)?;
    let market_dir = strategies_dir.join(MARKET_SUBDIR);
    if source == RunSource::Market && market_dir.is_dir() {
        manifest_paths(&market_dir, &mut paths)?;
    }
    paths.sort();
    if paths.is_empty() {
        return Err(StrategyError::Invalid(format!(
            "no manifest.json under {}",
            strategies_dir.display()
        )));
    }
    let mut manifests = Vec::with_capacity(paths.len());
    for path in paths {
        let raw: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path)?)?;
        let mut unsigned = raw.clone();
        if let Some(o) = unsigned.as_object_mut() {
            o.remove("content_digest");
            o.remove("signature");
        }
        let digest = canonical_digest(&unsigned);
        let manifest: StrategyManifest = serde_json::from_value(raw)?;
        if manifest.content_digest != digest {
            return Err(StrategyError::Digest(manifest.strategy_version_id));
        }
        manifest.check()?;
        if manifest.runs_on(source) {
            manifests.push(manifest);
        }
    }
    manifests.sort_by(|a, b| a.strategy_version_id.cmp(&b.strategy_version_id));
    if let Some(w) = manifests
        .windows(2)
        .find(|w| w[0].strategy_version_id == w[1].strategy_version_id)
    {
        return Err(StrategyError::Invalid(format!(
            "{} is defined by more than one manifest",
            w[0].strategy_version_id
        )));
    }
    Ok(manifests)
}

#[cfg(test)]
mod overnight_tests {
    //! Overnight-paper design 3: the load rules of `hold_overnight` and
    //! `time_stop_after_entry_sessions`. Manifests are built in memory from the on-disk
    //! `daily-reversal@1`; nothing under `strategies/` is written.
    use super::*;

    fn daily_reversal() -> serde_json::Value {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../strategies/market/daily-reversal/manifest.json");
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn check(v: serde_json::Value) -> Result<(), StrategyError> {
        serde_json::from_value::<StrategyManifest>(v)
            .unwrap()
            .check()
    }

    #[test]
    fn the_swing_manifest_is_an_overnight_version() {
        let v = daily_reversal();
        assert_eq!(v["session_rules"]["hold_overnight"], true);
        assert_eq!(v["relative_exit"]["time_stop_after_entry_sessions"], 5);
        assert_eq!(v["relative_exit"]["time_stop_after_entry_minutes"], 0);
        check(v).unwrap();
    }

    #[test]
    fn one_field_without_the_other_is_refused() {
        let mut v = daily_reversal();
        v["relative_exit"]
            .as_object_mut()
            .unwrap()
            .remove("time_stop_after_entry_sessions");
        assert!(check(v).is_err(), "hold_overnight without sessions");
        let mut v = daily_reversal();
        v["session_rules"]
            .as_object_mut()
            .unwrap()
            .remove("hold_overnight");
        assert!(check(v).is_err(), "sessions without hold_overnight");
    }

    #[test]
    fn minutes_other_than_zero_are_refused() {
        let mut v = daily_reversal();
        v["relative_exit"]["time_stop_after_entry_minutes"] = 390.into();
        assert!(check(v).is_err());
    }

    #[test]
    fn a_chandelier_is_refused() {
        let mut v = daily_reversal();
        v["relative_exit"]["chandelier"] = serde_json::json!({ "atr_period": 14, "atr_mult": "3" });
        assert!(check(v).is_err());
    }

    #[test]
    fn a_fixture_run_source_is_refused() {
        let mut v = daily_reversal();
        v["run_sources"] = serde_json::json!(["fixture", "market"]);
        assert!(check(v).is_err());
    }

    #[test]
    fn sessions_must_match_the_daily_engine_hold() {
        let mut v = daily_reversal();
        v["relative_exit"]["time_stop_after_entry_sessions"] = 4.into();
        assert!(check(v).is_err());
    }

    #[test]
    fn a_malformed_value_is_a_load_error_never_a_default() {
        for bad in [serde_json::json!(0), serde_json::json!(11)] {
            let mut v = daily_reversal();
            v["relative_exit"]["time_stop_after_entry_sessions"] = bad;
            v["parameters"]["max_hold_sessions"]["value"] = "11".into();
            assert!(check(v).is_err());
        }
        let mut v = daily_reversal();
        v["relative_exit"]["time_stop_after_entry_sessions"] = "5".into();
        assert!(serde_json::from_value::<StrategyManifest>(v).is_err());
        let mut v = daily_reversal();
        v["session_rules"]["hold_overnight"] = "yes".into();
        assert!(serde_json::from_value::<StrategyManifest>(v).is_err());
    }
}

#[cfg(test)]
mod atr_stop_tests {
    //! Firm review #9: a new Market version needs a volatility stop; the versions that existed
    //! before load unchanged. Manifests are built in memory; nothing under `strategies/` is written.
    use super::*;

    fn repo() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../strategies")
    }

    fn manifest(dir: &str) -> serde_json::Value {
        let path = repo().join(format!("market/{dir}/manifest.json"));
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn check(v: serde_json::Value) -> Result<(), StrategyError> {
        serde_json::from_value::<StrategyManifest>(v)
            .unwrap()
            .check()
    }

    fn param(value: &str, min: &str) -> serde_json::Value {
        serde_json::json!({ "value": value, "min": min, "max": "10", "unit": "atr" })
    }

    #[test]
    fn every_grandfathered_version_loads_with_its_fixed_stop() {
        let loaded = load_manifests_for(&repo(), RunSource::Market).unwrap();
        for id in FIXED_STOP_GRANDFATHERED {
            let m = loaded
                .iter()
                .find(|m| m.strategy_version_id == id)
                .unwrap_or_else(|| panic!("{id} no longer loads"));
            assert!(m.atr_stop().is_none(), "{id} has a fixed-bp stop");
        }
        // every Market version on disk is grandfathered or has a volatility stop
        for m in &loaded {
            assert!(
                FIXED_STOP_GRANDFATHERED.contains(&m.strategy_version_id.as_str())
                    || m.atr_stop().is_some(),
                "{}",
                m.strategy_version_id
            );
        }
    }

    #[test]
    fn a_new_version_with_a_fixed_bp_stop_is_refused() {
        let mut v = manifest("ema-crossover");
        v["strategy_version_id"] = "ema-crossover@2".into();
        assert!(check(v.clone()).is_err());
        v["parameters"][STOP_ATR_PERIOD] = param("14", "2");
        v["parameters"][STOP_ATR_MULT] = param("2", "1.5");
        check(v).unwrap();
    }

    #[test]
    fn a_multiple_under_one_and_a_half_is_refused() {
        let mut v = manifest("ema-crossover");
        v["strategy_version_id"] = "ema-crossover@2".into();
        v["parameters"][STOP_ATR_PERIOD] = param("14", "2");
        v["parameters"][STOP_ATR_MULT] = param("1.49", "1");
        assert!(check(v.clone()).is_err());
        // the bound a person could tune down to counts too
        v["parameters"][STOP_ATR_MULT] = param("2", "1");
        assert!(check(v.clone()).is_err());
        v["parameters"][STOP_ATR_PERIOD] = param("1", "1");
        v["parameters"][STOP_ATR_MULT] = param("2", "1.5");
        assert!(check(v).is_err(), "period 1");
    }

    #[test]
    fn the_atr_stop_is_k_atr_from_the_bars_and_respects_the_cap() {
        let mut v = manifest("ema-crossover");
        v["parameters"][STOP_ATR_PERIOD] = param("2", "2");
        v["parameters"][STOP_ATR_MULT] = param("2", "1.5");
        let m: StrategyManifest = serde_json::from_value(v).unwrap();
        let t0: chrono::DateTime<chrono::Utc> = "2026-01-05T14:30:00Z".parse().unwrap();
        // ranges 2 and 2 (no gaps): ATR(2) = 2; last close 100 -> 2 x 2 / 100 = 400 bp
        let bars: Vec<market::Bar> = [(101, 99, 100), (101, 99, 100)]
            .iter()
            .enumerate()
            .map(|(i, (h, l, c))| market::Bar {
                bar: i as u32,
                start: t0 + chrono::Duration::days(i as i64),
                open: Decimal::from(*c),
                high: Decimal::from(*h),
                low: Decimal::from(*l),
                close: Decimal::from(*c),
                volume: 1000,
            })
            .collect();
        let cap = m.relative_exit.as_ref().unwrap().protective_stop.offset_bp;
        assert!(cap > Decimal::from(-400), "ema-crossover's -50 bp cap");
        assert_eq!(atr_stop_offset_bp(&m, &bars), None, "beyond the cap");
        let mut wide = m.clone();
        wide.relative_exit
            .as_mut()
            .unwrap()
            .protective_stop
            .offset_bp = Decimal::from(-800);
        assert_eq!(atr_stop_offset_bp(&wide, &bars), Some(Decimal::from(-400)));
        assert_eq!(atr_stop_offset_bp(&wide, &bars[..1]), None, "too few bars");
    }
}
