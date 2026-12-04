//! Owner: task B2. Trading helpers; tests live under `trading::tests`.
use crate::{ApiErrorResponse, ApiResult};
use domain::error::{ApiError, ErrorCode};
use serde::de::DeserializeOwned;
use serde_json::Value;
use storage::clock::ClockAction;

#[cfg(test)]
pub(crate) mod plan_options;
#[cfg(test)]
mod position_agent;
#[cfg(test)]
mod position_commands;
#[cfg(test)]
mod tests;

fn invalid(message: impl Into<String>) -> ApiErrorResponse {
    ApiError::new(ErrorCode::Validation, message).into()
}

/// An optional JSON body: absent means the default.
pub(crate) fn optional_body<T: DeserializeOwned + Default>(body: &[u8]) -> ApiResult<T> {
    if body.is_empty() {
        return Ok(T::default());
    }
    serde_json::from_slice(body).map_err(|e| invalid(e.to_string()))
}

/// The `controlRunClock` request as an action and the number of times to apply it.
pub(crate) fn check_clock_request(body: Value) -> ApiResult<(ClockAction, u32)> {
    let object = body
        .as_object()
        .ok_or_else(|| invalid("The body must be an object."))?;
    if let Some(unknown) = object
        .keys()
        .find(|k| !["action", "speed", "bars"].contains(&k.as_str()))
    {
        return Err(invalid(format!("Unknown field {unknown}.")));
    }
    let bars = match object.get("bars") {
        None => 1,
        Some(v) => v
            .as_u64()
            .filter(|n| (1..=23).contains(n))
            .ok_or_else(|| invalid("bars must be 1 to 23."))? as u32,
    };
    let action: ClockAction = serde_json::from_value(body).map_err(|e| invalid(e.to_string()))?;
    let bars = if action == ClockAction::Advance {
        bars
    } else {
        1
    };
    Ok((action, bars))
}
