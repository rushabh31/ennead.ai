# Live trading readiness: consolidated design (2026-12-01)

Source audits: L1 (broker adapter), L2 (worker ops), L3 (creds, deploy, operator), L4 (E2E tests).

## Ground rules
- The four live gates stay as they are and fail closed: operator flag, five steps plus GO LIVE, unexpired authority, Alpaca live connection.
- Nothing here widens a gate. Agents and the research worker can never unlock.
- No test, agent or CI job contacts the real Alpaca service.
- Only the operator-run `deskctl live-check` touches Alpaca live, read-only.
- Every result must keep saying: Alpaca live has never been exercised against the real service. A green stub run proves the wiring, not how Alpaca really behaves.

## User decisions (2026-12-01)
- **D0:** baseline committed on branch `ennead-v8-baseline` (4f763f4).
- **D1:** the stub-port variable exists in **testkit builds only**. Production (`Dockerfile.desk`) never compiles it, and testkit builds identify themselves in health.
- **D2:** Cargo.toml / Cargo.lock edits are allowed for test and dev features and a test-only stub bin.
- **D3: exits-only supervisor with the flag off.** With `DESK_LIVE_TRADING` unset, a live worker still runs to supervise existing live exposure. It routes stops, T1/T2, time stops and flatten. It never routes entries, and unlock and GO LIVE stay refused. This is the user's deliberate, scoped change to gate (a). Everything else stays fail-closed.

## Frozen interfaces (set by the lead before the slices start)
**Migrations**
- 0031_venue_health: desk.venue_health(tenant_id, account_id, consecutive_failures, last_ok_at, last_error_at, last_error), RLS, desk_worker SELECT/INSERT/UPDATE, desk_api SELECT.
- 0032_alert_outbox: desk.alert_outbox(tenant_id, alert_id, account_id, kind, severity, payload, created_at), append-only, RLS.
- 0033_live_baseline: desk.live_baseline(tenant_id, account_id, captured_at, cash, positions jsonb), written at GO LIVE, append-only.

**Break kinds**
- `venue_unreadable` (critical)
- `unprotected_position` (critical, two-readings grace)
- `live_baseline_drift` (critical)
- `foreign_holding` (warning)
- `live_exposure_flag_off` (warning, shown while the flag is off and live exposure exists)

**Health `live` block** (GET /internal and the admin health route; contracts updated by S4)
`{ operator_enabled, mode: "full"|"exits_only"|"off", live_ready, blocked_reason, authority_expires_at, revoked_at, worker_healthy, worker_lease_expires_at, venue_break: {kind, opened_at, detail}|null, live_exposure: bool, build: "release"|"testkit" }`

**Domain**
`crates/domain/src/live.rs` gains `LiveMode::{Full, ExitsOnly, Off}`. Exit intents are allowed in ExitsOnly when there is live exposure; entries only in Full. The gate checks in storage, the API and the worker read this.

## Guard behaviour (entries vs exits)
Every guard blocks new entries and lets stops and exits route, unless a row says otherwise. Each has a test asserting exits still route.

| Guard | Entries | Exits |
|---|---|---|
| venue_unreadable | blocked | route (they fail at the venue if it is really down) |
| unprotected_position | blocked | route; a stop is re-placed if missing |
| lease-remaining check | the send waits | the send waits, up to the next renew |
| fenced worker | none | none until it reacquires (the nonce keeps reacquiring safe) |

`unprotected_position` uses the two-readings grace, because a stop is legitimately absent between a fill and its placement.

