//! `deskctl`: serve, worker, migrate and health run in the containers; init, doctor, replay,
//! receipt, reconcile, connection, breaks, backup and restore run on the host against the local
//! Compose stack.
mod api;
mod calibrate;
mod calibrate_daily;
mod compose;
mod discover;
mod init;
mod live;
mod migrate;
mod news_backfill;

use anyhow::{bail, Context};
use clap::{Parser, Subcommand};
use compose::Compose;
use domain::enums::RunVariant;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use tokio_util::sync::CancellationToken;

#[derive(Parser)]
#[command(name = "deskctl", version, about = "Agent Trading Desk control")]
struct Cli {
    /// Directory holding compose.yaml, release.lock, .env and secrets (host commands).
    #[arg(long, global = true, env = "DESK_DEPLOY_DIR", default_value = "deploy")]
    deploy_dir: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the API and web UI.
    Serve {
        #[arg(long)]
        listen: Option<SocketAddr>,
    },
    /// Run the account worker. `alpaca-live` without DESK_LIVE_TRADING=enabled starts in
    /// exits-only mode: it routes only stops, exits, cancels and flatten for existing live
    /// exposure, never entries (it idles when there is none).
    Worker {
        #[arg(long, value_parser = ["simulator", "alpaca-paper", "alpaca-live", "robinhood-mcp"])]
        gateway: Option<String>,
    },
    /// Apply migrations and optionally load data.
    Migrate {
        /// Create the application roles with the passwords in the secret files.
        #[arg(long)]
        bootstrap_roles: bool,
        /// Stop after the roles (restore).
        #[arg(long, requires = "bootstrap_roles")]
        roles_only: bool,
        #[arg(long)]
        load_reference: bool,
        #[arg(long, group = "dataset")]
        seed: bool,
        /// Real desk 3.2: `demo` is `--load-reference --seed`; `real` loads strategy versions and
        /// bootstraps a workspace with no fixture evidence, marks or run. A kind mismatch with the
        /// database changes no data, warns and exits 0.
        #[arg(long, group = "dataset", conflicts_with = "load_reference", value_parser = ["demo", "real"])]
        workspace: Option<String>,
        /// Store this file's content as the one-use setup token (with --seed or --workspace).
        #[arg(long, requires = "dataset")]
        setup_token_file: Option<PathBuf>,
        /// Owner connection.
        #[arg(long, env = "DATABASE_URL", hide_env_values = true)]
        database_url: Option<String>,
    },
    /// Check the API.
    Health {
        #[arg(long)]
        local: bool,
    },
    /// Generate secrets and configuration for a new local installation.
    Init {
        #[arg(long, default_value = "paper")]
        mode: String,
        #[arg(long, default_value = "127.0.0.1")]
        bind: String,
    },
    /// Show the health report; non-zero exit on any unhealthy item.
    Doctor,
    /// Replay a fixture session unattended and print its economic event digest.
    Replay {
        fixture_dir: PathBuf,
        #[arg(long, default_value_t = 42)]
        seed: i64,
        #[arg(long, default_value = "baseline")]
        variant: RunVariant,
        /// Answer the decision as the operator: approve at this stop (an exact plan grid point;
        /// the replay mandate then reviews every proposal). Omitted: the crew stop.
        #[arg(long, value_name = "PRICE")]
        approve_stop: Option<domain::Decimal>,
        /// With the approval, this Target 2 (an exact grid point). Omitted: the crew target.
        #[arg(long, value_name = "PRICE")]
        approve_target2: Option<domain::Decimal>,
    },
    /// Export a run receipt.
    Receipt {
        /// The newest finished run (the default).
        #[arg(long, conflicts_with = "run")]
        latest: bool,
        #[arg(long)]
        run: Option<String>,
        #[arg(long, value_parser = ["json"], default_value = "json")]
        format: String,
    },
    /// Reconcile the paper account; --confirm enables broker egress.
    Reconcile {
        #[arg(long)]
        confirm: bool,
    },
    /// Resume new entries on a paused paper account.
    Resume {
        /// The account (default: the only enabled paper account).
        #[arg(long)]
        account: Option<String>,
        /// Why entries may start again.
        #[arg(long, value_parser = clap::builder::NonEmptyStringValueParser::new())]
        reason: String,
    },
    /// Choose where the paper account's orders go.
    Connection {
        #[command(subcommand)]
        action: ConnectionAction,
    },
    /// List reconciliation breaks, or resolve one.
    Breaks {
        /// Limit to this account (default: every paper account and the live account).
        #[arg(long, global = true)]
        account: Option<String>,
        /// Include resolved breaks.
        #[arg(long)]
        all: bool,
        #[command(subcommand)]
        action: Option<BreaksAction>,
    },
    /// Market calibration: replay Market strategies over stored history and store the result.
    /// Writes calibrations only; it never starts a run, approves anything or sends an order.
    Calibrate(calibrate::CalibrateCmd),
    /// Daily-bar calibration (calib-d@1): backfill adjusted IEX daily bars and calibrate the daily
    /// strategies. Calibration only; it never starts a run, approves anything or sends an order.
    CalibrateDaily(calibrate_daily::CalibrateDailyCmd),
    /// Real market data (BE-MARKET): the universe and feed status of an Alpaca connection, and
    /// one ingest poll. Nothing here places an order.
    Market {
        #[command(subcommand)]
        action: MarketAction,
    },
    /// Read-only pre-flight of the Alpaca live account (GET only: account, configuration,
    /// positions, clock). Prints the account id suffix, status, no_shorting, cash and the position
    /// count; never a key. It sends nothing and unlocks nothing.
    LiveCheck {
        /// Live key id file (default: DESK_ALPACA_LIVE_KEY_ID_FILE, else secrets/alpaca_live_key_id
        /// in the deploy directory).
        #[arg(long, env = "DESK_ALPACA_LIVE_KEY_ID_FILE")]
        key_id_file: Option<PathBuf>,
        /// Live secret file (default: DESK_ALPACA_LIVE_SECRET_FILE, else
        /// secrets/alpaca_live_secret in the deploy directory).
        #[arg(long, env = "DESK_ALPACA_LIVE_SECRET_FILE")]
        secret_file: Option<PathBuf>,
    },
    /// Live access operator actions. There is no unlock: only a person types GO LIVE in the app.
    Live {
        #[command(subcommand)]
        action: LiveAction,
    },
    /// The live worker's lease, the open live venue break and the build, from the health report;
    /// non-zero exit when any is unhealthy. `--local` is the container healthcheck.
    WorkerHealth {
        /// Inside the live worker container: read the live writer lease from the database.
        #[arg(long)]
        local: bool,
    },
    /// Back up the database and the evidence volume.
    Backup { dir: PathBuf },
    /// Restore a backup into a new stack, with egress disabled.
    Restore { dir: PathBuf },
    #[command(hide = true)]
    SessionToken,
    #[command(hide = true)]
    RegisterSetupToken {
        file: PathBuf,
        #[arg(long, env = "DATABASE_URL", hide_env_values = true)]
        database_url: Option<String>,
    },
}

