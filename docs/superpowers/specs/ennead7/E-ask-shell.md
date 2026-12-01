# Ennead_8 · Area E: Ask the desk, shell, stylesheet cutover, parity harness

Designer E. Revision 2 (2026-12-01), remapped to A's data model as `03-rulings.md` requires ("A wins on data").

- **Build target:** Ennead_8, `docs/design/ennead-v8-reference.html`, sha256
  `41c90a0e0451aa49394f671183791da7819a890221c97d2d687623d4924c1863` (`01-v8-addendum.md`).
- **Inputs:** `00-delta-inventory.md`, `03-rulings.md` (authoritative), `02-reconciliation.md`, `A-data-contracts.md`
  §4, and the current app shell (`apps/desk-web/src/{App.tsx,shell/,ui/}`).
- **Stability:** Ask (`askAnswer`, `askRender`) is byte-identical between v7 and v8 (checked).

## 1 Scope

1. **Ask the desk.** Three entry points open the `Ask the desk` dialog (mock `askOpen`, `askRender`, `askSend`,
   `askAnswer`, `ASK_CHIPS`): the top-bar `.cmd` button, the **v8 floating `.fab` button**, and Ctrl/Cmd+K.
   - It replaces the `Jump to` palette: `SearchDialog`, `Palette`, `paletteMatches` and the palette's `New research
     run` action all go.
   - Typing a screen name still navigates. This is the mock's last fallback branch.
   - Every answer comes from a **deterministic client-side intent router** over A's endpoints. There is no LLM, no
     model text, and no money arithmetic in the browser.
   - Ask **never approves or declines**, never unlocks live access, and never sends a write that moves a trade. Its
     plan edit only sets C's client-side draft.
2. **Shell deltas.**
   - v7: the `.cmd` copy. Ctrl/Cmd+K and `case 'search'` now open Ask.
   - v8 (addendum items #1, #2, #3): the `.mbrand` phone brand in the top bar; the `.fab` Ask button, which is the
     only Ask entry point on phones because `.cmd` is hidden at ≤760px; and `hide-sm` on the "decisions waiting" chip.
   - Unchanged, checked: `render` (its only addition is `crewAfter`, D's effect), `modelClick`, rail, quick nav,
     `names`, `go`, `modal`.
   - `liveClick` `approveReview` belongs to C, through C's review dialog.
   - `newClick`: E handles only `askChip`, `askApply`, `askEvidence` and `askTeam`.
3. **Studio, v8 item #9:** add the class `studiogrid` in `screens/studio.tsx`. This is a one-class change.
4. **Stylesheet and reference cutover (§7).** The lead performs it in step L1, before the dev wave. E owns the
   harness files afterwards.
5. **Doc and deviation updates:** the mapping doc and `DEVIATIONS.md` (§11).

## 2 Mock sources (v8 line numbers)

| What | Line |
|---|---|
| `header.top`: `.mbrand`, `.crumb`, `.cmd` (copy `Ask the desk`), `#topstats` | 673–678 |
| `.fab` after `nav.bottomnav`, outside `.shell` | 683 |
| `topstats`: `<a class="chip attn hide-sm" href="#room">` | 739 |
| `syncChrome` fills `#mbrand` with `markHTML(null)+'<b>Ennead</b>'` | 1078 |
| `studio()`: `<div class="grid2 studiogrid" style="grid-template-columns:minmax(220px,.7fr) minmax(0,1.9fr)">` | 894 |
| `case 'search': askOpen()`; Ctrl/Cmd+K clicks the first `[data-do="search"]` when no dialog is open | 1123, 1189 |
| `palette()`: still defined, but only reachable from the dead `routeSearch` handler | 1102 |
| `ASK_CHIPS`; `askAnswer` (14 ordered branches) | 1327; 1328–1346 |
| `askRender`; `askOpen`; `askSend` (the log keeps the last 12 entries) | 1348; 1349; 1350 |
| `newClick` (`askChip`, `askApply`, `askEvidence`, `askTeam`) | 1353 |
| helpers: `aglyph` 716, `btn` 793, `link` 794, `row` 800 | |
| CSS: `.askthread … .askform`, `.fab`, `.mbrand`, `.studiogrid`, `.hide-sm` | `ennead8.css` |

## 3 DOM, classes, copy (exact)

**Top bar.** v8 order: `.mbrand` first, then `.crumb`, `.cmd`, `#topstats`.
```html
<a class="mbrand" id="mbrand" href="#desk" aria-label="Ennead home"><span class="mark" aria-hidden="true">{9×<i class="on">}</span><b>Ennead</b></a>
<button type="button" class="cmd" data-do="search"><span class="ico" aria-hidden="true"><svg viewBox="0 0 24 24"><path d="M15 15l6 6 M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0"/></svg></span>Ask the desk<kbd>Ctrl K</kbd></button>
```
- `.mbrand` reuses `ui/Mark` with `states={null}`, the same markup the rail `.brand` emits.
- The attention chip becomes `<a class="chip attn hide-sm" href="#room">`. Its contents are unchanged.

**Floating Ask button.** It is placed after `<nav class="bottomnav">` and before `<dialog id="dialog">`, outside
`.shell`:
```html
<button type="button" class="fab" data-do="search" aria-label="Ask the desk"><span class="ico" aria-hidden="true"><svg viewBox="0 0 24 24"><path d="M4 5h16v11H10l-5 4v-4H4z M8.5 10.5h.01 M12 10.5h.01 M15.5 10.5h.01"/></svg></span><span class="lbl">Ask the desk</span></button>
```
`ennead8.css` alone shows it as a labelled pill on desktop and a 52px circle at ≤760px, and pads `main` by 96px. No
JS decides any of this by width.