## Revisions after review
- **M3:** anchor the baseline to the account read at GO LIVE, not to the first comparison, so a funded account's normal cash isn't a permanent break. Holdings outside the desk's instruments open only a warning break.
- **M1:** keep the per-process nonce, but drop "no reacquire without operator action", because one lease lapse would leave a live position unsupervised.
- **After hours:** refuse new live entries while the market is closed (clock read); exits still route.
- **Webhook sender:** deferred. Keep alert_outbox, the doctor and the UI only, so there is no new egress path.
- **Unowned items:**
  - contracts (health live block, new break kinds): frozen first by the lead
  - exit-vs-stop sequencing: trace positions.rs; S2 owns the fix, S1 the venue test
  - stack.sh / e2e/stack: owned by the other session, so coordinate before S6
  - crates/brokers: task C in ownership.md, so record the reassignment

## Work slices (parallel, file ownership disjoint)
**S1 Broker adapter (crates/brokers)**
- HostPolicy (D1); drop "localhost"; promote MockAlpaca to `src/testkit` behind the feature; add the new knobs.
- Conformance: `run(env)` plus write throttling.
- Log unknown stream events.
- Read `/v2/clock` at submit; refuse new live entries when the market is closed.
- L1 tests, including `alpaca_live_conforms`.

**S2 Storage reconcile and lease (crates/storage, migrations 0031/0032)**
- M1 per-process nonce.
- M2 venue_health and the `venue_unreadable` break.
- M3 the first-offset break on live accounts.
- M4 the lease-remaining check before a send.
- M5 per-stream cursor and lag.
- B1(a) `unprotected_position` break.
- m1 unknown-entry escalation.
- L2 tests.

**S3 Worker and observability (services/account-worker)**
- Exits-only mode (D3): with the flag off and live exposure, the live worker starts in ExitsOnly. It supervises and routes exits only, never entries; with no exposure it exits cleanly.
- Renew the lease inside drain (M4, worker side).
- Stream cursor writes (M5).
- JSON logs and counters; alert_outbox rows only (the webhook sender is deferred).
- Redact WorkerConfig Debug (m3).
- `deskctl worker-health` (with S4).

**S4 Operator surface (desk-api admin/health, apps/deskctl, deploy, docs)**
- Health `live` block and doctor row (L3 B1).
- `deskctl live-check` (L3 B2).
- `deskctl live revoke` (L3 M4), and no unlock command, ever.
- Live worker healthcheck in compose.live.yaml.
- `deskctl breaks` includes the live account.
- The unlock error must not echo credentials.
- `docs/runbooks/live.md`.
- Update account-worker.mdx.

**S5 Web (apps/desk-web)**
- Live book banner for a venue break or a stale worker (L3 B3).
- Health live block in the UI.
- Egress-disabled copy (m2).

**S6 E2E tests (tests/acceptance, stack)**
- live_e2e.rs, live_drills.rs, live_negative.rs; research no-broker-reach pytest.
- stack.sh STACK_ALPACA_STUB phase; t1-71 R-12 unskipped.
- Depends on S1, S3 and S4.

## Order
1. S1–S5 run in parallel (S2 owns migrations 0031+).
2. Then S6.
3. Then an invariants review, a Fable review of the results, and the final report.

## Stop vs exit sequencing (traced, read-only)
- **The desk side is correct.** Each supervisor tick shrinks or cancels the protective stop (`protect` → replace_pending/cancel) before queueing the exit (positions.rs:1260-1275).
- **Dispatch freezes the sell** while any stop is cancel_pending or replace_pending, or while coverage plus exit leaves exceed the shares held (dispatch.rs:265-296; tested in fix_exec1.rs:166-190).
- **Flatten** marks every open order cancel_pending first (orders.rs:872-953).
- **Gap 1, no end-to-end test against a held-qty venue.** MockAlpaca models the hold, but only adapter tests use it, and the simulator doesn't model it. Owner: S6, test `live_target2_and_flatten_after_stop_never_rejected_insufficient_qty` (supervisor + dispatch + MockAlpaca).
- **Gap 2, the 403 "insufficient qty available" reply is unnamed** (it becomes a plain Rejected, alpaca.rs:629-657). Owner: S1, name it (`InsufficientQty`) and log it as an alarm.
