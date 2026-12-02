# Handoff from session c196f373 (Ennead v8 lead) to ai-trader-harness-bd — 2026-12-01

The user asked that one session (bd) run all development from now on. This file is everything you need.

## 1. Git state
- The shared tree is on branch **`ennead-v8-baseline`** (local, not pushed). `main` / `origin/main` (5e73113) does NOT contain the v8 work.
- Commits on ennead-v8-baseline, after main's base fd3db18:
  - `4f763f4`: the Ennead v8 UI, Target 2, plan negotiation and determinism fixes (the baseline). It also captured the team_questions files mid-edit; its `crates/storage/tests/team_questions.rs` has `RunId::new` (a compile error). The fix is uncommitted in the shared tree.
  - `db19de2`: the user's README banner.
  - `f74f25a`: C0, the testkit plumbing (a brokers `testkit` feature with wiremock optional, dev-dependency features, the `alpaca-stub` placeholder bin in tests/acceptance, `scripts/check-release-features.sh`, a Makefile `release-features` target).
  - `932e8a6`: mandates. A pin is kept across current-version changes; `domain::policy::is_legacy_digest_id`; `Terms::parse_in` / `patch_in`.
- **Agent tool worktrees branch from `main`, not from this branch.** Start each one with `git checkout -B <name> ennead-v8-baseline`.
- Uncommitted in the shared tree:
  - my CLAUDE.md and docs/superpowers/specs/live/00-live-design.md edits;
  - apps/desk-web/e2e/stack/t1-70-desk-room.spec.ts (R-01/R-07 made relative to the queue). R-01 may still fail on 11 console 429s, since its `expect(watch.console).toEqual([])` is unchanged;
  - bc's `src/room/useRun.ts` ('activity' added to the receipt keys) and `universe-retry.test.tsx`;
  - your team_questions work.

## 2. Agents still running from my session (they commit to their own branches; merge them with cherry-pick)
| Slice | Branch | What |
|---|---|---|
| S0 (Opus) | `worktree-agent-a80846436a594ff61` | `LiveMode::{Full, ExitsOnly, Off}` through all four enforcement points (DB check, T1 gate, API 403, worker start and send). Told to cherry-pick 4f763f4 first. |
| S1 (Opus) | `s1-brokers` | crates/brokers: sealed HostPolicy (loopback only in testkit builds; a testkit build refuses the real live host), MockAlpaca moved to src/testkit, conformance run(env) and `alpaca_live_conforms`, unknown stream events logged, named InsufficientQty / WashTrade rejections, /v2/clock. **Plus your round-3 items:** R-A 2/R-E 3, R-A 4, R-A 8, R-A 9-12, R-E 1, R-E 6-7, and the MockAlpaca wash-trade refusal. |
| S5 (Sonnet) | `s5-web` | golive.tsx/guard.tsx: live-book banners (venue break, stale worker, exits-only, testkit build) and exits-only locking; reads the health `live` block (it will say which route S4 must expose). |
When they report, I will forward a one-line summary of each to you. Check each branch with `git log ennead-v8-baseline..<branch>`.

## 3. User decisions (authoritative; also in CLAUDE.md, rulings §22 and my memory)
- Target 2 is real; plan negotiation is allowed in the Live book; `event-continuation@6` may go live.
- **The live strategy rule is structural:** any Market-manifest version a person approved, plus gates a–d. Fixture versions never go live. Keep it as is (confirmed).
- **Mandates move to @5/@6 only when their strategy label changes.** A no-change Save keeps the pin.
- Crew-terms approve after an amended approval returns 409; the same terms replay.
- **Live readiness:**
  - D0: baseline commit on a branch (done).
  - D1: the Alpaca stub-port override exists in **testkit builds only**, never in the production image.
  - D2: Cargo edits are allowed for test/dev features and the stub bin.
  - D3: **exits-only supervisor with the flag off.** It routes stops, targets, time stops and flatten for existing live exposure; never entries; unlock stays refused. This is the user's deliberate change to gate (a). With exits-only, the flag is no longer a full kill switch: the hard stop is stopping the live worker.
