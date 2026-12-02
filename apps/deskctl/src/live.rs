//! Operator tooling for the live book (live-readiness P5): the read-only pre-flight
//! (`live-check`), the health rows of the live worker, venue break and build (`doctor`,
//! `worker-health`) and the local check the live worker's container healthcheck runs.
//!
//! Nothing here can send an order, and there is no unlock command: only a person types GO LIVE in
//! the app. Alpaca live has never been exercised against the real service; every test here runs
//! against local data or a loopback stub of a testkit build, never the real host.
use crate::api::Check;
use anyhow::{bail, Context};
use brokers::alpaca::{
    read_clock, read_live_account, read_live_account_configuration, read_live_positions,
    AlpacaAccountConfiguration, AlpacaCredentials, AlpacaLiveAccount, AlpacaLiveConfig,
    AlpacaLivePosition, AlpacaVenue, VenueClock,
};
use domain::money::fmt2;
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

const READ_TIMEOUT: Duration = Duration::from_secs(10);

/// The tenant of a single-tenant installation (plan §0: the seed tenant). `DESK_TENANT_ID`
/// overrides it for the local health check.
const SEED_TENANT: &str = "00000000-0000-4000-8000-000000000001";

// ---- live-check -------------------------------------------------------------

/// What the four read-only GETs returned. Each read keeps its own error text so that one failure
/// does not hide the others.
pub struct LiveSnapshot {
    pub account: Result<AlpacaLiveAccount, String>,
    pub configuration: Result<AlpacaAccountConfiguration, String>,
    pub positions: Result<Vec<AlpacaLivePosition>, String>,
    pub clock: Result<VenueClock, String>,
}

/// The last four characters of the account id: enough to compare with the venue's own statement,
/// not enough to be worth copying.
fn id_suffix(id: &str) -> String {
    let tail: String = id
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("...{tail}")
}

/// Removes every key from an error text. A defence only: the adapter never puts a key in an error.
pub fn scrub(text: &str, secrets: &[&str]) -> String {
    let mut out = text.to_owned();
    for secret in secrets.iter().filter(|s| s.len() >= 4) {
        out = out.replace(secret, "***");
    }
    out
}

/// The text of the pre-flight and the problems that make it fail. Prints no key and no more than
/// the last four characters of the account id.
pub fn render(snapshot: &LiveSnapshot) -> (String, Vec<String>) {
    let mut lines = vec!["Alpaca live pre-flight (read-only: nothing is sent)".to_owned()];
    let mut problems = Vec::new();
    let mut line = |name: &str, value: String| lines.push(format!("{name:<12}{value}"));
    match &snapshot.account {
        Ok(account) => {
            line("account", id_suffix(&account.account_id));
            line("status", account.status.clone());
            line("currency", account.currency.clone());
            line("cash", fmt2(account.cash));
            if account.status != "ACTIVE" {
                problems.push(format!(
                    "the account status is {}, not ACTIVE",
                    account.status
                ));
            }
            if account.currency != "USD" {
                problems.push(format!(
                    "the account currency is {}, not USD",
                    account.currency
                ));
            }
        }
        Err(error) => {
            line("account", format!("unreadable: {error}"));
            problems.push("the account could not be read".into());
        }
    }
    match &snapshot.configuration {
        Ok(configuration) => {
            line("no_shorting", configuration.no_shorting.to_string());
            if !configuration.no_shorting {
                problems.push(
                    "no_shorting is off: the desk's oversell guard counts only its own orders"
                        .into(),
                );
            }
        }
        Err(error) => {
            line("no_shorting", format!("unreadable: {error}"));
            problems.push("the account configuration could not be read".into());
        }
    }
    match &snapshot.positions {
        Ok(positions) => {
            line("positions", positions.len().to_string());
            if positions.iter().any(|p| p.qty.is_sign_negative()) {
                problems.push("the account holds a short position".into());
            }
        }
        Err(error) => {
            line("positions", format!("unreadable: {error}"));
            problems.push("the positions could not be read".into());
        }
    }
    match &snapshot.clock {
        Ok(clock) => {
            let next = if clock.is_open {
                format!("open, next close {}", clock.next_close.to_rfc3339())
            } else {
                format!("closed, next open {}", clock.next_open.to_rfc3339())
            };
            line("market", next);
        }
        Err(error) => {
            line("market", format!("unreadable: {error}"));
            problems.push("the venue clock could not be read".into());
        }
    }
    if problems.is_empty() {
        lines.push(
            "result      ok (this is a read, not an unlock: GO LIVE is typed in the app)".into(),
        );
    } else {
        lines.push("result      NOT READY".into());
        lines.extend(problems.iter().map(|p| format!("  - {p}")));
    }
    (lines.join("\n"), problems)
}

