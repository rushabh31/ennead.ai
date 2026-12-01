# L2: account-worker operations for live trading (2026-12-01)
Alpaca live has never been exercised against the real service. Untested Alpaca behaviour this relies on: duplicate client_order_id rejection, GTC stop honouring, stream replay after reconnect.

## In place
- **Intent before send:** a dispatch_attempt row (in_flight, client_order_id, epoch) and the outbox lease are written in one tx before the venue call (storage/dispatch.rs:817-846). client_order_id is unique per account.
- **Dies between submit and ack:** abandon_in_flight marks it unknown and opens a critical break. The startup sweep looks the order up by client_order_id. A live entry the venue reports as not found is never resent; protective and exit orders are resent.
- **Dies between fill and booking:** the fill cursor never passes an unbooked fill, and source_key UNIQUE stops double booking.
- **Reconcile:** runs every 30 s and on takeover. It compares cash, positions in the desk's instruments, and orphan open orders. A critical break opens after two agreeing readings, and entries are blocked at admission and at send.
- **Revoke or expiry:** cancels working entries; exits still pass the gate.
- **Stale data:** holds entries; exits and wall-clock exits still run.
- **Stops:** placed GTC.

## Gaps
**BLOCKER (user decision): operator flag off while a live position is open.** The repo refuses exits when the flag is off (domain/live.rs:375-378), and the live worker won't start without the flag. The only protection is the resting GTC stop at Alpaca, which is unverified. Non-widening changes:
- Refuse to start any worker without the flag while live exposure exists, and log an error naming the exposure.
- A reconcile check that every open live position has a working GTC protective order, else open a critical `unprotected_position` break.
- Test: `live_position_without_resting_gtc_stop_opens_critical_break`.

**MAJOR**
- M1 Two processes with the same DESK_WORKER_ID fence each other in a loop (lease.rs:76-78). Fix: a per-process nonce, and no reacquire after being fenced. Test: `same_worker_id_second_process_is_busy_not_acquired`.
- M2 A broker outage is invisible: compare_shared swallows read errors (reconcile.rs:140-164). Fix: desk.venue_health (migration 0025); N failures open a critical `venue_unreadable` break. Test: `three_failed_venue_reads_open_critical_break_and_hold_entries`.
- M3 Drift present at the first comparison is absorbed as a baseline offset, and holdings outside the desk's instruments are ignored. Fix: on a live account a non-zero first offset opens a critical break; foreign holdings open a warning break. Test: `live_first_comparison_with_offset_opens_break`.
- M4 The lease can lapse within one pass (32 sends × 10 s against a 30 s lease). Fix: renew inside drain, and send only with ≥ DEADLINE+5 s of lease left. Test: `send_refused_when_lease_remaining_below_deadline`.
- M5 Stream health is masked by the reconcile cursor. Fix: a trade_updates cursor row on every event and on disconnect, and per-stream lag. Test: `dead_stream_reports_lag_despite_fresh_reconcile`.
- M6 No metrics or alerts. Fix: JSON logs and counters; an optional alert webhook (migration 0026 desk.alert_outbox) for critical breaks. Test: `critical_break_enqueues_alert`.

**MINOR**
- m1 A live entry left unknown never escalates. Test: `unknown_live_entry_escalates_after_ttl`.
- m2 Disabling egress also halts stops and exits. Document it.
- m3 WorkerConfig Debug can include the DB password. Test: `worker_config_debug_redacts_database_url`.
