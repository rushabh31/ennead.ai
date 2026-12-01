# Backend adversarial review: correctness and safety (2026-11-30)

Scope: `crates/`, `services/`, `db/`, `apps/deskctl`, `deploy/` in the uncommitted tree. Read against
CLAUDE.md, the design (§7, §8, §10, §11), `integration-notes.md`, and spec ch. 8 (order lifecycle) and
the implementation appendix. Review only: no product file was edited and no cargo build was run.
Migrations 0001 to 0006 were applied to a throwaway database (since dropped) to check RLS coverage
and grants. Every finding below was traced in code. Line numbers are from the current tree.

Severity: **H** = money, coverage or isolation can go wrong in a reachable scenario. **M** = the
invariant is weakened, or a reachable state can only be cleared with DB surgery. **L** = hygiene,
determinism or a narrow edge case.

## What held up (no finding)
- Live lock at all four layers: the DB CHECK (`0001:73`), `reserve_entry` (`entry_enabled AND NOT paused AND egress_enabled`), the T1/flatten/mandate `LIVE_DISABLED` checks, and the worker gateway allowlist with fixed Alpaca paper hosts (`account-worker/src/lib.rs:126-162`).
- T1 (`admission.rs`): idempotent replay, lock order, decision expiry on the run clock, intent expiry on the wall clock (`+24h`), mandate-revision and size recompute, critical-break and egress refusal, all inside one SERIALIZABLE transaction with retry.
- T2 claim/recheck/record: the client order id is written before the send, an Unknown outcome is held and frozen, a resend happens only after a lookup on an idempotent venue (`resend_allowed`), and cancel-vs-fill is booked before release (`account-worker/src/dispatch.rs:77-86`).
- T3 exactly-once: inbox digest, `journal_transaction.source_key` UNIQUE, the deferred balance trigger, and a quarantine for oversell and wrong-side fills.
- RLS: every tenant table except `research_job` (by design) and `tenant` has ENABLE and FORCE plus a policy. App roles are NOSUPERUSER NOBYPASSRLS. No DELETE grants on money or audit tables. Append-only tables have no UPDATE.
- Auth: every mutating `/v1` handler checks a scope (directly or through a helper). Service-token comparison runs in constant time, and an empty token rejects all calls. Session cookie is HttpOnly + SameSite=Strict. The setup token is single-use.
- Evidence is quoted as untrusted data (`context.py:46-69`). The internal proposal route cannot override authority. The model provider is the fixture provider, and the research container sits on the internal network only.

---

## Findings

### H1. Reducing orders are never resized when the position shrinks: flatten or exits freeze forever and the position stays unprotected
- **Where:** `crates/storage/src/dispatch.rs:259-290` (`sell_frozen`); `crates/storage/src/orders.rs:792-849` (flatten qty = held at plan time); `crates/storage/src/positions.rs:526-551,568-690` (`exit_rule` uses `held - pending` and goes negative); `positions.rs:1077-1099` (`close_if_flat` leaves live sells).
- **Scenario:** Held 10, protective stop working for 10. The user flattens. The plan cancels the stop and queues a flatten sell for 10. The cancel races a stop trigger: the stop fills 4, then is canceled (sim fault `fill_after_cancel`, or any real venue). Now held = 6. In `claim_tx`, `sell_frozen` computes `exits (10) > held (6)` and returns true, so the flatten is skipped on every pass. `supervise_tx` then gets `pending = 10`, so `desired = max(0, 6-10) = 0`. No stop is placed and `exit_rule(open = -4)` returns None. Result: 6 shares are held with no stop and no working sell, while the UI shows "flatten submitted". The same thing happens to a scale-out or time-stop exit when a stop fill lands during `replace_pending`. When the stop takes the position to 0, `close_if_flat` closes the run but leaves the exit `ready` in the outbox forever.
- **Fix:** In `supervise_tx`, before `protect`, clamp every live `exit`/`flatten` order to `max(0, held - covered_by_other_sells)`. Edit it in place when it is `ready`, cancel it (or replace it, where supported) when it is working, and cancel it when the clamp reaches 0. Then compute `pending` from the clamped values. In `close_if_flat`, cancel every remaining live sell and stop. In `apply_plan`, also refuse (or wait on) entries in `submitting`; today they are skipped by `cancelable_state` and can still fill after the flatten. Add a sim test with `fill_after_cancel` and a flatten.

