# Test-phase findings (collected for the fix round)

## From the parallel session ai-trader-harness-bc (functional Playwright on the shared tree)
1. **DEFECT (C): Approve stays disabled after Resume.**
   - `src/room/negotiation.ts` (gridOf / fetchPlanOptions, ~170-190) caches the plan grid per (decision id, digest, mandate revision, pending, seq). A mandate or account pause/resume changes none of those, so the grid's GATE "paused" issue sticks and `CallCard.tsx:125-150` stays blocked.
   - Fix: re-read the grid on `onWritten` (src/state/reads.ts), and on summary/mandates invalidation.
   - Fails `e2e/functional/trading/mandates.spec.ts:261` and `room-lifecycle.spec.ts:106`.
2. **TEST (E):** `e2e/functional/trading/desk.spec.ts:157, :238, :252`: call `#eqwrap` `scrollIntoViewIfNeeded()` before the hover/pin (v8 puts the chart below the queue).
3. **TEST (E):** `desk.spec.ts:271` expects "… · intraday"; v8 says "Ranked by risk-adjusted score".
4. **TEST (E):** `market-runs.spec.ts:351` looks for the old `.kpi Account equity` card; v8 has only the strip's equity stat.
5. **TEST (E):** `e2e/30-flows.spec.ts:553` checks the deleted row `desk-daily-loss-empty`.
- Budget note: the v8 Desk costs 63 requests a minute with a moving run (budget 80; idle 33 of 40). New reads must use the shared cache.

## T2-S8 (python + contracts): all green
pytest 312/312 · ruff clean · mypy clean · `make contracts` ok · AG-03 2/2 · no drift between the generated types and schema.d.ts.

## T2-S1 (Ask/shell vitest): pass
- **Clean run:** 220 passed, 5 skipped, 0 failed (shell + agents).
- **New file:** `t2-ask-gaps.test.tsx`, 23/23 passing.
- **Covered:** every AK/AE/AI/SH case in scope passes. The sha pins match, and there are no plan-preview/TERMS_CHANGED leftovers.
- **FLAKE under load** (load average ~30): `agents/behaviour.test.tsx` › "a preset stages through the server…" is a waitFor timeout at the default 1 s. Not a product defect; consider raising the waitFor timeout in that test.
- **Skipped (Playwright/a11y):** AE-11..13, AI-09, AE-12.

## Round 1 results (web shards + dev completion)
| Shard | Result |
|---|---|
| T1-S1 desk queue | L1 30/31, L2 10/10 |
| T1-S2 room negotiate | L1 22/26, L2 15/16 |
| T1-S3 room views | L1 21/21, L2 10 + 1 skip; parity-v8 96/96 |
| T1-S4 phone | 15/25 (all 10 failures are P-12 skeleton cells) |
| T2-S1 Ask/shell | 220 + 23 pass; 1 load flake |
| T2-S2 pins | 43/43 |
| T2-S3 Playwright mock | 586 pass / 62 fail (normalizer 17/0, structure 420/56, flows 31/1 ×2, a11y 40/2 ×2, desk-layout/plan/room all pass) |
| T2-S8 python + contracts | all green |
| Dev: storage | 518/0; execution 55/0 |
| Dev: desk-api | 153/0; deskctl 20/0; acceptance stop-only replay PASS end to end (identical economic digest, 2 amendments) |

## Fix list (round 1)
- **F1 (C, room/negotiation.ts)**
  - (a) The plan-options read goes through the shared reads layer (`src/state/reads.ts`: 429 cool-down/Retry-After, `onWritten` invalidation). This fixes both "Approve stays disabled after Resume" and the 429-never-retried defect.
  - (b) The approve `Idempotency-Key` header must be `approve:{terms_digest|crew}` (today it is a UUID from `decisions.ts:12-17`). N-11/12/13.
  - (c) 410 EXPIRED on approve shows "This decision expired. Nothing was sent." and removes the handles (today it is treated as a requote). N-16b.
- **F2 (B):** D-15b. The ruling: B-desk.md is canonical, so the mismatch refetches attention + summary only. The tester's D-15b expectation of a `listRuns` refetch is wrong; change the test to assert the attention refetch.
- **F3 (E, e2e/tests)**
  - `30-flows.spec.ts:553/562/589` stale id `desk-daily-loss-empty` → `desk-loss-headroom`.
  - `desk.spec.ts:157/238/252` `scrollIntoViewIfNeeded`; `:271` subtitle; `market-runs.spec.ts:351` old KPI card.
  - The structure normaliser for `room-call-standing-summary` (the Challenger line).
  - The live-locked banner reason: the mock's "Live trading is locked: choose a live broker connection." vs the ref's "Live trading is locked. Finish live access setup first." Add a deviation row `live-locked-reason` (the server names the missing step) with a normaliser.
  - Add "Technical analyst" / "Portfolio planner" to `tests/ui-parity/a11y-known-contrast.json` (they are identical on ref).
- **F4 (tester file t1-phone.spec.ts):** apply the normalisers to P-12: Challenger summary, crew connector contents on phone (`.clinks` hidden), and evidence " of 28" (`room-evidence-total`).
- **F5 (A2c, worker):** BLOCKER `models.py:85` FixtureId Literal is missing `earnings-session-t2` (it blocks the t2 replay).
- **F6 (contracts):** `contracts/examples/fresh-install.json` listStrategyVersions item 0 → @5. Decision.amendment description → "omitted when there is none".
- **F7:** flake `agents/behaviour.test.tsx` preset test: raise its waitFor timeout.
- **Plan text only:** V-05 has 11 cnodes (not 10); P-08 storypin is 54px at ≤760; the N-09 T2 role is Quant.

