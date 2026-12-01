# Ennead screen port: rules for every screen slice

Read `CLAUDE.md` first. The UI reference is `docs/design/ennead-reference.html` (CSS lines 11-515, JS 538-1116). The mapping of every element to server data is `docs/superpowers/plans/2026-11-30-ennead-mapping.md` (section 1 has one table per screen; section 4 has the frontend rules).

## What "done" means for a slice
Each screen you own renders the same DOM (tags, class names, attributes, copy, order) as the mock's function for that route, in light and dark, paper and live, for every state the mock can show, with values taken from server data through the app's store. Every button, form, dialog and keyboard interaction the mock has on your screens works against the mock dev server.

## Foundations already in place (do not edit; report problems instead)
- `src/ui/primitives.tsx`: `Icon`, `Pill`, `EnvPill`, `Btn`, `LinkTo`, `Field`, `Input`, `Select`, `Card` (with `sub`), `Head`, `Row`, `Table` (`numCols`, `data-label`), `Badge`, `Pair`, `Kpi`, `Notice`, `Empty`, `AGlyph`, `Mark`, `Tag`, `Spark`, agent colour tables. They emit the mock helpers' exact markup.
- `src/ui/format.ts`: `money`, `moneyStr`, `smoney` (decimal strings in, display out), `dt`, `clockAt`.
- `src/theme`: `useTheme()`, `useBook()` (`{env, setEnv, liveArmed}`).
- `src/shell`: `openDialog(title, body)`, `closeDialog()`, `toast(msg)`, `announce(msg)`; `routes.ts` has `names`, `groups`, `go()`.
- Data layer (agent FE-DATA, possibly still finishing when you start): `src/api/client.ts`, `src/api/types.ts`, `src/state/**` (store, `state/book.ts` `useBookData()`), `src/room/useRun.ts`, and the mock dev server in `src/mocks/**` with one handlers file per area. Read what is exported there when you start and again before you finish. If something you need is missing or still changing, put your data access behind one small adapter file in your slice (`src/screens/<slice>/data.ts`) typed to the mapping's shapes, so a later change touches one file, and list the gap in your report. Never add client-side money arithmetic to work around a gap.
- Test helper `src/__tests__/ennead-ref.ts`: `ennead({route, patch})` runs the reference in jsdom and returns `main()`, `act(action, arg)`, `dialog()`; `toLiveBook(state)` switches the reference to the live book. Do not edit it.

