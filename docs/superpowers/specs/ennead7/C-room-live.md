# Ennead_8 · Area C · Agent Room live view (design, revision 2, 2026-12-01)

Designer C. Revision 2 rewrites the plan onto A's contracts and `03-rulings.md` (authoritative). The build target
is **v8**: `docs/design/ennead-v8-reference.html` and `apps/desk-web/src/styles/ennead8.css`. The v7 function names
below are unchanged in v8 (`01-v8-addendum.md`). Data names follow `A-data-contracts.md` §4.1–4.4, as A is revising
them for a real Target 2 (`target2`, `bounds.target2`, `reward_target2`). **A wins on data.**

## 1 Scope

In scope (mock functions):
- **Negotiable plan**: `stopOf`, `t2Of`, `planNums`, `planIssues`, `dragHandle`, `setPlan`, the pointer and keyboard
  listeners, and `planReset`. There are two handles, `.drag.stop` and `.drag.t2`; Target 2 is a real exit (rulings §7).
- **Redesigned `callCard`**: the quad with `crew proposed`, the risk:reward eyebrow, `.rr`, `.votes` with the issue
  overlay, `support · object · standby`, `.issues`, `.draghint`, the `.callbtn` buttons, and the live
  `approveReview` path.
- **Modified**: `chartMarkup` (plan levels, handles, `chartStatic` becomes `staticMode`), `ladderMarkup`, `sideCards`
  (with D's ThinkCard slot), `liveMarkup` (the view switch after the run head), `feedMarkup` (with D's
  `EvidenceBehind` slot), `refreshRoom`, `setHover`, and `room()` with the `.seg` switch.
- **v8 phone items #5, #6 and #7**: the run head grid, the room top bar grid, and the smaller `.drag`.
  These are CSS only; C keeps the DOM order they need.

Out of scope:
- **D**: the Story, Crew and Evidence bodies, plus `EvCard`, `EvidenceBehind`, `ThoughtRow` and `ThinkCard`
  (`room/views/`).
- **B**: the Desk queue (it renders my `DeskCallCard`).
- **E**: Ask (it calls my `applyPlanEdit`).
- **A**: contracts, Rust, the mock server and `api/client.ts`.
- **Not done in the client**: `planText`. Recorded text is never rewritten (§11).

Invariants:
- The browser never computes a loss, gap, reward, ratio or issue. A drag only selects one of the `PlanPoint`s the
  server sent.
- Only the human drags. An agent's text never moves a level.
- T1 re-validates every override, live included. Live gates (a)–(d) are unchanged.
- Alpaca live has never been exercised against the real service.

## 2 Mock sources

