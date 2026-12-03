//! Owner: task B1. The single writer of an account: lease, session driver, dispatch, booking,
//! supervision and reconciliation.
mod booking;
pub mod calibrate; // market calibration D (stub by P0)
pub mod calibrate_daily; // finding edge SW1 (stub by P0)
pub mod calibration_monitor; // market calibration G (stub by P0)
pub mod corporate_actions; // overnight paper N-C (stub by N-P0)
pub mod discovery; // real desk P0 (D)
mod dispatch;
pub mod driver;
mod feed;
mod gateway;
mod guards;
pub mod ingest; // BE-MARKET
pub mod lease;
pub mod market_scan; // market calibration I (stub by P0)
pub mod news_backfill; // finding edge N (stub by P0)
mod obs;
pub mod reconcile;
mod settle;
mod supervisor;

use anyhow::{bail, Context};
use brokers::alpaca::{
    probe_account, read_live_account, read_live_account_configuration, AlpacaAccountConfiguration,
    AlpacaConfig, AlpacaCredentials, AlpacaLiveAccount, AlpacaLiveConfig, AlpacaPaperAdapter,
    AlpacaVenue,
};
use brokers::simulator::SimulatorAdapter;
use brokers::BrokerAdapter;
use domain::enums::{Environment, GatewayKind};
use domain::ids::{AccountId, RunId, TenantId};
use domain::time::{Clock, SystemClock};
use std::collections::BTreeMap;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use storage::StorageError;
use tokio::sync::Mutex;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

/// R-D 9: the lease owner id of this process. A configured `DESK_WORKER_ID` gets a per-process
/// suffix, because the lease treats its owner's own id as free: two processes started with the
/// same id would otherwise both take the lease and fence each other in a loop.
fn worker_id_from(configured: Option<String>) -> String {
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    match configured {
        Some(id) => format!("{id}-{}", &nonce[..8]),
        None => format!("worker-{}", uuid::Uuid::new_v4()),
    }
}

#[derive(Clone)]
pub struct WorkerConfig {
    pub database_url: String,
    /// `DESK_WORKER_ID` plus a per-process suffix, else a random id per process. The writer lease
    /// is held under this id, so a restarted worker waits for its predecessor's lease to lapse
    /// (up to 30 s) before it writes.
    pub worker_id: String,
    pub gateway: GatewayKind,
    pub sim_state_dir: PathBuf,
    pub fixtures_dir: PathBuf,
    pub strategies_dir: PathBuf,
    pub alpaca: Option<brokers::alpaca::AlpacaConfig>,
    /// `DESK_RECONCILE_SECS`, default 30 s.
    pub reconcile_interval: Duration,
    /// `DESK_SIM_FAULTS`: comma list of flag names, e.g. "drop_ack_once,reject_stop_after_partial".
    pub sim_faults: sim::SimFaults,
    /// `DESK_DECISION_DEADLINE_SECS`, default 345.
    pub decision_deadline: Duration,
    /// `DESK_LIVE_TRADING=enabled` on this process: the operator flag, gate (a). An `alpaca-live`
    /// worker without it runs exits-only while its live account has exposure and idles
    /// otherwise (user decision D3, `LiveMode::ExitsOnly`). Never true for any other gateway's
    /// orders to matter: the live gate is consulted for Alpaca live intents only.
    pub live_trading: bool,
}

/// Never prints the database URL (it carries the worker's password) or any key: `alpaca` has its
/// own redacting `Debug`.
impl std::fmt::Debug for WorkerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkerConfig")
            .field("database_url", &"<redacted>")
            .field("worker_id", &self.worker_id)
            .field("gateway", &self.gateway)
            .field("sim_state_dir", &self.sim_state_dir)
            .field("fixtures_dir", &self.fixtures_dir)
            .field("strategies_dir", &self.strategies_dir)
            .field("alpaca", &self.alpaca)
            .field("reconcile_interval", &self.reconcile_interval)
            .field("sim_faults", &self.sim_faults)
            .field("decision_deadline", &self.decision_deadline)
            .field("live_trading", &self.live_trading)
            .finish()
    }
}

const PAPER_API: &str = "https://paper-api.alpaca.markets";
const PAPER_STREAM: &str = "wss://paper-api.alpaca.markets/stream";
const LIVE_API: &str = "https://api.alpaca.markets";
const LIVE_STREAM: &str = "wss://api.alpaca.markets/stream";

/// `DESK_LIVE_TRADING=enabled` (exactly) on this process. Off by default.
fn live_trading_enabled() -> bool {
    var("DESK_LIVE_TRADING").as_deref() == Some("enabled")
}

/// Whether a gateway is one shared broker account (Alpaca paper or live) bound to one desk account.
pub(crate) fn shared(gateway: GatewayKind) -> bool {
    matches!(gateway, GatewayKind::AlpacaPaper | GatewayKind::AlpacaLive)
}

/// The desk account bound to this worker's shared broker account.
pub(crate) async fn shared_binding(
    pool: &sqlx::PgPool,
    gateway: GatewayKind,
) -> Result<(TenantId, AccountId), StorageError> {
    match gateway {
        GatewayKind::AlpacaLive => storage::booking::alpaca_live_binding(pool).await,
        _ => storage::booking::alpaca_paper_binding(pool).await,
    }
}

/// How `account` stands to this worker's shared broker account; never bound for the simulator
/// and Robinhood.
pub(crate) async fn shared_binding_of(
    ctx: &WorkerCtx,
    tenant: TenantId,
    account: AccountId,
) -> Result<storage::booking::VenueBinding, StorageError> {
    storage::booking::venue_binding(&ctx.pool, tenant, account, ctx.cfg.gateway).await
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn secret(var_name: &str, default: &str) -> anyhow::Result<String> {
    let path = var(var_name).unwrap_or_else(|| default.into());
    Ok(std::fs::read_to_string(&path)
        .with_context(|| format!("read secret file {path}"))?
        .trim()
        .to_owned())
}

/// The live key id must differ from the paper one. The comparison must run: a paper key id that
/// cannot be read, or is empty, refuses the start rather than skipping the check.
fn live_key_differs_from_paper(paper: anyhow::Result<String>, live: &str) -> anyhow::Result<()> {
    let paper = paper.context(
        "the paper key id file must be readable, so that the live key can be checked against it",
    )?;
    if paper.is_empty() {
        bail!("the paper key id file is empty: the live key cannot be checked against it");
    }
    if paper == live {
        bail!("the Alpaca live key id must not be the paper key id");
    }
    Ok(())
}

fn seconds(name: &str, default: u64) -> anyhow::Result<Duration> {
    let secs = match var(name) {
        Some(v) => v
            .parse()
            .with_context(|| format!("{name} must be seconds"))?,
        None => default,
    };
    Ok(Duration::from_secs(secs.max(1)))
}

/// `DESK_DATABASE_URL`, else `DESK_DB_HOST`/`DESK_DB_NAME`/`DESK_DB_USER` with the password from
/// the `db_worker` secret.
fn database_url() -> anyhow::Result<String> {
    if let Some(url) = var("DESK_DATABASE_URL") {
        return Ok(url);
    }
    let host = var("DESK_DB_HOST").context("set DESK_DATABASE_URL or DESK_DB_HOST/DESK_DB_NAME")?;
    let name = var("DESK_DB_NAME").unwrap_or_else(|| "desk".into());
    let user = var("DESK_DB_USER").unwrap_or_else(|| "desk_worker".into());
    let password = secret("DESK_DB_PASSWORD_FILE", "/run/secrets/db_worker")?;
    // Percent-encode so that any password is a valid URL component.
    let encode = |s: &str| -> String {
        s.bytes()
            .map(|b| {
                if b.is_ascii_alphanumeric() {
                    char::from(b).to_string()
                } else {
                    format!("%{b:02X}")
                }
            })
            .collect()
    };
    Ok(format!(
        "postgres://{}:{}@{host}/{name}",
        encode(&user),
        encode(&password)
    ))
}

/// `DESK_SIM_FAULTS`: boolean flag names, plus `late_fee_after_close=<usd>` and
/// `disconnect_at_bar=<bar>`.
fn parse_faults(list: &str) -> anyhow::Result<sim::SimFaults> {
    let mut faults = sim::SimFaults::default();
    for item in list.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        match item.split_once('=') {
            None => match item {
                "drop_ack_once" => faults.drop_ack_once = true,
                "reject_stop_after_partial" => faults.reject_stop_after_partial = true,
                "fill_after_cancel" => faults.fill_after_cancel = true,
                "conflicting_duplicate" => faults.conflicting_duplicate = true,
                other => bail!("unknown simulator fault {other:?}"),
            },
            Some(("late_fee_after_close", v)) => {
                faults.late_fee_after_close = Some(v.parse().context("late_fee_after_close")?);
            }
            Some(("disconnect_at_bar", v)) => {
                faults.disconnect_at_bar = Some(v.parse().context("disconnect_at_bar")?);
            }
            Some((other, _)) => bail!("unknown simulator fault {other:?}"),
        }
    }
    Ok(faults)
}

/// Layer 4 of live-disable: which gateways a worker may be started with.
fn allowed_gateway(name: &str, read_only: bool) -> anyhow::Result<GatewayKind> {
    match name {
        "simulator" => Ok(GatewayKind::Simulator),
        "alpaca-paper" | "alpaca_paper" => Ok(GatewayKind::AlpacaPaper),
        "robinhood-mcp" | "robinhood_mcp" if read_only => Ok(GatewayKind::RobinhoodMcp),
        "robinhood-mcp" | "robinhood_mcp" => {
            bail!("the robinhood-mcp gateway is only allowed with DESK_READ_ONLY=1")
        }
        other => bail!("gateway {other:?} is not allowed in this release"),
    }
}

/// [`allowed_gateway`] plus Alpaca live. Starting it says nothing about whether an order may go
/// out: every live command passes the live gate at send. With `DESK_LIVE_TRADING=enabled` it is
/// the full live worker. Without it (user decision D3, 2026-12-01) it may still start, but
/// [`start`] lets it run only exits-only while the live account has exposure, and otherwise
/// exits cleanly; it never routes an entry. Never with `DESK_READ_ONLY=1`.
fn allowed_gateway_with(
    name: &str,
    read_only: bool,
    _live_trading: bool,
) -> anyhow::Result<GatewayKind> {
    match name {
        "alpaca-live" | "alpaca_live" if !read_only => Ok(GatewayKind::AlpacaLive),
        "alpaca-live" | "alpaca_live" => {
            bail!("the alpaca-live gateway cannot run with DESK_READ_ONLY=1")
        }
        other => allowed_gateway(other, read_only),
    }
}

/// `DESK_ALPACA_SYMBOL_MAP`: a JSON object from desk symbol to Alpaca symbol. Blank means none.
fn parse_symbol_map(json: &str) -> anyhow::Result<BTreeMap<String, String>> {
    if json.trim().is_empty() {
        return Ok(BTreeMap::new());
    }
    let map: BTreeMap<String, String> = serde_json::from_str(json)
        .context("DESK_ALPACA_SYMBOL_MAP must be a JSON object of desk symbol to venue symbol")?;
    if map
        .iter()
        .any(|(desk, venue)| desk.trim().is_empty() || venue.trim().is_empty())
    {
        bail!("DESK_ALPACA_SYMBOL_MAP has a blank symbol");
    }
    Ok(map)
}

impl WorkerConfig {
    pub fn from_env() -> anyhow::Result<Self> {
        Self::from_env_for(None)
    }
    /// `gateway` (the `--gateway` flag: simulator | alpaca-paper | robinhood-mcp) overrides
    /// `DESK_GATEWAY`. The allowlist here is layer 4 of live-disable: `robinhood-mcp` only with
    /// `DESK_READ_ONLY=1`, and no Alpaca host other than paper.
    ///
    /// `alpaca-live` only with `DESK_LIVE_TRADING=enabled`, with the live key files
    /// (`DESK_ALPACA_LIVE_KEY_ID_FILE`, `DESK_ALPACA_LIVE_SECRET_FILE`) and the live hosts.
    pub fn from_env_for(gateway: Option<&str>) -> anyhow::Result<Self> {
        let name = gateway
            .map(str::to_owned)
            .or_else(|| var("DESK_GATEWAY"))
            .unwrap_or_else(|| "simulator".into());
        let read_only = var("DESK_READ_ONLY").as_deref() == Some("1");
        let live_trading = live_trading_enabled();
        let gateway = allowed_gateway_with(&name, read_only, live_trading)?;
        // The Alpaca hosts are fixed: no variable can point the worker anywhere else.
        let alpaca = (gateway == GatewayKind::AlpacaPaper)
            .then(|| {
                anyhow::Ok(AlpacaConfig {
                    base_url: PAPER_API.into(),
                    stream_url: PAPER_STREAM.into(),
                    key_id: secret("DESK_ALPACA_KEY_ID_FILE", "/run/secrets/alpaca_key_id")?,
                    secret: secret("DESK_ALPACA_SECRET_FILE", "/run/secrets/alpaca_secret")?,
                    allow_non_paper_host_for_tests: false,
                    // The bound connection's own map, read at start, takes precedence.
                    symbol_map: parse_symbol_map(
                        &var("DESK_ALPACA_SYMBOL_MAP").unwrap_or_default(),
                    )?,
                })
            })
            .transpose()?;
        // Alpaca live: its own secret files and symbol map, never the paper ones; the hosts are
        // fixed. Paper and live key ids must differ.
        let alpaca = match (gateway, alpaca) {
            (GatewayKind::AlpacaLive, _) => {
                let key_id = secret(
                    "DESK_ALPACA_LIVE_KEY_ID_FILE",
                    "/run/secrets/alpaca_live_key_id",
                )?;
                live_key_differs_from_paper(
                    secret("DESK_ALPACA_KEY_ID_FILE", "/run/secrets/alpaca_key_id"),
                    &key_id,
                )?;
                // The fixed live hosts, unless a testkit build was given a loopback stub (the
                // three stub variables, read only with the `testkit` feature; anything but a
                // loopback IP literal fails the start, with no fallback to the real host).
                let stub = stub_endpoints(cfg!(feature = "testkit"))?;
                let (base_url, stream_url, loopback) = match stub.as_ref() {
                    Some(e) => (
                        e.base_url().unwrap_or(LIVE_API).to_owned(),
                        e.stream_url().unwrap_or(LIVE_STREAM).to_owned(),
                        true,
                    ),
                    None => (LIVE_API.to_owned(), LIVE_STREAM.to_owned(), false),
                };
                Some(AlpacaConfig {
                    base_url,
                    stream_url,
                    key_id,
                    secret: secret(
                        "DESK_ALPACA_LIVE_SECRET_FILE",
                        "/run/secrets/alpaca_live_secret",
                    )?,
                    allow_non_paper_host_for_tests: loopback,
                    symbol_map: parse_symbol_map(
                        &var("DESK_ALPACA_LIVE_SYMBOL_MAP").unwrap_or_default(),
                    )?,
                })
            }
            (_, alpaca) => alpaca,
        };
        Ok(Self {
            database_url: database_url()?,
            worker_id: worker_id_from(var("DESK_WORKER_ID")),
            gateway,
            sim_state_dir: var("DESK_SIM_STATE_DIR")
                .unwrap_or_else(|| "var/sim".into())
                .into(),
            fixtures_dir: var("DESK_FIXTURES_DIR")
                .unwrap_or_else(|| "fixtures".into())
                .into(),
            strategies_dir: var("DESK_STRATEGIES_DIR")
                .unwrap_or_else(|| "strategies".into())
                .into(),
            alpaca,
            reconcile_interval: seconds("DESK_RECONCILE_SECS", 30)?,
            sim_faults: parse_faults(&var("DESK_SIM_FAULTS").unwrap_or_default())?,
            decision_deadline: seconds("DESK_DECISION_DEADLINE_SECS", 345)?,
            live_trading,
        })
    }
}

pub struct WorkerCtx {
    /// Connected as `desk_worker`.
    pub pool: sqlx::PgPool,
    pub cfg: Arc<WorkerConfig>,
    pub clock: Arc<dyn Clock>,
    /// Non-simulator gateways.
    pub adapter: Arc<dyn BrokerAdapter>,
    /// One simulator per fixture run; state file `<sim_state_dir>/<run_id>.json`, seed =
    /// `workflow_run.seed`.
    pub sims: Arc<Mutex<HashMap<RunId, Arc<SimulatorAdapter>>>>,
    pub epochs: Arc<Mutex<HashMap<AccountId, i64>>>,
    pub shutdown: CancellationToken,
}

async fn held_epoch(ctx: &WorkerCtx, account: AccountId) -> anyhow::Result<i64> {
    ctx.epochs
        .lock()
        .await
        .get(&account)
        .copied()
        .context("no writer lease for this account")
}

/// The venue the account's orders go to.
async fn routed_gateway(
    pool: &sqlx::PgPool,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
) -> Result<GatewayKind, StorageError> {
    let mut tx = storage::tx::scoped_read(pool, tenant).await?;
    let gateway = storage::connections::gateway_for_account(&mut tx, account, env).await?;
    tx.commit().await?;
    Ok(gateway)
}

/// How this worker stands to an account (see [`serving`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Serving {
    Yes,
    /// The account routes here, but its shared broker account is bound to more than one desk
    /// account: nobody can tell which one the venue's activity belongs to.
    Ambiguous,
    No,
}

/// Whether this worker's gateway is the venue of the account. An Alpaca paper worker serves the
/// one account bound to its broker account (SC-12), and only while that account's orders go to
/// Alpaca: any other account's orders would be looked up, and driven, at a venue that has never
/// seen them. For the same reason every other worker serves only the accounts whose orders go to
/// its own gateway: a simulator worker leaves an Alpaca account alone, and a read-only Robinhood
/// worker never takes (and so never fences) an account routed elsewhere, the live one included.
async fn serving(
    ctx: &WorkerCtx,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
) -> anyhow::Result<Serving> {
    let gateway = ctx.cfg.gateway;
    Ok(match gateway {
        GatewayKind::AlpacaPaper | GatewayKind::AlpacaLive => {
            use storage::booking::VenueBinding;
            let binding =
                storage::booking::venue_binding(&ctx.pool, tenant, account, gateway).await?;
            if binding == VenueBinding::NotBound
                || routed_gateway(&ctx.pool, tenant, account, env).await? != gateway
            {
                Serving::No
            } else if binding == VenueBinding::Bound {
                Serving::Yes
            } else {
                Serving::Ambiguous
            }
        }
        GatewayKind::Simulator => {
            if routed_gateway(&ctx.pool, tenant, account, env).await? == gateway {
                Serving::Yes
            } else {
                Serving::No
            }
        }
        // Live routing never names Robinhood: LIVE_DISABLED there is simply "not this venue".
        GatewayKind::RobinhoodMcp => match routed_gateway(&ctx.pool, tenant, account, env).await {
            Ok(routed) if routed == gateway => Serving::Yes,
            Ok(_) => Serving::No,
            Err(StorageError::Api(error))
                if error.code == domain::error::ErrorCode::LiveDisabled =>
            {
                Serving::No
            }
            Err(error) => return Err(error.into()),
        },
    })
}

#[cfg(test)]
async fn serves(
    ctx: &WorkerCtx,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
) -> anyhow::Result<bool> {
    Ok(serving(ctx, tenant, account, env).await? == Serving::Yes)
}

/// The loopback stub endpoints of the three stub variables (decision D1), read only when
/// `enabled` (a build with the `testkit` feature): otherwise the environment is not even looked
/// at, so a release build ignores them. `Err` fails the start when a variable is set but is not a
/// loopback IP literal, or the base and stream URLs are not both set.
fn stub_endpoints(enabled: bool) -> anyhow::Result<Option<brokers::host_policy::LiveEndpoints>> {
    if !enabled {
        return Ok(None);
    }
    Ok(brokers::host_policy::live_endpoints_from_env()?)
}

/// The Alpaca live configuration of this worker's live keys and hosts: the fixed live hosts. Only
/// a testkit build or a unit test may carry a loopback stub in `alpaca` (from [`stub_endpoints`]
/// or a mock), and the sealed host policy of the brokers crate still refuses anything but a
/// loopback IP literal there, and the real live host in such a build. The error is a refusal to
/// build the config; it never falls back to the real host.
fn live_config(alpaca: &AlpacaConfig) -> anyhow::Result<AlpacaLiveConfig> {
    let credentials = AlpacaCredentials::new(
        AlpacaVenue::Live,
        alpaca.key_id.clone(),
        alpaca.secret.clone(),
    );
    let mut cfg = AlpacaLiveConfig::new(credentials, alpaca.symbol_map.clone());
    if cfg!(any(test, feature = "testkit")) && alpaca.allow_non_paper_host_for_tests {
        cfg.base_url = alpaca.base_url.clone();
        cfg.stream_url = alpaca.stream_url.clone();
    }
    Ok(cfg)
}

/// What the live venue looks like to this worker's live keys (R1-6, V-1, V-3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LiveVenue {
    /// The account GO LIVE read, ACTIVE, refusing any sell that would open a short.
    Ready,
    /// The live keys reach another account than GO LIVE read: never served.
    Mismatch(String),
    /// Not ACTIVE, unreadable, or allowing shorts. New exposure is blocked behind a critical
    /// break; an account with exposure is still served, so that its stops, exits and fills go on.
    Unready(String),
}

/// The reference of the break an [`LiveVenue::Unready`] or [`LiveVenue::Mismatch`] live venue
/// opens (never a `venue:` reference: the venue comparison resolves those).
pub(crate) const LIVE_VENUE_REF: &str = "live_venue:alpaca_live";

/// Judges the two reads of the live venue against the account GO LIVE read (`expected_ref`).
/// Another account is a mismatch whatever else is wrong.
fn judge_live_venue(
    account: Result<AlpacaLiveAccount, String>,
    configuration: Result<AlpacaAccountConfiguration, String>,
    expected_ref: &str,
) -> LiveVenue {
    let read = match account {
        Ok(read) => read,
        Err(why) => return LiveVenue::Unready(format!("the Alpaca live account: {why}")),
    };
    if read.account_id != expected_ref {
        return LiveVenue::Mismatch(format!(
            "the live keys reach Alpaca account {}, but GO LIVE read {expected_ref}",
            read.account_id
        ));
    }
    if read.status != "ACTIVE" {
        return LiveVenue::Unready(format!(
            "the Alpaca live account is {}, not ACTIVE",
            read.status
        ));
    }
    match configuration {
        Ok(c) if c.no_shorting => LiveVenue::Ready,
        Ok(_) => LiveVenue::Unready(
            "the Alpaca live account allows short selling (no_shorting is off)".into(),
        ),
        Err(why) => LiveVenue::Unready(format!(
            "the Alpaca live account configuration (no_shorting): {why}"
        )),
    }
}

/// V-1: whether the live lease is taken. A mismatch is always refused; an unready venue only
/// when the account has nothing open (its stops, exits and fills must otherwise go on being
/// served). `Err` carries the refusal.
fn take_live_lease(venue: &LiveVenue, exposed: bool) -> Result<(), String> {
    match venue {
        LiveVenue::Ready => Ok(()),
        LiveVenue::Mismatch(why) => Err(why.clone()),
        LiveVenue::Unready(_) if exposed => Ok(()),
        LiveVenue::Unready(why) => Err(why.clone()),
    }
}