**Studio:** `<div className="grid2 studiogrid" style={{ gridTemplateColumns: 'minmax(220px,.7fr) minmax(0,1.9fr)' }}>`.

**Ask dialog.** Title `Ask the desk`. The body, in order:
```html
<p class="dim" style="font-size:12px;margin:0 0 10px">Answers are built from the recorded evidence of the current run. This prototype understands a limited set of questions.</p>
<div class="askthread" id="askThread" aria-live="polite">
  <div class="askq">{question}</div>
  <div class="aska">{AGlyph role cls="lg"}<div><div class="who" style="color:{agentColor(role)}">{ROLE_NAMES[role]}</div>
    <div class="body">{answer}[<div class="formactions" style="margin-top:8px">{actions}</div>]</div></div></div>
</div>
<div class="chips">{<button type="button" class="chipbtn" data-do="askChip" data-arg="{c}">{c}</button>…}</div>
<form id="askForm" class="askform"><label class="sr" for="askInput">Ask the desk</label>
  <input id="askInput" name="ask" autocomplete="off" placeholder="Ask about this trade, or type a screen name">
  <button type="submit" class="btn primary">Ask</button></form>
```
- The input is a raw `<input>` with no `type` attribute, as in the mock. `ui/Input` would add `type="text"`.
- `.formactions` is rendered only when an answer has actions.
- Chips, in order: `What needs me?` · `Show me the news behind this` · `What is my worst case right now?` ·
  `Why did you skip VLTA?` · `Why this strategy?` · `What did the Challenger say?` · `How much have the models cost?` ·
  `Move the stop to 49.60`.
- Primitives: actions use `ui/Btn`, links use `ui/LinkTo` (`<a class="btn sm" href="#…">`), rows use `ui/Row`.
- The intro sentence is deviation `shell-ask-intro` (§11).

## 4 Components and props

