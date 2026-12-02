# Ennead v8: final report (2026-12-01)

## What was built
- **UI.** The Ennead_8 port: Desk decision queue, Room Live with a negotiable plan (stop and Target 2 handles that snap to the server's 13 × 8 grid), CallCard, Story/Crew/Evidence views, Ask the desk (reads only, never approves), FAB, studio grid, phone layouts. The stylesheet is a byte copy (`ennead8.css`). Every intentional difference from the reference is a row in `e2e/deviations.ts` with a covering test (DEVIATIONS.md).
- **Real Target 2.** `exit_policy.final_target` in the manifests: `event-continuation@5` (fixture) and `@6` (Market). Supervisor precedence is scale-out, then final target (only after the scale-out fills), then trailing, then time stop. The new fixture `earnings-session-t2` and migration 0024.
- **Plan negotiation.** `GET /v1/decisions/{id}/plan-options` returns the whole grid with `terms_digest`. Approve takes `plan_override`, which T1 re-validates: a stale digest gets 412 with `current`, a loss over the limit gets 422 `LOSS_LIMIT`, and other terms after an approval get 409. The amendment is stored in `desk.decision_amendment` (migration 0023, RLS, append-only).
- **Read models.** `getRunEvidence` and `getAttention`, plus the new `RunSnapshot` fields and `Mandate.runnable_fixtures`.

## User decisions applied
- Real second target; negotiation in the Live book the same as Paper.
- `event-continuation@6` may go live. The live strategy rule is structural (confirmed): any Market-manifest version a person approved, plus gates a–d. Fixture versions never go live.
- Existing mandates move to @5/@6 only when their strategy field changes (user decision, asked at the end); a no-change Save keeps @3/@4.
- Agents could edit contracts.

## Test results (final tree)
See `05-findings.md` for each round. Summary:

| Area | Result |
|---|---|
| domain / strategy / execution / risk / market | 262 pass (10 new coverage tests) |
| storage | 530 pass, 0 fail |
| desk-api | 154 pass |
| deskctl | 21 pass |
| acceptance alpaca_stream, api_surface, drills, fix_alp, fix_switch, fix_ver, market_proofs | 33 pass, 0 fail, 0 ignored (local recordings and test doubles; no real Alpaca) |
| acceptance plan_replay | 4/4, repeated (both seed-42 override replays deterministic) |
| acceptance journeys | 6/6 on the final tree: 5 together, plus `admission_latency` run alone at a load average of about 11. It is load-sensitive: it failed at load averages of 20–35 (p99 about 210–350 ms) |
| research worker | 317 pass, ruff and mypy clean |
| contracts | ok |
| web vitest (final tree, serial) | 978 pass, 1 fail (flatten-partial:79, which ran while that test was being added; 5/5 alone afterwards), 5 skipped, 1 todo |
| Playwright structure, flows, a11y, normalizer | 643 pass, 0 fail (before the flatten and receipt-order changes; flows re-run 64/64 on the final tree) |
| Playwright functional (whole config) | 360 pass, 1 fail, 1 skip on the final tree. The failure (t1-room-negotiate N-11) did not repeat: that spec then passed 16/16 twice at a load average of about 11. A different test in it (line 335, drag-stop) failed once on a solo run under load; the negotiation drag tests are load-sensitive |
| Playwright flows-ref + flows-app (final tree) | 64 pass |
| typecheck, verify skill (web and contracts), contract types | clean |
| real stack, paper (T1-S5) | 10 pass, 0 fail, 1 skip (R-06: empty paper universe); run before the final receipt-rank and openFlatten changes |
| real stack, live gate (T1-S6) | 8 pass, 1 skip (R-12); run before the final receipt-rank and openFlatten changes |

## Reviews
- Fable reviewed every design before development and the test results after.
- Four invariants reviews. Fixed: the silent @3→@5 move on a no-change save (MAJOR); receipt trace order and the replay digest (determinism, MAJOR); crew approve after an amended approval, and a different override after an approval (both 409, in server and mock); the equity-axis labels moved off JS number; a stale-digest loop after a 412; cross-tenant read tests added; receipt traces ordered causally (bar, pipeline rank with the post-trade research roles last, producer, seq); flatten opened from a stale pre-fill order row at a partial fill (fixed once in `openFlatten` for Room, Desk and Ask; a failed fresh read with shares held shows "The request failed."); the supervisor's trigger is ranked before the gateway fill when they share a minute on Market runs, and each fixture's expected tape is asserted.

## Known limits (read these)
1. **Alpaca live has never been exercised against the real service, and not even against a stub.** The Alpaca live host is a constant (`crates/brokers/src/alpaca.rs`), so the full live-order case (R-12) cannot run. The live cases on the real stack proved only the refusals. Live Target 2 has never run against real Alpaca.
2. **Target 2 fills are proven only in storage tests on a Market run with seeded tape** (`crates/storage/tests/final_target.rs`: it sells the rest only after the scale-out fills, the receipt shows 3 unique executions and 0 open, and each fill is booked once). It cannot fire on `earnings-session-t2`, because that fixture shares the earnings-session bars (peak close 50.80, lowest grid T2 50.90) to keep its receipt equal to @3's. The real stack showed the T2 amendment stored and applied, not filled.
3. **The @5/@6 observed score has not been refit for Target 2.** It shows "—" until there is a scored run (deviation `strategy-score-unscored`).
4. **The deskctl replay digest sorts events by (event time, producer).** A genuine reorder between producers at exactly the same event time would not be detected. A difference within one producer still is.
5. **The cross-tenant test covers reads only.** No cross-tenant approve or insert attempt is tested.
6. **Receipt trace order is tested with seeded trace rows only,** never through the account worker or a Market run.
7. **The paper market universe is empty on the stack,** so R-06 (a Market run on the real stack) has not been run.

## Follow-ups worth doing
- A test-only base-URL override for Alpaca live, so R-12 can run against a stub.
- A separate fixture where Target 2 actually fires, keeping `earnings-session-t2` unchanged.
- A cross-tenant write test.
- A possible import cycle: importing `shell/ask/AskDialog` before `App` leaves the Room blank in tests (the Ask test imports it dynamically).
- On window focus the Desk attention read can fire twice (focus + visibilitychange); a deduped read, accepted.

## Skipped and ignored tests
- vitest: 5 long-standing skips plus 1 todo, unchanged by this work.
- Playwright functional: 1 skip (pre-existing).
- Real stack R-06: skipped, because the paper market universe is empty on the stack.
- Real stack R-12: skipped, because no Alpaca live stub exists (the host is a constant).
- cargo: 0 ignored.

## Blockers and contract issues
- BLOCKER: none.
- CONTRACT ISSUE: none open. Contracts changed with the user's permission (plan-options, approve plan_override and 412/409/410, Decision.amendment, evidence, attention, RunSnapshot fields, FixtureId earnings-session-t2, the fresh-install example); `make contracts` passes.

## Files changed (main areas)
- crates: domain/policy.rs, strategy (final_target), execution/exits.rs, risk/negotiate.rs, storage (admission, decisions, mandates, receipts, live_access, run_evidence, attention, positions, plus tests).
- db/migrations: 0023_decision_amendment, 0024 (fixture CHECK); contracts/db/schema.sql.
- services/desk-api (routes and tests), services/research-worker/models.py, apps/deskctl/src/api.rs.
- fixtures/earnings-session-t2; strategies/event-continuation-5 and market/event-continuation-6.
- contracts/ (openapi, schemas, test-vectors, examples).
- apps/desk-web: room/**, screens/desk/**, shell/ask/**, components (ReviewDialog, ReceiptDialog, NewRunDialog), screens/book/FlattenDialog.tsx, mocks/**, styles/ennead8.css, e2e/** (parity, functional, stack specs t1-70/t1-71), __tests__/**.
- docs/superpowers/specs/ennead7/** (designs, rulings, tests, this report), CLAUDE.md, .claude/hooks/guard-paths.sh.