/// Reads `GET /v2/account` and `GET /v2/account/configurations` with this worker's live keys and
/// judges them against the account the live connection of `(tenant, account)` names. A read that
/// fails or does not answer in time is [`LiveVenue::Unready`]; no binding or no credentials is an
/// error (fail closed). Also returns the account id the keys were verified to reach: the binding's,
/// when the venue read named it (review B), else `None`.
async fn read_live_venue(
    pool: &sqlx::PgPool,
    cfg: &WorkerConfig,
    tenant: TenantId,
    account: AccountId,
) -> anyhow::Result<(LiveVenue, Option<String>)> {
    let rows = storage::booking::binding_rows(pool, GatewayKind::AlpacaLive).await?;
    let row = rows
        .iter()
        .find(|r| r.tenant == tenant && r.account == account)
        .context("the live account has no Alpaca live binding")?;
    let alpaca = cfg
        .alpaca
        .as_ref()
        .context("the Alpaca live gateway needs credentials")?;
    let live = live_config(alpaca)?;
    // LS2-1: a venue (or a stub) may echo request headers in an error body; the live key id and
    // secret never reach a log line, `venue_health`, a break's details or a lease refusal.
    let secrets = [alpaca.key_id.as_str(), alpaca.secret.as_str()];
    let clean = |why: String| storage::venue_health::scrub(&why, &secrets);
    let timed = |e: tokio::time::error::Elapsed| e.to_string();
    let account_read = tokio::time::timeout(PROBE_DEADLINE, read_live_account(&live))
        .await
        .map_err(timed)
        .and_then(|r| r.map_err(|e| e.to_string()))
        .map_err(clean);
    let configuration =
        tokio::time::timeout(PROBE_DEADLINE, read_live_account_configuration(&live))
            .await
            .map_err(timed)
            .and_then(|r| r.map_err(|e| e.to_string()))
            .map_err(clean);
    record_venue_read(
        pool,
        tenant,
        account,
        &account_read,
        &configuration,
        &secrets,
    )
    .await;
    let expected = row.external_account_ref.clone();
    let verified = account_read
        .as_ref()
        .ok()
        .filter(|read| read.account_id == expected)
        .map(|_| expected.clone());
    Ok((
        judge_live_venue(account_read, configuration, &expected),
        verified,
    ))
}

/// Records one read of the live venue in `venue_health` (the running failure count): a read that
/// failed or timed out counts, and the third in a row raises the `venue_unreadable` alert (the
/// break is opened by the caller, as before). Best effort: a storage error is logged and never
/// changes what the read decided (the guards read `venue_health` themselves and fail closed).
async fn record_venue_read(
    pool: &sqlx::PgPool,
    tenant: TenantId,
    account: AccountId,
    account_read: &Result<AlpacaLiveAccount, String>,
    configuration: &Result<AlpacaAccountConfiguration, String>,
    secrets: &[&str],
) {
    let now = SystemClock.now();
    // Scrubbed again here (idempotent) so that no caller can hand this function raw venue text:
    // the reason is logged and stored, capped at 200 chars.
    let failure = account_read
        .as_ref()
        .err()
        .map(|why| format!("account read: {why}"))
        .or_else(|| {
            configuration
                .as_ref()
                .err()
                .map(|why| format!("configuration read: {why}"))
        })
        .map(|why| storage::venue_health::scrub(&why, secrets));
    let Some(why) = failure else {
        match storage::venue_health::record_ok(pool, tenant, account, now).await {
            Ok(()) => {}
            Err(error) => tracing::error!(%error, %account, "venue read not recorded"),
        }
        return;
    };
    obs::inc(obs::Counter::VenueReadFailed);
    tracing::warn!(target: "desk_worker::venue", %account, reason = %why, "live venue read failed");
    match storage::venue_health::record_failure(pool, tenant, account, now, &why).await {
        // `record_failure` itself opens the `venue_unreadable` break and writes its alert.
        Ok(health) if health.unreadable() => {
            tracing::error!(page = "operator", %account,
                failures = health.consecutive_failures, "live venue unreadable");
        }
        Ok(_) => {}
        Err(error) => tracing::error!(%error, %account, "venue failure not recorded"),
    }
}

/// Whether the account has anything open; unreadable counts as open.
async fn exposed(pool: &sqlx::PgPool, tenant: TenantId, account: AccountId) -> bool {
    storage::connections::open_exposure(pool, tenant, account)
        .await
        .map_or(true, |open| !open.is_empty())
}

/// The live venue check before the live lease (start and takeover): a venue that is not
/// [`LiveVenue::Ready`] opens the live venue break (visible, entries blocked) and refuses the
/// lease unless [`take_live_lease`] keeps it for open exposure. Returns the venue account id the
/// live keys were verified to reach, recorded with the lease (review B).
async fn admit_live_venue(
    pool: &sqlx::PgPool,
    cfg: &WorkerConfig,
    tenant: TenantId,
    account: AccountId,
) -> anyhow::Result<Option<String>> {
    let (venue, verified) = read_live_venue(pool, cfg, tenant, account).await?;
    let (LiveVenue::Mismatch(problem) | LiveVenue::Unready(problem)) = &venue else {
        return Ok(verified);
    };
    let open = exposed(pool, tenant, account).await;
    tracing::error!(%account, %problem, exposed = open, "the Alpaca live venue is not ready");
    storage::booking::open_venue_break(pool, tenant, account, LIVE_VENUE_REF, problem).await?;
    take_live_lease(&venue, open).map_err(|why| anyhow::anyhow!(why))?;
    Ok(verified)
}

/// V-1/V-3: the live venue re-read at each sweep of a held live account. Not ready opens the live
/// venue break (new exposure blocked; stops, exits and fills go on); ready again resolves it. The
/// account id the keys reach is recorded again (review B: entries are refused when the binding no
/// longer names it). Keys that reach another account release the lease when the account has
/// nothing open; with exposure it is kept for exits behind the break. `Ok(false)` when the lease
/// was released. A break that cannot be recorded fails the sweep (review D: fail closed).
pub(crate) async fn sweep_live_venue(
    ctx: &WorkerCtx,
    tenant: TenantId,
    account: AccountId,
) -> anyhow::Result<bool> {
    let epoch = held_epoch(ctx, account).await?;
    let read = read_live_venue(&ctx.pool, &ctx.cfg, tenant, account).await;
    let verified = read.as_ref().ok().and_then(|(_, v)| v.clone());
    storage::booking::record_live_verified(&ctx.pool, tenant, account, verified.as_deref(), epoch)
        .await?;
    let problem = match read {
        Ok((LiveVenue::Ready, _)) => {
            storage::booking::resolve_venue_break(
                &ctx.pool,
                tenant,
                account,
                LIVE_VENUE_REF,
                "The Alpaca live venue reads ready again.",
            )
            .await?;
            return Ok(true);
        }
        Ok((LiveVenue::Mismatch(problem), _)) => {
            let open = exposed(&ctx.pool, tenant, account).await;
            tracing::error!(%account, %problem, exposed = open, "the live keys reach another account");
            storage::booking::open_venue_break(
                &ctx.pool,
                tenant,
                account,
                LIVE_VENUE_REF,
                &problem,
            )
            .await?;
            if !open {
                release(ctx, account).await;
                return Ok(false);
            }
            return Ok(true);
        }
        Ok((LiveVenue::Unready(problem), _)) => problem,
        Err(error) => format!("{error:#}"),
    };
    tracing::error!(%account, %problem, "the Alpaca live venue is not ready");
    storage::booking::open_venue_break(&ctx.pool, tenant, account, LIVE_VENUE_REF, &problem)
        .await?;
    Ok(true)
}

/// Holds the writer lease of an account, taking it when it is free; `false` while another worker
/// holds it, or when the account belongs to another gateway. After a takeover, and before anything new is sent, whatever an earlier writer left in
/// flight becomes unknown and the venue is reconciled.
async fn ensure_account(
    ctx: &WorkerCtx,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
) -> anyhow::Result<bool> {
    if ctx.epochs.lock().await.contains_key(&account) {
        return Ok(true);
    }
    match serving(ctx, tenant, account, env).await? {
        Serving::Yes => {}
        // R-D 12: after a restart under an ambiguous binding the paper worker serves an account
        // with exposure behind the critical binding break, as a running one keeps it.
        Serving::Ambiguous
            if ctx.cfg.gateway == GatewayKind::AlpacaPaper
                && keep_exposed(ctx, tenant, account, Serving::Ambiguous).await => {}
        _ => return Ok(false),
    }
    // Before the live lease: the live keys must reach the account GO LIVE read (V-1: an
    // unready venue is still served while the account has exposure).
    let verified = if ctx.cfg.gateway == GatewayKind::AlpacaLive {
        admit_live_venue(&ctx.pool, &ctx.cfg, tenant, account).await?
    } else {
        None
    };
    let (worker, gateway) = (&ctx.cfg.worker_id, ctx.cfg.gateway);
    let epoch = match lease::try_acquire(&ctx.pool, tenant, account, env, worker, gateway).await? {
        lease::Acquire::Acquired(epoch) => epoch,
        lease::Acquire::Busy { owner, expires_at } => {
            tracing::debug!(%account, %owner, %expires_at, "writer lease busy");
            return Ok(false);
        }
    };
    // The lease was free, expired or this worker's own: no earlier epoch can record an outcome.
    ctx.epochs.lock().await.insert(account, epoch);
    let recovered: anyhow::Result<()> = async {
        if ctx.cfg.gateway == GatewayKind::AlpacaLive {
            // Review B: the venue account the keys were verified to reach, with this lease.
            storage::booking::record_live_verified(
                &ctx.pool,
                tenant,
                account,
                verified.as_deref(),
                epoch,
            )
            .await?;
        }
        if ctx.cfg.gateway == GatewayKind::AlpacaLive {
            open_symbol_map_breaks(ctx, tenant, account).await;
        }
        storage::dispatch::abandon_in_flight(&ctx.pool, tenant, account, epoch - 1).await?;
        // R-D 7: from here the epoch is kept. A venue that cannot be read now must not stop the
        // stops, exits, cancels and flattens of this account: the sweep is best-effort.
        sweep_best_effort(ctx, tenant, account).await?;
        Ok(())
    }
    .await;
    if recovered.is_err() {
        // Recovery must finish before any new command: start over next time.
        ctx.epochs.lock().await.remove(&account);
    }
    recovered.map(|()| true)
}

/// A live worker whose symbol map sends a desk symbol to another venue ticker still starts (the
/// adapter refuses its buys, so that an exposed account can be supervised and closed), but it
/// opens one critical break naming each such entry, and `guards::entry_hold` routes no entry for
/// that symbol whatever happens to the break. Stops and exits still go. Best effort: a break that
/// cannot be recorded is logged (the per-symbol refusal does not depend on it).
async fn open_symbol_map_breaks(ctx: &WorkerCtx, tenant: TenantId, account: AccountId) {
    let Some(alpaca) = ctx.cfg.alpaca.as_ref() else {
        return;
    };
    for (desk, venue) in guards::non_identity(&alpaca.symbol_map) {
        let problem = format!(
            "The live worker's symbol map sends {desk} to {venue}. A live entry for {desk} would \
             buy a different stock with real money, so none is routed; stops and exits still go."
        );
        tracing::error!(page = "operator", %account, %desk, %venue,
            "live symbol map is not the identity: no entry is routed for this symbol");
        if let Err(error) = storage::booking::open_venue_break(
            &ctx.pool,
            tenant,
            account,
            &guards::symbol_break_ref(&desk),
            &problem,
        )
        .await
        {
            tracing::error!(%error, %account, %desk, "symbol map break not recorded");
        }
    }
}

/// The reference of the break a failed venue sweep holds open until a sweep succeeds.
pub(crate) const SWEEP_FAILED_REF: &str = "venue:sweep_failed";

/// A venue sweep whose failure does not end the pass: the failure is logged and held as a
/// critical break (new exposure blocked; risk-reducing orders unaffected), and the pass goes on
/// to its run steps and the drain. A later sweep that succeeds resolves the break. A fence, or a
/// lease the sweep itself released (live keys reaching another account), still ends the pass.
async fn sweep_best_effort(
    ctx: &WorkerCtx,
    tenant: TenantId,
    account: AccountId,
) -> anyhow::Result<()> {
    match reconcile::venue(ctx, tenant, account).await {
        Ok(_) => {
            let resolved = storage::booking::resolve_venue_break(
                &ctx.pool,
                tenant,
                account,
                SWEEP_FAILED_REF,
                "The venue sweep succeeded again.",
            )
            .await;
            if let Err(error) = resolved {
                tracing::error!(%error, %account, "venue sweep break not resolved");
            }
            Ok(())
        }
        Err(error) if is_fenced(&error) => Err(error),
        Err(error) if held_epoch(ctx, account).await.is_err() => Err(error),
        Err(error) => {
            let problem = format!(
                "The venue sweep of this account failed: {error:#}. Stops, exits and cancels go \
                 on; new exposure waits for a sweep that succeeds."
            );
            tracing::error!(%account, %problem, "venue sweep failed: carrying on");
            let opened = storage::booking::open_venue_break(
                &ctx.pool,
                tenant,
                account,
                SWEEP_FAILED_REF,
                &problem,
            )
            .await;
            // Neither a reconcile nor a break: never serve the account like that. The error ends
            // the pass, the epoch is given up and the takeover retried.
            opened.context("venue sweep failed and its break could not be recorded")?;
            Ok(())
        }
    }
}

/// Gives up an account that another writer has taken. Cached simulators may now be behind their
/// state files, so all of them are reopened on next use.
async fn release(ctx: &WorkerCtx, account: AccountId) {
    ctx.epochs.lock().await.remove(&account);
    ctx.sims.lock().await.clear();
}

/// A fenced account is dropped and recorded; the process carries on with the others.
async fn forsake(ctx: &WorkerCtx, schedule: &mut Schedule, tenant: TenantId, account: AccountId) {
    let worker = &ctx.cfg.worker_id;
    tracing::error!(%account, %worker, "FENCED: another writer holds this account; skipping it");
    release(ctx, account).await;
    schedule.leases.remove(&account);
    if let Err(error) =
        storage::reconcile::writer_conflict(&ctx.pool, tenant, account, worker).await
    {
        tracing::error!(%error, %account, "writer conflict not recorded");
    }
}

/// Records a lease this process holds. A lease new to this process starts with no sweep on
/// record, so that its first sweep is due at once (LS2-3).
fn adopt(schedule: &mut Schedule, tenant: TenantId, account: AccountId, env: Environment) {
    if schedule.leases.insert(account, (tenant, env)).is_none() {
        schedule.reconciled.remove(&account);
    }
}

fn is_fenced(error: &anyhow::Error) -> bool {
    matches!(
        error.downcast_ref::<StorageError>(),
        Some(StorageError::Fenced)
    )
}

#[derive(Default)]
struct Schedule {
    /// Next time each run is stepped, and whether that step may advance its clock.
    runs: HashMap<RunId, (Instant, Option<u32>)>,
    reconciled: HashMap<AccountId, Instant>,
    /// Every lease this process holds, idle accounts included.
    leases: HashMap<AccountId, (TenantId, Environment)>,
    renew_at: Option<Instant>,
    /// Trade updates of the shared broker account (unused with the simulator).
    feed: feed::Feed,
    /// No takeover of these accounts before the given time: a failed takeover (a venue read that
    /// failed or was throttled, a recovery that did not finish) is not retried on every pass.
    takeover_retry: HashMap<AccountId, Instant>,
    /// Next look for an Alpaca paper binding while there is none, and for routed paper accounts
    /// this worker does not serve (V-11).
    paper_look_at: Option<Instant>,
    /// Started without a binding: start over once one appears (V-12).
    restart_when_bound: bool,
    /// A binding appeared under a worker started without one.
    bound: bool,
}

/// Wait before another takeover attempt after a failed one.
const TAKEOVER_BACKOFF: Duration = Duration::from_secs(5);

/// How long to leave an account alone after a failed takeover: the venue's own throttling wait
/// when it gave one (bounded), else [`TAKEOVER_BACKOFF`].
fn takeover_backoff(error: &anyhow::Error) -> Duration {
    match error.downcast_ref::<brokers::BrokerError>() {
        Some(brokers::BrokerError::Throttled { retry_after_ms }) => {
            Duration::from_millis(*retry_after_ms).clamp(TAKEOVER_BACKOFF, Duration::from_secs(120))
        }
        _ => TAKEOVER_BACKOFF,
    }
}

/// [`ensure_account`] with a backoff after a failure.
async fn take(
    ctx: &WorkerCtx,
    schedule: &mut Schedule,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
) -> anyhow::Result<bool> {
    if schedule
        .takeover_retry
        .get(&account)
        .is_some_and(|at| Instant::now() < *at)
    {
        return Ok(false);
    }
    let result = ensure_account(ctx, tenant, account, env).await;
    match &result {
        Err(error) if !is_fenced(error) => {
            let wait = takeover_backoff(error);
            schedule
                .takeover_retry
                .insert(account, Instant::now() + wait);
        }
        _ => {
            schedule.takeover_retry.remove(&account);
        }
    }
    result
}

/// A third of the lease lifetime: two renewals may fail before the lease lapses.
const RENEW_EVERY: Duration = Duration::from_secs(10);

/// Whether a held account that this worker no longer clearly serves is kept anyway: while it has
/// exposure (positions, live or unsent orders, reservations) its stops, exits and fills must go
/// on being served, so the lease is kept and a critical break blocks new exposure until an
/// operator looks. An unreadable exposure keeps the lease too: unknown is not "nothing open".
async fn keep_exposed(
    ctx: &WorkerCtx,
    tenant: TenantId,
    account: AccountId,
    state: Serving,
) -> bool {
    let open = match storage::connections::open_exposure(&ctx.pool, tenant, account).await {
        Ok(open) if open.is_empty() => return false,
        Ok(open) => open.join(", "),
        Err(error) => format!("exposure unreadable: {error}"),
    };
    let problem = match state {
        Serving::Ambiguous => format!(
            "The {} broker account is bound to more than one desk account; this account still \
             has {open}.",
            ctx.cfg.gateway.as_str()
        ),
        _ => format!(
            "This account is no longer bound to the {} worker but still has {open}.",
            ctx.cfg.gateway.as_str()
        ),
    };
    tracing::error!(%account, %problem, "binding changed: keeping the account while exposed");
    let gateway = ctx.cfg.gateway;
    if let Err(error) =
        storage::booking::open_binding_break(&ctx.pool, tenant, account, gateway, &problem).await
    {
        tracing::error!(%error, %account, "binding break not recorded");
    }
    true
}

/// Heartbeat of the writer. An account another writer has taken is given up, and so is one whose
/// binding no longer names this worker's venue, unless it still has exposure (see
/// [`keep_exposed`]): its lease is left to lapse.
async fn renew_leases(ctx: &WorkerCtx, schedule: &mut Schedule) {
    if schedule.renew_at.is_some_and(|at| Instant::now() < at) {
        return;
    }
    let held: Vec<_> = schedule.leases.iter().map(|(a, l)| (*a, *l)).collect();
    for (account, (tenant, env)) in held {
        let Ok(epoch) = held_epoch(ctx, account).await else {
            continue;
        };
        match serving(ctx, tenant, account, env).await {
            Ok(Serving::Yes) => {}
            Ok(state) => {
                if !keep_exposed(ctx, tenant, account, state).await {
                    tracing::error!(%account, "binding changed: releasing the account");
                    release(ctx, account).await;
                    schedule.leases.remove(&account);
                    continue;
                }
            }
            // Unknown is not a mismatch: keep the lease and check again at the next renewal.
            Err(error) => tracing::error!(%error, %account, "binding check failed"),
        }
        let worker = &ctx.cfg.worker_id;
        match lease::renew(&ctx.pool, tenant, account, env, epoch, worker).await {
            Ok(()) => lease::note_renewed(account),
            Err(StorageError::Fenced) => forsake(ctx, schedule, tenant, account).await,
            Err(error) => tracing::error!(%error, %account, "lease renewal failed"),
        }
    }
    schedule.renew_at = Some(Instant::now() + RENEW_EVERY);
}

/// One pass over everything with work. A single loop: the process is the only writer.
async fn pass(ctx: &WorkerCtx, schedule: &mut Schedule) -> anyhow::Result<()> {
    let mut live = HashSet::new();
    for tenant in storage::clock::tenants_with_work(&ctx.pool).await? {
        for (account, env) in storage::lease::leased_accounts(&ctx.pool, tenant).await? {
            match take(ctx, schedule, tenant, account, env).await {
                Ok(true) => adopt(schedule, tenant, account, env),
                Ok(false) => {
                    schedule.leases.remove(&account);
                }
                Err(error) if is_fenced(&error) => {
                    forsake(ctx, schedule, tenant, account).await;
                }
                Err(error) => tracing::error!(%error, %account, "account takeover failed"),
            }
        }
        // The live book is driven only by the Alpaca live gateway (which refuses to start without
        // the operator flag); every send still passes the live gate.
        let book = if ctx.cfg.gateway == GatewayKind::AlpacaLive {
            Environment::Live
        } else {
            Environment::Paper
        };
        for work in storage::clock::account_work_in(&ctx.pool, tenant, book).await? {
            let account = work.account_id;
            live.extend(work.runs.iter().copied());
            let result: anyhow::Result<()> = async {
                if !take(ctx, schedule, tenant, account, work.environment).await? {
                    return Ok(());
                }
                adopt(schedule, tenant, account, work.environment);
                reconcile_if_due(ctx, schedule, tenant, account).await?;
                for run in &work.runs {
                    // The bar the run's previous step processed: the clock only ever ticks
                    // from there (`driver::step`).
                    let (at, tick_from) = schedule
                        .runs
                        .get(run)
                        .copied()
                        .unwrap_or((Instant::now(), None));
                    // Commands and clock controls must not wait out a slow pace.
                    if Instant::now() < at {
                        continue;
                    }
                    let (next, processed) = match driver::step(ctx, tenant, *run, tick_from).await {
                        Ok((driver::Step::Done, _)) => continue,
                        Ok((driver::Step::Waiting, processed)) => (driver::POLL, processed),
                        Ok((driver::Step::Ready(delay), processed)) => (delay, processed),
                        Err(error) if is_fenced(&error) => return Err(error),
                        Err(error) => {
                            // The bar may be half processed: the next step processes it again
                            // before the clock moves on.
                            tracing::error!(%error, %run, "session step failed");
                            (Duration::from_secs(1), None)
                        }
                    };
                    schedule
                        .runs
                        .insert(*run, (Instant::now() + next, processed));
                }
                // Cancels, pauses lifting and flattening do not depend on a running clock.
                dispatch::drain(ctx, tenant, account).await?;
                Ok(())
            }
            .await;
            match result {
                Ok(()) => {}
                Err(error) if is_fenced(&error) => {
                    forsake(ctx, schedule, tenant, account).await;
                }
                Err(error) => tracing::error!(%error, %account, "account pass failed"),
            }
        }
    }
    schedule.runs.retain(|run, _| live.contains(run));
    if shared(ctx.cfg.gateway) {
        poll_feed(ctx, schedule).await?;
    }
    Ok(())
}

/// R-D 3: a command of this writer whose outcome was never recorded (the venue answered but the
/// write failed) becomes unknown once the send deadline and a margin have passed; the sweep that
/// follows then reconciles the order. Best effort: a failure is logged and the next tick retries.
async fn abandon_stale_attempts(ctx: &WorkerCtx, tenant: TenantId, account: AccountId) {
    let Ok(epoch) = held_epoch(ctx, account).await else {
        return;
    };
    let older_than = dispatch::SEND_DEADLINE + Duration::from_secs(20);
    match storage::dispatch::abandon_stale_in_flight(&ctx.pool, tenant, account, epoch, older_than)
        .await
    {
        Ok(0) => {}
        Ok(n) => tracing::warn!(%account, n, "commands with no recorded outcome marked unknown"),
        Err(error) => tracing::error!(%error, %account, "stale in-flight commands not swept"),
    }
}

