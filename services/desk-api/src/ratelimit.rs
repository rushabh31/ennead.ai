//! Owner: task D. Per-tenant rate limiting. `lib.rs` wraps the whole router with `apply`.
use crate::platform::lock;
use crate::{ApiErrorResponse, AppState};
use axum::extract::{Request, State};
use axum::http::header::RETRY_AFTER;
use axum::http::{HeaderValue, Method};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Router;
use domain::digest::sha256_hex;
use domain::error::{ApiError, ErrorCode, RetryClass};
use domain::ids::TenantId;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Requests a tenant may make per minute, reads and writes together: the one tenant-wide ceiling.
///
/// It is split so that background reads can never starve a person's actions (FIX4-RATE): reads (GET, HEAD) draw on
/// `READS_PER_MINUTE`, writes on `WRITES_PER_MINUTE`, and the two add up to the ceiling. The numbers come from the
/// measured client budget (apps/desk-web/src/__tests__/data/request-budget.test.tsx): one idle screen reads at most
/// 40 a minute and a screen with a moving run at most 80, so 240 reads carry two busy tabs plus a walk through every
/// screen with room to spare; a person does not click 60 times a minute. The ceiling itself is unchanged.
pub const PER_MINUTE: u32 = 300;
/// Of the ceiling: what a person's writes (every other method) may use per minute; reads can never take it.
pub const WRITES_PER_MINUTE: u32 = 60;
/// Of the ceiling: what reads may use per minute (also their burst size).
pub const READS_PER_MINUTE: u32 = PER_MINUTE - WRITES_PER_MINUTE;
const _: () = assert!(READS_PER_MINUTE + WRITES_PER_MINUTE == PER_MINUTE);
const TENANT_TTL: Duration = Duration::from_secs(60);
const MAX_CACHED_SESSIONS: usize = 10_000;

/// Token bucket of one budget; it refills its whole size per minute and its size is also the burst.
#[derive(Debug, Clone, Copy)]
struct Lane {
    size: u32,
    tokens: f64,
    at: Instant,
}

impl Lane {
    fn full(size: u32, now: Instant) -> Self {
        Self {
            size,
            tokens: f64::from(size),
            at: now,
        }
    }

    /// Takes one token, or says after how many whole seconds (at least 1) one is available.
    fn take(&mut self, now: Instant) -> Result<(), u64> {
        let per_sec = f64::from(self.size) / 60.0;
        let elapsed = now.saturating_duration_since(self.at).as_secs_f64();
        self.tokens = (self.tokens + elapsed * per_sec).min(f64::from(self.size));
        self.at = now;
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            Ok(())
        } else {
            Err((((1.0 - self.tokens) / per_sec).ceil() as u64).max(1))
        }
    }
}

/// What a request draws on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Read,
    Write,
}

impl Kind {
    fn of(method: &Method) -> Self {
        if matches!(*method, Method::GET | Method::HEAD) {
            Kind::Read
        } else {
            Kind::Write
        }
    }
}

/// The buckets of one tenant: reads and a person's writes have budgets of their own within the ceiling.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Bucket {
    reads: Lane,
    writes: Lane,
}

impl Bucket {
    fn full(now: Instant) -> Self {
        Self {
            reads: Lane::full(READS_PER_MINUTE, now),
            writes: Lane::full(WRITES_PER_MINUTE, now),
        }
    }

    /// Takes one token of the request's budget, or says after how many seconds one is available.
    fn take(&mut self, kind: Kind, now: Instant) -> Result<(), u64> {
        match kind {
            Kind::Read => self.reads.take(now),
            Kind::Write => self.writes.take(now),
        }
    }
}

/// Calls the rate limit never holds back (R5-7), matched on exact method and path shape
/// (`*` is one path segment): only commands that reduce risk (decline, pause, cancel,
/// cancel-working, flatten and its preview, live revoke, withdrawing a strategy approval: V-10,
/// revoking a calibration). Approve and resume add risk and stay limited (lead decision). Each
/// still goes through its own authorisation; only the per-tenant bucket is skipped, so the desk's
/// own polling can never lock a person out of them.
const EXEMPT: [&str; 10] = [
    "/v1/decisions/*/decline",
    "/v1/accounts/*/pause",
    "/v1/accounts/*/orders/cancel-working",
    "/v1/accounts/*/flatten",
    "/v1/accounts/*/flatten/preview",
    "/v1/orders/*/cancel",
    "/v1/mandates/*/pause",
    "/v1/live-access/revoke",
    "/v1/strategy-versions/*/withdraw",
    "/v1/calibrations/*/revoke",
];