### H2. The protective-stop retry budget counts local refusals and transient venue errors, so after two the stop is never placed again
- **Where:** `crates/storage/src/positions.rs:22,434-444,470-480`; `crates/storage/src/dispatch.rs:695-705` (recheck "held" is recorded as `outcome='rejected'`); `services/account-worker/src/dispatch.rs:13-37` (`gateway_unavailable` and `no_session` refusals); `crates/brokers/src/alpaca.rs:218-235` (HTTP 429 and 401 on a write become `CommandOutcome::Rejected`).
- **Scenario:** Alpaca paper answers HTTP 429 to two `protective.ready` submits (rate limit 200/min), or egress is toggled while a stop is claimed. Each attempt is stored as `rejected`. `protection_rejections` returns 2 or more, so `protect` returns 0 for every later Place or Replace. The position has no stop for the rest of its life, and the only signal is an `uncovered_quantity` critical break.
- **Fix:** Count only venue business rejections. Batch B sets a `native_status` prefix: `local:` for held, gateway_unavailable and no_session, and `transient:` for throttled, auth_expired and retryable. Batch A excludes those prefixes in `protection_rejections`. For transient outcomes, put the order back to `ready` with a backoff instead of ending it. Keep the outcome value `rejected` (the CHECK in `0004:136` allows only four values), so no migration is needed.

### H3. Shared Alpaca account: fills from other tenants and accounts are booked as external activity on every standard account (tenant leak and ledger corruption)
- **Where:** `crates/storage/src/booking.rs:820-844` (`belongs_to_account`); `services/account-worker/src/booking.rs:67-113`; `services/account-worker/src/reconcile.rs:36-46`; `services/account-worker/src/lib.rs:355-377`.
- **Scenario:** The worker runs `--gateway alpaca-paper` and the database holds two tenants, or one tenant with two standard accounts. `reconcile::venue` calls `sync_shared(tenant, account)` for each account with work. For tenant B, tenant A's desk order is not visible under RLS, so `order_owner` returns None. `belongs_to_account` then returns true because the account is standard and the fill is after `created_at`. `book_execution` writes an `external_activity` journal in tenant B carrying A's symbol, quantity and price, moves B's cash, and opens a critical break that blocks B's entries. Each extra account repeats the booking.
- **Fix:** Bind the broker account to exactly one desk account (through `broker_connection`, unique per key). `sync_shared` and the feed must run only for that bound (tenant, account), and should refuse to start (fail closed) when more than one standard account maps to the key. Integration notes list "one desk account per Alpaca key" only as a limitation. It must be enforced.

### M1. Model budget can be exceeded: a retry under a held or pending reservation is never admitted
- **Where:** `crates/storage/src/usage.rs:327-346` (re-admission only when the reservation is `settled`/`released`), `usage.rs:524-547`.
- **Scenario:** The run cap is $0.50 and the coordinator reserves $0.40. Attempt 1 times out and becomes `finality=pending`, so the reservation goes to `pending_reconciliation`. The design says to retry with a new attempt id, and `start_in` inserts attempt 2 without `admit`. Both attempts later bill $0.40 each. Settled is $0.80, over a $0.50 cap. `adjust_budgets` then silently raises the stored limit.
- **Fix:** In `start_in`, when the reservation already has an attempt in `pending`, `in_flight` or `final`, admit and reserve another `max_cost` (and release it on settle). Alternatively, require a new reservation for every retry. Related known gap: there is no node-result lookup before a paid call (spec 19.4), so a crash repeats a paid call. It is tracked in the integration notes and listed under batch E.