/// The periodic venue sweep of a held account.
async fn reconcile_if_due(
    ctx: &WorkerCtx,
    schedule: &mut Schedule,
    tenant: TenantId,
    account: AccountId,
) -> anyhow::Result<()> {
    // LS2-3: the first sweep on a fresh lease runs at once (an account never swept is due now),
    // not one interval after it.
    let due = schedule
        .reconciled
        .entry(account)
        .or_insert_with(Instant::now);
    if Instant::now() >= *due {
        *due = Instant::now() + ctx.cfg.reconcile_interval;
        abandon_stale_attempts(ctx, tenant, account).await;
        sweep_best_effort(ctx, tenant, account).await?;
        if ctx.cfg.gateway == GatewayKind::AlpacaLive {
            alert_open_breaks(ctx, tenant, account).await;
            live_housekeeping(ctx, tenant, account).await;
        }
    }
    Ok(())
}

/// Per sweep of the live account: the flag-off exposure warning (informational, blocks nothing)
/// and the escalation of live entries stuck in `submission_unknown`. Best effort.
async fn live_housekeeping(ctx: &WorkerCtx, tenant: TenantId, account: AccountId) {
    if let Err(error) = storage::live_access::note_exposure_flag_off(
        &ctx.pool,
        tenant,
        account,
        ctx.cfg.live_trading,
    )
    .await
    {
        tracing::error!(%error, %account, "flag-off exposure warning not kept");
    }
    if let Err(error) =
        storage::alerts::escalate_unknown_entries(&ctx.pool, tenant, account, 120).await
    {
        tracing::error!(%error, %account, "unknown entries not escalated");
    }
}

/// Alerts the operator to the open breaks of the live account that mean real shares are at risk:
/// shares without a venue stop (`unprotected_position`, `uncovered_quantity`; the stale ones are
/// the 30 s rule that cut a part-filled entry short) and an unreadable venue. One row per break
/// (keyed by its id), best effort: it never fails the sweep.
async fn alert_open_breaks(ctx: &WorkerCtx, tenant: TenantId, account: AccountId) {
    let breaks = async {
        let mut tx = storage::tx::scoped_read(&ctx.pool, tenant).await?;
        let rows = storage::reconcile::list_breaks(
            &mut tx,
            account,
            storage::reconcile::BreakFilter::Open,
        )
        .await?;
        tx.commit().await?;
        Ok::<_, StorageError>(rows)
    }
    .await;
    let rows = match breaks {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(%error, %account, "open breaks not read for alerts");
            return;
        }
    };
    for b in rows {
        let reference = b
            .details
            .get("ref")
            .and_then(|r| r.as_str())
            .unwrap_or_default();
        let kind = match (b.kind.as_str(), reference) {
            ("uncovered_quantity", r) if r.starts_with("uncovered:stale") => {
                storage::alerts::kind::ENTRY_CANCELLED_UNPROTECTED
            }
            (domain::live::break_kind::UNPROTECTED_POSITION | "uncovered_quantity", _) => {
                storage::alerts::kind::UNPROTECTED_SHARES
            }
            _ => continue,
        };
        let key = format!("break:{}", b.break_id);
        obs::raise(
            &ctx.pool,
            tenant,
            account,
            &key,
            kind,
            storage::alerts::AlertSeverity::Critical,
            serde_json::json!({
                "break_id": b.break_id.to_string(),
                "break_kind": b.kind,
                "ref": reference,
                "opened_at": b.created_at.to_rfc3339(),
            }),
        )
        .await;
    }
}

/// One broker account serves one desk account: the bound one, while this worker holds it. When
/// the binding turns ambiguous under a running worker, the candidate it holds stays served (its
/// own orders' fills are still booked; see `booking::sync_shared`).
async fn poll_feed(ctx: &WorkerCtx, schedule: &mut Schedule) -> anyhow::Result<()> {
    let mut rows = storage::booking::binding_rows(&ctx.pool, ctx.cfg.gateway).await?;
    if ctx.cfg.gateway == GatewayKind::AlpacaPaper
        && schedule.paper_look_at.is_none_or(|at| Instant::now() >= at)
    {
        schedule.paper_look_at = Some(Instant::now() + ctx.cfg.reconcile_interval);
        if rows.is_empty() {
            look_for_paper_binding(&ctx.pool, ctx.cfg.alpaca.as_ref()).await;
            rows = storage::booking::binding_rows(&ctx.pool, ctx.cfg.gateway).await?;
        }
        flag_unserved_paper(&ctx.pool, &rows).await;
    }
    // Exactly one: several are ambiguous, and a start over would find no binding either.
    if schedule.restart_when_bound && rows.len() == 1 {
        schedule.bound = true;
        return Ok(());
    }
    // LS2-3: the bound live account is held and swept on its reconcile interval whether or not it
    // has work, while live access is unlocked or it holds live exposure (fills, stops and manual
    // activity arrive at any time). A read that fails counts as needed.
    if ctx.cfg.gateway == GatewayKind::AlpacaLive && rows.len() == 1 {
        let row = &rows[0];
        if !schedule.leases.contains_key(&row.account) {
            let needed = storage::live_access::needs_service(&ctx.pool, row.tenant, row.account)
                .await
                .unwrap_or_else(|error| {
                    tracing::error!(%error, account = %row.account, "live service need not read");
                    true
                });
            if needed {
                match take(ctx, schedule, row.tenant, row.account, Environment::Live).await {
                    Ok(true) => adopt(schedule, row.tenant, row.account, Environment::Live),
                    Ok(false) => {}
                    Err(error) if is_fenced(&error) => {
                        forsake(ctx, schedule, row.tenant, row.account).await;
                    }
                    Err(error) => {
                        tracing::error!(%error, account = %row.account, "live takeover failed");
                    }
                }
            }
        }
    }
    let mut held = rows.iter().filter_map(|row| {
        schedule
            .leases
            .get(&row.account)
            .filter(|(t, _)| *t == row.tenant)
            .map(|(_, env)| feed::Target {
                tenant: row.tenant,
                account: row.account,
                env: *env,
            })
    });
    // One broker account cannot feed two desk accounts.
    let target = match (held.next(), held.next()) {
        (Some(target), None) => Some(target),
        _ => None,
    };
    if let Some(bound) = target {
        // Swept even without work: fees and manual trades arrive at any time.
        match reconcile_if_due(ctx, schedule, bound.tenant, bound.account).await {
            Ok(()) => {}
            Err(error) if is_fenced(&error) => {
                forsake(ctx, schedule, bound.tenant, bound.account).await;
                return Ok(());
            }
            Err(error) => tracing::error!(%error, "venue sweep failed"),
        }
    }
    let result = schedule.feed.poll(ctx, target).await;
    if let Err(error) = result {
        tracing::warn!(%error, "trade update feed unavailable");
    }
    Ok(())
}

fn adapter(cfg: &WorkerConfig) -> anyhow::Result<Arc<dyn BrokerAdapter>> {
    Ok(match (&cfg.alpaca, cfg.gateway) {
        (Some(alpaca), GatewayKind::AlpacaPaper) => {
            Arc::new(AlpacaPaperAdapter::new(alpaca.clone())?)
        }
        (None, GatewayKind::AlpacaPaper) => bail!("the Alpaca paper gateway needs credentials"),
        // Live keys and hosts only (`new_live` refuses the paper host and paper keys).
        (Some(alpaca), GatewayKind::AlpacaLive) => {
            Arc::new(AlpacaPaperAdapter::new_live(live_config(alpaca)?)?)
        }
        (None, GatewayKind::AlpacaLive) => bail!("the Alpaca live gateway needs credentials"),
        (_, kind) => Arc::new(gateway::Unavailable(kind)),
    })
}

/// How long the read-only look at an account that is not served yet may take.
const PROBE_DEADLINE: Duration = Duration::from_secs(3);

/// Reads the paper account (`GET /v2/account`) while no connection binds it. Names that broker
/// account on the one placeholder connection an account is routed to (which binds it), and
/// records the read on the single set-up placeholder not routed yet: the routing switch asks for a
/// recent read of the paper account, and only this process can make one. Returns that account,
/// still waiting for its switch.
async fn look_for_paper_binding(
    pool: &sqlx::PgPool,
    cfg: Option<&AlpacaConfig>,
) -> Option<(TenantId, AccountId)> {
    let cfg = cfg?;
    let bound = storage::booking::binding_rows(pool, GatewayKind::AlpacaPaper).await;
    if !bound.as_ref().is_ok_and(Vec::is_empty) {
        return None;
    }
    // Adoption needs the venue's account id; the refusal below does not. An unreadable venue
    // must not turn "the set-up account routes elsewhere" into a worker that silently serves
    // nothing, so a failed read skips adoption and still checks the placeholders.
    // R-G 2: the read is recorded for the switch only when the venue answered it.
    let mut read_ok = false;
    match tokio::time::timeout(PROBE_DEADLINE, probe_account(cfg)).await {
        Ok(Ok(read)) => {
            read_ok = true;
            match storage::booking::adopt_paper_account(pool, &read.account_id).await {
                Ok(Some((tenant, account))) => {
                    tracing::info!(%tenant, %account, "Alpaca paper account bound");
                    return None;
                }
                Ok(None) => {}
                Err(error) => tracing::error!(%error, "Alpaca paper account not bound"),
            }
        }
        Ok(Err(error)) => tracing::warn!(%error, "the Alpaca paper account could not be read"),
        Err(_) => tracing::warn!("the Alpaca paper account did not answer in time"),
    }
    let placeholders = match storage::booking::paper_placeholders(pool).await {
        Ok(placeholders) => placeholders,
        Err(error) => {
            tracing::error!(%error, "Alpaca paper connections not read");
            return None;
        }
    };
    // The one set-up Alpaca paper account that still routes elsewhere: the worker refuses to
    // start on it (configured or not: a fresh install routes to the simulator). Its read is
    // recorded for the switch only once its setup draft is saved.
    let waiting: Vec<_> = placeholders.iter().filter(|p| !p.routed).collect();
    // R-D 10: with several tenants set up, every one of them whose setup draft is saved gets the
    // read (the switch of each asks for it); which one the worker refuses to start on is only
    // decided when exactly one waits.
    if read_ok {
        for one in waiting.iter().filter(|p| p.configured) {
            let gateway = GatewayKind::AlpacaPaper;
            if let Err(error) =
                storage::reconcile::record_broker_read(pool, one.tenant, one.account, gateway).await
            {
                tracing::error!(%error, account = %one.account, "paper account read not recorded");
            }
        }
    }
    let [one] = waiting.as_slice() else {
        return None;
    };
    Some((one.tenant, one.account))
}

/// The reference of the break on a desk account routed to Alpaca paper that this install's
/// paper worker does not serve (V-11).
pub(crate) const UNSERVED_PAPER_REF: &str = "binding:alpaca_paper:unserved";

/// V-11: a desk account whose orders go to Alpaca paper but that the paper worker does not serve
/// (the paper account is bound to another desk account, several accounts point at it, or the
/// account never set Alpaca paper up) is never left in silence: it gets a critical break, which
/// blocks new exposure and pages the operator. The break resolves once the account is the one
/// served or routes elsewhere. Failures are only logged.
async fn flag_unserved_paper(pool: &sqlx::PgPool, rows: &[storage::booking::BindingRow]) {
    let placeholders = match storage::booking::paper_placeholders(pool).await {
        Ok(placeholders) => placeholders,
        Err(error) => {
            tracing::error!(%error, "Alpaca paper connections not read");
            return;
        }
    };
    let routed = placeholders.iter().filter(|p| p.routed).count();
    let mut flags: Vec<(TenantId, AccountId, Option<String>)> = Vec::new();
    for p in &placeholders {
        let problem = p.routed.then(|| match (rows, routed, p.configured) {
            ([_, ..], _, _) => "This account's orders go to Alpaca paper, but this install's \
                 Alpaca paper account serves another desk account: its orders are not sent."
                .to_string(),
            ([], 2.., _) => format!(
                "{routed} desk accounts route to the one Alpaca paper account of this install: \
                 none of them is served until only one does."
            ),
            ([], _, false) => "This account's orders go to Alpaca paper, but Alpaca paper was \
                 never set up for it: its orders are not sent."
                .to_string(),
            ([], _, true) => "This account's orders go to Alpaca paper, but the Alpaca paper \
                 account could not be read yet: its orders are not sent."
                .to_string(),
        });
        flags.push((p.tenant, p.account, problem));
    }
    for row in rows {
        let problem = (rows.len() > 1).then(|| {
            format!(
                "The Alpaca paper account of this install is bound to {} desk accounts: none of \
                 them is served until only one is.",
                rows.len()
            )
        });
        flags.push((row.tenant, row.account, problem));
    }
    for (tenant, account, problem) in flags {
        let result = match &problem {
            Some(problem) => {
                tracing::error!(%account, %problem, "account routed to Alpaca paper not served");
                storage::booking::open_venue_break(
                    pool,
                    tenant,
                    account,
                    UNSERVED_PAPER_REF,
                    problem,
                )
                .await
                .map(|_| ())
            }
            None => {
                storage::booking::resolve_venue_break(
                    pool,
                    tenant,
                    account,
                    UNSERVED_PAPER_REF,
                    "The account is served by the Alpaca paper worker, or routes elsewhere.",
                )
                .await
            }
        };
        if let Err(error) = result {
            tracing::error!(%error, %account, "unserved Alpaca paper account not flagged");
        }
    }
}

/// Runs until `shutdown`. A fenced account is skipped. An Alpaca live worker refuses to start
/// unless exactly one desk account is bound to the broker account and its orders go there. An
/// Alpaca paper worker without a real binding starts and serves no account until one is bound
/// (see [`look_for_paper_binding`]); one whose set-up account still routes elsewhere refuses.
/// Market-data ingest of this worker (BE-MARKET): `DESK_MARKET_DATA=paper|live` (absent or
/// blank: off), polling every `DESK_MARKET_POLL_SECS` (default 5), with the venue's own data
/// credential files. Each connection is read from the feed its universe names (FIX-MKT2, 0019,
/// default IEX); `DESK_MARKET_FEED` is still validated but no longer selects the feed. The venue must match the worker's
/// gateway, and the live data venue needs `DESK_LIVE_TRADING=enabled` exactly like the live order
/// path: without it nothing is read with live keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarketIngestPlan {
    pub venue: brokers::alpaca_data::AlpacaDataVenue,
    pub feed: brokers::alpaca_data::DataFeed,
    pub poll_every: Duration,
}

pub fn market_ingest_plan(
    get: impl Fn(&str) -> Option<String>,
    gateway: GatewayKind,
    live_trading: bool,
) -> anyhow::Result<Option<MarketIngestPlan>> {
    use brokers::alpaca_data::{AlpacaDataVenue, DataFeed};
    let venue = match get("DESK_MARKET_DATA").as_deref().map(str::trim) {
        None | Some("") => return Ok(None),
        Some("paper") => AlpacaDataVenue::Paper,
        Some("live") => AlpacaDataVenue::Live,
        Some(other) => bail!("DESK_MARKET_DATA must be paper or live, not {other:?}"),
    };
    match (venue, gateway) {
        (AlpacaDataVenue::Live, _) if !live_trading => {
            bail!("live market data needs DESK_LIVE_TRADING=enabled")
        }
        (AlpacaDataVenue::Paper, GatewayKind::AlpacaPaper)
        | (AlpacaDataVenue::Live, GatewayKind::AlpacaLive) => {}
        _ => bail!(
            "DESK_MARKET_DATA={venue:?} does not match the {} worker",
            gateway.as_str()
        ),
    }
    let feed = match get("DESK_MARKET_FEED").as_deref().map(str::trim) {
        None | Some("") | Some("iex") => DataFeed::Iex,
        Some("sip") => DataFeed::Sip,
        Some(other) => bail!("DESK_MARKET_FEED must be iex or sip, not {other:?}"),
    };
    let secs = match get("DESK_MARKET_POLL_SECS") {
        Some(v) => v
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|s| (1..=3600).contains(s))
            .context("DESK_MARKET_POLL_SECS must be 1-3600 seconds")?,
        None => 5,
    };
    Ok(Some(MarketIngestPlan {
        venue,
        feed,
        poll_every: Duration::from_secs(secs),
    }))
}

/// Starts one ingest loop per market connection of the worker's bound account. A configuration
/// or read problem is logged and ingest stays off; the order path is unaffected (and Market
/// entries are then held for stale data).
async fn start_market_ingest(
    pool: &sqlx::PgPool,
    gateway: GatewayKind,
    live_data: bool,
    shutdown: &CancellationToken,
) {
    if let Err(error) = try_start_market_ingest(pool, gateway, live_data, shutdown).await {
        tracing::error!(%error, "market data ingest not started");
    }
}

/// What one worker's market-data ingest reads from, and for which connections.
struct IngestSetup {
    plan: MarketIngestPlan,
    /// Data clients by feed (`iex`, `sip`): a connection is read from the feed its universe
    /// names (0019, default IEX; SIP is never assumed).
    data: BTreeMap<&'static str, Arc<dyn market::MarketDataSource>>,
    /// The quote condition codes of each feed's data client (R-E 9).
    conditions: BTreeMap<&'static str, ingest::QuoteConditionSource>,
    /// The discovery sources of each feed's data client (real desk 5.1).
    discovery: BTreeMap<&'static str, discovery::DiscoverySources>,
    news: Arc<dyn market::NewsSource>,
    clock: Arc<dyn domain::time::Clock>,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
}

impl IngestSetup {
    fn source(&self, feed: &str) -> Arc<dyn market::MarketDataSource> {
        self.data
            .get(feed)
            .or_else(|| self.data.get("iex"))
            .cloned()
            .expect("an IEX data client")
    }

    /// The quote condition codes of the client [`Self::source`] returns for `feed` (R-E 9).
    fn quote_conditions(&self, feed: &str) -> ingest::QuoteConditionSource {
        let feed = if self.data.contains_key(feed) {
            feed
        } else {
            "iex"
        };
        self.conditions.get(feed).cloned().unwrap_or_default()
    }

    /// The discovery sources of the client [`Self::source`] returns for `feed` (real desk 5.1).
    fn discovery(&self, feed: &str) -> discovery::DiscoverySources {
        let feed = if self.data.contains_key(feed) {
            feed
        } else {
            "iex"
        };
        self.discovery.get(feed).cloned().unwrap_or_default()
    }

    /// The account's market connections now, each with its feed.
    async fn connections(
        &self,
        pool: &sqlx::PgPool,
    ) -> anyhow::Result<Vec<(domain::ids::ConnectionId, String)>> {
        market_connections(pool, self.tenant, self.account, self.env).await
    }
}

/// The connections the worker ingests for, each with its feed: those with a universe and, while
/// `DESK_DISCOVERY` is on, those whose discovery policy is on even with an empty universe (a fresh
/// real install: the loop's calendar poll makes the first scan due).
pub async fn market_connections(
    pool: &sqlx::PgPool,
    tenant: domain::ids::TenantId,
    account: domain::ids::AccountId,
    env: Environment,
) -> anyhow::Result<Vec<(domain::ids::ConnectionId, String)>> {
    let with_discovery = discovery::DiscoveryMode::from_env() == discovery::DiscoveryMode::On;
    let mut tx = storage::tx::scoped_read(pool, tenant).await?;
    let mut out = Vec::new();
    for c in storage::market_data::market_connections(&mut tx, account, env, with_discovery).await?
    {
        let feed = storage::market_data::universe_feed(&mut tx, c).await?;
        out.push((c, feed));
    }
    tx.commit().await?;
    Ok(out)
}

/// `live_data`: live market data may be read: the operator flag, or (user decision D3) an
/// exits-only live worker supervising existing exposure, whose targets and time stops need it.
async fn market_ingest_setup(
    pool: &sqlx::PgPool,
    gateway: GatewayKind,
    live_data: bool,
) -> anyhow::Result<Option<IngestSetup>> {
    use brokers::alpaca_data::{AlpacaDataClient, AlpacaDataConfig, AlpacaDataVenue, DataFeed};
    let Some(plan) = market_ingest_plan(var, gateway, live_data)? else {
        return Ok(None);
    };
    let files = plan.venue.credential_files();
    let cfg = AlpacaDataConfig::new(
        plan.venue,
        secret(files.key_id_env, files.key_id_default)?,
        secret(files.secret_env, files.secret_default)?,
    );
    let clock: Arc<dyn domain::time::Clock> = Arc::new(SystemClock);
    let mut data: BTreeMap<&'static str, Arc<dyn market::MarketDataSource>> = BTreeMap::new();
    let mut conditions = BTreeMap::new();
    let mut discovery = BTreeMap::new();
    for feed in [DataFeed::Iex, DataFeed::Sip] {
        let mut c = cfg.clone();
        c.feed = feed;
        let client = Arc::new(AlpacaDataClient::new(c, clock.clone())?);
        conditions.insert(
            feed.as_str(),
            ingest::QuoteConditionSource::alpaca(client.clone()),
        );
        discovery.insert(
            feed.as_str(),
            discovery::DiscoverySources::alpaca(client.clone()),
        );
        data.insert(feed.as_str(), client);
    }
    let news: Arc<dyn market::NewsSource> = Arc::new(brokers::alpaca_news::AlpacaNewsClient::new(
        cfg,
        clock.clone(),
    )?);
    let (tenant, account) = shared_binding(pool, gateway).await?;
    let env = match plan.venue {
        AlpacaDataVenue::Live => Environment::Live,
        AlpacaDataVenue::Paper => Environment::Paper,
    };
    Ok(Some(IngestSetup {
        plan,
        data,
        conditions,
        discovery,
        news,
        clock,
        tenant,
        account,
        env,
    }))
}

/// How often the worker re-reads which connections to ingest and from which feed (R3-12): a
/// connection added, withdrawn or switched to another feed is picked up without a restart.
const INGEST_REFRESH: Duration = Duration::from_secs(60);

async fn try_start_market_ingest(
    pool: &sqlx::PgPool,
    gateway: GatewayKind,
    live_data: bool,
    shutdown: &CancellationToken,
) -> anyhow::Result<()> {
    let Some(setup) = market_ingest_setup(pool, gateway, live_data).await? else {
        return Ok(());
    };
    let (pool, shutdown) = (pool.clone(), shutdown.clone());
    tokio::spawn(async move {
        let mut running: HashMap<domain::ids::ConnectionId, (String, CancellationToken)> =
            HashMap::new();
        loop {
            match setup.connections(&pool).await {
                Ok(now) => refresh_ingest(&pool, &setup, &shutdown, &mut running, now),
                Err(error) => tracing::error!(%error, "market connections not read"),
            }
            tokio::select! {
                _ = shutdown.cancelled() => return,
                _ = tokio::time::sleep(INGEST_REFRESH) => {}
            }
        }
    });
    Ok(())
}