fn read_secret_file(path: &Path, what: &str) -> anyhow::Result<String> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("read the {what} file {}", path.display()))?;
    let text = text.trim().to_owned();
    if text.is_empty() {
        bail!("the {what} file {} is empty", path.display());
    }
    Ok(text)
}

/// The live configuration of the operator's key files. A testkit build with the stub variables set
/// reaches the loopback stub; a release build can only reach the fixed live host.
fn live_config(key_id: String, secret: String) -> anyhow::Result<AlpacaLiveConfig> {
    let credentials = AlpacaCredentials::new(AlpacaVenue::Live, key_id, secret);
    let config = AlpacaLiveConfig::new(credentials, Default::default());
    match brokers::host_policy::live_endpoints_from_env()? {
        Some(endpoints) => Ok(config.with_endpoints(&endpoints)),
        None => Ok(config),
    }
}

async fn timed<T>(
    read: impl std::future::Future<Output = Result<T, brokers::BrokerError>>,
    secrets: &[&str],
) -> Result<T, String> {
    match tokio::time::timeout(READ_TIMEOUT, read).await {
        Err(_) => Err("no answer in 10 s".into()),
        Ok(Err(error)) => Err(scrub(&error.to_string(), secrets)),
        Ok(Ok(value)) => Ok(value),
    }
}

/// The four GETs, one after the other.
pub async fn snapshot(config: &AlpacaLiveConfig, secrets: &[&str]) -> LiveSnapshot {
    LiveSnapshot {
        account: timed(read_live_account(config), secrets).await,
        configuration: timed(read_live_account_configuration(config), secrets).await,
        positions: timed(read_live_positions(config), secrets).await,
        clock: timed(read_clock(config), secrets).await,
    }
}

/// `deskctl live-check`. True when nothing blocks live access.
pub async fn live_check(key_id_file: &Path, secret_file: &Path) -> anyhow::Result<bool> {
    let key_id = read_secret_file(key_id_file, "live key id")?;
    let secret = read_secret_file(secret_file, "live secret")?;
    let config = live_config(key_id.clone(), secret.clone())?;
    let (text, problems) = render(&snapshot(&config, &[&key_id, &secret]).await);
    println!("{text}");
    Ok(problems.is_empty())
}

// ---- health rows ------------------------------------------------------------

fn row(name: &str, healthy: bool, detail: impl Into<String>) -> Check {
    Check {
        name: name.into(),
        healthy,
        detail: detail.into(),
    }
}

/// Whether a live worker has work: live exposure, or live access ready. When the API cannot say
/// (a missing field, a missing block) the answer is yes: fail closed.
fn worker_needed(live: &Value) -> bool {
    let exposure = live["live_exposure"]
        .as_bool()
        .unwrap_or_else(|| live["mode"].as_str() != Some("off"));
    exposure || live["live_ready"].as_bool() != Some(false)
}

