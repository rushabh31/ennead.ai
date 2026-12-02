//! Which hosts the Alpaca live arm may talk to (decision D1, live-readiness plan W0). Signature
//! frozen by W0; filled and wired into `AlpacaPaperAdapter::new_live` by P1.
//!
//! Sealed: a [`HostPolicy`] that allows a loopback stub exists only in a build compiled with the
//! `testkit` feature. A release build can name only the fixed live host. Loopback means the IP
//! literals `127.0.0.1` and `[::1]`, never `localhost` (a name can resolve anywhere).
//!
//! The three stub variables are read only in a testkit build and are not even parsed otherwise.
//! A host other than a loopback IP literal fails startup with no fallback to the real host. A
//! testkit build with none of them set refuses the real live host (P1), so a stub build can never
//! send a real order. Alpaca live has never been exercised against the real service.
use crate::alpaca::{LIVE_HOST, PAPER_HOST};
use crate::BrokerError;

/// Testkit only: the Alpaca live trading API base URL of a loopback stub.
pub const ENV_LIVE_BASE_URL: &str = "DESK_ALPACA_LIVE_BASE_URL";
/// Testkit only: the Alpaca live `trade_updates` stream URL of a loopback stub.
pub const ENV_LIVE_STREAM_URL: &str = "DESK_ALPACA_LIVE_STREAM_URL";
/// Testkit only: the Alpaca live market-data URL of a loopback stub.
pub const ENV_DATA_LIVE_URL: &str = "DESK_ALPACA_DATA_LIVE_URL";

/// `"testkit"` in a build with the `testkit` feature, else `"release"` (health `live.build`).
pub const fn build_kind() -> &'static str {
    if cfg!(feature = "testkit") {
        "testkit"
    } else {
        "release"
    }
}

/// True only for the loopback IP literals `127.0.0.1`, `::1` and `[::1]`. `localhost` is false.
pub fn is_loopback_literal(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "::1" | "[::1]")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Inner {
    /// Only the fixed live host (`api.alpaca.markets`, TLS, no port).
    Fixed,
    /// A loopback stub (IP literal) in place of the live host; the real live host is refused.
    #[cfg(feature = "testkit")]
    Loopback,
}

/// The live arm's host policy. Construct with [`HostPolicy::fixed`]; [`HostPolicy::loopback`]
/// exists only with the `testkit` feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostPolicy(Inner);

impl HostPolicy {
    /// Release policy: the fixed live host only.
    pub const fn fixed() -> Self {
        HostPolicy(Inner::Fixed)
    }

    /// Testkit policy: loopback IP literals only, and the real live host refused.
    #[cfg(feature = "testkit")]
    pub const fn loopback() -> Self {
        HostPolicy(Inner::Loopback)
    }

    /// Whether this policy routes to a loopback stub (never true in a release build).
    pub fn allows_loopback(self) -> bool {
        !matches!(self.0, Inner::Fixed)
    }

    /// The policy of this build: loopback stub only in a testkit build, the fixed live host only
    /// otherwise. This is what the live adapter applies.
    pub const fn for_build() -> Self {
        #[cfg(feature = "testkit")]
        {
            Self::loopback()
        }
        #[cfg(not(feature = "testkit"))]
        {
            Self::fixed()
        }
    }

    /// Checks a live URL against the policy (`tls` / `plain` are the schemes, e.g. `https` /
    /// `http`). The paper host and credentials in the URL are refused under every policy. The
    /// fixed policy takes only `api.alpaca.markets` over TLS without a port; the testkit policy
    /// takes only the IP literals `127.0.0.1` and `[::1]` (never `localhost`, and never the real
    /// live host, so a stub build cannot send a real order).
    pub fn check_live_url(
        self,
        raw: &str,
        tls: &str,
        plain: &str,
    ) -> Result<url::Url, BrokerError> {
        #[cfg(not(feature = "testkit"))]
        let _ = plain;
        let refuse =
            |why: &str| BrokerError::Scope(format!("refusing Alpaca live url {raw:?}: {why}"));
        let url = url::Url::parse(raw).map_err(|_| refuse("not a url"))?;
        let host = url.host().ok_or_else(|| refuse("no host"))?;
        if let url::Host::Domain(name) = &host {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            if name == PAPER_HOST || name.ends_with(&format!(".{PAPER_HOST}")) {
                return Err(refuse("the paper host is never live"));
            }
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(refuse("credentials in the url"));
        }
        match self.0 {
            Inner::Fixed => {
                if url.scheme() != tls {
                    return Err(refuse("TLS is required"));
                }
                let live = matches!(&host, url::Host::Domain(name)
                    if name.trim_end_matches('.').eq_ignore_ascii_case(LIVE_HOST));
                if !live || url.port().is_some() {
                    return Err(refuse("only the live host is allowed"));
                }
                Ok(url)
            }
            #[cfg(feature = "testkit")]
            Inner::Loopback => {
                if url.scheme() != tls && url.scheme() != plain {
                    return Err(refuse("unsupported scheme"));
                }
                let loopback = match &host {
                    url::Host::Ipv4(ip) => *ip == std::net::Ipv4Addr::LOCALHOST,
                    url::Host::Ipv6(ip) => *ip == std::net::Ipv6Addr::LOCALHOST,
                    url::Host::Domain(_) => false,
                };
                if !loopback {
                    return Err(refuse(
                        "a testkit build takes only the loopback IP literals 127.0.0.1 and [::1]",
                    ));
                }
                Ok(url)
            }
        }
    }
}