#[derive(Subcommand)]
enum LiveAction {
    /// Revoke live authority now (the same as Revoke in the app): entries stop, unfilled entry
    /// orders are cancelled, stops and exits keep routing, positions are not sold.
    Revoke {
        /// Why (10 to 500 characters).
        #[arg(long, value_parser = reason)]
        reason: String,
    },
}

#[derive(Subcommand)]
enum ConnectionAction {
    /// Switch between the local simulator and the set-up Alpaca paper connection. Refused while
    /// positions, orders, reservations or critical breaks are open.
    Switch {
        #[arg(long, value_parser = ["simulator", "alpaca"])]
        to: String,
        /// Why (10 to 500 characters).
        #[arg(long, value_parser = reason)]
        reason: String,
    },
    /// Save the Alpaca paper connection's setup (paper only; safe to run again).
    SavePaperSetup,
}

#[derive(Subcommand)]
enum MarketAction {
    /// The symbols a connection may ingest and trade in Market runs.
    Universe {
        #[command(subcommand)]
        action: UniverseAction,
    },
    /// Real desk 7.3: run one discovery scan in process and print the ranked list. It never
    /// starts a run, approves anything or sends an order.
    Discover {
        /// The connection (default: the paper account's Alpaca connection).
        #[arg(long)]
        connection: Option<String>,
        /// Write nothing; print what the scan would record.
        #[arg(long)]
        dry_run: bool,
    },
    /// Per-feed poll status of a connection (diagnostics; entries check freshness themselves).
    Status {
        /// The connection (default: the paper account's Alpaca connection).
        #[arg(long)]
        connection: Option<String>,
    },
    /// One ingest poll of the worker's market connections, with the worker's configuration
    /// (`DESK_MARKET_DATA`, the venue's data credential files, `DESK_LIVE_TRADING` for live).
    PollOnce {
        #[arg(long, value_parser = ["alpaca-paper", "alpaca-live"], default_value = "alpaca-paper")]
        gateway: String,
    },
    /// Store Alpaca news history for the symbols a calibration replays (one symbol, one week a
    /// call). Writes news rows only; never starts a run or sends an order.
    NewsBackfill(news_backfill::NewsBackfillCmd),
}