/// Starts loops for new connections, restarts one whose feed changed, stops removed ones.
fn refresh_ingest(
    pool: &sqlx::PgPool,
    setup: &IngestSetup,
    shutdown: &CancellationToken,
    running: &mut HashMap<domain::ids::ConnectionId, (String, CancellationToken)>,
    now: Vec<(domain::ids::ConnectionId, String)>,
) {
    let wanted: HashMap<_, _> = now.into_iter().collect();
    running.retain(|connection, (feed, stop)| {
        let keep = wanted.get(connection) == Some(feed);
        if !keep {
            stop.cancel();
            tracing::info!(%connection, "market data ingest stopped (connection or feed changed)");
        }
        keep
    });
    for (connection, feed) in wanted {
        if running.contains_key(&connection) {
            continue;
        }
        let mut icfg = ingest::IngestConfig::new(setup.tenant, connection);
        icfg.poll_every = setup.plan.poll_every;
        icfg.quote_conditions = setup.quote_conditions(&feed);
        icfg.discovery = setup.discovery(&feed);
        let (pool, data, news, clock) = (
            pool.clone(),
            setup.source(&feed),
            setup.news.clone(),
            setup.clock.clone(),
        );
        let stop = shutdown.child_token();
        let task_stop = stop.clone();
        tokio::spawn(async move {
            if let Err(error) = ingest::run(pool, icfg, data, Some(news), clock, task_stop).await {
                tracing::error!(%error, %connection, "market data ingest stopped");
            }
        });
        tracing::info!(%connection, %feed, venue = ?setup.plan.venue, "market data ingest started");
        running.insert(connection, (feed, stop));
    }
}

/// `deskctl market poll-once`: one ingest poll (calendar, quotes, trades, bars, news) of every
/// market connection of the worker's bound account, with the same configuration and the same
/// refusals as the worker's ingest loop (`DESK_MARKET_DATA` must be set and match the gateway;
/// live data needs `DESK_LIVE_TRADING=enabled`).
pub async fn market_poll_once(
    cfg: &WorkerConfig,
) -> anyhow::Result<Vec<(domain::ids::ConnectionId, ingest::PollReport)>> {
    let pool = storage::connect(&cfg.database_url, 2).await?;
    let Some(setup) = market_ingest_setup(&pool, cfg.gateway, cfg.live_trading).await? else {
        bail!("market data ingest is off: set DESK_MARKET_DATA=paper or live");
    };
    let mut reports = Vec::new();
    for (connection, feed) in setup.connections(&pool).await? {
        let mut icfg = ingest::IngestConfig::new(setup.tenant, connection);
        icfg.quote_conditions = setup.quote_conditions(&feed);
        let data = setup.source(&feed);
        let report = ingest::poll_once(
            &pool,
            &icfg,
            data.as_ref(),
            Some(setup.news.as_ref()),
            true,
            setup.clock.now(),
        )
        .await?;
        reports.push((connection, report));
    }
    pool.close().await;
    Ok(reports)
}

pub async fn run(cfg: WorkerConfig, shutdown: CancellationToken) -> anyhow::Result<()> {
    let pool = storage::connect(&cfg.database_url, 5).await?;
    // V-12: a paper worker that started with no binding starts over once one appears, so that
    // the bound connection's symbol map (and market-data ingest) is read as at any start.
    loop {
        match start(cfg.clone(), pool.clone(), shutdown.clone()).await? {
            Exit::Shutdown => return Ok(()),
            // Nothing to supervise now: stay up (a clean exit would restart-loop under
            // `restart: unless-stopped`) and look again, so that exposure that appears later
            // (a stop resting at the venue, a fill of an old order) is served.
            Exit::NoLiveExposure => {
                tokio::select! {
                    () = tokio::time::sleep(NO_EXPOSURE_RECHECK) => {}
                    () = shutdown.cancelled() => return Ok(()),
                }
            }
            Exit::Bound => {
                tracing::info!("an Alpaca paper binding appeared: the worker starts over");
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_secs(1)) => {}
                    () = shutdown.cancelled() => return Ok(()),
                }
            }
        }
    }
}

/// How often the worker logs its counters as one structured event.
const COUNTERS_EVERY: Duration = Duration::from_secs(60);

/// How long an `alpaca-live` worker without `DESK_LIVE_TRADING` and without exposure idles before
/// it looks at the account again.
const NO_EXPOSURE_RECHECK: Duration = Duration::from_secs(30);

/// User decision D3 (2026-12-01): the start of an `alpaca-live` worker without
/// `DESK_LIVE_TRADING`. `Ok(true)`: the live account has exposure, so the worker runs exits-only
/// (its working live entries are cancelled first). `Ok(false)`: nothing is exposed, so it exits
/// (the worker idles and looks again). Read fresh from the database; a read error refuses the start.
pub(crate) async fn exits_only_start(
    pool: &sqlx::PgPool,
    tenant: TenantId,
    account: AccountId,
) -> anyhow::Result<bool> {
    match storage::live_access::live_mode(pool, tenant, account, false).await? {
        domain::live::LiveMode::ExitsOnly => {
            tracing::warn!(%account, mode = "exits_only",
                "DESK_LIVE_TRADING is off: the live worker supervises existing live exposure, exits only");
            let n =
                storage::live_access::withdraw_entries_exits_only(pool, tenant, account).await?;
            if n > 0 {
                tracing::info!(%account, n, "exits-only: working live entries cancelled");
            }
            Ok(true)
        }
        mode => {
            tracing::info!(%account, mode = mode.as_str(),
                "DESK_LIVE_TRADING is off and the live account has no exposure: the live worker idles");
            Ok(false)
        }
    }
}

/// Why [`run_worker`] returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Exit {
    Shutdown,
    /// A paper worker that started without a binding now has one (see [`run`]).
    Bound,
    /// An `alpaca-live` worker without `DESK_LIVE_TRADING` whose live account has no exposure:
    /// nothing to supervise (user decision D3).
    NoLiveExposure,
}

/// The bound connection's symbol map of one account.
async fn exposed_symbols(
    pool: &sqlx::PgPool,
    tenant: TenantId,
    account: AccountId,
    env: Environment,
) -> anyhow::Result<std::collections::BTreeMap<String, String>> {
    let mut tx = storage::tx::scoped_read(pool, tenant).await?;
    let symbols = storage::connections::alpaca_symbol_map(&mut tx, account, env).await?;
    tx.commit().await?;
    Ok(symbols)
}

/// The start checks, then the worker loop.
async fn start(
    cfg: WorkerConfig,
    pool: sqlx::PgPool,
    shutdown: CancellationToken,
) -> anyhow::Result<Exit> {
    let mut cfg = cfg;
    let mut exits_only = false;
    if shared(cfg.gateway) {
        let (venue, env) = match cfg.gateway {
            GatewayKind::AlpacaLive => ("Alpaca live", Environment::Live),
            _ => ("Alpaca paper", Environment::Paper),
        };
        let cannot = || format!("the {venue} worker cannot start");
        let paper = cfg.gateway == GatewayKind::AlpacaPaper;
        let waiting = if paper {
            look_for_paper_binding(&pool, cfg.alpaca.as_ref()).await
        } else {
            None
        };
        let (tenant, account) = match shared_binding(&pool, cfg.gateway).await {
            Ok(bound) => bound,
            // No real paper binding: nothing to serve yet (a set-up account still routed
            // elsewhere has had its read recorded for the switch).
            Err(StorageError::Conflict(why)) if paper => {
                if let Some((tenant, account)) = waiting {
                    let routed = routed_gateway(&pool, tenant, account, env)
                        .await
                        .with_context(cannot)?;
                    bail!(
                        "the {venue} worker cannot start: account {account} routes to {}",
                        routed.as_str()
                    );
                }
                // R-D 12: several desk accounts claim the broker account. Those with exposure
                // are still served, behind a critical break, as at runtime (see
                // `keep_exposed`): their stops and exits must go out after a restart too.
                let mut exposed_candidates = Vec::new();
                for row in storage::booking::binding_rows(&pool, cfg.gateway).await? {
                    if exposed(&pool, row.tenant, row.account).await {
                        exposed_candidates.push((row.tenant, row.account));
                    }
                }
                for (tenant, account) in &exposed_candidates {
                    match exposed_symbols(&pool, *tenant, *account, env).await {
                        Ok(symbols) => {
                            if let Some(alpaca) = cfg.alpaca.as_mut() {
                                alpaca.symbol_map.extend(symbols);
                            }
                        }
                        Err(error) => {
                            tracing::error!(%error, %account, "symbol map not read");
                        }
                    }
                }
                if exposed_candidates.is_empty() {
                    tracing::warn!(%why, "the Alpaca paper worker serves no account until one is bound");
                } else {
                    tracing::error!(%why, accounts = exposed_candidates.len(),
                        "the Alpaca paper account is bound to several desk accounts: serving \
                         those with exposure behind a critical break");
                }
                return run_worker(cfg, pool, shutdown, true).await;
            }
            Err(error) => return Err(error).with_context(cannot),
        };
        let routed = routed_gateway(&pool, tenant, account, env)
            .await
            .with_context(cannot)?;
        if routed != cfg.gateway {
            bail!(
                "the {venue} worker cannot start: account {account} routes to {}",
                routed.as_str()
            );
        }
        // User decision D3 (2026-12-01): without DESK_LIVE_TRADING the live worker runs
        // exits-only while the live account has exposure (positions, working orders or unknown
        // submissions), and otherwise exits cleanly. Exits-only cancels working live entries;
        // every command is still checked at send (dispatch: entries never route).
        if cfg.gateway == GatewayKind::AlpacaLive && !cfg.live_trading {
            if !exits_only_start(&pool, tenant, account)
                .await
                .with_context(cannot)?
            {
                return Ok(Exit::NoLiveExposure);
            }
            exits_only = true;
        }
        // R1-6: the live keys must reach the venue account GO LIVE read. V-1: a venue that is
        // not ACTIVE or not readable, or allows shorts, still starts while the account has
        // exposure (behind a critical break), so that its stops, exits and fills are served.
        if cfg.gateway == GatewayKind::AlpacaLive {
            admit_live_venue(&pool, &cfg, tenant, account)
                .await
                .with_context(cannot)?;
        }
        // SC-11: the bound connection's symbol map, read once at start.
        let mut tx = storage::tx::scoped_read(&pool, tenant).await?;
        let symbols = storage::connections::alpaca_symbol_map(&mut tx, account, env)
            .await
            .with_context(cannot)?;
        tx.commit().await?;
        if let Some(alpaca) = cfg.alpaca.as_mut() {
            alpaca.symbol_map.extend(symbols);
        }
    }
    if shared(cfg.gateway) {
        start_market_ingest(
            &pool,
            cfg.gateway,
            cfg.live_trading || exits_only,
            &shutdown,
        )
        .await;
    }
    run_worker(cfg, pool, shutdown, false).await
}

/// The worker loop, once the start checks have passed.
/// `unbound`: a paper worker started before any binding existed; it returns [`Exit::Bound`] once
/// one appears.
async fn run_worker(
    cfg: WorkerConfig,
    pool: sqlx::PgPool,
    shutdown: CancellationToken,
    unbound: bool,
) -> anyhow::Result<Exit> {
    let ctx = WorkerCtx {
        pool,
        adapter: adapter(&cfg)?,
        cfg: Arc::new(cfg),
        clock: Arc::new(SystemClock),
        sims: Arc::default(),
        epochs: Arc::default(),
        shutdown,
    };
    let mut schedule = Schedule {
        restart_when_bound: unbound,
        ..Schedule::default()
    };
    tracing::info!(worker = %ctx.cfg.worker_id, gateway = ctx.cfg.gateway.as_str(), "account worker started");
    let mut counters_at = Instant::now() + COUNTERS_EVERY;
    while !ctx.shutdown.is_cancelled() {
        if Instant::now() >= counters_at {
            obs::log_snapshot();
            counters_at = Instant::now() + COUNTERS_EVERY;
        }
        let result = tokio::select! {
            result = async {
                renew_leases(&ctx, &mut schedule).await;
                pass(&ctx, &mut schedule).await
            } => result,
            () = ctx.shutdown.cancelled() => break,
        };
        if let Err(error) = result {
            tracing::error!(%error, "worker pass failed");
        }
        if schedule.bound {
            mark_in_flight_unknown(&ctx).await;
            return Ok(Exit::Bound);
        }
        // Short enough for instant pace; idle passes are a few cheap queries.
        tokio::select! {
            () = tokio::time::sleep(Duration::from_millis(50)) => {}
            () = ctx.shutdown.cancelled() => {}
        }
    }
    alert_stopping_with_exposure(&ctx).await;
    cancel_working_entries_on_shutdown(&ctx).await;
    mark_in_flight_unknown(&ctx).await;
    obs::log_snapshot();
    Ok(Exit::Shutdown)
}

/// A live worker that is stopping while its account holds exposure (positions, working orders,
/// unknown submissions) leaves that exposure on its resting stop, with nobody supervising it
/// until a worker starts again: an alert row per held live account, best effort.
async fn alert_stopping_with_exposure(ctx: &WorkerCtx) {
    if ctx.cfg.gateway != GatewayKind::AlpacaLive {
        return;
    }
    let held: Vec<AccountId> = ctx.epochs.lock().await.keys().copied().collect();
    let Ok(tenants) = storage::clock::tenants_with_work(&ctx.pool).await else {
        return;
    };
    for tenant in tenants {
        for account in &held {
            // Row-level security makes the exposure read empty under any other tenant.
            let open = match storage::connections::open_exposure(&ctx.pool, tenant, *account).await
            {
                Ok(open) => open,
                Err(error) => vec![format!("exposure unreadable: {error}")],
            };
            if open.is_empty() {
                continue;
            }
            tracing::error!(page = "operator", %account, exposure = %open.join(", "),
                "the live worker is stopping while its account holds exposure");
            obs::raise(
                &ctx.pool,
                tenant,
                *account,
                &format!("worker_stopping:{account}:{}", ctx.cfg.worker_id),
                storage::alerts::kind::WORKER_STOPPING_WITH_EXPOSURE,
                storage::alerts::AlertSeverity::Critical,
                serde_json::json!({ "worker_id": ctx.cfg.worker_id, "exposure": open }),
            )
            .await;
        }
    }
}

/// Partly filled entry window (by design on a real venue: a stop cannot rest while the entry buy
/// works). A worker that stops must not leave a buy working with shares unprotected: before the
/// lease is released, the cancel of every unsent or working entry of the accounts it holds is
/// queued (reason "worker stopping") and sent, bounded by the send deadline. What the venue
/// filled meanwhile is booked and protected by the next writer's supervisor. Alpaca paper and
/// Alpaca live alike, by gateway; the simulator cancels nothing at shutdown (its sessions are
/// replayed deterministically), and no other gateway sends orders.
async fn cancel_working_entries_on_shutdown(ctx: &WorkerCtx) {
    let env = match ctx.cfg.gateway {
        GatewayKind::AlpacaLive => Environment::Live,
        GatewayKind::AlpacaPaper => Environment::Paper,
        _ => return,
    };
    let held: Vec<AccountId> = ctx.epochs.lock().await.keys().copied().collect();
    let tenants = match storage::clock::tenants_with_work(&ctx.pool).await {
        Ok(tenants) => tenants,
        Err(error) => {
            tracing::error!(%error, "working entries not canceled at shutdown");
            return;
        }
    };
    let bound = dispatch::SEND_DEADLINE + Duration::from_secs(5);
    for tenant in tenants {
        for account in &held {
            // Row-level security makes this a no-op under any other tenant.
            let queued = storage::live_access::withdraw_entries_worker_stopping(
                &ctx.pool, tenant, *account, env,
            )
            .await;
            match queued {
                Ok(0) => {}
                Ok(n) => {
                    tracing::warn!(%account, n, env = env.as_str(),
                        "shutdown: working entries are canceled");
                    let sent = tokio::time::timeout(
                        bound,
                        dispatch::drain_with(ctx, tenant, *account, false),
                    )
                    .await;
                    match sent {
                        Ok(Ok(_)) => {}
                        Ok(Err(error)) => {
                            tracing::error!(%error, %account, "shutdown cancels not sent");
                        }
                        Err(_) => tracing::error!(%account, "shutdown cancels hit the deadline"),
                    }
                }
                Err(error) => tracing::error!(%error, %account, "shutdown cancels not queued"),
            }
        }
    }
}

/// SIGTERM: whatever this process still had in flight is now unknown.
async fn mark_in_flight_unknown(ctx: &WorkerCtx) {
    let held: Vec<(AccountId, i64)> = ctx
        .epochs
        .lock()
        .await
        .iter()
        .map(|(a, e)| (*a, *e))
        .collect();
    let tenants = match storage::clock::tenants_with_work(&ctx.pool).await {
        Ok(tenants) => tenants,
        Err(error) => {
            tracing::error!(%error, "in-flight commands not marked; the next writer will do it");
            return;
        }
    };
    for tenant in tenants {
        for (account, epoch) in &held {
            // Row-level security makes this a no-op under any other tenant.
            if let Err(error) =
                storage::dispatch::abandon_in_flight(&ctx.pool, tenant, *account, *epoch).await
            {
                tracing::error!(%error, %account, "in-flight commands not marked");
            }
        }
    }
}

/// The B1 test world shared with the storage tests (a nested `#[path]` cannot climb out of a
/// directory that does not exist).
#[cfg(test)]
#[path = "../../../crates/storage/tests/b1/support.rs"]
mod test_support;

/// A live entry whose decision names a strategy version approved for live (review E).
#[cfg(test)]
#[path = "../../../crates/storage/tests/b1/live_entry.rs"]
mod live_entry;

#[cfg(test)]
mod tests {
    use super::*;