/// The stub endpoints a testkit build read from the three variables. Fields are private, and the
/// only constructor is [`live_endpoints_from_env`], which never yields one in a release build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveEndpoints {
    base_url: Option<String>,
    stream_url: Option<String>,
    data_url: Option<String>,
}

impl LiveEndpoints {
    pub fn base_url(&self) -> Option<&str> {
        self.base_url.as_deref()
    }
    pub fn stream_url(&self) -> Option<&str> {
        self.stream_url.as_deref()
    }
    pub fn data_url(&self) -> Option<&str> {
        self.data_url.as_deref()
    }
}

/// Reads the three stub variables. A release build returns `Ok(None)` without reading the
/// environment. A testkit build returns `Ok(None)` when none is set, `Ok(Some(..))` when every set
/// one is an `http`/`https`/`ws`/`wss` URL on a loopback IP literal with no credentials and both
/// the base and stream URLs are set (the data URL is optional), and `Err(BrokerError::Scope)`
/// otherwise (startup must fail; there is no fallback to the real host).
pub fn live_endpoints_from_env() -> Result<Option<LiveEndpoints>, BrokerError> {
    #[cfg(feature = "testkit")]
    {
        endpoints_from(|name| std::env::var(name))
    }
    #[cfg(not(feature = "testkit"))]
    {
        Ok(None)
    }
}

/// [`live_endpoints_from_env`] over a variable lookup (testkit only).
#[cfg(feature = "testkit")]
fn endpoints_from(
    lookup: impl Fn(&str) -> Result<String, std::env::VarError>,
) -> Result<Option<LiveEndpoints>, BrokerError> {
    let read = |name: &str| -> Result<Option<String>, BrokerError> {
        match lookup(name) {
            Ok(v) if v.trim().is_empty() => Ok(None),
            Ok(v) => check_stub_url(name, &v).map(Some),
            Err(std::env::VarError::NotPresent) => Ok(None),
            Err(std::env::VarError::NotUnicode(_)) => {
                Err(BrokerError::Scope(format!("{name} is not valid unicode")))
            }
        }
    };
    let endpoints = LiveEndpoints {
        base_url: read(ENV_LIVE_BASE_URL)?,
        stream_url: read(ENV_LIVE_STREAM_URL)?,
        data_url: read(ENV_DATA_LIVE_URL)?,
    };
    if endpoints.base_url.is_none()
        && endpoints.stream_url.is_none()
        && endpoints.data_url.is_none()
    {
        return Ok(None);
    }
    // A partial set would leave the trading or stream arm on the real live host.
    if endpoints.base_url.is_none() || endpoints.stream_url.is_none() {
        return Err(BrokerError::Scope(format!(
            "{ENV_LIVE_BASE_URL} and {ENV_LIVE_STREAM_URL} must both be set when any live stub variable is"
        )));
    }
    Ok(Some(endpoints))
}

