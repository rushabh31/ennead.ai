# Live readiness plan (2026-12-01)

Design lead: Fable. Read-only audit of branch `ennead-v8-baseline` at `ba87c7e`. Nothing was built or run for this plan; test counts quoted from `docs/superpowers/STATUS.md` are as reported there, not re-run.

**Alpaca live has never been exercised against the real service, not even a read.** Every "works" below means "works against loopback mocks". Live Target 2 has never run against real Alpaca.

## One-screen summary

**The owner's question:** "are our live trade APIs in place so that a user can use it?"

**Answer: the gate and the trade path are built and mock-proven, but a user cannot place a live entry today, and the path is not yet safe to operate.**

- **What works (mocks only):** the six live-access operations and the five steps with GO LIVE; the four fail-closed gates (DB CHECK, T1 `LIVE_DISABLED`, API 403, worker check at send); strategy approval by a person; a human-approved Market entry routed to a loopback "Alpaca live", partial fill, wash-trade-aware stop, revoke, exits and flatten after revoke; exits-only mode with the flag off. One acceptance test (`market_live_proof`) walks most of this, with a test-only calibration and with GO LIVE done by a storage call, not over HTTP.
- **Blocker 1 (known): no live entry is possible.** Production scoring is `NoCalibration` (`services/desk-api/src/lib.rs:57`), so every Market run abstains with `NO_MODEL_SUPPORT`, and only Market runs may route live. **Decision recorded:** the lead relayed on 2026-12-01 that the owner decided to build a real calibration. Its design is `docs/superpowers/specs/2026-12-01-market-calibration-design.md` (another designer; not present in the tree when this plan was written). This plan does not design it and keeps off its paths.
- **Blocker 2 (found here): GO LIVE succeeds over HTTP only inside a desk-api unit test.** That test gets a 200 through the router against a wiremock host (`services/desk-api/src/routes/live_access.rs`, test `platform_unlock_needs_shorting_off_at_the_live_broker`, about lines 566-685), using a hook that exists only under `#[cfg(test)]` (`:191-216`). The acceptance crate, the built binary and the browser cannot reach a stub: the stub bin is a placeholder that exits 2 (`tests/acceptance/src/bin/alpaca-stub.rs`) and slice S1 (`s1-brokers`) has no commits. So no journey runs GO LIVE and a trade end to end over HTTP.
- **Not safe to operate yet:** no continuous venue-health or alert record, no account baseline at GO LIVE (existing holdings and foreign positions are invisible), the health `live` block omits worker and venue facts, no `live-check` / `live revoke` / `worker-health` operator commands, no worker healthcheck in `deploy/compose.live.yaml`, a non-identity symbol map is accepted on live, and nothing refuses a live entry sent while the venue is closed.
- **Recommendation:** run W0 (contracts and migrations freeze), then P1 to P6 in parallel now. They do not depend on calibration. P7b (the browser journey) and the first real session wait for the calibration build. Keep live calibration activation behind the readiness packages: with a scoring source and `LiveAuthority::Auto`, the desk can place real-money entries with no person approving each one.

## Package table

