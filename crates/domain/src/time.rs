//! Clocks and simulated session time (bar i <=> session_start + i minutes).
use chrono::{DateTime, Duration, Utc};

pub trait Clock: Send + Sync {
    fn now(&self) -> DateTime<Utc>;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;
impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct FixedClock(pub DateTime<Utc>);
impl Clock for FixedClock {
    fn now(&self) -> DateTime<Utc> {
        self.0
    }
}

pub fn bar_time(session_start: DateTime<Utc>, bar: u32) -> DateTime<Utc> {
    session_start + Duration::minutes(i64::from(bar))
}

/// Eastern-time label of a fixture bar; the session opens its tape at 10:00 ET (prototype `clockAt`).
pub fn bar_label_et(bar: u32) -> String {
    let minutes = 10 * 60 + bar;
    format!("{:02}:{:02}", minutes / 60 % 24, minutes % 60)
}
