//! `deskctl market discover [--connection C] [--dry-run]` (real desk 7.3; package D owns this
//! file): one discovery scan in process with the worker's configuration
//! (`account_worker::discovery::run_scan`), printed as a table like `deskctl calibrate`. It never
//! starts a run, approves anything or sends an order. The Alpaca screener, snapshot and asset
//! endpoints have never been exercised against the real service.
use account_worker::discovery::{run_scan, ScanReport};
use account_worker::ingest::IngestConfig;
use brokers::alpaca_screener::CandidateSource;
use std::sync::Arc;

fn dash<T: std::fmt::Display>(v: Option<T>) -> String {
    v.map_or_else(|| "-".into(), |d| d.to_string())
}

pub fn print(report: &ScanReport) {
    println!(
        "scan {}  considered {}  passed_filter {}  calibrated {}  with_edge {}",
        dash(report.scan_id),
        report.considered,
        report.passed_filter,
        report.calibrated,
        report.with_edge
    );
    println!(
        "{:>4} {:<8} {:<9} {:<22} {:>12} {:>16} {:>9} {:<24} {:>9}",
        "rank",
        "symbol",
        "state",
        "reason",
        "last",
        "prev_dollar_vol",
        "spread_bp",
        "version",
        "score_bp"
    );
    for c in &report.candidates {
        println!(
            "{:>4} {:<8} {:<9} {:<22} {:>12} {:>16} {:>9} {:<24} {:>9}",
            c.rank,
            c.symbol,
            c.state,
            dash(c.reason_code.as_deref()),
            dash(c.last_price),
            dash(c.prev_dollar_volume),
            dash(c.spread_bp),
            dash(c.strategy_version_id.as_deref()),
            dash(c.score_bp)
        );
    }
}

pub async fn run(connection: Option<String>, dry_run: bool) -> anyhow::Result<()> {
    let gateway = std::env::var("DESK_GATEWAY").unwrap_or_else(|_| "alpaca-paper".into());
    let cfg = account_worker::WorkerConfig::from_env_for(Some(gateway.as_str()))?;
    let ctx = account_worker::calibrate::context(&cfg, connection.as_deref(), true).await?;
    let data = ctx
        .data
        .clone()
        .ok_or_else(|| anyhow::anyhow!("discovery needs the venue's data client"))?;
    let source: Arc<dyn CandidateSource> = data.clone();
    let ingest = IngestConfig::new(ctx.tenant, ctx.connection);
    // Same single-flight lock as the worker: never two scans of one connection at once.
    let mut lock = ctx.pool.acquire().await?;
    let key = account_worker::discovery::scan_lock_key(ctx.connection);
    if !dry_run && !storage::discovery::try_scan_lock(&mut lock, &key).await? {
        anyhow::bail!("a discovery scan of this connection is already running; try again shortly");
    }
    let report = run_scan(
        &ctx.pool,
        &ingest,
        source,
        Some(data),
        chrono::Utc::now(),
        dry_run,
    )
    .await;
    if !dry_run {
        let _ = storage::discovery::release_scan_lock(&mut lock, &key).await;
    }
    drop(lock);
    ctx.pool.close().await;
    let report = report?;
    if dry_run {
        println!("dry run: nothing stored");
    } else if report.scan_id.is_none() {
        println!("a scan already exists for this session date: nothing stored");
    }
    print(&report);
    Ok(())
}
