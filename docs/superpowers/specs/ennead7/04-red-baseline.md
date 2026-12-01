# Ennead_8 red baseline (after the serial cutover)

Date 2026-12-01. Cutover applied per E-ask-shell.md §7 with v8 names: `main.tsx` imports `./styles/ennead8.css`; `ennead8-css.test.ts` added; `ennead-ref.ts` loads `ennead-v8-reference.html` with `matchMedia` and `scrollIntoView` stubs; `ennead-ref.test.ts` asserts `aria-label="Account at a glance"` and `Needs you · 1 of`; `e2e/env.ts` points at the v8 file.

## Commands (from apps/desk-web)
- `pnpm typecheck` (`tsc -b --noEmit`): pass, no errors.
- `pnpm exec vitest run --reporter=json` (full unit run): 412 tests, 373 passed, 34 failed, 5 skipped. 5 of the failing files are listed below; every other file is green.
- Cutover guards (`ennead8-css`, `ennead-css`, `ennead-ref` tests): 7 of 7 pass.

## Red files
| File | Failing | Expected | Area that fixes it |
|---|---|---|---|
| `__tests__/desk/desk.test.tsx` | 7 (states pending/partial/active/closed/quiet, dark, live book) | yes: v8 desk strip instead of briefing | B |
| `__tests__/room/parity.test.tsx` | 14 (every state) | yes: call card, roomtop, feed | C (call card, plan), D (roomtop, feed) |
| `__tests__/room/tape.test.tsx` | 1 (looking back at a closed run: phase, filter, transcript, steps, scrubber, hover) | yes: roomtop view switch | D |
| `__tests__/agents/studio.test.tsx` | 2 (light, dark) | NO | ESCALATE |
| `__tests__/agents/states.test.tsx` | 10 (roles 0-8, live book) | NO | ESCALATE |

`desk/equity.test.tsx`, `desk/opportunities.test.tsx`, `room/actions.test.tsx`, `shell/*`, `admin/*` and `book/*` are green at cutover. The table in E-ask-shell.md §7 lists some as expected red; they simply did not turn red under v8 (shell turns red when E lands).

## ESCALATE
- `agents/studio.test.tsx` and `agents/states.test.tsx` (12 tests): the v8 reference renders the Agents studio grid as `<div class="grid2 studiogrid" ...>` where the app emits `<div class="grid2" ...>` (first diff at offset 340 of the main markup). The Agents screen changed in v8 (class `studiogrid`), which the v7-based plan assumed was unchanged. No area currently owns `src/screens/agents/**` for this. Needs a ruling (likely add `studiogrid` to the studio grid, check for other agents deltas and the `ennead8.css` rule for it).

## Not run
e2e `structure` and `flows` (Playwright stack not started in this step).