| Id | Title | Owned paths | Starts | Depends on |
|---|---|---|---|---|
| W0 | Freeze contracts, migrations 0031 to 0033, signatures (single owner, Opus) | `contracts/**`, `db/migrations/0031_*` to `0033_*`, `apps/desk-web/src/api/schema.d.ts`, `crates/domain/src/live.rs`, `docs/superpowers/plans/ownership.md`, every `Cargo.toml` and `Cargo.lock` (testkit features only), signature stub files | now | none |
| P1 | Broker adapter: sealed host policy, testkit mock, clock, named rejections, positions read, identity map on live | `crates/brokers/**` | after W0 | W0 |
| P2 | Storage: venue health, alert outbox, GO LIVE baseline, new breaks, lease-remaining check | `crates/storage/src/{live_access,reconcile,lease,booking,positions}.rs`, new `crates/storage/src/{venue_health,alerts,live_baseline}.rs`, `crates/storage/tests/live_*.rs` | after W0 | W0 |
| P3 | Account worker: venue guards at send, market-closed entry refusal, lease renew in drain, alerts, JSON logs, redaction | `services/account-worker/**` | after W0 | W0 (compiles against P1/P2 signatures frozen in W0) |
| P4 | desk-api operator surface: full health `live` block, testkit-only GO LIVE host, baseline at unlock, credential-free errors | `services/desk-api/src/routes/{admin,live_access}.rs`, `services/desk-api/src/config.rs`, `services/desk-api/src/platform/tests/**` | after W0 | W0 |
| P5 | Operator tooling and deploy: `live-check`, `live revoke`, `worker-health`, doctor rows, compose healthcheck, key scope, runbook | `apps/deskctl/**`, `deploy/compose.live.yaml`, `deploy/env.example`, `docs/runbooks/live.md`, `apps/docs/**/account-worker.mdx`, `scripts/check-release-features.sh` | after W0 | W0 |
| P6 | Web: finish exits-only, venue-break, stale-worker and baseline states | `apps/desk-web/src/**` except `api/schema.d.ts` and `styles/**`; never `e2e/stack/**` | after W0 | W0 |
| P7a | Live journey in process, against the Alpaca live stub | `tests/acceptance/tests/live_{e2e,drills,negative}.rs`, `tests/acceptance/src/**`, `services/research-worker/tests/test_no_broker_reach.py` | after P1 to P4 | P1, P2, P3, P4 |
| P7b | Browser journey against the stub bin (`STACK_ALPACA_STUB=1`), R-12 unskipped | `tests/ui-parity/stack.sh` (stub phase only), `apps/desk-web/e2e/stack/t1-71-live-reject.spec.ts` and `81-live-on.spec.ts` (with session bc's agreement) | **blocked on calibration** | P7a, P5, P6, calibration build |
| R1 | First real session (owner-run checklist, not an agent task) | none | **blocked on calibration and all packages** | everything |

Calibration paths that no package here touches: `crates/calibration/**`, `crates/storage/src/scoring.rs`, `crates/storage/src/calibration.rs`, migrations `0034+`, and the `AppState.scoring` wiring in `services/desk-api/src/lib.rs`.

Rules every package keeps:
1. Flag off behaves exactly as today: exits-only with exposure, off without. Each package adds or keeps a test asserting it.
2. Any missing or unreadable condition is `LIVE_DISABLED`.
3. No test, agent or CI job contacts real Alpaca. Only the operator-run `deskctl live-check` does, with GET requests only.
4. No gate is widened. Agents and the research worker can never unlock, change limits or widen authority. Robinhood live stays refused.
5. Every report says Alpaca live has never been exercised against the real service.

---

## 1. The user journey for a real live trade

Legend: **Mock** = built and covered by tests against loopback mocks. **Partial** = built with a named gap. **Missing** = not built. Nothing is "works for real".

| # | Step | State | Evidence | Gap or blocker |
|---|---|---|---|---|
| 1 | Operator sets `DESK_LIVE_TRADING=enabled` | Mock | Exact value only: `services/desk-api/src/config.rs:68,94`; worker `services/account-worker/src/lib.rs:77-78`; compose passes it to API and workers: `deploy/compose.yaml:63,84`, `deploy/compose.live.yaml:72` | None |
| 2 | Operator installs live key files | Mock | API reads two named files, no default path: `routes/live_access.rs:179-189`; worker: `account-worker/src/lib.rs:283-304`; live key id must differ from paper: `lib.rs:288-291`; unset files mount `/dev/null` and fail closed: `compose.live.yaml:104-107` | Key scope V-14: the API container holds the live **order** keys although it only reads the account (`compose.live.yaml:54-59`). No pre-flight check of the keys before the UI steps (`deskctl live-check` is only named in a message, `apps/deskctl/src/api.rs:793`) |
| 3 | Operator starts the live stack | Partial | `--profile live` worker, hosts fixed: `compose.live.yaml:60-93`; `deskctl worker --gateway alpaca-live`: `apps/deskctl/src/main.rs:35-39` | No healthcheck on `account-worker-live` (the base services have one, `deploy/compose.yaml:34,69`; the overlay has none). `DESK_MODE` stays `paper` (`compose.yaml:15`) |
| 4 | Step 1, broker connection | Mock | `PUT /v1/live-access/broker`: `routes/live_access.rs:36,64`; `storage::live_access::save_broker_idem` `crates/storage/src/live_access.rs:1358`; UI `apps/desk-web/src/screens/admin/Stepper.tsx`, client `src/api/client.ts:514`; stack spec `e2e/stack/81-live-on.spec.ts:32` | The step saves a reference only. Nothing probes the live keys until GO LIVE |
| 5 | Step 2, paper proof | Mock | `paper_proof` `live_access.rs:179-203` | Owner decision still open (STATUS "Known gaps" 2): a fixture run filled by the simulator counts (`live_access.rs:194-197` only restricts Market runs). A Market paper trade cannot exist until calibration lands |
| 6 | Step 3, limits | Mock | `PUT .../limits` `routes/live_access.rs:37,110`; `LiveLimits::validate` `crates/domain/src/live.rs:177`; shared ceiling at T1 `crates/storage/src/admission.rs:517-519`, `limits.rs:776` | None found |
| 7 | Step 4, authority and expiry | Mock | `PUT .../authority` `routes/live_access.rs:38,141`; expiry choices `domain/src/live.rs:57-96` | `LiveAuthority::Auto` exists (`live.rs:26`, checked `live.rs:481`). With a scoring source it permits entries with no person per order. See section 2 |
| 8 | Step 5, type GO LIVE | **Partial: a 2xx over HTTP only in a desk-api unit test** | Handler `routes/live_access.rs:270-335`; reads account, status ACTIVE, USD, `no_shorting`: `:219-265`; re-checks inside the tx `live_access.rs:1805-1972`; UI `Stepper.tsx:113-140`; unit test with a 200 and a replay, about `routes/live_access.rs:566-685` | The API reaches a mock only under `#[cfg(test)]` (`routes/live_access.rs:191-216`), so acceptance tests call `live_access::unlock` directly (`tests/acceptance/tests/market_proofs.rs` about line 800) and the browser spec only proves the refusal (`81-live-on.spec.ts:44`). The reading holds id and cash only (`live_access.rs:154-158`): positions already in the account are not recorded |
| 9 | Live market data and universe | Mock | Live data needs the flag: `account-worker/src/lib.rs:1272-1286`; universe of the live connection needs `live:unlock` and re-locks: `routes/market.rs:135-162` | Real news parsing and halt codes unverified (STATUS) |
| 10 | Approve a strategy version for live | Mock | `check_strategy` `live_access.rs:532-556`; route `POST /v1/strategy-versions/{id}/approve` (`routes/strategy_approval.rs:24-29`); UI `screens/strategies.tsx:51-115` | All 11 Market manifests are `draft` / `unreviewed` (`strategies/market/*/manifest.json`), so a person must approve the exact version. The task list omits this step; the runbook must name it |
| 11 | Live mandate, activated | Mock | Activation needs `check_ready`: `crates/storage/src/mandates.rs:576-592` | Order matters: unlock first, then activate. Not in the runbook |
| 12 | Start a Market run | **Blocked** | `start_market_run` `routes/research.rs:129-152`; regular session only `crates/storage/src/market_runs.rs:369-375`; scoring `market_runs.rs:485` | `NoCalibration` (`services/desk-api/src/lib.rs:42-57`, `crates/storage/src/scoring.rs:36-46`): every run ends `NO_MODEL_SUPPORT` (`market_runs.rs:509-517`) |
| 13 | Proposal | Blocked by 12 | Server-built proposal, `market_proposal.rs` | Same |
| 14 | Approval ("Review live order") | Mock | `live_acknowledged` required, 422 without: `admission.rs:754-783`, `routes/trading.rs:84-132`; UI `components/ReviewDialog.tsx:126`, `room/decisions.ts:104` | Browser case R-12 skipped (`e2e/stack/t1-71-live-reject.spec.ts:240`) |
| 15 | T1 admission | Mock | Flag `admission.rs:237-239`; `check_entry` `:246-250`; strategy and shared limits `:514-519`; gate `domain/src/live.rs:462-492` | None found |
| 16 | Dispatch to Alpaca live | Mock | Gate read fresh for every command `account-worker/src/dispatch.rs:94-136`; entry refused with flag off `:110-113`; verified venue account `:127-134`; adapter `brokers::AlpacaPaperAdapter::new_live` `crates/brokers/src/alpaca.rs:249-267`; live host only `:343-365` | Loopback allowance is a runtime field, `allow_loopback_for_tests` (`alpaca.rs:206,255`), not sealed to testkit builds (decision D1 not built). No check that the venue is open at send. The 403 "insufficient qty" reply is an unnamed rejection |
| 17 | Fills | Mock | `market_live_proof` books a live partial fill (`market_proofs.rs` about line 987) | A streamed fill the adapter cannot derive waits for the activity sync, up to `DESK_RECONCILE_SECS` (30 s), unprotected meanwhile (STATUS). No real fill on the fixed build yet, even on paper |
| 18 | Protective stop | Mock | No stop while the entry works (wash trade), then full quantity: `market_proofs.rs` about lines 1015-1050; 30 s rule `crates/storage/src/positions.rs:28,1749` | For up to 30 s a part-filled live position has no stop at the venue. On live this is real money; there is no alert, only a break |
| 19 | Exits (T1, T2, time stop, flatten) | Mock | Exits need only a live account and a mode other than Off: `domain/src/live.rs:468-476`; bounded in exits-only `live.rs:311-327`; flatten after revoke `market_proofs.rs` about lines 1065-1100 | No test of Target 2 and flatten against a held-quantity venue through supervisor and dispatch (design "Gap 1"). Target 2 is proven only in storage tests |
| 20 | Booking | Mock, thin on live | Exactly-once `journal_transaction.source_key` | `market_live_proof` asserts the fill is booked and the position closes; it does **not** assert a balanced live journal or one journal row per live fill |
| 21 | Receipt | **Untested on live** | Paper receipts are covered | No test asserts a final live receipt with 2 dp half-even money. No FEE activity has ever been observed (Alpaca paper charges none), so live fee booking is unproven even in shape |
| 22 | Revoke | Mock | `POST /v1/live-access/revoke` `routes/live_access.rs:40,342`; entries withdrawn; exits continue; `95-revoke.spec.ts:26` | No operator-side revoke (`deskctl live revoke`) for when the UI is down |
| 23 | Expiry | Mock | `expire_if_due` `live_access.rs:1079`; worker sweep `account-worker/src/supervisor.rs:71`; `live_ready` `domain/src/live.rs:443` | None found |
| 24 | Exits-only (flag off) | Mock on the server, partial in the UI | `LiveMode::resolve` `live.rs:277-283`; worker start `account-worker/src/lib.rs:1570-1590,1694-1701`; shutdown cancels entries `lib.rs:1807`; UI notices `shell/Nav.tsx:244-255`, `screens/golive.tsx:15` | Health omits `worker_healthy`, `venue_break`, `build` (`routes/admin.rs:159-168`), so the stale-worker and venue-break notices can never show. Branch `s5-web` (a67a44f) is not merged as a commit; the tree differs from it in four files |

**Reading of the table:** steps 1 to 11 and 14 to 24 exist. Step 12 stops everything for entries. Step 8 has never been proven over HTTP. Steps 20 and 21 are the least tested on live.

## 2. The calibration blocker and the owner's decision

**Fact.** `AppState::new` sets `scoring: Arc::new(storage::scoring::NoCalibration)` (`services/desk-api/src/lib.rs:57`). `NoCalibration::calibration` returns `None` (`scoring.rs:43-45`), `score_pair` then skips with `NoModelSupport` (`crates/strategy/src/rank.rs:55-63`), and the run abstains (`market_runs.rs:509-517`). The live gate refuses fixture runs (`domain/src/live.rs:484-486`) and `check_strategy` refuses fixture-only versions (`live_access.rs:543`). Together: no live entry can ever be placed.

**Decision (made).** The lead relayed on 2026-12-01 that the owner chose to build a real calibration so Market runs and the autonomous crew can trade live. The design is in `docs/superpowers/specs/2026-12-01-market-calibration-design.md` (migration 0034+, `crates/calibration`, a `StoredCalibration` scoring source). I did not see the owner's message, and the file did not exist when I wrote this; the owner should confirm the decision in `CLAUDE.md` as earlier live decisions were. This plan does not design the calibration.

**The options, for the record.**

| Option | Risk | Effort | Effect on invariants | Fit with the spec |
|---|---|---|---|---|
| A. Calibration fitted from historical Alpaca bars per strategy version, method documented (chosen) | Overfit or thin samples produce a positive lower bound that is not real; real money then follows it | High: data pull, walk-forward fit, storage, review | Gate (a) to (d) unchanged. Changes the rule in `scoring.rs:5-9` ("production never loads one") and `lib.rs:42-44` | Matches spec lines 116 and 161 if out-of-sample, with sample size shown and estimates suppressed when support is thin |
| B. Conservative fixed prior per approved manifest version | The number is invented; the score looks calibrated and is not | Low | Gate unchanged; breaks "no score is ever invented" | Conflicts with line 116 ("suppress probability estimates when calibration support is inadequate") |
| C. Operator-approved manual score per run | A person types the edge; no evidence behind it | Low to medium | Gate unchanged; the score stops being deterministic output | Conflicts with line 116 |
| D. Keep blocked | None to money; the live path stays unusable for entries | None | None | Consistent |

My recommendation matched the decision, with conditions (below). B and C should stay rejected.

**What the decision changes outside live, which the owner should know.**
- **Paper:** once any scoring source returns support, draft Market manifests trade on paper under Automatic execution with nothing else gating them (STATUS, strategy library note). A new paper mandate defaults to Automatic execution.
- **Live, automatic:** with `LiveAuthority::Auto` (`domain/src/live.rs:26,481`) a calibrated Market run places a real-money entry with no person approving that order. This is inside the existing gate (the user chose the authority at step 4 and typed GO LIVE), so it widens nothing, but it is the first unattended real-money path. It still sits against the open question in STATUS about a model's text advancing a trade.
- **Paper proof:** a Market paper trade on Alpaca paper becomes possible, which makes the open paper-proof question (fixture proof accepted) decidable.

**Requirements this plan places on the calibration design** (interfaces only):
1. A calibration row is stored, versioned and immutable once used; the run snapshot records its id, as-of date and sample size.
2. Rows are written only by a person of the tenant or the operator. Never through `/internal/v1`, never by an agent or the research worker.
3. Never built from fixture numbers (`scoring.rs:7`).
4. A missing, expired or unreadable row yields `None`, which is `NO_MODEL_SUPPORT`. This is the fail-closed direction.
5. It adds no path around `check_entry`, `check_strategy` or the worker's check at send.
6. A live entry should not be scored from a calibration until W0 to P5 have landed. I suggest the calibration design carry a per-environment activation that a person sets, so paper can prove it first. That is the owner's call.

## 3. Everything else missing, ranked by risk

**Critical (real money can be lost or left unsupervised)**

1. **No account baseline at GO LIVE.** `BrokerReading` carries id and cash only (`live_access.rs:154-158`). Opening cash is set only for an account that never held anything (`live_access.rs` about line 1920). Positions and orders already in a funded account are not recorded, and a position outside the desk's instruments is invisible. Design M3 (`live_baseline`, breaks `live_baseline_drift` and `foreign_holding`) is not built. Owner: W0, P1, P2, P4.
2. **Venue health is judged only at lease time and at the sweep.** What exists: the worker reads the live account and its configuration before taking the lease and in its sweep, refuses a mismatched account, and serves an exposed account behind a critical break when the venue is not ACTIVE, unreadable or allows shorts (`account-worker/src/lib.rs:451-500,589,660`; `storage::booking::open_venue_break` `booking.rs:1637`, stored as kind `external_activity` with reference `live_venue:alpaca_live`). What is missing: a running failure counter (`venue_health`), the named kinds `venue_unreadable` and `unprotected_position`, a check at each send, and any alert. P2 and P3 extend the existing mechanism; they do not replace it. The break-kind CHECK lives in frozen `db/migrations/0005_books_reconciliation.sql:147`, so new kinds need an `ALTER` in 0031. Owner: W0, P2, P3.
3. **Unprotected shares on a part-filled live entry.** Up to 30 s by design (`positions.rs:28`), longer if the worker is killed (`docs/runbooks/live.md`). There is no alert, only an `uncovered_quantity` break after the fact. Owner: P2 (`unprotected_position`, two-readings grace), P3 (alert row), P6 (banner).
4. **Kill switch semantics.** With exits-only the flag is not a kill switch (decision D3). The only hard stop is stopping the live worker, which leaves a position on its resting stop with nothing supervising it. There is no operator revoke command and no `worker-health`. Owner: P5 and the runbook.
5. **Stale or dead live worker is not visible.** No compose healthcheck; health omits `worker_healthy` and `worker_lease_expires_at` for the live account (`routes/admin.rs:159-168`), so the UI notice at `shell/Nav.tsx:251` never fires. Owner: P4, P5, P6.

**High (wrong orders or wrong books)**

6. **Loopback override is not sealed (hardening).** `allow_loopback_for_tests` is an ordinary field (`alpaca.rs:206`) and `"localhost"` is accepted (`alpaca.rs:354`). No release configuration path sets it today (the worker hard-codes `false`, `account-worker/src/lib.rs:272,300`; the API sets it only under `#[cfg(test)]`), so this is not exploitable now. Decision D1 (testkit builds only, never in `Dockerfile.desk`) is still not built, and the stub journey needs it. Owner: P1.
7. **Non-identity symbol map accepted on live.** The live worker merges `DESK_ALPACA_LIVE_SYMBOL_MAP` and the connection's map (`account-worker/src/lib.rs:301-303,1713-1718`); the adapter only rejects duplicate and ambiguous maps (`alpaca.rs:280-300`). `deploy/env.example:17` even suggests `{"SYN:KITE":"<ticker>"}`. On live, a desk symbol mapped to another ticker buys the wrong stock with real money, and only Market symbols (which are real tickers) can route. Proposed rule: the live adapter refuses any entry where desk symbol differs from venue symbol. Owner: P1, P3, P5.
8. **Entries while the venue is closed.** A Market run, and a requote (which is a new Market run, `market_runs.rs:139-145`), starts only in the regular session (`market_runs.rs:369-375`). Nothing checks at send, so an entry approved in the last minute or delayed in dispatch can reach the venue after the close. The window is small. Design "After hours" is not built. Owner: P1 (clock read), P3 (refusal).
9. **Lease can lapse during a send.** Design M4 (lease remaining at least the deadline plus 5 s before a send; renew inside drain) is not built. Owner: P2, P3.
10. **Live booking, receipt and fees are thinly tested.** See journey steps 20 and 21. Owner: P7a.
11. **Unbooked stream fill window** (up to 30 s; STATUS). On live these shares are real and unprotected. Owner: P3 (alert and counter), P7a (drill). A shorter sync interval on live is an owner decision.
12. **`insufficient qty` and wash-trade rejections are unnamed** on the live arm (design "Gap 2"). Owner: P1.

**Medium (operability)**

13. No `deskctl live-check` (read-only pre-flight), `live revoke`, `worker-health`; `deskctl breaks` skips the live account with a notice (`apps/deskctl/src/api.rs:767-773`). Owner: P5.
14. The API container holds live order keys (V-14). Owner: P5; an operator change, needs the owner's agreement.
15. The live-access broker step does no connection test. Owner: P4, as a read of `venue_health` and the last worker verification; never a new venue call from an agent path.
16. Unlock error text: `read_broker` returns the adapter's error string (`routes/live_access.rs:240`). Confirm it can never carry a key; add a test. Owner: P4.
17. `WorkerConfig` derives `Debug` (`account-worker/src/lib.rs:46`). `AlpacaConfig` has a redacting `Debug` (`alpaca.rs:97`), but `database_url` prints. Owner: P3.
18. Logs are not JSON and there are no counters; no alert record (the webhook sender stays deferred by design). Owner: P3.
19. The runbook (`docs/runbooks/live.md`, 21 lines) covers exits-only and the part-fill window only. Missing: first-session checklist, strategy approval, mandate order, kill procedure, restore behaviour, what each break means. Owner: P5.
20. Web: exits-only locking and banners exist in part; baseline drift, foreign holding and `live_exposure_flag_off` states do not. Owner: P6.

**Low**

21. Stream cursor and lag per stream (M5); unknown stream events logged; unknown-entry escalation (m1). Owner: P1, P2, P3.
22. `DESK_MODE` reads `paper` in compose while live is on; doctor treats it as consistent (`api.rs:194-195`). Cosmetic; note in the runbook.
23. Paper proof accepts a simulator fixture trade. Owner decision, open.

## 4. The plan

### W0. Freeze (one owner, Opus, before anything else)

The parallel packages share three files that cannot be split: the OpenAPI document, `contracts/db/schema.sql` (a byte mirror of every migration, checked by `make contracts`) and the generated `schema.d.ts`. W0 owns them once, so no later package edits a contract.

- **Migrations** (use `/new-migration`; each with RLS through `desk.current_tenant()`, grants as listed, and its section in `contracts/db/schema.sql`):
  - `0031_venue_health.sql`: `desk.venue_health(tenant_id, account_id, consecutive_failures, last_ok_at, last_error_at, last_error)`; `desk_worker` SELECT, INSERT, UPDATE; `desk_api` SELECT. Also `ALTER` the `reconciliation_break` kind CHECK to add `venue_unreadable`, `unprotected_position`, `live_baseline_drift`, `foreign_holding`, `live_exposure_flag_off`.
  - `0032_alert_outbox.sql`: `desk.alert_outbox(tenant_id, alert_id, account_id, kind, severity, payload, created_at)`, append-only (trigger as in 0028), RLS; `desk_worker` and `desk_api` INSERT, SELECT.
  - `0033_live_baseline.sql`: `desk.live_baseline(tenant_id, account_id, captured_at, cash, positions jsonb)`, append-only, RLS; `desk_api` INSERT, SELECT; `desk_worker` SELECT. Cash is `numeric`, never float.
  - 0034 and later belong to the calibration design.
- **Contracts** (use `/contract-change`): health `live` block gains `worker_healthy`, `worker_lease_expires_at`, `venue_break {kind, opened_at, detail} | null`, `live_exposure`, `build: release | testkit` (today only `mode`, `operator_enabled`, `live_ready` are required, `desk-api.v1.yaml:2531-2541`); the five break kinds; `LiveAccessView` gains a read-only `baseline` summary; test vectors for the new refusal messages. Regenerate `schema.d.ts`.
- **Stub wiring (decision D1), frozen here so P3 and P4 do not invent different answers:**
  - Variables, read **only** in a build with the `testkit` feature, ignored (not even parsed) otherwise: `DESK_ALPACA_LIVE_BASE_URL`, `DESK_ALPACA_LIVE_STREAM_URL`, `DESK_ALPACA_DATA_LIVE_URL`. Hosts must be the IP literals `127.0.0.1` or `[::1]`; anything else fails startup with no fallback to the real host. A testkit build with none of them set refuses the real live host.
  - Features: `desk-api/testkit` forwards `brokers/testkit`; `account-worker` and `deskctl` gain a `testkit` feature that forwards it. Today desk-api's feature does not forward it and the other two have none.
  - W0 is the only package that edits `Cargo.toml` and `Cargo.lock` (allowed for test and dev features by decision D2). `scripts/check-release-features.sh` must keep passing for the release image.
- **Frozen signatures** (stubs that compile; a stub on a live path returns a fail-closed error such as `LIVE_DISABLED` or `BrokerError::Scope`, never `todo!()` or a panic; the owning package fills them):
  - `brokers`: `HostPolicy` (sealed; loopback only with the `testkit` feature; IP literals `127.0.0.1` and `[::1]`, never `localhost`); `read_live_positions(&AlpacaLiveConfig)`; `read_clock`; `BrokerError::{InsufficientQty, WashTrade}`.
  - `storage`: `BrokerReading { broker_account_ref, cash, positions }`; `venue_health::{record_ok, record_failure, state}`; `alerts::append`; `live_baseline::{capture, latest}`; `lease::remaining`.
  - `domain::live`: break-kind constants only. No change to `live_ready`, `live_gate`, `LiveMode` or `exits_only_allows`.
- **Record** the reassignment of `crates/brokers` (task C) and this package table in `ownership.md`.
- W0 also owns the stub files it creates (`crates/brokers/src/{host_policy,testkit/mod}.rs`, the three new storage modules and their `mod` lines in `crates/storage/src/lib.rs`) until it hands them to P1 and P2.
- **Acceptance:** `make contracts` passes; `cargo check --workspace --locked` passes; no behaviour changes; the existing live tests are untouched.
- **Integration:** P1 to P4 each pass their own crate's tests on their branch. Tests that need two packages (worker against the new mock, API against the new storage) run on the integration branch after the merge; each package's report lists which of its tests wait for that.
- Contracts touched by P1 to P7: none. A package that finds a contract problem reports `CONTRACT ISSUE:` to the W0 owner.

### P1. Broker adapter (`crates/brokers/**`)

- Seal the host policy (D1): remove `allow_loopback_for_tests` as a public runtime field; a release build can reach only `api.alpaca.markets`; a testkit build refuses the real live host, so a stub build can never send a real order.
- Promote `tests/support/alpaca.rs` (789 lines) to `src/testkit` behind the feature; add knobs `throttle_writes: n`, held-quantity refusal, wash-trade refusal, positions and clock endpoints.
- `read_live_positions`, `read_clock`; named `InsufficientQty` and `WashTrade`; unknown stream events logged.
- Live adapter and symbol maps: construction still succeeds with a non-identity map (so an exposed account can be supervised), but the live arm refuses every **buy** of a symbol whose venue symbol differs from the desk symbol. Sells, cancels and reads keep translating, so existing exposure can always be closed.
- **Tests first:** `alpaca_live_conforms` (the conformance suite on the live arm); host policy table (evil suffix, private IP, `localhost.evil`, userinfo, the paper host, a port on the live host); identity-map refusal; a testkit build refusing the real host.
- **Acceptance:** `scripts/check-release-features.sh` still shows no testkit or wiremock in a release binary; paper behaviour unchanged.

### P2. Storage (`live_access.rs`, `reconcile.rs`, `lease.rs`, `booking.rs`, three new modules)

- `venue_health` and the `venue_unreadable` break (critical): entries blocked, exits route.
- `unprotected_position` (critical) with the two-readings grace; exits route and the stop is placed again if missing.
- Baseline: `unlock_checked` writes `live_baseline` from the reading in the same transaction; reconcile compares against it (`live_baseline_drift` critical, `foreign_holding` warning); `live_exposure_flag_off` warning.
- `lease::remaining` and the check before a send; per-stream cursor and lag; unknown-entry escalation.
- **Tests first** (`#[sqlx::test(migrator = "storage::MIGRATOR")]`, as `desk_api` / `desk_worker`, never the superuser): each guard has one test that an entry is refused `LIVE_DISABLED` and one that an exit still routes; RLS on the three new tables; append-only on two; the unlock writes exactly one baseline and a replay writes none.
- Also owns `crates/storage/src/positions.rs` for this wave (stop re-place and the 30 s rule live there; break kinds are string literals, for example `positions.rs:2016`).
- **Acceptance:** `cargo test -p storage --locked` passes with the new tests; every existing `live_access` and reconcile test passes unchanged; with the flag off, `live_mode` and `exits_only_allows` results are identical to today.
- **Does not touch** `scoring.rs`, `calibration.rs`, `market_runs.rs`.

### P3. Account worker (`services/account-worker/**`)

- At send: refuse a live entry when the venue clock says closed, when `venue_health` is unreadable, or when the lease remainder is too short (the send waits for the next renew); exits keep routing as the guard table in `00-live-design.md` states.
- A live worker whose map has a non-identity entry starts (P1's adapter refuses the buys), opens a critical break naming the entry, and routes no entry for that symbol. Stops and exits are still served.
- Reads the three stub variables only in a testkit build, as frozen in W0.
- Renew the lease inside drain; write stream cursors; `alert_outbox` rows for: unprotected shares, unknown submission, venue unreadable, entry cancelled by the 30 s rule, worker stopping with exposure.
- JSON logs and counters; `WorkerConfig` `Debug` redacts `database_url`.
- **Tests first:** flag off with exposure routes a stop and refuses an entry (existing behaviour, re-asserted); flag off without exposure sends nothing; closed venue refuses an entry and routes an exit; a killed worker's successor re-places a missing stop.
- **Acceptance:** `cargo test -p account-worker --locked` passes; no real host in any test; a release build ignores the stub variables (test by building the config without the feature).

### P4. desk-api operator surface (`routes/admin.rs`, `routes/live_access.rs`, `config.rs`)

- Complete the health `live` block from the live account's lease, open breaks and build feature. A field the server cannot read is omitted, never guessed (as `admin.rs:159-160` already does).
- GO LIVE host: replace the `#[cfg(test)]` thread-local with the P1 host policy, so a **testkit** build can read a loopback stub and a release build cannot. Health reports `build: testkit`.
- `read_broker` also reads positions and passes them to `unlock_checked` for the baseline; a positions read that fails refuses the unlock.
- Unlock and broker errors never include key material (test with a stub that echoes the auth header in its error body).
- **Tests first** (module paths contain `platform`): health block states for full, exits-only, off, stale worker, open venue break; GO LIVE 2xx against the mock over HTTP; 403 with the flag off before any venue read; Robinhood live refused.
- **Does not touch** `services/desk-api/src/lib.rs` scoring wiring.

### P5. Operator tooling and deploy (`apps/deskctl/**`, `deploy/compose.live.yaml`, `deploy/env.example`, runbook, docs)

- `deskctl live-check`: operator-run, GET only (`/v2/account`, `/v2/account/configurations`, `/v2/positions`, `/v2/clock`), prints account id suffix, status, `no_shorting`, cash, position count; never prints a key; never runs in a test against the real host (tests use the mock through the testkit build).
- `deskctl live revoke --reason` (calls the existing revoke; no unlock command, ever); `deskctl worker-health`; `deskctl breaks` includes the live account; doctor rows for worker, venue break, baseline, build.
- Compose: healthcheck on `account-worker-live`; remove the suggested non-identity map from `env.example:17`; propose narrowing the API's live key (V-14) as a commented alternative, changed only if the owner agrees.
- `docs/runbooks/live.md`: first-session checklist, the full journey of section 1 including strategy approval and mandate order, kill procedure (revoke, then flag off, then stop the worker, and what each leaves), each break kind and its action, restore behaviour (`apps/deskctl/src/compose.rs:237-255`), the statement that live has never run against the real service.
- **Acceptance:** deskctl tests pass; `docker compose config` is valid with and without the live overlay (operator runs it; agents do not read `deploy/.env` or `deploy/secrets`).

### P6. Web (`apps/desk-web/src/**`)

- Reconcile the tree with `s5-web` (a67a44f) first; four files differ.
- States from the completed health block: exits-only lock on Go live and on new live runs; venue-break and stale-worker banners; baseline drift and foreign-holding notices; flag-off-with-exposure warning; testkit build notice.
- Reuse existing classes only; never edit `ennead10.css`; money stays a string; nothing is computed in the browser.
- **Tests:** vitest for each state from mocked health; mock functional Playwright for the Go live lock. `e2e/stack/**` stays with session bc.
- **Acceptance:** `pnpm test && pnpm typecheck` pass; the parity suite is unchanged for existing elements; the `ennead10.css` sha256 check passes.

### P7a. Live journey in process (`tests/acceptance/tests/live_*.rs`, `tests/acceptance/src/**`)

Scoring source: the in-code `TestCalibration` pattern already used at `market_proofs.rs:46-65`, labelled test-only. This does not depend on the calibration build, and no file of the calibration design is touched.

- `live_e2e.rs` (own binary, flag on): `live_trade_full_lifecycle_via_api`: steps 1 to 5 and GO LIVE **over HTTP**, baseline written, strategy approved by a person, live mandate activated, Market run, approve with `live_acknowledged`, entry, partial then full fill on the stream, stop, Target 1, Target 2, flat. Asserts: final receipt with 2 dp half-even money, journal balanced per currency, one `journal_transaction` per fill, zero requests to the paper stub, zero requests to any non-loopback host. Then revoke, expiry, and a restart with the flag off that routes an exit and refuses an entry.
- `live_drills.rs`: the nine drills of `L4-e2e-test-plan.md`, plus `live_target2_and_flatten_after_stop_never_rejected_insufficient_qty`, a fee activity booked once, a venue-closed entry refusal, a baseline drift break.
- `live_negative.rs` (own binary, flag off): the eight negatives of L4, plus a non-identity map refused and a release-policy check that the loopback host is refused without the testkit feature.
- Implement the `alpaca-stub` bin (account, configurations, positions, clock, orders, `trade_updates` socket, control endpoints `/__stub/fill`, `/__stub/drop`, `/__stub/log`, a port file), built only with `--features stub`.
- `test_no_broker_reach.py`: the research worker has no broker secret and refuses Alpaca and stub hosts.
- Target 2 belongs to `event-continuation@6`, while the existing test calibration covers `range-breakout@3` only. The lifecycle test needs a test calibration for `@6` and a Market session in which its entry signal fires; the first task of P7a is to confirm that can be seeded. If it cannot, the lifecycle test runs on `range-breakout@3` and Target 2 on live is covered by the held-quantity drill with a storage-seeded position, and the report says so.
- **Acceptance:** `cargo test -p acceptance --locked` passes including the three new binaries; the stub's request log shows only loopback traffic; the existing `market_live_proof` passes unchanged.

### P7b. Browser journey (blocked on calibration)

A real binary cannot take an in-code test calibration, so the stack journey needs the stored calibration. When it exists: `tests/ui-parity/stack.sh` gains a `STACK_ALPACA_STUB=1` phase (default `stack.sh test` unchanged; the off phase never starts the stub), a testkit build of `deskctl`, a second worker on `alpaca-live`, a calibration row written the way the calibration design says a person writes it, and R-12 unskipped (`t1-71-live-reject.spec.ts:240`). Session bc owns the specs and `global-setup.ts`; agree the change with it first.

### R1. First real session (owner-run, after everything)

Not an agent task. Smallest limits, one share, review authority (not automatic), session-close expiry, the operator at the screen. Steps: `deskctl live-check`; start the stack; `deskctl doctor`; the five steps; approve one strategy version; one mandate; one run; approve; watch the stop reach Alpaca; flatten by hand; compare the receipt with Alpaca's statement, including fees; revoke. Record every surprise in STATUS. Until this passes, every report keeps saying live has never been exercised against the real service.

### Order

1. W0.
2. P1 to P6 in parallel (each from `git checkout -B <name> ennead-v8-baseline`; `CARGO_TARGET_DIR` per task; `CARGO_BUILD_JOBS=2`).
3. P7a.
4. The `verify` skill, then the `invariants-reviewer` on the whole diff, then a Fable review.
5. When the calibration build lands: P7b, then R1.

### What stays an owner decision

| # | Decision | Default until decided |
|---|---|---|
| 1 | Confirm the calibration decision in `CLAUDE.md`, and whether live calibration needs its own activation after paper proves it | Live entries stay impossible |
| 2 | May `LiveAuthority::Auto` be used with a calibrated source at first, or review-only for the first sessions | Recommend review-only first; no code change needed, it is the user's step-4 choice |
| 3 | Paper proof: keep accepting a simulator fixture trade, or require an Alpaca paper Market trade once one is possible | Unchanged |
| 4 | Refuse every non-identity symbol map on live (proposed here) | Proposed: refuse |
| 5 | Narrow the API's live key to a read-only path (V-14) | Unchanged |
| 6 | Shorter reconcile interval on live than 30 s | Unchanged |
| 7 | Webhook or pager sender for `alert_outbox` (a new egress path) | Deferred; rows, doctor and UI only |
| 8 | Merge or drop `s1-brokers` (empty) and `s5-web` (one unmerged commit) | P1 restarts S1; P6 reconciles S5 |

### Known limits of this audit

- Read-only; no build, no test run. Line numbers are from `ba87c7e`; line references into `market_proofs.rs` after line 663 and into `unlock_checked` are approximate.
- I did not read `deploy/.env` or `deploy/secrets`.
- The round-3 items listed in `HANDOFF.md` (R-A, R-B, R-D, R-G, R-H) are treated as closed by commit `a2e907b`, as STATUS reports; I did not re-verify them one by one.
- I did not open every caller of the live gate; the four enforcement points were checked at the lines cited.
- The calibration design file was not available, so the interface requirements in section 2 are stated from this side only.
