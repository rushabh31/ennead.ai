//! Finding-edge 5.3 (decision D-S part 1): the daily-bar calibration job. Calibration only; nothing
//! here places an order. Alpaca daily history depth has never been exercised against the real service.
//!
//! It replays every (symbol, daily strategy version) pair through `calibration::daily` (method
//! `calib-d@1`, weekly clusters) and stores one digested calibration per pair in
//! `desk.calibration`. A `calib-d@1` row scores only an overnight version on paper
//! (`storage::calibration::derive_status_for`); it is never approved for live.
//!
//! [`backfill`] fetches adjusted IEX daily bars (`brokers::alpaca_daily`, GET only) into
//! `desk.calibration_bar_daily` (migration 0038); [`load`] reads them back for [`run`].
use crate::calibrate::{score_bp, CalibrateReport, PairReport};
use calibration::daily::{self, DailyPair};
use calibration::MethodParams;
use chrono::{NaiveDate, Utc};
use domain::enums::Environment;
use domain::ids::{AccountId, ConnectionId, TenantId};
use rust_decimal::Decimal;
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use storage::calibration as cal;
use storage::market_data as md;
use storage::tx;

/// The job's symbols: the ones named, else the connection's universe, always with the fixed
/// relative-strength peer group (its rank needs every member), sorted and unique.
pub fn job_symbols(named: &[String], universe: &[String]) -> Vec<String> {
    let base = if named.is_empty() { universe } else { named };
    let mut s: BTreeSet<String> = base.iter().map(|s| s.trim().to_uppercase()).collect();
    s.extend(
        strategy::signals::relative_strength::PEER_GROUP
            .iter()
            .map(|s| s.to_string()),
    );
    s.into_iter().collect()
}

/// Fetches and stores the daily bars of `[from, to]` per symbol, starting after the last stored
/// session, so a second run asks the venue for nothing new. `to` is clamped to before today (UTC):
/// today's bar is still forming and a stored row is never updated. Returns the rows stored.
pub async fn backfill(
    pool: &PgPool,
    data: &brokers::alpaca_data::AlpacaDataClient,
    tenant: TenantId,
    connection: ConnectionId,
    symbols: &[String],
    from: NaiveDate,
    to: NaiveDate,
) -> anyhow::Result<u64> {
    let today = Utc::now().date_naive();
    let to = to.min(today.pred_opt().unwrap_or(today));
    let mut stored = 0;
    for symbol in symbols {
        let mut t = tx::scoped_read(pool, tenant).await?;
        let have = storage::daily_bars::between(&mut t, connection, symbol, FEED, from, to).await?;
        t.commit().await?;
        let start = have
            .last()
            .and_then(|b| b.start.date_naive().succ_opt())
            .unwrap_or(from);
        if start > to {
            continue;
        }
        let bars = brokers::alpaca_daily::daily_bars(data, std::slice::from_ref(symbol), start, to)
            .await
            .map_err(|e| anyhow::anyhow!("daily bars {symbol}: {e}"))?;
        if bars.is_empty() {
            continue;
        }
        let mut t = tx::scoped(pool, tenant).await?;
        stored += storage::daily_bars::record(&mut t, connection, &bars).await?;
        t.commit().await?;
    }
    Ok(stored)
}

/// The connection's universe symbols.
pub async fn universe_symbols(
    pool: &PgPool,
    tenant: TenantId,
    connection: ConnectionId,
) -> anyhow::Result<Vec<String>> {
    let mut t = tx::scoped_read(pool, tenant).await?;
    let u = md::universe(&mut t, connection).await?;
    t.commit().await?;
    Ok(u.symbols().to_vec())
}

/// The stored daily bars of `symbols` in `[from, to]`; a symbol without bars is left out.
pub async fn load(
    pool: &PgPool,
    tenant: TenantId,
    connection: ConnectionId,
    symbols: &[String],
    from: NaiveDate,
    to: NaiveDate,
) -> anyhow::Result<BTreeMap<String, Vec<market::Bar>>> {
    let mut t = tx::scoped_read(pool, tenant).await?;
    let mut out = BTreeMap::new();
    for symbol in symbols {
        let bars = storage::daily_bars::between(&mut t, connection, symbol, FEED, from, to).await?;
        if !bars.is_empty() {
            out.insert(symbol.clone(), bars);
        }
    }
    t.commit().await?;
    Ok(out)
}

