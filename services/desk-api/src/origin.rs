//! R-G 8: a cookie-authenticated request that changes state must come from the app's own origin.
//! `SameSite=Strict` already stops most cross-site sends; this refuses the rest by name.
use crate::AppState;
use axum::extract::{Request, State};
use axum::http::header::{COOKIE, HOST, ORIGIN};
use axum::http::{HeaderMap, Method};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use domain::error::{ApiError, ErrorCode};

/// `scheme://authority` to `authority`; `null` or anything unparsable is no authority.
fn authority(origin: &str) -> Option<&str> {
    let rest = origin.split_once("://")?.1;
    let host = rest.split('/').next()?;
    (!host.is_empty()).then_some(host)
}

/// `DESK_ALLOWED_ORIGIN` (read once): an extra origin for a deployment behind a proxy that
/// rewrites `Host`. Unset by default, which leaves the check as it was.
fn configured_origin() -> Option<&'static str> {
    static ORIGIN_ALLOWED: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    ORIGIN_ALLOWED
        .get_or_init(|| {
            std::env::var("DESK_ALLOWED_ORIGIN")
                .ok()
                .map(|v| v.trim().trim_end_matches('/').to_owned())
                .filter(|v| !v.is_empty())
        })
        .as_deref()
}

/// True when the request is allowed: safe methods, real Bearer-token requests (no ambient
/// cookie authority to forge; any other `Authorization` header falls back to the cookie and is
/// checked), no `Origin` header, or an `Origin` whose authority is the `Host` the request was
/// sent to (the Vite dev proxy keeps `Host`, so 127.0.0.1:5173 matches itself), the configured
/// listen address, or the optional `allowed` origin (`DESK_ALLOWED_ORIGIN`).
pub fn same_origin(
    headers: &HeaderMap,
    method: &Method,
    listen: &str,
    allowed: Option<&str>,
) -> bool {
    if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return true;
    }
    if crate::extract::bearer(headers).is_some() || !headers.contains_key(COOKIE) {
        return true;
    }
    let Some(origin) = headers.get(ORIGIN) else {
        return true;
    };
    let Some(origin) = origin.to_str().ok().and_then(authority) else {
        return false;
    };
    let host = headers.get(HOST).and_then(|h| h.to_str().ok());
    host.is_some_and(|h| h.eq_ignore_ascii_case(origin))
        || origin.eq_ignore_ascii_case(listen)
        || allowed
            .and_then(authority)
            .is_some_and(|a| a.eq_ignore_ascii_case(origin))
}

pub async fn check(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let listen = state.cfg.listen.to_string();
    if same_origin(
        request.headers(),
        request.method(),
        &listen,
        configured_origin(),
    ) {
        return next.run(request).await;
    }
    let body = ApiError::new(
        ErrorCode::Forbidden,
        "Cross-origin request refused: the Origin is not this app.",
    );
    crate::ApiErrorResponse::from(body).into_response()
}

#[cfg(test)]
mod platform_origin_tests {
    use super::same_origin;
    use axum::http::{HeaderMap, HeaderValue, Method};

    fn h(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut m = HeaderMap::new();
        for (k, v) in pairs {
            m.insert(*k, HeaderValue::from_static(v));
        }
        m
    }

    #[test]
    fn a_cookie_write_must_come_from_its_own_origin() {
        let listen = "127.0.0.1:8080";
        let cookie = ("cookie", "desk_session=x");
        let host = ("host", "127.0.0.1:5173");
        // Same origin (the Vite proxy forwards Host), and no Origin at all.
        assert!(same_origin(
            &h(&[cookie, host, ("origin", "http://127.0.0.1:5173")]),
            &Method::POST,
            listen,
            None
        ));
        assert!(same_origin(
            &h(&[cookie, host]),
            &Method::POST,
            listen,
            None
        ));
        assert!(same_origin(
            &h(&[cookie, host, ("origin", "http://127.0.0.1:8080")]),
            &Method::PUT,
            listen,
            None
        ));
        // A foreign or null origin on a cookie write is refused.
        assert!(!same_origin(
            &h(&[cookie, host, ("origin", "https://evil.example")]),
            &Method::POST,
            listen,
            None
        ));
        assert!(!same_origin(
            &h(&[cookie, host, ("origin", "null")]),
            &Method::DELETE,
            listen,
            None
        ));
        // Reads, bearer requests and cookie-less requests are exempt.
        assert!(same_origin(
            &h(&[cookie, host, ("origin", "https://evil.example")]),
            &Method::GET,
            listen,
            None
        ));
        assert!(same_origin(
            &h(&[
                host,
                ("authorization", "Bearer t"),
                ("origin", "https://evil.example")
            ]),
            &Method::POST,
            listen,
            None
        ));
        assert!(same_origin(
            &h(&[host, ("origin", "https://evil.example")]),
            &Method::POST,
            listen,
            None
        ));
    }

    #[test]
    fn only_a_real_bearer_token_is_exempt() {
        let listen = "127.0.0.1:8080";
        let base = [
            ("cookie", "desk_session=x"),
            ("host", "127.0.0.1:5173"),
            ("origin", "https://evil.example"),
        ];
        let with = |auth: &'static str| {
            let mut pairs = base.to_vec();
            pairs.push(("authorization", auth));
            h(&pairs)
        };
        assert!(same_origin(&with("Bearer t"), &Method::POST, listen, None));
        // Basic or an empty Bearer falls back to the cookie: the foreign origin is refused.
        assert!(!same_origin(
            &with("Basic abc"),
            &Method::POST,
            listen,
            None
        ));
        assert!(!same_origin(&with("Bearer "), &Method::POST, listen, None));
    }

    #[test]
    fn a_configured_origin_is_accepted_behind_a_host_rewriting_proxy() {
        let listen = "127.0.0.1:8080";
        let req = h(&[
            ("cookie", "desk_session=x"),
            ("host", "desk:8080"),
            ("origin", "https://desk.example.com"),
        ]);
        assert!(!same_origin(&req, &Method::POST, listen, None));
        assert!(same_origin(
            &req,
            &Method::POST,
            listen,
            Some("https://desk.example.com")
        ));
        assert!(!same_origin(
            &req,
            &Method::POST,
            listen,
            Some("https://other.example.com")
        ));
    }
}
