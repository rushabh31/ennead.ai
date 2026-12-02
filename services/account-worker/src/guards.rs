//! Live-readiness P3: the guards a live command passes at send, after the live gate's own
//! checks. Each guard is a pure decision over the result of one read (the read itself is made by
//! the caller), so that the decision is table-tested and an unreadable or missing read refuses
//! (fail closed).
//!
//! Entries only (`LiveAction::Entry`): the venue clock must say open, the venue must have been
//! readable lately (`venue_health`), and the symbol must reach the venue under its own name.
//! Exits, stops and cancels never wait for any of these. Every live command, entry or exit,
//! needs lease runway at send ([`ensure_runway`]), which is bought by renewing the lease, never
//! by refusing a stop.
use crate::{obs, WorkerCtx};
use brokers::alpaca::VenueClock;
use chrono::{DateTime, Utc};
use domain::ids::{AccountId, TenantId};
use domain::time::{Clock, SystemClock};
use std::collections::BTreeMap;
use std::time::Duration;
use storage::venue_health::VenueHealth;
use storage::StorageError;

/// The `local:*` status of an entry held back here. The claim is given back and stays queued; this
/// process leaves it alone for a few seconds (`dispatch::LOCAL_RETRY`).
pub(crate) const HELD: &str = "local:live_disabled";

/// Why a live entry is held back at send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Hold {
    /// The venue clock reads closed.
    VenueClosed,
    /// The venue clock could not be read (fail closed).
    ClockUnreadable(String),
    /// `venue_health` counts [`storage::venue_health::UNREADABLE_AFTER`] failed reads in a row.
    VenueUnreadable(String),
    /// `venue_health` could not be read, or the venue was never read (fail closed).
    HealthUnknown(String),
    /// The desk symbol maps to another venue ticker: the live arm routes no entry for it.
    SymbolMapped { desk: String, venue: String },
    /// This worker has no live credentials to read the venue with.
    NoCredentials,
}

impl Hold {
    /// The operator-readable reason (logs and alerts; never key material: the venue text inside
    /// is scrubbed of echoed `APCA-*` header values and bounded to 200 chars, and
    /// [`entry_hold`] has already removed this worker's own key id and secret from it).
    pub(crate) fn reason(&self) -> String {
        let text = match self {
            Hold::VenueClosed => "the venue is closed".into(),
            Hold::ClockUnreadable(why) => format!("the venue clock could not be read: {why}"),
            Hold::VenueUnreadable(why) => format!("the live venue is unreadable: {why}"),
            Hold::HealthUnknown(why) => format!("the live venue health is unknown: {why}"),
            Hold::SymbolMapped { desk, venue } => format!(
                "{desk} maps to {venue} at the venue: no live entry is routed for a renamed symbol"
            ),
            Hold::NoCredentials => "the live worker has no credentials to read the venue".into(),
        };
        storage::venue_health::scrub(&text, &[])
    }

    pub(crate) fn counter(&self) -> obs::Counter {
        match self {
            Hold::VenueClosed | Hold::ClockUnreadable(_) | Hold::NoCredentials => {
                obs::Counter::EntryRefusedVenueClosed
            }
            Hold::VenueUnreadable(_) | Hold::HealthUnknown(_) => {
                obs::Counter::EntryRefusedVenueUnreadable
            }
            Hold::SymbolMapped { .. } => obs::Counter::EntryRefusedSymbolMap,
        }
    }
}

/// Open clock and nothing else passes.
pub(crate) fn judge_clock(clock: Result<VenueClock, String>) -> Result<(), Hold> {
    match clock {
        Ok(c) if c.is_open => Ok(()),
        Ok(_) => Err(Hold::VenueClosed),
        Err(why) => Err(Hold::ClockUnreadable(why)),
    }
}

