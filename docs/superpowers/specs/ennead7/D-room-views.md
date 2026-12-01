# Ennead_7/8 · Area D: Agent Room Story, Crew and Evidence views (design, 2026-12-01, rev. 2)

Designer D. Inputs: `00-delta-inventory.md`, `01-v8-addendum.md`, `02-reconciliation.md`, `03-rulings.md` (authoritative),
`A-data-contracts.md` §4.3–4.4 and §5.4, current `apps/desk-web/src/room/**`, `docs/superpowers/specs/2026-11-30-market-data-and-wallclock-runs.md`.
**Build target is Ennead_8** (`docs/design/ennead-v8-reference.html`, `styles/ennead8.css`). Line numbers in §2 are the
v7 file's; the functions are unchanged in v8 except the Crew subtitle copy and the phone CSS (addendum #8).
Rev. 2 remaps every datum onto A's names (rulings: "A wins on data").

## 1 Scope

D owns the three new Agent Room view bodies that v7's `liveMarkup` returns after the run head when `roomView` is not `live`:

| v7 `roomView` | Seg label | v7 builder | App component |
|---|---|---|---|
| `story` | Story | `storyMarkup` (+ `storyStat`, `storySet`, `storySync`) | `StoryView` |
| `team` | Crew | `teamMarkup` (+ `drawCrewLinks`, `roundPath`, `agentPanel`, `commentaryCard`) | `CrewView` |
| `evidence` | Evidence | `evidenceMarkup` (+ `evCard`, `evidFor`) | `EvidenceView` |

D owns and exports `EvCard`, `EvidenceBehind`, `ThoughtRow` and `ThinkCard` (rulings §4), which C's Live view
renders for v7's `evForEvent` (feed detail) and `thinkCard` (side card); C deletes its planned `ThinkCard.tsx`, and
C's `think.test.tsx` moves to D. Out of scope: the view-switch seg, run head, `room()`/`liveMarkup` composition, the Live
view, the negotiable-plan drag handles, Ask the desk, Desk queue (C or others). `TPOS`, `.team`, `.tnode`, `.hand`
classes for the radial map are dead in v7 (`teamMarkup` uses `CREW_COLS` and `.cflow`), so D does not build them,
except `.hand`, which the Handoffs list still uses.