### M2. The research container mounts the account worker's simulator state read-write, under the same uid
- **Where:** `deploy/compose.yaml:78-79,93` (both services mount `evidence`; `DESK_SIM_STATE_DIR=/var/lib/desk/evidence/sim`); both images run as uid 10001 (`Dockerfile.desk:80`, `Dockerfile.research:29`); `crates/brokers/src/simulator.rs:45-58` loads that file.
- **Scenario:** Code execution in the research container (a dependency, or the LangGraph checkpoint code path) rewrites `<run>.json`. On the worker's next start, `SimExchange::load_or_new` loads forged fills and cash, and T3 books them. This breaks "research worker has no broker or cash access".
- **Fix:** Add a separate `simstate` volume mounted only into `account-worker`. Drop `evidence` from `research`, or mount it `:ro` if it really needs it. Update the `deskctl backup` tar list in `apps/deskctl/src/compose.rs:13`.

### M3. Writer-lease takeover is unconditional, and T3, the supervisor and the simulator save are not fenced
- **Where:** `crates/storage/src/lease.rs:12-55` (bumps the epoch even when another worker holds an unexpired lease); `crates/storage/src/booking.rs:381-393` (no epoch check); `crates/storage/src/positions.rs:556-580` (`supervise` has no epoch check); `services/account-worker/src/lib.rs:210-232`, `gateway.rs:41-53` (a fenced worker still advances and saves the sim file).
- **Scenario:** Two workers overlap, for example during a compose recreate or a second replica. B starts and steals the lease. A is only told at its next renew, up to 10 s later. Meanwhile A keeps calling `adapter_for`, which advances and persists the same sim state file B uses, and keeps booking fills and queuing supervisor commands. When A exits and restarts (`restart: unless-stopped`), it steals the lease back. Each takeover runs `abandon_in_flight`, which turns the other worker's in-flight sends into `unknown_submission` critical breaks and freezes entries.
- **Fix:** `acquire` should take over only when `lease_expires_at < clock_timestamp()` or the owner is the same `worker_id`. Otherwise it returns `Busy` and the worker skips the account (no exit). Pass the epoch into `book_execution` and `supervise` and call `lease::check` inside their transactions. In `adapter_for`, call `lease::verify` before `advance_to`.

### M4. Several critical breaks never resolve and have no disposition path, so new exposure is blocked permanently
- **Where:** `crates/storage/src/reconcile.rs:62-66` (auto-resolves only `cash_mismatch` refs `sweep`/`booking`); `reconcile.rs:97-108,283-311` (`sweep:<pos>` and `venue:<run>` breaks are never resolved); `booking.rs:418-441,472-482,530-540`; `positions.rs:857-866`; refusal in `admission.rs:120-124` and `dispatch.rs:235-245`.
- **Scenario:** A missed simulator fee correction (sync omits corrections, `booking.rs` in the worker, lines 115-116) makes `compare_venue` open `cash_mismatch venue:<run>`. Later sweeps balance, but that break stays open. T1 answers 409 PAUSED on every later approval for the account, and mandate-authorised runs abstain. The same happens after any `external_activity`, `uncovered_quantity` or `conflicting_execution` break. The integration notes already record that there is no disposition endpoint.
- **Fix:** In `compare_venue` and `sweep_tx`, resolve `venue:<run>` and `sweep:*` breaks when the comparison is clean. Add an operator `POST /v1/accounts/{a}/breaks/{b}/disposition` (scope `admin:operate`, reason required, append-only audit) that resolves a break. This is a contract change and needs `/contract-change`.