/// A venue read successfully within `max_age` of `now` (`2 x DESK_RECONCILE_SECS`, LS2-2) and not
/// [`VenueHealth::unreadable`] passes. A missing row (never read), a last good read older than
/// the bound (or none) and an unreadable table refuse. `now` is the caller's wall clock.
pub(crate) fn judge_health(
    state: Result<Option<VenueHealth>, String>,
    now: DateTime<Utc>,
    max_age: Duration,
) -> Result<(), Hold> {
    match state {
        Ok(Some(h)) if h.unreadable() => {
            Err(Hold::VenueUnreadable(h.last_error.unwrap_or_else(|| {
                format!("{} reads failed in a row", h.consecutive_failures)
            })))
        }
        Ok(Some(h)) if !h.fresh(now, max_age) => Err(Hold::VenueUnreadable(format!(
            "the venue was last read successfully {}",
            h.last_ok_at
                .map_or("never".to_owned(), |at| at.to_rfc3339())
        ))),
        Ok(Some(_)) => Ok(()),
        Ok(None) => Err(Hold::HealthUnknown("the venue was never read".into())),
        Err(why) => Err(Hold::HealthUnknown(why)),
    }
}

/// The desk symbols of `map` that reach the venue under another name.
pub(crate) fn non_identity(map: &BTreeMap<String, String>) -> Vec<(String, String)> {
    map.iter()
        .filter(|(desk, venue)| desk != venue)
        .map(|(desk, venue)| (desk.clone(), venue.clone()))
        .collect()
}

/// A symbol with a non-identity entry in `map` is refused.
pub(crate) fn judge_symbol(map: &BTreeMap<String, String>, symbol: &str) -> Result<(), Hold> {
    match map.get(symbol) {
        Some(venue) if venue != symbol => Err(Hold::SymbolMapped {
            desk: symbol.to_owned(),
            venue: venue.clone(),
        }),
        _ => Ok(()),
    }
}

/// Lease time a send needs: its deadline plus [`storage::lease::SEND_MARGIN`].
pub(crate) fn runway_needed() -> Duration {
    crate::dispatch::SEND_DEADLINE + storage::lease::SEND_MARGIN
}

/// Whether `remaining` lease time covers a send.
pub(crate) fn runway_enough(remaining: Duration) -> bool {
    remaining >= runway_needed()
}

/// The break reference of a non-identity symbol on the live book.
pub(crate) fn symbol_break_ref(desk: &str) -> String {
    format!("live_symbol_map:{desk}")
}

/// The first reason a live **entry** of `symbol` is held back, or `None`. Reads `venue_health`
/// and the venue clock (the symbol check is free and first, so a renamed symbol makes no read).
pub(crate) async fn entry_hold(
    ctx: &WorkerCtx,
    tenant: TenantId,
    account: AccountId,
    symbol: &str,
) -> Option<Hold> {
    let Some(alpaca) = ctx.cfg.alpaca.as_ref() else {
        return Some(Hold::NoCredentials);
    };
    if let Err(hold) = judge_symbol(&alpaca.symbol_map, symbol) {
        return Some(hold);
    }
    let secrets = [alpaca.key_id.as_str(), alpaca.secret.as_str()];
    let clean = |why: String| storage::venue_health::scrub(&why, &secrets);
    let health = storage::venue_health::state(&ctx.pool, tenant, account)
        .await
        .map_err(|e| clean(e.to_string()));
    // Wall clock, as `venue_health.last_ok_at` is written (never the sim clock).
    let now = SystemClock.now();
    if let Err(hold) = judge_health(health, now, freshness_bound(ctx)) {
        return Some(scrub_hold(hold, &secrets));
    }
    let clock = match crate::live_config(alpaca) {
        Ok(live) => tokio::time::timeout(crate::PROBE_DEADLINE, brokers::alpaca::read_clock(&live))
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r.map_err(|e| e.to_string())),
        Err(error) => Err(format!("{error:#}")),
    }
    .map_err(clean);
    judge_clock(clock).err()
}

/// A hold with this worker's key id and secret removed from the venue text it carries.
fn scrub_hold(hold: Hold, secrets: &[&str]) -> Hold {
    let clean = |s: String| storage::venue_health::scrub(&s, secrets);
    match hold {
        Hold::ClockUnreadable(s) => Hold::ClockUnreadable(clean(s)),
        Hold::VenueUnreadable(s) => Hold::VenueUnreadable(clean(s)),
        Hold::HealthUnknown(s) => Hold::HealthUnknown(clean(s)),
        other => other,
    }
}

