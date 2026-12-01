//! Owner: BE-MARKET. Regular trading hours from the venue calendar, in absolute instants.
//!
//! The calendar gives local exchange times (`"09:30"`). No timezone table is built in: the UTC
//! offset comes from the venue clock (`timestamp` for today, `next_open` for the next session), so
//! only those two days can be resolved. US daylight-saving changes happen on Sundays at 02:00, so
//! one offset holds for a whole trading day.
use crate::bars::Bar;
use crate::source::{CalendarDay, MarketBar, SourceError, VenueClock, BAR_SECONDS};
use chrono::{DateTime, Duration, FixedOffset, NaiveDate, NaiveTime, TimeZone, Utc};
use rust_decimal::prelude::ToPrimitive;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TradingSession {
    pub date: NaiveDate,
    pub open_at: DateTime<Utc>,
    pub close_at: DateTime<Utc>,
}

fn local_time(raw: &str) -> Result<NaiveTime, SourceError> {
    let compact = raw.replace(':', "");
    NaiveTime::parse_from_str(&compact, "%H%M")
        .map_err(|_| SourceError::Schema(format!("calendar time {raw:?}")))
}

/// The session of `day` with the exchange's UTC offset on that day.
pub fn session_at_offset(
    day: &CalendarDay,
    offset: FixedOffset,
) -> Result<TradingSession, SourceError> {
    let at = |t: &str| -> Result<DateTime<Utc>, SourceError> {
        offset
            .from_local_datetime(&day.date.and_time(local_time(t)?))
            .single()
            .map(|d| d.with_timezone(&Utc))
            .ok_or_else(|| SourceError::Schema(format!("calendar {} {t}", day.date)))
    };
    let (open_at, close_at) = (at(&day.open)?, at(&day.close)?);
    if open_at >= close_at {
        return Err(SourceError::Schema(format!(
            "calendar {} closes before it opens",
            day.date
        )));
    }
    Ok(TradingSession {
        date: day.date,
        open_at,
        close_at,
    })
}

/// Resolves the calendar days the venue clock can date: today (offset of `timestamp`) and the
/// next session (offset of `next_open`). Other days are skipped. A resolved session that
/// contradicts the clock's `next_open`/`next_close` is refused.
pub fn sessions_from_venue(
    days: &[CalendarDay],
    clock: &VenueClock,
) -> Result<Vec<TradingSession>, SourceError> {
    let today = clock.timestamp.date_naive();
    let next = clock.next_open.date_naive();
    let mut out = Vec::new();
    for day in days {
        let offset = if day.date == next {
            *clock.next_open.offset()
        } else if day.date == today {
            *clock.timestamp.offset()
        } else {
            continue;
        };
        let s = session_at_offset(day, offset)?;
        let next_open = clock.next_open.with_timezone(&Utc);
        let next_close = clock.next_close.with_timezone(&Utc);
        if day.date == next && !clock.is_open && s.open_at != next_open {
            return Err(SourceError::Schema(format!(
                "calendar opens {} at {}, clock says {next_open}",
                day.date, s.open_at
            )));
        }
        if clock.is_open && day.date == today && s.close_at != next_close {
            return Err(SourceError::Schema(format!(
                "market is open but calendar closes {} at {}, clock says {next_close}",
                day.date, s.close_at
            )));
        }
        out.push(s);
    }
    out.sort_by_key(|s| s.open_at);
    out.dedup();
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SessionState {
    Open {
        session: TradingSession,
    },
    PreOpen {
        session: TradingSession,
    },
    AfterClose {
        session: TradingSession,
    },
    /// No session is known for `now`'s date (holiday, weekend, or calendar not ingested).
    NoSession,
}

impl SessionState {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Open { .. } => "open",
            Self::PreOpen { .. } => "pre_open",
            Self::AfterClose { .. } => "after_close",
            Self::NoSession => "no_session",
        }
    }
}

const AFTER_CLOSE_HOURS: i64 = 12;
const PRE_OPEN_HOURS: i64 = 24;

/// `sessions` need not be sorted. A session covers `[open_at, close_at)`. Outside one: up to 12 h
/// after a close is `AfterClose`, then up to 24 h before an open is `PreOpen`, else `NoSession`.
/// Only `Open` admits a new entry under `HoursPolicy::RegularOnly`.
pub fn session_state(sessions: &[TradingSession], now: DateTime<Utc>) -> SessionState {
    if let Some(s) = sessions
        .iter()
        .find(|s| s.open_at <= now && now < s.close_at)
    {
        return SessionState::Open { session: *s };
    }
    let after = sessions
        .iter()
        .filter(|s| s.close_at <= now && now - s.close_at < Duration::hours(AFTER_CLOSE_HOURS))
        .max_by_key(|s| s.close_at);
    if let Some(s) = after {
        return SessionState::AfterClose { session: *s };
    }
    let before = sessions
        .iter()
        .filter(|s| now < s.open_at && s.open_at - now < Duration::hours(PRE_OPEN_HOURS))
        .min_by_key(|s| s.open_at);
    match before {
        Some(s) => SessionState::PreOpen { session: *s },
        None => SessionState::NoSession,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HoursPolicy {
    /// New entries only while the regular session is open (the default).
    #[default]
    RegularOnly,
    /// Operator-configured: entries outside regular hours are not refused for that reason.
    AllowOutside,
}

pub fn entry_hours_ok(state: &SessionState, policy: HoursPolicy) -> bool {
    matches!(state, SessionState::Open { .. }) || policy == HoursPolicy::AllowOutside
}

/// Ingested one-minute bars as session bars for the feature code: bar index = whole minutes since
/// the session open. Bars before the open, at or after the close, off the minute grid, of another
/// symbol, or not yet closed at `now` are dropped. Volume must be whole shares.
pub fn session_bars(
    bars: &[MarketBar],
    symbol: &str,
    session: &TradingSession,
    now: DateTime<Utc>,
) -> Result<Vec<Bar>, SourceError> {
    let mut out = Vec::new();
    for b in bars.iter().filter(|b| b.symbol == symbol) {
        if b.start < session.open_at || b.start >= session.close_at || !b.is_closed(now) {
            continue;
        }
        let secs = (b.start - session.open_at).num_seconds();
        if secs % BAR_SECONDS != 0 {
            continue;
        }
        if !b.volume.fract().is_zero() {
            return Err(SourceError::Schema(format!(
                "fractional bar volume {} at {}",
                b.volume, b.start
            )));
        }
        let volume = b
            .volume
            .to_i64()
            .ok_or_else(|| SourceError::Schema(format!("bar volume {}", b.volume)))?;
        out.push(Bar {
            bar: u32::try_from(secs / BAR_SECONDS)
                .map_err(|_| SourceError::Schema("bar index".into()))?,
            start: b.start,
            open: b.open,
            high: b.high,
            low: b.low,
            close: b.close,
            volume,
        });
    }
    out.sort_by_key(|b| b.bar);
    out.dedup_by_key(|b| b.bar);
    Ok(out)
}
