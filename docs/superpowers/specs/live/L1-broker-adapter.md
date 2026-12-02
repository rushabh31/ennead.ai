# L1: broker adapter live readiness (2026-12-01)

**Correction:** the live host is not hard-wired. `AlpacaLiveConfig` has `base_url`/`stream_url` and `allow_loopback_for_tests` (alpaca.rs:184-191), and `checked_live_url` accepts loopback when that flag is set. Only `read_account` has ever run against `MockAlpaca` on the live adapter. No live submit, cancel, replace or stream has run, and there is no `alpaca_live_conforms`. Everything here runs on mocks; Alpaca live has never been exercised against the real service.

## Gaps by risk
1. **Override gating (highest).** `allow_loopback_for_tests` / `allow_non_paper_host_for_tests` are public runtime bools, and the worker copies the paper flag into the live one (account-worker lib.rs:412).
   - Replace them with a sealed `HostPolicy { Fixed | Loopback(SocketAddr) }`.
   - `Loopback` can only be built via `#[cfg(any(test, feature = "testkit"))] AlpacaLiveConfig::loopback_for_tests(addr)`, IP literals only; drop "localhost".
   - Put the testkit feature only in [dev-dependencies]: with resolver 2, dev features never reach release builds.
   - **L1 recommends no runtime env var** (lib.rs:232 promises that no variable moves the hosts). This conflicts with L4; see the consolidated design.
2. **Write 429:** `Rejected{Throttled}` is retried by dispatch, but no test covers it (conformance throttles reads only).
3. **Stop vs exit sell:** there is no OCO. Alpaca refuses a sell while an open stop holds the shares. A test must prove the worker shrinks or cancels the stop before the T1/T2/flatten sell (`shrink_oversized_stops`, storage/reconcile.rs:737).
4. **Idempotency:** a duplicate id resolves by lookup, which depends on the assumed 422 text "client_order_id must be unique".
5. **Market hours:** `/v2/clock` is never checked at submit. A day market order sent after hours queues at the venue.
6. **Stream:** unknown events (`done_for_day`, `suspended`, `pending_*`) are dropped silently (alpaca.rs:1284). Log them.
7. **Fractional shares:** qty is i64, so fractional fills are skipped or truncated. Test it.
8. **Account:** `read_account` stamps `Utc::now()`. Fine for an adapter.

## Stub
- Promote the existing `MockAlpaca` (wiremock REST plus a tungstenite trade_updates server) to `crates/brokers/src/testkit/alpaca.rs` behind a `testkit` feature (wiremock becomes an optional dependency).
- Add `live_adapter()`.
- Add the knobs `throttle_next_write`, `reject_next(code,msg)`, `close_hours`, `emit_unhandled`.
- Conformance:
  - `run(env)`: `query()` and endpoint_discovery hard-code Paper today.
  - Add a `write_throttling` scenario.
  - Assert `never_exercised_against_real_service` for live.
- A green stub run proves the wiring, not how Alpaca really behaves.

## Tests
- Gating: `live_override_absent_without_testkit_feature`, `live_loopback_refuses_hostnames_and_non_loopback_ips`, `live_stream_url_follows_the_same_policy`, `worker_live_config_never_loopback_from_env`.
- Conformance: `alpaca_live_conforms`.
- Orders: `live_submit_market_day_and_stop_gtc_bodies`, `live_duplicate_client_order_id_resolves_by_lookup`, `live_write_429_is_rejected_throttled_and_not_resent`, `live_cancel_204_is_pending_until_canceled_update`, `live_replace_follows_replaced_by_chain`, `live_403_buying_power_is_named_rejection`, `target2_exit_after_stop_not_refused_insufficient_qty`, `live_after_hours_market_order_flagged`.
- Stream: `live_partial_fill_stream_then_backfill_dedupes`, `live_auth_expired_stops_stream_reconnects`, `live_unhandled_trade_events_are_logged_not_dropped`.
- Positions: `live_fractional_position_reports_whole_part`.

Ownership: check docs/superpowers/plans/ownership.md (crates/brokers belongs to task C).