/// The oldest last good venue read an entry accepts: `2 x DESK_RECONCILE_SECS`.
pub(crate) fn freshness_bound(ctx: &WorkerCtx) -> Duration {
    ctx.cfg.reconcile_interval.saturating_mul(2)
}

/// Makes sure the lease of `account` covers a send (deadline plus margin). A short or unreadable
/// remainder is bought back by renewing the lease right now: `Ok(true)` once it covers a send.
/// `Ok(false)` only when the lease could not be renewed for a reason other than a fence (a database
/// that cannot be written): nothing is sent then, and the command waits. `Err(Fenced)` when
/// another writer holds the account. A remainder that cannot be read after the renewal refuses an
/// `entry` (LS2-7, fail closed) and lets an exit through: a stop is never refused by this guard.
pub(crate) async fn ensure_runway(
    ctx: &WorkerCtx,
    tenant: TenantId,
    account: AccountId,
    env: domain::enums::Environment,
    epoch: i64,
    entry: bool,
) -> anyhow::Result<bool> {
    let worker = &ctx.cfg.worker_id;
    match storage::lease::remaining(&ctx.pool, tenant, account, env, epoch, worker).await {
        Ok(left) if runway_enough(left) => return Ok(true),
        Err(StorageError::Fenced) => return Err(StorageError::Fenced.into()),
        // Short, or not readable: renew, then look again.
        Ok(_) | Err(_) => {}
    }
    match crate::lease::renew(&ctx.pool, tenant, account, env, epoch, worker).await {
        Ok(()) => {
            crate::lease::note_renewed(account);
            obs::inc(obs::Counter::LeaseRenewedBeforeSend);
        }
        Err(StorageError::Fenced) => return Err(StorageError::Fenced.into()),
        Err(error) => {
            obs::inc(obs::Counter::LeaseRunwayRefused);
            tracing::error!(%error, %account, "lease not renewed before a send: the command waits");
            return Ok(false);
        }
    }
    // A renewal just gave the full lease; a remainder that still reads short (or not at all)
    // after it is only a refusal when it reads at all.
    runway_after_renewal(
        storage::lease::remaining(&ctx.pool, tenant, account, env, epoch, worker).await,
        entry,
    )
}