| File | Export | Role |
|---|---|---|
| `shell/ask/router.ts` (new) | `routeAsk(q, ctx): Intent` | Pure and synchronous: the 14 tests in mock order, plus parameter extraction. No reads. |
| `shell/ask/answer.tsx` (new) | `answerFor(intent, data): AskAnswer` | Pure. Turns the resolved A data into `{role, body, actions}` with mock copy. |
| `shell/ask/data.ts` (new) | `loadAskData(intent, deps): Promise<AskData>` | Reads only what the intent needs (§6), through `store.ensure`, the read cache and `apiX`. |
| `shell/ask/log.ts` (new) | `pushAsk`, `useAskLog`, `resetAskLog` | External store holding the last 12 entries. It survives closing the dialog and changing route. It is cleared on reload, sign-out and `resetUi`, and not on a book switch (answers are snapshots, as in the mock). |
| `shell/ask/actions.ts` (new) | `runAskAction(a, deps)` | Runs the closed whitelist of actions (§5). |
| `shell/ask/AskDialog.tsx` (new) | `AskDialog`, `openAsk(opener?: HTMLElement)` | `openDialog(copy.ask.title, <AskDialog/>, { focus: '#askInput', returnTo: opener })`. |
| `shell/dialog.ts` (edit) | `openDialog(title, body, opts?: { focus?: string; returnTo?: Element })` | Additive. `focus` overrides the first-field rule; without it, the host would focus the first chip or action, not the input. `returnTo` overrides `lastFocus`, so focus returns to the FAB even in Safari, where clicking a button does not focus it. |
| `shell/Nav.tsx` (edit) | `TopBar`, `TopStats`, `Fab` (new) | `TopBar` adds `.mbrand` first, and `.cmd` calls `openAsk(e.currentTarget)`. `TopStats` adds `hide-sm` to the attn chip. `Fab` calls `openAsk(e.currentTarget)`. The palette code is deleted; `MoreDialog` is kept. |
| `App.tsx` (edit) | shell layout, Ctrl/Cmd+K | `<Fab/>` is rendered after `nav.bottomnav`. Ctrl/Cmd+K keeps the same layout effect and `!#dialog.open` guard, and calls `openAsk()`. |
| `copy.ts` (edit) | `copy.ask` | `title`, `button`, `intro`, `label`, `placeholder`, `submit`, `chips[8]` and every answer string in §5. The `search*` keys are deleted. |
| `ui/primitives.tsx` (edit) | `tagStyleByLetter` | For D (reconciliation #16). |
| `screens/studio.tsx` (edit) | — | Only the `studiogrid` class. |

```ts
type IntentKind = 'planEdit'|'skip'|'news'|'worst'|'needs'|'cost'|'challenger'|'strategy'|'pnl'|'flatten'|'pause'|'refuse'|'screens'|'help';
interface Intent { kind: IntentKind; planKind?: 'stop'|'t2'; price?: string /* matched substring; never a number */; sym?: string; screens?: RouteKey[] }
type AskAction = { do:'askApply'; runId:string; kind:'stop'|'t2'; price:string } | { do:'openRun'; runId:string } | { do:'candidate'; sym:string }
  | { do:'askEvidence' } | { do:'askTeam' } | { do:'flatten'; runId:string } | { do:'guardPause' } | { do:'link'; route:RouteKey; label:string };
```

**Sending a question:**
- Trim the input. If it is empty, do nothing.
- `pushAsk({q})`, then `routeAsk`, then `loadAskData`, then `pushAsk({a})`.
- Questions run through one promise queue, so answers stay in question order.
- After each push, the input keeps focus and the thread scrolls to the bottom. The input is cleared after a send.
- A chip runs `askSend(chip)`.

## 5 Intent router spec (A's sources, 4.6)

**Matching rules:**
- The first matching row wins, using the mock's regexes and order.
- `t` is the question lower-cased. `num = t.match(/(\d{2}(?:\.\d{1,2})?)/)?.[1]`, kept as a string.
- `c` is the first candidate whose `sym`, or the first word of whose name, occurs in `t`.

**Context:**
- `r` is the current run, chosen by C's `selectRunId(runs, ui)`.
- `pend` comes from C's `isAwaitingDecision(run, decision)`, which reads `Decision.state === pending_approval`.
- `EW` is `paper` or `live`; `EC` is `Paper` or `Live`.

**Money:** every amount is a server Decimal string, formatted with `money`/`smoney`. Comparisons such as
top-3 sorting use the Decimal-string compare in C's `room/ticks.ts`; grid resolution is C's `resolveGridPrice`. There is never any float.

| # | Intent | Trigger | Reads (A names) | Answer: role · copy | Actions |
|---|---|---|---|---|---|
| 1 | planEdit | `/(stop\|target)/` and `/(move\|set\|tighten\|raise\|lower\|change\|put)/` and `num`. Kind is `t2` if `/target/`, otherwise `stop` | `getPlanOptions(decision_id)` (the grid: `bounds.stop`, `bounds.target2`, `points[]`, `crew`). The current point is C's draft if one exists (`useNegotiation`), otherwise `crew`. The requested price is resolved **only** by C's `resolveGridPrice(options, kind, num)` → `{point, exact, reason?: 'below_min'\|'above_max'\|'off_grid', bound?: 'min'\|'max'}`. | 6 · `editable:false`: `<p>{not_editable_reason}</p>`. If there is no decision, the mock's `The plan can only be changed by you while a proposal is waiting. {display_id} is {status lower-cased}.` · `t2` with `bounds.target2 == null`: `<p>This plan has no second target.</p>` · **On the grid:** `Here is the proposal with the stop at <b>{p}</b>:` (or `final target at <b>{p}</b>`), then rows `Planned loss` `<b class="neg">−{point.planned_loss}</b><small>was −{current.planned_loss}</small>`, `Gap scenario` `<b class="neg">−{point.stress_loss}</b>`, `Reward if both targets fill` `<b class="pos">+{point.reward_total}</b>`. Then, for each issue in `point.issues`, `<p style="margin-top:8px;color:var(--{blocking?'red':'amber'}-t)"><b>{ROLE_NAMES[role]}:</b> {text}</p>`, or `<p style="margin-top:8px">No agent objects to this change.</p>` · **Not exact** (`exact:false`, from `resolveGridPrice`): it **never clamps silently.** It first says (by `reason`) `<p>{money(N)} is outside the range this plan allows, {min} to {max}.</p>` or `<p>{money(N)} is not a step on this plan’s {step} grid.</p>`. It then shows C's resolved point **labelled as such**: `Here is the proposal with the stop at its {lowest (bound min)\|highest (bound max)} allowed level, <b>{p}</b>:` (or, for `off_grid`, `at the nearest allowed level, <b>{p}</b>:`), followed by the same rows and issues. | On or near the grid, and editable: `Apply to the proposal` (askApply, `primary sm`, arg `{kind}\|{p}` where p is the grid string), `Open the chart` (openRun, `sm`) |
| 2 | skip | `c`, and `/(skip\|pass\|why\|reject\|not)/`, and `c.sym ≠ r.symbol` (the mock hardcodes `KITE`) | `getLatestOpportunities.candidates[]` `{sym, name, state, why, score, net_edge, tail_loss, valid}` | 4 · `<b>{sym}</b> ({name}) is {skipped \| eligible but ranked below {r.symbol}}.` · `{why}` · rows `Score` (`Excluded` or `{bp(score)} bp`), `Net edge` (amount or `—`), `Tail loss` (amount or `—`), `Next look` | `Inspect {sym}` (candidate, `sm`) |
| 3 | news | `/news\|headline\|evidence\|proof\|source\|justif\|release/` | `getRunEvidence(run_id, bar=known)`: the cards with `section=why`, plus `cards.length` and `independent_events` (cards link to transcript events by `event_seqs[]`, inverted by D's `useRunEvidence`; Ask needs no link) | 1 · **Fixture run** (`run_source` fixture, mock copy kept per rulings §5): `The trade rests on {countWord(independent_events)} issuer release, seen {countWord(why.length)} times:` · **Market run:** `The trade rests on {countWord(n)} vendor-reported news item{s}:`. It never says "issuer" or "confirmed". · Each card: `<p>• <b>{title}</b><br><span class="dim" style="font-size:12.5px">{sourceLine(card)} · {seen_at_label} ET</span></p>`. `sourceLine` is D's shared helper: `source_label` plus the closed verification map from rulings §2. Untrusted text is shown as text only. · Then `{cards.length} pieces of evidence are recorded for this run so far.` · No why-cards: `No news has been recorded for this run yet.` | `Open the full evidence` (askEvidence, `primary sm`) |
| 4 | worst | `/worst\|at risk\|downside\|lose\|exposure\|risk/` | `RunSnapshot.risk_now` `{held_qty, protective_stop, gap_offset, gap_price, loss_at_stop, loss_at_gap}`. If pending: C's draft point, otherwise `getPlanOptions.crew` `{planned_loss, stress_exit_price, stress_loss}`, plus `Decision.review.cash_reservation`. Working orders come from `listOrders`. | 7 · **Held** (`risk_now` set): `You hold <b>{held_qty} {r.symbol}</b>. The stop is at <b>{protective_stop}</b>.`, then rows `If the stop fills at its trigger` `{smoney(loss_at_stop)}` and `If price gaps {cents(gap_offset)} through it` `{smoney(loss_at_gap)}` (mock copy restored; `cents("0.60")` → `60 cents` is string formatting only: strip the leading `0.`/zeros, `1.25` → `$1.25`; the pos/neg class follows the sign of the string), then `A stop can fill below its trigger, so the second line is the honest worst case in this model.` · 6 · **Pending:** `Nothing is at risk yet. If you approve the proposal as it stands:`, then rows `Planned loss at the stop` `−{planned_loss}`, `If it gaps to {stress_exit_price}` `−{stress_loss}`, `Cash reserved` `{cash_reservation}` · 7 · **Entry working, nothing filled** (`listOrders` has a working entry for r, `risk_now` null): `Nothing is at risk yet. {r.symbol} is in play, the entry order is working.` (reuses the desk's "the entry order is working"; deviation `shell-ask-entry-working`) · 7 · **Otherwise:** `Nothing is at risk. No shares are held and no order is working in the {EW} book.` | Held: `Flatten position` (flatten, `danger sm`) · Pending: `Open the decision` (openRun, `primary sm`) |
| 5 | needs | `/need\|waiting\|todo\|queue\|pending\|decision/` | `getAttention(accountId)`, then B's `toDeskItems(att)` and `deskQueueTitles(items, env)`. These are the same titles as the Desk's "Needs you". | 0 · `<b>{n} thing{s need \| needs} you:</b>`, then `<p>• {title}</p>` for each · None: `Nothing needs you right now.` | link `Open the Desk` → desk |
| 6 | cost | `/spen\|cost\|model\|token\|budget\|expens/` | `RunSnapshot.spend.settled`; `role_states[].cost` (top 3 by Decimal compare, ties go to the lower role index, no arithmetic); `ModelRoutingSummary.est_cost_per_run` (store key `routingSummary`) | 8 · `{display_id} has used <b>{settled}</b> of model spend so far. A full run costs {est_cost_per_run}.`, then 3 rows `<span class="listrow">{AGlyph xs}{role}</span>` / `{cost}`, then `Model spend is subtracted on the receipt, so net results already include it.` | link `Model routing` → models |
| 7 | challenger | `/challeng\|dissent\|disagree\|object/` | `RunSnapshot.dissents[]`: A's `RoomDissent {role, severity, bar, on_plan, claim, topic, answer, summary}` with `bar ≤ known` | 5 · for each record, mock form: `<p><b>On Plan v{on_plan} ({severity}):</b> {claim} {answer}</p>` (`claim`/`answer` are recorded text, rendered as text; the v2 record appears once its bar is known) | `See it on the team map` (askTeam, `sm`) |
| 8 | strategy | `/why\|strategy\|runner\|{r.symbol lower-cased}/` | `proposal_extras.chosen {name, strategy_version, score_bp}`, `proposal_extras.runner_up {name, symbol, strategy_version, score_bp} \| null`, `proposal_extras.rationale` (the sentence) | 4 · `<p><b>{chosen.name} v{chosen.strategy_version}</b> scored {bp(chosen.score_bp)} bp. {rationale}</p>` + if `runner_up`: `<p>The runner-up, {runner_up.name} v{runner_up.strategy_version}, scored {bp(runner_up.score_bp)} bp.</p>` (the mock's trailing clause "its breakout was confirmed, but the conservative payoff was smaller" is fixture prose; see §12 Q4) | `Open the trade` (openRun, `sm`) |
| 9 | pnl | `/p&l\|pnl\|profit\|how am i\|performance\|equity\|doing/` | `AccountSummary` (equity, closed trades, net after costs); `RunSnapshot.position.held_qty` | 8 · rows `{EC} equity`, `Open position mark` (`<b>{n} sh</b>` or `Flat`), `Closed trades`, `Net after all costs` (`<b class="pos\|neg">{smoney(net)}</b>`) | link `Performance` → performance |
| 10 | flatten | `/flatten\|sell everything\|close (the \|my )?position/` | `RunSnapshot.position.held_qty` | 7 · Held: `You hold {n} {r.symbol}. Flattening sells all of it at market on the next candle. I will show you the terms first.` · None: `There is nothing to flatten. No shares are held.` | Held: `Review flatten` (flatten, `danger sm`) |
| 11 | pause | `/pause\|stop trading\|halt/` | none | 0 · `Pausing stops new entries on every mandate in the {EW} book. Open positions keep their stops.` | `Pause all entries` (guardPause, `danger sm`) |
| 12 | refuse | `/approve\|decline\|buy\|send/` | decision state | 6 · `I cannot approve or decline for you. That decision is always yours.` | If pending: `Open the decision` (openRun, `primary sm`) |
| 13 | screens | `t.length>2` and the question is a substring of some `names[k]` (lower-cased) | none | 0 · `Here you go:` | one `sm` link per matching screen, in `names` order |
| 14 | help | anything else | none | 0 · `I can answer from this run’s recorded evidence: what needs you, your worst case, why a name was skipped, why this strategy, what the Challenger said, and model costs. I can also prepare a stop or target change for you to apply.` | none |

**Plan grid details (#1):**
- E does **no** price maths. `resolveGridPrice(options, kind, price)` (C, `room/negotiation.ts`) alone decides exact vs nearest, the reason and the bound; Ask only renders what it returns.
- **Target 2 is real** (user decision, rulings §7). A strategy with a final target has a non-null `bounds.target2`.
  "Move the target to N" calls `resolveGridPrice(options, 't2', N)` the same way: bounds message, resolved level
  labelled, then the point's `reward_target2`/`reward_total` and its `TARGET2_*` advisories as issues. A's advisory
  texts differ from the mock's (deviation `shell-ask-t2-advisory-text`).
- Fixture note: A's `STOP_INSIDE_RECENT_RANGE` threshold is 49.54, so the chip `Move the stop to 49.60` shows the
  Technical analyst's objection where the mock says `No agent objects to this change.` (deviation
  `shell-ask-noise-threshold`).

**Action handlers (`actions.ts`).** This closed whitelist is unit-tested to contain no approve, decline,
`executeFlatten` or live-unlock path.
- **`askApply`:** `const res = applyPlanEdit(runId, kind, p)` (C, `room/negotiation.ts`, signature `(runId, kind: 'stop'|'t2', price: string)` adopted by C; `p` is the resolved grid string). This sets **only** the
  draft, in sessionStorage keyed by `(decision_id, proposal_digest)` and shared by Room, Desk and Ask. There is no
  network write.
  - If `res.ok`: `closeDialog()`, `setRoomView('live')`, `go('room')` unless already on the room, and toast
    `Applied to the proposal. Review it before you approve.` The approve click later sends `plan_override` (A §4.2);
    a 409 or 422 there is C's to handle.
  - If not: append a role 6 bubble `<p>{res.reason}</p>`.
  - The same applies in the live book: negotiation is allowed there (rulings §7), and every live gate still applies
    at T1.
- **`openRun`:** `screens/desk/data.openRun(runId)`. **`candidate`:** `openCandidate(c)`.
- **`askEvidence`:** `closeDialog()`, `setRoomView('evidence')`, `go('room')`. **`askTeam`:**
  `setRoomView('team', { crewSel: 5 })`, then the same steps. `setRoomView` is in C's `room/uiState.ts`.
- **`flatten`:** `openFlatten(accountId, heldItem)`, the existing `previewFlatten` review. Nothing executes until the
  person confirms.
- **`guardPause`:** `useActions().setEntriesPaused(true, mode, 'Paused all new entries from Ask the desk')`, then
  toast `New entries paused. Open positions keep their protection.` This **only pauses** (deviation
  `shell-ask-pause-only`).
- **`link`:** a plain anchor. The existing App click listener closes the dialog.

## 6 Data needed from A (all canonical in A §4)

| Use | A source | Status |
|---|---|---|
| Current run and pending state | `runs[]`, `Decision.state`; C's `selectRunId` and `isAwaitingDecision` | exists / C seam |
| planEdit (stop and T2) | `getPlanOptions` → `PlanOptions{editable, not_editable_reason, crew, bounds{stop, target2}, points[PlanPoint]}`; `PlanPoint{stop_trigger, target2, planned_loss, stress_exit_price, stress_loss, reward_target2, reward_total, issues[PlanIssue{code, role, blocking, gate, text}]}` | A §4.1. The T2 axis is per rulings §7 (A revises the grid shape) |
| Resolve and apply | C's `resolveGridPrice(options, kind, price)` and `applyPlanEdit(runId, kind, price): {ok:true} \| {ok:false; reason}`. Apply sets the draft only. | C seam (adopted) |
| news | `getRunEvidence` → `RunEvidence{run_source, as_of_bar, cards[EvidenceCard{…, number, event_seqs[]}], independent_events}`; D's `sourceLine(card)` | A §4.3, plus reconciliation #3 (`independent_events`) |
| worst | `RunSnapshot.risk_now{held_qty, protective_stop, gap_offset, gap_price, loss_at_stop, loss_at_gap}`; `PlanOptions.crew` or the draft point; `Decision.review.cash_reservation`; `listOrders` | A §4.4 / §4.6 |
| needs | `getAttention`; B's `toDeskItems` and `deskQueueTitles` | A §4.5 / B seam |
| cost | `RunSnapshot.spend.settled`, `role_states[].cost`, `ModelRoutingSummary.est_cost_per_run` | A §4.6 |
| challenger | `RunSnapshot.dissents[]`: `RoomDissent{role, severity, bar, on_plan, claim, topic, answer, summary}` | A (confirmed) |
| strategy | `proposal_extras.chosen{name, strategy_version, score_bp}`, `.runner_up{name, symbol, strategy_version, score_bp}\|null`, `.rationale` | A (added) |
| pnl, flatten | `AccountSummary`; `RunSnapshot.position.held_qty` | exists |
| parity fixture | The mock world (`src/mocks`, A) returns values that reproduce the v8 Ask copy (`$49.60`, `−$28.40`, …) | A deliverable |

## 7 Stylesheet and reference cutover (lead step L1, performed now)

The lead performs these steps serially, before the dev wave (rulings §8). E owns the resulting files afterwards and
does not repeat them.
1. **Pins.** `src/styles/ennead8.css` is the v8 `<style>` block, sha256
   `81821c66d914283c4f6a23b1bf98553d42846a97dff9726b1a721db67e9a1959`. The v8 HTML is
   `41c90a0e0451aa49394f671183791da7819a890221c97d2d687623d4924c1863`.
2. **New test `src/__tests__/ennead8-css.test.ts`:**
   (a) `ennead8.css` equals the v8 `<style>` block;
   (b) the v8 HTML sha matches;
   (c) no `src/**` file imports `styles/ennead.css`, `styles/ennead7.css` or `styles/vector.css`, and `main.tsx`
   imports `./styles/ennead8.css` exactly once.
   `ennead-css.test.ts` stays as it is. The v3 and v7 files stay untouched and are guarded by
   `.claude/hooks/guard-paths.sh`.
3. **Import.** `src/main.tsx` imports `./styles/ennead8.css`. The lead also updates the CLAUDE.md UI section to v8.
4. **One shared jsdom loader.** `src/__tests__/ennead-ref.ts` points at `docs/design/ennead-v8-reference.html` and
   gains D's `beforeParse` stubs (`matchMedia`, `Element.prototype.scrollIntoView`). The storage key stays
   `ennead-desk-v2`. B, C and D create no local loaders.
5. **`ennead-ref.test.ts`:** the removed briefing copy is replaced by `aria-label="Account at a glance"` and
   `Needs you · 1 of`.
6. **`prototype.ts`** stays untouched: it is the frozen Vector runner used by `smoke.test.ts` (accepted, rulings §4).
7. **Playwright.**
   - `e2e/env.ts` sets `REFERENCE_HTML` to v8 and adds the phone width `390` (height 844) to `WIDTHS`.
   - The comments in `global-setup.ts`, `playwright.config.ts` and `driver.ts` are updated.
   - The `Reference:` header in `deviations.ts` is updated, then `node tests/ui-parity/gen-deviations.mjs` is run.
8. **Red baseline.** Run `pnpm test`, plus `structure` and `flows` when the stack is up, and record the list. Anything
   red that is not in the table below is an escalation.

**Expected red after L1** (failing first, fixed in the wave):

| Test | Why it is red | Fixed by |
|---|---|---|
| `ennead-ref.test.ts` › renders a route | briefing removed | lead, in L1 step 5 |
| `desk/desk.test.tsx`, `desk/equity.test.tsx`, desk-radar cases in `desk/opportunities.test.tsx` | strip replaces the KPIs, `deskq`, `.opp.c` | B |
| `room/parity.test.tsx`, `room/actions.test.tsx`, `room/tape.test.tsx` | call card and plan, roomtop `seg`, `chartStatic`, feed evidence | C (D sends its view-switch asserts to C) |
| `{admin,agents,book}/*` | expected **green** | escalate if red |
| `shell/shell.test.tsx`, `shell/routing.test.tsx` | green at L1; E turns them red first (§9) | E |
| e2e `20-structure`: `.top` skeleton on every route (cmd copy, `.mbrand`), body skeleton (`.fab` missing) | v7/v8 shell | E |
| e2e `20-structure`: studio cells (`studiogrid`), all 390px shell cells | v8 | E |
| e2e `20-structure`: desk cells; room cells (`.zone span`, chart, call card, roomtop, run head and room-top phone grids) | v7/v8 | B; C (D for story, crew and evidence cells) |
| e2e `30-flows` `[shell] Ctrl/Meta+K opens the jump palette`, `[shell] palette offers New research run` | palette removed | E (rewritten as Ask flows) |
| e2e `40-a11y` dialog focus test (`Jump to a screen or action`, `Jump to`) | copy | E |
| Stale rows: `shell-palette-reset-workspace` | no palette | E |
| Stale rows: `room-risk-reward-label`, `room-live-review-*` | v7 copy | C |
| Stale rows: `desk-daily-loss-empty`, `desk-market-valuation` | strip | B |
| `tests/ui-parity/a11y-known-contrast.json` | new classes (`.chipbtn`, `.issue`, `.fab`) | E regenerates after the wave |

## 8 States and accessibility

- **Dialog.** Native `showModal`, so the focus trap and Escape come with it. Labelled by `dialogTitle`
  (`Ask the desk`).
  - On open: focus goes to `#askInput` and the thread scrolls to the bottom.
  - On close: focus returns to the opener. That is `.cmd` or `.fab` through `returnTo`, or the previously focused
    element when Ctrl/Cmd+K opened it.
  - Ctrl/Cmd+K is ignored while any dialog is open.
- **FAB.** Its accessible name is `Ask the desk` on every width (the `aria-label`). It never covers the last content:
  `main{padding-bottom:96px}` comes from the stylesheet. The tab order follows the DOM: the FAB comes after the bottom
  nav.
- **Thread.** `aria-live="polite"`. React **appends** bubbles, so only new ones are announced. Answer action buttons
  come after the thread in tab order.
- **Pending answer.** No node is drawn after the question until the data arrives, which keeps the DOM exact. Further
  questions queue behind it.
- **Read failure or missing field.** A role 0 bubble with the common error text (`unreachable`, `requestFailed` or
  `readLimited(s)`) and no actions (deviation `shell-ask-read-failed`). A missing amount is never shown as `$0.00`.
- **Live book.** The behaviour is the same. Ask writes nothing to a trade except `guardPause`, a server action the
  server can refuse. `askApply` writes only the client draft. There is no live-unlock affordance; the only route to
  Live access is the screen-name link, which is navigation.
- **Reduced motion.** There is no animation, and scrolling sets `scrollTop` directly.

## 9 Tests to write first (vitest `__tests__/shell/`, then e2e)

1. **`ask-router.test.ts` (pure).**
   - The 8 chips map to needs, news, worst, skip(VLTA), strategy, challenger, cost and planEdit(stop, `"49.60"`).
   - Mock-order quirks: `why skip ORLN` → skip; `move the target to 51.20` → planEdit t2; `stop trading` → pause;
     `should I approve` → refuse; `perf` → screens[performance]; `li` → help; `risk` → worst; `models` → cost;
     `price 9` → help.
   - The price stays the matched substring (`"49.6"`).
2. **`ask-answer.test.tsx` (pure; fixtures typed from A's generated types).**
   - The rendered `.aska` equals the v8 reference's for each intent (`ennead()`, then `act('search')`, then submit).
   - Worst: held (asserts the mock's `If price gaps 60 cents through it` from `gap_offset:"0.60"`), pending (crew),
     pending (draft), entry working with 0 fills (`the entry order is working`), and flat.
   - Challenger: v1 only, then v1 and v2 (`On Plan v{on_plan} ({severity}): {claim} {answer}`).
   - Strategy: with and without `runner_up`.
   - Needs: 0, 1 and 2 attention items.
   - planEdit cases:
     - on the grid, with and without issues;
     - **out of bounds low and high:** the bounds sentence plus the labelled bound;
     - **off the grid:** the step sentence plus the nearest level;
     - these three use a stubbed `resolveGridPrice`, and a spy asserts Ask passes the raw string and never computes
       a price itself;
     - the chip `Move the stop to 49.60` on the fixture grid shows the Technical analyst's
       `STOP_INSIDE_RECENT_RANGE` objection (the A threshold is 49.54);
     - `editable:false`;
     - T2 on the grid;
     - T2 with `bounds.target2 = null`.
   - No case ever shows a silently changed price.
3. **`ask-invariants.test.ts`.**
   - Across about 200 seeded questions plus the chips, no action falls outside the whitelist, and no `data-do`
     matches `/approve|decline|unlock|golive/`.
   - `actions.ts` imports nothing that calls `approveDecision`, `declineDecision` or `executeFlatten`.
   - `askApply` makes no network request (spy on `fetch`).
   - `shell/ask/**` has no `parseFloat`, `Number(` or unary `+` on money (same rule as `data/no-floats.test.ts`).
4. **`ask-vendor-wording.test.tsx` (rulings §5).** For a **Market** run fixture (`run_source: market`, News cards
   `vendor_reported`), every Ask answer text (news, strategy, challenger, worst, help) matches neither `/issuer/i` nor
   `/confirmed/i`. For a fixture run, the news intro is the mock copy.
5. **`ask-dialog.test.tsx` (app plus mock server).**
   - The `.cmd` text is `Ask the deskCtrl K`.
   - Ctrl+K, Meta+K, `.cmd` and `.fab` all open the dialog with `#askInput` focused. Escape returns focus to the
     opener, and **to the FAB when it was the opener**.
   - A chip adds `.askq` and then `.aska`. The log is capped at 12. The thread survives reopening.
   - Two quick questions answer in order.
   - Apply calls `applyPlanEdit` with a string, lands on `#room` and shows the toast.
   - Pause only ever pauses.
   - Review flatten opens the preview and sends nothing.
6. **`shell.test.tsx` edits.**
   - `#mbrand` exists once, is the first child of `header.top`, has `href="#desk"` and `aria-label="Ennead home"`,
     and contains `.mark` and `<b>Ennead</b>`.
   - `.fab` exists once, after `#quicknav` and outside `.shell`, with the exact markup from §3.
   - The attn chip class is `chip attn hide-sm`.
   - The palette tests are deleted. In `routing.test.tsx`, `perf`, then `Here you go:`, then the `Performance` link
     lands on `#performance`.
7. **Studio.** A vitest case checks that the studio grid has class `grid2 studiogrid` and the v8 style.
8. **e2e** (E's `30-flows` `[shell]`, `40-a11y`, and `20-structure` at 390×844).
   - Flows: Ask opens from Ctrl/Cmd+K and from the FAB, a chip answers, and a screen name navigates. Typing `approve
     it` produces no approve control.
   - At 390px: `.cmd` is hidden, `.mbrand` and `.fab` are visible, and the attn chip is hidden.
   - a11y: the dialog traps focus, and Escape returns focus to `.fab` and to `.cmd`.
9. **`ennead8-css.test.ts`** (written by the lead in L1). E keeps it green.

## 10 Owned paths (E only during the wave)

- `apps/desk-web/src/shell/**`: `Nav.tsx`, `dialog.ts`, `newRun.ts`, `status.ts`, `announce.ts`, `toast.ts`,
  `setup.ts`, and the new `shell/ask/**`.
- `apps/desk-web/src/App.tsx`, `src/main.tsx` (after L1), `src/routes.ts`, `src/copy.ts`.
- `apps/desk-web/src/ui/**`, including the `tagStyleByLetter` export for D.
- `apps/desk-web/src/screens/studio.tsx`, **for the `studiogrid` class only**.
- `apps/desk-web/src/__tests__/shell/**`, plus `__tests__/ennead-ref.ts`, `ennead-ref.test.ts` and
  `ennead8-css.test.ts` once L1 is done.
  - Read-only: `ennead-css.test.ts` and `prototype.ts`.
- `apps/desk-web/e2e/`: `env.ts`, `global-setup.ts`, `driver.ts`, `normalize.ts`, `deviate.ts`, `deviations.ts`,
  `10-normalizer.spec.ts`, `20-structure.spec.ts`, `40-a11y.spec.ts`, and the `[shell]` cases in `30-flows.spec.ts`.
  Also `apps/desk-web/playwright.config.ts`.
  - B, C and D write new specs `31-desk`, `32-plan` and `33-room`, and send deviation rows to E as text.
- `tests/ui-parity/**`.
- `docs/superpowers/plans/2026-11-30-ennead-mapping.md`: the header, §1 Shell, the Ask section, the hardcodes list,
  the §4 layout and the §5 tests. Owners supply their screen sections.

Not E's: `src/styles/*`, `src/room/**` (C, D), `src/screens/**` other than the studio class (B, C, D), `src/state/**`,
`src/api/**`, `src/mocks/**` (A), `components/ReviewDialog.tsx` (C), and CLAUDE.md (lead).

## 11 Deviations (`e2e/deviations.ts`, then regenerate `DEVIATIONS.md`)

| Change | id | kind | reference | app | reason |
|---|---|---|---|---|---|
| delete | `shell-palette-reset-workspace` | behaviour | — | — | v8 has no palette path, so the row is stale |
| add | `shell-ask-intro` | behaviour | Ask intro `This prototype understands a limited set of questions.` | `The desk understands a limited set of questions.` | The app is not a prototype |
| add | `shell-ask-plan-bound` | behaviour | Ask planEdit clamps an out-of-range or off-grid price silently (`Here is the proposal with the stop at <b>$49.95</b>:`) | It says the price is out of range or off the grid, then shows the nearest bound labelled as the bound | Rulings §1: never clamp silently |
| add | `shell-ask-noise-threshold` | behaviour | Ask chip `Move the stop to 49.60` answers `No agent objects to this change.` | The Technical analyst objects (`A stop at $49.60 sits inside the range of the last ten candles…`) | A's `STOP_INSIDE_RECENT_RANGE` uses the fixture bars' real threshold, 49.54; the mock uses 49.60 |
| add | `shell-ask-t2-advisory-text` | behaviour | Ask planEdit (target) issue texts from the mock's `planIssues` | A's `TARGET2_BELOW_MODEL` / `TARGET2_BEYOND_MODEL` texts | The texts are server rule templates (A §5), not the mock's fixture sentences |
| add | `shell-ask-entry-working` | behaviour | worst case with an entry order working and 0 fills: `Nothing is at risk. No shares are held and no order is working in the paper book.` | `Nothing is at risk yet. KITE is in play, the entry order is working.` | The reference sentence would be untrue; the wording reuses the desk's |
| add | `shell-ask-pause-only` | behaviour | the Ask `Pause all entries` button toggles (it resumes when everything is paused) | it only pauses | A button labelled Pause must not resume |
| add | `shell-ask-read-failed` | behaviour | (no reference state) | `.aska` with the common error text | Reads can fail |
| add | `shell-ask-symbol` | behaviour | the skip and strategy branches hardcode `KITE` | the current run's symbol | Same output on the fixture |
| add | `shell-ask-market-news` | behaviour | (no reference state) news intro `issuer release` | for a Market run: `vendor-reported news item(s)` | Rulings §5: no "issuer" or "confirmed" about vendor news |

The `DEVIATIONS.md` header becomes: `Reference: docs/design/ennead-v8-reference.html (Ennead_8; Ennead_3 and
Ennead_7 are kept unmodified as history)`.

**Mapping doc update plan:**
1. Header: v8 is the reference, with pointers to `00` and `01`.
2. §1 Shell, re-based to v8: `.mbrand`, `.fab`, `hide-sm` and Ask (`askOpen` 1349, `askAnswer` 1328–1346,
   `ASK_CHIPS` 1327). The intent router runs over A's sources; the palette is retired except for the screen-name
   fallback.
3. Owners supply v8 line numbers for their screens.
4. "Mock hardcodes that become server data" gains `PlanOptions`, `risk_now`, `RunEvidence`, `AttentionItem`,
   `role_states[].cost`, `est_cost_per_run`, `dissents` and `proposal_extras`.
5. §4 Layout: `AskDialog` and `Fab` replace `Palette`; `ennead8.css` is the imported sheet.
6. §5: the tests from §9.
7. §7: closes the "Reset action" issue.

## 12 Open questions

1. **Resolved:** `prototype.ts` stays untouched (rulings §4). `liveClick` `approveReview` belongs to C.
2. **Resolved:** `risk_now.gap_offset` exists (A), so the mock's "gaps 60 cents through it" is restored and the
   gap-label deviation is gone. "No order is working" is accepted as `shell-ask-entry-working`.
3. **Resolved:** C adopts `applyPlanEdit(runId, kind, price)` and provides `resolveGridPrice(options, kind, price)`;
   E does no index maths. The T2 grid shape is A's (rulings §7).
4. **Resolved:** A added `proposal_extras.runner_up.note`; Ask appends it as `: {note}`, so parity is exact. **Strategy trailing clause (history).** The mock's runner-up sentence ends with fixture prose ("its breakout was confirmed,
   but the conservative payoff was smaller"). A's `runner_up` has no reason field, so Ask stops after the score. If
   A adds a recorded `runner_up.note`, Ask appends it as `: {note}` and parity is exact; otherwise E adds a
   deviation row `shell-ask-runner-up-reason`.
5. **The `VLTA` chip** is fixture copy and is kept verbatim. On runs without a VLTA candidate the router falls through
   to strategy (via `why`), which is truthful.