| Mock (v8) | App target |
|---|---|
| `planNums`, `planIssues` | server: `GET plan-options` → `PlanPoint` (A §4.1). No client equivalent |
| `dragHandle`, the listeners, `setPlan`, `planReset` | `room/DragHandle.tsx`, `room/negotiation.ts` |
| `callCard` | `room/CallCard.tsx` (moved out of `Side.tsx` and re-exported from it) |
| `chartMarkup` | `room/Chart.tsx` |
| `ladderMarkup`, `sideCards` | `room/Side.tsx` (renders D's `ThinkCard` after the call card) |
| `feedMarkup` + `evForEvent` | `room/Transcript.tsx` (renders D's `EvidenceBehind`) |
| `room`, `liveMarkup`, `setHover`, `refreshRoom` | `room/Room.tsx`, `room/ViewSwitch.tsx`, `room/uiState.ts` |
| `approveReview` | `components/ReviewDialog.tsx` |
| CSS (`.drag`, `.issues`, `.draghint`, `.zone span`, v8 phone rules) | `ennead8.css`, used as is |

## 3 DOM, classes, copy

`{…}` marks a server Decimal string, rendered with `money()` / `smoney(negate())`. `P` is the selected `PlanPoint`:
the draft's point, otherwise `PlanOptions.crew`. Before the grid loads, `P` falls back to the snapshot's crew terms:
`proposal` and `review`.

**View switch.** Inside `.roomtop`, the DOM order is: `<label>` (Run select), `.seg`, `<span class="grow">`, then
`button.btn` "New research run" as a **direct child**. This is the order the v8 phone grid (#6) places.
- The switch is `<div class="seg" role="group" aria-label="View">` with four
  `<button type="button" data-do="roomView" data-arg="live|story|team|evidence" aria-pressed>`.
- Their labels are `Live`, `Story`, `Crew` and `Evidence`.

**Run head (#5).** The DOM order is `.inst` (containing `.sigil`), `.grow`, the `.stat`s, then the Flatten
`button.btn` as a **direct child** of `.runhead`. RunHead already emits this order; a test pins it.

**Drag handle.** The handle is placed inside the chart's plot overlay. Only `top` is set inline, so the v8 phone
`right:2px` rule applies.
- Markup: `<button type="button" class="drag stop[ dragging]" id="drag-stop" data-drag="stop" style="top:{pc(yp(stop))}"
  aria-label="Stop at {stop}. Drag, or use the up and down arrow keys, to change it.">`.
- Content: the 10×12 svg (`M5 1L1.5 4.5h7zM5 11L1.5 7.5h7z`, `aria-hidden`) followed by `Stop`.
- The `t2` handle is the same, with `id="drag-t2"`, the text `Target 2` and `Target 2 at {target2}. …`.
- `{stop}` and `{target2}` are grid strings from `points[]`.

**Chart plan copy** (from `P` while pending, from `Decision.effective` and the plan levels after):
- zones: `Target 2 · +{P.reward_target2}` and `Risk · −{P.planned_loss}`
- tags: `T2 {P.target2}` and `STOP {P.stop_trigger}`
- ghost marker: `old stop {stop}`
- T1 (`T1 {t1}`) is not negotiable.
- **Target 2 fill** (A adds this: the tape event `exit.triggered` with `rule: "final_target"`, plus its fill; the mock
  has no reference state):
  - It counts as the exit event: zone labels and the STOP tag are hidden, the same as for the mock's other exits.
  - `pt` at `(xp(bar), {fill price})`.
  - Marker: placement and format of the mock's exit markers (`calc(yp(low) + 12px)`, `translateX(-50%)`, overlay
    group `exit`). Copy `Exit · target 2 · {qty} @ {fill price}`. Class `mk-t1`, the mock's profit-take colour; the
    red `mk-exit` would misread a winning exit.
  - Row `room-t2-exit-marker`.

**Call card (pending), in order:**
1. `section.card.callcard[aria-label="Decision for you"]`, containing:
   - the eyebrow `Your call · Portfolio planner asks`
   - `.count`: `expires {HH:MM}` / `expires in {m:ss}` / `expired`
2. `.terms`: `Buy <em>{qty} {symbol}</em> at up to {limit}?`. Below it, in dim text:
   `{Paper|Live} account · {mandate} · limit order, day only`.
3. `.quad`:
   - `Cash to reserve` `{review.cash_reservation}`
   - `Stop trigger` `{P.stop_trigger}`, plus `<em>crew proposed {crew.stop_trigger}</em>` only when a draft exists
   - `Planned loss` `−{P.planned_loss}` with `<em>your limit {allowance}</em>`
   - `If it gaps to {P.stress_exit_price}` `−{P.stress_loss}` with `<em>your limit {stress}</em>`
4. Risk against reward:
   - Eyebrow: `Risk against reward · {P.risk_reward_label}` (a server string such as `1.4 to 1` or
     `under 1 to 1`).
   - `.rr`: `role="img"` with `aria-label="Planned loss {P.planned_loss} against {P.reward_total} if both targets
     fill"`.
   - The `.rr` holds three `<i>`, sized by flex `{planned_loss}`, `{reward_target1}` and `{reward_target2}`. The flex
     widths use Number() for drawing only.
   - Row below it: `−{planned_loss}` | `+{reward_target1} at T1 · +{reward_target2} at T2`.
5. Crew votes:
   - Eyebrow `Where the crew stands`.
   - `.votes`: nine `<span title="{role}" style="--v:{colour}">` glyphs.
   - Count line: `<b class="pos">{n} support</b> · <b style="color:var(--amber-t)">{m} object</b> · {k} on standby`.
   - **Overlay** (UI only; `RunSnapshot.votes` is never changed):
     - Start from the server stance: support green, dissent amber, standby `rgba(var(--ink),.3)`.
     - Then each `P.issues[i]` recolours `role`: red if `blocking`, otherwise amber.
   - `object` counts amber plus red.
6. `.issues`:
   - First, the standing objection. This is the first `RoomDissent` (`{role, severity, bar, on_plan, claim, topic,
     answer, summary}`) whose `on_plan` equals the current plan version and whose `bar ≤ sh`.
   - It renders as `<div class="issue">{AGlyph role xs}<span><b>{ROLE_NAMES[role]}:</b> {summary ?? claim}</span></div>`.
     If `summary` is null, the line shows `claim`.
   - Then one `.issue` per `P.issues`, with class `issue block` when `blocking`.
7. `.draghint`:
   - Without a draft: `<span>Negotiate it: drag the <b>Stop</b> or <b>Target 2</b> handle on the chart and watch these
     numbers and the crew’s view update.</span>`
   - With a draft: `<span>You changed the crew’s plan.</span><button type="button" class="btn sm ghost"
     data-do="planReset">Reset to the crew’s plan</button>`
8. `Notice bad` with the gate text, only when there is a gate and no issue is `blocking`. The 409 and 422 texts from
   §6 use the same slot.
9. Buttons:
   - `.callbtn yes` with `data-do="approve|approveReview"`. It is disabled when:
     - there is a gate, or `P.blocking` is true, or the run is busy, or the card is expired
     - **a stored draft exists but the grid has not loaded** (the crew terms are never approved in place of a draft)
   - Its copy is `Approve paper order` / `Sends the limit order to the paper gateway now.`, or `Review live order` /
     `Opens the final terms. Nothing is sent yet.`
   - `.callbtn no` (Decline): `Nothing is sent. The {spend.settled} of research stays with the run.`
10. `Get fresh terms` (Market, expired), then `If this expires, nothing is sent.`

**Side order:** CallCard, then D's `<ThinkCard d sh onAllAgents={() => setRoomView('team')}/>`, Trade plan, Why this
strategy, Challenger’s dissent.
- Ladder rungs:
  - `Target 2 · sell {qty}`, `{P.target2} · +{P.reward_target2}`
  - `Stop · sell all`, `{P.stop_trigger} · −{P.planned_loss}`
  - after v2: `Old stop`, `{stop}`
  - after the Target 2 fill: `Target 2 · sell {qty} ✓`, mirroring the mock's `Target 1 · sell 25 ✓`. Row
    `room-t2-ladder-filled`.
- The "thesis ends if" bullets are the server's `plan.invalidations`, not rewritten.

**History card after a Target 2 fill:** `<b>You approved the {paper|live} order at {HH:MM} ET.</b> Target 2 filled at
{HH:MM} ET.` This replaces `The crew manages exits under Plan v{n}.` For an auto run, the existing auto sentence
stays. Row `room-t2-history`.

**Transcript `.fdetail`:** the `Evidence` kv cell is removed. `<EvidenceBehind d e cards/>` from D sits between
`.kv` and `<details>`.

**Live review dialog:** the same rows as today. `Stop trigger`, `Planned loss` and `Gap-loss scenario` read `P`, and
the dialog also shows `Target 2 {P.target2}` only when a draft exists. That last row is a deviation, §11.

## 4 Components and exports

```ts
// room/ticks.ts: decimal-string helpers, no floats, no money arithmetic
export function sameDecimal(a: string, b: string): boolean;          // "49.6" == "49.60"
export function compareDecimal(a: string, b: string): -1 | 0 | 1;     // scaled BigInt
export function absDiffScaled(a: string, b: string): bigint;          // |a − b| in a common scale; for ranking nearness only
export function isDecimalString(s: string): boolean;                 // validates typed input before any compare

// room/negotiation.ts
export interface Draft { stop: string; target2: string | null }      // grid strings
export interface PlanOverride { stop_trigger: string; target2: string | null; terms_digest: string }  // A §4.2
export interface Negotiation {
  options: PlanOptions | null; loading: boolean; error: string | null;  // grid fetch error (server message)
  editable: boolean; notEditableReason: string | null;                 // from PlanOptions
  stops: string[]; targets: string[];                                  // distinct grid values, ascending
  draft: Draft | null;
  point: PlanPoint | null;          // the selected point (draft or crew); null only before the first grid
  conflict: PlanPoint | null;       // `current` from a 409, shown until the grid refetch lands
  blocked: boolean;                 // point?.blocking
  override: PlanOverride | null;    // null when no draft or the draft equals the crew
  setDraft(kind: 'stop' | 't2', price: string): void;   // price must be a grid value
  nudge(kind: 'stop' | 't2', step: 1 | -1): void;
  reset(): void;
}
export function useNegotiation(runId: string | undefined): Negotiation;
/**
 * The one place a typed price becomes a grid point. Decimal-string comparison over `points[]`, no float maths.
 * It holds the other axis at the current draft value (or the crew's) and searches the matching slice of the
 * cross-product.
 *  - exact: a point whose value for `kind` is sameDecimal to `price`
 *  - out_of_bounds: price < min or > max → the point at that bound, with `bound`
 *  - off_grid: inside bounds but not on a step → the nearest point by absDiffScaled; a tie goes to the lower price
 */
export type GridResolution =
  | { exact: PlanPoint }
  | { nearest: PlanPoint; reason: 'out_of_bounds' | 'off_grid'; bound?: 'min' | 'max' };
export function resolveGridPrice(src: Negotiation | PlanOptions, kind: 'stop' | 't2', price: string): GridResolution | null;
// null: no grid loaded, `kind:'t2'` while bounds.target2 is null, or the price is not a decimal string

/** For E's Ask (E's signature). No network write: on an exact match it sets the draft; otherwise it changes nothing. */
export function applyPlanEdit(runId: string, kind: 'stop' | 't2', price: string):
  { ok: true; point: PlanPoint } | { ok: false; resolution: GridResolution | null; reason: string };
// E composes its answer text from `resolution` (nearest point and bound, labelled as the bound). C never clamps.

// room/CallCard.tsx (B §4.1)
export interface CallCardProps {
  d: RoomData; sh: number; t: Trade; neg: Negotiation;
  working: Working | null; stressLimit: string | null; busy: boolean;
  onApprove: () => void;            // reads neg.override itself; live → openLiveReview(runId)
  onDecline: () => void; onRequote?: () => void;
}
export function CallCard(p: CallCardProps & { context?: 'room' | 'desk' }): ReactNode;
export function useCallCard(runId: string | undefined): { props: CallCardProps | null; loading: boolean; error?: string };
export function DeskCallCard({ runId }: { runId: string }): ReactNode | null;   // useCallCard + <CallCard context="desk"/>

// room/DragHandle.tsx
export function DragHandle(p: { kind: 'stop' | 't2'; neg: Negotiation; yp: (n: number) => number;
  plot: () => DOMRect | null }): ReactNode;

// room/Chart.tsx: `staticMode?: boolean` (no .hit and no handles), `onCandle?` optional, `neg?: Negotiation`
export function focusChart(): void;                       // for D's evJump

// room/uiState.ts
export type RoomView = 'live' | 'story' | 'team' | 'evidence';
// UiState gains roomView: RoomView ('live') and crewSel: number | null (null)
export function setRoomView(v: RoomView, o?: { crewSel?: number | null }): void;
export function selectRunId(runs: Schemas['Run'][] | undefined, ui: UiState): string | undefined;

// room/data.ts
export function isAwaitingDecision(run: Schemas['Run'], decision: Schemas['Decision'] | null): boolean;  // state pending_approval

// components/ReviewDialog.tsx
export function openLiveReview(runId: string): void;   // reads the shared draft store and grid; shows P
```

- **`useCallCard`** owns the closures that today live in `Room.tsx` (lines 189–226): approve, decline, requote, busy,
  working and stressLimit. `Room.tsx` and `DeskCallCard` both call it, so there is one implementation.
  - After a success it refetches `['runs','summary','orders','activity']` and clears the draft.
  - A requote sets the new run id; B selects `approval:{newRunId}`.
- **`context="desk"`** never renders handles; the copy is unchanged.
- **Room seams.**
  - In a non-Live view, Room renders D's views with D's props (D §4). The run head and `AgentTable` render in every
    view.
  - When `roomView` changes, Room patches the tape: `filter: null`, and for Story also `view: null`.
  - `setHover` does nothing outside Live.

## 5 Data needed

| Datum | Source |
|---|---|
| The grid, the crew point and editability | `apiX.planOptions(decisionId)` → `PlanOptions{decision_id, proposal_digest, mandate_revision, editable, not_editable_reason, quantity, crew, bounds{stop, target2}, points[], computed_at}` (A §4.1) |
| Terms at a point | `PlanPoint{stop_trigger, target2, planned_loss, stress_exit_price, stress_loss, reward_target1, reward_target2, reward_rest, rest_kind, reward_total, risk_reward_label, issues[], blocking, is_crew, terms_digest}` |
| Issues | `PlanIssue{code, role, blocking, gate, text}`: Rust templates, rendered as is |
| Approve | `ApproveRequest.plan_override{stop_trigger, target2, terms_digest}` (A §4.2, revised for T2) |
| After approval | `Decision.effective` / `Decision.amendment`. The chart, ladder and history card read them; plan levels follow `effective` (A §4.4) |
| Standing objection | `RunSnapshot.dissents: RoomDissent[]` (`{role, severity, bar, on_plan, claim, topic, answer, summary}`): the first record with `on_plan` equal to the current version |
| Target 2 fill | tape event `exit.triggered` with `rule: "final_target"`, its fill (qty, price), `plan.levels[target2]`, `risk_now.final_target` (A) |
| Votes | the existing `RunSnapshot.votes`, plus the issue overlay (UI only) |
| Thoughts | D's `ThinkCard` over `RunSnapshot.thoughts` |
| Evidence behind a line | D's `useRunEvidence(runId, bar, {enabled})` over `getRunEvidence`. Transcript sets `enabled` only while a row is open, so a closed transcript costs no GET; D provides the flag. Cards match a row when `EvidenceCard.event_seqs` contains the row's `seq` (the client inverts the list once) |
| Gate, expiry, Market countdown, mandate revision | existing `decision.gate_message`, `decisionExpiresAt`, `skewMs`, `run.mandate_revision` |
| Answer-event copy and the Abstained lane cut | server projection (A) |

Rules for using the grid:
- **Cache.** The grid is cached per `(decision_id, proposal_digest, mandate_revision)`. It is fetched only while
  `isAwaitingDecision`.
- **Refetch** happens on:
  - any SSE event for that run. Events in one tick are coalesced into one GET; a refetch requested while one is in
    flight runs once after it.
  - a change of `mandate_revision`
  - every 409 and 422 from approve
- **Draft store.** `sessionStorage['desk.planDraft:{decision_id}:{proposal_digest}'] = {stop, target2}`, with a
  module-level mirror and `useSyncExternalStore`. The Room, Desk, Ask and ReviewDialog share it.
  - When a new digest is seen, keys of other digests for that decision are deleted.
  - The draft is cleared on reset, on an approve, decline or requote success, and when the decision leaves
    `pending_approval`.
- **Lookup.** The grid is the full stop × target2 cross-product: 13 × 8 = 104 points on the fixture, or just the
  stops when `bounds.target2` is null.
  - `pointAt(options, stop, target2)` returns the point whose `stop_trigger` **and** `target2` are both `sameDecimal`
    to the draft.
  - `stops` and `targets` are the distinct values, each sorted with `compareDecimal`.
  - A drag on one axis keeps the other axis fixed.
  - If the draft has no match after a refetch, the draft is dropped. The polite region then announces
    `The crew’s plan changed. Your change was cleared.` (§11).

## 6 Negotiation flow

```
pointerdown .drag   → setPointerCapture, class dragging
pointermove (rAF)   → for the dragged kind, pick the grid value whose yp(Number(v)) is nearest the pointer
                      (Number for drawing only), then setDraft(kind, v). The handle, tags, zones, card and
                      ladder all re-render from the selected PlanPoint in the same frame. No request.
pointerup/cancel    → drop capture. A value equal to the crew on both axes clears the draft.
ArrowUp/ArrowDown   → nudge ±1 index in stops[]/targets[] (up = higher price), clamped at the ends. No request.
Approve (paper)     → approve(d, refetch, false, neg.override)
Approve (live)      → openLiveReview(runId) → rows from P → tick ack → approve(d, refetch, true, neg.override)
idempotency key     → keyOf(decisionId, 'approve:' + (override?.terms_digest ?? 'crew'))
T1 (Rust)           → recompute from the proposal plus the override; run every gate, live gates included
```

Outcomes:
- **200**: the draft is cleared, the existing refetch runs, and the announcement is
  `{Paper|Live} order approved. Entry submitted.`
- **409 `PRECONDITION_FAILED` with `current`**:
  - set `neg.conflict = current`, so the card shows the fresh point at once
  - put the server message in the Notice slot and refetch the grid
  - The user must click Approve again; the new `terms_digest` gives a new idempotency key.
- **422 `POLICY_REJECTED` (`LOSS_LIMIT`)**: show each `violations[].text` in the Notice slot, one line each. The draft
  is kept, and the grid is refetched (an account fact changed).
- **422 `VALIDATION`**:
  - off grid (`plan_override.stop_trigger`): refetch the grid, drop the draft, show the server text
  - "The plan can only be changed on a decision that waits for your approval.": the same handling
- **409 `REQUOTE_REQUIRED`, 410 `EXPIRED`**: the existing paths. The decision or digest changes, so the draft key
  lapses.
- **403 `LIVE_DISABLED`**: the existing gate Notice. The draft is kept.
- **Unknown outcome (no response, or 5xx)**: the existing `getDecision` probe.

Race and staleness: the digest covers the terms and the issue codes, so T1 catches any stale point. The client does no
staleness bookkeeping beyond the refetch triggers. SSE re-renders during a drag keep pointer capture: the keys
`drag-stop` / `drag-t2` are stable.

**Request budget** (`__tests__/data/request-budget.test.tsx`, RUNNING 80 a minute):
- Dragging and keys cost **zero** requests.
- The added load is one `planOptions` GET per pending decision per coalesced SSE batch. The run clock is waiting
  while a decision is pending, so few events arrive.
- The Desk adds one GET per pending item.

## 7 States

| State | Handles | Card |
|---|---|---|
| `editable` grid, `tape.mode==='live'`, `tape.view===null`, not `staticMode`, `roomView==='live'`, `context!=='desk'` | stop; T2 when `bounds.target2` is set | full pending card |
| Grid not loaded yet, no stored draft | hidden | crew terms from the snapshot, Approve enabled (no override) |
| Grid not loaded yet, stored draft exists | hidden | crew terms with `<em>crew proposed …</em>` withheld; **Approve disabled** until the grid loads and the draft resolves (or is dropped and announced) |
| Target 2 filled | hidden | history card with the T2 sentence; chart `Exit · target 2 …` marker; ladder `Target 2 · sell {qty} ✓` |
| Grid fetch failed | hidden (the last grid is kept if one loaded) | `Notice bad` with the server message; crew approval still possible (§11 `room-plan-grid-error`) |
| `editable:false` while pending | hidden | `notEditableReason` as a dim line under the draghint (§11) |
| Scrubbed or replaying | hidden | the card keeps the draft numbers |
| Auto-authorized | hidden | history card "No approval needed…" |
| Expired (countdown 0, or 410) | removed; any drag is cancelled | `This decision expired. Nothing was sent.`; Market shows `Get fresh terms` |
| Approved / declined | hidden | history card; chart and ladder use `Decision.effective` |
| Blocking point | shown | `.issue.block`, red glyph, Approve disabled, no duplicate Notice |
| Paper | | `Approve paper order` |
| Live, unlocked | shown (user decision) | `Review live order` → dialog with `P`; T1 checks the live limits |
| Live, locked (any of a–d missing) | shown | gate Notice, Approve disabled; 403 `LIVE_DISABLED` at the server regardless |
| Fixture run | | sim-time expiry checked at T1 only; the override is recorded (A amendment) |
| Market run | | 60 s wall-clock countdown; a requote makes a new run, so the draft lapses |
| Story / Crew / Evidence | none | not rendered by C (Story's call-card slot is D's) |
| Phone (≤ 760 px) | v8 small `.drag`, `touch-action:none`; pointer events cover touch | run head and room top use the v8 grids (#5, #6) |

## 8 Accessibility

- Handles are `<button>`s in tab order (stop, then T2). The `aria-label` carries the current grid price. ArrowUp and
  ArrowDown move one grid index and call `preventDefault`.
- On pointerup, and at the end of a key burst (on keyup), `announce()` once:
  `Stop {P.stop_trigger}. Planned loss {P.planned_loss}. {n} objections.` (`Target 2 {P.target2}. …` for T2).
  Reset announces `Back to the crew’s plan.`
- Focus survives SSE re-renders thanks to the stable ids. `.rr` keeps `role="img"` with its label. The `.seg` buttons
  use `aria-pressed` and the group label `View`.
- A disabled Approve always has its reason visible, in an issue or in the Notice.

## 9 Tests to write first

Vitest, under `apps/desk-web/src/__tests__/room/`, with fixtures from the shared v8 loader `__tests__/ennead-ref.ts`
(repointed by the lead; no local loaders):
- `ticks.test.ts`: `sameDecimal` and `compareDecimal`. A source scan of `ticks.ts`, `negotiation.ts`,
  `CallCard.tsx` and `DragHandle.tsx` forbids `parseFloat`, `toFixed` and arithmetic on money strings.
- `negotiation.test.tsx`:
  - drags and keys select grid points with zero requests
  - ArrowUp ×20 stops at `bounds.max`
  - returning to the crew value clears the draft
  - the sessionStorage round-trip works, and a new digest drops the old key
  - a draft missing after a refetch is dropped and announced
  - an SSE batch causes one refetch, and so does a `mandate_revision` change
  - handles are absent in replay, while scrubbed, for auto runs, when expired, with `staticMode`, outside Live, with
    `context="desk"` and with `editable:false`
  - the T2 handle is absent when `bounds.target2` is null
- `resolve-grid.test.ts` (104-point fixture grid from the mock server):
  - `resolveGridPrice` returns `exact` for `"49.6"` and `"49.60"`
  - `out_of_bounds` with `bound:'min'` / `'max'` and the bound's point
  - `off_grid` → the nearest point, with ties going to the lower price
  - `t2` keeps the current stop
  - `null` for no grid, for null `bounds.target2`, and for non-decimal input
  - a source scan of the resolver finds no `Number(` or `parseFloat`
- `apply-plan-edit.test.ts`:
  - `applyPlanEdit(runId, 'stop', '49.60')` sets the draft, with no fetch and no approve
  - a value off the grid or out of bounds returns `{ok:false, resolution}` and leaves the draft unchanged
  - `kind:'t2'` without bounds returns a reason
- `draft-before-grid.test.tsx`: when a stored draft exists and the grid is pending, Approve is disabled. Once the grid
  loads, the draft resolves and Approve enables; if the draft does not resolve, it is dropped and announced.
- `t2-fill.test.tsx`: a mock run where T2 fires renders:
  - the `Exit · target 2 · {qty} @ {price}` marker (`mk-t1`, group `exit`) with zone labels and STOP tag hidden
  - the ladder rung `Target 2 · sell {qty} ✓`
  - the history-card sentence
- `callcard.test.tsx`: the DOM against the v8 mock for the crew point and for a draft:
  - quad `<em>crew proposed …</em>`, the server `risk_reward_label`, three `.rr` segments, the T2 text
  - the vote overlay colours and the support/object/standby counts, with `RunSnapshot.votes` unchanged
  - the standing objection from `dissents`, `.issue.block`, both draghint forms, and the Notice suppressed when
    blocking
  - every money string equals the mock server's `PlanPoint`
- `approve-override.test.tsx`:
  - the body carries `plan_override{stop_trigger, target2, terms_digest}`, or none when there is no draft
  - the idempotency key follows the digest
  - 409 `PRECONDITION_FAILED` shows `current` and refetches
  - 422 `LOSS_LIMIT` lists the violations
  - 422 `VALIDATION` drops the draft
  - `REQUOTE_REQUIRED` and `EXPIRED` behave as before
  - ReviewDialog shows `P`, sends the override and `live_acknowledged`
  - a Desk approve in the live book opens the same dialog
- `use-call-card.test.tsx`: Room and `DeskCallCard` render the same terms and digest for one run; the refetch keys run
  after a success.
- `view-switch.test.tsx`:
  - the four buttons and `aria-pressed`
  - `setRoomView('team', {crewSel: 5})` sets both
  - filter cleared, and view cleared for Story; hover suppressed outside Live
  - run head and agent table present in every view
  - `selectRunId` cases
- `transcript-evidence.test.tsx`:
  - there is no `Evidence` kv cell
  - `EvidenceBehind` receives every card whose `event_seqs` contains the row's `seq`, including a card linked to two
    rows
  - no evidence GET is made while every row is closed
- `phone-dom.test.tsx`: the run head children order and `.btn` as a direct child; the room top order is label, `.seg`,
  `.grow`, `.btn`.
- `negotiation-budget.test.tsx` (reuses `helpers/budget`): a room minute with a moving run, 50 pointermoves and a key
  burst stays ≤ 80, and the moves add 0 requests.
- Update `parity.test.tsx`, `actions.test.tsx` and `tape.test.tsx` for v8.
- Playwright (new specs, rows sent to E): `e2e/32-plan.spec.ts` and `e2e/33-room.spec.ts`. They cover the drag flow
  and phone parity at 390×844 for Room Live (run head grid, room top grid, `.drag` size).

## 10 Owned paths for dev

- `apps/desk-web/src/room/**` **except** `room/views/**` (D). C does not create `room/ThinkCard.tsx`.
  - New: `room/CallCard.tsx`, `room/DragHandle.tsx`, `room/ViewSwitch.tsx`, `room/negotiation.ts`, `room/ticks.ts`.
  - Modified: `Room.tsx`, `Chart.tsx`, `Side.tsx`, `Transcript.tsx`, `RunHead.tsx`, `decisions.ts`, `uiState.ts`,
    `data.ts`.
- `apps/desk-web/src/components/ReviewDialog.tsx`.
- `apps/desk-web/src/__tests__/room/**` except `__tests__/room/views/**`.
- `apps/desk-web/e2e/32-plan.spec.ts` and `e2e/33-room.spec.ts` (new files, subject to `ownership.md`).

Not C's: `api/**`, `mocks/**`, `styles/**`, `__tests__/ennead-ref.ts`, `e2e/deviations.ts` and the rest of
`e2e/**` (E), `contracts/**`, `services/**`, `crates/**`.

## 11 Deviations from the mock (rows sent to E as text)

| id | Mock | App | Why |
|---|---|---|---|
| room-plan-text-not-rewritten | `planText` rewrites transcript, thoughts, dissents, evidence and the "close below" bullet | recorded text keeps the crew values; only the call card, ladder, chart and review dialog show the draft | the trace is append-only (rulings §1, A §11.4) |
| room-plan-draft-session | `r.plan` persists in localStorage | sessionStorage keyed by `(decision_id, proposal_digest)` | an unapproved draft is not a server fact |
| room-plan-grid-error | none | grid fetch failure: `Notice bad` with the server message, handles hidden, crew approval allowed | the grid is server data |
| room-plan-not-editable | none | `notEditableReason` dim line, no handles | the server can refuse edits on a pending decision |
| room-plan-draft-cleared | none | announcement `The crew’s plan changed. Your change was cleared.` | the grid moved under a draft |
| room-plan-no-target2 | the T2 handle is always present | absent when `bounds.target2` is null (strategies without a second target); draghint copy unchanged | real exit policy |
| room-plan-reward-rest | `+{t2} at T2` | when `rest_kind` is not `target2`, the third `.rr` segment and its text use `reward_rest` | the trailing exit is the true rest leg |
| room-live-review-target2 | the review dialog has no Target 2 row | `Target 2` row when a draft exists | the user must see every term they changed |
| room-plan-noise-threshold | a stop of 49.60 draws no objection (mock threshold 49.60) | A's threshold is the lowest low of the 10 bars to the proposal bar (49.54), so 49.60 shows `STOP_INSIDE_RECENT_RANGE` (Technical analyst, amber) and the vote count changes | the server rule is the real one |
| room-plan-t2-advisory-text | `…gives up {x} of modelled reward and pulls the score toward the runner-up.` / `…unlikely to fill before the 10:30 time limit.` | A's templates: `A final target of {t2} gives up {x} of modelled reward.` / `A final target of {t2} is beyond the move the model supports. It may not fill before the {time_limit_label} time limit.` | Rust templates, rendered as is |
| room-t2-exit-marker | no reference state (T2 never fills in the mock) | `Exit · target 2 · {qty} @ {price}`, exit-marker placement, class `mk-t1` | real final target (rulings §7) |
| room-t2-ladder-filled | no reference state | `Target 2 · sell {qty} ✓` | as above |
| room-t2-history | no reference state | history card `Target 2 filled at {HH:MM} ET.` in place of `The crew manages exits under Plan v{n}.` | as above |
| room-plan-draft-pending-grid | no reference state | a stored draft with no grid loaded yet: Approve disabled | a draft is never silently replaced by the crew terms |
| room-call-standby-count | `2 on standby` hardcoded | `{k} on standby` from votes | server data |
| room-risk-reward-label | (existing row) | **retired** for target2 strategies: the label is now the mock form with `reward_total`; kept only with `room-plan-reward-rest` | |
| carried | `room-live-review-footnote`, `room-developer-event-json`, `room-live-gateway-source`, `room-call-card-stress-missing`, `room-market-countdown` | unchanged | as before |

Votes follow the mock overlay (rulings §1), so no row is needed. A 409 or 422 reuses the existing gate Notice, so no
new row is needed for it either.

## 12 Open questions

1. **A.** Does `PlanOptions` carry `mandate_revision` changes on SSE, or must C watch `run.mandate_revision`? This
   spec watches both.
2. **Lead.** Ownership of `e2e/32-plan.spec.ts` and `33-room.spec.ts` in `ownership.md`.
3. **Lead.** Is `room-live-review-target2` acceptable, or should the T2 row be left out of the dialog?
4. **A.** The mock world needs a run where T2 fires, so `t2-fill.test.tsx` has data. The fixture's closes never reach
   51.10.

Settled: the grid is the full cross-product (A); `event_seqs[]` and `RoomDissent` are A's names; D provides
`useRunEvidence`'s `enabled` flag; `applyPlanEdit` uses E's signature.

BLOCKER: none. CONTRACT ISSUE: none. The `plan_override.target2` and `bounds.target2` names depend on A's revision.
Alpaca live has never been exercised against the real service.
