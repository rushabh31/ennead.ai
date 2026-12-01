//! The wire form of `ApiError` (defs.v1.json Error) and the correlation id middleware.
use axum::extract::Request;
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use domain::error::{ApiError, DomainError, ErrorCode};
use storage::StorageError;
use uuid::Uuid;

pub static CORRELATION_HEADER: HeaderName = HeaderName::from_static("x-correlation-id");

tokio::task_local! {
    static CORRELATION: Uuid;
}

/// Correlation id of the current request.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RequestCorrelation(pub Uuid);

/// Takes `X-Correlation-Id` (a UUID) or creates one, exposes it to handlers and error bodies and
/// echoes it on the response.
pub async fn correlation(mut req: Request, next: Next) -> Response {
    let id = req
        .headers()
        .get(&CORRELATION_HEADER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| Uuid::parse_str(v).ok())
        .unwrap_or_else(Uuid::new_v4);
    req.extensions_mut().insert(RequestCorrelation(id));
    let mut res = CORRELATION.scope(id, next.run(req)).await;
    if let Ok(v) = HeaderValue::from_str(&id.to_string()) {
        res.headers_mut().insert(CORRELATION_HEADER.clone(), v);
    }
    res
}

/// `?` works on `ApiError`, `StorageError` and `DomainError`.
#[derive(Debug)]
pub struct ApiErrorResponse(pub ApiError);

pub type ApiResult<T> = Result<T, ApiErrorResponse>;

impl From<ApiError> for ApiErrorResponse {
    fn from(e: ApiError) -> Self {
        Self(e)
    }
}
impl From<StorageError> for ApiErrorResponse {
    fn from(e: StorageError) -> Self {
        Self(e.into())
    }
}
/// A domain error reaching a handler is a rejected input.
impl From<DomainError> for ApiErrorResponse {
    fn from(e: DomainError) -> Self {
        Self(ApiError::new(ErrorCode::Validation, e.to_string()))
    }
}

impl IntoResponse for ApiErrorResponse {
    fn into_response(self) -> Response {
        let id = CORRELATION
            .try_with(|id| *id)
            .unwrap_or_else(|_| Uuid::new_v4());
        let status =
            StatusCode::from_u16(self.0.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let mut body = serde_json::to_value(&self.0).unwrap_or_else(|_| serde_json::json!({}));
        body["correlation_id"] = serde_json::Value::String(id.to_string());
        let mut res = (status, Json(body)).into_response();
        if let Ok(v) = HeaderValue::from_str(&id.to_string()) {
            res.headers_mut().insert(CORRELATION_HEADER.clone(), v);
        }
        res
    }
}
