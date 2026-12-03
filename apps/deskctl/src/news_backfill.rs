//! `deskctl market news-backfill` (finding-edge 4.1): store Alpaca news history for the symbols a
//! calibration will replay, one symbol and one week per call. It writes `news_item` rows only;
//! it never starts a run, approves anything or sends an order. Alpaca news history (depth, rate)
//! has never been exercised against the real service.
use chrono::{NaiveDate, TimeZone, Utc};
use clap::Args;

#[derive(Args, Debug, Clone, PartialEq)]
pub struct NewsBackfillCmd {
    /// Symbols (default: the connection's universe).
    #[arg(long, value_delimiter = ',')]
    pub symbols: Vec<String>,
    /// First day, UTC (default: `--to` minus 270 days, the calibration's default lookback).
    #[arg(long)]
    pub from: Option<NaiveDate>,
    /// Last day, UTC, inclusive (default: today).
    #[arg(long)]
    pub to: Option<NaiveDate>,
    #[arg(long)]
    pub connection: Option<String>,
    #[arg(long, value_parser = ["alpaca-paper", "alpaca-live"], default_value = "alpaca-paper")]
    pub gateway: String,
}

/// Matches `calibrate::DEFAULT_LOOKBACK_DAYS`.
const DEFAULT_LOOKBACK_DAYS: u64 = 270;

pub async fn run(cmd: NewsBackfillCmd) -> anyhow::Result<()> {
    let cfg = account_worker::WorkerConfig::from_env_for(Some(cmd.gateway.as_str()))?;
    // Built first: a live gateway without DESK_LIVE_TRADING is refused before any database work.
    let client = account_worker::news_backfill::alpaca_client(&cfg)?;
    let ctx = account_worker::calibrate::context(&cfg, cmd.connection.as_deref(), false).await?;
    let to = cmd.to.unwrap_or_else(|| Utc::now().date_naive());
    let from = cmd
        .from
        .unwrap_or_else(|| to - chrono::Days::new(DEFAULT_LOOKBACK_DAYS));
    if from > to {
        anyhow::bail!("--from {from} is after --to {to}");
    }
    let midnight = |d: NaiveDate| Utc.from_utc_datetime(&d.and_hms_opt(0, 0, 0).expect("midnight"));
    let symbols = if cmd.symbols.is_empty() {
        let mut t = storage::tx::scoped_read(&ctx.pool, ctx.tenant).await?;
        let u = storage::market_data::universe(&mut t, ctx.connection).await?;
        t.commit().await?;
        u.symbols()
    } else {
        cmd.symbols
    };
    let report = account_worker::news_backfill::backfill(
        &ctx.pool,
        ctx.tenant,
        ctx.connection,
        &client,
        &symbols,
        midnight(from),
        midnight(to + chrono::Days::new(1)),
    )
    .await;
    ctx.pool.close().await;
    let report = report?;
    println!(
        "news backfill {from}..{to}, {} symbols: {} calls, {} items read, {} new rows",
        symbols.len(),
        report.calls,
        report.read,
        report.stored
    );
    Ok(())
}