/// Daily bars are IEX only (owner decision Q4).
const FEED: &str = brokers::alpaca_daily::FEED;

/// The implementations the daily engine replays; every other Market version is intraday.
pub const DAILY_IMPLEMENTATIONS: [&str; 2] = ["daily_reversal", "relative_strength"];

/// Rare-event daily implementations calibrated once over the job's symbol group
/// (`calibration::pool`, decision D-P, paper only), never per symbol.
pub const POOLED_IMPLEMENTATIONS: [&str; 1] = ["gap_drift"];

/// `valid_days` is capped at four weeks, as for the intraday job.
const MAX_VALID_DAYS: u32 = 28;

#[derive(Debug, Clone)]
pub struct CalibrateDailyArgs {
    pub tenant: TenantId,
    pub connection: ConnectionId,
    /// Empty: every daily Market version.
    pub versions: Vec<String>,
    pub seed: u64,
    pub valid_days: u32,
    pub dry_run: bool,
    /// The account and environment whose measured slippage raises the cost model
    /// (`calibrate::measured_slippage`); `None`: the cost model as sampled.
    pub fills: Option<(AccountId, Environment)>,
}

/// About five years of calendar days: the job's default window.
pub const DEFAULT_LOOKBACK_DAYS: u64 = 5 * 365 + 1;

/// The whole job: the `named` symbols (else the universe) with the peer group, their daily bars
/// of `[from, to]` backfilled first when `data` is given, then [`run`]. `deskctl calibrate-daily`
/// and the discovery scan's daily retest.
pub async fn job(
    pool: &PgPool,
    data: Option<&brokers::alpaca_data::AlpacaDataClient>,
    strategies_dir: &Path,
    args: CalibrateDailyArgs,
    named: &[String],
    from: NaiveDate,
    to: NaiveDate,
) -> anyhow::Result<CalibrateReport> {
    let universe = universe_symbols(pool, args.tenant, args.connection).await?;
    let symbols = job_symbols(named, &universe);
    let stored = match data {
        Some(data) => {
            backfill(pool, data, args.tenant, args.connection, &symbols, from, to).await?
        }
        None => 0,
    };
    let days = load(pool, args.tenant, args.connection, &symbols, from, to).await?;
    let mut report = run(pool, strategies_dir, args, &days).await?;
    report.bars_stored = stored;
    Ok(report)
}

