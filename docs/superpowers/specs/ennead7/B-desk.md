# Ennead_8 · Area B: Desk screen (decisions first)

Designer B, 2026-12-01; revised the same day onto A's data and the rulings.

**Build target.** Ennead_8: `docs/design/ennead-v8-reference.html` and `apps/desk-web/src/styles/ennead8.css` (`01-v8-addendum.md`). v7 is superseded.

**Authority.** `03-rulings.md` wins, then `A-data-contracts.md` on data (§4.5 `getAttention`), then `02-reconciliation.md`. Line numbers below refer to v8.

**Inputs.** `00-delta-inventory.md`, the current `apps/desk-web/src/screens/desk*`, `room/Side.tsx`, `room/Room.tsx` and `__tests__/desk/*`.

## 1 Scope

The `#desk` route only. The v8 desk (same structure as v7) replaces the v3 desk: the briefing hero, attention row, four KPI tiles, equity and radar column, crew feed and mandates column. In DOM order:

1. **`section.card.strip`**: five stats and a "New research run" button.
2. **`div.deskq`**: two columns.
   - Left: the decision queue. When it has items, a `qhead` (title, "N of M", prev/next) and the current item. When it is empty, `section.card.clear`.
   - Right: "What the crew is watching": a 9-cell crewgrid, then "Next triggers".
3. **`div.panels`**: the equity plot (unchanged) and the Opportunity radar card (shorter subtitle).

Addendum items owned by B:
- **#4.** On phones the strip is a 2-column grid, `.grow` is hidden and the button spans both columns. `.qhead h1` is 20px. This is CSS only: B keeps the DOM order stats → `span.grow` → `button.btn` so the grid lands right.
- **#10.** At ≤1100px, opportunity rows pin `.opp>.rank`, `.opp>.o-inst` and `.opp>.pill` to row 1. B keeps `Pill` as a direct child of `.opp` in `OppRows.tsx`, which it already is.

Out of scope:
- The CallCard internals (C, `room/CallCard.tsx`).
- The shell: `topstats`, `crewStates` and `markHTML` are unmodified (00 §Modified).
- `plot()` and `oppRows()` markup. Only the `.opp.c` CSS and the v8 phone rules change, and both arrive with `ennead8.css`.
- Contracts (A).

## 2 Mock sources

| Mock (v8) | Line | What |
|---|---|---|
| `desk()` | 1248– | Strip, queue or clear card, watch card, panels |
| `deskQueue()` | 1238 | Four kinds, in order: decisions, partial fill, paused mandates, staged models |
| `case 'deskNav'` | 1355 | `deskIdx += arg`; `desk()` clamps to `[0, n-1]` |
| `callCard(r, rankAt(r))` | 1002 | Embedded in the decision item; **C owns it**. Only its pending section renders here |
| `crewStates()`, `markHTML` | 735–736 | Unchanged |
| `activeRuns()`, `holdings()` | 869–872 | Unchanged; clear-card copy |
| `plot()`, `oppRows()` | 750, 763 | Unchanged markup |
| `case 'newRun'` / `'openRun'` / `'flatten'` / `'pause'` / `'planReset'` | 1130/1131/1136/1141/1359 | Actions reached from the desk |
| Ask "what needs me" | 1336 | Calls `deskQueue()` titles. E uses B's `deskQueueTitles` |
| Removed `briefing()` | v3 613 | Deleted with the v3 KPI tiles, attention row, "What the crew just said" and "Active mandates" |
| CSS | `ennead8.css` 460+, 617, 626–627, 646 | `.strip`, `.deskq`, `.qhead`, `.qitem`, `.clear`; the ≤1100px collapse; the phone strip grid; `.qhead h1`; `.opp>` pins |

## 3 DOM, classes, copy

"Quotes" are exact mock copy. **{braces}** are server values that replace mock literals.

### 3.1 Strip