#[derive(Subcommand)]
enum UniverseAction {
    /// Replace the connection's allowlist of venue symbols.
    Set {
        #[arg(required = true)]
        symbols: Vec<String>,
        #[arg(long)]
        connection: Option<String>,
        /// Quote age beyond which the data counts as stale.
        #[arg(long)]
        max_quote_age_ms: Option<i32>,
    },
    /// Show the connection's allowlist.
    Show {
        #[arg(long)]
        connection: Option<String>,
    },
}

#[derive(Subcommand)]
enum BreaksAction {
    /// Resolve an open break by operator decision.
    Dispose {
        break_id: uuid::Uuid,
        #[arg(long, value_parser = ["acknowledged", "booked_correction", "venue_confirmed", "written_off"])]
        disposition: String,
        /// Why (10 to 500 characters).
        #[arg(long, value_parser = reason)]
        reason: String,
    },
}

fn reason(text: &str) -> Result<String, String> {
    if text.trim().chars().count() >= 10 && text.chars().count() <= 500 {
        Ok(text.to_owned())
    } else {
        Err("must be 10 to 500 characters".into())
    }
}

/// Cancelled on SIGINT or SIGTERM.
fn shutdown_token() -> anyhow::Result<CancellationToken> {
    use tokio::signal::unix::{signal, SignalKind};
    let token = CancellationToken::new();
    let mut term = signal(SignalKind::terminate()).context("install SIGTERM handler")?;
    let cancel = token.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = term.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
        cancel.cancel();
    });
    Ok(token)
}

/// R-H 11: the API and the worker must connect as their own application role. A superuser or a
/// role with BYPASSRLS skips row-level security, so tenancy would rest on the code alone.
async fn ensure_unprivileged(conn: &mut sqlx::PgConnection) -> anyhow::Result<()> {
    let (role, superuser, bypass): (String, bool, bool) = sqlx::query_as(
        "SELECT rolname::text, rolsuper, rolbypassrls FROM pg_roles WHERE rolname = current_user",
    )
    .fetch_one(conn)
    .await
    .context("read the database role")?;
    if superuser || bypass {
        bail!(
            "refusing to start: the database role {role:?} is {}, which skips row-level security; \
             connect as the application role (desk_api for serve, desk_worker for worker)",
            if superuser {
                "a superuser"
            } else {
                "BYPASSRLS"
            }
        );
    }
    Ok(())
}

async fn refuse_privileged_role(database_url: &str) -> anyhow::Result<()> {
    let pool = storage::connect(database_url, 1).await?;
    let mut conn = pool.acquire().await.context("connect to the database")?;
    let checked = ensure_unprivileged(&mut conn).await;
    drop(conn);
    pool.close().await;
    checked
}

/// Ready means the process answers and its database is migrated.
async fn health() -> anyhow::Result<()> {
    let res = reqwest::Client::new()
        .get("http://127.0.0.1:8080/v1/health")
        .timeout(std::time::Duration::from_secs(2))
        .send()
        .await?;
    if res.status() != reqwest::StatusCode::OK {
        bail!("unhealthy: HTTP {}", res.status());
    }
    let body: serde_json::Value = res.json().await?;
    if body["ready"] != true {
        bail!("not ready: {body}");
    }
    println!("ready (schema {})", body["schema_version"]);
    Ok(())
}