    /// R-D 3: the reconciler tick marks a command with no recorded outcome unknown once it is
    /// older than the send deadline plus a margin; a young one is left alone.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_reconciler_tick_abandons_a_stale_in_flight_attempt(owner: sqlx::PgPool) {
        let w = test_support::world(owner.clone()).await;
        let epoch = storage::lease::acquire(
            &w.pool,
            w.tenant(),
            w.account(),
            "paper".parse().unwrap(),
            "w1",
        )
        .await
        .expect("lease");
        let run = w.run(2001, 11, "approved").await;
        w.entry(&run).await;
        storage::dispatch::claim_next(&w.pool, w.tenant(), w.account(), "w1", epoch)
            .await
            .expect("claim")
            .expect("an entry to claim");
        let ctx = WorkerCtx {
            pool: w.pool.clone(),
            cfg: Arc::new(WorkerConfig {
                database_url: String::new(),
                worker_id: "w".into(),
                gateway: GatewayKind::Simulator,
                sim_state_dir: PathBuf::new(),
                fixtures_dir: PathBuf::new(),
                strategies_dir: PathBuf::new(),
                alpaca: None,
                reconcile_interval: Duration::from_secs(30),
                sim_faults: sim::SimFaults::default(),
                decision_deadline: Duration::from_secs(345),
                live_trading: false,
            }),
            clock: Arc::new(SystemClock),
            adapter: Arc::new(gateway::Unavailable(GatewayKind::Simulator)),
            sims: Arc::default(),
            epochs: Arc::default(),
            shutdown: Default::default(),
        };
        ctx.epochs.lock().await.insert(w.account(), epoch);
        let outcome = "SELECT outcome FROM desk.dispatch_attempt";
        abandon_stale_attempts(&ctx, w.tenant(), w.account()).await;
        assert_eq!(w.text(outcome).await, "in_flight", "young: left alone");
        sqlx::query("UPDATE desk.dispatch_attempt SET started_at = started_at - interval '1 hour'")
            .execute(&owner)
            .await
            .expect("age");
        abandon_stale_attempts(&ctx, w.tenant(), w.account()).await;
        assert_eq!(w.text(outcome).await, "unknown");
    }

    #[test]
    fn only_paper_and_read_only_gateways_start() {
        assert_eq!(
            allowed_gateway("simulator", false).unwrap(),
            GatewayKind::Simulator
        );
        assert_eq!(
            allowed_gateway("alpaca-paper", false).unwrap(),
            GatewayKind::AlpacaPaper
        );
        assert!(allowed_gateway("robinhood-mcp", false).is_err());
        assert_eq!(
            allowed_gateway("robinhood-mcp", true).unwrap(),
            GatewayKind::RobinhoodMcp
        );
        for name in ["alpaca", "alpaca-live", "live", ""] {
            assert!(allowed_gateway(name, true).is_err(), "{name}");
        }
    }

    #[test]
    fn alpaca_live_starts_with_or_without_the_operator_flag_never_read_only() {
        for name in ["alpaca-live", "alpaca_live"] {
            // Flipped for user decision D3 (2026-12-01, exits-only supervisor): without the flag
            // the live worker may start; `start` keeps it exits-only while the live account has
            // exposure and exits otherwise, and dispatch never sends an entry.
            assert_eq!(
                allowed_gateway_with(name, false, false).unwrap(),
                GatewayKind::AlpacaLive
            );
            assert!(allowed_gateway_with(name, true, false).is_err(), "{name}");
            assert_eq!(
                allowed_gateway_with(name, false, true).unwrap(),
                GatewayKind::AlpacaLive
            );
            assert!(allowed_gateway_with(name, true, true).is_err(), "{name}");
        }
        // The flag widens nothing else.
        for live_trading in [false, true] {
            assert_eq!(
                allowed_gateway_with("alpaca-paper", false, live_trading).unwrap(),
                GatewayKind::AlpacaPaper
            );
            assert!(allowed_gateway_with("robinhood-mcp", false, live_trading).is_err());
            for name in ["alpaca", "live", "robinhood-live", "alpaca-live ", ""] {
                assert!(
                    allowed_gateway_with(name, false, live_trading).is_err(),
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn the_live_adapter_takes_the_live_host_only() {
        let cfg = |base: &str| WorkerConfig {
            database_url: String::new(),
            worker_id: "w".into(),
            gateway: GatewayKind::AlpacaLive,
            sim_state_dir: PathBuf::new(),
            fixtures_dir: PathBuf::new(),
            strategies_dir: PathBuf::new(),
            alpaca: Some(AlpacaConfig {
                base_url: base.into(),
                stream_url: LIVE_STREAM.into(),
                key_id: "k".into(),
                secret: "s".into(),
                allow_non_paper_host_for_tests: false,
                symbol_map: Default::default(),
            }),
            reconcile_interval: Duration::from_secs(30),
            sim_faults: sim::SimFaults::default(),
            decision_deadline: Duration::from_secs(345),
            live_trading: true,
        };
        // The tests build brokers with the testkit feature, whose sealed host policy refuses the
        // real live host (a stub build can never send a real order) and takes loopback only.
        assert!(
            adapter(&cfg(LIVE_API)).is_err(),
            "a testkit build never takes the real live host"
        );
        let mut stub = cfg(LIVE_API);
        if let Some(a) = stub.alpaca.as_mut() {
            a.base_url = "http://127.0.0.1:9".into();
            a.stream_url = "ws://127.0.0.1:9/stream".into();
            a.allow_non_paper_host_for_tests = true;
        }
        let live = adapter(&stub).expect("loopback stub");
        assert_eq!(live.kind(), GatewayKind::AlpacaLive);
        assert!(adapter(&cfg(PAPER_API)).is_err(), "never the paper host");
        let mut none = cfg(LIVE_API);
        none.alpaca = None;
        assert!(adapter(&none).is_err());
        // And a paper worker never gets the live host.
        let mut paper = cfg(LIVE_API);
        paper.gateway = GatewayKind::AlpacaPaper;
        assert!(adapter(&paper).is_err());
    }

    #[test]
    fn the_configured_symbol_map_is_strict() {
        let map = parse_symbol_map(r#"{"SYN:KITE":"AAPL"}"#).unwrap();
        assert_eq!(map.get("SYN:KITE").map(String::as_str), Some("AAPL"));
        for blank in ["", "  "] {
            assert!(parse_symbol_map(blank).unwrap().is_empty());
        }
        for bad in [
            "AAPL",
            "[]",
            r#"{"SYN:KITE":1}"#,
            r#"{"SYN:KITE":" "}"#,
            r#"{"":"AAPL"}"#,
        ] {
            assert!(parse_symbol_map(bad).is_err(), "{bad}");
        }
    }

    /// A worker of `gateway` against the seeded workspace, after `sql` has run. An Alpaca live
    /// worker has the operator flag.
    async fn context(owner: &sqlx::PgPool, gateway: GatewayKind, sql: &str) -> WorkerCtx {
        context_flag(owner, gateway, gateway == GatewayKind::AlpacaLive, sql).await
    }

    async fn context_flag(
        owner: &sqlx::PgPool,
        gateway: GatewayKind,
        live_trading: bool,
        sql: &str,
    ) -> WorkerCtx {
        sqlx::query(sql).execute(owner).await.expect(sql);
        let cfg = WorkerConfig {
            database_url: String::new(),
            worker_id: "w".into(),
            gateway,
            sim_state_dir: PathBuf::new(),
            fixtures_dir: PathBuf::new(),
            strategies_dir: PathBuf::new(),
            alpaca: None,
            reconcile_interval: Duration::from_secs(30),
            sim_faults: sim::SimFaults::default(),
            decision_deadline: Duration::from_secs(345),
            live_trading,
        };
        WorkerCtx {
            pool: storage::testkit::role_pool(owner, "desk_worker").await,
            cfg: Arc::new(cfg),
            clock: Arc::new(SystemClock),
            adapter: Arc::new(gateway::Unavailable(gateway)),
            sims: Arc::default(),
            epochs: Arc::default(),
            shutdown: Default::default(),
        }
    }

    async fn leases(owner: &sqlx::PgPool) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM desk.account_writer_lease")
            .fetch_one(owner)
            .await
            .expect("leases")
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_simulator_worker_leaves_an_alpaca_account_alone(owner: sqlx::PgPool) {
        let seed = storage::testkit::seeded(&owner).await;
        let ctx = context(
            &owner,
            GatewayKind::Simulator,
            "UPDATE desk.broker_connection SET support_status = 'withdrawn'
              WHERE broker = 'simulator'",
        )
        .await;
        let (tenant, account) = (seed.ids.tenant, seed.ids.paper_account);
        let served = ensure_account(&ctx, tenant, account, Environment::Paper)
            .await
            .expect("pass");
        assert!(!served);
        assert_eq!(leases(&owner).await, 0);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_alpaca_worker_serves_only_the_bound_account(owner: sqlx::PgPool) {
        let seed = storage::testkit::seeded(&owner).await;
        let ctx = context(
            &owner,
            GatewayKind::AlpacaPaper,
            "UPDATE desk.broker_connection SET support_status = 'withdrawn'
              WHERE broker = 'alpaca'",
        )
        .await;
        let (tenant, account) = (seed.ids.tenant, seed.ids.paper_account);
        let served = ensure_account(&ctx, tenant, account, Environment::Paper)
            .await
            .expect("pass");
        assert!(!served);
        assert_eq!(leases(&owner).await, 0);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_alpaca_worker_leaves_a_bound_account_that_routes_to_the_simulator(
        owner: sqlx::PgPool,
    ) {
        let seed = storage::testkit::seeded(&owner).await;
        // As seeded: one Alpaca binding, but the simulator connection wins the routing.
        let ctx = context(&owner, GatewayKind::AlpacaPaper, "SELECT 1").await;
        let (tenant, account) = (seed.ids.tenant, seed.ids.paper_account);
        let served = serves(&ctx, tenant, account, Environment::Paper)
            .await
            .expect("serves");
        assert!(!served, "its orders go to the simulator");
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_held_lease_is_released_when_the_binding_changes(owner: sqlx::PgPool) {
        let seed = storage::testkit::seeded(&owner).await;
        let ctx = context(&owner, GatewayKind::Simulator, "SELECT 1").await;
        let (tenant, account) = (seed.ids.tenant, seed.ids.paper_account);
        let served = ensure_account(&ctx, tenant, account, Environment::Paper)
            .await
            .expect("pass");
        assert!(served);
        let mut schedule = Schedule::default();
        schedule
            .leases
            .insert(account, (tenant, Environment::Paper));
        renew_leases(&ctx, &mut schedule).await;
        assert!(
            ctx.epochs.lock().await.contains_key(&account),
            "an unchanged binding keeps the lease"
        );

        sqlx::query(
            "UPDATE desk.broker_connection SET support_status = 'withdrawn'
              WHERE broker = 'simulator'",
        )
        .execute(&owner)
        .await
        .expect("switch");
        schedule.renew_at = None;
        renew_leases(&ctx, &mut schedule).await;
        assert!(ctx.epochs.lock().await.is_empty(), "epoch dropped");
        assert!(schedule.leases.is_empty(), "no longer renewed");
        let conflicts: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM desk.reconciliation_break WHERE kind = 'writer_conflict'",
        )
        .fetch_one(&owner)
        .await
        .expect("breaks");
        assert_eq!(conflicts, 0, "a binding change is not a writer conflict");
        let served = ensure_account(&ctx, tenant, account, Environment::Paper)
            .await
            .expect("pass");
        assert!(!served);
    }

    /// The live account with all five live-access steps done by a person (as `desk_api`).
    async fn unlock_live(owner: &sqlx::PgPool, seed: &storage::testkit::SeededTenant) {
        use domain::live::{ExpiryChoice, LiveAuthority, LiveLimits};
        use storage::live_access::{self, BrokerInput, BrokerReading, LiveBroker};
        let api = storage::testkit::role_pool(owner, "desk_api").await;
        let (tenant, user) = (seed.ids.tenant, seed.ids.user);
        let now = SystemClock.now();
        let broker = BrokerInput {
            broker: LiveBroker::Alpaca,
            alias: "Main".into(),
            credential_ref: "vault:alpaca-live".into(),
        };
        live_access::save_broker(&api, tenant, user, broker, true, now)
            .await
            .unwrap();
        sqlx::raw_sql(&format!(
            "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
               mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
               idempotency_key, request_hash, created_at)
             VALUES ('{tenant}', gen_random_uuid(), 'R-3001', '{}', 'paper', '{}', 1, 'full_team',
               'earnings-session', 'test', 'Closed', '[]', 'proof-run', 'h', now());
             INSERT INTO desk.receipt_revision (tenant_id, run_id, revision, trade_id, status, body,
               journal_watermark, usage_watermark)
             SELECT tenant_id, run_id, 1, gen_random_uuid(), 'final',
               '{{\"net_contribution\":\"1.00\",\"open_quantity\":0,\"reconciled_at\":\"2026-11-20T16:00:00Z\"}}',
               'j', 'u' FROM desk.workflow_run WHERE display_id = 'R-3001';",
            seed.ids.paper_account, seed.ids.mandate
        ))
        .execute(owner)
        .await
        .unwrap();
        let limits = LiveLimits {
            capital: rust_decimal::Decimal::from(2050),
            planned_loss: rust_decimal::Decimal::from(25),
            stress_limit: rust_decimal::Decimal::from(55),
            daily_loss: rust_decimal::Decimal::from(100),
        };
        live_access::save_limits(&api, tenant, user, limits, true, now)
            .await
            .unwrap();
        live_access::save_authority(
            &api,
            tenant,
            user,
            LiveAuthority::Review,
            ExpiryChoice::Days7,
            true,
            now,
        )
        .await
        .unwrap();
        let reading = BrokerReading {
            broker_account_ref: "LIVE-1".into(),
            cash: rust_decimal::Decimal::from(5000),
            positions: Vec::new(),
        };
        live_access::unlock(&api, tenant, user, "GO LIVE", reading, true, now)
            .await
            .unwrap();
    }

    #[test]
    fn live_commands_are_classified_by_risk() {
        use brokers::SimOrderRole;
        use domain::live::LiveAction;
        let entry = dispatch::live_action("entry.ready", SimOrderRole::Entry);
        assert!(matches!(entry, LiveAction::Entry { .. }));
        assert!(matches!(
            dispatch::live_action("replace.requested", SimOrderRole::Entry),
            LiveAction::Entry { .. }
        ));
        for (event, role) in [
            ("cancel.requested", SimOrderRole::Entry),
            ("protective.ready", SimOrderRole::Protective),
            ("replace.requested", SimOrderRole::Protective),
            ("flatten.ready", SimOrderRole::Exit),
            ("cancel.requested", SimOrderRole::Protective),
        ] {
            assert_eq!(
                dispatch::live_action(event, role),
                LiveAction::Exit,
                "{event}"
            );
        }
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_live_send_check_is_read_fresh_for_every_command(owner: sqlx::PgPool) {
        use domain::live::{LiveAction, RunSource};
        let seed = storage::testkit::seeded(&owner).await;
        let (tenant, account) = (seed.ids.tenant, seed.ids.live_account);
        let live = context(&owner, GatewayKind::AlpacaLive, "SELECT 1").await;
        let fixture = dispatch::live_action("entry.ready", brokers::SimOrderRole::Entry);
        let market = LiveAction::Entry {
            run_source: RunSource::Market,
            automatic: false,
        };
        async fn refusal_of(
            ctx: &WorkerCtx,
            tenant: TenantId,
            account: AccountId,
            intent: domain::ids::IntentId,
            action: LiveAction,
        ) -> anyhow::Result<Option<&'static str>> {
            dispatch::live_refusal(ctx, tenant, account, intent, action, None).await
        }
        let intent = std::cell::Cell::new(crate::live_entry::any_intent());
        let refusal = |ctx, action| refusal_of(ctx, tenant, account, intent.get(), action);
        // Locked: no entry goes out. Exits are gated on the live account and the operator flag
        // only (R1-1, FIX-GATE): a stop must never wait for the live access steps.
        for action in [fixture, market] {
            assert_eq!(
                refusal(&live, action).await.unwrap(),
                Some("local:live_disabled")
            );
        }
        assert_eq!(refusal(&live, LiveAction::Exit).await.unwrap(), None);
        unlock_live(&owner, &seed).await;
        // Unlocked: a market-data entry (its decision names a strategy version approved for
        // live) and exits pass; fixture entries never do.
        intent.set(
            crate::live_entry::approved_live_entry(
                &owner,
                tenant,
                seed.ids.user,
                seed.ids.paper_account,
                seed.ids.mandate,
                account,
                SystemClock.now(),
            )
            .await,
        );
        // An entry also needs a venue read within 2 x the reconcile interval (LS2-2).
        assert_eq!(
            refusal(&live, market).await.unwrap(),
            Some("local:live_disabled"),
            "no venue read yet"
        );
        storage::venue_health::record_ok(&live.pool, tenant, account, SystemClock.now())
            .await
            .unwrap();
        pin_approved_calibration(&owner, tenant, seed.ids.user, intent.get()).await;
        assert_eq!(refusal(&live, market).await.unwrap(), None);
        assert_eq!(refusal(&live, LiveAction::Exit).await.unwrap(), None);
        assert_eq!(
            refusal(&live, fixture).await.unwrap(),
            Some("local:live_disabled")
        );
        // A worker without the live gateway (no operator flag) sends nothing live.
        let sim = context(&owner, GatewayKind::Simulator, "SELECT 1").await;
        assert_eq!(
            refusal(&sim, market).await.unwrap(),
            Some("local:live_disabled")
        );
        assert_eq!(
            refusal(&sim, LiveAction::Exit).await.unwrap(),
            Some("local:live_disabled")
        );
        // Revoked between two commands: the next entry is refused, exits still go.
        let api = storage::testkit::role_pool(&owner, "desk_api").await;
        storage::live_access::revoke(&api, tenant, seed.ids.user, "stop", true, SystemClock.now())
            .await
            .unwrap();
        assert_eq!(
            refusal(&live, market).await.unwrap(),
            Some("local:live_disabled")
        );
        assert_eq!(refusal(&live, LiveAction::Exit).await.unwrap(), None);
    }

    /// LS2-4: a calibration revoked between T1 and send stops a Market entry at send; an exit
    /// never reads it.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_calibration_revoked_before_the_send_stops_a_market_entry(owner: sqlx::PgPool) {
        use domain::live::{LiveAction, RunSource};
        let seed = storage::testkit::seeded(&owner).await;
        let (tenant, account) = (seed.ids.tenant, seed.ids.live_account);
        let live = context(&owner, GatewayKind::AlpacaLive, "SELECT 1").await;
        unlock_live(&owner, &seed).await;
        let intent = crate::live_entry::approved_live_entry(
            &owner,
            tenant,
            seed.ids.user,
            seed.ids.paper_account,
            seed.ids.mandate,
            account,
            SystemClock.now(),
        )
        .await;
        storage::venue_health::record_ok(&live.pool, tenant, account, SystemClock.now())
            .await
            .unwrap();
        let market = LiveAction::Entry {
            run_source: RunSource::Market,
            automatic: false,
        };
        let send = |action| dispatch::live_refusal(&live, tenant, account, intent, action, None);
        // A stored-scored run carries a `calibrations` key in its run.created snapshot (CS
        // narrowing); without a pin it is refused at send as at T1.
        sqlx::query(
            "INSERT INTO desk.trace_event (tenant_id, run_id, seq, event_id, event_type, account_id,
               environment, correlation_id, producer, producer_key, occurred_at, summary, payload)
             SELECT i.tenant_id, d.run_id, 1, gen_random_uuid(), 'run.created', i.account_id,
                    i.environment, gen_random_uuid(), 'api', 'test-run-created', now(), 'created',
                    '{\"snapshot\":{\"calibrations\":[]}}'::jsonb
               FROM desk.order_intent i
               JOIN desk.decision d ON d.tenant_id = i.tenant_id AND d.decision_id = i.decision_id
              WHERE i.intent_id = $1",
        )
        .bind(intent.as_uuid())
        .execute(&owner)
        .await
        .unwrap();
        assert_eq!(send(market).await.unwrap(), Some("local:live_disabled"));
        let cal = pin_approved_calibration(&owner, tenant, seed.ids.user, intent).await;
        assert_eq!(send(market).await.unwrap(), None);
        revoke_calibration(&owner, tenant, seed.ids.user, cal).await;
        assert_eq!(send(market).await.unwrap(), Some("local:live_disabled"));
        assert_eq!(send(LiveAction::Exit).await.unwrap(), None);
    }

    /// User decision D3 (2026-12-01): an `alpaca-live` worker without DESK_LIVE_TRADING exits
    /// cleanly with no live exposure, and with exposure runs exits-only: it cancels working live
    /// entries, sends sells within the position and cancels, and never an entry or a buy.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_exits_only_worker_sends_exits_within_the_position_and_never_entries(
        owner: sqlx::PgPool,
    ) {
        use domain::live::{LiveAction, OutgoingCommand, RunSource};
        let seed = storage::testkit::seeded(&owner).await;
        let (tenant, account) = (seed.ids.tenant, seed.ids.live_account);
        let ctx = context_flag(&owner, GatewayKind::AlpacaLive, false, "SELECT 1").await;
        // No exposure: the start says exit.
        assert!(!exits_only_start(&ctx.pool, tenant, account).await.unwrap());
        let sell = |qty| OutgoingCommand {
            cancel: false,
            sell: true,
            qty,
        };
        let exit = crate::live_entry::any_intent();
        assert_eq!(
            dispatch::live_refusal(&ctx, tenant, account, exit, LiveAction::Exit, Some(sell(1)))
                .await
                .unwrap(),
            Some("local:live_disabled"),
            "Off: nothing goes out"
        );
        // A working live entry (unlocked earlier), then the flag goes off with a live position.
        unlock_live(&owner, &seed).await;
        let entry = crate::live_entry::approved_live_entry(
            &owner,
            tenant,
            seed.ids.user,
            seed.ids.paper_account,
            seed.ids.mandate,
            account,
            SystemClock.now(),
        )
        .await;
        let exit = uuid::Uuid::new_v4();
        sqlx::raw_sql(&format!(
            "INSERT INTO desk.position_episode (tenant_id, episode_id, account_id, environment,
               mandate_id, run_id, instrument_id, strategy_version_id, exit_policy, held_qty,
               desired_protective_qty, confirmed_protective_qty, state, opened_at)
             VALUES ('{t}', gen_random_uuid(), '{a}', 'live', '{m}', gen_random_uuid(), 'AAPL',
               'event-continuation@6', '{{}}', 10, 10, 0, 'open', now());
             INSERT INTO desk.order_intent (tenant_id, account_id, environment, intent_id,
               client_order_id, kind, side, order_type, decision_digest, strategy_digest,
               instrument_id, quantity, fee_cap_usd, expires_at, state, leaves_qty, gateway)
             VALUES ('{t}', '{a}', 'live', '{exit}', 'desk-x-{s}', 'exit', 'sell', 'market',
               'sha256:d', 'sha256:s', 'AAPL', 6, 1, now() + interval '1 day', 'submitting', 6,
               'alpaca_live');",
            t = tenant.as_uuid(),
            a = account.as_uuid(),
            m = seed.ids.mandate.as_uuid(),
            s = exit.simple(),
        ))
        .execute(&owner)
        .await
        .unwrap();
        let exit = domain::ids::IntentId::from_uuid(exit);
        assert!(exits_only_start(&ctx.pool, tenant, account).await.unwrap());
        let state: String =
            sqlx::query_scalar("SELECT state FROM desk.order_intent WHERE intent_id = $1")
                .bind(entry.as_uuid())
                .fetch_one(&owner)
                .await
                .unwrap();
        assert_eq!(
            state, "cancel_pending",
            "working live entries are cancelled"
        );
        let refusal = |intent, action, cmd| {
            let ctx = &ctx;
            async move {
                dispatch::live_refusal(ctx, tenant, account, intent, action, cmd)
                    .await
                    .unwrap()
            }
        };
        // Within the position: goes out. Beyond it, a buy, or no command: refused.
        assert_eq!(refusal(exit, LiveAction::Exit, Some(sell(6))).await, None);
        for cmd in [
            Some(sell(11)),
            Some(OutgoingCommand {
                cancel: false,
                sell: false,
                qty: 1,
            }),
            None,
        ] {
            assert_eq!(
                refusal(exit, LiveAction::Exit, cmd).await,
                Some("local:live_disabled"),
                "{cmd:?}"
            );
        }
        // The entry's cancel goes out; the entry itself never does.
        let cancel = OutgoingCommand {
            cancel: true,
            sell: false,
            qty: 1,
        };
        assert_eq!(refusal(entry, LiveAction::Exit, Some(cancel)).await, None);
        let market = LiveAction::Entry {
            run_source: RunSource::Market,
            automatic: false,
        };
        assert_eq!(
            refusal(entry, market, Some(sell(1))).await,
            Some("local:live_disabled")
        );
        // The same account with the flag on: Full, as before.
        let full = context(&owner, GatewayKind::AlpacaLive, "SELECT 1").await;
        assert_eq!(
            dispatch::live_refusal(&full, tenant, account, exit, LiveAction::Exit, None)
                .await
                .unwrap(),
            None
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn only_the_live_worker_serves_the_live_account(owner: sqlx::PgPool) {
        let seed = storage::testkit::seeded(&owner).await;
        let (tenant, account) = (seed.ids.tenant, seed.ids.live_account);
        let live = context(&owner, GatewayKind::AlpacaLive, "SELECT 1").await;
        let sim = context(&owner, GatewayKind::Simulator, "SELECT 1").await;
        // Locked and not routed to Alpaca live: nobody may serve it.
        assert!(!serves(&live, tenant, account, Environment::Live)
            .await
            .unwrap());
        assert!(serves(&sim, tenant, account, Environment::Live)
            .await
            .is_err());
        unlock_live(&owner, &seed).await;
        assert!(serves(&live, tenant, account, Environment::Live)
            .await
            .unwrap());
        assert!(!serves(&sim, tenant, account, Environment::Live)
            .await
            .unwrap());
        // The live worker never serves the paper account.
        let paper = seed.ids.paper_account;
        assert!(!serves(&live, tenant, paper, Environment::Paper)
            .await
            .unwrap());
    }

    use crate::test_support as support;

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_robinhood_worker_never_serves_an_account_routed_elsewhere(owner: sqlx::PgPool) {
        let seed = storage::testkit::seeded(&owner).await;
        let tenant = seed.ids.tenant;
        let rh = context(&owner, GatewayKind::RobinhoodMcp, "SELECT 1").await;
        // The paper account routes to the simulator; the live account is locked.
        for (account, env) in [
            (seed.ids.paper_account, Environment::Paper),
            (seed.ids.live_account, Environment::Live),
        ] {
            assert!(!serves(&rh, tenant, account, env).await.unwrap(), "{env:?}");
            assert!(!ensure_account(&rh, tenant, account, env).await.unwrap());
        }
        // Unlocked, the live account routes to Alpaca live: still not Robinhood's to take.
        unlock_live(&owner, &seed).await;
        let live = seed.ids.live_account;
        assert!(!serves(&rh, tenant, live, Environment::Live).await.unwrap());
        assert!(!ensure_account(&rh, tenant, live, Environment::Live)
            .await
            .unwrap());
        assert_eq!(leases(&owner).await, 0, "no lease taken, nobody fenced");
    }

    async fn breaks(owner: &sqlx::PgPool, reference: &str) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT severity FROM desk.reconciliation_break
              WHERE status = 'open' AND kind = 'external_activity' AND details->>'ref' = $1",
        )
        .bind(reference)
        .fetch_all(owner)
        .await
        .unwrap()
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_exposed_account_is_kept_when_its_paper_binding_turns_ambiguous(
        owner: sqlx::PgPool,
    ) {
        let w = support::world(owner.clone()).await;
        let (tenant, account) = (w.tenant(), w.account());
        // Tenant a's orders go to Alpaca paper; the worker holds its lease.
        let ctx = context(
            &owner,
            GatewayKind::AlpacaPaper,
            "UPDATE desk.broker_connection SET support_status = 'withdrawn'
              WHERE broker = 'simulator'",
        )
        .await;
        let epoch = match storage::lease::try_acquire(
            &ctx.pool,
            tenant,
            account,
            Environment::Paper,
            "w",
            GatewayKind::AlpacaPaper,
        )
        .await
        .unwrap()
        {
            storage::lease::Acquire::Acquired(epoch) => epoch,
            busy => panic!("{busy:?}"),
        };
        ctx.epochs.lock().await.insert(account, epoch);
        let mut schedule = Schedule::default();
        schedule
            .leases
            .insert(account, (tenant, Environment::Paper));
        let run = w.run(2001, 11, "approved").await;
        w.entry(&run).await;
        // A second tenant routes its paper account to Alpaca too: both placeholders point at the
        // one broker account, so its binding is ambiguous.
        let b = storage::testkit::second_tenant(&owner).await;
        sqlx::query(
            "UPDATE desk.broker_connection SET support_status = 'withdrawn'
              WHERE tenant_id = $1 AND broker = 'simulator'",
        )
        .bind(b.ids.tenant.as_uuid())
        .execute(&owner)
        .await
        .unwrap();
        renew_leases(&ctx, &mut schedule).await;
        assert!(
            ctx.epochs.lock().await.contains_key(&account),
            "an account with a working order and a reservation is not given up"
        );
        assert!(schedule.leases.contains_key(&account));
        assert_eq!(breaks(&owner, "binding:alpaca_paper").await, ["critical"]);
        // A sync opens the same break instead of skipping the venue in silence.
        sqlx::query("UPDATE desk.reconciliation_break SET status = 'resolved'")
            .execute(&owner)
            .await
            .unwrap();
        let synced = booking::sync_shared(
            &ctx,
            tenant,
            account,
            Environment::Paper,
            ctx.adapter.as_ref(),
        )
        .await;
        assert!(synced.is_err(), "the test venue lists nothing");
        assert_eq!(breaks(&owner, "binding:alpaca_paper").await, ["critical"]);
        // Nothing open any more: the ambiguous account is released.
        sqlx::query("DELETE FROM desk.risk_reservation")
            .execute(&owner)
            .await
            .unwrap();
        sqlx::query("UPDATE desk.order_intent SET state = 'canceled'")
            .execute(&owner)
            .await
            .unwrap();
        sqlx::query("UPDATE desk.outbox SET published_at = now()")
            .execute(&owner)
            .await
            .unwrap();
        let open = storage::connections::open_exposure(&ctx.pool, tenant, account)
            .await
            .unwrap();
        assert!(open.is_empty(), "{open:?}");
        schedule.renew_at = None;
        renew_leases(&ctx, &mut schedule).await;
        assert!(ctx.epochs.lock().await.is_empty());
        assert!(schedule.leases.is_empty());
    }

    /// A loopback stand-in for the live venue's `GET /v2/account` and, with `no_shorting`,
    /// `GET /v2/account/configurations` (none: that read fails).
    async fn live_venue_with(
        id: &str,
        status: &str,
        no_shorting: Option<bool>,
    ) -> wiremock::MockServer {
        use wiremock::matchers::{method, path};
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(method("GET"))
            .and(path("/v2/account"))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "id": id, "status": status, "currency": "USD", "cash": "5000.00"
                })),
            )
            .mount(&server)
            .await;
        if let Some(no_shorting) = no_shorting {
            wiremock::Mock::given(method("GET"))
                .and(path("/v2/account/configurations"))
                .respond_with(
                    wiremock::ResponseTemplate::new(200)
                        .set_body_json(serde_json::json!({ "no_shorting": no_shorting })),
                )
                .mount(&server)
                .await;
        }
        server
    }

    async fn live_venue(id: &str, status: &str) -> wiremock::MockServer {
        live_venue_with(id, status, Some(true)).await
    }

    fn with_live_venue(ctx: WorkerCtx, venue: &wiremock::MockServer) -> WorkerCtx {
        let mut cfg = (*ctx.cfg).clone();
        cfg.alpaca = Some(AlpacaConfig {
            base_url: venue.uri(),
            stream_url: "ws://127.0.0.1:9/stream".into(),
            key_id: "live-k".into(),
            secret: "live-s".into(),
            allow_non_paper_host_for_tests: true,
            symbol_map: Default::default(),
        });
        WorkerCtx {
            cfg: Arc::new(cfg),
            ..ctx
        }
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_live_lease_needs_the_account_go_live_read(owner: sqlx::PgPool) {
        let seed = storage::testkit::seeded(&owner).await;
        let (tenant, live) = (seed.ids.tenant, seed.ids.live_account);
        unlock_live(&owner, &seed).await; // reads LIVE-1
        let base = || context(&owner, GatewayKind::AlpacaLive, "SELECT 1");
        // No credentials: refused, fail closed.
        let none = base().await;
        assert!(read_live_venue(&none.pool, &none.cfg, tenant, live)
            .await
            .is_err());
        // The right account, open for trading.
        let venue = live_venue("LIVE-1", "ACTIVE").await;
        let right = with_live_venue(base().await, &venue);
        assert_eq!(
            read_live_venue(&right.pool, &right.cfg, tenant, live)
                .await
                .expect("the account GO LIVE read"),
            (LiveVenue::Ready, Some("LIVE-1".to_string()))
        );
        // Another account, or one not ACTIVE: no lease is taken.
        for (id, status) in [("LIVE-2", "ACTIVE"), ("LIVE-1", "ACCOUNT_CLOSED")] {
            let venue = live_venue(id, status).await;
            let ctx = with_live_venue(base().await, &venue);
            let refused = ensure_account(&ctx, tenant, live, Environment::Live).await;
            assert!(refused.is_err(), "{id} {status}");
            assert_eq!(leases(&owner).await, 0, "{id} {status}");
        }
    }

    fn live_read(id: &str, status: &str) -> AlpacaLiveAccount {
        AlpacaLiveAccount {
            account_id: id.into(),
            status: status.into(),
            currency: "USD".into(),
            cash: rust_decimal::Decimal::from(5000),
        }
    }

    /// V-1/V-3: the judgement of the live venue and the lease decision, without IO.
    #[test]
    fn an_unready_live_venue_is_served_only_with_exposure() {
        let shorts = |no_shorting| Ok(AlpacaAccountConfiguration { no_shorting });
        let ready = judge_live_venue(Ok(live_read("L", "ACTIVE")), shorts(true), "L");
        assert_eq!(ready, LiveVenue::Ready);
        let mismatch = judge_live_venue(Ok(live_read("M", "ACCOUNT_CLOSED")), shorts(false), "L");
        assert!(matches!(mismatch, LiveVenue::Mismatch(_)), "{mismatch:?}");
        for unready in [
            judge_live_venue(Ok(live_read("L", "ACCOUNT_CLOSED")), shorts(true), "L"),
            judge_live_venue(Err("timed out".into()), shorts(true), "L"),
            judge_live_venue(Ok(live_read("L", "ACTIVE")), shorts(false), "L"),
            judge_live_venue(Ok(live_read("L", "ACTIVE")), Err("404".into()), "L"),
        ] {
            assert!(matches!(unready, LiveVenue::Unready(_)), "{unready:?}");
            assert!(take_live_lease(&unready, true).is_ok(), "{unready:?}");
            assert!(take_live_lease(&unready, false).is_err(), "{unready:?}");
        }
        assert!(take_live_lease(&mismatch, true).is_err());
        assert!(take_live_lease(&ready, false).is_ok());
    }

    /// An open live lot (a live position at the venue).
    async fn open_live_lot(owner: &sqlx::PgPool, seed: &storage::testkit::SeededTenant) {
        sqlx::query(
            "INSERT INTO desk.lot (tenant_id, lot_id, account_id, environment, mandate_id,
               instrument_id, open_execution_id, opened_at, quantity_initial, quantity_open,
               unit_cost_usd)
             VALUES ($1, gen_random_uuid(), $2, 'live', $3, 'AAPL', 'exec-v1', now(), 5, 5, 190)",
        )
        .bind(seed.ids.tenant.as_uuid())
        .bind(seed.ids.live_account.as_uuid())
        .bind(seed.ids.mandate.as_uuid())
        .execute(owner)
        .await
        .unwrap();
    }

    /// Puts the account's current writer epoch (taken in the database) into the context.
    async fn hold(ctx: &WorkerCtx, owner: &sqlx::PgPool, account: AccountId) {
        let epoch: i64 = sqlx::query_scalar(
            "SELECT writer_epoch FROM desk.account_writer_lease WHERE account_id = $1",
        )
        .bind(account.as_uuid())
        .fetch_one(owner)
        .await
        .unwrap();
        ctx.epochs.lock().await.insert(account, epoch);
    }

    async fn live_venue_breaks(owner: &sqlx::PgPool) -> Vec<(String, String)> {
        sqlx::query_as(
            "SELECT severity, status FROM desk.reconciliation_break
              WHERE kind = 'external_activity' AND details->>'ref' = $1 ORDER BY created_at",
        )
        .bind(LIVE_VENUE_REF)
        .fetch_all(owner)
        .await
        .unwrap()
    }

    /// V-1: after a restart, a live account with an open position is taken although the venue is
    /// not ACTIVE (or allows shorts, or does not answer), behind a critical break: its stops,
    /// exits, cancels and fills must go on. Keys that reach another account are still refused.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_exposed_live_account_is_served_behind_a_break_when_the_venue_is_not_ready(
        owner: sqlx::PgPool,
    ) {
        let seed = storage::testkit::seeded(&owner).await;
        let (tenant, live) = (seed.ids.tenant, seed.ids.live_account);
        unlock_live(&owner, &seed).await; // reads LIVE-1
        open_live_lot(&owner, &seed).await;
        let base = || context(&owner, GatewayKind::AlpacaLive, "SELECT 1");
        // Another account: refused even with exposure (a visible break says why).
        let other = live_venue("LIVE-2", "ACTIVE").await;
        let ctx = with_live_venue(base().await, &other);
        assert!(ensure_account(&ctx, tenant, live, Environment::Live)
            .await
            .is_err());
        assert_eq!(leases(&owner).await, 0);
        assert_eq!(live_venue_breaks(&owner).await.len(), 1);
        sqlx::query("UPDATE desk.reconciliation_break SET status = 'resolved'")
            .execute(&owner)
            .await
            .unwrap();
        // Not ACTIVE: taken, behind a critical break.
        let closed = live_venue("LIVE-1", "ACCOUNT_CLOSED").await;
        let ctx = with_live_venue(base().await, &closed);
        // The lease is taken; the recovery sweep then needs a venue adapter, which this test
        // context does not have: R-D 7, the failed sweep is held as a break and the account is
        // still served (the venue check is what is proved here).
        let taken = ensure_account(&ctx, tenant, live, Environment::Live).await;
        assert!(
            taken.as_ref().is_ok_and(|served| *served),
            "an exposed account passes the venue check: {taken:?}"
        );
        assert_eq!(breaks(&owner, SWEEP_FAILED_REF).await, ["critical"]);
        assert_eq!(leases(&owner).await, 1, "the live lease is taken");
        let open: Vec<_> = live_venue_breaks(&owner)
            .await
            .into_iter()
            .filter(|(_, status)| status == "open")
            .collect();
        assert_eq!(open, [("critical".to_string(), "open".to_string())]);
        // The venue reads ready again: the next sweep resolves the break.
        let ready = live_venue("LIVE-1", "ACTIVE").await;
        let ctx = with_live_venue(ctx, &ready);
        hold(&ctx, &owner, live).await;
        assert!(sweep_live_venue(&ctx, tenant, live).await.unwrap());
        assert!(live_venue_breaks(&owner)
            .await
            .iter()
            .all(|(_, status)| status == "resolved"));
        // V-3: shorts allowed again (or the setting unreadable): the sweep opens it again.
        for no_shorting in [Some(false), None] {
            let venue = live_venue_with("LIVE-1", "ACTIVE", no_shorting).await;
            let ctx = with_live_venue(base().await, &venue);
            hold(&ctx, &owner, live).await;
            assert!(sweep_live_venue(&ctx, tenant, live).await.unwrap());
            let open = live_venue_breaks(&owner)
                .await
                .into_iter()
                .filter(|(_, status)| status == "open")
                .count();
            assert_eq!(open, 1, "{no_shorting:?}");
        }
    }

    /// Review B: the venue account the live keys reach is recorded with the lease. When the user
    /// redoes step 1 and GO LIVE with a key reaching another account, entries are refused from
    /// the database alone (no venue call), and the next sweep gives up the lease when nothing is
    /// open; with exposure the lease is kept for exits behind the break.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_rebound_live_account_refuses_entries_and_is_released_without_exposure(
        owner: sqlx::PgPool,
    ) {
        let seed = storage::testkit::seeded(&owner).await;
        let (tenant, live) = (seed.ids.tenant, seed.ids.live_account);
        unlock_live(&owner, &seed).await; // binds LIVE-1
        let venue = live_venue("LIVE-1", "ACTIVE").await;
        let ctx = with_live_venue(
            context(&owner, GatewayKind::AlpacaLive, "SELECT 1").await,
            &venue,
        );
        // The lease is taken (the recovery sweep then wants an adapter this context lacks).
        let _ = ensure_account(&ctx, tenant, live, Environment::Live).await;
        assert_eq!(leases(&owner).await, 1);
        let matches = || storage::booking::live_verified_matches(&ctx.pool, tenant, live);
        assert!(matches().await.unwrap(), "verified at lease take");
        // GO LIVE again with a key reaching LIVE-2 (nothing open: the database allows it).
        sqlx::query(
            "UPDATE desk.broker_connection SET external_account_ref = 'LIVE-2'
              WHERE environment = 'live' AND broker = 'alpaca'",
        )
        .execute(&owner)
        .await
        .unwrap();
        assert!(
            !matches().await.unwrap(),
            "entries refused before any sweep"
        );
        // The sweep: this worker's keys still reach LIVE-1, another account than bound now.
        hold(&ctx, &owner, live).await;
        assert!(
            !sweep_live_venue(&ctx, tenant, live).await.unwrap(),
            "released"
        );
        assert!(!ctx.epochs.lock().await.contains_key(&live));
        // With exposure the lease is kept, behind the break, for exits.
        open_live_lot(&owner, &seed).await;
        hold(&ctx, &owner, live).await;
        assert!(
            sweep_live_venue(&ctx, tenant, live).await.unwrap(),
            "kept for exits"
        );
        assert!(!matches().await.unwrap(), "entries still refused");
        assert!(live_venue_breaks(&owner)
            .await
            .iter()
            .any(|(severity, status)| severity == "critical" && status == "open"));
    }

    /// V-3: without exposure, a live venue that allows shorts is not taken, and the refusal is
    /// visible as a critical break rather than only a log line.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_live_venue_that_allows_shorts_opens_a_break(owner: sqlx::PgPool) {
        let seed = storage::testkit::seeded(&owner).await;
        let (tenant, live) = (seed.ids.tenant, seed.ids.live_account);
        unlock_live(&owner, &seed).await;
        let venue = live_venue_with("LIVE-1", "ACTIVE", Some(false)).await;
        let ctx = with_live_venue(
            context(&owner, GatewayKind::AlpacaLive, "SELECT 1").await,
            &venue,
        );
        assert!(ensure_account(&ctx, tenant, live, Environment::Live)
            .await
            .is_err());
        assert_eq!(leases(&owner).await, 0);
        assert_eq!(
            live_venue_breaks(&owner).await,
            [("critical".to_string(), "open".to_string())]
        );
    }

    async fn unserved_breaks(owner: &sqlx::PgPool, tenant: TenantId) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT status FROM desk.reconciliation_break
              WHERE tenant_id = $1 AND kind = 'external_activity' AND severity = 'critical'
                AND details->>'ref' = $2 ORDER BY created_at",
        )
        .bind(tenant.as_uuid())
        .bind(UNSERVED_PAPER_REF)
        .fetch_all(owner)
        .await
        .unwrap()
    }

    /// V-11: tenant a holds the Alpaca paper binding; tenant b routes its paper account to Alpaca
    /// paper too. b is not served, and says so with a critical break (never silent); the break
    /// resolves when b routes back to the simulator. a is never flagged.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_account_routed_to_a_paper_venue_bound_elsewhere_gets_a_break(owner: sqlx::PgPool) {
        let a = storage::testkit::seeded(&owner).await;
        let b = storage::testkit::second_tenant(&owner).await;
        let ctx = context(
            &owner,
            GatewayKind::AlpacaPaper,
            "UPDATE desk.broker_connection SET support_status = 'withdrawn'
              WHERE broker = 'simulator'",
        )
        .await;
        sqlx::query(
            "UPDATE desk.broker_connection SET external_account_ref = 'PA-1'
              WHERE tenant_id = $1 AND broker = 'alpaca' AND environment = 'paper'",
        )
        .bind(a.ids.tenant.as_uuid())
        .execute(&owner)
        .await
        .unwrap();
        let rows = storage::booking::binding_rows(&ctx.pool, GatewayKind::AlpacaPaper)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "a is bound");
        flag_unserved_paper(&ctx.pool, &rows).await;
        assert_eq!(unserved_breaks(&owner, b.ids.tenant).await, ["open"]);
        assert!(unserved_breaks(&owner, a.ids.tenant).await.is_empty());
        // Idempotent: one break.
        flag_unserved_paper(&ctx.pool, &rows).await;
        assert_eq!(unserved_breaks(&owner, b.ids.tenant).await, ["open"]);
        // b routes back to the simulator: resolved.
        sqlx::query(
            "UPDATE desk.broker_connection SET support_status = 'paper_tested'
              WHERE tenant_id = $1 AND broker = 'simulator'",
        )
        .bind(b.ids.tenant.as_uuid())
        .execute(&owner)
        .await
        .unwrap();
        flag_unserved_paper(&ctx.pool, &rows).await;
        assert_eq!(unserved_breaks(&owner, b.ids.tenant).await, ["resolved"]);
    }

    /// V-12: a paper worker started before any binding existed starts over (and so reads the
    /// bound connection's symbol map) once exactly one binding appears.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_unbound_paper_worker_starts_over_once_bound(owner: sqlx::PgPool) {
        let seed = storage::testkit::seeded(&owner).await;
        let ctx = context(
            &owner,
            GatewayKind::AlpacaPaper,
            "UPDATE desk.broker_connection SET support_status = 'withdrawn'
              WHERE broker = 'simulator'",
        )
        .await;
        let mut schedule = Schedule {
            restart_when_bound: true,
            ..Schedule::default()
        };
        poll_feed(&ctx, &mut schedule).await.unwrap();
        assert!(!schedule.bound, "no binding yet");
        sqlx::query(
            "UPDATE desk.broker_connection SET external_account_ref = 'PA-1'
              WHERE tenant_id = $1 AND broker = 'alpaca' AND environment = 'paper'",
        )
        .bind(seed.ids.tenant.as_uuid())
        .execute(&owner)
        .await
        .unwrap();
        poll_feed(&ctx, &mut schedule).await.unwrap();
        assert!(schedule.bound, "bound: start over");
        // A worker that started bound never starts over.
        let mut started_bound = Schedule::default();
        poll_feed(&ctx, &mut started_bound).await.unwrap();
        assert!(!started_bound.bound);
    }

    /// A shared venue whose fill listings are scripted; every other call is unavailable.
    struct Scripted {
        pages: std::sync::Mutex<Vec<Result<brokers::FillPage, brokers::BrokerError>>>,
        cursors: std::sync::Mutex<Vec<Option<String>>>,
    }

    #[async_trait::async_trait]
    impl BrokerAdapter for Scripted {
        fn kind(&self) -> GatewayKind {
            GatewayKind::AlpacaPaper
        }
        async fn capabilities(
            &self,
            q: &brokers::CapabilityQuery,
        ) -> Result<brokers::Capabilities, brokers::BrokerError> {
            gateway::Unavailable(GatewayKind::AlpacaPaper)
                .capabilities(q)
                .await
        }
        async fn read_account(&self) -> Result<brokers::AccountSnapshot, brokers::BrokerError> {
            gateway::Unavailable(GatewayKind::AlpacaPaper)
                .read_account()
                .await
        }
        async fn list_positions(
            &self,
        ) -> Result<Vec<brokers::BrokerPosition>, brokers::BrokerError> {
            gateway::Unavailable(GatewayKind::AlpacaPaper)
                .list_positions()
                .await
        }
        async fn list_open_orders(
            &self,
        ) -> Result<Vec<brokers::BrokerOrder>, brokers::BrokerError> {
            gateway::Unavailable(GatewayKind::AlpacaPaper)
                .list_open_orders()
                .await
        }
        async fn get_order(
            &self,
            l: &brokers::OrderLookup,
        ) -> Result<Option<brokers::BrokerOrder>, brokers::BrokerError> {
            gateway::Unavailable(GatewayKind::AlpacaPaper)
                .get_order(l)
                .await
        }
        async fn list_fills(
            &self,
            cursor: Option<String>,
        ) -> Result<brokers::FillPage, brokers::BrokerError> {
            self.cursors.lock().unwrap().push(cursor);
            let mut pages = self.pages.lock().unwrap();
            if pages.is_empty() {
                return Ok(brokers::FillPage {
                    fills: Vec::new(),
                    next_cursor: None,
                    fee_corrections: Vec::new(),
                    unreadable: Vec::new(),
                });
            }
            pages.remove(0)
        }
        async fn preview(
            &self,
            r: &brokers::OrderRequest,
        ) -> Result<brokers::OrderPreview, brokers::BrokerError> {
            gateway::Unavailable(GatewayKind::AlpacaPaper)
                .preview(r)
                .await
        }
        async fn submit(&self, r: &brokers::OrderRequest, d: Duration) -> brokers::CommandOutcome {
            gateway::Unavailable(GatewayKind::AlpacaPaper)
                .submit(r, d)
                .await
        }
        async fn cancel(&self, r: &brokers::CancelRequest, d: Duration) -> brokers::CommandOutcome {
            gateway::Unavailable(GatewayKind::AlpacaPaper)
                .cancel(r, d)
                .await
        }
        async fn replace(
            &self,
            r: &brokers::ReplaceRequest,
            d: Duration,
        ) -> brokers::CommandOutcome {
            gateway::Unavailable(GatewayKind::AlpacaPaper)
                .replace(r, d)
                .await
        }
        async fn subscribe_events(
            &self,
            from: Option<String>,
        ) -> Result<futures::stream::BoxStream<'static, brokers::BrokerEvent>, brokers::BrokerError>
        {
            gateway::Unavailable(GatewayKind::AlpacaPaper)
                .subscribe_events(from)
                .await
        }
        async fn reconcile(&self) -> Result<brokers::ReconcileSnapshot, brokers::BrokerError> {
            gateway::Unavailable(GatewayKind::AlpacaPaper)
                .reconcile()
                .await
        }
    }

    fn foreign(id: &str, at: chrono::DateTime<chrono::Utc>, price: &str) -> brokers::BrokerFill {
        brokers::BrokerFill {
            execution_id: id.into(),
            client_order_id: None,
            side: execution::Side::Buy,
            qty: 1,
            price: price.parse().unwrap(),
            fee: rust_decimal::Decimal::ZERO,
            venue_time: at,
            raw_digest: "sha256:x".into(),
            symbol: Some("AAPL".into()),
        }
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_shared_sync_resumes_from_its_cursor_and_skips_nothing_unbooked(owner: sqlx::PgPool) {
        let w = support::world(owner.clone()).await;
        let (tenant, account) = (w.tenant(), w.account());
        sqlx::raw_sql(
            "UPDATE desk.broker_connection SET support_status = 'withdrawn'
              WHERE broker = 'simulator';
             UPDATE desk.broker_connection SET external_account_ref = 'PA-1'
              WHERE broker = 'alpaca' AND environment = 'paper';
             UPDATE desk.account SET created_at = '2026-11-01T00:00:00Z';",
        )
        .execute(&owner)
        .await
        .unwrap();
        let (t1, t2) = (support::at(10), support::at(20));
        // A price of zero cannot be journalled: that fill fails, the one after it is booked.
        let script = Scripted {
            pages: std::sync::Mutex::new(vec![
                Ok(brokers::FillPage {
                    fills: vec![foreign("X1", t1, "0"), foreign("X2", t2, "10.00")],
                    next_cursor: None,
                    fee_corrections: Vec::new(),
                    unreadable: Vec::new(),
                }),
                Ok(brokers::FillPage {
                    fills: Vec::new(),
                    next_cursor: None,
                    fee_corrections: Vec::new(),
                    unreadable: Vec::new(),
                }),
                Err(brokers::BrokerError::SchemaDrift("bad page".into())),
            ]),
            cursors: Default::default(),
        };
        let mut ctx = context(&owner, GatewayKind::AlpacaPaper, "SELECT 1").await;
        let script = Arc::new(script);
        ctx.adapter = script.clone();
        let epoch = match storage::lease::try_acquire(
            &ctx.pool,
            tenant,
            account,
            Environment::Paper,
            "w",
            GatewayKind::AlpacaPaper,
        )
        .await
        .unwrap()
        {
            storage::lease::Acquire::Acquired(epoch) => epoch,
            busy => panic!("{busy:?}"),
        };
        ctx.epochs.lock().await.insert(account, epoch);
        let sync =
            || booking::sync_shared(&ctx, tenant, account, Environment::Paper, script.as_ref());
        sync().await.expect("one bad fill does not stop the sync");
        let journals = w
            .count("SELECT count(*) FROM desk.journal_transaction WHERE kind = 'external_activity'")
            .await;
        assert_eq!(journals, 1, "the fill after the bad one is booked");
        let unbooked = w
            .count(
                "SELECT count(*) FROM desk.reconciliation_break
                  WHERE status = 'open' AND severity = 'critical' AND details->>'ref' = 'unbooked:X1'",
            )
            .await;
        assert_eq!(unbooked, 1);
        // The cursor stops short of the fill that was not booked.
        let stored =
            storage::booking::fill_cursor(&ctx.pool, tenant, account, GatewayKind::AlpacaPaper)
                .await
                .unwrap()
                .expect("cursor");
        let expected = (t1 - chrono::TimeDelta::minutes(15))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        assert_eq!(stored, expected);
        sync().await.unwrap();
        // An unreadable listing opens a break but does not fail the sync (recovery goes on).
        sync().await.expect("schema drift is a break, not an error");
        let drift = w
            .count("SELECT count(*) FROM desk.reconciliation_break WHERE kind = 'schema_drift'")
            .await;
        assert_eq!(drift, 1);
        let cursors = script.cursors.lock().unwrap().clone();
        assert_eq!(cursors, [None, Some(expected.clone()), Some(expected)]);
    }

    /// FIX3-EXEC item 3 / review A: one unreadable desk fill activity is skipped on its own (never
    /// booked, a critical break, the cursor held at it and the activity listed again each sweep)
    /// while the readable fills around it are booked; a foreign one is skipped without a break.
    /// Once readable it is booked exactly once, even after the stream delivered it.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_unreadable_desk_fill_is_skipped_alone_and_never_booked_twice(owner: sqlx::PgPool) {
        let w = support::world(owner.clone()).await;
        let (tenant, account) = (w.tenant(), w.account());
        sqlx::raw_sql(
            "UPDATE desk.broker_connection SET support_status = 'withdrawn'
              WHERE broker = 'simulator';
             UPDATE desk.broker_connection SET external_account_ref = 'PA-1'
              WHERE broker = 'alpaca' AND environment = 'paper';
             UPDATE desk.account SET created_at = '2026-11-01T00:00:00Z';",
        )
        .execute(&owner)
        .await
        .unwrap();
        let run = w.run(2001, 11, "approved").await;
        let entry = w.entry(&run).await;
        let (t1, t2, t3) = (support::at(10), support::at(20), support::at(30));
        let unreadable = |id: &str, client: Option<&str>| brokers::UnreadableFill {
            activity_id: id.into(),
            order_id: "order-u".into(),
            client_order_id: client.map(String::from),
            venue_time: Some(t2),
            detail: "fill activity without a whole-share cum_qty".into(),
        };
        let page = |fills: Vec<brokers::BrokerFill>, bad: Vec<brokers::UnreadableFill>| {
            Ok(brokers::FillPage {
                fills,
                next_cursor: None,
                fee_corrections: Vec::new(),
                unreadable: bad,
            })
        };
        let desk_fill = brokers::BrokerFill {
            execution_id: "order-u:5".into(),
            client_order_id: Some(entry.client.clone()),
            side: execution::Side::Buy,
            qty: 5,
            price: "50.00".parse().unwrap(),
            fee: rust_decimal::Decimal::ZERO,
            venue_time: t2,
            raw_digest: "sha256:u".into(),
            symbol: Some("KITE".into()),
        };
        let readable = || vec![foreign("X1", t1, "10.00"), foreign("X3", t3, "11.00")];
        let script = Arc::new(Scripted {
            pages: std::sync::Mutex::new(vec![
                // Sweep 1: readable, unreadable (desk), unreadable (foreign), readable.
                page(
                    readable(),
                    vec![
                        unreadable("A-2", Some(&entry.client)),
                        unreadable("A-F", Some("manual-fractional")),
                    ],
                ),
                // Sweep 2: listed again, still unreadable.
                page(readable(), vec![unreadable("A-2", Some(&entry.client))]),
                // Sweep 3: the venue now lists it readably.
                page(
                    {
                        let mut f = readable();
                        f.insert(1, desk_fill.clone());
                        f
                    },
                    Vec::new(),
                ),
            ]),
            cursors: Default::default(),
        });
        let mut ctx = context(&owner, GatewayKind::AlpacaPaper, "SELECT 1").await;
        ctx.adapter = script.clone();
        let epoch = match storage::lease::try_acquire(
            &ctx.pool,
            tenant,
            account,
            Environment::Paper,
            "w",
            GatewayKind::AlpacaPaper,
        )
        .await
        .unwrap()
        {
            storage::lease::Acquire::Acquired(epoch) => epoch,
            busy => panic!("{busy:?}"),
        };
        ctx.epochs.lock().await.insert(account, epoch);
        let sync =
            || booking::sync_shared(&ctx, tenant, account, Environment::Paper, script.as_ref());
        let externals = || {
            w.count(
                "SELECT count(*) FROM desk.journal_transaction WHERE kind = 'external_activity'",
            )
        };
        let filled_sql = format!(
            "SELECT filled_qty FROM desk.order_intent WHERE intent_id = '{}'",
            entry.id
        );
        let filled = || w.count(&filled_sql);
        let breaks = || {
            w.count(
                "SELECT count(*) FROM desk.reconciliation_break WHERE status = 'open'
                  AND kind = 'schema_drift' AND severity = 'critical'
                  AND details->>'ref' LIKE 'venue:fill:%'",
            )
        };
        let held_at = (t2 - chrono::TimeDelta::minutes(15))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let cursor =
            || storage::booking::fill_cursor(&ctx.pool, tenant, account, GatewayKind::AlpacaPaper);

        sync()
            .await
            .expect("one unreadable activity does not fail the sync");
        assert_eq!(
            externals().await,
            2,
            "the readable fills on both sides are booked"
        );
        assert_eq!(
            filled().await,
            0,
            "the unreadable desk fill is never booked"
        );
        assert_eq!(
            breaks().await,
            1,
            "a critical break for the desk activity only"
        );
        assert_eq!(cursor().await.unwrap(), Some(held_at.clone()), "held at it");

        sync().await.unwrap();
        assert_eq!(externals().await, 2, "nothing booked twice");
        assert_eq!(filled().await, 0);
        assert_eq!(breaks().await, 1, "the break stays open");
        assert_eq!(cursor().await.unwrap(), Some(held_at.clone()));

        // The stream delivered the execution meanwhile (same key): booked once.
        storage::booking::book_execution(
            &w.pool,
            tenant,
            account,
            Environment::Paper,
            &desk_fill,
            None,
        )
        .await
        .unwrap();
        assert_eq!(filled().await, 5);
        sync().await.unwrap();
        assert_eq!(filled().await, 5, "never booked twice");
        assert_eq!(externals().await, 2);
        assert_eq!(breaks().await, 0, "readable again: resolved");
        let moved = (t3 - chrono::TimeDelta::minutes(15))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        assert_eq!(cursor().await.unwrap(), Some(moved), "the cursor moves on");
        let cursors = script.cursors.lock().unwrap().clone();
        assert_eq!(cursors, [None, Some(held_at.clone()), Some(held_at)]);
    }

    #[test]
    fn a_failed_takeover_waits_the_venue_throttle() {
        let throttled = anyhow::Error::new(brokers::BrokerError::Throttled {
            retry_after_ms: 30_000,
        });
        assert_eq!(takeover_backoff(&throttled), Duration::from_secs(30));
        let brief = anyhow::Error::new(brokers::BrokerError::Throttled { retry_after_ms: 10 });
        assert_eq!(takeover_backoff(&brief), TAKEOVER_BACKOFF);
        assert_eq!(takeover_backoff(&anyhow::anyhow!("db")), TAKEOVER_BACKOFF);
    }

    #[test]
    fn fault_list_is_strict() {
        let f =
            parse_faults("drop_ack_once, reject_stop_after_partial,disconnect_at_bar=20").unwrap();
        assert!(f.drop_ack_once && f.reject_stop_after_partial && !f.fill_after_cancel);
        assert_eq!(f.disconnect_at_bar, Some(20));
        assert_eq!(parse_faults("").unwrap(), sim::SimFaults::default());
        assert!(parse_faults("drop_acks").is_err());
    }

    async fn reads_recorded(owner: &sqlx::PgPool) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM desk.broker_cursor WHERE stream = 'reconcile'")
            .fetch_one(owner)
            .await
            .unwrap()
    }

    /// A loopback paper venue answering `GET /v2/account` with `status`.
    async fn paper_venue(status: u16) -> wiremock::MockServer {
        use wiremock::matchers::{method, path};
        let server = wiremock::MockServer::start().await;
        let answer = if status == 200 {
            wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "PA-VENUE-1", "status": "ACTIVE", "currency": "USD"
            }))
        } else {
            wiremock::ResponseTemplate::new(status)
        };
        wiremock::Mock::given(method("GET"))
            .and(path("/v2/account"))
            .respond_with(answer)
            .mount(&server)
            .await;
        server
    }

    fn paper_keys(venue: &wiremock::MockServer) -> AlpacaConfig {
        AlpacaConfig {
            base_url: venue.uri(),
            stream_url: "ws://127.0.0.1:9/stream".into(),
            key_id: "k".into(),
            secret: "s".into(),
            allow_non_paper_host_for_tests: true,
            symbol_map: Default::default(),
        }
    }

    const SAVE_DRAFT: &str = r#"UPDATE desk.broker_connection SET config = jsonb_set(config, '{draft}',
        '{"environment":"Paper","alias":"a","ref":"vault:x","endpoint":"https://paper-api.alpaca.markets"}')
        WHERE broker = 'alpaca'"#;

    /// R-G 2: keys that fail the read must not stamp the broker read the routing switch asks for.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_failed_paper_probe_records_no_broker_read(owner: sqlx::PgPool) {
        storage::testkit::seeded(&owner).await;
        sqlx::query(SAVE_DRAFT).execute(&owner).await.unwrap();
        let pool = storage::testkit::role_pool(&owner, "desk_worker").await;
        let venue = paper_venue(401).await;
        let waiting = look_for_paper_binding(&pool, Some(&paper_keys(&venue))).await;
        assert!(waiting.is_some(), "the set-up account is still named");
        assert_eq!(
            reads_recorded(&owner).await,
            0,
            "a failed read is not a read"
        );
        // The same keys answering: the read is recorded.
        let venue = paper_venue(200).await;
        look_for_paper_binding(&pool, Some(&paper_keys(&venue))).await;
        assert_eq!(reads_recorded(&owner).await, 1);
    }

    /// R-D 10: with two tenants set up, each one's switch gets its read.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn every_configured_waiting_account_gets_the_paper_read(owner: sqlx::PgPool) {
        storage::testkit::seeded(&owner).await;
        storage::testkit::second_tenant(&owner).await;
        sqlx::query(SAVE_DRAFT).execute(&owner).await.unwrap();
        let pool = storage::testkit::role_pool(&owner, "desk_worker").await;
        let venue = paper_venue(200).await;
        let waiting = look_for_paper_binding(&pool, Some(&paper_keys(&venue))).await;
        assert!(
            waiting.is_none(),
            "two waiting accounts: none is singled out"
        );
        assert_eq!(reads_recorded(&owner).await, 2);
    }

    /// Partly filled entry window: a stopping live worker cancels the working live entries of the
    /// accounts it holds (queued and sent past the shutdown token) before it lets go.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_stopping_live_worker_cancels_working_entries(owner: sqlx::PgPool) {
        let seed = storage::testkit::seeded(&owner).await;
        let (tenant, account) = (seed.ids.tenant, seed.ids.live_account);
        let ctx = context_flag(&owner, GatewayKind::AlpacaLive, true, "SELECT 1").await;
        unlock_live(&owner, &seed).await;
        let entry = crate::live_entry::approved_live_entry(
            &owner,
            tenant,
            seed.ids.user,
            seed.ids.paper_account,
            seed.ids.mandate,
            account,
            SystemClock.now(),
        )
        .await;
        let epoch = storage::lease::acquire(&ctx.pool, tenant, account, Environment::Live, "w")
            .await
            .unwrap();
        ctx.epochs.lock().await.insert(account, epoch);
        ctx.shutdown.cancel();
        cancel_working_entries_on_shutdown(&ctx).await;
        let state: String =
            sqlx::query_scalar("SELECT state FROM desk.order_intent WHERE intent_id = $1")
                .bind(entry.as_uuid())
                .fetch_one(&owner)
                .await
                .unwrap();
        assert_eq!(
            state, "canceled",
            "queued, sent and resolved after shutdown"
        );
    }

    /// LS2-4: pins an approved live calibration to the run of `intent` (as the superuser), so that
    /// the send-time `check_pinned` of a Market entry passes. Returns the calibration id.
    async fn pin_approved_calibration(
        owner: &sqlx::PgPool,
        tenant: domain::ids::TenantId,
        user: domain::ids::UserId,
        intent: domain::ids::IntentId,
    ) -> uuid::Uuid {
        let (run, connection, version, manifest): (uuid::Uuid, uuid::Uuid, String, String) =
            sqlx::query_as(
                "SELECT d.run_id,
                        (SELECT connection_id FROM desk.broker_connection
                          WHERE tenant_id = i.tenant_id ORDER BY connection_id LIMIT 1),
                        d.proposal->>'strategy_version',
                        (SELECT content_digest FROM desk.strategy_version
                          WHERE strategy_version_id = d.proposal->>'strategy_version')
                   FROM desk.order_intent i
                   JOIN desk.decision d ON d.tenant_id = i.tenant_id AND d.decision_id = i.decision_id
                  WHERE i.intent_id = $1",
            )
            .bind(intent.as_uuid())
            .fetch_one(owner)
            .await
            .unwrap();
        let id = uuid::Uuid::new_v4();
        let digest = format!("sha256:{}", id.simple());
        sqlx::query(
            "INSERT INTO desk.calibration (tenant_id, calibration_id, digest, label, connection_id,
               symbol, strategy_version_id, manifest_digest, method_version, params, cost_model, seed,
               feed, universe_size, data_from, data_to, selection_from, selection_to, evaluation_from,
               evaluation_to, data_digest, family_size, signals, unfilled, selection_trades,
               sample_size, trade_sessions, ev_net, lower_bound, es95, stdev, stress_ratio,
               model_support, capacity_ok, lambda, reserved_capital, valid_until)
             VALUES ($1, $2, $3, 'cal-test', $4, 'AAPL', $5, $6, 'calib@2', '{}', '{}', 42, 'iex', 3,
               current_date - 120, current_date, current_date - 120, current_date - 90,
               current_date - 89, current_date, 'sha256:aa', 1, 120, 4, 20, 84, 31, 4.5, 1.2, 18, 9,
               2.5, true, true, 0.1, 2000, timestamptz '2100-01-01')",
        )
        .bind(tenant.as_uuid())
        .bind(id)
        .bind(&digest)
        .bind(connection)
        .bind(&version)
        .bind(&manifest)
        .execute(owner)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO desk.calibration_event (tenant_id, calibration_id, action, actor_user_id)
             VALUES ($1, $2, 'approve_live', $3)",
        )
        .bind(tenant.as_uuid())
        .bind(id)
        .bind(user.as_uuid())
        .execute(owner)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO desk.calibration_use (tenant_id, run_id, calibration_id, calibration_digest,
               symbol, strategy_version_id, environment, used_at)
             VALUES ($1, $2, $3, $4, 'AAPL', $5, 'live', now())",
        )
        .bind(tenant.as_uuid())
        .bind(run)
        .bind(id)
        .bind(&digest)
        .bind(&version)
        .execute(owner)
        .await
        .unwrap();
        id
    }

    /// LS2-4: revokes the calibration (as the superuser): a Market entry that pinned it is refused at
    /// its send.
    async fn revoke_calibration(
        owner: &sqlx::PgPool,
        tenant: domain::ids::TenantId,
        user: domain::ids::UserId,
        id: uuid::Uuid,
    ) {
        sqlx::query(
            "INSERT INTO desk.calibration_event (tenant_id, calibration_id, action, actor_user_id)
             VALUES ($1, $2, 'revoke', $3)",
        )
        .bind(tenant.as_uuid())
        .bind(id)
        .bind(user.as_uuid())
        .execute(owner)
        .await
        .unwrap();
    }

    async fn mount_clock(server: &wiremock::MockServer, is_open: bool) {
        use wiremock::matchers::{method, path};
        wiremock::Mock::given(method("GET"))
            .and(path("/v2/clock"))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "timestamp": "2026-12-02T15:00:00Z",
                    "is_open": is_open,
                    "next_open": "2026-12-03T14:30:00Z",
                    "next_close": "2026-12-02T21:00:00Z"
                })),
            )
            .mount(server)
            .await;
    }

    /// P3: a live entry is held at send when the venue clock says closed, when it cannot be read,
    /// and when `venue_health` is missing or unreadable; an open clock with a healthy venue passes.
    /// Nothing here reaches any host but the loopback mock.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_live_entry_is_held_when_the_venue_is_closed_unreadable_or_unknown(
        owner: sqlx::PgPool,
    ) {
        let seed = storage::testkit::seeded(&owner).await;
        let (tenant, account) = (seed.ids.tenant, seed.ids.live_account);
        let now = SystemClock.now();
        let base = || context(&owner, GatewayKind::AlpacaLive, "SELECT 1");
        // No credentials: held.
        let none = base().await;
        assert_eq!(
            guards::entry_hold(&none, tenant, account, "AAPL").await,
            Some(guards::Hold::NoCredentials)
        );
        let open = live_venue("LIVE-1", "ACTIVE").await;
        mount_clock(&open, true).await;
        let ctx = with_live_venue(base().await, &open);
        // The venue was never read: held (fail closed).
        assert!(matches!(
            guards::entry_hold(&ctx, tenant, account, "AAPL").await,
            Some(guards::Hold::HealthUnknown(_))
        ));
        storage::venue_health::record_ok(&ctx.pool, tenant, account, now)
            .await
            .unwrap();
        assert_eq!(
            guards::entry_hold(&ctx, tenant, account, "AAPL").await,
            None
        );
        // Closed clock: held.
        let closed = live_venue("LIVE-1", "ACTIVE").await;
        mount_clock(&closed, false).await;
        let ctx_closed = with_live_venue(base().await, &closed);
        assert_eq!(
            guards::entry_hold(&ctx_closed, tenant, account, "AAPL").await,
            Some(guards::Hold::VenueClosed)
        );
        // Unreadable clock (no clock endpoint mounted): held.
        let silent = live_venue("LIVE-1", "ACTIVE").await;
        let ctx_silent = with_live_venue(base().await, &silent);
        assert!(matches!(
            guards::entry_hold(&ctx_silent, tenant, account, "AAPL").await,
            Some(guards::Hold::ClockUnreadable(_))
        ));
        // Three failed reads in a row: held, whatever the clock says.
        for _ in 0..storage::venue_health::UNREADABLE_AFTER {
            storage::venue_health::record_failure(&ctx.pool, tenant, account, now, "timeout")
                .await
                .unwrap();
        }
        assert!(matches!(
            guards::entry_hold(&ctx, tenant, account, "AAPL").await,
            Some(guards::Hold::VenueUnreadable(_))
        ));
        // A renamed symbol is held before any read.
        let mut renamed = (*ctx.cfg).clone();
        if let Some(a) = renamed.alpaca.as_mut() {
            a.symbol_map.insert("SYN:KITE".into(), "AAPL".into());
        }
        let ctx_map = WorkerCtx {
            cfg: Arc::new(renamed),
            ..ctx
        };
        assert!(matches!(
            guards::entry_hold(&ctx_map, tenant, account, "SYN:KITE").await,
            Some(guards::Hold::SymbolMapped { .. })
        ));
    }

    /// P3: a non-identity entry in the live symbol map opens a critical break naming it.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_non_identity_live_symbol_opens_a_critical_break(owner: sqlx::PgPool) {
        let seed = storage::testkit::seeded(&owner).await;
        let (tenant, account) = (seed.ids.tenant, seed.ids.live_account);
        let venue = live_venue("LIVE-1", "ACTIVE").await;
        let ctx = with_live_venue(
            context(&owner, GatewayKind::AlpacaLive, "SELECT 1").await,
            &venue,
        );
        let mut cfg = (*ctx.cfg).clone();
        if let Some(a) = cfg.alpaca.as_mut() {
            a.symbol_map.insert("SYN:KITE".into(), "AAPL".into());
            a.symbol_map.insert("MSFT".into(), "MSFT".into());
        }
        let ctx = WorkerCtx {
            cfg: Arc::new(cfg),
            ..ctx
        };
        open_symbol_map_breaks(&ctx, tenant, account).await;
        let refs: Vec<(String, String)> = sqlx::query_as(
            "SELECT details->>'ref', severity FROM desk.reconciliation_break
              WHERE account_id = $1 AND status = 'open'",
        )
        .bind(account.as_uuid())
        .fetch_all(&owner)
        .await
        .unwrap();
        assert_eq!(
            refs,
            vec![(
                "live_symbol_map:SYN:KITE".to_string(),
                "critical".to_string()
            )]
        );
    }

    /// P3: a live lease with too little left is renewed before a send; a lease another writer took
    /// is fenced, never renewed.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_send_renews_a_short_lease_and_a_fenced_writer_stops(owner: sqlx::PgPool) {
        let seed = storage::testkit::seeded(&owner).await;
        let (tenant, account) = (seed.ids.tenant, seed.ids.live_account);
        let ctx = context(&owner, GatewayKind::AlpacaLive, "SELECT 1").await;
        let epoch = storage::lease::acquire(&ctx.pool, tenant, account, Environment::Live, "w")
            .await
            .unwrap();
        ctx.epochs.lock().await.insert(account, epoch);
        sqlx::query("UPDATE desk.account_writer_lease SET lease_expires_at = now() + interval '2 seconds' WHERE account_id = $1")
            .bind(account.as_uuid())
            .execute(&owner)
            .await
            .unwrap();
        let before = obs::get(obs::Counter::LeaseRenewedBeforeSend);
        assert!(
            guards::ensure_runway(&ctx, tenant, account, Environment::Live, epoch, true)
                .await
                .unwrap()
        );
        assert!(obs::get(obs::Counter::LeaseRenewedBeforeSend) > before);
        // Another writer takes the account: this epoch is fenced.
        storage::lease::acquire(&ctx.pool, tenant, account, Environment::Live, "other")
            .await
            .ok();
        sqlx::query(
            "UPDATE desk.account SET writer_epoch = writer_epoch + 1 WHERE account_id = $1",
        )
        .bind(account.as_uuid())
        .execute(&owner)
        .await
        .unwrap();
        let fenced =
            guards::ensure_runway(&ctx, tenant, account, Environment::Live, epoch, true).await;
        assert!(fenced.as_ref().err().is_some_and(is_fenced), "{fenced:?}");
    }

    /// LS2-1: a venue error that echoes the request headers never reaches `venue_health`, the
    /// judged venue text or the log reason with the live key id or secret in it.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_venue_error_echoing_the_keys_is_scrubbed_before_it_is_stored(owner: sqlx::PgPool) {
        use wiremock::matchers::{method, path};
        let seed = storage::testkit::seeded(&owner).await;
        let (tenant, live) = (seed.ids.tenant, seed.ids.live_account);
        unlock_live(&owner, &seed).await;
        let venue = wiremock::MockServer::start().await;
        let echo = "forbidden: APCA-API-KEY-ID: live-k APCA-API-SECRET-KEY: live-s \
                    key live-k secret live-s";
        wiremock::Mock::given(method("GET"))
            .and(path("/v2/account"))
            .respond_with(wiremock::ResponseTemplate::new(403).set_body_string(echo))
            .mount(&venue)
            .await;
        let ctx = with_live_venue(
            context(&owner, GatewayKind::AlpacaLive, "SELECT 1").await,
            &venue,
        );
        let (judged, _) = read_live_venue(&ctx.pool, &ctx.cfg, tenant, live)
            .await
            .unwrap();
        let health = storage::venue_health::state(&ctx.pool, tenant, live)
            .await
            .unwrap()
            .expect("a failed read is recorded");
        let stored = health.last_error.expect("the reason");
        assert!(stored.contains("account read"), "{stored}");
        assert!(stored.chars().count() <= 200 + "account read: ".len());
        for text in [format!("{judged:?}"), stored] {
            assert!(
                !text.contains("live-k") && !text.contains("live-s"),
                "key material in {text}"
            );
        }
    }

    /// LS2-3: the bound live account is held (taken) and swept without any work while live access
    /// is unlocked, and the first sweep of a fresh lease runs at once.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_idle_unlocked_live_account_is_held_and_swept_at_once(owner: sqlx::PgPool) {
        let seed = storage::testkit::seeded(&owner).await;
        let (tenant, live) = (seed.ids.tenant, seed.ids.live_account);
        unlock_live(&owner, &seed).await;
        let venue = live_venue("LIVE-1", "ACTIVE").await;
        let ctx = with_live_venue(
            context(&owner, GatewayKind::AlpacaLive, "SELECT 1").await,
            &venue,
        );
        let mut schedule = Schedule::default();
        assert_eq!(leases(&owner).await, 0);
        poll_feed(&ctx, &mut schedule).await.unwrap();
        assert!(
            schedule.leases.contains_key(&live),
            "an unlocked live account with no work is taken"
        );
        assert_eq!(leases(&owner).await, 1);
        // A held account is swept on the first look, not one interval later: age the last good
        // read and look once.
        let old = SystemClock.now() - chrono::Duration::hours(1);
        storage::venue_health::record_ok(&ctx.pool, tenant, live, old)
            .await
            .unwrap();
        schedule.reconciled.clear();
        reconcile_if_due(&ctx, &mut schedule, tenant, live)
            .await
            .unwrap();
        let ok = storage::venue_health::state(&ctx.pool, tenant, live)
            .await
            .unwrap()
            .and_then(|h| h.last_ok_at)
            .expect("read");
        assert!(ok > old + chrono::Duration::minutes(30), "swept at once");
    }

    /// LS2-7: a lease whose remainder cannot be read after renewal refuses an entry's send and
    /// never an exit's.
    #[test]
    fn an_unreadable_remainder_refuses_only_entries() {
        let unreadable = || Err(StorageError::Conflict("db down".into()));
        assert!(!guards::runway_after_renewal(unreadable(), true).unwrap());
        assert!(guards::runway_after_renewal(unreadable(), false).unwrap());
        let ok = || Ok(Duration::from_secs(30));
        assert!(guards::runway_after_renewal(ok(), true).unwrap());
        assert!(guards::runway_after_renewal(ok(), false).unwrap());
        let short = || Ok(Duration::from_secs(1));
        assert!(!guards::runway_after_renewal(short(), false).unwrap());
        assert!(guards::runway_after_renewal(Err(StorageError::Fenced), false).is_err());
    }

    /// P3: the release build ignores the stub variables (not even parsed); a worker config of this
    /// crate never carries the database password in its `Debug`.
    #[test]
    fn stub_variables_are_ignored_unless_enabled_and_debug_redacts_the_database_url() {
        // Even an invalid value is not parsed while the feature is off.
        std::env::set_var("DESK_ALPACA_LIVE_BASE_URL", "https://evil.example");
        assert!(stub_endpoints(false).unwrap().is_none());
        if cfg!(feature = "testkit") {
            assert!(
                stub_endpoints(true).is_err(),
                "a non-loopback host fails the start"
            );
        }
        std::env::remove_var("DESK_ALPACA_LIVE_BASE_URL");
        let cfg = WorkerConfig {
            database_url: "postgres://desk_worker:hunter2@db/desk".into(),
            worker_id: "w".into(),
            gateway: GatewayKind::Simulator,
            sim_state_dir: PathBuf::new(),
            fixtures_dir: PathBuf::new(),
            strategies_dir: PathBuf::new(),
            alpaca: Some(AlpacaConfig {
                base_url: LIVE_API.into(),
                stream_url: LIVE_STREAM.into(),
                key_id: "KEYID-SECRET".into(),
                secret: "SECRET-VALUE".into(),
                allow_non_paper_host_for_tests: false,
                symbol_map: Default::default(),
            }),
            reconcile_interval: Duration::from_secs(30),
            sim_faults: sim::SimFaults::default(),
            decision_deadline: Duration::from_secs(345),
            live_trading: false,
        };
        let shown = format!("{cfg:?}");
        assert!(!shown.contains("hunter2"), "{shown}");
        assert!(!shown.contains("SECRET-VALUE"), "{shown}");
        assert!(shown.contains("<redacted>"));
    }

    /// An unsent paper entry of the seeded paper account (inserted as the superuser), routed to
    /// `gateway`.
    async fn paper_entry(
        owner: &sqlx::PgPool,
        seed: &storage::testkit::SeededTenant,
        gateway: &str,
    ) -> uuid::Uuid {
        let (run, decision, intent) = (
            uuid::Uuid::new_v4(),
            uuid::Uuid::new_v4(),
            uuid::Uuid::new_v4(),
        );
        let (tenant, account) = (seed.ids.tenant, seed.ids.paper_account);
        sqlx::query(
            "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
               mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
               idempotency_key, request_hash, created_at)
             VALUES ($1, $2, 'R-9100', $3, 'paper', $4, 1, 'full_team', 'earnings-session', 'test',
               'Accepted', '[]', 'paper-entry', 'h', now())",
        )
        .bind(tenant.as_uuid())
        .bind(run)
        .bind(account.as_uuid())
        .bind(seed.ids.mandate.as_uuid())
        .execute(owner)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO desk.decision (tenant_id, decision_id, run_id, account_id, environment,
               mandate_id, mandate_revision, proposal, proposal_digest, authority, status,
               expires_at, created_at)
             VALUES ($1, $2, $3, $4, 'paper', $5, 1, '{}', 'sha256:p', 'approval_required',
               'approved', now() + interval '1 day', now())",
        )
        .bind(tenant.as_uuid())
        .bind(decision)
        .bind(run)
        .bind(account.as_uuid())
        .bind(seed.ids.mandate.as_uuid())
        .execute(owner)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO desk.order_intent (tenant_id, account_id, environment, intent_id,
               client_order_id, kind, side, order_type, decision_id, decision_digest,
               strategy_digest, instrument_id, quantity, limit_usd, fee_cap_usd, expires_at, state,
               leaves_qty, gateway)
             VALUES ($1, $2, 'paper', $3, $4, 'entry', 'buy', 'limit', $5, 'sha256:d', 'sha256:s',
               'AAPL', 1, 189.40, 1, now() + interval '1 day', 'ready', 1, $6)",
        )
        .bind(tenant.as_uuid())
        .bind(account.as_uuid())
        .bind(intent)
        .bind(format!("desk-{}", intent.simple()))
        .bind(decision)
        .bind(gateway)
        .execute(owner)
        .await
        .unwrap();
        intent
    }

    async fn intent_state(owner: &sqlx::PgPool, intent: uuid::Uuid) -> String {
        sqlx::query_scalar("SELECT state FROM desk.order_intent WHERE intent_id = $1")
            .bind(intent)
            .fetch_one(owner)
            .await
            .unwrap()
    }

    /// R-A 2 and R-A 10 at the worker: SYN:KITE maps to AAPL, the desk holds plain AAPL, and a
    /// fresh adapter (as after a restart) attributes the venue position to SYN:KITE. The
    /// comparison still reads it under the venue's symbol: AAPL's baseline offset is 0 (a
    /// negative one would cap its sells and stops), nothing is flagged for either instrument, and
    /// the account that allows shorts is a warning only.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_restarted_paper_worker_compares_a_plain_position_under_the_venue_symbol(
        owner: sqlx::PgPool,
    ) {
        use wiremock::matchers::{method, path};
        let seed = storage::testkit::seeded(&owner).await;
        let (tenant, account) = (seed.ids.tenant, seed.ids.paper_account);
        let venue = wiremock::MockServer::start().await;
        for (at, body) in [
            (
                "/v2/account",
                serde_json::json!({ "cash": "1000.00", "buying_power": "1000.00" }),
            ),
            (
                "/v2/account/configurations",
                serde_json::json!({ "no_shorting": false }),
            ),
            (
                "/v2/positions",
                serde_json::json!([{ "symbol": "AAPL", "qty": "10" }]),
            ),
            ("/v2/orders", serde_json::json!([])),
        ] {
            wiremock::Mock::given(method("GET"))
                .and(path(at))
                .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(body))
                .mount(&venue)
                .await;
        }
        let alpaca = AlpacaConfig {
            symbol_map: [("SYN:KITE".to_string(), "AAPL".to_string())].into(),
            ..paper_keys(&venue)
        };
        let adapter = brokers::alpaca::AlpacaPaperAdapter::new(alpaca.clone()).unwrap();
        let guess = adapter.list_positions().await.unwrap().remove(0);
        assert_eq!(
            (guess.instrument_id.as_str(), guess.venue_key()),
            ("SYN:KITE", "AAPL")
        );
        let ctx = context_flag(&owner, GatewayKind::AlpacaPaper, false, "SELECT 1").await;
        let mut cfg = (*ctx.cfg).clone();
        cfg.alpaca = Some(alpaca);
        let ctx = WorkerCtx {
            cfg: Arc::new(cfg),
            adapter: Arc::new(adapter),
            ..ctx
        };
        // The desk worked SYN:KITE before (nothing held now) and holds 10 plain AAPL.
        paper_entry(&owner, &seed, "alpaca_paper").await;
        for sql in [
            "UPDATE desk.order_intent SET instrument_id = 'SYN:KITE', state = 'canceled'",
            "INSERT INTO desk.dispatch_attempt (tenant_id, account_id, environment, intent_id,
               event_type, attempt_no, worker_id, writer_epoch, client_order_id, outcome)
             SELECT tenant_id, account_id, environment, intent_id, 'order.requested', 1, 'w', 1,
                    client_order_id, 'accepted' FROM desk.order_intent",
        ] {
            sqlx::query(sql).execute(&owner).await.expect(sql);
        }
        let worked: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM desk.dispatch_attempt a JOIN desk.order_intent i USING (intent_id)
              WHERE i.instrument_id = 'SYN:KITE'",
        )
        .fetch_one(&owner)
        .await
        .unwrap();
        assert_eq!(worked, 1, "SYN:KITE is an instrument the desk traded");
        sqlx::query(
            "INSERT INTO desk.lot (tenant_id, lot_id, account_id, environment, mandate_id,
               instrument_id, open_execution_id, opened_at, quantity_initial, quantity_open,
               unit_cost_usd)
             VALUES ($1, gen_random_uuid(), $2, 'paper', $3, 'AAPL', 'x-aapl-1', now(), 10, 10,
               190)",
        )
        .bind(tenant.as_uuid())
        .bind(account.as_uuid())
        .bind(seed.ids.mandate.as_uuid())
        .execute(&owner)
        .await
        .unwrap();
        for _ in 0..3 {
            assert_eq!(
                reconcile::compare_shared(&ctx, tenant, account)
                    .await
                    .ok()
                    .as_deref(),
                Some("1000.00")
            );
        }
        let offset: Option<String> = sqlx::query_scalar(
            "SELECT position_baseline->'AAPL'->>'offset' FROM desk.venue_comparison",
        )
        .fetch_one(&owner)
        .await
        .unwrap();
        assert_eq!(
            offset.as_deref(),
            Some("0"),
            "venue quantity = desk quantity"
        );
        let pending: String =
            sqlx::query_scalar("SELECT (pending->'positions')::text FROM desk.venue_comparison")
                .fetch_one(&owner)
                .await
                .unwrap();
        assert_eq!(pending, "{}");
        let breaks: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT kind, severity, details->>'ref' FROM desk.reconciliation_break
              WHERE status = 'open'",
        )
        .fetch_all(&owner)
        .await
        .unwrap();
        assert_eq!(
            breaks,
            vec![(
                "external_activity".to_string(),
                "warning".to_string(),
                storage::reconcile::PAPER_SHORTING_REF.to_string()
            )]
        );
    }

    /// The shutdown cancel covers Alpaca paper too: a stopping paper worker cancels the entries
    /// of the paper accounts it holds (the neutral reason is asserted in storage's
    /// `fix_w3_venue`: these intents have no run to write a trace event to).
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_stopping_paper_worker_cancels_working_entries(owner: sqlx::PgPool) {
        let seed = storage::testkit::seeded(&owner).await;
        let (tenant, account) = (seed.ids.tenant, seed.ids.paper_account);
        let ctx = context_flag(&owner, GatewayKind::AlpacaPaper, false, "SELECT 1").await;
        let entry = paper_entry(&owner, &seed, "alpaca_paper").await;
        let epoch = storage::lease::acquire(&ctx.pool, tenant, account, Environment::Paper, "w")
            .await
            .unwrap();
        ctx.epochs.lock().await.insert(account, epoch);
        ctx.shutdown.cancel();
        cancel_working_entries_on_shutdown(&ctx).await;
        assert_eq!(intent_state(&owner, entry).await, "canceled");
    }

    /// The simulator cancels nothing at shutdown: its sessions replay deterministically.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_stopping_simulator_worker_cancels_nothing(owner: sqlx::PgPool) {
        let seed = storage::testkit::seeded(&owner).await;
        let (tenant, account) = (seed.ids.tenant, seed.ids.paper_account);
        let ctx = context_flag(&owner, GatewayKind::Simulator, false, "SELECT 1").await;
        let entry = paper_entry(&owner, &seed, "simulator").await;
        let epoch = storage::lease::acquire(&ctx.pool, tenant, account, Environment::Paper, "w")
            .await
            .unwrap();
        ctx.epochs.lock().await.insert(account, epoch);
        ctx.shutdown.cancel();
        cancel_working_entries_on_shutdown(&ctx).await;
        assert_eq!(intent_state(&owner, entry).await, "ready");
        let outbox: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM desk.outbox WHERE event_type = 'cancel.requested'",
        )
        .fetch_one(&owner)
        .await
        .unwrap();
        assert_eq!(outbox, 0);
    }

    /// The live key must be checked against the paper key id: unreadable or empty refuses.
    #[test]
    fn the_live_key_check_needs_a_readable_nonempty_paper_key_id() {
        assert!(live_key_differs_from_paper(Err(anyhow::anyhow!("no file")), "L").is_err());
        assert!(live_key_differs_from_paper(Ok(String::new()), "L").is_err());
        assert!(live_key_differs_from_paper(Ok("P".into()), "P").is_err());
        assert!(live_key_differs_from_paper(Ok("P".into()), "L").is_ok());
    }

    /// R-D 9: two processes configured with the same `DESK_WORKER_ID` hold different lease owners.
    #[test]
    fn a_configured_worker_id_gets_a_per_process_suffix() {
        let a = worker_id_from(Some("account-worker".into()));
        let b = worker_id_from(Some("account-worker".into()));
        assert_ne!(a, b);
        assert!(a.starts_with("account-worker-"));
        assert_ne!(worker_id_from(None), worker_id_from(None));
    }

    async fn bind_paper(owner: &sqlx::PgPool, tenant: TenantId) {
        sqlx::query(
            "UPDATE desk.broker_connection SET external_account_ref = 'PA-1'
              WHERE tenant_id = $1 AND broker = 'alpaca' AND environment = 'paper'",
        )
        .bind(tenant.as_uuid())
        .execute(owner)
        .await
        .unwrap();
    }

    /// R-D 7: a takeover whose venue sweep fails still keeps the lease (the stops, exits and
    /// cancels of the account go out), holds a critical break, and records no broker read.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_takeover_with_an_unreadable_venue_keeps_the_account(owner: sqlx::PgPool) {
        let w = support::world(owner.clone()).await;
        let (tenant, account) = (w.tenant(), w.account());
        let ctx = context(
            &owner,
            GatewayKind::AlpacaPaper,
            "UPDATE desk.broker_connection SET support_status = 'withdrawn'
              WHERE broker = 'simulator'",
        )
        .await;
        bind_paper(&owner, tenant).await;
        // The test venue answers nothing: every read fails.
        let held = ensure_account(&ctx, tenant, account, Environment::Paper).await;
        assert!(
            held.unwrap(),
            "the account is served although the sweep failed"
        );
        assert!(ctx.epochs.lock().await.contains_key(&account));
        assert_eq!(breaks(&owner, SWEEP_FAILED_REF).await, ["critical"]);
        assert_eq!(reads_recorded(&owner).await, 0);
        // Later sweeps that fail again keep the one break; the pass goes on.
        sweep_best_effort(&ctx, tenant, account).await.unwrap();
        assert_eq!(breaks(&owner, SWEEP_FAILED_REF).await, ["critical"]);
    }

    /// W10-2: the venue answers everything but its positions (HTTP 500). No comparison ran, so
    /// the sweep failed: no broker read is stamped and the `venue:sweep_failed` break is held,
    /// while the pass still goes on (stops, exits and cancels are dispatched after it). Once the
    /// positions can be read again the break resolves and the read is recorded.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_sweep_that_cannot_read_the_positions_is_a_failed_sweep(owner: sqlx::PgPool) {
        use wiremock::matchers::{method, path};
        let w = support::world(owner.clone()).await;
        let (tenant, account) = (w.tenant(), w.account());
        let venue = wiremock::MockServer::start().await;
        for (at, body) in [
            (
                "/v2/account",
                serde_json::json!({ "cash": "100000.00", "buying_power": "100000.00" }),
            ),
            (
                "/v2/account/configurations",
                serde_json::json!({ "no_shorting": true }),
            ),
            ("/v2/orders", serde_json::json!([])),
            ("/v2/account/activities/FILL", serde_json::json!([])),
            ("/v2/account/activities/FEE", serde_json::json!([])),
        ] {
            wiremock::Mock::given(method("GET"))
                .and(path(at))
                .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(body))
                .mount(&venue)
                .await;
        }
        let positions_down = wiremock::Mock::given(method("GET"))
            .and(path("/v2/positions"))
            .respond_with(wiremock::ResponseTemplate::new(500))
            .mount_as_scoped(&venue)
            .await;
        let ctx = context(
            &owner,
            GatewayKind::AlpacaPaper,
            "UPDATE desk.broker_connection SET support_status = 'withdrawn'
              WHERE broker = 'simulator'",
        )
        .await;
        bind_paper(&owner, tenant).await;
        let alpaca = paper_keys(&venue);
        let adapter = brokers::alpaca::AlpacaPaperAdapter::new(alpaca.clone()).unwrap();
        let mut cfg = (*ctx.cfg).clone();
        cfg.alpaca = Some(alpaca);
        let ctx = WorkerCtx {
            cfg: Arc::new(cfg),
            adapter: Arc::new(adapter),
            ..ctx
        };
        let epoch = match storage::lease::try_acquire(
            &ctx.pool,
            tenant,
            account,
            Environment::Paper,
            "w",
            GatewayKind::AlpacaPaper,
        )
        .await
        .unwrap()
        {
            storage::lease::Acquire::Acquired(epoch) => epoch,
            busy => panic!("{busy:?}"),
        };
        ctx.epochs.lock().await.insert(account, epoch);

        assert!(
            reconcile::compare_shared(&ctx, tenant, account)
                .await
                .is_err(),
            "positions that cannot be read are an error, not a skipped comparison"
        );
        assert!(
            reconcile::venue(&ctx, tenant, account).await.is_err(),
            "the sweep failed"
        );
        // The pass goes on: the failure is held as a break, never returned.
        sweep_best_effort(&ctx, tenant, account).await.unwrap();
        assert_eq!(breaks(&owner, SWEEP_FAILED_REF).await, ["critical"]);
        assert_eq!(reads_recorded(&owner).await, 0, "no fresh broker read");

        drop(positions_down);
        wiremock::Mock::given(method("GET"))
            .and(path("/v2/positions"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&venue)
            .await;
        sweep_best_effort(&ctx, tenant, account).await.unwrap();
        assert!(breaks(&owner, SWEEP_FAILED_REF).await.is_empty());
        assert_eq!(reads_recorded(&owner).await, 1);
    }

    /// A sweep that failed and whose break cannot be recorded either never serves the account
    /// with neither a reconcile nor a break: the pass fails, and the epoch is given up and retried.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_failed_sweep_whose_break_cannot_be_recorded_fails_the_pass(owner: sqlx::PgPool) {
        let w = support::world(owner.clone()).await;
        let (tenant, account) = (w.tenant(), w.account());
        let ctx = context(
            &owner,
            GatewayKind::AlpacaPaper,
            "UPDATE desk.broker_connection SET support_status = 'withdrawn'
              WHERE broker = 'simulator'",
        )
        .await;
        bind_paper(&owner, tenant).await;
        ctx.epochs.lock().await.insert(account, 1);
        // The database cannot be written: the sweep fails and so does recording its break.
        ctx.pool.close().await;
        assert!(sweep_best_effort(&ctx, tenant, account).await.is_err());
    }

    /// R-D 12: after a restart an exposed account whose binding is ambiguous is still taken, behind
    /// the binding break; an account without exposure is not.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_exposed_account_with_an_ambiguous_binding_is_taken_after_a_restart(
        owner: sqlx::PgPool,
    ) {
        let w = support::world(owner.clone()).await;
        let (tenant, account) = (w.tenant(), w.account());
        let ctx = context(
            &owner,
            GatewayKind::AlpacaPaper,
            "UPDATE desk.broker_connection SET support_status = 'withdrawn'
              WHERE broker = 'simulator'",
        )
        .await;
        let b = storage::testkit::second_tenant(&owner).await;
        sqlx::query(
            "UPDATE desk.broker_connection SET support_status = 'withdrawn'
              WHERE tenant_id = $1 AND broker = 'simulator'",
        )
        .bind(b.ids.tenant.as_uuid())
        .execute(&owner)
        .await
        .unwrap();
        assert_eq!(
            serving(&ctx, tenant, account, Environment::Paper)
                .await
                .unwrap(),
            Serving::Ambiguous
        );
        assert!(
            !ensure_account(&ctx, tenant, account, Environment::Paper)
                .await
                .unwrap(),
            "nothing open: not served"
        );
        let run = w.run(2001, 11, "approved").await;
        w.entry(&run).await;
        assert!(ensure_account(&ctx, tenant, account, Environment::Paper)
            .await
            .unwrap());
        assert_eq!(breaks(&owner, "binding:alpaca_paper").await, ["critical"]);
    }
}
