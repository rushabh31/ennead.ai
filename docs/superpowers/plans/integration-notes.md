# Integration notes (input to Wave 2 task I and the final code review)

Collected from Wave 1 agent reports. Each item must be fixed, verified, or listed as a known limit.

## Task C (brokers, sim) — done, reports 58 tests passing
- `sim::advance_to` processes a bar once; cancel-race fills return on the next call.
- `list_fills`: loop until `next_cursor` is None; omits fee corrections, so a missed one is unrecoverable.
- `FeeCorrection.fee` is additional; confirm ledger agrees.
- Per-run sim cash starts at opening cash; check reconciliation.
- Alpaca mock-only. Unverified: activity-id suffix equals stream `execution_id` (dedupe depends on it). 403 maps to `AuthExpired`, but Alpaca may also use 403 for insufficient buying power.
- Duplicate `client_order_id` is `Unknown`. MCP writes only to loopback. Corporate-action conformance not covered.
- `sim` manifest has an unused `market` dependency.

## Reviews
- Compliance audit: `docs/superpowers/reviews/2026-11-30-compliance-audit.md` (9 fix batches, W0 first).
- Backend safety review: `docs/superpowers/reviews/2026-11-30-backend-review.md`.

## Fix wave W0 results (input to later fix batches)
- DEP done (deskctl 11/11). Lead added `/var/lib/desk/simstate` to `Dockerfile.desk` (not runtime tested). RPY must accept `--provider profile` (compose `up` fails until then) and allow egress for it. Backup format 2; old `evidence/sim` state not migrated.
- BRK done (71 + 15 + 3 tests). VEN/ALP: `fee_corrections: Vec<BrokerFeeCorrection{execution_id,fee,correction_id}>`; Alpaca FEE activities usually have `execution_id: ""` and VEN must not let NotFound abort sync; rebates negative; Alpaca lists all fees on first page, none on stream. Until ALP wires `symbol_map`, Alpaca worker refuses `SYN:` orders. Run invariants-reviewer in W3.

## Task I result — reports workspace 339 passed, acceptance 25 x3, pytest 105, 74/74 OpenAPI ops (not yet re-verified by lead)
Still open, input to the code review:
- Admission always selects the simulator, so Alpaca paper cannot be used end to end (spec gate C).
- No node-result lookup: a paid model call can repeat after a crash (spec 19.4).
- Event payloads lack tool calls, reasoning tokens, evidence details (C-15 UI shows "not reported").
- No pending-usage reconciliation; no revoke or break-disposition endpoint; RunContext/abstain-code/fallback gaps.
- No Alpaca FEE activities; one desk account per Alpaca key; time stop on last bar never fills.
- Fresh install with no work/lease reports worker unhealthy (P to check).
- Spec test 4 later cutoff checked only on the pure reader; test 8 out of scope.
- Contract: `Mandate` and `ModelProfile.published/draft` `allOf` over closed inputs is unsatisfiable.
- Project `verify` skill and invariants-reviewer not run.

## Task B1 (execution, account worker) — done, reports 5 + 28 + 15 tests passing
- **Gap to FIX (spec gate C):** Alpaca trade-update stream is not consumed; fills arrive only via periodic reconcile; venue-side cancel/reject and fee corrections are missed.
- **Gap to FIX:** external executions open a critical break but post no journal (needs a ledger entry point; spec ch.8 requires journalling manual trades).
- A time stop on the last bar cannot fill. Reused sim execution ids stored as `E1@<intent>`. Egress "epoch bumped" read as `writer_epoch > 1` (verify restore safety, spec ch.17 test 10).
- `DESK_SIM_STATE_DIR` must be persisted (packaging). Worker env vars listed in B1 report: DESK_DATABASE_URL/DESK_DB_*, DESK_DB_PASSWORD_FILE, DESK_WORKER_ID, DESK_GATEWAY, DESK_ALPACA_KEY_ID_FILE, DESK_ALPACA_SECRET_FILE.
- Plan says 9 Rust tape events; vector has 7 (test asserts the vector).

## Task D (API platform) — done, reports 11 + 43 tests passing
- Needs migration 0007: grant desk_api SELECT on `_sqlx_migrations`, else health reports the embedded version without verifying the DB.
- SSE: events after a clock-hidden one wait; `getRunSnapshot.last_seq` stops before the first hidden event, so the web client must dedupe replayed seqs (verify in `api/sse.ts`).
- Verify: mandate pause bumps `account.pause_epoch`; rate limit exempts pause/cancel/flatten; worker heartbeat inferred from lease; SSE 410 absent; PATCH without policy keeps current.

