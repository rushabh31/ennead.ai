# Round 3 fixes and the Ennead_10 port: rules for every agent

Lead for this round: session `ai-trader-harness-bd`. Read `CLAUDE.md` first (invariants are the standard), then `docs/superpowers/reviews/2026-12-01-real-run-and-review-round-3.md` (the findings; your task prompt names your IDs), then `docs/superpowers/plans/2026-12-01-fix-brief.md` (the "How to work" rules of fix round 1 apply here unchanged, except where this file differs).

## The tree is shared with three other live sessions
You work in the shared checkout (branch `ennead-v8-baseline`), not a worktree. **Never** run `git stash`, `git reset`, `git checkout --`, `git clean`, `git commit`, `cargo clean`, `make dev-db` or `cargo test --workspace`. Edit only the paths in your task prompt. These belong to other sessions; do not edit them, and if you need a change there write the exact request in your report:

- **v8 lead (live readiness):** `crates/brokers/**`, `crates/domain/src/{live,policy}.rs`, `crates/storage/src/{live_access,admission,dispatch,reconcile,lease,mandates,receipts}.rs`, `services/account-worker/**`, `services/desk-api/src/routes/{admin,live_access}.rs`, `apps/deskctl/**`, `deploy/compose.live.yaml`, `docs/runbooks/**`, `docs/superpowers/specs/live/**`, `tests/acceptance/tests/live_*.rs`, `tests/ui-parity/stack.sh`, `apps/desk-web/e2e/stack/t1-7*`, `apps/desk-web/src/screens/{golive,guard}.tsx` (live banner parts), migrations `0025`–`0027`, `contracts/db/schema.sql`. Anything that changes live gating is theirs.
- **Autonomous team:** `services/research-worker/src/research_worker/{autonomy/**,cli.py,api_client.py}`, `services/research-worker/tests/test_autonomy*.py`, `crates/storage/src/{team_questions,agent_exit}.rs` and their tests, `services/desk-api/src/{routes,research}/team_questions.rs`, `crates/execution/src/plan.rs`, `tests/acceptance/tests/{autonomy_team,team_questions,agent_exit}.rs`, both `contracts/openapi/*.yaml` files and `apps/desk-web/src/api/schema.d.ts` (keep their operations; do not regenerate).
- **Web data layer and stack tests:** `apps/desk-web/e2e/stack/**`, `apps/desk-web/playwright.stack.config.ts`, `apps/desk-web/src/state/{store.tsx,reads.ts,routeKeys.ts,connections.ts}`, `apps/desk-web/src/mocks/ratelimit.ts`, `apps/desk-web/src/__tests__/data/**`, `services/desk-api/src/ratelimit.rs`.

Another session's file may be mid-edit and fail to compile. If `cargo check` fails in a file you do not own, wait three minutes and retry twice before reporting it; never "fix" it.

## Build and test
- Rust: `export PATH="$HOME/.cargo/bin:$PATH" DATABASE_URL=postgres://localhost:5432/desk_dev CARGO_BUILD_JOBS=2 DESK_FIXTURES_DIR="$PWD/fixtures" DESK_STRATEGIES_DIR="$PWD/strategies" CARGO_TARGET_DIR="$PWD/target/bd"`. All Rust agents of this round share `target/bd`; builds wait on its lock, which is expected. `cargo check -p <crate> --locked` before `cargo test -p <crate> --locked`.
- Python: `cd services/research-worker && uv run --frozen pytest -q && uv run --frozen ruff check . && uv run --frozen mypy src`.
- Web: `cd apps/desk-web && pnpm typecheck && pnpm test`. A type error in `src/api/client.ts` about operations missing from the route table comes from another session's `schema.d.ts`; report it, do not fix it.
- Migrations for this round start at `0028`; one number per task prompt. Follow `.claude/skills/new-migration`. Do not regenerate `contracts/db/schema.sql`.
- No test may contact a real Alpaca, Groq or other external host. No secrets: never read `deploy/secrets/` or `deploy/.env`.

## How to work
- For each finding: read the cited code and confirm the defect. A reviewer can be wrong: "not a defect, because…" is a valid result. Write the failing test first, then the fix, keep the test.
- Fail closed. Never loosen a gate, a limit or a threshold. Risk-reducing orders (stops, exits, cancels, flatten) must never be blocked by a fix.
- Fixture determinism stays byte-identical: after a storage change run `cargo test -p storage --locked --test economics` and the receipt vectors.
- Money is Decimal / Python Decimal / TS strings. Pure crates take time as a parameter.

## Report (final message)
Per finding ID: `fixed` / `not a defect` (why) / `partly` / `not done`; files changed; the test that covers it; commands run with pass/fail counts; requests for other owners (file, exact change); `CONTRACT ISSUE:` and `BLOCKER:` lines. A truthful partial report is what the lead needs.

## Rulings for this round
1. **Tape kinds (G2).** Stored role events keep the seven stored kinds (`Observe, Decision, Order, Buy, Sell, Gate, Review`); `Plan, Dissent, Asked, Answered` exist only in the projected transcript. No migration widens the CHECK. A role's output may carry only kinds a role may store; the worker validates that so the gateway's repair turn runs, and the API answers 422 `VALIDATION`, never 500.
2. **Automatic execution (Ennead_10).** It is the existing paper authority `auto_paper`, shown as "Automatic execution". The seeded mandate, fixtures and golden vectors do not change. In the live book the app never toggles authority from the Desk: that control links to Live access. Nothing in this round touches live gating.
3. **No calibration for Market runs** is the owner's open decision. Do not inject a scoring source.
4. **The app shows server data.** Anything the mock computes in the browser (holdings, P&L, net result, phases) comes from the run snapshot, receipt and mandate the app already reads. Money stays a string.

## Addendum (16:20 ET): ownership handed over
The v8 lead and the web/stack session stepped back and handed their paths to this round's lead (`docs/superpowers/specs/live/HANDOFF.md`). A wave-2 agent's task prompt may therefore name paths listed above under "v8 lead" or "Web data layer": the task prompt wins. Still not ours: the Autonomous-team paths, and three agents of the old lead still running in worktrees (S0 exits-only LiveMode, S1 `crates/brokers`, S5 `golive.tsx`/`guard.tsx`): nobody in this round edits `crates/brokers/**`, `crates/domain/src/live.rs`, `apps/desk-web/src/screens/{golive,guard}.tsx`, or changes the live gate conditions. Wave-2 Rust agents use `CARGO_TARGET_DIR="$PWD/target/bd2"`. User decisions that bind every agent are in HANDOFF.md §3 (notably: the live strategy rule stays structural; with the operator flag off the live supervisor is exits-only).
