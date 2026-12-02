//! Live-readiness P3: counters, structured log events and alert rows of the account worker.
//!
//! Counters are process-wide atomics, snapshotted as one JSON object ([`snapshot_json`]) and
//! logged as one structured event by [`log_snapshot`]. The log line format is chosen by the
//! subscriber the binary installs (JSON or text, `apps/deskctl`); this module only emits fields.
//!
//! Alerts are rows of `desk.alert_outbox` (append-only; the doctor and the UI read them, nothing
//! is sent anywhere). Writing one is best effort: a failure is logged and counted, and never
//! fails or delays a pass, a send or an exit. Each alert is edge-triggered by a key (a break id, a
//! command id), so the 50 ms worker loop does not append the same row over and over.
use domain::ids::{AccountId, TenantId};
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use storage::alerts::{self, AlertSeverity, NewAlert};

/// Named counters. The name (`as_str`) is the key of the snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Counter {
    /// A live entry held back because the venue clock said closed or could not be read.
    EntryRefusedVenueClosed,
    /// A live entry held back because the venue could not be read (`venue_health`).
    EntryRefusedVenueUnreadable,
    /// A live entry held back because its symbol maps to another venue ticker.
    EntryRefusedSymbolMap,
    /// The lease was renewed before a send (or inside drain) because too little was left.
    LeaseRenewedBeforeSend,
    /// A send was held because the lease could not be renewed.
    LeaseRunwayRefused,
    /// A failed read of the live venue (account, configuration).
    VenueReadFailed,
    /// An alert row appended.
    AlertWritten,
    /// An alert row that could not be appended.
    AlertFailed,
    /// A live submission whose outcome the venue never confirmed.
    UnknownSubmission,
    /// A trade update event applied from the stream.
    StreamEvent,
}

const ALL: [Counter; 10] = [
    Counter::EntryRefusedVenueClosed,
    Counter::EntryRefusedVenueUnreadable,
    Counter::EntryRefusedSymbolMap,
    Counter::LeaseRenewedBeforeSend,
    Counter::LeaseRunwayRefused,
    Counter::VenueReadFailed,
    Counter::AlertWritten,
    Counter::AlertFailed,
    Counter::UnknownSubmission,
    Counter::StreamEvent,
];

impl Counter {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Counter::EntryRefusedVenueClosed => "entry_refused_venue_closed",
            Counter::EntryRefusedVenueUnreadable => "entry_refused_venue_unreadable",
            Counter::EntryRefusedSymbolMap => "entry_refused_symbol_map",
            Counter::LeaseRenewedBeforeSend => "lease_renewed_before_send",
            Counter::LeaseRunwayRefused => "lease_runway_refused",
            Counter::VenueReadFailed => "venue_read_failed",
            Counter::AlertWritten => "alert_written",
            Counter::AlertFailed => "alert_failed",
            Counter::UnknownSubmission => "unknown_submission",
            Counter::StreamEvent => "stream_event",
        }
    }
    fn index(self) -> usize {
        ALL.iter().position(|c| *c == self).unwrap_or(0)
    }
}

static COUNTS: [AtomicU64; ALL.len()] = [const { AtomicU64::new(0) }; ALL.len()];

pub(crate) fn inc(counter: Counter) {
    COUNTS[counter.index()].fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn get(counter: Counter) -> u64 {
    COUNTS[counter.index()].load(Ordering::Relaxed)
}

/// Every counter by name.
pub(crate) fn snapshot() -> BTreeMap<&'static str, u64> {
    ALL.iter().map(|c| (c.as_str(), get(*c))).collect()
}

/// The snapshot as one JSON object.
pub(crate) fn snapshot_json() -> String {
    serde_json::to_string(&snapshot()).unwrap_or_else(|_| "{}".into())
}

/// One structured event with every counter (target `desk_worker::counters`).
pub(crate) fn log_snapshot() {
    tracing::info!(target: "desk_worker::counters", counters = %snapshot_json(), "worker counters");
}

/// Keys of alerts already raised by this process, so one condition appends one row.
static RAISED: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// True the first time `key` is seen by this process.
pub(crate) fn first_time(key: &str) -> bool {
    let mut raised = RAISED.lock().unwrap_or_else(PoisonError::into_inner);
    raised
        .get_or_insert_with(HashSet::new)
        .insert(key.to_owned())
}

/// Forgets `key`, so that a condition that cleared and came back raises again.
pub(crate) fn forget(key: &str) {
    let mut raised = RAISED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(set) = raised.as_mut() {
        set.remove(key);
    }
}

/// Appends one alert row, once per `key`. Best effort: the error is logged and counted and
/// nothing else happens. The payload is a JSON object and never carries key material.
pub(crate) async fn raise(
    pool: &sqlx::PgPool,
    tenant: TenantId,
    account: AccountId,
    key: &str,
    kind: &'static str,
    severity: AlertSeverity,
    payload: serde_json::Value,
) {
    if !first_time(key) {
        return;
    }
    let alert = NewAlert {
        account_id: account,
        kind,
        severity,
        payload,
    };
    match alerts::append(pool, tenant, &alert).await {
        Ok(alert_id) => {
            inc(Counter::AlertWritten);
            tracing::warn!(target: "desk_worker::alert", %account, kind, severity = severity.as_str(),
                %alert_id, "alert raised");
        }
        Err(error) => {
            // The next occurrence may succeed: the key is not kept.
            forget(key);
            inc(Counter::AlertFailed);
            tracing::error!(target: "desk_worker::alert", %error, %account, kind,
                "alert not written");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_count_and_snapshot_by_name() {
        let before = get(Counter::StreamEvent);
        inc(Counter::StreamEvent);
        inc(Counter::StreamEvent);
        assert_eq!(get(Counter::StreamEvent), before + 2);
        let snap = snapshot();
        assert_eq!(snap.len(), ALL.len());
        assert!(snap["stream_event"] >= before + 2);
        let json: serde_json::Value = serde_json::from_str(&snapshot_json()).unwrap();
        assert!(json["alert_written"].is_u64());
    }

    #[test]
    fn an_alert_key_is_edge_triggered_until_forgotten() {
        let key = "test:edge:unique-key";
        assert!(first_time(key));
        assert!(!first_time(key));
        forget(key);
        assert!(first_time(key));
    }

    #[test]
    fn every_counter_has_its_own_slot_and_name() {
        let names: HashSet<_> = ALL.iter().map(|c| c.as_str()).collect();
        assert_eq!(names.len(), ALL.len());
        let slots: HashSet<_> = ALL.iter().map(|c| c.index()).collect();
        assert_eq!(slots.len(), ALL.len());
    }
}
