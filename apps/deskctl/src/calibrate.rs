//! `deskctl calibrate` (market calibration, package D owns this file). P0 ships the command line
//! shape of design 7.4 and a body that fails closed: nothing is computed or stored until D fills it in.
use anyhow::bail;
use chrono::NaiveDate;
use clap::{Args, Subcommand};

#[derive(Args, Debug, Clone, PartialEq)]
pub struct CalibrateCmd {
    #[command(subcommand)]
    pub action: Option<CalibrateAction>,
    /// Symbols to calibrate (default: the connection's universe).
    #[arg(long, value_delimiter = ',')]
    pub symbols: Vec<String>,
    /// Strategy versions (default: every Market manifest).
    #[arg(long, value_delimiter = ',')]
    pub versions: Vec<String>,
    #[arg(long)]
    pub from: Option<NaiveDate>,
    #[arg(long)]
    pub to: Option<NaiveDate>,
    #[arg(long)]
    pub connection: Option<String>,
    #[arg(long, value_parser = ["alpaca-paper", "alpaca-live"], default_value = "alpaca-paper")]
    pub gateway: String,
    #[arg(long, default_value_t = 42)]
    pub seed: u64,
    #[arg(long, default_value_t = 7)]
    pub valid_days: u32,
    /// Use only bars already stored.
    #[arg(long)]
    pub no_backfill: bool,
    /// Compute and print; store nothing.
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Subcommand, Debug, Clone, PartialEq)]
pub enum CalibrateAction {
    /// List stored calibrations.
    List {
        #[arg(long)]
        symbol: Option<String>,
    },
}

/// Calendar days of history asked for when `--from` is omitted: about 180 sessions (calib@2) plus
/// weekends and holidays.
const DEFAULT_LOOKBACK_DAYS: u64 = 270;

fn dec_or_dash<T: std::fmt::Display>(v: Option<T>) -> String {
    v.map_or_else(|| "-".into(), |d| d.to_string())
}

/// One printed table row per pair (design 7.4 step 5).
pub fn format_row(p: &account_worker::calibrate::PairReport) -> String {
    let support = if p.model_support {
        "yes".to_owned()
    } else if p.support_reasons.is_empty() {
        "no".to_owned()
    } else {
        format!("no ({})", p.support_reasons.join(","))
    };
    format!(
        "{:<12} {:<6} {:<28} {:>6} {:>10} {:>10} {:>10} {:>9} {}",
        p.label,
        p.symbol,
        p.strategy_version_id,
        p.trades,
        dec_or_dash(p.ev_net),
        dec_or_dash(p.lower_bound),
        dec_or_dash(p.es95),
        dec_or_dash(p.score_bp),
        support
    )
}

pub fn header() -> String {
    format!(
        "{:<12} {:<6} {:<28} {:>6} {:>10} {:>10} {:>10} {:>9} {}",
        "label", "symbol", "version", "trades", "ev_net", "lower", "es95", "score_bp", "support"
    )
}