/// The rows of the live worker, the live venue break and the build, from the health report.
pub fn worker_rows(report: &Value) -> Vec<Check> {
    let live = &report["live"];
    let needed = worker_needed(live);
    let mut rows = Vec::new();
    rows.push(match (needed, live["worker_healthy"].as_bool()) {
        (_, Some(true)) => row(
            "live worker",
            true,
            format!(
                "writer lease held until {}",
                live["worker_lease_expires_at"].as_str().unwrap_or("unknown")
            ),
        ),
        (false, _) => row(
            "live worker",
            true,
            "not needed: no live exposure and live access not ready",
        ),
        (true, Some(false)) => row(
            "live worker",
            false,
            "no unexpired writer lease: live exposure is not supervised (a position stays on its resting stop)",
        ),
        (true, None) => row("live worker", false, "unknown: the API did not report it"),
    });
    let venue_break = &live["venue_break"];
    rows.push(if venue_break.is_object() {
        row(
            "live venue break",
            false,
            format!(
                "{} since {}: {}",
                venue_break["kind"].as_str().unwrap_or("unknown"),
                venue_break["opened_at"].as_str().unwrap_or("unknown"),
                venue_break["detail"].as_str().unwrap_or("")
            ),
        )
    } else if venue_break.is_null() && live.get("venue_break").is_some() {
        row("live venue break", true, "none open")
    } else if needed {
        row(
            "live venue break",
            false,
            "unknown: the API did not report it",
        )
    } else {
        row(
            "live venue break",
            true,
            "not reported (nothing live is running)",
        )
    });
    rows.push(match live["build"].as_str() {
        Some("release") => row("live build", true, "release"),
        Some("testkit") => row(
            "live build",
            false,
            "testkit: this build may route the live arm to a loopback stub; never run it with real keys",
        ),
        _ if needed => row("live build", false, "unknown: the API did not report it"),
        _ => row("live build", true, "not reported (nothing live is running)"),
    });
    rows
}

/// The baseline row: once live access is ready, GO LIVE must have recorded what the venue account
/// held (`access` is `GET /v1/live-access`, `None` when it could not be read).
pub fn baseline_row(report: &Value, access: Option<&Value>) -> Check {
    match report["live"]["live_ready"].as_bool() {
        Some(false) => row("live baseline", true, "no GO LIVE yet"),
        None => row("live baseline", false, "unknown: live readiness was not reported"),
        Some(true) => match access.map(|a| &a["baseline"]).filter(|b| b.is_object()) {
            Some(baseline) => row(
                "live baseline",
                true,
                format!(
                    "captured {}, cash {}, {} positions",
                    baseline["captured_at"].as_str().unwrap_or("?"),
                    baseline["cash"].as_str().unwrap_or("?"),
                    baseline["position_count"]
                ),
            ),
            None => row(
                "live baseline",
                false,
                "live access is ready but no GO LIVE baseline can be read: unlock again, or check the API session",
            ),
        },
    }
}

/// Prints the rows; true when all are healthy.
pub fn print_rows(rows: &[Check]) -> bool {
    let width = rows.iter().map(|c| c.name.len()).max().unwrap_or(0);
    for c in rows {
        let status = if c.healthy { "ok" } else { "UNHEALTHY" };
        println!("{:width$}  {status:9}  {}", c.name, c.detail);
    }
    rows.iter().all(|c| c.healthy)
}

/// `deskctl worker-health`: the live worker rows from the health report.
pub fn worker_health(report: &Value) -> bool {
    let live = &report["live"];
    println!(
        "live mode {}, operator flag {}",
        live["mode"].as_str().unwrap_or("unknown"),
        match live["operator_enabled"].as_bool() {
            Some(true) => "on",
            Some(false) => "off",
            None => "unknown",
        }
    );
    print_rows(&worker_rows(report))
}

// ---- local check for the container healthcheck -------------------------------

/// One live lease row as the local check reads it.
pub struct LeaseState {
    pub owner: String,
    pub held: bool,
    pub exposed: bool,
}

/// Unhealthy only when a live lease has lapsed while the live account still holds a position: a
/// worker that idles with nothing to supervise (the flag off, no exposure) does not take a lease.
pub fn local_verdict(leases: &[LeaseState]) -> Result<String, String> {
    if let Some(lapsed) = leases.iter().find(|l| !l.held && l.exposed) {
        return Err(format!(
            "the live writer lease of {} has lapsed while live exposure is open",
            lapsed.owner
        ));
    }
    Ok(match leases.iter().find(|l| l.held) {
        Some(lease) => format!("live lease held by {}", lease.owner),
        None => "no live exposure to supervise".into(),
    })
}

