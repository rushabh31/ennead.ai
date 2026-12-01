# Ennead parity pass: rules for every slice

Read `CLAUDE.md`, then `docs/superpowers/plans/2026-11-30-ennead-screen-brief.md` including its addendum (final data shapes and hooks). The screens are ported; this pass makes the app pass the Playwright comparison against the reference for your routes and leaves the unit suite green for your files.

## The harness (do not edit `apps/desk-web/e2e/**`, `playwright.config.ts` or `tests/ui-parity/**`)
Run from `apps/desk-web`:
```
pnpm exec playwright test --project=structure --grep '\[<route>\]' --reporter=line
pnpm exec playwright test --project=flows-app --grep '<flow name>' --reporter=line
pnpm exec playwright test --project=a11y-app --grep '\[<route>\]' --reporter=line
```
Test names are `[route][theme][env][width]` (themes light/dark; env paper/live where live is the locked live book; widths 1440, 1320, 1180, 1100, 760, 420). Each structure cell checks the DOM skeleton, landmark boxes and a screenshot diff. The app runs on its mock dev server (`VITE_MOCK=1`); the reference is `docs/design/ennead-reference.html`. Other agents run the same harness at the same time: read failures from your own command's output, never from shared files under `tests/ui-parity/results`, never kill other Playwright or Vite processes, and keep `--workers=2`.

## What to do
1. Run the structure cells for each of your routes. For every DOM-skeleton difference, fix the app so it emits the reference's structure (tag, classes, roles, aria, text), unless the difference is a listed deviation. Then boxes, then screenshots.
2. Run the flow specs that touch your routes (`e2e/30-flows.spec.ts`) and the a11y cells; fix the app.
3. Fix or retire the unit tests in `src/__tests__` that fail because of your slice. Old Vector-era cases in `src/__tests__/f1` and `f2` for your screens are retired (remove the case). Your own slice's tests must pass: `pnpm exec vitest run src/__tests__/<slice>`.
4. A difference you cannot or must not remove (server data the real backend does not produce, copy that would be untrue with real routing, a reference bug) goes in your report as a deviation: route, element, reference text or markup, app text or markup, reason. Do not edit `DEVIATIONS.md`; the lead records them. Do not weaken the harness or add masks.

## Rules
- All rules of the screen brief still hold: no money arithmetic in the UI, `ennead.css` untouched, no new dependencies, no cargo, no `make dev-db`, no git commit.
- Edit only the files your task lists. If a fix needs a file you do not own, describe the exact change in your report instead.
- Finish with `pnpm typecheck` clean for your files and your slice's unit tests green.

## Report (final message)
Files changed; for each route the structure result as `pass/total` before and after; flows and a11y results; unit test counts; deviations (as in item 4); changes needed in files you do not own; `BLOCKER:` lines.
