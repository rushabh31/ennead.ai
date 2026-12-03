//! `deskctl calibrate-daily` (finding-edge 5.3, decision D-S part 1): backfill about five years of
//! adjusted IEX daily bars and run the daily-bar calibration (`calib-d@1`). It writes daily bars
//! and calibrations only; it never starts a run, approves anything or sends an order, and a
//! `calib-d@1` calibration never scores a run. Alpaca daily history (depth, adjustment) has never
//! been exercised against the real service.
use clap::Args;

#[derive(Args, Debug, Clone, PartialEq)]
pub struct CalibrateDailyCmd {
    /// Symbols (default: the connection's universe); the sector peer group is always added.
    #[arg(long, value_delimiter = ',')]
    pub symbols: Vec<String>,
    /// Daily strategy versions (default: every daily Market version).
    #[arg(long, value_delimiter = ',')]
    pub versions: Vec<String>,
    /// First session (default: `--to` minus about five years).
    #[arg(long)]
    pub from: Option<chrono::NaiveDate>,
    /// Last session (default: yesterday, UTC).
    #[arg(long)]
    pub to: Option<chrono::NaiveDate>,
    #[arg(long)]
    pub connection: Option<String>,
    #[arg(long, value_parser = ["alpaca-paper", "alpaca-live"], default_value = "alpaca-paper")]
    pub gateway: String,
    #[arg(long, default_value_t = 42)]
    pub seed: u64,
    #[arg(long, default_value_t = 7)]
    pub valid_days: u32,
    /// Use only daily bars already stored.
    #[arg(long)]
    pub no_backfill: bool,
    /// Compute and print; store no calibration.
    #[arg(long)]
    pub dry_run: bool,
}

/// About five years of calendar days.
const DEFAULT_LOOKBACK_DAYS: u64 = 5 * 365 + 1;

pub async fn run(cmd: CalibrateDailyCmd) -> anyhow::Result<()> {
    let cfg = account_worker::WorkerConfig::from_env_for(Some(cmd.gateway.as_str()))?;
    let ctx = account_worker::calibrate::context(&cfg, cmd.connection.as_deref(), !cmd.no_backfill)
        .await?;
    let result = job(&cmd, &ctx).await;
    ctx.pool.close().await;
    let report = result?;
    println!("daily bars stored: {}", report.bars_stored);
    println!("{}", crate::calibrate::header());
    for p in &report.pairs {
        println!("{}", crate::calibrate::format_row(p));
    }
    if cmd.dry_run {
        println!("dry run: no calibration stored");
    }
    Ok(())
}

async fn job(
    cmd: &CalibrateDailyCmd,
    ctx: &account_worker::calibrate::Context,
) -> anyhow::Result<account_worker::calibrate::CalibrateReport> {
    use account_worker::calibrate_daily as daily;
    let today = chrono::Utc::now().date_naive();
    let to = cmd.to.unwrap_or(today - chrono::Days::new(1));
    let from = cmd
        .from
        .unwrap_or_else(|| to - chrono::Days::new(DEFAULT_LOOKBACK_DAYS));
    if from > to {
        anyhow::bail!("--from {from} is after --to {to}");
    }
    let universe = daily::universe_symbols(&ctx.pool, ctx.tenant, ctx.connection).await?;
    let symbols = daily::job_symbols(&cmd.symbols, &universe);
    let mut stored = 0;
    if !cmd.no_backfill {
        let data = ctx.data.as_deref().ok_or_else(|| {
            anyhow::anyhow!("backfill needs a data client (or pass --no-backfill)")
        })?;
        stored = daily::backfill(
            &ctx.pool,
            data,
            ctx.tenant,
            ctx.connection,
            &symbols,
            from,
            to,
        )
        .await?;
    }
    let days = daily::load(&ctx.pool, ctx.tenant, ctx.connection, &symbols, from, to).await?;
    eprintln!(
        "warning: survivorship: the symbols are today's list; delisted symbols are absent and the \
         calibration cannot correct for it"
    );
    let args = daily::CalibrateDailyArgs {
        tenant: ctx.tenant,
        connection: ctx.connection,
        versions: cmd.versions.clone(),
        seed: cmd.seed,
        valid_days: cmd.valid_days,
        dry_run: cmd.dry_run,
    };
    let mut report = daily::run(&ctx.pool, &ctx.strategies_dir, args, &days).await?;
    report.bars_stored = stored;
    Ok(report)
}
