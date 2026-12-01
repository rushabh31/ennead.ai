//! Domain and API errors (defs.v1.json Error).
use crate::enums::GateCode;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DomainError {
    #[error("decimal: {0}")]
    Decimal(String),
    #[error("currency: {0}")]
    Currency(String),
    #[error("price: {0}")]
    Price(String),
    #[error("quantity: {0}")]
    Quantity(String),
    #[error("invalid: {0}")]
    Invalid(String),
}

crate::string_enum!(ErrorCode {
    Validation => "VALIDATION", Unauthenticated => "UNAUTHENTICATED", Forbidden => "FORBIDDEN",
    NotFound => "NOT_FOUND", Conflict => "CONFLICT", IdempotencyConflict => "IDEMPOTENCY_CONFLICT",
    PreconditionFailed => "PRECONDITION_FAILED", RequoteRequired => "REQUOTE_REQUIRED",
    Expired => "EXPIRED", PolicyRejected => "POLICY_REJECTED", BudgetExhausted => "BUDGET_EXHAUSTED",
    Paused => "PAUSED", Fenced => "FENCED", LiveDisabled => "LIVE_DISABLED",
    UnsupportedCapability => "UNSUPPORTED_CAPABILITY", RateLimited => "RATE_LIMITED",
    Unavailable => "UNAVAILABLE", Internal => "INTERNAL",
    ProfileRevoked => "PROFILE_REVOKED", NoCredential => "NO_CREDENTIAL",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetryClass {
    None,
    Safe,
    AfterReconcile,
    AfterRequote,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Violation {
    pub field: String,
    pub message: String,
}

const NOT_IMPLEMENTED: &str = "not implemented";

/// The API error body minus `correlation_id`, which the HTTP layer adds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[error("{code}: {message}")]
pub struct ApiError {
    pub code: ErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub violations: Vec<Violation>,
    pub retry_class: RetryClass,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate: Option<GateCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<serde_json::Value>,
}

impl ApiError {
    pub fn new(code: ErrorCode, msg: impl Into<String>) -> Self {
        Self {
            code,
            message: msg.into(),
            violations: Vec::new(),
            retry_class: RetryClass::None,
            next_action: None,
            gate: None,
            current: None,
        }
    }
    pub fn policy(gate: GateCode, msg: String) -> Self {
        Self {
            gate: Some(gate),
            ..Self::new(ErrorCode::PolicyRejected, msg)
        }
    }
    /// Stub handlers return this; it maps to HTTP 501.
    pub fn not_implemented() -> Self {
        Self::new(ErrorCode::Internal, NOT_IMPLEMENTED)
    }
    pub fn http_status(&self) -> u16 {
        use ErrorCode::*;
        match self.code {
            Validation | PolicyRejected | UnsupportedCapability => 422,
            Unauthenticated => 401,
            Forbidden | LiveDisabled => 403,
            NotFound => 404,
            Conflict | IdempotencyConflict | RequoteRequired | BudgetExhausted | Fenced
            | Paused | ProfileRevoked | NoCredential => 409,
            PreconditionFailed => 412,
            Expired => 410,
            RateLimited => 429,
            Unavailable => 503,
            Internal if self.message == NOT_IMPLEMENTED => 501,
            Internal => 500,
        }
    }
}