Rules that bind every line below: components emit v7's exact DOM, classes and copy; every number, title, thought,
handoff and evidence item is server data (fixture runs: from the fixture; Market runs: from real vendor/venue data);
money, prices and quantities stay strings (the only `Number()` is chart geometry inside C's Chart); vendor news is
labelled vendor-reported and never issuer-confirmed; the UI does no `planText`/`envText` rewriting and no money maths.

## 2 Mock sources (v7 line numbers)

| Lines | Function / const | Used for |
|---|---|---|
| 1216–1231 | `storyStat`, `storyMarkup`, `storySet`, `storySync`, scroll listener | Story |
| 1233 | `TPOS` | dead, not ported |
| 1234–1238 | `teamEdges` (hardcoded KITE handoffs, filter by `mx`) | Crew handoffs → server data |
| 1238–1254 | `crewEdges`, `CREW_COLS`, `teamMarkup` | Crew |
| 1255–1280 | `roundPath`, `drawCrewLinks`, `crewAfter`, resize/fonts hooks | Crew links |
| 1309–1323 | `newClick`: `roomView`, `storyStep`, `teamNode`, `evJump` | handlers |
| 1110 | `case 'phase'` (handoff click target) | tape jump, stays in Crew |
| 1326–1371 | `EVID`, `EV_LINK`, `EV_SECTIONS`, `EV_TYPE`, `evidFor`, `evForTitle`, `evCard`, `evidenceMarkup` | Evidence |
| 1372–1401 | `THOUGHTS`, `thoughtsFor` | thoughts → server data |
| 1402–1416 | `agentName`, `thoughtHTML`, `thinkCard`, `agentPanel`, `commentaryCard`, `evChips`, `evForEvent` | Crew panels, shared exports |
| 867, 942 | `TS` tag colours, `laneWord` | type pill, state pill |
| CSS 44–57, 104–134 (inventory) | `.story*`, `.chap`, `.sstep`, `.ev*`, `.thought`, `.tbtn`, `.cscroll`…`.crewbot` | from `styles/ennead8.css` (never edited); v8 adds the ≤760px Crew rules (`.cflow` block, `.clinks`/`#cchips` hidden, `.csay` 4 lines) |

## 3 DOM, classes and copy (exact)

Notation: `{x}` is a value; **[S]** marks a server value; everything else is literal copy. Class strings are
copied with the mock's own concatenation, trailing spaces included (`'sstep '+(on?'on':'')`, `'cnode '+…`), so the
parity normaliser sees identical attributes. `data-do`/`data-arg`/`data-*` attributes are kept for parity even though
React `onClick` does the work. `{t}` = `d.label(bar)` (never `clockAt`), `{last}` = `Math.min(bar, d.bars.length-1)`
(never `Math.min(bar,23)`), `{sym}` = `d.symbol` **[S]** (never `KITE`).

### 3.1 Story (`StoryView`)
Empty (no events with `bar <= known`): `<div class="empty">The story starts when the crew speaks.</div>`.
```
<div class="story">
 <div class="storypin"><section class="card" aria-label="Chart following the story">
  <div class="storystat" id="storyStat">
   <span><b>{t(last)} ET</b></span><span>{sym} <b>{close[S]}</b></span>
   <span>Position <b>{shares[S]} shares | flat</b></span><span>P&amp;L <b class="{pos|neg|}">{smoney(pnl[S]) | —}</b></span>
  </div>
  <div class="tv" id="tv" data-hl="{cur.ov}"><Chart … staticMode/></div>
  <div class="pad dim" style="font-size:12px;padding-top:8px">Scroll the story. The chart redraws to the moment each line was said and highlights what it refers to.</div>
 </section></div>
 <div class="storysteps">
  per phase change: <h3 class="chap">{phase[S]}</h3><p class="muted" style="margin:-4px 0 12px;font-size:13px">{blurb}</p>
  per event: <button type="button" class="sstep {on}" data-do="storyStep" data-sid="{e.id}" data-sbar="{e.bar}" data-sov="{e.ov}">
   <AGlyph role cls="lg"/><span><span style="font-size:12.5px"><b style="color:{agentColor}">{actorOf(role, d.live)}</b>
   <span class="dim">· {t(e.bar)} ET</span> <Tag kind/></span><h4>{title[S]}</h4><p>{detail[S]}</p>
   [chips] <span class="fact" style="display:block">Rests on: {titles[S] of cards linked to e.seq, joined " · "}</span>
   [if qty≠0] <span class="fact" style="display:block">After this fill: {N shares held | flat} · P&amp;L {smoney(pnl[S])}</span>
  </span></button>
  [if d.pending] <div style="margin-top:12px">{callCard slot}</div>
  <div style="height:30vh"></div>
 </div></div>
```
- `close` = `d.bars[last].close` formatted exactly as RunHead formats the price (2 dp string; no float). Shares =
  `d.positionByBar[last]?.shares`; P&L = `d.pnlByBar[last]` (null → `—`, no class). After-fill P&L: `d.pnlByBar[e.bar]`
  (the mock's `||0` becomes the server value; a fill bar always has one).
- Blurbs are static UI copy keyed by the server phase name (unknown name → empty `<p>`):
  Research `The crew gathers evidence before anyone talks about a trade.` · Decide `A strategy is chosen, challenged and turned into a sized plan.` ·
  Enter `The order goes out and fills arrive as separate facts.` · Manage `The position is watched against the plan, candle by candle.` ·
  Exit `The position closes and every dollar is reconciled.` · Blocked `A gate stopped the run before a proposal.`
- Phase of a bar: the last `d.phases` entry with `start <= bar` (planned phases with null start skipped), else the first.

### 3.2 Crew (`CrewView`)
```
<section class="card" aria-label="Crew" style="margin-bottom:16px">
 <div class="cardhead"><div><h2>How the crew is working</h2><small>Work moves through five stages. Each card shows what that agent is thinking as of {t(last)} ET. Select one for its reasoning and evidence.</small></div>
  <div class="legend"><span><i style="width:18px;border-top:2px solid var(--accent)"></i>Latest handoff</span><span><i style="width:18px;border-top:2px dashed var(--amber)"></i>Disagreement</span></div></div>
 <div class="cscroll"><div class="cflow" id="cflow"><svg class="clinks" aria-hidden="true">…</svg><div id="cchips" aria-hidden="true">…</div>
  per CREW_COLS[i]: <div class="ccol"><div class="cstage"><span>{i+1}</span>{stage}</div><div class="cstack">{nodes}</div></div>
 </div></div>
 <div class="controls">[not wall] <div class="scrubwrap" style="margin-right:0"><label for="scrub" class="sr">Replay position</label>
   <input class="scrub" id="scrub" type="range" min="0" max="{d.slots-1}" step="1" value="{last}" style="--p:{pc(last/(slots-1)*100)}" aria-valuetext="{t(last)} ET"></div>
  <div class="ctlrow"><span class="meta" style="margin:0">{t(last)} ET · {n} handoff{s} so far[ · latest: {from} → {to}, {label[S] lowercased}]</span>
   [replaying] <button type="button" class="btn jump" id="tfollow" data-do="tfollow">Jump to latest</button></div></div>
</section>
<div class="crewbot"><div class="stack">{sel≠null ? agentPanel : nothing}{commentaryCard (always)}</div><div class="stack">{handoffs}</div></div>
```
- Stages (static copy, `CREW_COLS`): `Brief` [0] · `Research` [1,2,3] · `Decide` [4,5,6] · `Approve and send` [-2,-1] · `Manage and review` [7,8].
- Node: `<button type="button" class="cnode {busy }{off }{sel}" style="--c:{agentColor}" data-node="{role}" data-do="teamNode" data-arg="{role}" aria-pressed="{sel}">`
  `<span class="chead"><AGlyph role/><span class="cname"><b>{Gateway | You | SHORT_ROLE[role]}</b><span class="cst">{done ? check svg : <i></i>}{word}</span></span></span><span class="csay">{say}</span></button>`.
  The check svg is v7's literal (`width="12" height="12" viewBox="0 0 24 24" aria-hidden="true"`, path `M5 12l5 5 9-10`, stroke 2.6).
  `busy` = state in think/tool/wait; `off` = queued. Words: think `Thinking`, tool `Using a tool`, wait `Waiting for you`,
  answer `Answered`, done `Done`, idle `On watch`, queued `Not yet`.
- `say(role)`: role −2 (static copy over server facts, first match): pending and `sh >= decisionBar` → `The crew is waiting for your call.`;
  `d.auto` → `Not needed. The mandate allows automatic execution.`; a You row titled `You flattened` at or before sh →
  `You flattened the position at {t(bar)}.`; `You approved` → `You approved the order at {t(bar)}.` (replaces v7's literal `10:10`);
  `You declined` or status Declined → `You declined. Nothing was sent.`; else `Nothing needs you yet.`
  Other roles (−1 included): latest `RunSnapshot.thoughts` entry **[S]** of that role with `bar <= sh`, else latest event title **[S]** + `.`, else `Not involved yet.`
  The v8 subtitle (addendum #8) replaces v7's `Work flows left to right.`; everything after it is unchanged.
- Handoffs card: `<section class="card" aria-label="Handoffs"><div class="cardhead"><div><h2>{Handoffs | Handoffs through {name}}</h2><small>Newest first. Click one to jump to that moment.</small></div></div>`
  then per handoff (newest first, filtered to the selected role) `<button type="button" class="hand" data-do="phase" data-arg="{bar}"><span class="dim" style="font-size:12px;padding-top:4px">{t(bar)}</span><span style="display:inline-flex;align-items:center;gap:4px"><AGlyph from xs/><span class="dim">→</span><AGlyph to xs/></span><span><b>{label[S]}</b> [tension: <span class="sev" style="background:var(--amber-bg);color:var(--amber-t)">Disagreement</span>]<span class="muted" style="display:block;font-size:12.5px">{detail[S]}</span></span></button>`;
  none → `<div class="empty">No handoffs yet at this point in the run.</div>`.
- Agent panel, none selected: `<section class="card" aria-label="Agent reasoning">` head `What each agent is thinking` /
  `A short reasoning summary in each agent’s own words, as of {t(last)} ET. Select one for its full trail.`; `<div class="pad" style="padding-top:2px;padding-bottom:2px">`
  then roles `[0..8,-1]`: `<button type="button" class="thought tbtn" data-do="teamNode" data-arg="{ro}"><AGlyph cls="{act if think|tool}"/><div><b style="color">{agentName}</b> <span class="pill" style="margin-left:4px">{LANE_WORD[s]}</span><p>{thought[S] | <span class="dim">Not involved yet.</span>}</p></div></button>`.
  **Note:** v7 renders this panel only when `teamSel!=null` (`(teamSel!=null?agentPanel(r,sh):'')`), so the unselected
  variant is unreachable in Crew. Port that condition exactly; the unselected branch is not built (§11).
- Agent panel, selected: `<section class="card" aria-label="{agentName}"><div class="cardhead"><div class="listrow"><AGlyph lg/><div><h2 style="font-size:16px">{agentName}</h2><small>{duty[S] | Sends orders and reports acknowledgements and fills | The final decision is always yours}</small></div></div><span class="actions"><span class="pill {info if think|tool}">{LANE_WORD[s]}</span><Btn label="All agents" action="teamNode" style_="sm" arg=""/></span></div><div class="pad">`
  + [role ≥ 0] `<div class="quad" style="margin:0 0 14px"><div><small>Model</small><b style="font-size:12.5px">{model[S]}</b></div><div><small>Cost this run</small><b>{money(cost[S]) | —}</b></div></div>`
  + `<div class="eyebrow">Reasoning, in its own words</div>` + thoughts newest first (no name) or
  `<p class="muted" style="font-size:13px">{You: Your answers appear in the commentary. Nothing is inferred about what you were thinking. | Not involved yet at this point in the run.}</p>`
  + [evidence by this role] `<div class="eyebrow" style="margin:16px 0 8px">Evidence it produced · {n}</div><div style="display:grid;gap:10px">{EvCard jump=false}…</div>` + `</div></section>`.
- `agentName`: −1 `gatewayName(d.live)` (`Paper gateway`/`Broker gateway`), −2 `You`, else `ROLE_NAMES[role]`.
- Commentary card: `<section class="card" aria-label="Live commentary"><div class="cardhead"><div><h2>Live commentary</h2><small>Every line the crew said, newest first. Click a line for the evidence behind it.</small></div></div><div class="feedwrap" id="feedList"><Transcript …/></div></section>` (reuses the existing `Transcript`, with C's evidence detail).
- Thought row (shared, `t: Thought`): `<div class="thought"><AGlyph role={t.role}/><div>[withWho: <b style="color">{agentName}</b> ]<span class="dim" style="font-size:11.5px">{t(t.bar)} ET</span><p>{t.text}</p></div></div>`.
  `t.text` is the envelope `summary` (or the `recordNoModelCall` reason when `origin = no_model_call`), shown as is; no `planText`/`envText`.

### 3.3 Evidence (`EvidenceView`)
```
<section class="card pad" style="margin-bottom:16px"><div class="actions" style="justify-content:space-between"><div>
 <h2 style="margin:0;font-size:18px;font-weight:600;letter-spacing:-.01em">Everything this decision rests on</h2>
 <p class="muted" style="margin:4px 0 0;font-size:13.5px;max-width:78ch">Each headline, quote, calculation and rule the crew used, in the order it was found, with its source and the time it was seen. Nothing here was written after the fact.</p></div>
 <div class="stat"><span class="eyebrow">Recorded so far</span><b>{n = cards.length}</b></div></div>   (no " of M" for any run: deviation room-evidence-total)
 [not ended and some sections empty] <p class="dim" style="font-size:12.5px;margin:12px 0 0">Still to come as the run continues: {empty section titles joined " · "}.</p>
</section>
per non-empty section: <section class="evsec"><div class="evhead"><div><h2>{title}</h2><p>{sub}</p></div><span class="pill">{k} item{s}</span></div><div class="evgrid">{EvCard jump}…</div></section>
none: <div class="empty">No evidence recorded yet.</div>
```
Sections (static copy, order fixed): setup `The starting point` / `What every agent was given before forming a view.` ·
why `Why {sym}, and why now` / `The news itself, and the check that it is one new event.` · tradable `Can it actually be traded?` / `Whether the quoted price is real enough to act on.` ·
payoff `Is the payoff worth the risk?` / `What similar events did next, after costs, including the bad cases.` · strategy `Why this strategy` / `Every eligible strategy scored the same way.` ·
risk `What could go wrong` / `The Challenger’s attempt to break the idea.` · plan `Why this size and these levels` / `How the order was sized and where the stop and targets come from.` ·
order `What happened to the order` / `Acknowledgement, fills and protection, as separate facts.` · manage `Why the plan changed` / `The rules that fired while the position was open.` ·
exit `Why it ended, and what it made` / `The exit rule and the reconciled result.`

`EvCard` (shared; `x: EvidenceCard`): `<article class="ev"><div class="actions" style="justify-content:space-between;align-items:flex-start"><span class="actions" style="gap:6px"><AGlyph role={x.role} xs/><span class="tg" style="background:{TS[l][0]};color:{TS[l][1]}">{x.type}</span><span class="dim" style="font-size:11.5px">{badge}</span></span>[jump: <button type="button" class="btn sm ghost" data-do="evJump" data-arg="{x.bar}">{t(x.bar)} on chart</button>]</div><h4>{x.title}</h4>[x.body≠'': <p>{x.body}</p>]<dl>{<dt>{facts[i][0]}</dt><dd>{facts[i][1]}</dd>}…</dl><div class="evsrc">{x.source_label} · seen {x.seen_at_label} ET · {suffix(x.verification)}</div></article>`.
`badge` = `E-{x.number}` (`EvidenceCard.number`, assigned by A's projection in citation order).
`syndicated_of` / `correction_of` are not shown (v7 has no slot). `untrusted` cards render as plain React text, like every card.
Type → letter (`EV_TYPE`): News b, Check v, Quote n, Feature n, Model v, Score g, Scenario a, Rule g, Broker n, Ledger g, Snapshot n, unknown n;
colours from E's `tagStyleByLetter` (`ui/primitives.tsx`, reconciliation #16).
**Source suffix: the closed map of rulings §2, the only UI-composed provenance text.** `source_label` carries only the source name
(A amendment 5), so the UI appends: `synthetic_issuer_release`, `syndication`, `commentary` → `synthetic feed` (the v7 literal; fixture
runs in either book) · `vendor_reported` → `vendor-reported` · `computed` → `desk calculation` · `broker` → `broker report` ·
`ledger` → `ledger` · `snapshot` → `snapshot` · anything else or missing → `unverified`. No value maps to "issuer" or "confirmed".

## 4 Components and props (all new, under `apps/desk-web/src/room/views/`)

| File | Exports | Notes |
|---|---|---|
| `viewData.ts` | `evidenceOf(d)`, `thoughtsAt(d, sh)`, `handoffsAt(d, sh)`, `evidenceFor(d, ev)`, `crewStateAt(d, role, sh)`, `phaseAt(d, bar)` | Pure readers of `d.snap.{evidence,thoughts,handoffs}` and `d.lanes`/`snap.crew`. No arithmetic on money. D adds no field to `data.ts` |
| `copy.ts` | `STORY_BLURB`, `CREW_COLS`, `CREW_WORD`, `EV_SECTIONS(sym)`, `EV_TYPE`, `EV_TS`, `PROVENANCE` | Static v7 copy only |
| `StoryView.tsx` | `StoryView` | §3.1 |
| `useStorySync.ts` | `useStorySync(listRef, pinRef, onActive)` | §6.2 |
| `CrewView.tsx` | `CrewView` | §3.2; selection is `useUi().crewSel` (C's `uiState.ts`), not local state |
| `CrewLinks.tsx` | `CrewLinks` | renders `svg.clinks` + `#cchips` from routed geometry |
| `crewRoute.ts` | `roundPath(pts, rad)`, `routeCrew(input)` | pure port of `roundPath`/`drawCrewLinks` (§6.1) |
| `useCrewLinks.ts` | `useCrewLinks(flowRef, edges, sel)` | measure + ResizeObserver; skips when `.clinks` is `display:none` |
| `AgentPanel.tsx` | `AgentPanel` | selected branch only |
| `EvidenceView.tsx` | `EvidenceView` | §3.3 |
| `EvCard.tsx` | `EvCard`, `EvidenceBehind` | `EvidenceBehind` = v7 `evForEvent` block for C's feed detail |
| `Thought.tsx` | `ThoughtRow`, `ThinkCard` | `ThinkCard` = v7 `thinkCard` for C's side column |
| `index.ts` | re-exports for C | |

`viewData.ts` additionally exports `useRunEvidence(runId, bar?, opts?: {enabled?: boolean})` (reconciliation #12): a hook over A's
`apiX.runEvidence` (`GET /v1/runs/{runId}/evidence`, `getRunEvidence`). It omits `bar` when following the clock (the
server's default is the visible bar) and passes `bar = sh` only while the Crew view replays. It refetches when
`d.snap.last_seq` changes (every run SSE event), and it keys and cancels by `(runId, bar)`. It returns `{cards, loading, error}`.
`enabled` defaults to true. When it is false, the hook sends no request and returns empty cards. The views
pass true. C's Transcript passes `enabled` only while a feed row is open.
`cardsBySeq(cards)`: `Map<seq, EvidenceCard[]>`, built by inverting each card's `event_seqs[]`. The link is many-to-many, so
one card can appear under several rows. `viewData.ts` also exports `crewStateAt`, `phaseAt`, `thoughtsAt(d, sh)`
and `handoffsAt(d, sh)`. The last two only filter `bar <= sh`, with no client cuts.

Props (Room/C passes them; D never reads Room internals):
```ts
interface ViewBase { d: RoomData; known: number /* d.rank, the run clock; ignores replay */ }
StoryView  : ViewBase & { callCard: ReactNode | null /* C renders <CallCard …/> */ }
CrewView   : ViewBase & { sh: number; replaying: boolean; onScrub(bar: number): void; onFollow(): void;
               onPhase(bar: number): void /* Room's existing phase handler: tape.view = bar>=known?null:bar */;
               feedOpen: number | null; feedHot: number | null; onFeedOpen(id: number): void }
EvidenceView: ViewBase & { onJump(bar: number): void /* setRoomView('live'), cap=null, view = bar>=known?null:bar, scrollTo(0,0), focusChart() */ }
EvCard     : { d: RoomData; x: EvidenceCard; jump?: (bar: number) => void }
EvidenceBehind: { d: RoomData; e: Ev; cards: EvidenceCard[] /* C's Transcript passes the run's cards */ }
ThoughtRow : { d: RoomData; t: Thought; withWho: boolean }
ThinkCard  : { d: RoomData; sh: number; onAllAgents(): void /* setRoomView('team') */ }
```
`EvidenceCard`, `Thought` and `Handoff` are the generated `Schemas[...]` types from A's contract (step 1 of rulings §9).

**Seams D uses (canonical names, rulings §4):**
1. **`Chart` (C):** `staticMode?: boolean` (default false), and `onCandle` becomes optional.
   - With `staticMode` the Chart emits no `.hit` buttons and no drag handles (v7 `chartStatic`); nothing else changes. `filter` and `hover` are null.
   - The `.tv#tv[data-hl]` wrapper stays outside Chart and is rendered by StoryView.
2. **`room/uiState.ts` (C):** `UiState.roomView`, `crewSel`, and `setRoomView(v, o?: {crewSel?: number|null})`.
   - `CrewView` reads `useUi().crewSel`. A node click calls `setUi({crewSel: same ? null : role})`, and "All agents" sets it to null.
   - The switch handler resets `tape.filter`, and for `story` also `tape.view`. D's views mount and unmount on the switch.
   - Ask's `askTeam` opens with `crewSel: 5`.
3. **`focusChart()` (C):** called after `onJump`.
4. **`Transcript` (C):** the feed detail renders `<EvidenceBehind d e cards/>` before `<details>` and drops the old `Evidence E-n` row.
5. **Live side column (C):** renders `<ThinkCard/>` after the call card.
6. **`tagStyleByLetter` (E):** exported from `ui/primitives.tsx`.

## 5 Data (A's contract: `A-data-contracts.md` §4.3, §4.4, §5.4; rulings §2, §6.4–6.5)

| Datum | Source | Notes |
|---|---|---|
| Evidence cards | `GET /v1/runs/{runId}/evidence` → `RunEvidence{run_id, run_source, as_of_bar, cards: EvidenceCard[]}` via `useRunEvidence` | `EvidenceCard{ref, section, type, role, bar, event_seqs, number, seen_at_label, title, body, source_label, verification, facts, untrusted, syndicated_of, correction_of}`. Cards come in server order, are grouped by `section` in `EV_SECTIONS` order, and keep server order within a section |
| Row → card link | `EvidenceCard.event_seqs[]` (many-to-many) matched to `Ev.seq` | Replaces v7 `EV_LINK`. Used by Story chips, `EvidenceBehind` and the agent panel's "Evidence it produced" (cards with `role === sel`) |
| Header count | `cards.length` | No total; " of M" is dropped for every run (rulings §2) |
| Thoughts | `RunSnapshot.thoughts: {seq, bar, role, text, origin, untrusted}[]` | `role` allows −1 and −2 (A amendment 4). One entry per role event visible at the clock; `text` is the envelope `summary`, never raw reasoning |
| Handoffs | `RunSnapshot.handoffs: {seq, bar, from, to, label, detail, tension, event_id}[]` | `from`/`to` allow −1 and −2. Server rules (A §5.4) decide edges and tension; the UI only filters `bar <= sh` and merges per `from>to` for drawing |
| Crew state | existing `lanes` (fixture); fallback existing `crew` (Market, no lanes) | `crewStateAt`: v7 `stOf` over lanes; when `lanes` is empty, `snap.crew[role].state` (sh = clock on Market runs) |
| Model, cost, duty | existing `role_states[role].{model,cost,duty}` | cost is a Decimal string, formatted with `money()` |
| Shares, P&L, close, phases, symbol, live, pending, auto, decision bar | existing `RoomData` | `positionByBar`, `pnlByBar`, `bars`, `phases`, `symbol`, `live`, `decisionBar`, `auto`, and C's `isAwaitingDecision` for pending |

**Market runs.** News cards come from the `news_item` rows that the News analyst's event cites:
- `verification = vendor_reported`, enforced by a contract check. The UI suffix reads `vendor-reported`.
- `source_label` is the vendor or publisher name.
- `facts` `Kind` reads `Vendor-reported`.
- The body may be empty. Article content is not stored.

Thoughts have `origin = no_model_call` for the skipped roles, with the reason as `text`. Handoffs are News analyst
edges plus server edges.

**Fixture runs.** The KITE copy is served by A's projection and the app's mock server (`src/mocks`, owned by
A-web), so parity can run. D does not touch `data.ts`, `src/mocks`, `api/**` or contracts.

## 6 Geometry and performance

### 6.1 Crew links (`crewRoute.ts` pure, `useCrewLinks.ts` measuring)
`routeCrew({W, H, rects: Record<role, {l,r,t,b,cx,cy}>, edges, sel, still})` → `{ paths: {d, cls, marker, dot}[], chips: {x,y}[] }`, a line-for-line port of `drawCrewLinks`:
1. Edges: `handoffsAt(d, sh)` merged per `from>to` (tension sticky), `isNew = bar === latestBar && !tension`.
2. Classify per edge: `same` (|a.l−b.l|<4), `fwd` (a.r<b.l), `far` (back and gap > card width), else `back`; sides
   `sa = same||fwd ? r : l`, `sb = same ? r : fwd ? l : far ? b : r`.
3. Ports: group by `role+side` (bottom excluded), sort by the other end's `cy`, spread 14px around `cy`, clamp to `[t+12, b−12]`.
4. Routes (orthogonal, in the column gaps): fwd `[[a.r,ya],[mx,ya],[mx,yb],[b.l−2,yb]]`, mx = mid-gap; back mx = mid-gap + 9;
   same x = a.r + (|Δcy| > 1.4·height ? 24 : 13), chip at `[x, mid]`; far via `H−12` gutter to `[b.cx, b.b+2]`.
5. `roundPath(pts, 9)` with v7's de-dup (<0.5px) and corner radius `min(9, l1/2, l2/2)`, `L`/`Q` commands, same number formatting (plain JS number → string).
6. Draw order: sort by `(isNew, tension)` ascending. Class `cl {tension }{new }{sel|dim when sel≠null}`, `marker-end="url(#cm-{t|new|n})"`.
   `<defs>` with three markers `cm-n`, `cm-new`, `cm-t` (viewBox 0 0 10 10, refX 9, refY 5, 9×9, userSpaceOnUse, auto, path `M1 1.5L9 5L1 8.5z` class `cmk-{k}`).
   Animated dot `<circle r="3.5" class="cdot"><animateMotion dur="1.8s" repeatCount="indefinite" path="{d}"/></circle>` only when `isNew && !still && shown`.
   Tension chip `<span class="cchip t" title="Disagreement" style="left:{x}px;top:{y}px">≠</span>` when shown, at the badge point or `pts[1]`.

React side: `CrewLinks` renders the SVG and chips as JSX (no `innerHTML`). The svg gets `viewBox="0 0 W H" width=W height=H`.
`useCrewLinks` does all reads in one pass inside `useLayoutEffect`: the `#cflow` rect, `offsetWidth/Height`, and every
`[data-node]` rect via one `querySelectorAll`. It then computes and calls `setState` once, and only when a rounded
geometry signature changed. That avoids a render loop: the SVG and chips are absolutely positioned with
`pointer-events:none`, so writing them never changes layout. It re-measures on:
(a) edges, sel or sh changes (deps);
(b) a `ResizeObserver` on `#cflow` and on each `.cnode` (csay wrap changes node height without changing the flow width), coalesced to one `requestAnimationFrame`;
(c) `document.fonts.ready` once.
**Phones (v8, addendum #8):** at ≤760px `ennead8.css` makes `.cflow` a block, hides `svg.clinks` and `#cchips`, and stacks the columns.
Each measure pass first checks `svg.clinks`: if `getComputedStyle(svg).display === 'none'` (or `offsetParent === null`), it
skips all reads and sets empty geometry. The `ResizeObserver` stays attached, so crossing back above 760px re-measures.
No rect is read and no error is thrown while hidden. Unmount cancels the frame and disconnects the observer. `still` = `matchMedia('(prefers-reduced-motion: reduce)')`, read
through a small hook that listens for changes. Guard `typeof ResizeObserver/matchMedia` (jsdom). `.cscroll` scrolls
horizontally under 1080px (`.cflow{min-width:1080px}`). Rects are relative to `#cflow`, so scrolling needs no re-measure.

### 6.2 Story scroll sync (`useStorySync`)
v7 picks the `.sstep` whose centre is nearest `0.45·innerHeight` on a rAF-throttled window scroll. The port uses one
`IntersectionObserver` (root = viewport, `rootMargin: '-45% 0px -55% 0px'`, threshold 0) on every `.sstep`. That
gives a zero-height line at 45%, and the intersecting step is the active one; when none intersects (a chapter
heading), the current step is kept. Below 1100px the sticky pin (`top:62px`, chart 250px) covers that line, so the
hook measures `pinRef` with a ResizeObserver and rebuilds the observer with top margin `max(45%, pinBottom+16px)`.
On an active change: `setActive(id)`. Only two `StoryStep`s (memoised) re-render, plus the pin. Chart and
`storyStat` are memoised on `(bar, ov)`, so steps on the same bar do not redraw the chart. A click selects the step
and `scrollIntoView({block:'center', behavior: still ? 'auto' : 'smooth'})`, and observer updates are ignored until
`scrollend` (fallback 700 ms) so the smooth scroll does not walk the selection. Without `IntersectionObserver` (jsdom)
only clicks select. The active id survives snapshot updates: keep it if it is still in the list, else the first row
(v7 `evs.find(…)||evs[0]`).

## 7 States

| State | Story | Crew | Evidence |
|---|---|---|---|
| Empty run (no rows ≤ known) | `The story starts when the crew speaks.` | all nodes `Not yet`/`off`, `No handoffs yet at this point in the run.`, meta `0 handoffs so far` | header `0`, pending list of all ten sections, then `No evidence recorded yet.` |
| Evidence loading / error | chips absent until cards load | agent panel evidence block absent until loaded | header and sections render when `cards` arrive; on error `<div class="empty">No evidence recorded yet.</div>` plus the app's existing load-error notice (no reference state) |
| Abstained | rows to the Blocked phase; Blocked blurb | server lanes, thoughts and handoffs end where the run did; others `Done`/`Not yet` | cards so far; once terminal no pending line |
| Pending | call card slot after the steps | You node `The crew is waiting for your call.` (busy, wait) | pending line lists the remaining sections |
| Declined | rows end at You declined | You node `You declined. Nothing was sent.`; thoughts as served | terminal: no pending line |
| Flattened / cancelled | You flattened / You cancelled rows (Answered tag) | You node uses the flattened copy; server cuts edges after the flatten bar | order/exit items as served |
| Auto mandate | no You rows | You node `Not needed. The mandate allows automatic execution.` | — |
| Replay (fixture) | uses `known` (clock), not the replay bar, as v7 does | uses `sh`; `Jump to latest` shown when replaying | uses `known` |
| Market run (wall) | `d.label`, bars grow, chart slots = `d.slots` | no scrub (deviation `room-market-no-controls`); crew state from `snap.crew`; few handoffs; mostly `Not involved yet.` | News cards `vendor-reported`, empty body omits `<p>` |
| Paper vs live book | gateway actor `Paper gateway`/`Broker gateway` | agentName likewise; node label stays `Gateway` | fixture runs say `synthetic feed` in both books; a live Market run's fills say `broker report` |
| ≤1100px | single column, pin on top (`top:62px`, chart 250px, `.pad` hidden by CSS) | `.crewbot` single column; flow scrolls sideways | grid auto-fills to one column |
| ≤760px | pin `top:54px` | v8: columns stacked, no connectors or chips, `.csay` 4 lines; no measuring (§6.1) | `.evhead` alignment by CSS |

## 8 Accessibility
- Story: steps are real `<button>`s in reading order. Focus (Tab) also selects the step, without scrolling, so
  keyboard users get the chart following them. `storyStat` is not live (no announcements while scrolling). The
  pin keeps `aria-label="Chart following the story"`; the Chart's own `role="group"` summary describes the shown bar.
- Crew: SVG links and chips are `aria-hidden`. The Handoffs list is the text equivalent of every link, with
  "Disagreement" as text, not colour alone. Nodes are toggle buttons with `aria-pressed`; selecting one moves no
  focus. The `All agents` button resets. The animated dot and the pulse are off under reduced motion (the dot in
  code, the pulse via CSS `animation` in `ennead8.css`; if that file lacks a reduced-motion rule, flag it to the lead,
  but do not edit it). The scrub keeps `aria-valuetext="{t} ET"`.
- Evidence: one `h2` per section, `h4` per card, `dl` pairs. The jump button's text names the time. `evJump`
  calls C's `focusChart()` after the switch, so focus is not lost on `scrollTo(0,0)`.
- Server text goes through React text nodes only (no `dangerouslySetInnerHTML`). Cards and thoughts with
  `untrusted: true` (vendor headlines, model text, E-90 commentary) are plain text only (rulings §2).

## 9 Tests to write first (vitest, jsdom)

**Loader.** Tests use the one shared loader `__tests__/ennead-ref.ts`, which the lead repoints at
`docs/design/ennead-v8-reference.html` with `matchMedia` and `scrollIntoView` stubs (rulings §4). D creates no local
loader. The mock keeps `roomView`/`teamSel` out of storage, so tests reach the views by clicking:
`act('roomView','story'|'team'|'evidence')` and `act('teamNode','5')`. jsdom rects are all zero, so parity excludes the
*contents* of `svg.clinks` and `#cchips`; the empty elements and their attributes are still compared.

| File | Asserts |
|---|---|
| `__tests__/room/views/crewRoute.test.ts` | `roundPath` equals v7's own `roundPath` (evaluated in the loader's window) on 6 point sets (straight, L, Z, de-dup, tiny corner); `routeCrew` on hand-made rects: fwd/back/same/far classification, port spreading and clamping, draw order, classes, chip points, no dot when `still` or dimmed |
| `__tests__/room/views/viewData.test.ts` | `crewStateAt` equals v7 `stOf` on fixture lanes at bars 0, 5, 10, 13, 20, 23; falls back to `snap.crew`; `phaseAt`; `thoughtsAt`/`handoffsAt` filter `bar <= sh` only (no client cuts), roles −1/−2 kept; `cardsBySeq` inverts `event_seqs[]` (one card under two rows); `useRunEvidence` omits `bar` when following, passes `sh` when replaying, refetches on `last_seq` change, ignores a stale response, sends no request when `enabled: false` |
| `__tests__/room/views/story.test.tsx` | empty copy; chapter headings and blurbs; `on` follows click; `storyStat` uses `d.label` and server strings; call card slot only when pending; chips from cards whose `event_seqs` include the row's `seq`; Chart rendered with `staticMode` (no `.hit`) |
| `__tests__/room/views/crew.test.tsx` | node words, `say` copy for every You branch; selection filters handoffs and title `Handoffs through Challenger`; `hand` click calls `onPhase(bar)`; wall run has no `#scrub`; agent panel selected branch reads `useUi().crewSel`; v8 subtitle `Work moves through five stages.`; **phone**: with `.clinks` computed `display:none` (stubbed `getComputedStyle`), no `getBoundingClientRect` call, no paths, no chips, no error |
| `__tests__/room/views/evidence.test.tsx` | sections in order, `Why {sym}, and why now`; header is `n` only (never ` of `); pending line; `evJump` calls `onJump(bar)`; **suffix map**: every `verification` value → its rulings §2 suffix, unknown → `unverified`; **vendor wording**: a Market run whose cards are all `vendor_reported` News (with neutral `source_label`/titles) renders `vendor-reported`, never `synthetic feed`, and no UI-composed text in Evidence, Story chips, `EvidenceBehind`, `ThinkCard` or `AgentPanel` matches `/issuer\|confirmed/i`; empty body omits `<p>` |
| `__tests__/room/views/vendor-wording.test.tsx` | the rulings §5 extension: the same `/issuer\|confirmed/i` check over UI-composed strings of a Market run in E's Ask answers ("Show me the news behind this") and B's Desk (queue and "What the crew is watching"). It imports their components read-only; if either is not built yet, that case is `test.todo` naming the owner |
| `__tests__/room/views/think.test.tsx` | moved from C: `ThinkCard` picks busy roles' latest thoughts, else the last; `Working right now` / `Most recent`; `All agents` calls `onAllAgents` |
| `__tests__/room/views/parity-v8.test.tsx` | v8 vs app through the shared `normalize`/`firstDiff` and `shared.ts` replacements, plus `data-sid` (bar*100+i vs seq) and the `clinks`/`cchips` content strip. States: approved bars 10, 12, 20, 23; pending (bar 10); declined; abstained (wide-spread fixture); flattened; live book (with `LIVE_COPY`). Views: story (default step and after `storyStep` on the 3rd step), team (none selected; `teamNode 5`; `teamNode -1`), evidence; each at 1440 and at 390×844 (phone; Crew compared without connectors). Evidence parity adds a replacement for the reference's ` of 27` (deviation `room-evidence-total`). **Blocked until** A's mock server serves the KITE evidence, thoughts and handoffs; until then each case is `test.todo` with that reason |

Write the pure tests (`crewRoute`, `viewData`) and the suffix/vendor-wording tests before any component.

## 10 Owned paths (dev slice D)
- `apps/desk-web/src/room/views/**` (all files in §4)
- `apps/desk-web/src/__tests__/room/views/**` (all files in §9; no loader)

Read-only imports: `room/data.ts`, `room/uiState.ts` (`useUi`, `setUi`, `setRoomView`), `room/Timeline.tsx` (`LANE_WORD`),
`room/Transcript.tsx`, `room/Chart.tsx`, `room/CallCard.tsx` (types), `api/client.ts` (`apiX.runEvidence`, `Schemas`),
`ui/*` (`tagStyleByLetter`), `__tests__/ennead-ref.ts`, `__tests__/room/{helpers.tsx,shared.ts}`. Not owned by D:
`room/Room.tsx`, `uiState.ts`, `Chart.tsx`, `Transcript.tsx`, `Side.tsx`, `CallCard.tsx` (C); `room/data.ts` (C);
`src/mocks/**`, `api/**`, contracts (A); `ui/**`, `__tests__/ennead-ref.ts` (lead, then E).

## 11 Deviations (proposed rows for `apps/desk-web/e2e/deviations.ts`, then regenerate)

| id | route | kind | reference | app | reason |
|---|---|---|---|---|---|
| room-evidence-total | room | text | Evidence header `Recorded so far` value: `N of 27` | `N` | The server sends the cards recorded so far, not a total; the UI does not invent one (rulings §2). |
| room-evidence-source-market | room | behaviour | Evidence card source line, Market run (no reference state): `synthetic feed` | `vendor-reported` | Market news is vendor data and never issuer-confirmed; the suffix comes from the card's `verification` (rulings §2). |
| room-crew-thought-handoff-copy-real | room | behaviour | Crew and side "What the crew is thinking" text, and Handoffs labels, on the real stack (the mock server serves the reference copy, so fixture parity holds): several first-person thoughts per role; `Verify the release` | one thought per role event (the envelope `summary`); each handoff label is the event's display title | A §4.4/§5.4: thoughts are the events' user-visible summaries and handoffs are projected from the trace; the UI invents no copy. |
| room-evidence-body-empty | room | behaviour | Evidence card of a vendor headline (no reference state): a `p` body | absent | Article bodies are not stored; only the headline is shown. |
| room-crew-you-approved-time | room | text | `You approved the order at 10:10.` | `You approved the order at {time of the approval row}` | The reference hardcodes the fixture time; the app uses the run's own approval time (same value on the fixture). |
| room-crew-market-no-scrub | room | behaviour | Crew view controls, Market run: `Replay position` | absent | Same as `room-market-no-controls`, in the Crew view. |

Dropped deliberately (no row needed, no reference state): the unselected `agentPanel` branch, which v7 never shows in Crew.

## 12 Open questions
1. **Market handoffs.** A §5.4 gives News analyst edges plus server edges. The Crew map will be sparse but correct; no UI change is needed.