/// The job. `days`: each symbol's daily bars (split and dividend adjusted, oldest first, one per
/// session, `start.date_naive()` the session date). The job's calendar is the union of their dates.
pub async fn run(
    pool: &PgPool,
    strategies_dir: &Path,
    args: CalibrateDailyArgs,
    days: &BTreeMap<String, Vec<market::Bar>>,
) -> anyhow::Result<CalibrateReport> {
    if args.seed > i64::MAX as u64 {
        anyhow::bail!("--seed must be at most {}", i64::MAX);
    }
    if args.valid_days == 0 || args.valid_days > MAX_VALID_DAYS {
        anyhow::bail!("--valid-days must be 1 to {MAX_VALID_DAYS}");
    }
    let now = Utc::now();
    let params = MethodParams {
        valid_days: args.valid_days,
        ..MethodParams::default()
    };
    let all =
        strategy::manifest::load_manifests_for(strategies_dir, domain::live::RunSource::Market)
            .map_err(|e| anyhow::anyhow!("strategy manifests: {e}"))?;
    let daily_versions: Vec<_> = all
        .into_iter()
        .filter(|m| {
            DAILY_IMPLEMENTATIONS.contains(&m.implementation.as_str())
                || POOLED_IMPLEMENTATIONS.contains(&m.implementation.as_str())
        })
        .collect();
    let manifests: Vec<_> = if args.versions.is_empty() {
        daily_versions
    } else {
        let mut picked = Vec::new();
        for v in &args.versions {
            let m = daily_versions
                .iter()
                .find(|m| &m.strategy_version_id == v)
                .ok_or_else(|| anyhow::anyhow!("{v} is not a daily Market strategy version"))?;
            picked.push(m.clone());
        }
        picked
    };
    if manifests.is_empty() {
        anyhow::bail!("no daily Market strategy version to calibrate");
    }
    let (pooled, manifests): (Vec<_>, Vec<_>) = manifests
        .into_iter()
        .partition(|m| POOLED_IMPLEMENTATIONS.contains(&m.implementation.as_str()));
    let calendar: Vec<NaiveDate> = days
        .values()
        .flat_map(|v| v.iter().map(|b| b.start.date_naive()))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let (Some(first), Some(last)) = (calendar.first().copied(), calendar.last().copied()) else {
        anyhow::bail!("no daily bars to calibrate on");
    };
    let universe_size = u32::try_from(days.len())?;

    let measured = crate::calibrate::measured_slippage(pool, args.tenant, args.fills).await?;
    // Per symbol, the cost model from its stored spread samples (none: the default).
    let mut t = tx::scoped_read(pool, args.tenant).await?;
    let feed = FEED.to_string();
    let mut costs = BTreeMap::new();
    for (symbol, bars) in days {
        let samples =
            storage::spread::samples(&mut t, args.connection, symbol, first, last).await?;
        let closes: Vec<Decimal> = bars.iter().map(|b| b.close).collect();
        let median_close = median(closes).unwrap_or(Decimal::ZERO);
        costs.insert(symbol.clone(), (samples, median_close));
    }
    t.commit().await?;

    let peers: Vec<(&str, &[market::Bar])> = days
        .iter()
        .map(|(s, b)| (s.as_str(), b.as_slice()))
        .collect();
    let mut pairs = Vec::new();
    for (symbol, bars) in days {
        let (samples, median_close) = &costs[symbol];
        for m in &manifests {
            pairs.push(DailyPair {
                symbol,
                manifest: m,
                days: bars,
                peers: &peers,
                cost: measured(calibration::cost::cost_model(
                    samples,
                    *median_close,
                    m.cost_assumptions.fee_per_execution,
                )),
                feed: &feed,
                universe_size,
            });
        }
    }

    // The Bonferroni family counts every unexpired lineage whose evaluation window overlaps this
    // job's (intraday ones included): more lineages only raise the bar.
    let weeks: Vec<NaiveDate> = calendar
        .iter()
        .map(|d| daily::week_of(*d))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let n = (params.selection_sessions + params.evaluation_sessions) as usize;
    let win = &weeks[weeks.len().saturating_sub(n)..];
    let (eval_from, eval_to) = match calibration::stats::split(win, &params) {
        Some(sp) => (
            sp.evaluation.first().copied().unwrap_or(last),
            sp.evaluation.last().copied().unwrap_or(last),
        ),
        None => (
            win.get((win.len() / 3).max(1)).copied().unwrap_or(last),
            last,
        ),
    };
    let excluding: Vec<(String, String)> = pairs
        .iter()
        .map(|p| (p.symbol.to_owned(), p.manifest.strategy_version_id.clone()))
        .collect();
    let prior_family = {
        let mut t = tx::scoped_read(pool, args.tenant).await?;
        let n = cal::family_for(&mut t, eval_from, eval_to, &excluding, now).await?;
        // Unexpired pooled lineages count too: more lineages only raise the bar.
        let pooled_lineages: i64 = sqlx::query_scalar(
            "SELECT count(DISTINCT (strategy_version_id, label_group))
               FROM desk.pooled_calibration
              WHERE tenant_id = desk.current_tenant() AND valid_until > $1",
        )
        .bind(now)
        .fetch_one(&mut *t)
        .await?;
        t.commit().await?;
        n + u32::try_from(pooled_lineages)?
    };

    let mut report = CalibrateReport::default();
    // A calendar of fewer than two weeks cannot be split: every pair is too little data.
    if weeks.len() < 2 {
        for p in &pairs {
            report.pairs.push(empty_report(p));
        }
        return Ok(report);
    }
    let bodies = if pairs.is_empty() {
        Vec::new()
    } else {
        daily::calibrate(&pairs, &params, args.seed, prior_family, &calendar)
            .map_err(|e| anyhow::anyhow!("calibrate daily: {e}"))?
    };
    // D-P: each pooled version once over every symbol with bars (the recorded group, ascending),
    // with the widest member cost model. Stored apart, paper only, never approved.
    let members: Vec<(&str, &[market::Bar])> = days
        .iter()
        .map(|(s, b)| (s.as_str(), b.as_slice()))
        .collect();
    if !pooled.is_empty() && members.len() < 2 && manifests.is_empty() {
        anyhow::bail!("a pooled calibration needs at least two symbols with daily bars");
    }
    if !pooled.is_empty() && members.len() >= 2 {
        let symbols: Vec<String> = days.keys().cloned().collect();
        let mut pools = Vec::new();
        for m in &pooled {
            let Some(cost) = days
                .keys()
                .map(|s| {
                    let (samples, median_close) = &costs[s];
                    measured(calibration::cost::cost_model(
                        samples,
                        *median_close,
                        m.cost_assumptions.fee_per_execution,
                    ))
                })
                .max_by_key(|c| c.half_spread_bp + c.slippage_bp)
            else {
                continue;
            };
            pools.push(calibration::pool::Pool {
                manifest: m,
                members: &members,
                cost,
                feed: &feed,
                universe_size,
            });
        }
        let pooled_bodies =
            // this job's single-symbol passes join the pooled family
            calibration::pool::calibrate(
                &pools,
                &params,
                args.seed,
                prior_family + bodies.iter().filter(|b| b.model_support).count() as u32,
                &calendar,
            )
                .map_err(|e| anyhow::anyhow!("calibrate pooled: {e}"))?;
        for body in &pooled_bodies {
            let created = if args.dry_run {
                false
            } else {
                let mut t = tx::scoped(pool, args.tenant).await?;
                let (_, created) =
                    storage::pooled_calibration::insert(&mut t, args.connection, &symbols, body)
                        .await?;
                t.commit().await?;
                created
            };
            report.pairs.push(PairReport {
                label: body.label(),
                symbol: body.symbol.clone(),
                strategy_version_id: body.strategy_version_id.clone(),
                trades: body.sample_size,
                ev_net: body.ev_net,
                lower_bound: body.lower_bound,
                es95: body.es95,
                score_bp: score_bp(body),
                model_support: body.model_support,
                support_reasons: body.support_reasons.clone(),
                created,
            });
        }
    }
    for body in &bodies {
        let created = if args.dry_run {
            false
        } else {
            let mut t = tx::scoped(pool, args.tenant).await?;
            let (_, created) = cal::insert(&mut t, args.connection, body).await?;
            t.commit().await?;
            created
        };
        report.pairs.push(PairReport {
            label: body.label(),
            symbol: body.symbol.clone(),
            strategy_version_id: body.strategy_version_id.clone(),
            trades: body.sample_size,
            ev_net: body.ev_net,
            lower_bound: body.lower_bound,
            es95: body.es95,
            score_bp: score_bp(body),
            model_support: body.model_support,
            support_reasons: body.support_reasons.clone(),
            created,
        });
    }
    Ok(report)
}

fn empty_report(p: &DailyPair<'_>) -> PairReport {
    PairReport {
        label: "-".into(),
        symbol: p.symbol.to_string(),
        strategy_version_id: p.manifest.strategy_version_id.clone(),
        trades: 0,
        ev_net: None,
        lower_bound: None,
        es95: None,
        score_bp: None,
        model_support: false,
        support_reasons: vec!["too_little_data".into()],
        created: false,
    }
}

/// The median, rounded half-even to 0.01; `None` when empty.
fn median(mut v: Vec<Decimal>) -> Option<Decimal> {
    if v.is_empty() {
        return None;
    }
    v.sort();
    let n = v.len();
    let m = if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / Decimal::TWO
    };
    Some(m.round_dp_with_strategy(2, rust_decimal::RoundingStrategy::MidpointNearestEven))
}