```
section.card.strip[aria-label="Account at a glance"]
  div.stat > span.eyebrow "{Paper|Live} equity" + b {summary.equity}
  div.stat > span.eyebrow "Available" + b {summary.available}
  div.stat > span.eyebrow "Reserved" + b {summary.reserved}
  div.stat > span.eyebrow "Net after all costs" + b.pos|neg {smoney(summary.net_trade_contribution)}
  div.stat > span.eyebrow "Loss headroom today" + b {summary.daily_loss.headroom}
  span.grow
  button.btn[data-do=newRun] "New research run"          (default style, not primary)
```

- `EC()` follows the book.
- Loss headroom shows `daily_loss.headroom`, or "—" when absent. The mock prints the mandate limit; see §10.
- `pos`/`neg` comes from the string's sign (`isNeg`), with no arithmetic.
- The optional market-valuation stats (§10) come **before** `span.grow`.

### 3.2 Queue header (only when items exist)

```
div.qhead
  div > span.eyebrow[style=color:var(--violet-t)] "Needs you · {i+1} of {n}"
        h1[style="margin:4px 0 0;font-size:24px;font-weight:600;letter-spacing:-.02em"] {title}
  div.actions                                   (only when n > 1)
    button.rbtn[data-do=deskNav][data-arg=-1][aria-label="Previous item"] (disabled at 0) Icon prev
    button.rbtn[data-do=deskNav][data-arg=1][aria-label="Next item"]     (disabled at n-1) Icon next
```

### 3.3 Items (from `getAttention`, A §4.5)

```
decision → Title "Approve or decline a {paper|live} order"
  div.qitem
    section.card
      div.cardhead > div > h2 "Why the crew wants this trade" + small "{display_id} · {symbol} · {strategyLabel}"   (mock "KITE · Event continuation v3")
                   + button.btn.sm[data-do=openRun] "See it on the chart"
      div.pad[style=padding-top:4px;padding-bottom:4px] > per RunSnapshot.rationale_seqs (in order): div.feedmini > AGlyph(role)
        + div > b[style=color:agentColor] {actor} " " span.dim[style=font-size:11.5px] {HH:MM}   (no `mono`, unlike v3)
              + p > b[style=color:var(--text)] "{title}." + " {detail}"
    <DeskCallCard runId/>   (C)
unprotected → Title "Shares held without a confirmed stop"
  section.card.pad > div.listrow > AGlyph(7,'lg') + div > strong[style=font-size:16px] "{held_qty} {symbol} held · {confirmed_protective_qty} confirmed protected"
                                                       + small "The stop order is waiting on the gateway. {working_qty} shares are still working at {working_limit_price}."
                   + div.formactions > btn primary "Open the trade" (openRun) + btn danger "Flatten position" (flatten)
mandate_paused → Title "A mandate is paused"
  section.card.pad > div.listrow > AGlyph(0,'lg') + div > strong "New entries are paused on “{mandate_name}”" + small "The crew can research but cannot propose orders until you resume it."
                   + div.formactions > btn primary[data-do=pause][data-arg={mandate_id}] "Resume entries" + LinkTo "Open mandates" (mandates)
models_staged → Title "Model changes are staged"
  section.card.pad > div.listrow > AGlyph(4,'lg') + div > strong "{staged} agent has|{staged} agents have a staged model change"
                                                       + small "New runs keep using the published models until you test and publish."
                   + div.formactions > LinkTo primary "Review model routing" (models)
```

- `{strategyLabel}` is the existing `strategyLabel(proposal.strategy_version)` from `room/data.ts`, the same one `RunHead` uses.
- **Rationale rows** come only from `rationale_seqs`, which index the run's tape events. Title matching is not allowed (rulings §3). If `rationale_seqs` is empty, the card keeps its head and renders `Empty` "The crew's reasons are not in the record yet." (§10).
- **Unprotected item.** When `working_qty` is 0 or null, omit the second sentence of the `small`. "confirmed" in this copy refers to stop protection, not news (§7, vendor wording).

### 3.4 All clear (queue empty and the guard in §6 passes)

```
section.card.clear
  span.pill.mint > Icon check + "All clear"
  h2 "Nothing needs you right now."
  p.muted[style="margin:0 0 16px;max-width:60ch"] {copy}
  div.actions > (active ? btn primary "Watch the trade" openRun : btn primary "Start a research run" newRun) + LinkTo "Open Agent Room" room
```