### M5. Errors before the network call are recorded as Unknown, which opens a critical break and freezes the account
- **Where:** `services/account-worker/src/dispatch.rs:35-42,116-130`.
- **Scenario:** After the claim, `clock::run_state`, `gateway::adapter_for` (fixture read, sim open or booking error) or `dispatch::recheck` (a non-retryable DB error) fails. Nothing was sent, but `drain` records `CommandOutcome::Unknown`. That gives intent `submission_unknown`, a critical `unknown_submission` break and blocked entries until a lookup resolves it. On a non-idempotent adapter (Alpaca, `idempotent_client_order_id=false`) a not-found lookup returns `StillUnknown` forever.
- **Fix:** Split `send` into a pre-flight phase and a send phase. A pre-flight error gives back the claim (`finish_attempt('rejected', native_status 'local:preflight')`, reset the state to the pre-claim value and clear the outbox lease). Only an error once `adapter.submit/cancel/replace` has been entered counts as Unknown.

### L1. `advance` clock control skips the decision/approval barrier and the post-restore egress hold
`crates/storage/src/clock.rs:167-186` calls `advance_bar` with no `held()`, `paused` or `egress_enabled` check (compare `advance_if`, `clock.rs:226-271`). It is gated by the `dev:clock` scope (`routes/trading.rs:49-51`). After a restore (egress off), advancing moves the simulated venue, and `adapter_for` books fills that the restore hold was meant to stop. **Fix:** refuse while egress is disabled, and refuse past `DECISION_BAR`/`APPROVAL_BAR` unless the decision allows it.

### L2. Late model charges are stamped with whatever bar the clock has reached, so replays can differ
`crates/storage/src/settlement.rs:595-608` stamps `model_charge` journals and receipt revisions at the run clock's current bar. `usage.rs:551-563` settles finished runs whenever the attempt lands, for example the outcome reviewer after close. At instant pace that bar depends on research-worker latency, so two seed-42 replays can produce different `occurred_at` values. **Fix:** stamp with a deterministic time, such as the close time of the episode or the run, or the attempt's `display.bar`. Check against the replay-equality test.

### L3. `f64` in money output
`crates/storage/src/summary.rs:365-379` builds equity points (USD) with `f64` math and formatting, which violates the Decimal rule even though the series is flagged `illustrative`. **Fix:** compute the movement in `Decimal` (a precomputed table, or `rust_decimal` maths), or move the decoration to the UI.

### L4. Grant hygiene (new migration 0008)
App roles hold INSERT/UPDATE on the global tables `snapshot`, `feature_window` and `tenant`, and the API and worker can read and write the RLS-free `research_job` across tenants (`0006:165-170`). Code only does `INSERT … ON CONFLICT DO NOTHING` on `snapshot`. **Fix:** `REVOKE UPDATE ON desk.snapshot, desk.feature_window, desk.tenant FROM desk_api, desk_worker; REVOKE INSERT ON desk.feature_window, desk.tenant FROM desk_api, desk_worker;` and narrow `research_job` to what the enqueue paths need.

### L5. A provider API key goes to any user-chosen endpoint, plain http included
`services/research-worker/src/research_worker/gateway/providers.py:37-72` resolves the key per provider type and sends it to `profile.endpoint`. `crates/storage/src/providers.rs:193-201` accepts any http(s) host. Anyone with `models:write` (or one bad paste) can point an "OpenAI" provider at another host and receive the mounted key once egress is enabled. **Fix:** send a mounted key only to the type's default host or an allowlist; require https except on loopback.

### L6. The fee-correction dedupe key includes the amount
`crates/storage/src/booking.rs:736` keys corrections as `{intent}:{execution}:{fee}`. Two genuine corrections of the same amount on one execution count as one, so the second is dropped and surfaces only as a cash break. **Fix:** key on the venue's correction or activity id (carry it in `BrokerEvent::FeeCorrection`).

### L7. An Unknown `.ready` outcome on an order that is already working opens a critical break
`crates/storage/src/dispatch.rs:1015-1016`: when a fill arrived first (state `partially_filled`), the venue certainly has the order, yet a critical `unknown_submission` break is opened and entries freeze until the next sweep. **Fix:** skip the break when `broker_order_id` is set or `filled_qty > 0`.