## Task B2 (admission, trading API) — done, reports 34 + 11 + 3 tests passing
- **Bug to FIX:** `evaluation_runs_three_variants...` fails: baseline's T1 reserves cash in the shared evaluation account, so other variants abstain "Insufficient capital to reserve $51". Needs per-variant capital or accounts.
- D's `snapshot_includes_the_decision` returned 501 when run (D unfinished at the time); re-run.
- `clippy -D warnings` fails on `crates/domain/src/money.rs:40`.
- Mostly tests written after code.
- Verify: `abstain` ends the clock and accepts Accepted runs whose entry died unfilled; cancel only queues (B1 resolves unsent orders); users cannot cancel protective orders; REQUOTE `current` is a preview under the old decision_id; native-protection refusal only unit-tested.
- `submitProposal` contract says run becomes 'Review ready'/'Accepted'; implementation leaves status to the driver.

## Task F2 (Agent Room, config screens) — done, reports 81 F2 tests, 160 total, typecheck and build ok
- UI deviation to FIX ("exact as is"): Performance chart range is not shared with Desk, unlike the prototype.
- Room layout differs by an offscreen live region; 390 px Lab differs by 7 pixels (delta 1).
- C-15 evidence/tool/cost sections need `payload.evidence`, `payload.tool_calls`, `payload.reasoning_tokens`; `RunSnapshot` does not type them. Verify E sends and the API returns them.
- Stage toasts and automatic receipt fire only while Agent Room is mounted or on return (check against prototype).

## Task F1 (web shell, account screens) — done, reports 74 F1 tests, 151 total at that moment, typecheck and build ok
- Task U must do real visual parity (only markup parity and a smoke at 1440/390 px so far).
- Agent activity card is static (verify against live run data). Unactivated mandates show a "Draft" pill (not in prototype).
- `fresh-install.json#getLatestOpportunities` has no `inputs`, so mock shows "Unavailable" for λ, reserved capital, spread; check the real server returns them.
- Cross-owner dependency: F1 calls `setUi` in F2's `room/uiState`.

## Task E (research worker) — done, reports ruff/mypy clean, 105 passed; never run against the Rust server
- Incident: `ruff format` rewrote read-only `models.py` and `tests/test_models.py`; agent restored them from W0's transcript. Reviewer: verify against `contracts/schemas`.
- Revoked profile: no signal in `reserveUsage`, so PROFILE_REVOKED cannot occur (needed for spec ch.17 test 9).
- `startUsageAttempt` returns old id for a repeated attempt_no; worker uses `(lease_epoch-1)*100+n`.
- No node-result lookup: a crash before checkpoint can repeat a paid call (spec 19.4 requires lookup before calling).
- `appendRoleEvent#occurred_at` conflicts with design C-01.
- `RunContext` lacks exit_policy/expiry (read from session.json); `abstainRun` lacks policy/terms codes (mapped to other codes).
- Fallback routes lack endpoint/type. Pending usage with no reconciliation path leaves receipts provisional.
- Live provider recordings are hand-authored; prices only from `DESK_PRICE_TABLE`.