The paragraph:
- **Active:** "{symbol} is in play" + (held ? " with {held} shares held" : ", the entry order is working") + ". The crew is managing it against the plan and will raise a hand here if a decision becomes yours."
- **Else, closed trades > 0:** "The last trade is closed and reconciled at {smoney(net)} after every cost. The crew is scanning for the next setup."
- **Else:** "No approvals are waiting and no shares are held."

### 3.5 Watch card

```
section.card
  div.cardhead > div > h2 "What the crew is watching" + small "{run.display_id} · {run.status}" + LinkTo "Agent Room" room ghost
  div.pad
    div.crewgrid[style="grid-template-columns:repeat(auto-fill,minmax(150px,1fr))"]
      9 × div.crewcell(.act)[style=--c:agentColor(i)] > AGlyph(i, act?'act':'') + div[min-width:0] > b {SHORT_ROLE[i]} + small {word}
    div.eyebrow[style="margin:16px 0 4px"] "Next triggers"
    per candidate (ALL): Row(l=span[font-size:13.5px] > b {sym} " " span.muted "· {strategy}", r=span.dim[font-size:12.5px] {valid_until ?? "—"})
```

- **Crew word.** The `small` shows the `STATE_WORD` ("Thinking", "Using a tool", "Done", "On watch", "Queued", "Waiting", "Answered") when the role is working or has no event yet. Otherwise it shows that role's last known event title.
- The run is chosen by `selectRunId(runs, ui)` (C, rulings §4).

### 3.6 Panels

```
div.panels[style="grid-template-columns:repeat(auto-fit,minmax(min(100%,480px),1fr))"]
  <EquityChart/>   (unchanged)
  Card "Opportunity radar" action=LinkTo "View all" opportunities ghost, sub "Ranked by risk-adjusted score" > <OppRows list={top 3} compact/>
```

## 4 Components and props

All paths are under `apps/desk-web/src/screens/`. No money arithmetic anywhere.

| Component | File | Replaces | Props / notes |
|---|---|---|---|
| `DeskScreen` (default) | `desk.tsx` | current | `<Strip/>`, then `div.deskq` > [`<Queue/>`, `<Watch/>`], then `<Panels/>`. `useLoad(['summary','runs','candidates','orders'])`. `orders` is kept for the flatten dialog's `OrderJournalItemX`. |
| `Strip` | `desk/Strip.tsx` (new) | `Kpis` | Reads `summary`; adds the §10 market-valuation stats. The button calls `startRun(env==='live', !!liveAccess?.live_ready)`. |
| `Queue` | `desk/Queue.tsx` (new) | `Briefing` hero and `AttentionItem` | Uses `useDeskQueue()` and `useDeskIndex()`. Renders `qhead` with the current item, `<AllClear/>`, a `Notice` or "Loading…". |
| `QueueItemBody` | in `Queue.tsx` | none | `{ item: DeskItem }`, switching on `kind`. |
| `ApprovalItem` | `desk/ApprovalItem.tsx` (new) | none | `{ runId; displayId; symbol }`. `useRun(runId)` for **the displayed item only**. Renders the Why card and `<DeskCallCard runId/>`. |
| `AllClear` | in `Queue.tsx` | `Briefing` active/closed/quiet branches | `{ active?: Run; held: number \| null; symbol: string }` plus `summary`. |
| `Watch` | `desk/Watch.tsx` (new) | `Briefing` crew half and `CrewSaid` | Reads `selectRunId`, `useRun` and `candidates`. |
| `Panels` | in `desk.tsx` | `grid2` column | `EquityChart` and `OppRows` unchanged. |
| `toDeskItems(att: Attention): DeskItem[]` | `desk/queue.ts` (new) | none | **Pure.** Maps A's `AttentionItem`s in server order and adds keys. |
| `deskQueueTitles(items: DeskItem[], env: 'paper'\|'live'): string[]` | `desk/queue.ts` | none | **Pure**; the single title table. E's Ask calls `getAttention` → `toDeskItems` → `deskQueueTitles` (rulings §4). |
| `useDeskQueue()` | `desk/queue.ts` | none | `useSharedRead('attention:'+accountId+':'+env, () => apiX.getAttention(accountId))` with `useRefreshOnMove(summary.watermark)`, the same pattern as `useEquity`. Returns `{ items, ready, error, guard }` (§6). No store edit needed. |
| `useDeskIndex(items)` | `desk/queue.ts` | none | Selection by key (§7). Module state like `useFilter`; reset by `resetDeskUi()`. |
| Deleted | `desk/Briefing.tsx` | none | Keep the `data.ts` exports used elsewhere (`FILTERS`, `useFilter`, `zoned` for opportunities; `EquityChart` for performance). Delete `countWord` and `dissentTopic` only if nothing imports them. |

