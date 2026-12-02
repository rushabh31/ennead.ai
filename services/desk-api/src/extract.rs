//! Request extractors: authentication, scopes and protocol headers.
use crate::error::{ApiErrorResponse, RequestCorrelation};
use crate::AppState;
use axum::extract::{FromRequest, FromRequestParts, Request};
use axum::http::header::{AUTHORIZATION, COOKIE};
use axum::http::request::Parts;
use axum::http::HeaderMap;
use domain::digest::sha256_hex;
use domain::error::{ApiError, ErrorCode};
use domain::ids::{TenantId, UserId};
use std::convert::Infallible;
use storage::decisions::PrincipalCtx;
use uuid::Uuid;

pub const SESSION_COOKIE: &str = "desk_session";

fn unauthenticated() -> ApiErrorResponse {
    ApiError::new(ErrorCode::Unauthenticated, "Authentication required.").into()
}

fn invalid(msg: &str) -> ApiErrorResponse {
    ApiError::new(ErrorCode::Validation, msg).into()
}

pub(crate) fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    (scheme.eq_ignore_ascii_case("bearer") && !token.trim().is_empty()).then(|| token.trim())
}

fn session_cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(k, v)| *k == SESSION_COOKIE && !v.is_empty())
        .map(|(_, v)| v)
}

/// The raw session token of a request: bearer header first, then the cookie.
pub fn session_token(headers: &HeaderMap) -> Option<&str> {
    bearer(headers).or_else(|| session_cookie(headers))
}

/// The authenticated user. Tenant and scopes come from the session, never from the request.
#[derive(Debug, Clone)]
pub struct Principal {
    pub tenant: TenantId,
    pub user: UserId,
    pub scopes: Vec<String>,
}

impl Principal {
    pub fn require(&self, scope: &str) -> Result<(), ApiErrorResponse> {
        if self.scopes.iter().any(|s| s == scope) {
            Ok(())
        } else {
            Err(ApiError::new(ErrorCode::Forbidden, format!("Missing scope {scope}.")).into())
        }
    }
    pub fn ctx(&self) -> PrincipalCtx {
        PrincipalCtx {
            tenant: self.tenant,
            user: Some(self.user),
        }
    }
}

impl FromRequestParts<AppState> for Principal {
    type Rejection = ApiErrorResponse;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let token = session_token(&parts.headers).ok_or_else(unauthenticated)?;
        let row: Option<(Uuid, Uuid, Vec<String>)> =
            sqlx::query_as("SELECT tenant_id, user_id, scopes FROM desk.resolve_session($1)")
                .bind(sha256_hex(token.as_bytes()))
                .fetch_optional(&state.pool)
                .await
                .map_err(storage::StorageError::from)?;
        let (tenant, user, scopes) = row.ok_or_else(unauthenticated)?;
        Ok(Principal {
            tenant: TenantId::from_uuid(tenant),
            user: UserId::from_uuid(user),
            scopes,
        })
    }
}

/// Constant-time comparison (over digests, so length does not leak either).
fn token_matches(given: &str, expected: &str) -> bool {
    let (a, b) = (
        sha256_hex(given.as_bytes()),
        sha256_hex(expected.as_bytes()),
    );
    let diff = a
        .bytes()
        .zip(b.bytes())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y));
    !expected.is_empty() && diff == 0
}

/// A service caller without a tenant (the research heartbeat).
#[derive(Debug, Clone, Copy)]
pub struct ServiceAuth;

impl FromRequestParts<AppState> for ServiceAuth {
    type Rejection = ApiErrorResponse;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        match bearer(&parts.headers) {
            Some(t) if token_matches(t, &state.cfg.service_token) => Ok(ServiceAuth),
            _ => Err(unauthenticated()),
        }
    }
}

/// A service caller acting for the tenant named in `X-Desk-Tenant`.
#[derive(Debug, Clone, Copy)]
pub struct ServicePrincipal {
    pub tenant: TenantId,
}

impl FromRequestParts<AppState> for ServicePrincipal {
    type Rejection = ApiErrorResponse;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        ServiceAuth::from_request_parts(parts, state).await?;
        let tenant = parts
            .headers
            .get("x-desk-tenant")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| invalid("X-Desk-Tenant must be a tenant UUID."))?;
        Ok(ServicePrincipal { tenant })
    }
}

/// `Idempotency-Key` (8..=200 characters when present).
#[derive(Debug, Clone)]
pub struct IdempotencyKey(pub Option<String>);

impl IdempotencyKey {
    pub fn required(self) -> Result<String, ApiErrorResponse> {
        self.0
            .ok_or_else(|| invalid("Idempotency-Key header is required."))
    }
}

impl<S: Send + Sync> FromRequestParts<S> for IdempotencyKey {
    type Rejection = ApiErrorResponse;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        let Some(value) = parts.headers.get("idempotency-key") else {
            return Ok(Self(None));
        };
        match value.to_str() {
            Ok(v) if (8..=200).contains(&v.len()) => Ok(Self(Some(v.to_owned()))),
            _ => Err(invalid("Idempotency-Key must be 8 to 200 characters.")),
        }
    }
}

/// `If-Match` carrying a revision: `3`, `"3"` or `W/"3"`.
#[derive(Debug, Clone, Copy)]
pub struct IfMatch(pub Option<i32>);

impl<S: Send + Sync> FromRequestParts<S> for IfMatch {
    type Rejection = ApiErrorResponse;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        let Some(value) = parts.headers.get("if-match") else {
            return Ok(Self(None));
        };
        value
            .to_str()
            .ok()
            .map(|v| v.trim().trim_start_matches("W/").trim_matches('"'))
            .and_then(|v| v.parse().ok())
            .map(|v| Self(Some(v)))
            .ok_or_else(|| invalid("If-Match must be a revision number."))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CorrelationId(pub Uuid);

impl<S: Send + Sync> FromRequestParts<S> for CorrelationId {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(Self(
            parts
                .extensions
                .get::<RequestCorrelation>()
                .map_or_else(Uuid::new_v4, |c| c.0),
        ))
    }
}

/// `Json<T>` whose rejection is the contract's VALIDATION error (422).
#[derive(Debug, Clone, Copy)]
pub struct ApiJson<T>(pub T);

impl<S, T> FromRequest<S> for ApiJson<T>
where
    S: Send + Sync,
    T: serde::de::DeserializeOwned,
{
    type Rejection = ApiErrorResponse;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        match axum::Json::<T>::from_request(req, state).await {
            Ok(axum::Json(v)) => Ok(Self(v)),
            Err(e) => Err(invalid(&e.body_text())),
        }
    }
}
