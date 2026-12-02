//! API configuration from the environment.
use anyhow::{bail, Context};
use domain::enums::Environment;
use std::net::SocketAddr;
use std::path::PathBuf;

#[derive(Clone)]
pub struct ApiConfig {
    pub listen: SocketAddr,
    pub database_url: String,
    pub mode: Environment,
    pub web_dir: Option<PathBuf>,
    pub fixtures_dir: PathBuf,
    pub strategies_dir: PathBuf,
    /// Bearer token of `/internal/v1`. Empty means every service call is rejected.
    pub service_token: String,
    pub cookie_secure: bool,
    /// `DESK_LIVE_TRADING=enabled` (exactly): the operator flag of live access. Off by default;
    /// off, every live request is refused as it was before live access existed.
    pub live_trading: bool,
}

/// Never prints the database URL or the service token.
impl std::fmt::Debug for ApiConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiConfig")
            .field("listen", &self.listen)
            .field("mode", &self.mode)
            .field("live_trading", &self.live_trading)
            .field("web_dir", &self.web_dir)
            .finish_non_exhaustive()
    }
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn secret_file(path: &str) -> anyhow::Result<String> {
    Ok(std::fs::read_to_string(path)
        .with_context(|| format!("read secret file {path}"))?
        .trim()
        .to_owned())
}

/// `DESK_DATABASE_URL`, else `DESK_DB_HOST`/`DESK_DB_NAME`/`DESK_DB_USER` with the password from
/// `password_file`.
pub fn database_url_from_env(default_user: &str, password_file: &str) -> anyhow::Result<String> {
    if let Some(url) = var("DESK_DATABASE_URL") {
        return Ok(url);
    }
    let Some(host) = var("DESK_DB_HOST") else {
        bail!("set DESK_DATABASE_URL or DESK_DB_HOST/DESK_DB_NAME");
    };
    let name = var("DESK_DB_NAME").unwrap_or_else(|| "desk".into());
    let user = var("DESK_DB_USER").unwrap_or_else(|| default_user.into());
    let mut url = url::Url::parse("postgres://localhost").context("base url")?;
    url.set_host(Some(&host)).context("DESK_DB_HOST")?;
    url.set_path(&name);
    let password = secret_file(password_file)?;
    if url.set_username(&user).is_err() || url.set_password(Some(&password)).is_err() {
        bail!("invalid database user or password");
    }
    Ok(url.into())
}

/// Only the exact value `enabled` turns live trading on.
pub fn live_trading_from(value: Option<&str>) -> bool {
    value == Some("enabled")
}

impl ApiConfig {
    pub fn from_env() -> anyhow::Result<Self> {
        let mode = var("DESK_MODE").unwrap_or_else(|| "paper".into());
        // Decision D1: a testkit build validates the live stub variables at startup (loopback IP
        // literals only); a bad one fails the start with no fallback to the real host. A release
        // build never reads them.
        brokers::host_policy::live_endpoints_from_env()
            .map_err(|e| anyhow::anyhow!("live stub endpoints: {e}"))?;
        Ok(Self {
            listen: var("DESK_LISTEN")
                .unwrap_or_else(|| "127.0.0.1:8080".into())
                .parse()
                .context("DESK_LISTEN")?,
            database_url: database_url_from_env("desk_api", "/run/secrets/db_api")?,
            mode: mode.parse().context("DESK_MODE")?,
            web_dir: var("DESK_WEB_DIR").map(PathBuf::from),
            fixtures_dir: var("DESK_FIXTURES_DIR")
                .unwrap_or_else(|| "fixtures".into())
                .into(),
            strategies_dir: var("DESK_STRATEGIES_DIR")
                .unwrap_or_else(|| "strategies".into())
                .into(),
            service_token: match var("DESK_SERVICE_TOKEN_FILE") {
                Some(path) => secret_file(&path)?,
                None => String::new(),
            },
            cookie_secure: var("DESK_COOKIE_SECURE").is_some_and(|v| v == "1" || v == "true"),
            live_trading: live_trading_from(var("DESK_LIVE_TRADING").as_deref()),
        })
    }
}

#[cfg(test)]
mod platform_live_flag_tests {
    use super::live_trading_from;

    #[test]
    fn only_enabled_turns_live_trading_on() {
        assert!(live_trading_from(Some("enabled")));
        for off in [
            None,
            Some(""),
            Some("1"),
            Some("true"),
            Some("ENABLED"),
            Some(" enabled"),
        ] {
            assert!(!live_trading_from(off), "{off:?}");
        }
    }
}