```ts
type DeskItem =
  | { kind: 'decision'; key: `decision:${string}`; runId: string; decisionId: string; displayId: string; symbol: string; expiresAt: string }
  | { kind: 'unprotected'; key: `unprotected:${string}`; runId: string; displayId: string; symbol: string;
      held: number; confirmed: number; working: number | null; workingLimit: string | null }
  | { kind: 'mandate_paused'; key: `paused:${string}`; mandateId: string; name: string }
  | { kind: 'entries_paused'; key: 'entries_paused' }      // only if A adds it (02 §2 gap 8); see §11 Q1
  | { kind: 'models_staged'; key: 'staged'; staged: number };
```

### 4.1 CallCard (C owns `room/CallCard.tsx`; B consumes it)

Per rulings §4 and 02 #1–3, C exports:
- `CallCard(p: CallCardProps & { context?: 'room'|'desk' })`
- `useCallCard(runId): { props: CallCardProps | null; loading: boolean; error?: string }`, which `Room.tsx` also uses
- `DeskCallCard({ runId })`, which is `useCallCard` plus `<CallCard context="desk"/>`.

B renders only `DeskCallCard`. B relies on:
- **Same terms everywhere.** The card reads C's draft store, keyed by `(decision_id, proposal_digest)` in sessionStorage and shared by the Room, the Desk and Ask. The desk therefore shows and approves the same `PlanPoint` and `terms_digest` as the Room. The desk has no chart, so `context='desk'` only suppresses drag handles.
- **Draghint copy stays exact,** including "…drag the Stop or Target 2 handle on the chart…". Target 2 is real (rulings §7), and "See it on the chart" sits just above it.
- **Live approve** opens C's `openLiveReview(runId)` (it reads the shared draft store), never a bypass. Negotiation is allowed in Live as in Paper, and every live gate still applies (rulings §7).
- **"Reset to the crew’s plan"** resets the draft of the card's decision, not `currentRun()`.
- **After an answer.** After a successful approve, decline or requote, C refetches `runs`, `summary` and `orders`. B's attention read refreshes on the moved `summary.watermark`. A requote yields a new run; the desk selects the decision item whose `runId` is the new run (§7).

## 5 Data needed