fn shape_matches(shape: &str, path: &str) -> bool {
    let (mut a, mut b) = (shape.split('/'), path.split('/'));
    loop {
        match (a.next(), b.next()) {
            (None, None) => return true,
            (Some("*"), Some(seg)) if !seg.is_empty() => {}
            (Some(x), Some(y)) if x == y => {}
            _ => return false,
        }
    }
}

fn reduces_risk(method: &Method, path: &str) -> bool {
    method == Method::POST && EXEMPT.iter().any(|shape| shape_matches(shape, path))
}

/// The tenant of a live session. Authentication itself stays with the handlers.
async fn tenant_of(state: &AppState, token: &str) -> Option<TenantId> {
    let digest = sha256_hex(token.as_bytes());
    let now = Instant::now();
    if let Some((tenant, at)) = lock(&state.platform.tenants).get(&digest) {
        if now.saturating_duration_since(*at) < TENANT_TTL {
            return Some(*tenant);
        }
    }
    let tenant: Uuid = sqlx::query_scalar("SELECT tenant_id FROM desk.resolve_session($1)")
        .bind(&digest)
        .fetch_optional(&state.pool)
        .await
        .ok()
        .flatten()?;
    let tenant = TenantId::from_uuid(tenant);
    let mut cache = lock(&state.platform.tenants);
    if cache.len() >= MAX_CACHED_SESSIONS {
        cache.clear();
    }
    cache.insert(digest, (tenant, now));
    Some(tenant)
}

async fn limit(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    if path.starts_with("/v1/") && !reduces_risk(req.method(), path) {
        if let Some(token) = crate::extract::session_token(req.headers()) {
            let token = token.to_owned();
            if let Some(tenant) = tenant_of(&state, &token).await {
                let now = Instant::now();
                let kind = Kind::of(req.method());
                let taken = lock(&state.platform.buckets)
                    .entry(tenant)
                    .or_insert_with(|| Bucket::full(now))
                    .take(kind, now);
                if let Err(seconds) = taken {
                    return refused(seconds);
                }
            }
        }
    }
    next.run(req).await
}

/// Charges the tenant's write budget from inside a handler. For a route whose path is exempt because one of its
/// uses reduces risk while another adds it: `POST /v1/mandates/{id}/pause` pauses (exempt) and, with
/// `{"paused": false}`, resumes (adds risk, so it is limited like the account resume). The middleware cannot tell the
/// two apart without the body, so the handler calls this for the resume. `Err` is the 429 to return.
// The refusal is a ready HTTP response, as the middleware returns it.
#[allow(clippy::result_large_err)]
pub fn charge_write(state: &AppState, tenant: TenantId) -> Result<(), Response> {
    let now = Instant::now();
    lock(&state.platform.buckets)
        .entry(tenant)
        .or_insert_with(|| Bucket::full(now))
        .take(Kind::Write, now)
        .map_err(refused)
}

/// 429 RATE_LIMITED with Retry-After, for reads and writes alike. The refused request never reached a handler, so
/// sending the same request again (a write with the same idempotency key) after Retry-After is safe.
fn refused(retry_after: u64) -> Response {
    let mut error = ApiError::new(ErrorCode::RateLimited, "Too many requests.");
    error.retry_class = RetryClass::Safe;
    let mut res = ApiErrorResponse::from(error).into_response();
    res.headers_mut()
        .insert(RETRY_AFTER, HeaderValue::from(retry_after));
    res
}

pub fn apply(router: Router, state: &AppState) -> Router {
    router.layer(axum::middleware::from_fn_with_state(state.clone(), limit))
}

#[cfg(test)]
mod platform_tests {
    use super::*;

