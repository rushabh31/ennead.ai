//! Overnight-paper design 5 (slice N-A, frozen by N-P0): exit rules of an overnight version counted
//! in regular sessions, not minutes. Pure: no IO, no clock; the venue calendar and the dates are
//! parameters.
//!
//! Rules N-A implements (vectors: contracts/test-vectors/overnight-exits.json):
//! - `sessions_held`: the number of calendar sessions `s` with `entry < s <= today`, so the entry
//!   session is 0. Weekends and holidays are absent from the calendar and do not count; a half day
//!   is a session and counts as one.
//! - `time_stop_due`: `policy.time_stop_session = Some(n)` and `sessions_held >= n`. The exit is a
//!   market order in the first minutes after that session's open, the next open after the close of
//!   the Nth session from the entry day, as `calibration::daily` simulates it. An intraday policy
//!   (`None`) is never due here: its time stop is `time_stop_bar`.
//! - `flattens_at_close`: the session-close flatten applies to an intraday policy only.
//!
use chrono::NaiveDate;
use domain::proposal::ExitPolicy;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum OvernightError {
    #[error("the calendar sessions are not strictly ascending")]
    Unordered,
    #[error("the entry date is not a session of the calendar")]
    EntryNotASession,
    #[error("today is before the entry session")]
    BeforeEntry,
    /// `today` is after the last calendar session: the count could be short, so it is refused.
    #[error("the calendar does not cover today")]
    NotCovered,
    #[error("overnight exits are not built (N-P0 stub)")]
    NotBuilt,
}

/// Sessions held at `today` by a position entered in session `entry`. `calendar`: the venue's
/// regular session dates (New York), strictly ascending, covering `entry..=today` (`today` may be
/// a weekend or holiday inside it; past the last date is `NotCovered`).
pub fn sessions_held(
    calendar: &[NaiveDate],
    entry: NaiveDate,
    today: NaiveDate,
) -> Result<u32, OvernightError> {
    if calendar.windows(2).any(|w| w[0] >= w[1]) {
        return Err(OvernightError::Unordered);
    }
    let start = calendar
        .binary_search(&entry)
        .map_err(|_| OvernightError::EntryNotASession)?;
    if today < entry {
        return Err(OvernightError::BeforeEntry);
    }
    // `entry` is in the calendar, so `last` exists.
    if calendar.last().is_some_and(|last| today > *last) {
        return Err(OvernightError::NotCovered);
    }
    let held = calendar[start + 1..].partition_point(|s| *s <= today);
    u32::try_from(held).map_err(|_| OvernightError::NotCovered)
}

/// Whether the session time stop of `policy` is due after `sessions_held` sessions.
pub fn time_stop_due(policy: &ExitPolicy, sessions_held: u32) -> bool {
    policy.time_stop_session.is_some_and(|n| sessions_held >= n)
}

/// Whether the position is sold from the last full bar of the session (`Rule::SessionClose`).
pub fn flattens_at_close(policy: &ExitPolicy) -> bool {
    policy.time_stop_session.is_none()
}