/// Reads the live lease (database clock) as the worker role. Run inside the live worker's
/// container by its healthcheck; it sends nothing to any venue.
pub async fn worker_health_local(database_url: &str) -> anyhow::Result<()> {
    let tenant = std::env::var("DESK_TENANT_ID").unwrap_or_else(|_| SEED_TENANT.into());
    let tenant = domain::ids::TenantId::from_uuid(tenant.parse().context("DESK_TENANT_ID")?);
    let pool = storage::connect(database_url, 1).await?;
    let rows = storage::lease::live_leases(&pool, tenant)
        .await
        .context("read the live writer lease")?;
    pool.close().await;
    let leases: Vec<LeaseState> = rows
        .into_iter()
        .map(|l| LeaseState {
            owner: l.owner,
            held: l.held,
            exposed: l.exposed,
        })
        .collect();
    match local_verdict(&leases) {
        Ok(text) => {
            println!("{text}");
            Ok(())
        }
        Err(text) => bail!("{text}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn account(status: &str, currency: &str) -> AlpacaLiveAccount {
        AlpacaLiveAccount {
            account_id: "6a7b8c9d-1111-2222-3333-444455556666".into(),
            status: status.into(),
            currency: currency.into(),
            cash: "1234.565".parse().unwrap(),
        }
    }

    fn clock(open: bool) -> VenueClock {
        let at = |s: &str| s.parse().unwrap();
        VenueClock {
            timestamp: at("2026-12-02T15:00:00Z"),
            is_open: open,
            next_open: at("2026-12-03T14:30:00Z"),
            next_close: at("2026-12-02T21:00:00Z"),
        }
    }

    fn good() -> LiveSnapshot {
        LiveSnapshot {
            account: Ok(account("ACTIVE", "USD")),
            configuration: Ok(AlpacaAccountConfiguration { no_shorting: true }),
            positions: Ok(vec![AlpacaLivePosition {
                symbol: "AAPL".into(),
                qty: "3".parse().unwrap(),
            }]),
            clock: Ok(clock(true)),
        }
    }

    #[test]
    fn a_good_account_passes_and_prints_the_suffix_cash_and_count_only() {
        let (text, problems) = render(&good());
        assert!(problems.is_empty(), "{problems:?}");
        assert!(text.contains("...6666"), "{text}");
        assert!(!text.contains("6a7b8c9d"), "{text}");
        // 2 dp half-even: 1234.565 -> 1234.56.
        assert!(text.contains("1234.56"), "{text}");
        assert!(text.contains("positions   1"), "{text}");
        assert!(text.contains("no_shorting true"), "{text}");
        assert!(
            !text.contains("AAPL"),
            "positions are counted, not listed: {text}"
        );
        assert!(text.contains("open, next close"), "{text}");
    }

    #[test]
    fn each_blocker_is_named_and_a_closed_market_is_not_one() {
        let mut s = good();
        s.account = Ok(account("ACCOUNT_UPDATED", "USD"));
        assert_eq!(render(&s).1.len(), 1);
        let mut s = good();
        s.account = Ok(account("ACTIVE", "EUR"));
        assert!(render(&s).1[0].contains("EUR"));
        let mut s = good();
        s.configuration = Ok(AlpacaAccountConfiguration { no_shorting: false });
        assert!(render(&s).1[0].contains("no_shorting"));
        let mut s = good();
        s.positions = Ok(vec![AlpacaLivePosition {
            symbol: "X".into(),
            qty: "-1".parse().unwrap(),
        }]);
        assert!(render(&s).1[0].contains("short"));
        let mut s = good();
        s.clock = Ok(clock(false));
        let (text, problems) = render(&s);
        assert!(
            problems.is_empty() && text.contains("closed, next open"),
            "{text}"
        );
        // An unreadable read fails closed and does not hide the others.
        let s = LiveSnapshot {
            account: Err("boom".into()),
            configuration: Err("boom".into()),
            positions: Err("boom".into()),
            clock: Err("boom".into()),
        };
        let (text, problems) = render(&s);
        assert_eq!(problems.len(), 4);
        assert!(text.contains("NOT READY"), "{text}");
    }

    #[test]
    fn errors_never_carry_a_key() {
        let key = "PKTESTKEYID123";
        let secret = "s3cr3t-value-xyz";
        let text = scrub(&format!("auth failed for {key} / {secret}"), &[key, secret]);
        assert!(!text.contains(key) && !text.contains(secret), "{text}");
        assert_eq!(id_suffix("ab"), "...ab");
    }

    #[test]
    fn key_files_must_exist_and_be_non_empty() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty");
        std::fs::write(&empty, "  \n").unwrap();
        assert!(read_secret_file(&empty, "live key id").is_err());
        assert!(read_secret_file(&dir.path().join("none"), "live key id").is_err());
        let ok = dir.path().join("ok");
        std::fs::write(&ok, "K\n").unwrap();
        assert_eq!(read_secret_file(&ok, "live key id").unwrap(), "K");
    }

    fn report(live: Value) -> Value {
        json!({ "live": live })
    }

    fn unhealthy(rows: &[Check]) -> Vec<&str> {
        rows.iter()
            .filter(|c| !c.healthy)
            .map(|c| c.name.as_str())
            .collect()
    }

    fn full(extra: Value) -> Value {
        let mut live = json!({"mode": "full", "operator_enabled": true, "live_ready": true,
            "live_exposure": true, "worker_healthy": true,
            "worker_lease_expires_at": "2026-12-02T15:00:30Z", "venue_break": null,
            "build": "release"});
        for (k, v) in extra.as_object().unwrap() {
            live[k] = v.clone();
        }
        report(live)
    }

    #[test]
    fn a_running_live_worker_with_no_break_is_healthy() {
        let rows = worker_rows(&full(json!({})));
        assert_eq!(unhealthy(&rows), Vec::<&str>::new(), "{rows:?}");
        assert!(rows[0].detail.contains("2026-12-02T15:00:30Z"));
    }

    #[test]
    fn a_stale_or_unreported_worker_with_exposure_is_unhealthy() {
        let rows = worker_rows(&full(json!({"worker_healthy": false})));
        assert_eq!(unhealthy(&rows), ["live worker"]);
        // Exits-only (flag off) with exposure needs a worker too.
        let rows = worker_rows(&full(
            json!({"mode": "exits_only", "operator_enabled": false,
            "live_ready": false, "worker_healthy": false}),
        ));
        assert_eq!(unhealthy(&rows), ["live worker"]);
        // Unknown is not healthy.
        let mut r = full(json!({}));
        r["live"].as_object_mut().unwrap().remove("worker_healthy");
        assert_eq!(unhealthy(&worker_rows(&r)), ["live worker"]);
    }

    #[test]
    fn an_idle_installation_needs_no_worker() {
        let idle = report(
            json!({"mode": "off", "operator_enabled": false, "live_ready": false,
            "live_exposure": false, "venue_break": null, "build": "release"}),
        );
        assert_eq!(unhealthy(&worker_rows(&idle)), Vec::<&str>::new());
        // The same, with fields an older API did not report: still not a failure.
        let older = report(json!({"mode": "off", "operator_enabled": false, "live_ready": false}));
        assert_eq!(unhealthy(&worker_rows(&older)), Vec::<&str>::new());
    }

    #[test]
    fn an_open_venue_break_and_a_testkit_build_are_unhealthy() {
        let rows = worker_rows(&full(json!({"venue_break": {"kind": "venue_unreadable",
            "opened_at": "2026-12-02T14:00:00Z", "detail": "no answer"}})));
        assert_eq!(unhealthy(&rows), ["live venue break"]);
        assert!(rows[1].detail.contains("venue_unreadable"));
        let rows = worker_rows(&full(json!({"build": "testkit"})));
        assert_eq!(unhealthy(&rows), ["live build"]);
        // A break shows even when nothing else is running.
        let idle = report(
            json!({"mode": "off", "operator_enabled": false, "live_ready": false,
            "live_exposure": false, "venue_break": {"kind": "live_baseline_drift",
            "opened_at": "x", "detail": "y"}}),
        );
        assert_eq!(unhealthy(&worker_rows(&idle)), ["live venue break"]);
    }

    #[test]
    fn a_missing_live_block_is_unknown_not_healthy() {
        assert_eq!(
            unhealthy(&worker_rows(&json!({}))),
            ["live worker", "live venue break", "live build"]
        );
    }

    #[test]
    fn the_baseline_is_required_once_live_access_is_ready() {
        let ready = full(json!({}));
        let access = json!({"baseline": {"captured_at": "2026-12-02T14:00:00Z", "cash": "100.00",
            "position_count": 2, "positions": []}});
        let ok = baseline_row(&ready, Some(&access));
        assert!(ok.healthy && ok.detail.contains("2 positions"), "{ok:?}");
        assert!(!baseline_row(&ready, None).healthy);
        assert!(!baseline_row(&ready, Some(&json!({}))).healthy);
        let locked = full(json!({"live_ready": false}));
        assert!(baseline_row(&locked, None).healthy);
        assert!(!baseline_row(&json!({}), None).healthy);
    }

    /// A loopback stub that records every request line and answers the four reads. Only a testkit
    /// build can point the live arm at it; the real host is never contacted.
    #[cfg(feature = "testkit")]
    #[tokio::test]
    async fn live_check_reads_only_and_prints_no_key_against_the_loopback_stub() {
        use std::sync::{Arc, Mutex};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let log = log.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&buf[..n]).to_string();
                    let line = request.lines().next().unwrap_or("").to_owned();
                    log.lock().unwrap().push(line.clone());
                    let body = if line.contains("/v2/account/configurations") {
                        r#"{"no_shorting":true}"#
                    } else if line.contains("/v2/account") {
                        r#"{"id":"acct-0000-ABCD","status":"ACTIVE","currency":"USD","cash":"100.50"}"#
                    } else if line.contains("/v2/positions") {
                        r#"[{"symbol":"AAPL","qty":"2"}]"#
                    } else if line.contains("/v2/clock") {
                        r#"{"timestamp":"2026-12-02T15:00:00Z","is_open":true,"next_open":"2026-12-03T14:30:00Z","next_close":"2026-12-02T21:00:00Z"}"#
                    } else {
                        "{}"
                    };
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(reply.as_bytes()).await;
                });
            }
        });
        std::env::set_var(
            "DESK_ALPACA_LIVE_BASE_URL",
            format!("http://127.0.0.1:{port}"),
        );
        std::env::set_var(
            "DESK_ALPACA_LIVE_STREAM_URL",
            format!("ws://127.0.0.1:{port}"),
        );
        let (key, secret) = ("PKLIVEKEYIDTEST", "livesecrettestvalue");
        let config = live_config(key.into(), secret.into()).unwrap();
        let (text, problems) = render(&snapshot(&config, &[key, secret]).await);
        std::env::remove_var("DESK_ALPACA_LIVE_BASE_URL");
        std::env::remove_var("DESK_ALPACA_LIVE_STREAM_URL");
        assert!(problems.is_empty(), "{text}");
        assert!(
            text.contains("...ABCD") && text.contains("100.50"),
            "{text}"
        );
        assert!(!text.contains(key) && !text.contains(secret), "{text}");
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 4, "{seen:?}");
        assert!(seen.iter().all(|l| l.starts_with("GET ")), "{seen:?}");
    }

    #[test]
    fn the_local_check_fails_only_for_a_lapsed_lease_with_exposure() {
        let lease = |held, exposed| LeaseState {
            owner: "account-worker-live".into(),
            held,
            exposed,
        };
        assert!(local_verdict(&[]).is_ok());
        assert!(local_verdict(&[lease(true, true)]).is_ok());
        assert!(local_verdict(&[lease(false, false)]).is_ok());
        assert!(local_verdict(&[lease(false, true)])
            .unwrap_err()
            .contains("lapsed"));
    }
}