## Rules
1. No money, price or quantity arithmetic in the UI. `Number()` only for pixel geometry (candle positions, bar widths, chart paths). No ports of the mock's `receiptOf`, `economics`, `gates`, `holdings`, `markPnl`, `spendAt`: those values come from the server.
2. Keep the mock's `data-do` / `data-arg` attributes on buttons where the mock has them (the Playwright suite selects on them), but wire behaviour with React handlers.
3. Copy is the mock's copy, with these required deviations because live routing is now real: mock line 961 (live strip "This prototype simulates the broker..."), 915 ("simulated live broker"), 1098 ("This prototype simulates the broker. No real order is sent."), 759 (broker form notice), and the settings "Data store: This browser" row. Replace each with a truthful sentence and list the exact old and new text in your report so the lead can record it in `tests/ui-parity/DEVIATIONS.md`. "Reset workspace" is dropped.
4. Elements whose data the server does not produce (for example the mock's Target 2 at 51.10 and Plan v2 on runs where the real exit policy has none) render only when the data has them. Do not hardcode the mock's fixture story.
5. Accessibility as in the mock: the same roles, aria attributes, labels, focus handling and keyboard behaviour.
6. Tests first, in `src/__tests__/<slice>/`: for each screen and each important state, render the app screen with the mock dev server state that corresponds to a reference state and compare normalised markup with `ennead(...).main()` (normalise only what must differ: ids, clock text, and values listed as deviations). Add behaviour tests for every action. Retire the old Vector tests for your screens in `src/__tests__/f1` and `f2` (delete the cases for your screens; leave other slices' cases alone).
7. Other screen agents work in parallel in the same app. Edit only your slice's files. In `src/screens/index.ts` change only your own import lines. Keep each route's entry file at `src/screens/<route>.tsx` (helpers go in `src/screens/<slice>/`). Run your own tests with `pnpm exec vitest run src/__tests__/<slice>`; before finishing run `pnpm typecheck` and `pnpm test`, and if a failure is in a file you do not own, retry after a few minutes and report it if it persists.
8. No new dependencies, no edits to `ennead.css`, `vector.css`, `package.json`, lock files, `e2e/**`, `v2/**`. No cargo, no `make dev-db`, no git commit.

## Report (final message)
Files changed; commands with pass/fail counts; per screen: states covered and any markup you could not match (with the mock line); copy deviations (old and new text); data gaps (field, where it should come from); tests retired; `BLOCKER:` lines.

## Addendum (data layer landed): final shapes and hooks

The data layer is in and the contract is settled. `src/api/schema.d.ts` is generated from it; `src/api/types.ts` aliases the generated types. Screens written against earlier drafts must adapt:

- **Books:** `useBookData()` from `src/state/book.ts` returns `{env, setEnv, accounts: {paper, live}, account, liveAccess, liveReady, blockedReason, locked}`. Store: `byBook.{paper,live}`, `accountIds`, `refetch(keys, env?)`; load with `useLoad(keys, env?)`. `useActions()` has `setTheme`, `savePrefs`, `toggleWatch`, `setEntriesPaused`, `cancelWorking`, `refreshLive`. `useEquityHistory(range, anchor = 0)`.
- **Client:** `apiX.*` positional wrappers (see `src/api/client.ts`): live access (`getLiveAccess`, `putLiveAccessBroker/Limits/Authority`, `unlockLiveAccess`, `revokeLiveAccess`), `getAccountGuards`/`putAccountGuards`, `cancelWorkingOrders`, model routing (`listModelCatalog`, `getModelRoutingSummary`, `listModelRoutingPresets`, `stageModelRoutingPreset`, `discardModelRouting`, `publishModelRouting`), `getEquityHistory(accountId, range, anchor?)`, `getRunSnapshot(runId, env?)`.
- **Run:** `useRun(runId, enabled, reload, {onStatus?, onClosed?})` returns `room` (typed room projection) and `snapshot`; it no longer opens the receipt on close, the Room passes `onClosed`.
- **Guards:** a flat five-boolean body for GET and PUT; no `protected`/`locked` field. `LIVE_LOCKED_GUARDS` in `types.ts` names the three that the live book refuses to switch off (422).
- **Equity:** `dates[]`, `changes[]` (per day), and `anchor` with per-point `changes[]` and `change_pcts[]` (point i versus the pinned day; index 0 when none). The old `date_labels`, `since`, `deltas`, `delta_pcts` are gone.
- **Cancel working:** `{canceled[], skipped[]}`.
- **Model routing:** catalog and presets are `{items}`; stage returns `{preset, environment, staged, unchanged, skipped}`; discard `{environment, discarded}`; publish `{environment, published, failed}` and `published` is empty on any failure. Preset keys: `balanced`, `frugal`, `deep_thinkers`.
- **Room snapshot:** `pnl_by_bar` and `spend_by_bar` have 24 entries, null after `clock.bar`; `phases[].end_bar` and `lanes[].done_bar` are nullable; `transcript[]` exists; `expected_model_cost` is on `decision.review`. A per-bar quote array (`quote_by_bar[]` with `last`, `change`, `change_pct`) is being added for scrubbing: until it is in the generated types, read it through your adapter and never compute the change in the UI.
- **Summary / flatten:** daily-loss `reset_label` ("16:00 ET"); `FlattenPlan.market_session`; `FlattenPlan.cancel_leaves: [{intent_id, leaves_qty}]`.
- **Mock server:** `createMock({engine: 'ennead'})` (or `autoPace: true`); seams `mock.world`, `mock.advance(bar, runId?)`, `approveSeed`, `finishRun`, `failNext`, `hold`, `override`. It tells the reference's story (Target 2, plan v2, two dissents); the real server does not always, so screens still render those only when the data has them.