| Datum | Source (A's names) | Status |
|---|---|---|
| Queue items | `GET /v1/accounts/{accountId}/attention` (`getAttention`): `{account_id, environment, watermark, items: AttentionItem[]}`, ordered by the server | A §4.5 |
| Unprotected counts | `AttentionItem.unprotected.{held_qty, confirmed_protective_qty, working_qty, working_limit_price, symbol}` | A §4.5 |
| Staged count | `AttentionItem.models_staged.staged` (from `ModelRoutingSummary.staged`) | A §4.5 |
| Account-level pause | `{kind:'entries_paused', environment}` | 02 §2 gap 8, not yet ruled (§11 Q1) |
| All-clear guard | `summary.pending_approvals`, `summary.partial_fill_unprotected`, `summary.watermark` vs `attention.watermark` | exists / A |
| Why-card events | `RunSnapshot.rationale_seqs: int[]` → tape events by seq. Market runs fill it from the News analyst event and the strategy selection | A (rulings §3, §6.3) |
| Subtitle strategy | `strategyLabel(proposal.strategy_version)` | exists |
| Event time | `minuteLabel(room.clock.session_start, bar)` | exists |
| CallCard | C's `useCallCard` (`getPlanOptions`, `Decision.review`, `dissents`, `votes`) | C / A |
| Strip | `summary.{equity, available, reserved, net_trade_contribution, closed_trades, daily_loss}` | exists |
| Market valuation | `summary.market_valuation.{at_cost_lots, trades_without_final_receipt}` | in the OpenAPI; A regenerates `schema.d.ts` (02) |
| Resume a mandate / the account | `api.setMandatePaused({mandateId},{paused:false})` / `useActions().setEntriesPaused(false)` | exists |
| Flatten | `openFlatten(accountId, ordersItem)` with the `orders` item matched by `run_id` | exists |
| Crew states, last titles | `room.crew[].state`, `knownEvents(room)` | exists |
| Next triggers, radar | `candidates.items[].{sym, strategy, valid_until}` | exists |
| Clear-card active run | `runs` in `Accepted, Partial fill, Open, Exiting`; `run.shares_held`; `useRunSymbol` | exists |

## 6 States

- **Loading.** The strip shows "Loading…" until `summary` arrives. The queue shows `section.card.pad` "Loading…" until both `attention` and `summary` have loaded. **All-clear never shows while either is loading.**
- **All-clear guard.** Kept from v1 (rulings §3). All-clear requires all of:
  - `items.length === 0`
  - `summary.pending_approvals === 0`
  - `!summary.partial_fill_unprotected`

  If the watermarks differ, refetch both and keep "Loading…". If the watermarks are equal but the counts disagree with the items (decision count ≠ `pending_approvals`, or unprotected presence ≠ `partial_fill_unprotected`), show `Notice` "Something may need you. Refreshing…" and refetch once.
- **Error.** An attention error shows a `Notice` "{error}" and never all-clear. A strip error shows a `Notice` in `card.strip`. Watch and radar keep the existing `Notice` pattern.
- **Empty.** §3.4, with three branches. With no runs, the watch `small` is empty and the cells read "On watch".
- **Paper vs live.** Attention is read per book (`environment`). `EC`/`EW` follow `useBook().env`. C renders "Review live order".
- **Live locked.** The shell's locked `attn-item` sits above the screen. "New research run" and "Start a research run" go through `startRun`: toast "Live trading is locked. Finish live access setup first." and route to `golive`. Decision items still render, and the gate is enforced by C and the server (403 `LIVE_DISABLED`). The desk has no unlock control. Alpaca live has never been exercised against the real service.
- **Fixture vs Market.** Market decision items carry C's wall-clock countdown. `expires_at` orders them on the server. Market rationale comes from `rationale_seqs`, and Market copy obeys §7 vendor wording. Symbols are always server values.
- **≤1100px.** `.deskq` and `.qitem` are one column, and the `.opp>` pins apply.
- **Phone ≤760px.**
  - The strip is a 2-column grid, `.grow` is hidden and the button spans both columns (#4).
  - `.qhead h1` is 20px.
  - The watch crewgrid's inline columns override `.crewgrid`'s phone rule, which is mock behaviour.
  - `main` has 96px of bottom padding to clear the FAB (E).
  - Layout is verified in Playwright, not jsdom.

## 7 Interactions and accessibility

- **Selection by key.** `useDeskIndex` stores the selected key. If the key vanishes, it selects what now sits at the old index, clamped as in the mock. After a requote it selects the decision item whose `runId` is the new run. This prevents a different run's Approve from sliding under the pointer unannounced.
- **Prev/Next.**
  - `button.rbtn` with `aria-label="Previous item"` / `"Next item"`, disabled at the ends.
  - If the pressed button disables, focus moves to the other nav button.
  - If the nav unmounts, focus moves to the first focusable element of the new item, or the clear card's primary button.
  - No `tabIndex` on the `h1` (parity). No arrow-key bindings.
- **Announce** through `shell/announce.ts`:
  - On a change: "Needs you · {i+1} of {n}: {title}".
  - On emptying: "All clear. Nothing needs you right now."
  - Not on first render. No `aria-live` in the desk markup.
- **Headings.** The queue title is the `h1`. The all-clear state has an `h2` only, as in the mock (§11 Q3).
- **Actions.**
  - `openRun(runId)`.
  - `openFlatten` (book slice, import only).
  - "Resume entries" is busy-disabled while in flight, then refetches `mandates` and `summary` (attention follows the watermark) and toasts "Entries resumed".
  - Every button keeps its `data-do`/`data-arg`.
- **Vendor wording (rulings §5).**
  - No UI-composed string on the desk says "issuer" or "confirmed" about vendor news.
  - The desk composes no news copy of its own. Rationale rows render server titles and details verbatim, as plain text.
  - Fixture runs keep the mock copy.
  - The test in §8 enforces this.

## 8 Tests to write first

**Harness.** Use the shared v8 loader `__tests__/ennead-ref.ts`, which the lead repoints at v8 with `matchMedia`/`scrollIntoView` stubs. B drops any local loader. `__tests__/desk/helpers.tsx` keeps `driveWorld`, `referenceState`, `canon` and `sameMarkup`, and gains `stripCallCard(html)`.

Files under `apps/desk-web/src/__tests__/desk/`:

1. **`desk.test.tsx`** (rewrite). v8 `#main` parity via `sameMarkup`.
   - States:
     - `pending`: 1 of 1, no nav.
     - `two-pending`: nav shown, prev disabled.
     - `partial`: also present with `S.alert=false`.
     - `paused`: `mandates[0].paused`.
     - `staged`: `S.drafts`, covering 1 and 2 for the plural.
     - `active`, `closed`, `quiet`.
     - dark theme.
     - live book (`toLiveBook`).
   - `section.callcard` is removed from **both** sides, because C tests it. B asserts exactly one `section.callcard` sits inside `.qitem`.
   - Phone: the same states rendered with `matchMedia('(max-width:760px)')` true still match the DOM.
2. **`queue.test.ts`** (pure).
   - `toDeskItems` keeps server order and gives each item its key.
   - `deskQueueTitles(items,'paper'|'live')` returns the exact titles, including the plural rule.
   - Guard: never all-clear while loading; watermark mismatch → loading; count mismatch → `Notice`.
   - Key selection: an item removed before, at or after the selection; requote re-select; clamp.
3. **`rationale.test.tsx`.**
   - Why rows follow `rationale_seqs` order exactly.
   - An empty `rationale_seqs` renders `Empty`.
   - A fixture run whose events carry the four mock titles but whose `rationale_seqs` is empty renders **no** rows. This proves there is no title-match fallback.
4. **`vendor-wording.test.tsx`** (rulings §5; extends D's test to the desk).
   - Market world: a decision item plus a snapshot whose News analyst rationale event is `vendor_reported`, with no unprotected item.
   - Assert that `#main` text, minus `section.callcard` (C's test covers it), matches neither `/\bissuer\b/i` nor `/\bconfirmed\b/i`.
   - Also assert that `deskQueueTitles` and every desk copy constant except the unprotected-stop strings contain neither word.
   - Fixture world: the mock copy is unchanged (parity in test 1).
5. **`behaviour.test.tsx`** (extend).
   - prev/next changes the header, announces and moves focus correctly.
   - "Resume entries" calls the right API and the item leaves.
   - "Flatten position" opens the flatten dialog.
   - "See it on the chart" and "Watch the trade" go to the Room with `runId` set.
   - "New research run" in a locked live book toasts and routes to `golive`.
   - A desk approve in the live book opens the live review (C's `DeskCallCard` stubbed if it is not ready).
6. **`watch.test.tsx`.** Crew word vs title; all candidates; null `valid_until` shows "—".
7. **`strip.test.tsx`.**
   - Sign class; headroom "—".
   - Market-valuation stats appear only when the summary says so, and come before `.grow`.
   - The button is the strip's last child (#4).
   - No `Number()` on money.
8. **`opportunities.test.tsx`.** The radar subtitle; `.pill` is a direct child of `.opp` (#10).
9. **`real.test.tsx`, `equity.test.tsx`.** Keep, updating selectors.

**e2e (owned by E).** B sends the `31-desk` spec content and the §10 rows to E. It covers:
- 1280, 1024 and 390×844 viewports
- the `.deskq` and `.qitem` columns
- the phone strip grid with the button spanning both columns
- the `.opp>` pins at ≤1100px

## 9 Owned paths for dev

B owns exactly:
- `apps/desk-web/src/screens/desk.tsx`
- `apps/desk-web/src/screens/desk/**`
  - New: `Strip.tsx`, `Queue.tsx`, `ApprovalItem.tsx`, `Watch.tsx`, `queue.ts`.
  - Deleted: `Briefing.tsx`.
  - Edited: `data.ts`.
  - Untouched unless a test forces a change: `EquityChart.tsx`, `OppRows.tsx`, `CandidateDialog.tsx`, `DeskHead.tsx`, `SignedOut.tsx`.
- `apps/desk-web/src/__tests__/desk/**`

Requested from others:

| Path | Owner | Need |
|---|---|---|
| `room/CallCard.tsx`, `room/Room.tsx`, `room/uiState.ts` (`selectRunId`), `room/data.ts` | C | §4.1 exports; `selectRunId` |
| `__tests__/ennead-ref.ts` | lead | the shared v8 loader |
| `src/mocks/**`, including `mocks/handlers/desk.ts`; `api/client.ts` `getAttention`; `schema.d.ts` | A | `getAttention` fixtures: two decisions, unprotected, paused, staged; `rationale_seqs`; a Market vendor-news snapshot |
| `apps/desk-web/e2e/**`, `tests/ui-parity/**` | E | the `31-desk` spec and the §10 rows |
| `screens/book/FlattenDialog.tsx` | book slice | import only |
| `main.tsx` (`ennead8.css`) | lead (§8 cutover) | none |

## 10 Deviations from the mock and why

| id | Mock | App | Why |
|---|---|---|---|
| desk-loss-headroom | `m.dayLoss` | `daily_loss.headroom`, or "—" | Server value; a missing limit is not $0.00 (R5-10). Replaces `desk-daily-loss-empty`. |
| desk-market-valuation | no slot | before `.grow`: `div.stat` "Carried at cost" / "{n} Market lot(s)" when `at_cost_lots>0`; "Not yet receipted" / "{n} Market trade(s)" when `trades_without_final_receipt>0` | FIX-MKT2 disclosure survives the KPI removal. Existing classes. Replaces `desk-market-valuation`. |
| desk-reset-label | v3 "resets 16:00 ET" | dropped | The v8 strip has no footer. |
| desk-partial-alert-pref | always queued | always queued; `show_exposure_alerts` no longer gates it | A safety item; v8 ignores `S.alert` (§11 Q2). |
| desk-partial-copy | fixed 16/0/24/$50.05 | A's counts; the second sentence is omitted when nothing is working | Server data. |
| desk-allclear-guard | clear when `deskQueue()` is empty | also needs both reads loaded, matching watermarks and counts; else "Loading…" or a `Notice` | No false "Nothing needs you" (rulings §3). |
| desk-rationale | four fixed titles | `RunSnapshot.rationale_seqs`; `Empty` "The crew's reasons are not in the record yet." when it is empty | Market runs emit no fixture titles; no title matching (rulings §3). |
| desk-subtitle-strategy | "KITE · Event continuation v3" | `{symbol} · {strategyLabel}` | Server data. |
| desk-next-trigger-null | `c.valid` always set | "—" when null | The contract allows null. |
| desk-mandates-card / desk-crewfeed | v3 cards | removed | Follows v8. |
| desk-plan-reset-run | `planReset` on `currentRun()` | on the card's decision draft (C) | Mock bug with several decisions queued. |

## 11 Open questions

1. **Account-level pause (lead, A).** 02 §2 gap 8 proposes `AttentionItem{kind:'entries_paused'}`, one item with copy "New entries are paused on “All mandates”" that resumes via `setEntriesPaused(false)`. Is it adopted? If not, the server's per-mandate items are shown as served.
2. **`show_exposure_alerts` (lead).** Retire the preference, or keep it for other surfaces?
3. **The all-clear state has no `h1` (lead).** Accept, as in the mock, or promote `.clear h2` to an `h1` (a deviation)?
4. **Staged scope (A).** Confirm that `models_staged.staged` is counted per book (02 §2 gap 9).