pub async fn run(cmd: CalibrateCmd) -> anyhow::Result<()> {
    if cmd.seed > i64::MAX as u64 {
        bail!("--seed must be at most {}", i64::MAX);
    }
    let cfg = account_worker::WorkerConfig::from_env_for(Some(cmd.gateway.as_str()))?;
    if let Some(CalibrateAction::List { symbol }) = cmd.action {
        let ctx =
            account_worker::calibrate::context(&cfg, cmd.connection.as_deref(), false).await?;
        let views = account_worker::calibrate::list(&ctx.pool, ctx.tenant, symbol).await?;
        println!(
            "{:<12} {:<6} {:<28} {:<14} {:>6} {:>10} valid_until",
            "label", "symbol", "version", "status", "trades", "lower"
        );
        for v in views {
            println!(
                "{:<12} {:<6} {:<28} {:<14} {:>6} {:>10} {}",
                v.row.label,
                v.row.symbol,
                v.row.strategy_version_id,
                serde_json::to_value(v.status)?.as_str().unwrap_or("?"),
                v.row.sample_size,
                dec_or_dash(v.row.lower_bound),
                v.row.valid_until.to_rfc3339()
            );
        }
        ctx.pool.close().await;
        return Ok(());
    }
    let ctx = account_worker::calibrate::context(&cfg, cmd.connection.as_deref(), !cmd.no_backfill)
        .await?;
    let to = cmd.to.unwrap_or_else(|| chrono::Utc::now().date_naive());
    let from = cmd
        .from
        .unwrap_or_else(|| to - chrono::Days::new(DEFAULT_LOOKBACK_DAYS));
    if !cmd.no_backfill {
        backfill_news(&cfg, &ctx, &cmd.symbols, from, to).await;
    }
    let args = account_worker::calibrate::CalibrateArgs {
        tenant: ctx.tenant,
        connection: ctx.connection,
        symbols: cmd.symbols,
        versions: cmd.versions,
        from,
        to,
        seed: cmd.seed,
        valid_days: cmd.valid_days,
        backfill: !cmd.no_backfill,
        dry_run: cmd.dry_run,
    };
    eprintln!(
        "warning: survivorship: the universe is the connection's allowlist, chosen by the owner; \
         delisted symbols are absent and the calibration cannot correct for it"
    );
    let report = account_worker::calibrate::run_measured(
        &ctx.pool,
        ctx.data.clone(),
        &ctx.strategies_dir,
        args,
        Some(ctx.fills),
    )
    .await;
    ctx.pool.close().await;
    let report = report?;
    println!("bars stored: {}", report.bars_stored);
    println!("{}", header());
    for p in &report.pairs {
        println!("{}", format_row(p));
    }
    if cmd.dry_run {
        println!("dry run: nothing stored");
    }
    // "No pair has support" is a normal result; only a data or storage error exits non-zero.
    Ok(())
}

/// News history for the symbols and window about to be calibrated (finding-edge 4.1), a day
/// before `from` too (pre-open stories count at the open). A failure warns and the calibration
/// goes on with the news already stored. Alpaca news history has never been exercised against the
/// real service.
async fn backfill_news(
    cfg: &account_worker::WorkerConfig,
    ctx: &account_worker::calibrate::Context,
    symbols: &[String],
    from: NaiveDate,
    to: NaiveDate,
) {
    let run = async {
        let client = account_worker::news_backfill::alpaca_client(cfg)?;
        let symbols = if symbols.is_empty() {
            let mut t = storage::tx::scoped_read(&ctx.pool, ctx.tenant).await?;
            let u = storage::market_data::universe(&mut t, ctx.connection).await?;
            t.commit().await?;
            u.symbols().to_vec()
        } else {
            symbols.iter().map(|s| s.trim().to_uppercase()).collect()
        };
        let midnight = |d: NaiveDate| d.and_hms_opt(0, 0, 0).expect("midnight").and_utc();
        account_worker::news_backfill::backfill(
            &ctx.pool,
            ctx.tenant,
            ctx.connection,
            &client,
            &symbols,
            midnight(from - chrono::Days::new(1)),
            midnight(to + chrono::Days::new(1)),
        )
        .await
    };
    match run.await {
        Ok(r) => eprintln!(
            "news backfill: {} calls, {} items read, {} new rows",
            r.calls, r.read, r.stored
        ),
        Err(e) => eprintln!(
            "warning: news backfill failed ({e}); calibrating with the news already stored"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use account_worker::calibrate::PairReport;

    fn row(support: bool, reasons: &[&str]) -> PairReport {
        PairReport {
            label: "cal-3fa9c2e1".into(),
            symbol: "AAPL".into(),
            strategy_version_id: "ema-crossover@1".into(),
            trades: 84,
            ev_net: Some("4.12".parse().unwrap()),
            lower_bound: None,
            es95: Some("10.00".parse().unwrap()),
            score_bp: Some("15.00".parse().unwrap()),
            model_support: support,
            support_reasons: reasons.iter().map(|s| (*s).to_owned()).collect(),
            created: true,
        }
    }

    #[test]
    fn a_row_shows_the_numbers_and_the_reasons() {
        let ok = format_row(&row(true, &[]));
        assert!(ok.contains("cal-3fa9c2e1") && ok.contains("4.12") && ok.ends_with("yes"));
        let no = format_row(&row(false, &["too_few_trades", "stale"]));
        assert!(no.ends_with("no (too_few_trades,stale)"), "{no}");
        // An absent statistic prints as a dash, never as zero.
        assert!(no.contains(" - "), "{no}");
    }
}