## Task G (ledger, economics) — done, reports 11 + 18 + 3 tests passing
- B1 must use `storage::ledger::post_fee_correction` (additional fee), move cash, then `settle_receipt`.
- Set run status or close the episode before `settle_receipt`.
- `account_summary` needs a writable transaction; cash mismatch only warns (spec wants a reconciliation break: verify).
- Fixtures are compiled into storage (A's loader is a stub): Docker build needs `fixtures/`.
- Equity points serialize at 6 dp (check UI). Cross-account execution-ID collisions get `@account` journal keys.
- Storage/API tests were written after implementation, not red-first.
- Contract gaps: revoked-profile response in `reserveUsage` not implemented (spec ch.17 test 9 needs it); `receipt.v1` usage cost requires money for pending rows; export trace price type unspecified.

## Task A (research numerics) — done, reports 26 + 15 tests passing, 2 ignored
- Ignored until `submit_proposal` exists: `baseline_run_submits_a_proposal`, `evaluation_runs_three_variants_in_an_isolated_account`.
- T1 sizes via `storage::research::assess`.
- Read APIs must hide `account_kind='evaluation'`; evaluation accounts have no broker_connection.
- **Likely bug:** wide-spread candidates keep fixture "why" text even where it says the spread cleared.
- Judgment calls to review: beyond top_k is `CAPACITY`; size-preview gate failure is 422; strategy lineage hardcoded.
- `internal.v1.yaml#appendRoleEvent`: `lease_epoch` names no job; A maps `node_id` to job kind.
- `strategy` manifest has an unused `features` dependency.

## Fix wave: shared notes for Wave 1+ agents
- Disk is tight: always `export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_BUILD_JOBS=2`, use your batch CARGO_TARGET_DIR, and delete that target dir when your batch is finished. Stop and report if free disk < 5 GB.
- `research_job.run_id` and `trace_event.run_id` are NOT NULL: model checks use a surrogate `check_id`; account-level breaks (no run) go to the activity log, not trace events. Migrations are owned by nobody in W1: report if a schema change is truly needed.
- P0-S: seeded paper account has simulator and `proposed` Alpaca rows, so `gateway_for_account` lets simulator win; ALP/SUP tests must withdraw it. `alpaca_paper_bindings()` includes placeholders.
- P0-C: 11 new operations are unrouted until their batches land (`skeleton.rs` expects 74, contract has 85); web typecheck fails until WEB adds six desk operations.

## Fix wave W1 results (input to W2 and W3)
- USG done (fix_usg 11, economics 18+7, admission_trading 29; reports clippy clean in acceptance form). Two reconcile tests written after code. Open: fallback provider disablement unchecked; role-cap query may add serialization retries; repeated fixture runs share one sim date's 3.00 cap (check W3 replay/lab flows). `clippy --all-targets` failed in tests/fix_sup.rs (duplicated attribute) while SUP was in progress.
- REC done (fix_rec 3, account_core 24, deskctl 13; platform 47 pass / 2 fail at that time). Lead updated admin.rs fresh-install expectation (not yet re-run). `models::session_keys_stay_in_memory` (models.rs:180, probe verified=false) must pass after STU: verify. CONTRACT ISSUE: no `reconcile.statement` event type; statement is an activity row (check UI parity). Gaps: wall-clock statements never fire; simulator statement waits for periodic sweep; unblocking not tested through a T1 call; extra `stream` field in HealthReport.
- STU done (fix_stu 7, platform 9, fix_studio 5). Lead after W1: update models.rs:180 `session_keys_stay_in_memory` (SC-5: verified=false, last_check queued, activity "Provider check queued") and skeleton.rs:54 count (74 -> routed total). 
  MUST FIX before/with RPY: internal.v1 `ModelCheckJob` carries only check_id and no operation gives RPY provider/draft/limit (needs additive contract op + route). SECURITY: updating a provider endpoint keeps the old session key (key could reach a new host) — drop key on endpoint change. `ModelCapabilities` lacks `source`. `profile_pins` omits revoked roles (sent to RRS).
- SUP done (fix_sup 10, account_core 24, storage + account-worker pass). OPEN (assigned to PRT, which may also edit storage/src/dispatch.rs and worker dispatch.rs now DSP is done): `protect` shrinks the stop quantity before the replace is acknowledged, so a fill at the old size is quarantined as `position_mismatch` and left unbooked. Also: oversized working flatten is cancelled not reissued (protected, not flat); `uncovered_quantity` never resolves on closed positions.
- DSP done (fix_dsp 9, storage 160/0, account-worker 26/0). Local refusals wait 5 s via a process static; retry cap applies to entry.ready only.
- One-off sqlx "database already exists" / setup failures seen when agents test concurrently: W3 runs alone, so any such failure there is real.
- RRS done (fix_rrs 6, research 22 + 1 ignored `new_abstain_codes_end_the_run_abstained`). Assigned to CLN: add PolicyRejected/TermsInvalid to ReasonCode in services/desk-api/src/routes/internal_trading.rs and un-ignore that test. A revoked non-required role can leave fewer than 9 context profiles (RPY must tolerate). Contract notes: appendRoleEvent occurred_at text contradicts C-01; startRun PROFILE_REVOKED 409 undocumented.
- Invariants review (stage 1-2 finished batches): no blockers. Sent to REC: disposition must not re-enable entries (spec ch.8), statement dedupe, string-only money in usage.rs. KNOWN, accepted: no upgrade copy from `evidence/sim` to `simstate` and format-1 backups refused (nothing was ever released). MINOR open: comment in 0008 lines 3-7 contradicts its revoke (fix with contracts/db/schema.sql mirror). Contract: no `reconcile.statement` event type.
- P0-C added `getModelCheckJobDetail`; contract now has 86 operations (skeleton.rs stale). STU must keep `detail` workaround for text profile ids (0008 `model_check.profile_id` is uuid).
- VEN done (storage 160/0, account-worker 26/0). Assigned to ALP: tests/acceptance/tests/{alpaca_stream.rs:236,drills.rs:202} must follow SC-2 lease rules (expire/wait for the lease; do not weaken assertions). A restarted worker with a random id waits up to the 30 s lease (compose sets no DESK_WORKER_ID): keep safe behaviour, note it in docs. For W3: clippy --tests fails because b1/support.rs is loaded twice (dispatch.rs:194, supervisor.rs:52); drill t17_09 fails on research 409 PROFILE_REVOKED (check intended behaviour). KNOWN GAP CA-03: unattributed broker fees open a warning break with no journal (spec ch.8 wants journaling).
- RPY done (ruff, mypy, pytest 184; HTTP mocked). W3 must check: ReasonCode POLICY_REJECTED/TERMS_INVALID landed (CLN), else worker leaves run open; DESK_PRICE_TABLE unset in Compose so profile tests refuse unpriced non-Ollama routes; no usage reservation for profile tests; only fixture/OpenRouter usage reconciles; remote custom hosts get no key; a crash before a role event is appended can repay it; some tests written after code.
- WEB done (typecheck, build, 183 tests). MUST FIX before W3: (a) desk-api.v1.yaml EquityHistory.illustrative is `const: true` but CLN sends false (additive contract change, regenerate types) and the UI still labels it "Illustrative"; (b) probeProvider toasts "passed" when the check is only queued; (c) summary.rs ~322 hardcodes the session label. Left for v2: getRunOpportunities unwired. contracts/examples/fresh-install.json may be stale.
- REC follow-up done (fix_rec 7, fix_usg 11, platform 51): disposing a critical break pauses the account; T1 stays blocked until explicit resume. Sent to PRT: resume must require balanced books. KNOWN: `deskctl` has no resume command (API/web only). Only expected failure: skeleton.rs operation count (74 vs 86) -> update once all routes land.
- MND-2 done (fix_mnd2 15; storage suite passed before 15th test). SPEC GAPS (ch.7 "breach latches until authorized reset"): daily reset is automatic at Eastern midnight with no operator reset; drawdown does not latch; latch persists only when a writable caller commits (a rejected T1 check may not persist it); dips between calls missed; without fixture marks (Alpaca) lots are carried at cost. Sent CLN: summary.rs clippy + run-clock time for loss headroom.
- MND-1 done (risk 18+8, fix_mnd1 21, admission_trading 29, account_core 24). OPEN for final fix round:
  1. `journeys admission_latency` fails because default max 10 orders/day: raise it in that test's mandate setup (do not weaken the gate).
  2. `drills t17_02` fails: unknown submission unresolved (probably lease/lookup; unverified) — possible regression.
  3. USABILITY: all fixture runs share one sim day, so per-day caps (10 orders/day, model day budget 3.00) can block repeated demo/replay runs.
  4. Quote age counts from decision time: wall-clock approvals older than 5 s go stale (breaks live-approval flow).
  5. A refused T1 rolls back loss_state's latch write.
  Also: non-KITE participation fails closed; stop_type refused at T1/requote not submit.
- CLN done (fix_cln 18+1 ignored: un-ignore, passes 19/19). Final fix round: replace obsolete sine-curve assertions (storage tests/economics.rs::summary_equity_history_reproduces_the_vector, desk-api economics/tests.rs:71, numeric.json#equity_history) with tests of the real history; EquityHistory.illustrative const true vs real data (CLN kept true; fix contract + UI label); fresh-install.json lacks daily_loss; past equity points don't clamp marks to run clocks.
- PRT done (fix_prt 16, fix_sup 10, account_core 24, account-worker 26, drills 13, alpaca_stream 3). SUP stop-quantity finding fixed. OPEN: written-off venue breaks not rechecked at resume (needs persisted comparisons); fix_cln failed 14 in a full storage run but passes alone (investigate interference); api_surface connection test 409 NO_CREDENTIAL; desk-api equity expects 25884.60 vs 25751.94; contract `stop_type` lacks trailing/bid (needs broker support); MND-1 checks only stop_type, should use execution::protective_stop; flatten-not-reissued and uncovered-on-closed items remain; one earlier flake each in drills/alpaca_stream.
- ALP done (CA-01/02/04/06; fix_alp 3+4, alpaca_stream 3, drills 13 incl. t17_02). OPEN: contract now answers 409 NO_CREDENTIAL: update platform/tests/connections.rs:63 (+ Alpaca capabilities) and tests/acceptance api_surface.rs ~125; desk-api only probes when both DESK_ALPACA_*_FILE are set, and compose gives desk-api neither keys nor egress, so Alpaca connection test always 409 in Docker; symbol map/gateway changes need a restart.

## Final fix round (W2 gate): two parallel agents
- FIX-B (behaviour): owns product code in crates/** (except crates/storage/src/summary.rs), services/account-worker/**, services/desk-api/src/routes/** and src/models.rs, apps/deskctl/**, deploy/**, db/migrations/0008 + contracts/db/schema.sql, new tests named fix_final_b*.
- FIX-T (tests, contracts, UI truthfulness): owns every pre-existing test file in crates/*/tests, services/*/tests, desk-api src/**/tests*, tests/**, contracts/** (except db/), apps/desk-web/**, crates/storage/src/summary.rs, services/research-worker/**.
- FIX-B report (fix_final_b 14; storage+worker+deskctl+desk-api 394/0; acceptance 29/0; clippy clean). REMAINING KNOWN GAPS: drawdown breach does not latch and has no authorized reset (needs DDL + contract operation); daily reset still automatic at midnight; unattributed broker fees not journalled (needs fee date + binding cutoff); seeded mandate still stops after 10 session-day orders; wall-clock quote age now measured to desk acceptance (no live quote to recheck at approval); Alpaca connection status via worker not run in Docker.
- FIX-T done (storage+desk-api+worker 380/0; acceptance 29/0; web 188; pytest 251; contracts ok). CONTRACT CHANGE (breaking): EquityHistory.illustrative boolean. UI parity: Desk/Performance baselines still say "Illustrative history" and show the old curve: deliberate mismatch (plan allows a plot-area mask; the label text change is also deliberate). OPEN: tests/contract/openapi_conformance.py exits 1 (11 operations lack successful responses); fresh-install.json omits mandate policy and opportunity inputs; appendRoleEvent occurred_at text vs C-01; concurrent processes share sqlx test DB names (run suites singly).
- Final invariants review (docs/superpowers/reviews/2026-11-30-final-invariants.md): no blockers; 3 MAJOR open on the Alpaca paper path (worker binds simulator-routed account; held lease ignores binding change; flatten uses current gateway). Fix after VER reports, then re-verify.
- v2 work from another session is appearing in research_worker/autonomy/ and apps/desk-web/v2/ (not part of this build).
- VER (stage 4): workspace 571/0, acceptance 32/0 x3, pytest 251, web 188, contracts + conformance 86/86, full Docker flow pass, Playwright app 65/0 after CA-29 masks (tests/ui-parity/DEVIATIONS.md). FAIL: cargo fmt (crates/storage/tests/fix_usg.rs:374). Baseline replay receipt differs by design (fixture expects full_team). Leftovers after permission denials (do not work around): deploy/.env, deploy/secrets (move aside before next `deskctl init`), target/ver. v2 dirs unverified.

## Gap round (after STATUS.md)
- FEE done (fix_fee 8+3; storage 262/0). Limits: needs date-stamped Alpaca activity ids; opening-day fees only flagged; account fees absent from performance totals and mandate loss limits; fee cancelled after booking not reversed.
- SWITCH built `POST /v1/connections/{id}/activate` + `deskctl connection switch`. TODO after LOSS lands: add `activateConnection` (and any loss-reset op) to apps/desk-web api/client.ts and mocks/desk.ts (typecheck blocker); nothing sets `symbol_map`, so Alpaca still refuses synthetic symbols; clear target/acceptance-responses; storage fix_alp x2 and trading e2e fail while 0008 is half-edited.
- LOSS done; web wiring, latch-after-fill and review fixes done by the lead (STATUS.md has the verified numbers and open gaps). Alpaca routing is one-way after the first Alpaca fill. Final tree: 619/0.
- Docker flow rerun on the final tree from a temporary deploy directory (own compose project, fresh secrets, removed afterwards): all steps passed, 0 panic/ERROR log lines.
- Added `DESK_ALPACA_SYMBOL_MAP` (account worker); 620/0 on the final tree. The 619-test Docker flow, Playwright and amd64 results predate this worker-only change; the desk image was rebuilt. Contract wording for activateConnection waits for /contract-change.