#[cfg(feature = "testkit")]
fn check_stub_url(name: &str, raw: &str) -> Result<String, BrokerError> {
    let refuse = |why: &str| BrokerError::Scope(format!("{name}: refusing stub url: {why}"));
    let url = url::Url::parse(raw).map_err(|_| refuse("not a url"))?;
    if !matches!(url.scheme(), "http" | "https" | "ws" | "wss") {
        return Err(refuse("unsupported scheme"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(refuse("credentials in the url"));
    }
    let host = url.host_str().ok_or_else(|| refuse("no host"))?;
    if !is_loopback_literal(host) {
        return Err(refuse(
            "only the loopback IP literals 127.0.0.1 and [::1] are allowed",
        ));
    }
    Ok(url.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn localhost_is_not_a_loopback_literal() {
        assert!(is_loopback_literal("127.0.0.1"));
        assert!(is_loopback_literal("[::1]"));
        assert!(!is_loopback_literal("localhost"));
        assert!(!is_loopback_literal("127.0.0.1.evil.example"));
        assert!(!is_loopback_literal("api.alpaca.markets"));
    }

    fn refused(p: HostPolicy, url: &str) -> bool {
        matches!(
            p.check_live_url(url, "https", "http"),
            Err(BrokerError::Scope(_))
        )
    }

    #[test]
    fn the_fixed_policy_takes_only_the_live_host_over_tls() {
        let p = HostPolicy::fixed();
        assert!(!p.allows_loopback());
        for ok in [
            "https://api.alpaca.markets",
            "https://API.alpaca.markets.",
            "https://api.alpaca.markets/stream",
        ] {
            assert!(p.check_live_url(ok, "https", "http").is_ok(), "{ok}");
        }
        assert!(p
            .check_live_url("wss://api.alpaca.markets/stream", "wss", "ws")
            .is_ok());
        for bad in [
            // an evil suffix or prefix, a private IP, localhost and look-alikes
            "https://api.alpaca.markets.evil.test",
            "https://evil-api.alpaca.markets",
            "https://xapi.alpaca.markets",
            "https://10.0.0.1",
            "https://192.168.1.10",
            "https://127.0.0.1",
            "https://[::1]",
            "https://localhost",
            "https://localhost.evil.test",
            "https://api.alpaca.markets@evil.test",
            // userinfo, the paper host, a port, no TLS, not a url
            "https://u:p@api.alpaca.markets",
            "https://user@api.alpaca.markets",
            "https://paper-api.alpaca.markets",
            "https://PAPER-API.alpaca.markets.",
            "https://api.alpaca.markets:8443",
            "http://api.alpaca.markets",
            "http://127.0.0.1:4010",
            "not a url",
            "",
        ] {
            assert!(refused(p, bad), "{bad}");
        }
    }

    #[test]
    fn the_paper_host_is_refused_by_the_wss_stream_too() {
        let p = HostPolicy::fixed();
        assert!(p
            .check_live_url("wss://paper-api.alpaca.markets/stream", "wss", "ws")
            .is_err());
    }

    #[cfg(feature = "testkit")]
    #[test]
    fn the_testkit_policy_takes_only_loopback_ip_literals_and_never_the_live_host() {
        let p = HostPolicy::loopback();
        assert!(p.allows_loopback());
        for ok in [
            "http://127.0.0.1:4010",
            "https://127.0.0.1:4010",
            "http://[::1]:4010",
            "http://127.0.0.1",
        ] {
            assert!(p.check_live_url(ok, "https", "http").is_ok(), "{ok}");
        }
        assert!(p
            .check_live_url("ws://127.0.0.1:4011/stream", "wss", "ws")
            .is_ok());
        for bad in [
            // the real live host: a stub build can never send a real order
            "https://api.alpaca.markets",
            "wss://api.alpaca.markets/stream",
            "http://localhost:4010",
            "http://localhost.evil.test",
            "http://127.0.0.1.evil.test",
            "http://127.0.0.2:4010",
            "http://10.0.0.1:4010",
            "http://u:p@127.0.0.1:4010",
            "http://paper-api.alpaca.markets",
            "ftp://127.0.0.1",
            "not a url",
        ] {
            assert!(refused(p, bad), "{bad}");
        }
        assert_eq!(HostPolicy::for_build(), p);
    }

    #[cfg(not(feature = "testkit"))]
    #[test]
    fn a_release_build_policy_is_the_fixed_one() {
        assert_eq!(HostPolicy::for_build(), HostPolicy::fixed());
        assert!(!HostPolicy::for_build().allows_loopback());
        assert!(refused(HostPolicy::for_build(), "http://127.0.0.1:4010"));
    }

    #[test]
    fn build_kind_follows_the_feature() {
        assert_eq!(
            build_kind(),
            if cfg!(feature = "testkit") {
                "testkit"
            } else {
                "release"
            }
        );
    }

    #[cfg(feature = "testkit")]
    #[test]
    fn stub_urls_must_be_loopback_ip_literals() {
        assert!(check_stub_url("X", "http://127.0.0.1:4010").is_ok());
        assert!(check_stub_url("X", "ws://[::1]:4011/stream").is_ok());
        for bad in [
            "http://localhost:4010",
            "https://api.alpaca.markets",
            "http://user:pw@127.0.0.1:1",
            "http://10.0.0.1:4010",
            "http://127.0.0.1.evil.example",
            "file:///etc/passwd",
        ] {
            assert!(check_stub_url("X", bad).is_err(), "{bad}");
        }
    }

    #[cfg(feature = "testkit")]
    #[test]
    fn a_partial_stub_set_fails_instead_of_keeping_the_real_host() {
        use std::env::VarError;
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| v.to_string())
                    .ok_or(VarError::NotPresent)
            }
        };
        assert_eq!(endpoints_from(env(&[])).unwrap(), None);
        assert!(endpoints_from(env(&[(ENV_DATA_LIVE_URL, "http://127.0.0.1:1")])).is_err());
        assert!(endpoints_from(env(&[(ENV_LIVE_STREAM_URL, "ws://127.0.0.1:2")])).is_err());
        assert!(endpoints_from(env(&[(ENV_LIVE_BASE_URL, "http://127.0.0.1:1")])).is_err());
        let ok = endpoints_from(env(&[
            (ENV_LIVE_BASE_URL, "http://127.0.0.1:1"),
            (ENV_LIVE_STREAM_URL, "ws://[::1]:2"),
        ]))
        .unwrap()
        .expect("both set");
        assert!(ok.base_url().is_some() && ok.stream_url().is_some() && ok.data_url().is_none());
    }
}
