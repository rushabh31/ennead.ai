# Final invariants review (stage 3 and final fix round)

Static diff against the pre-fix-wave snapshot, by the `invariants-reviewer` agent (read-only; saved by the lead). No builds or tests. No blockers; none of the majors can reach the live path.

## MAJOR (open)
1. **Alpaca worker binds an account whose orders go to the simulator.** `services/account-worker/src/lib.rs:222-225`, `crates/storage/src/booking.rs:773`, `0008 alpaca_paper_bindings()`. `serves()` never checks `gateway_for_account == AlpacaPaper`; on a fresh install the seeded `proposed` Alpaca row becomes the binding while the simulator wins routing. With the paper-broker overlay: fixture entries are refused every 5 s holding reserved cash for 24 h, Alpaca history is imported as external activity, and a critical break pauses the account. Fix: require both; refuse to start if the bound account does not route to Alpaca.
2. **A held lease ignores later binding changes.** `lib.rs:245-247` `ensure_account` returns early once the epoch is cached. Fix: re-check `serves()` on renew; release on mismatch.
3. **Flatten uses the current gateway, not the position's.** `crates/storage/src/orders.rs:832,889` (others use `positions.rs insert_reducing`). After a binding switch (SQL only today) flatten sends a market SELL to Alpaca for a simulator position. Fix: take the gateway from the entry intent; refuse binding changes with open positions/orders.

## MINOR
- Quote age for wall-clock runs stops at desk acceptance, not approval (`decisions.rs:631`). No product path creates wall runs today.
- Per-wall-day role cap (`usage.rs:306-375`): simulated and wall spend are separate buckets; simulated paid-provider runs bucket by fixture session date; an unpinned role skips cap and revoked checks (pre-existing).
- `orders_today` excludes the current run's own entries (`decisions.rs:432-458`).
- `alpaca_paper_bindings()` relies on an owner that bypasses RLS (fails closed otherwise).
- `autonomy/turns.py:131,169` (v2 work, not part of this build) sends `x-api-key` to a constructor endpoint with no host check or usage reservation; do not wire in as is.
- Two workers with the same `DESK_WORKER_ID` re-fence each other; the lease `gateway` column is never checked.

## Checked clean
Live lock; no `#[ignore]`; no float money; lock files, vector.css, migrations 0001-0007 unchanged; 0008 RLS/grants; two expiries; Alpaca unknown-write handling; stop replace keeps venue quantity until ack; role cap and lease takeover serialised; fee dedupe; new tests run as app roles.

## Carried known gaps
Drawdown latch and authorised reset; automatic midnight reset; unattributed fees not journalled; 10 orders per session day on fixture runs; `openapi_conformance.py` exit 1; UI parity mismatch on the equity label.