/// The runway decision once the lease was just renewed: a remainder that reads short refuses; one
/// that cannot be read at all refuses an `entry` (fail closed) and lets an exit through (LS2-7).
pub(crate) fn runway_after_renewal(
    left: Result<Duration, StorageError>,
    entry: bool,
) -> anyhow::Result<bool> {
    match left {
        Ok(left) => {
            let enough = runway_enough(left);
            if !enough {
                obs::inc(obs::Counter::LeaseRunwayRefused);
            }
            Ok(enough)
        }
        Err(StorageError::Fenced) => Err(StorageError::Fenced.into()),
        Err(_) => {
            if entry {
                obs::inc(obs::Counter::LeaseRunwayRefused);
            }
            Ok(!entry)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use domain::ids::AccountId;

    fn clock(is_open: bool) -> VenueClock {
        let t = Utc.with_ymd_and_hms(2026, 12, 2, 15, 0, 0).unwrap();
        VenueClock {
            timestamp: t,
            is_open,
            next_open: t,
            next_close: t,
        }
    }

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 2, 15, 0, 0).unwrap()
    }

    const BOUND: Duration = Duration::from_secs(60);

    fn health(failures: i32) -> VenueHealth {
        VenueHealth {
            account_id: AccountId::new_v4(),
            consecutive_failures: failures,
            last_ok_at: Some(now() - chrono::Duration::seconds(10)),
            last_error_at: None,
            last_error: (failures > 0).then(|| "timeout".to_string()),
        }
    }

    #[test]
    fn only_an_open_clock_lets_an_entry_through() {
        assert_eq!(judge_clock(Ok(clock(true))), Ok(()));
        assert_eq!(judge_clock(Ok(clock(false))), Err(Hold::VenueClosed));
        assert!(matches!(
            judge_clock(Err("boom".into())),
            Err(Hold::ClockUnreadable(_))
        ));
    }

    #[test]
    fn health_must_be_present_and_below_the_failure_threshold() {
        assert_eq!(judge_health(Ok(Some(health(0))), now(), BOUND), Ok(()));
        assert_eq!(
            judge_health(
                Ok(Some(health(storage::venue_health::UNREADABLE_AFTER - 1))),
                now(),
                BOUND
            ),
            Ok(())
        );
        assert!(matches!(
            judge_health(
                Ok(Some(health(storage::venue_health::UNREADABLE_AFTER))),
                now(),
                BOUND
            ),
            Err(Hold::VenueUnreadable(_))
        ));
        assert!(matches!(
            judge_health(Ok(None), now(), BOUND),
            Err(Hold::HealthUnknown(_))
        ));
        assert!(matches!(
            judge_health(Err("db down".into()), now(), BOUND),
            Err(Hold::HealthUnknown(_))
        ));
    }

    /// LS2-2: a last good read older than 2 x the reconcile interval (or none) refuses an entry.
    #[test]
    fn a_stale_or_absent_good_read_refuses() {
        let mut h = health(0);
        h.last_ok_at = Some(now() - chrono::Duration::seconds(60));
        assert_eq!(judge_health(Ok(Some(h.clone())), now(), BOUND), Ok(()));
        h.last_ok_at = Some(now() - chrono::Duration::seconds(61));
        assert!(matches!(
            judge_health(Ok(Some(h.clone())), now(), BOUND),
            Err(Hold::VenueUnreadable(_))
        ));
        h.last_ok_at = None;
        assert!(matches!(
            judge_health(Ok(Some(h)), now(), BOUND),
            Err(Hold::VenueUnreadable(_))
        ));
    }

    /// LS2-1: a hold's reason is bounded and carries no echoed key header.
    #[test]
    fn a_hold_reason_is_bounded_and_scrubbed() {
        let hold = Hold::ClockUnreadable(format!(
            "401 APCA-API-KEY-ID: PKLIVE999 {}",
            "x".repeat(500)
        ));
        let reason = hold.reason();
        assert!(!reason.contains("PKLIVE999"), "{reason}");
        assert!(reason.chars().count() <= 200, "{}", reason.len());
        let scrubbed = scrub_hold(
            Hold::HealthUnknown("db said SECRET-VALUE".into()),
            &["SECRET-VALUE"],
        );
        assert!(!scrubbed.reason().contains("SECRET-VALUE"));
    }

    #[test]
    fn a_renamed_symbol_is_refused_and_an_identity_entry_is_not() {
        let map: BTreeMap<String, String> = [
            ("SYN:KITE".to_string(), "AAPL".to_string()),
            ("MSFT".to_string(), "MSFT".to_string()),
        ]
        .into();
        assert_eq!(
            judge_symbol(&map, "SYN:KITE"),
            Err(Hold::SymbolMapped {
                desk: "SYN:KITE".into(),
                venue: "AAPL".into()
            })
        );
        assert_eq!(judge_symbol(&map, "MSFT"), Ok(()));
        assert_eq!(judge_symbol(&map, "NVDA"), Ok(()));
        assert_eq!(
            non_identity(&map),
            vec![("SYN:KITE".to_string(), "AAPL".to_string())]
        );
    }

    #[test]
    fn a_send_needs_its_deadline_plus_the_margin_of_lease() {
        let need = runway_needed();
        assert_eq!(need, Duration::from_secs(15));
        assert!(runway_enough(need));
        assert!(!runway_enough(need - Duration::from_millis(1)));
        assert!(runway_enough(Duration::from_secs(30)));
    }

    #[test]
    fn the_lease_lifetime_covers_a_send() {
        // 30 s lease (`storage::lease::LEASE_SECS`) against 10 s deadline plus 5 s margin: a
        // freshly renewed lease always has the runway.
        assert!(runway_enough(Duration::from_secs(30)));
    }

    #[test]
    fn every_hold_names_a_reason_and_a_counter() {
        for hold in [
            Hold::VenueClosed,
            Hold::ClockUnreadable("x".into()),
            Hold::VenueUnreadable("x".into()),
            Hold::HealthUnknown("x".into()),
            Hold::SymbolMapped {
                desk: "A".into(),
                venue: "B".into(),
            },
            Hold::NoCredentials,
        ] {
            assert!(!hold.reason().is_empty());
            let _ = hold.counter();
        }
    }
}
