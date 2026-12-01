# Ennead_8 · Cross-area reconciliation (review, 2026-12-01)

Reviewer: Opus, docs only. Inputs: CLAUDE.md, `00-delta-inventory.md`, `01-v8-addendum.md` (v8 is the build target), `A-data-contracts.md` (present, 481 lines), `B-desk.md`, `C-room-live.md`, `D-room-views.md`, `E-ask-shell.md`.
**Rule used throughout: A's contract wins on data shape** (C §0 already says "A's name wins"). On UI seams, the area that owns the file wins, and the consumer adapts. Each "Canonical" line below is what the dev plan should freeze. Read every "v7" path in A–E as v8 (addendum).

The biggest seam: **A designed a precomputed grid (`GET plan-options`, no per-drag calls, no clamping). C and E designed a per-drag `POST plan-preview` with server clamping.** A's grid is canonical. It removes C's debounce, abort, LRU and request-budget machinery and E's clamp assumption (details in §1 and §4).

## 1 Interface table

| # | Seam | Provider → consumer | As written | Mismatch | Canonical |
|---|---|---|---|---|---|
| 1 | `CallCard` | C → B, D(Story slot) | B: `CallCard(CallProps & {context?:'room'\|'desk'})`. C: `CallCard(p: CallCardProps)` with `neg`, `onApprove(override)`, no `context` | `context` missing in C | `room/CallCard.tsx` (C): `CallCard(p: CallCardProps & { context?: 'room'\|'desk' })`. `context` only suppresses handles (there are none on the desk anyway); the draghint copy is unchanged (B Q1, C §11 agree) |
| 2 | `useCallCard` | C → B | B asks for it. C does not define it; it tells B to call `useNegotiation(d)` and wire approve/decline itself | **Missing in C.** B would have to copy Room's closures (`Room.tsx:189–226`), which B forbids | C extracts those closures into `useCallCard(runId): { props: CallCardProps \| null; loading: boolean; error?: string }`, and `Room.tsx` uses it too. One implementation |
| 3 | `DeskCallCard` | C → B | B: `DeskCallCard({runId})`. C: absent | Missing in C | C exports `DeskCallCard({ runId })` = `useCallCard` + `<CallCard context="desk"/>`. B's `ApprovalItem` renders only this |
| 4 | `useNegotiation` / `Negotiation` | C → B (through 2), E | C: `{negotiable, draft{stop,t2}, terms, stale, error, blocked, override, setDraft, nudge, reset, substitute}`; `Issue{block}`; `PlanOverride{stop_trigger,target2_price,terms_digest}` | Built around preview: `stale` and debounce. `target2_price` and `block` don't match A. `substitute` conflicts with A §11.4 and D §1 | `useNegotiation(d)`: `{ options: PlanOptions\|null; editable; draft: string\|null /* stop grid string */; point: PlanPoint /* selected, else crew */; blocked; override: PlanOverride\|null; setDraft(kind:'stop', price); nudge(kind:'stop', ±1); reset() }`. `PlanOverride` = A §4.2 `{stop_trigger, target2?: null, terms_digest}`. Drop `stale`, `substitute`, `t2` until §11.1 is decided. The store is keyed by `(decision_id, proposal_digest)`, held at module level and shared by Desk, Room and Ask |
| 5 | `previewPlan` | A → C, E | C: `previewPlan` → `POST /v1/decisions/{id}/plan-preview`. E: `POST …/plan:preview`, server clamps. A: `GET …/plan-options` (`getPlanOptions`) plus `apiX.planOptions(decisionId)` | **Three names, two verbs, clamp vs no clamp** | **Remove `previewPlan`.** Use `apiX.planOptions(decisionId)` (A, `api/client.ts`), cached by `(decision_id, proposal_digest, mandate_revision)` and invalidated on run SSE events. The client snaps to `points[]` by grid index |
| 6 | `applyPlanEdit` | C → E | E: `applyPlanEdit(runId, kind, price)` "through C's override endpoint". C: only `setDraft`. A: Ask "sets the client draft… never approves" | Missing in C. E assumes a server write; there is none | C exports `applyPlanEdit(runId, kind:'stop', price: string): { ok: true } \| { ok: false; reason: string }` from `room/negotiation.ts`. It resolves the decision, then checks grid membership with `sameDecimal` from `room/ticks.ts`. On success it sets the draft. **No network write.** An off-grid price returns a reason and the nearest bound (A §4.6). `kind:'t2'` returns "This plan has no second target." while `bounds.target2` is null |
| 7 | Chart static flag | C → D | C: `static?: boolean`. D: `staticMode?: boolean` (`static` is reserved when destructured), with `onCandle` optional | Name | `staticMode?: boolean` plus optional `onCandle`. C's `showHandles` stays internal and is derived from the §7 rule |
| 8 | `ViewSwitch` / `RoomView` / `roomView` | C → D, E | C: `RoomView='live'\|'story'\|'team'\|'evidence'`, `UiState.roomView`, `ViewSwitch()` in `uiState.ts` | Agreed | As C. The switch handler clears `tape.filter`, and also `tape.view` for story (D seam 2) |
| 9 | `setRoomView` + crew selection | C → E (askApply, askEvidence, askTeam) | E calls "D's `setRoomView`" and passes `{teamSel:5}`. D keeps `sel` as **local** `CrewView` state | Wrong owner (C owns `uiState.ts`). Ask cannot reach local state | `room/uiState.ts` (C): `setRoomView(v: RoomView, o?: { crewSel?: number \| null })`. `UiState` gains `crewSel`, and D's `CrewView` reads and writes `useUi().crewSel` in place of local state |
| 10 | `selectRunId` | C → B, E | E asks D to export it from `room/uiState.ts` | Wrong owner | C exports `selectRunId(runs, ui)` from `room/uiState.ts`. B's `useCurrentRun()` and E's Ask both use it |
| 11 | `deskQueueTitles` | B → E | E: `deskQueueTitles(store): string[]`. B: `useDeskQueue()` (a hook) plus `DESK_TITLES` | E's loader is async and not a hook | `screens/desk/queue.ts` (B) exports pure `toDeskItems(att: Attention): DeskItem[]` and `deskQueueTitles(items, env): string[]`. Ask calls `getAttention`, then these two |
| 12 | `EvCard` / `EvidenceBehind` | D → C (Transcript `.fdetail`) | D: `EvCard{d, x: EvidenceItem, jump?}`, `EvidenceBehind{d, e}`. C: "renders D's EvCard" | Data source: D reads `d.snap.evidence`, but A serves a separate endpoint | D adds `useRunEvidence(runId, bar)` in `room/views/viewData.ts` over A's `apiX.runEvidence`. Props become `EvCard{d, x: EvidenceCard, jump?}` and `EvidenceBehind{d, e, cards: EvidenceCard[]}`; C's Transcript passes the cards |
| 13 | `ThoughtRow` / `ThinkCard` | D ↔ C | C: `room/ThinkCard.tsx`, `ThinkCard{d, sh, neg}`. D: `room/views/Thought.tsx` exports `ThoughtRow` and `ThinkCard{d, sh, onAllAgents}` | **Two owners and two prop shapes** | D owns it (`room/views/Thought.tsx`): `ThinkCard{d, sh, onAllAgents}`. No `neg`, because thoughts are not rewritten (§4.4). C renders it after the call card in `Side`, and C's `think.test.tsx` moves to D. `agentName` lives in `views/copy.ts` |
| 14 | D view props | C → D | C passes `{d, sh, known, neg, tape, patch}`. D defines per-view props (`StoryView{d, known, callCard}`, `CrewView{…onScrub,onFollow,onPhase,feed*}`, `EvidenceView{d, known, onJump}`) | Shape | D's props win (D names the components); C adapts in `Room.tsx`. C also exports `focusChart()` for `evJump` (D Q6) |
| 15 | v7/v8 jsdom loader | lead → B, C, D, E | B: a new lead-owned `__tests__/ennead7-ref.ts`. C: a local `__tests__/room/ennead7-ref.ts`. D: a local `__tests__/room/views/ennead7-ref.ts` with `matchMedia`/`scrollIntoView` stubs. E: repoint the shared `__tests__/ennead-ref.ts` | **Four loaders**, and all of them point at v7, not v8 | **One loader.** In lead step L1 the lead repoints the shared `__tests__/ennead-ref.ts` to `docs/design/ennead-v8-reference.html` and adds D's `beforeParse` stubs; E owns it afterwards. C and D create no local copies |
| 16 | `TS` tag colours | E → D | D duplicates them unless `ui/primitives.tsx` exports them | — | E exports `tagStyleByLetter` from `ui/primitives.tsx` (E owns `ui/**`) |
| 17 | `openLiveReview(runId, override)` | C → B (through 2) | C defines it; B requires the live path never to be bypassed | Agreed | As C. The dialog shows the selected `PlanPoint`, with no re-preview (the grid is already fresh) |
| 18 | "Pending" test | C → B, E | B: `status==='Review ready' && authority!=='auto_paper'`. E: status + authority `review` + no answer. C: `d.pending` | Three rules | One helper, `isAwaitingDecision(run, decision)`, in `room/data.ts` (C), backed by `Decision.state === pending_approval`. Desk items come from A's `getAttention` |