### L8. Mandate pause locks in the opposite order to T1
`crates/storage/src/mandates.rs:534-560` locks the mandate, then updates the account. T1 and dispatch lock the account first. Deadlocks are retried, but under load they cost latency. **Fix:** lock `desk.account` first in `set_paused`.

### L9. FIFO lots are per mandate, positions per run
`crates/storage/src/ledger.rs:59-88` matches exits FIFO over all open lots of the mandate and instrument. If two runs of one mandate hold the same instrument at once, run B's exit consumes run A's lot, and each run's receipt reports the wrong realized P&L. **Verify** whether the `outstanding_order` gate already rules this out. If not, match lots by run (`open_execution_id` belongs to the run's intents).

### Known limits (already in integration notes; not new findings)
- T1 and flatten hardcode `GatewayKind::Simulator` (`admission.rs:268`, `orders.rs:847`). With an `alpaca-paper` worker, every command is refused as `gateway_unavailable`, which H2 then counts against protection.
- There is no node-result lookup before paid model calls, and pending usage has no reconciliation.

---

## Fix batches (disjoint file ownership, one Sonnet agent each)

| Batch | Findings | Owns (only these paths) | Notes |
|---|---|---|---|
| **A: supervision and flatten** | H1, H2 (counting side), M3 (supervise fence) | `crates/storage/src/positions.rs`, `crates/storage/src/orders.rs`, `services/account-worker/src/supervisor.rs` | TDD with sim `fill_after_cancel` and flatten; the `supervise` signature gains `epoch`. Filter `native_status LIKE 'local:%' / 'transient:%'` per the B contract. |
| **B: dispatch outcomes** | H2 (classification), M5, L7 | `crates/storage/src/dispatch.rs`, `services/account-worker/src/dispatch.rs`, `crates/brokers/src/alpaca.rs` | Contract with A: local refusals get `native_status = 'local:<code>'`, transient ones `'transient:<code>'`; outcome stays `rejected`. Transient puts the order back to `ready` with backoff. |
| **C: venue ownership and fencing** | H3, M3 (lease, booking, sim), L6 | `crates/storage/src/lease.rs`, `crates/storage/src/booking.rs`, `services/account-worker/src/{lib.rs,booking.rs,feed.rs,reconcile.rs,gateway.rs,lease.rs}`, `crates/brokers/src/types.rs` (FeeCorrection id) | `book_execution` gains `epoch`; update callers in C's own files only. |
| **D: usage budget** | M1 | `crates/storage/src/usage.rs` | Add a test: a pending attempt plus a retry must hit `BUDGET_EXHAUSTED` when over the cap. |
| **E: research worker** | L5, known node-result lookup | `services/research-worker/src/research_worker/gateway/*`, `.../graph/build.py` | Python; `uv run --frozen pytest`. |
| **F: break disposition** | M4 | `crates/storage/src/reconcile.rs`, `services/desk-api/src/routes/admin.rs`, `services/desk-api/src/platform/**`, `contracts/openapi/*` (via `/contract-change`) | Needs a contract change approval. |
| **G: deployment** | M2 | `deploy/compose.yaml`, `apps/deskctl/src/compose.rs` | Separate `simstate` volume; backup covers it. |
| **H: grants** | L4 | `db/migrations/0008_*.sql` (new) | Use `/new-migration`; run tests as the app roles. |
| **I: low-risk cleanups** | L1, L2, L3, L8, L9 (verify), known gateway selection | `crates/storage/src/{clock.rs,settlement.rs,summary.rs,mandates.rs,ledger.rs,admission.rs}` | L9 investigate first; gateway selection only if spec gate C is in scope. |

Order: A and B together (H1/H2 share the `native_status` contract), then C, D, G in parallel, then F, H, I. Run the invariants-reviewer subagent after A, B and C.