- Alpaca live has never been exercised against the real service. Say so in every report.

## 4. Live-readiness design and remaining work
Design: `docs/superpowers/specs/live/00-live-design.md` (frozen interfaces: migrations 0031 venue_health, 0032 alert_outbox, 0033 live_baseline (renumbered 2026-12-01: 0025 and 0026 were taken by team_question and agent_exit, 0028-0030 by round 3; 0027 stays unused); break kinds; the health `live` block; LiveMode; guard behaviour table; stop-vs-exit trace). Audits: L1–L4 in the same folder.
Not started yet:
- **S2, storage:**
  - M1 per-process lease nonce (keep reacquire);
  - M2 venue_health / venue_unreadable;
  - M3 a baseline anchored at GO LIVE (live_baseline), not the first comparison;
  - M4 lease remaining ≥ deadline + 5 s before a send;
  - M5 per-stream cursor and lag;
  - `unprotected_position` with two-readings grace; m1 unknown-entry escalation.
  - Round-3 items: R-D 1, R-D 3, R-D 4/R-A 5, R-D 5, R-A 6, R-C 2, R-B 2/3, R-C 4, R-G 6.
  - Wash trade: sell_frozen also freezes protective-stop sells while a same-run entry buy is working (agree with your protect() change).
- **S3, account-worker:** exits-only startup and send (with S0), lease renewal inside drain, stream cursor writes, JSON logs and counters, alert_outbox rows only (no webhook sender), redacted WorkerConfig Debug, refuse new live entries while the market is closed. Round-3 items: R-G 2, R-D 7, R-D 9-12, R-B 5, R-B 6.
- **S4, operator surface:**
  - health `live` block (routes/admin.rs, R-G 4/R-H 2) and contracts;
  - `deskctl live-check` (operator-run, GET-only against Alpaca live, never prints keys), `deskctl live revoke`, `deskctl worker-health`, live worker healthcheck in compose.live.yaml;
  - `deskctl breaks` covers live; the unlock error doesn't echo credentials;
  - docs/runbooks/live.md; update apps/docs account-worker.mdx;
  - round-3 items: R-H 1, R-B 1/R-H 6, R-B 4/R-H 7, R-G 3.
- **S6, E2E:**
  - tests/acceptance live_e2e.rs, live_drills.rs, live_negative.rs; research no-broker-reach pytest;
  - stack.sh `STACK_ALPACA_STUB=1` phase (bc gave ownership for that phase only; keep the default `stack.sh test` unchanged; don't change bc's spec assertions or global-setup.ts);
  - unskip t1-71 R-12; the stop-vs-exit test against a held-qty venue.
- After all slices: an invariants-reviewer pass, the advisor (Fable) review, the verify skill, then a report.

## 5. UI (Ennead v8) status
Final report: `docs/superpowers/specs/ennead7/tests/06-final-report.md` (refresh the counts before handing it to the user).
Latest results on the v8 tree:
- storage 534 (now blocked by the team_questions compile error), desk-api 154, deskctl 21, account-worker 70;
- acceptance all green except admission_latency (load-sensitive; passes alone at low load);
- web vitest 979, Playwright functional 361 and parity 569 (bc's run), Python 362.
Known limits:
- Target 2 can't fire on the earnings-session-t2 fixture (by design); it is proven only in storage final_target.rs.
- R-12 is unrun (no stub until S1/S6).
- The @5/@6 score is not refit.

## 6. Other sessions
- **bc (ai-trader-harness-bc):** owns playwright.stack.config.ts, e2e/stack/** (its specs) and global-setup.ts; it ran the final verification and won't commit unless asked.
- **The user** commits README changes on main and on this branch.