async fn run(cli: Cli) -> anyhow::Result<ExitCode> {
    let compose = Compose {
        deploy_dir: cli.deploy_dir,
    };
    let passed = |ok: bool| {
        if ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        }
    };
    match cli.command {
        Command::Serve { listen } => {
            let mut cfg = desk_api::ApiConfig::from_env()?;
            if let Some(listen) = listen {
                cfg.listen = listen;
            }
            refuse_privileged_role(&cfg.database_url).await?;
            desk_api::serve(cfg, shutdown_token()?).await?;
        }
        Command::Worker { gateway } => {
            let cfg = account_worker::WorkerConfig::from_env_for(gateway.as_deref())?;
            refuse_privileged_role(&cfg.database_url).await?;
            account_worker::run(cfg, shutdown_token()?).await?;
        }
        Command::Migrate {
            bootstrap_roles,
            roles_only,
            load_reference,
            seed,
            workspace,
            setup_token_file,
            database_url,
        } => {
            let workspace = workspace
                .map(|w| w.parse::<storage::discovery::WorkspaceKind>())
                .transpose()
                .map_err(anyhow::Error::msg)?;
            migrate::migrate(migrate::MigrateOptions {
                bootstrap_roles,
                roles_only,
                load_reference,
                seed,
                workspace,
                setup_token_file,
                database_url,
            })
            .await?;
        }
        Command::Health { local: true } => health().await?,
        Command::Health { local: false } => bail!("only `health --local` is available"),
        Command::Init { mode, bind } => {
            let url = init::init(&compose.deploy_dir, &mode, &bind)?;
            println!("installation created in {}", compose.deploy_dir.display());
            println!("After `docker compose up`, sign in once (valid 24 h):");
            println!("{url}");
        }
        Command::Doctor => {
            let api = api::Api::connect(&compose).await?;
            let ok = api::doctor(&api).await;
            api.close().await;
            return Ok(passed(ok?));
        }
        Command::Replay {
            fixture_dir,
            seed,
            variant,
            approve_stop,
            approve_target2,
        } => {
            let plan =
                (approve_stop.is_some() || approve_target2.is_some()).then_some(api::PlanChoice {
                    stop: approve_stop,
                    target2: approve_target2,
                });
            let api = api::Api::connect(&compose).await?;
            let result = api::replay(&api, &fixture_dir, seed, variant, plan).await;
            api.close().await;
            result?;
        }
        Command::Receipt { run, .. } => {
            let api = api::Api::connect(&compose).await?;
            let result = api::receipt(&api, run).await;
            api.close().await;
            result?;
        }
        Command::Reconcile { confirm } => {
            let api = api::Api::connect(&compose).await?;
            let ok = api::reconcile(&api, confirm).await;
            api.close().await;
            return Ok(passed(ok?));
        }
        Command::Resume { account, reason } => {
            let api = api::Api::connect(&compose).await?;
            let result = api::resume(&api, account, &reason).await;
            api.close().await;
            result?;
        }
        Command::Connection {
            action: ConnectionAction::Switch { to, reason },
        } => {
            let api = api::Api::connect(&compose).await?;
            let result = api::switch_connection(&api, &to, &reason).await;
            api.close().await;
            result?;
        }
        Command::Connection {
            action: ConnectionAction::SavePaperSetup,
        } => {
            let api = api::Api::connect(&compose).await?;
            let result = api::save_paper_setup(&api).await;
            api.close().await;
            result?;
        }
        Command::Breaks {
            account,
            all,
            action,
        } => {
            let api = api::Api::connect(&compose).await?;
            let result = match action {
                None => api::breaks(&api, account, all).await,
                Some(BreaksAction::Dispose {
                    break_id,
                    disposition,
                    reason,
                }) => api::dispose_break(&api, account, break_id, &disposition, &reason).await,
            };
            api.close().await;
            result?;
        }
        Command::Calibrate(cmd) => calibrate::run(cmd).await?,
        Command::CalibrateDaily(cmd) => calibrate_daily::run(cmd).await?,
        Command::Market {
            action: MarketAction::PollOnce { gateway },
        } => {
            let cfg = account_worker::WorkerConfig::from_env_for(Some(gateway.as_str()))?;
            for (connection, report) in account_worker::market_poll_once(&cfg).await? {
                println!("{connection}: {report:?}");
            }
        }
        Command::Market {
            action:
                MarketAction::Discover {
                    connection,
                    dry_run,
                },
        } => discover::run(connection, dry_run).await?,
        Command::Market {
            action: MarketAction::NewsBackfill(cmd),
        } => news_backfill::run(cmd).await?,
        Command::Market { action } => {
            let api = api::Api::connect(&compose).await?;
            let result = match action {
                MarketAction::Universe {
                    action:
                        UniverseAction::Set {
                            symbols,
                            connection,
                            max_quote_age_ms,
                        },
                } => api::set_universe(&api, connection, symbols, max_quote_age_ms).await,
                MarketAction::Universe {
                    action: UniverseAction::Show { connection },
                } => api::show_universe(&api, connection).await,
                MarketAction::Status { connection } => api::market_status(&api, connection).await,
                MarketAction::PollOnce { .. }
                | MarketAction::Discover { .. }
                | MarketAction::NewsBackfill(_) => {
                    unreachable!("handled above")
                }
            };
            api.close().await;
            result?;
        }
        Command::LiveCheck {
            key_id_file,
            secret_file,
        } => {
            let secrets = compose.deploy_dir.join("secrets");
            let key_id_file = key_id_file.unwrap_or_else(|| secrets.join("alpaca_live_key_id"));
            let secret_file = secret_file.unwrap_or_else(|| secrets.join("alpaca_live_secret"));
            return Ok(passed(live::live_check(&key_id_file, &secret_file).await?));
        }
        Command::Live {
            action: LiveAction::Revoke { reason },
        } => {
            let api = api::Api::connect(&compose).await?;
            let result = api::revoke_live(&api, &reason).await;
            api.close().await;
            result?;
        }
        Command::WorkerHealth { local: true } => {
            let cfg = account_worker::WorkerConfig::from_env_for(Some("alpaca-live"))?;
            live::worker_health_local(&cfg.database_url).await?;
        }
        Command::WorkerHealth { local: false } => {
            let api = api::Api::connect(&compose).await?;
            let ok = api::worker_health(&api).await;
            api.close().await;
            return Ok(passed(ok?));
        }
        Command::Backup { dir } => compose::backup(&compose, &dir)?,
        Command::Restore { dir } => compose::restore(&compose, &dir)?,
        Command::SessionToken => migrate::session_token().await?,
        Command::RegisterSetupToken { file, database_url } => {
            migrate::register_setup_token(&file, database_url).await?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,sqlx=warn".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    match run(Cli::parse()).await {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Command, clap::Error> {
        Cli::try_parse_from([&["deskctl"], args].concat()).map(|cli| cli.command)
    }

    #[test]
    fn the_worker_accepts_the_live_gateway_but_not_unknown_ones() {
        for gateway in ["simulator", "alpaca-paper", "alpaca-live", "robinhood-mcp"] {
            assert!(
                matches!(
                    parse(&["worker", "--gateway", gateway]),
                    Ok(Command::Worker { gateway: Some(g) }) if g == gateway
                ),
                "{gateway}"
            );
        }
        assert!(parse(&["worker", "--gateway", "alpaca"]).is_err());
    }

    /// User decision D3: an `alpaca-live` worker starts without the operator flag, in exits-only
    /// mode (the config says `live_trading == false`); with the flag the config says true.
    #[test]
    fn the_live_worker_without_the_operator_flag_starts_exits_only() {
        let flag = std::env::var("DESK_LIVE_TRADING").ok();
        // The config reads the key files; the live key check needs readable, different ids.
        let dir = std::env::temp_dir().join(format!("deskctl-live-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, value) in [("paper", "P"), ("live", "L"), ("secret", "S")] {
            std::fs::write(dir.join(name), value).unwrap();
        }
        let file = |n: &str| dir.join(n).to_string_lossy().into_owned();
        let env = [
            ("DESK_ALPACA_KEY_ID_FILE", file("paper")),
            ("DESK_ALPACA_LIVE_KEY_ID_FILE", file("live")),
            ("DESK_ALPACA_LIVE_SECRET_FILE", file("secret")),
            (
                "DESK_DATABASE_URL",
                "postgres://u:p@127.0.0.1:1/d".to_string(),
            ),
        ];
        for (k, v) in &env {
            std::env::set_var(k, v);
        }
        std::env::remove_var("DESK_LIVE_TRADING");
        let off = account_worker::WorkerConfig::from_env_for(Some("alpaca-live"));
        std::env::set_var("DESK_LIVE_TRADING", "enabled");
        let on = account_worker::WorkerConfig::from_env_for(Some("alpaca-live"));
        match flag {
            Some(v) => std::env::set_var("DESK_LIVE_TRADING", v),
            None => std::env::remove_var("DESK_LIVE_TRADING"),
        }
        for (k, _) in &env {
            std::env::remove_var(k);
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!off.expect("starts without the flag").live_trading);
        assert!(on.expect("starts with the flag").live_trading);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_superuser_or_bypassrls_role_is_refused_and_the_application_roles_pass(
        pool: sqlx::PgPool,
    ) {
        let mut conn = pool.acquire().await.unwrap();
        let (superuser,): (bool,) =
            sqlx::query_as("SELECT rolsuper FROM pg_roles WHERE rolname = current_user")
                .fetch_one(&mut *conn)
                .await
                .unwrap();
        if superuser {
            let error = ensure_unprivileged(&mut conn).await.unwrap_err();
            assert!(error.to_string().contains("superuser"), "{error}");
        }
        for role in ["desk_api", "desk_worker"] {
            sqlx::query(&format!("SET ROLE {role}"))
                .execute(&mut *conn)
                .await
                .unwrap();
            ensure_unprivileged(&mut conn).await.expect(role);
            sqlx::query("RESET ROLE").execute(&mut *conn).await.unwrap();
        }
        sqlx::query("CREATE ROLE bypasser NOLOGIN BYPASSRLS")
            .execute(&mut *conn)
            .await
            .ok();
        if sqlx::query("SET ROLE bypasser")
            .execute(&mut *conn)
            .await
            .is_ok()
        {
            let error = ensure_unprivileged(&mut conn).await.unwrap_err();
            assert!(error.to_string().contains("BYPASSRLS"), "{error}");
        }
    }

    #[test]
    fn market_subcommands_parse() {
        assert!(matches!(
            parse(&["market", "universe", "set", "AAPL", "MSFT"]),
            Ok(Command::Market { action: MarketAction::Universe {
                action: UniverseAction::Set { symbols, connection: None, max_quote_age_ms: None }
            } }) if symbols == ["AAPL", "MSFT"]
        ));
        assert!(parse(&["market", "universe", "set"]).is_err());
        assert!(matches!(
            parse(&["market", "universe", "show", "--connection", "c1"]),
            Ok(Command::Market { action: MarketAction::Universe {
                action: UniverseAction::Show { connection: Some(c) }
            } }) if c == "c1"
        ));
        assert!(matches!(
            parse(&["market", "status"]),
            Ok(Command::Market {
                action: MarketAction::Status { connection: None }
            })
        ));
        assert!(matches!(
            parse(&["market", "poll-once"]),
            Ok(Command::Market { action: MarketAction::PollOnce { gateway } }) if gateway == "alpaca-paper"
        ));
        assert!(parse(&["market", "poll-once", "--gateway", "simulator"]).is_err());
    }

    #[test]
    fn live_operator_commands_parse_and_there_is_no_unlock() {
        assert!(matches!(
            parse(&["live", "revoke", "--reason", "Closing the first session."]),
            Ok(Command::Live { action: LiveAction::Revoke { reason } }) if reason == "Closing the first session."
        ));
        assert!(parse(&["live", "revoke"]).is_err());
        assert!(parse(&["live", "revoke", "--reason", "short"]).is_err());
        for args in [
            &["live", "unlock"][..],
            &["live", "unlock", "--reason", "Going live now."],
            &["live", "go-live"],
            &["unlock"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
        assert!(matches!(
            parse(&["live-check"]),
            Ok(Command::LiveCheck {
                key_id_file: None,
                secret_file: None
            })
        ));
        assert!(matches!(
            parse(&["worker-health", "--local"]),
            Ok(Command::WorkerHealth { local: true })
        ));
        assert!(matches!(
            parse(&["worker-health"]),
            Ok(Command::WorkerHealth { local: false })
        ));
    }

    #[test]
    fn breaks_lists_open_breaks_by_default() {
        assert!(matches!(
            parse(&["breaks"]),
            Ok(Command::Breaks {
                account: None,
                all: false,
                action: None
            })
        ));
        assert!(matches!(
            parse(&["breaks", "--account", "a1", "--all"]),
            Ok(Command::Breaks { account: Some(a), all: true, action: None }) if a == "a1"
        ));
    }

    #[test]
    fn a_connection_switch_names_a_paper_venue_and_a_reason() {
        let full = |to, reason| parse(&["connection", "switch", "--to", to, "--reason", reason]);
        for venue in ["simulator", "alpaca"] {
            assert!(matches!(
                full(venue, "Trade at this venue."),
                Ok(Command::Connection { action: ConnectionAction::Switch { to, .. } }) if to == venue
            ));
        }
        for venue in ["live", "alpaca-live", "robinhood_mcp"] {
            assert!(full(venue, "Trade at this venue.").is_err(), "{venue}");
        }
        assert!(full("alpaca", "short").is_err());
        assert!(parse(&["connection", "switch", "--to", "alpaca"]).is_err());
        assert!(matches!(
            parse(&["connection", "save-paper-setup"]),
            Ok(Command::Connection {
                action: ConnectionAction::SavePaperSetup
            })
        ));
        assert!(parse(&["connection", "save-paper-setup", "--connection", "c1"]).is_err());
    }

    #[test]
    fn resume_needs_a_reason() {
        assert!(matches!(
            parse(&["resume", "--reason", "Books checked."]),
            Ok(Command::Resume { account: None, reason }) if reason == "Books checked."
        ));
        assert!(matches!(
            parse(&["resume", "--account", "a1", "--reason", "Books checked."]),
            Ok(Command::Resume { account: Some(a), .. }) if a == "a1"
        ));
        assert!(parse(&["resume"]).is_err());
        assert!(parse(&["resume", "--reason", ""]).is_err());
    }

    #[test]
    fn breaks_dispose_needs_a_known_disposition_and_a_reason() {
        let id = "00000000-0000-4000-8000-000000000030";
        let full = |disposition, reason| {
            parse(&[
                "breaks",
                "dispose",
                id,
                "--disposition",
                disposition,
                "--reason",
                reason,
            ])
        };
        let Ok(Command::Breaks {
            action:
                Some(BreaksAction::Dispose {
                    break_id,
                    disposition,
                    reason,
                }),
            ..
        }) = full("venue_confirmed", "Venue statement matches.")
        else {
            panic!("dispose did not parse");
        };
        assert_eq!(break_id.to_string(), id);
        assert_eq!(disposition, "venue_confirmed");
        assert_eq!(reason, "Venue statement matches.");
        assert!(full("ignored", "Venue statement matches.").is_err());
        assert!(full("acknowledged", "short").is_err());
        assert!(full("acknowledged", &"x".repeat(501)).is_err());
        assert!(parse(&["breaks", "dispose", id, "--disposition", "acknowledged"]).is_err());
        assert!(parse(&[
            "breaks",
            "dispose",
            "not-an-id",
            "--disposition",
            "acknowledged",
            "--reason",
            "Venue statement matches."
        ])
        .is_err());
        assert!(matches!(
            parse(&[
                "breaks",
                "dispose",
                id,
                "--account",
                "a1",
                "--disposition",
                "written_off",
                "--reason",
                "Written off after review."
            ]),
            Ok(Command::Breaks {
                account: Some(_),
                ..
            })
        ));
    }

    /// Real desk 3.2: `--workspace` excludes `--seed` and `--load-reference`; the setup token
    /// needs one of `--seed` or `--workspace`.
    #[test]
    fn migrate_workspace_flags() {
        let ok = |a: &[&str]| assert!(parse(a).is_ok(), "{a:?}");
        let bad = |a: &[&str]| assert!(parse(a).is_err(), "{a:?}");
        ok(&["migrate", "--workspace", "real", "--setup-token-file", "t"]);
        ok(&[
            "migrate",
            "--load-reference",
            "--seed",
            "--setup-token-file",
            "t",
        ]);
        bad(&["migrate", "--workspace", "real", "--seed"]);
        bad(&["migrate", "--workspace", "real", "--load-reference"]);
        bad(&["migrate", "--workspace", "other"]);
        bad(&["migrate", "--setup-token-file", "t"]);
        assert!(matches!(
            parse(&["market", "discover", "--dry-run"]),
            Ok(Command::Market {
                action: MarketAction::Discover {
                    connection: None,
                    dry_run: true
                }
            })
        ));
    }
}
