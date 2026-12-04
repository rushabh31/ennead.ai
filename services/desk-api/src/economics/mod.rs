//! Owner: task G. Economics helpers; tests live under `economics::tests`.
use domain::error::{ApiError, ErrorCode};
use std::str::FromStr;

use crate::error::ApiErrorResponse;

#[cfg(test)]
mod fix_usage;
#[cfg(test)]
mod outcomes;
#[cfg(test)]
mod tests;

/// A path id that does not parse names nothing.
pub(crate) fn path_id<T: FromStr>(raw: &str, what: &str) -> Result<T, ApiErrorResponse> {
    raw.parse()
        .map_err(|_| ApiError::new(ErrorCode::NotFound, format!("{what} not found")).into())
}

/// `?revision=` is an integer of at least 1.
pub(crate) fn revision(raw: Option<&str>) -> Result<Option<i32>, ApiErrorResponse> {
    raw.map(|r| {
        r.parse()
            .ok()
            .filter(|r| *r >= 1)
            .ok_or_else(|| invalid("revision must be a positive integer."))
    })
    .transpose()
}

pub(crate) fn invalid(message: &str) -> ApiErrorResponse {
    ApiError::new(ErrorCode::Validation, message).into()
}
