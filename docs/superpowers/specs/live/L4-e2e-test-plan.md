# L4: live end-to-end test plan (2026-12-01)

Every venue is a loopback stub; nothing contacts the real Alpaca. The starting point is `market_live_proof` in `tests/acceptance/tests/market_proofs.rs`, which already runs a loopback live trade through storage calls. The fault knobs live in `crates/brokers/tests/support/alpaca.rs` (`drop_streams`, `refuse_next_post`, `lose_next_write`, `throttle_next_write`, `foreign`, `fill`).

## New tests
**`tests/acceptance/tests/live_e2e.rs`** (its own binary, because the flag is on for the process)
- `live_trade_full_lifecycle_via_api`:
  - Steps 1–5 and GO LIVE over HTTP, then an @6 mandate approved by a person, then a Market run, approve with `live_acknowledged`, entry, partial then full fill on the stream, stop placed, T1, T2, flat.
  - Asserts a final receipt, the journal balanced per currency, one journal_transaction per fill, and 0 requests to the paper stub.
- `live_partial_fill_resizes_stop_to_filled_qty`
- `live_target2_cancels_remaining_stop_once`
- `live_receipt_money_is_2dp_half_even`

**`tests/acceptance/tests/live_drills.rs`**
- `live_stream_disconnect_mid_fill_backfills_once`
- `live_broker_reject_releases_reservation_no_journal`
- `live_429_storm_backs_off_and_submits_once`: needs a `throttle_writes: n` knob in the stub.
- `live_worker_killed_between_submit_and_ack_submits_once`
- `live_revoke_mid_position_exits_still_route`
- `live_authority_expired_blocks_entry_keeps_exits`
- `live_venue_key_auth_expired_fails_closed`
- `live_reconciler_drift_opens_break_blocks_new_exposure`
- `live_no_shorting_off_at_sweep_blocks_entries`

**`tests/acceptance/tests/live_negative.rs`** (flag off, its own binary)
- `live_override_refuses_non_loopback_hosts` (evil suffix, private IP, `localhost.evil`, userinfo, the paper host)
- `live_override_refused_without_flag`
- `live_override_refused_for_paper_gateway`
- `live_unlock_refused_without_flag`
- `live_approve_refused_without_flag_no_stub_request`
- `robinhood_live_never_routes_even_with_stub`
- `fixture_version_at5_live_mandate_refused`
- `live_fixture_run_refused_403`

**`services/research-worker/tests/test_no_broker_reach.py`**
- `test_research_env_has_no_broker_secrets`
- `test_research_http_client_refuses_alpaca_and_stub_hosts`

**Browser**
- t1-71 R-12: remove the skip. Review live order shows the draft point; the stub has 0 order POSTs before the acknowledgement and exactly 1 after.
- 81-live-on: unlock succeeds against the stub when `STACK_ALPACA_STUB=1`.

## Harness changes (need user sign-off: live defence layer 4 and Cargo.toml)
**Override variables**
- `DESK_ALPACA_LIVE_BASE_URL`, `DESK_ALPACA_LIVE_STREAM_URL`, and possibly `DESK_ALPACA_LIVE_DATA_URL`.
- They apply in the worker (`services/account-worker/src/lib.rs:261`), the API GO LIVE path (`routes/live_access.rs:205`) and market data.

**Rules for the variables**
- Read only when `DESK_LIVE_TRADING=enabled` and the gateway is `alpaca-live`.
- Hosts must be the IP literals 127.0.0.1 or [::1]. No `localhost`, no userinfo; http/ws only.
- Any other value fails startup, with no fallback to the real host.
- A `LIVE STUB` banner shows in the log and in `/v1/health`.

**Docs:** `apps/docs/content/docs/architecture/account-worker.mdx:41` must be updated.

**The stub**
- A standalone test-only bin in tests/acceptance, never inside deskctl. This needs a Cargo.toml change.
- It writes a port file.
- It serves /v2/account, /configurations, orders and the trade_updates WebSocket.
- It has a control API: `/__stub/fill`, `/__stub/drop`, `/__stub/log`.

**stack.sh, live phase with `STACK_ALPACA_STUB=1`**
- Start the stub and use dummy key files.
- Start a second worker, `--gateway alpaca-live`, with a symbol map.
- `seed_live_mandate` pins @6.
- The off phase never starts the stub.