## 2 Data requests to A (merged, de-duplicated)

**Provided by A as written.** Consumers switch to these names.

| Field / endpoint | Asked by (their name) | Canonical (A) |
|---|---|---|
| Negotiation grid and terms | C `review.negotiation`, `plan-preview`; E `plan:preview` | `GET /v1/decisions/{id}/plan-options` → `PlanOptions{editable, not_editable_reason, quantity, crew, bounds{stop, target2:null}, points[], …}` |
| Reward sum and ratio | C `review.reward_total`, `reward_ratio` (null = "under 1 to 1"); E `reward_both_targets` | `PlanPoint.reward_total` and `risk_reward_label` (a server string, rendered as is). The `.rr` third segment and the "+{x} at T2" text use `reward_rest` with `rest_kind`; see the conflict list |
| Plan issues | C `Issue{role,block,code,text}`; E `{role,blocking,text}` | `PlanIssue{code, role, blocking, gate, text}`: **`blocking`, not `block`** |
| Approve override | C `{stop_trigger,target2_price,terms_digest}`; E (write on apply) | `ApproveRequest.plan_override{stop_trigger, target2?:null, terms_digest}`, sent only from the approve click |
| Stale-terms error | C `409 TERMS_CHANGED` | `409 PRECONDITION_FAILED` with `current: PlanPoint`. C keeps its toast copy |
| After approval | C `decision.plan_override`, `decision.substitutions` | `Decision.amendment` and `Decision.effective`. **No `substitutions`** (A §11.4) |
| Thoughts | C `snapshot.thoughts{role,bar,text}`; D `thoughts{role,bar,text,event_id}` | `RunSnapshot.thoughts: {seq, bar, role, text, origin, untrusted}[]`. D uses `seq` in place of `event_id` |
| Handoffs | D `{seq,bar,from_role,to_role,label,detail,tension}` | `RunSnapshot.handoffs: {seq, bar, from, to, label, detail, tension, event_id}[]`. **`from`/`to`**, not `from_role`/`to_role` |
| Desk queue | B (optional) attention list, `awaiting_decision`; E "what needs me" | `GET /v1/accounts/{id}/attention` → `AttentionItem` oneOf. B builds `useDeskQueue` on it (B said only that hook changes) |
| Position risk | E `{shares,symbol,stop_price,loss_at_stop,loss_at_gap,gap_offset}` | `RunSnapshot.risk_now{held_qty, avg_entry_price, protective_stop, loss_at_stop, gap_price, loss_at_gap, trailing_exit_close}` |
| Costs | E `spend.full_run_estimate`, server-sorted `role_costs` | `spend.settled`, `role_states[].cost` (sorted by Decimal compare, no arithmetic), `ModelRoutingSummary.est_cost_per_run` |
| Market valuation stats | B | already in OpenAPI; A regenerates `schema.d.ts` |

