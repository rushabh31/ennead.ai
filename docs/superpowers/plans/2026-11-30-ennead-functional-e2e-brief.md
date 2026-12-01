# Functional end-to-end tests (Playwright): rules for both agents

Read `CLAUDE.md`, then the addendum of `docs/superpowers/plans/2026-11-30-ennead-screen-brief.md`. The app is `apps/desk-web`; the UI reference is `docs/design/ennead-reference.html`.

## What exists
`apps/desk-web/e2e/` has a parity harness: `20-structure.spec.ts` (DOM, boxes, screenshots per route, theme, book and width), `30-flows.spec.ts` (21 flows), `40-a11y.spec.ts`, helpers in `driver.ts`, `fixtures.ts`, `flows.ts`, `env.ts`, `global-setup.ts`. The app under test runs on its Vite dev server in mock mode (`VITE_MOCK=1`), where the mock server (`src/mocks`) plays a full backend with two books, an advancing run clock and state that survives a reload in sessionStorage. Read these before writing anything, and reuse their helpers by import.

Another agent (PAR-FINAL) is editing `src/**`, the existing `e2e/*.ts` files, `playwright.config.ts` and `tests/ui-parity/**` right now. **You do not edit any of those.** You create only new files:
- `apps/desk-web/playwright.functional.config.ts` (shared by both agents: whoever starts first creates it; it reuses `e2e/global-setup.ts`, sets `testDir: 'e2e/functional'`, `workers: 2`, reporter `line`, retries 0, a per-test timeout of 30 s, and writes artifacts under `test-results/functional`). If it already exists, use it as is.
- your own spec files under `apps/desk-web/e2e/functional/<your-area>/`, plus a helper file there if you need one.

Run with: `pnpm exec playwright test -c playwright.functional.config.ts e2e/functional/<your-area> --reporter=line`.

## What to test
Every feature and function a user can reach on your screens, as a user would do it: every button, link, form field, select, toggle, tab, dialog, keyboard shortcut and pointer interaction, with the result the reference promises. For each one assert the visible outcome (text, state, toast, dialog, navigation, focus, aria state) and, where the action changes data, that the change shows on the other screens that display it and survives a page reload. Cover: the happy path; validation and refusal paths (the toast or notice text); empty states; both books (paper and the locked live book, and the unlocked live book where the feature differs); both themes for anything theme-dependent; desktop (1440) and phone (390) widths for anything layout-dependent, including the bottom nav and stacked tables; keyboard-only operation of each interactive widget (tab order, Enter/Space, arrow keys, Escape, focus return after a dialog closes).

Derive expectations from the reference: read the mock's code for the screen (the function named after the route and its click/submit/change handlers in `docs/design/ennead-reference.html`) and the screen brief's addendum. Where the app deliberately differs from the reference, the differences are listed in `tests/ui-parity/DEVIATIONS.md` (being rewritten now) and in the screen brief; test the app's documented behaviour.

## Rules
- Tests must be deterministic: no fixed sleeps; wait on visible state. Use the mock's clock controls through the UI (play, pause, speed, scrub) or the helpers the existing flows use.
- Each test starts from a fresh mock world (clear sessionStorage before load) unless it is testing persistence.
- Selectors: roles and accessible names first, then the reference's classes and `data-do` attributes.
- Do not weaken a test to make it pass. A failing test is a finding.
- Do not fix the app. When a test fails because the app is wrong, keep the test, mark nothing as skipped, and record the finding. When a test fails because your expectation was wrong, fix the test.
- No new dependencies, no cargo, no `make dev-db`, no git commit. Do not kill other Playwright or Vite processes.

## Report (final message)
Spec files created with a one-line purpose each; total tests, passed, failed; and a findings list, most severe first, where each finding has: screen, what the user does, expected (with the reference line or brief section), actual, the failing test's name, and your best diagnosis of the cause with file and line in `src/`. Separate "app defect" from "mock server defect" from "reference ambiguity". List anything you could not test and why.