    #[test]
    fn platform_rate_limit_exempts_exactly_the_risk_reducing_calls() {
        let id = "00000000-0000-4000-8000-000000000001";
        for path in [
            format!("/v1/decisions/{id}/decline"),
            format!("/v1/accounts/{id}/pause"),
            format!("/v1/accounts/{id}/orders/cancel-working"),
            format!("/v1/accounts/{id}/flatten"),
            format!("/v1/accounts/{id}/flatten/preview"),
            format!("/v1/orders/{id}/cancel"),
            format!("/v1/mandates/{id}/pause"),
            "/v1/live-access/revoke".to_string(),
            // V-10: withdrawing a strategy approval only narrows what may go live.
            "/v1/strategy-versions/range-breakout@3/withdraw".to_string(),
            "/v1/strategy-versions/range-breakout%403/withdraw".to_string(),
            // Revoking a calibration only narrows what may go live (openapi: not held back).
            format!("/v1/calibrations/{id}/revoke"),
        ] {
            assert!(reduces_risk(&Method::POST, &path), "{path}");
            // A read of the same path is still limited.
            assert!(!reduces_risk(&Method::GET, &path), "{path}");
        }
        for path in [
            format!("/v1/accounts/{id}/summary"),
            format!("/v1/runs/{id}/snapshot"),
            format!("/v1/accounts/{id}/runs"),
            format!("/v1/accounts/{id}/orders"),
            format!("/v1/model-profiles/{id}/revoke"),
            // Approve and resume add risk: limited like any other call.
            format!("/v1/decisions/{id}/approve"),
            format!("/v1/accounts/{id}/resume"),
            "/v1/live-access/unlock".to_string(),
            // Approving a strategy version widens what may go live.
            "/v1/strategy-versions/range-breakout@3/approve".to_string(),
            "/v1/strategy-versions//withdraw".to_string(),
            // Approving a calibration widens what may go live.
            format!("/v1/calibrations/{id}/approve"),
            "/v1/calibrations//revoke".to_string(),
            format!("/v1/decisions/{id}/approve/extra"),
            "/v1/decisions//approve".to_string(),
            format!("/v1/x/accounts/{id}/pause"),
        ] {
            assert!(!reduces_risk(&Method::POST, &path), "{path}");
        }
    }

    fn retry_after(res: &Response) -> u64 {
        res.headers()
            .get(RETRY_AFTER)
            .expect("Retry-After on every 429")
            .to_str()
            .unwrap()
            .parse()
            .unwrap()
    }

    #[test]
    fn platform_rate_limit_budgets_add_up_to_one_tenant_ceiling() {
        assert_eq!(READS_PER_MINUTE + WRITES_PER_MINUTE, PER_MINUTE);
        assert_eq!(
            (PER_MINUTE, READS_PER_MINUTE, WRITES_PER_MINUTE),
            (300, 240, 60)
        );
    }

    #[test]
    fn platform_rate_limit_reads_cannot_starve_a_persons_writes() {
        let now = Instant::now();
        let mut bucket = Bucket::full(now);
        for _ in 0..READS_PER_MINUTE {
            assert!(bucket.take(Kind::Read, now).is_ok());
        }
        // the reads budget is spent: the next read waits about a quarter of a second, at least 1 s
        assert_eq!(bucket.take(Kind::Read, now), Err(1));
        // a person's writes (approve, resume, save) still have their whole budget
        for _ in 0..WRITES_PER_MINUTE {
            assert!(bucket.take(Kind::Write, now).is_ok());
        }
        assert_eq!(bucket.take(Kind::Write, now), Err(1));
        // and spending the writes leaves reads where they were
        let later = now + Duration::from_secs(1);
        assert!(bucket.take(Kind::Read, later).is_ok());
    }

    #[test]
    fn platform_rate_limit_writes_refill_at_their_own_pace() {
        let now = Instant::now();
        let mut bucket = Bucket::full(now);
        for _ in 0..WRITES_PER_MINUTE {
            bucket.take(Kind::Write, now).unwrap();
        }
        // 60 a minute: one token a second
        assert_eq!(bucket.take(Kind::Write, now), Err(1));
        assert!(bucket
            .take(Kind::Write, now + Duration::from_millis(1_000))
            .is_ok());
        assert_eq!(
            bucket.take(Kind::Write, now + Duration::from_millis(1_000)),
            Err(1)
        );
        // a long idle never grows a budget past its size (the burst)
        let mut idle = Bucket::full(now);
        let much_later = now + Duration::from_secs(3_600);
        for _ in 0..WRITES_PER_MINUTE {
            idle.take(Kind::Write, much_later).unwrap();
        }
        assert!(idle.take(Kind::Write, much_later).is_err());
    }

    #[test]
    fn platform_rate_limit_kind_follows_the_method() {
        assert_eq!(Kind::of(&Method::GET), Kind::Read);
        assert_eq!(Kind::of(&Method::HEAD), Kind::Read);
        for m in [Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
            assert_eq!(Kind::of(&m), Kind::Write, "{m}");
        }
    }

    #[test]
    fn platform_rate_limit_every_refusal_carries_retry_after_and_retry_class_safe() {
        let res = refused(7);
        assert_eq!(res.status(), axum::http::StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(retry_after(&res), 7);
    }

    #[tokio::test]
    async fn platform_rate_limit_refusal_body_says_rate_limited_and_safe() {
        let res = refused(3);
        let bytes = axum::body::to_bytes(res.into_body(), 64 * 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["code"], "RATE_LIMITED");
        assert_eq!(body["retry_class"], "safe");
    }
}