**Gaps: A must add these, or the consumer takes the stated fallback.**
1. `PlanPoint.standing_issue` or nothing new. C wants `review.standing_issue{role,text}` for the fixed Challenger line. **Proposal:** C renders the first `RunSnapshot.dissents` record of the current plan version, so A adds nothing. A confirms the `dissents` shape includes `{plan_version, severity, text, bar}`; E's challenger intent needs the same fields.
2. `RunSnapshot.rationale_seqs: int[]` (B §5, Q6). Without it, Market approvals show an empty "Why the crew wants this trade". Fallback: title match on fixture runs only.
3. `RunEvidence` additions: `number: int` (the E-n badge, assigned by the projection in citation order; D), `expected: int|null` (D `evidence_expected`), `independent_events: int` (E's news intro count words).
4. `EvidenceCard.event_seq` should become `event_seqs: int[]`. D's Story chips, C's feed detail and v7 `EV_LINK` are many-to-many. The client inverts the list.
5. `risk_now.gap_offset` (a Decimal string). E's copy "If price gaps 60 cents through it" would otherwise need a subtraction in the browser. The alternative is a deviation that prints `gap_price`.
6. Strategy selection: E wants `chosen{name, score_bp, summary}` and `runner_up{…}`. A points to `proposal_extras.{rationale, runner_up_note}` plus `candidates[].score`. A confirms the runner-up name and score are reachable without client joins, or adds `proposal_extras.runner_up{name, score_bp}`.
7. Thought and handoff path cuts. D needs the server to cut thoughts and handoffs on declined, flattened, cancelled, abstained and auto paths. A §4.4 says only "visible at clock bar". A adds the cut rules to §5.4, with vector cases.
8. Attention for an account-level pause. B wants a single "All mandates" item (`accountLevel`). `AttentionItem.mandate_paused` has no such variant, so A adds `{kind:'entries_paused', environment}`.
9. `routingSummary.staged` scope (per book?), from B Q5. A confirms.

**Conflicts that need a decision (the lead decides; the user decides where marked).**
- **C1 Target 2 (user).** A ships stop only (`bounds.target2:null`). B, C and E assume a draggable T2 (50.90–51.25). Until the user picks A §11.1 (a) or (b): no T2 handle, Ask answers "no second target", and the draghint ("Stop or Target 2") becomes a deviation row `room-plan-no-target2` (C). The mock world's `secondTarget` option keeps a test path for (b).
- **C2 Reward numbers.** Server: 18.00 + 8.55 trailing = "1.1 to 1". Mock: 18.00 + 16.05 = "1.4 to 1". Parity copy "+{t2} at T2" breaks. C files `room-plan-reward-rest` (the text reads the server's rest leg). C's proposal to retire `room-risk-reward-label` is **withdrawn**: the row stays, with new text.
- **C3 Evidence location and provenance.** D wants `snapshot.evidence[]` with `provenance{synthetic, vendor_reported, market_data, broker, desk}` and builds the suffix in the UI. A serves `getRunEvidence` with `verification{synthetic_issuer_release, syndication, commentary, vendor_reported, computed, broker, ledger, snapshot}` and a server-built `source_label` ("· synthetic fixture"). v8 parity needs `… · seen HH:MM:SS ET · synthetic feed`. **Canonical:** A's endpoint and A's `verification` enum. A sends `source` (publisher only) instead of a composed `source_label`. D's closed UI map is rekeyed: fixture runs → `synthetic feed`; market runs: `vendor_reported`→`vendor-reported`, `computed`→`market data`, `broker`→`broker report`, `ledger`→`desk record`, else `unverified`. The rule that no value means "issuer" or "confirmed" stays on both sides. `facts [[l,v]]` (A) replaces D's `fields{label,value}`. `seen_at_label` (A) is accepted.
- **C4 Vote recolouring.** C follows the mock (issues turn votes red or amber, "M object"). A §11.5 says agents did not vote on the user's edit. **Recommendation:** A's position (truthful), with deviation row `room-call-votes-as-cast`. The issues still render under their domain role's glyph.

## 3 Path-ownership conflicts

| Path | Claimed by | Single owner | Note |
|---|---|---|---|
| ThinkCard (`room/ThinkCard.tsx` vs `room/views/Thought.tsx`) | C, D | **D** (`room/views/Thought.tsx`) | C does not create `room/ThinkCard.tsx`. `think.test.tsx` moves to `__tests__/room/views/` |
| `room/uiState.ts` (`selectRunId`, `setRoomView`, `crewSel`) | C (file); E asks D | **C** | |
| `room/data.ts` | C modifies; D says A owns it | **C** (inside `room/**`) | A changes only `api/types.ts` and `schema.d.ts`. C normalises new fields; D reads them |
| `__tests__/ennead-ref.ts`, plus new `ennead7-ref.ts` copies | E; lead (B); C local; D local | **Lead in L1, then E** | No other loader files. Point it at **v8** |
| `__tests__/ennead-ref.test.ts`, `ennead8-css.test.ts` (E wrote `ennead7-css`) | E, lead | **Lead in L1, then E** | The new test pins the v8 HTML and `ennead8.css`, and asserts nothing imports `ennead.css` or `ennead7.css` |
| `src/main.tsx` stylesheet import | lead (B), E | **Lead in L1, then E** | Imports `ennead8.css`, not `ennead7.css` |
| `apps/desk-web/e2e/**` (`deviations.ts`, harness, `20-structure`, `40-a11y`, `30-flows`) | E; B says "U"; C and D send rows | **E** | "U" is not an owner in this wave. B, C and D add **new** specs `31-desk`, `32-plan`, `33-room` and send deviation rows to E as text |
| `tests/ui-parity/**` | E; B says "U" | **E** | |
| `src/mocks/**`, including `handlers/desk.ts` | A; B "if the lead confirms" | **A** | B sends its fixture needs (second pending run, paused mandate, staged drafts) to A. D's and E's parity values (KITE `EVID`, `THOUGHTS`, `teamEdges`, Ask copy such as `$49.60`, `−$28.40`) are also A's deliverable |
| `__tests__/{mocks,api}/` (new files) | A, pending confirmation | **A** (confirmed here) | |
| `__tests__/room/{actions,tape}.test.tsx` (expected red) | E's table: "D (C for plan)" | **C** (in `__tests__/room/**`, not `views/`) | D sends view-switch assertions to C |
| `room/{Room,Chart,Side,Transcript}.tsx` | C; D needs seams 1–4 | **C** | C lands the seams in L3 |
| `ui/primitives.tsx` (`TS` export) | E; D | **E** | |
| `screens/studio.tsx` (v8 `studiogrid` class) | addendum: E | **E** | one-class change only |
| `api/client.ts` | A; C expected `previewPlan` there | **A** | routes `getPlanOptions`, `getRunEvidence`, `getAttention` |
| `docs/superpowers/plans/2026-11-30-ennead-mapping.md`, CLAUDE.md | E (mapping); lead (CLAUDE.md) | as stated | CLAUDE.md still names `ennead.css` as the copy: lead fixes it to `ennead8.css` in L1 |

## 4 Contradictions on invariants and semantics

1. **Negotiation in the live book.** C Q5 asks for confirmation; A §8 allows it (T1 runs `gate_live` and `check_live_account` on the effective terms). It does not loosen conditions (a)–(d), but it is a new human capability on real-money orders, and CLAUDE.md says "never widen this further without the user saying so". **Fail-closed proposal:** until the user confirms, `PlanOptions.editable=false` on live accounts, with `not_editable_reason` "The plan can be changed only in the paper book for now." The live review always shows the crew terms. Alpaca live has never been exercised against the real service.
2. **Override and replay determinism.** C Q7 says the override must be in the decision record and trace, so that two seed-42 replays with the same human answer are identical. A says replays are unaffected because seed-42 replays never amend. Both are partly right. **Gap:** A must state that `deskctl replay` reads `approval.granted.amendment` (or `decision_amendment`) as part of the human-answer input, and add an acceptance test: replaying an amended fixture run twice gives identical economic events and the amended protective stop. `terms_digest` excludes `computed_at` (A already says so).
3. **Who writes, and when.** E says `askApply` "changes the user's own pending proposal through C's override endpoint" and expects server refusals at apply. A says apply only sets a client draft; the only write is the human approve call, through T1. **Canonical: A.** E's `askApply` toast stays. Refusals (live locked, expired) surface only at approve. The Ask whitelist test still asserts no approve, decline or unlock path.
4. **Clamping.** E expects the server to clamp and round (49.60 → nearest 0.05). A forbids clamping (422 off grid). **Canonical: A.** Ask reports an off-grid or out-of-bounds price and shows the nearest bound, labelled as such. Comparison uses `sameDecimal`, so "49.6" equals "49.60" with no floats.
5. **`planText` / `substitute()`.** C applies server `substitutions` to transcript, dissent and thought text. A says this cannot be reproduced (append-only trace). D says the UI does no rewriting. **Canonical: no rewriting.** Only the call card, ladder, chart and review dialog show draft numbers. C files deviation `room-plan-text-not-rewritten`, and `substitute` is removed from `Negotiation`.
6. **ThinkCard owner:** D (§3). `neg` is dropped from its props as a consequence of item 5.
7. **`prototype.ts`.** The brief said to repoint it at v7. E says it is the frozen *Vector* runner used only by `smoke.test.ts`. **Leave it untouched** (E §7.6). If it is retired, delete the smoke case and the file together, as a separate lead decision.
8. **Request budget.** C's 200 ms debounce, 20/min cap and abort logic are moot with the grid. **Keep** C's budget test: a negotiated room minute stays at or under 80 requests (one `plan-options` GET per pending decision per SSE invalidation, A §7).
9. **Idempotency.** These are compatible. C keys approve by `terms_digest`; A puts `plan_override` in the idempotency request JSON. The same key with a different override is a 409 `IDEMPOTENCY_CONFLICT` and cannot happen from C's client.
10. **Two expiries.** All areas agree that `editable` is display-only on the run clock, enforcement is T1 only, and the intent expiry stays wall clock.
11. **Copy at the v8 delta.** D must ship the v8 Crew subtitle ("Work moves through five stages…"), not the v7 one quoted in D §3.2. It must also skip link measurement while `.clinks` is `display:none` (addendum #8).

## 5 Proposed dev-wave ordering

**Serial lead steps** (one builder, no parallel cargo):
- **L0 Decisions.** Ask the user C1 (Target 2) and §4.1 (live-book negotiation). The lead rules on C3, C4, §2 gaps 1–9, B Q2–Q4 and D Q2–Q3. Write this wave's `ownership.md` from §3.
- **L1 v8 cutover** (E §7, re-targeted at v8):
  - `main.tsx` imports `ennead8.css`; add the `ennead8-css` sha test.
  - Repoint `__tests__/ennead-ref.ts` to v8 and add the `matchMedia`/`scrollIntoView` stubs; update the `ennead-ref.test.ts` copy.
  - Point e2e `REFERENCE_HTML` at v8; change the `DEVIATIONS.md` header.
  - Change CLAUDE.md's `ennead.css` lines to `ennead8.css`.
  - Record the red baseline and compare it with E §7's table.
- **L2 A contracts and types** (`/contract-change`):
  - OpenAPI: `PlanOptions`, `PlanPoint`, `PlanIssue`, `ApproveRequest.plan_override`, `Decision.{amendment,effective}`, `RunEvidence`/`EvidenceCard` with the §2 gap edits, `RunSnapshot.{thoughts,handoffs,risk_now,rationale_seqs}`, `Attention`.
  - AsyncAPI: the `amendment` payload.
  - Test vectors: `plan-negotiation.json` and `room.json`.
  - Then run `gen-contract-types.sh` and update `api/types.ts` and the `api/client.ts` routes.
- **L3 A mock world:** `getPlanOptions`, `getRunEvidence`, `getAttention`, `thoughts`/`handoffs`/`risk_now`, the KITE parity copy, and the transcript copy. **Plus C's seam stubs, in the same step:**
  - Signatures only, with today's behaviour: `CallCard`/`useCallCard`/`DeskCallCard`, `negotiation.ts` types plus `applyPlanEdit`, `ticks.ts#sameDecimal`, `uiState` `roomView`/`crewSel`/`setRoomView`/`selectRunId`, `ViewSwitch`, `Chart staticMode`, the `Side` ThinkCard slot, the `Transcript` `EvidenceBehind` slot, `focusChart`.
  - D's `views/index.ts` stub exports; B's `queue.ts` exports `toDeskItems` and `deskQueueTitles`.
  - `pnpm typecheck` green.

**Parallel slices** (each in its own worktree, per `ownership.md`):
- **A-rust:**
  - `risk::negotiate` (TDD against the vector).
  - Migration `0023_decision_amendment`.
  - Storage: `effective_terms` readers, T1 override, `plan_options`, `run_evidence`, `attention`, `runs_room` projections.
  - The desk-api routes and human-only tests.
  - The replay acceptance test from §4.2.
  - Python `test_no_public_api.py`.
  - The sole cargo builder in the wave.
- **B desk:** Strip, Queue on `getAttention`, ApprovalItem with `DeskCallCard`, Watch, Panels; desk tests; phone checks at 390 for the strip grid and the `.opp>.pill` order.
- **C room live:** negotiation store on the grid, DragHandle (stop only until C1), CallCard redesign, Side/ladder/chart plan levels, ViewSwitch, ReviewDialog, Transcript evidence slot; `__tests__/room/**` including `actions`/`tape`; v8 phone run head, room top bar and drag sizes.
- **D views:** Story, Crew (v8 copy, `crewSel` from `uiState`, no measuring when hidden), Evidence on `useRunEvidence`; `EvCard`, `ThoughtRow`, `ThinkCard`; pure tests first.
- **E Ask and shell:** router, answers, data, actions on the canonical names above; dialog `focus` option; `.mbrand`, FAB and the `hide-sm` chip (v8 #1–3); `studiogrid`; the `tagStyleByLetter` export; shell tests.

**Serial close:**
- E applies every deviation row and regenerates `DEVIATIONS.md` and `a11y-known-contrast.json`, then merges the mapping-doc text.
- Playwright parity at 1280, 1024 and 390×844 on both `ref` and `app`.
- `/verify`, then `invariants-reviewer` over A-rust and C's economics display.
- The report repeats that Alpaca live has never been exercised against the real service.

CONTRACT ISSUE: `contracts/openapi/desk-api.v1.yaml#/components/schemas/EvidenceCard`. A's draft `source_label` template ("· synthetic fixture") cannot produce v8's `· synthetic feed` evidence source line; resolve per C3 before L2.
