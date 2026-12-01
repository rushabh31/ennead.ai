# Live trading readiness: consolidated design (2026-12-01)

Source audits: L1 (broker adapter), L2 (worker ops), L3 (creds, deploy, operator), L4 (E2E tests).

## Ground rules
- The four live gates stay as they are and fail closed: operator flag, five steps plus GO LIVE, unexpired authority, Alpaca live connection.
- Nothing here widens a gate. Agents and the research worker can never unlock.
- No test, agent or CI job contacts the real Alpaca service.
- Only the operator-run `deskctl live-check` touches Alpaca live, read-only.
- Every result must keep saying: Alpaca live has never been exercised against the real service. A green stub run proves the wiring, not how Alpaca really behaves.

## Decisions needed from the user
- **D0 Baseline commit.** The whole repo is untracked, so real-money changes would have no diff and no rollback. Commit the current tree on a branch before live work?
- **D1 Where the stub-port variable may exist.** Either way, a runtime variable gives the stub's loopback port (127.0.0.1/[::1] only, flag on, alpaca-live gateway only). It covers the worker, the API GO LIVE path (`routes/live_access.rs:205`) and the data host.
  - **(a) recommended:** the variable exists only in testkit builds. Production (`Dockerfile.desk`) never compiles it. A testkit build shows `build: testkit` in health and in a log banner.
  - **(b):** the variable exists in production builds too, still loopback-only, with a LIVE STUB banner in health.
- **D2 Cargo.toml / Cargo.lock edits.** A brokers `testkit` feature (wiremock optional), dev-dependency features, and a test-only stub bin in tests/acceptance.
- **D3 Flag off while a live position is open.** With the flag off no live worker runs, so nothing supervises the position.
  - **(a) recommended:** keep exits refused. The position rides on its resting GTC stop alone, made visible in the API health block and the doctor ("live exposure with live trading off"). The runbook says to revoke and flatten before turning the flag off.
  - **(b):** an exits-only live supervisor runs with the flag off. Stops, T1/T2 and flatten route; entries never do. This changes gate (a).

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

**S2 Storage reconcile and lease (crates/storage, migrations 0025/0026)**
- M1 per-process nonce.
- M2 venue_health and the `venue_unreadable` break.
- M3 the first-offset break on live accounts.
- M4 the lease-remaining check before a send.
- M5 per-stream cursor and lag.
- B1(a) `unprotected_position` break.
- m1 unknown-entry escalation.
- L2 tests.

**S3 Worker and observability (services/account-worker)**
- Startup refusal while live exposure exists without the flag (D3a).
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
1. S1–S5 run in parallel (S2 owns migrations 0025+).
2. Then S6.
3. Then an invariants review, a Fable review of the results, and the final report.