## Round 2 (fix round + backend and real-stack shards), 2026-12-01

> Superseded for final numbers by `06-final-report.md`. The counts below are as of round 2.

### Fixes applied
- F1 (Room): plan-options via `state/reads` (429 recovers, a person's write re-reads the grid); Idempotency-Key header `approve:{terms_digest}|approve:crew`; 410 shows "This decision expired. Nothing was sent."; decisions/ReviewDialog/ReceiptDialog reads retry after 429 (`room/retryRead.ts`); while a 412 conflict waits for the fresh grid the plan is not editable (no stale-digest loop).
- F2 (Desk): a count mismatch re-reads attention + summary only; EquityChart tick labels from BigInt cents; pin/clear fix (blur inside the card no longer clears the inspected day); the attention read re-reads on every Desk mount and on window focus/visibility (fixes a stale "Model changes are staged").
- F3/F4/F7 (e2e): stale ids, the scroll, the radar subtitle and v5 label, the strip check, normalizers (`standing-summary`, `live-locked-reason`, `strategy-version-detail`, `strategy-score-unscored` covering score, note and instrument), 2 known reference contrast entries, P-12 phone normalizers, the preset-test timeouts; Ask reads retry on 429; vitest parity applies the same deviations (version label shared from e2e/normalize.ts, unscored mirrored).
- F5: the worker FixtureId accepts `earnings-session-t2`.
- F6: the fresh-install example has `event-continuation@5` from a real response; Decision.amendment wording.
- Invariants review 1: MAJOR, a no-edit mandate save moved @3 to @5 silently. `Terms::digest` now includes `strategy_id`, the move writes an activity row and activation binds the new digest. MINOR: a crew approve after an amended approval returns 409; @6 goes live only through `strategy_approval::approve`; cross-tenant RLS test `v8_tenancy.rs`.
- Determinism: deskctl `economic_digest` sorts by (event time, producer); receipt traces are ordered by bar and then a producer pipeline rank (the final form is in `receipts.rs` and 06).
- Coverage tests added: `domain/tests/policy_versions.rs` (5), `execution/tests/exit_precedence.rs` (4), the risk gap_offset vector test.

### Results
| Area | Result |
|---|---|
| domain / strategy / execution / risk / market | 252 + 10 new, 0 fail |
| storage | 522 pass, 0 fail |
| desk-api | 153 pass, 0 fail |
| deskctl | 21 pass |
| acceptance plan_replay | 4/4, three runs in a row (both seed-42 override replays deterministic) |
| acceptance journeys | 5/5 excluding admission_latency (passes alone; fails only under parallel DB load) |
| web vitest (serial) | 971 pass, 0 fail, 5 skipped (long-standing), 1 todo |
| typecheck | clean |
| Playwright normalizer / structure [strategies] / flows / a11y | 19/19, 28/28, 32+32, 42+42 |
| Playwright functional (desk, market-runs, phone, research, mandates, lifecycle, negotiate) | green after the fixes |
| python worker | 317 pass, ruff and mypy clean |
| contracts | ok |
| T1-S6 real stack (live gate, reject paths) | off 4/4, live 4/4 + R-12 skipped. No Alpaca live stub exists: the refusals were environment/account mismatches on paper decisions, not LIVE_DISABLED on a live decision (that case is covered by desk-api trading tests) |
| T1-S5 real stack (paper), re-run on the final tree | 10 pass, 0 fail, R-06 skipped (empty paper universe); the R-04 Target 2 half runs on @5 |

### Known limits
- Alpaca live has never been exercised against the real service, and not even against a stub: the Alpaca live host is a constant (`crates/brokers/src/alpaca.rs`), so R-12 cannot run. A test-only base-URL override would be needed.
- Target 2 cannot fire on `earnings-session-t2`: it shares the earnings-session bars (closes peak at 50.80; the lowest grid T2 is 50.90) to keep the receipt equal to @3's. A real T2 fill is proven only on a Market run with seeded tape (`storage/tests/final_target.rs`). A fixture where T2 fires would need a separate fixture.
- The @5/@6 observed score is not refit for Target 2 (null until a scored run).
- Accepted MINOR: the producer sort in deskctl's digest would also hide a genuine cross-producer reorder at the same event time; a difference within one producer is still caught.
- Accepted MINOR: the tenancy test covers reads only, not a cross-tenant approve.

### Late round-2 fixes
- `Mandate.runnable_fixtures` was declared in the contract but never computed, so the New-run dialog always started the @3 earnings-session. It is now computed in `storage::mandates::runnable_fixtures` (@5 lists `earnings-session-t2`), and `tests/runnable_fixtures.rs` covers it. Storage 524 pass, desk-api 146 lib pass, the @3 goldens are unchanged.
- The crew count is 11 `.cnode` (v8 CREW_COLS 1+3+3+2+2): the T1 V-05 doc and the t1-70 spec are corrected.
- The R-09 spec now uses a real `reload`. The Desk attention read re-reads on mount and on focus.
- The T1-S5 re-run with a rebuilt deskctl and web-dist is in progress.
