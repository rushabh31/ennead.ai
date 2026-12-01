# T1: Desk and Agent Room end-to-end test plan (Ennead_8)

Target: `docs/design/ennead-v8-reference.html` (v8). Authority order: `03-rulings.md`, then `A-data-contracts.md` (A wins on data), then `B-desk.md`, `C-room-live.md`, `D-room-views.md` (revision 2), `01-v8-addendum.md`, `04-red-baseline.md`. Revision 2 of this plan: plan negotiation reads A's `plan-options` grid (no preview calls, no debounce, no TERMS_CHANGED); Target 2 is a real exit; negotiation is allowed in the Live book; the Desk reads `getAttention` and `rationale_seqs`; Evidence reads `getRunEvidence`. Test authors are Sonnet agents; copy is quoted from the specs and **must be re-checked against the v8 mock** (`grep` the string in `docs/design/ennead-v8-reference.html`) before it goes into an assertion. If the mock and a spec disagree, the mock wins; report `CONTRACT ISSUE:` or `DEVIATION:` and do not change the expectation silently.

## 0. How to run (three layers)

| Layer | Tag | Command | World |
|---|---|---|---|
| L1 | `vitest` | `cd apps/desk-web && pnpm test -- <path>` | jsdom, `useMock(createMock({engine:'ennead'}))` from `src/__tests__/helpers/app.tsx`; `settled(mock)` before asserting; the shared v8 loader `__tests__/ennead-ref.ts` (already repointed at v8, with `matchMedia`/`scrollIntoView` stubs; no local loaders) for parity |
| L2 | `pw-mock` | `cd apps/desk-web && PARITY_WORKERS=2 pnpm exec playwright test -c playwright.functional.config.ts e2e/functional/trading/<spec> --output test-results/<shard>` | Vite dev server in mock mode (`VITE_MOCK=1`), started by `e2e/global-setup.ts` on ephemeral `127.0.0.1` ports. Fresh browser context = fresh mock world per test. Use `open(page, route, {width,height,theme})`, `go`, `tick` from `e2e/functional/trading/h.ts`; page clock is installed, so `tick(page, 200)` drives debounce timers |
| L3 | `pw-stack` | `STACK_STATE_DIR=<scratch>/<shard> STACK_PHASE=off\|live tests/ui-parity/stack.sh test e2e/stack/<spec>` | Real stack: fresh DB `desk_ui_<pid>_<n>`, desk-api, account worker (simulator gateway), research worker (fixture provider), ephemeral ports. Phase `off` = `DESK_LIVE_TRADING` unset; `live` = `enabled` (Alpaca live is never exercised against the real service: say so in every L3 report) |

World defaults (rulings §13): the mock world defaults to the `earnings-session-t2` fixture. The real-stack setup (`tests/ui-parity/stack.sh`) creates an `event-continuation@5` mandate through the API before any t2-fixture case, because a fresh DB seeds only the `@3` mandate; S5 and S6 must not assume the seed mandate has a T2. The app shows `Event continuation v5` where the reference shows `v3`: this is deviation `strategy-version-label` (normaliser replacement), so never assert `v3` (D-01 and parity cases use the normalised text). The New-run dialog keeps its two options; `Earnings session` resolves to the mandate's runnable fixture (assert it starts the `@5` t2 fixture, not a third option).

Fixtures: a "fixture run" is a seed-42 session from `fixtures/` (bar i = `2026-11-20T15:00:00Z + i min`, symbol KITE). A "Market run" is created from the New-run dialog with Price source = Market (`openMarketDialog` in `market-runs.spec.ts`); on L3 it uses the configured demo vendor feed. Mock clock is `2026-11-20T15:10:00Z` America/New_York.

Rules for all testers:
- Money is a string in the DOM; never assert via `Number()`/float parsing. Compare exact text.
- Never edit `ennead8.css`, the v8 html, `docs/requirements/**`, migrations, or lock files. New spec files only under the paths each shard lists; reuse helpers, do not edit `deviations.ts` (append rows only through a `DEVIATION:` report).
- Each case id is the Playwright/vitest test title prefix, e.g. `test('[T1][D-03] ...')`, so `--grep '\[T1\]\[D-03\]'` selects it.
- Report per `CLAUDE.md`: files changed, commands, pass/fail counts, ignored tests and why, `BLOCKER:`/`CONTRACT ISSUE:` lines.

## 1. Shards (independent; run all six at once)

| Shard | Name | Layers | Cases | New spec files | Isolation |
|---|---|---|---|---|---|
| S1 | desk-queue | L1 + L2 | D-01..D-18, X-01 | `src/__tests__/desk/v8-queue.test.tsx`, `e2e/functional/trading/t1-desk-queue.spec.ts` | mock world per test; `--output test-results/s1`; `PARITY_WORKERS=2` |
| S2 | room-negotiate | L1 + L2 | N-01..N-22 | `src/__tests__/room/v8-negotiation.test.tsx`, `e2e/functional/trading/t1-room-negotiate.spec.ts` | as S1, `--output test-results/s2` |
| S3 | room-views | L1 + L2 | V-01..V-18 | `src/__tests__/room/views/v8-views.test.tsx`, `e2e/functional/trading/t1-room-views.spec.ts` | as S1, `--output test-results/s3` |
| S4 | phone-390 | L1 + L2 | P-01..P-13 | `e2e/functional/trading/t1-phone.spec.ts` | viewport 390x844 per test; `--output test-results/s4` |
| S5 | stack-paper | L3 phase `off` (+ L4 replay) | R-01..R-09, R-14, R-16 | `e2e/stack/t1-70-desk-room.spec.ts` | own `STACK_STATE_DIR=.../s5`; fresh DB and ports from `stack.sh` |
| S6 | stack-live-and-reject | L3 phases `live` and `off` (+ L4 rust) | R-10..R-13, R-15, R-17 | `e2e/stack/t1-71-live-reject.spec.ts` | own `STACK_STATE_DIR=.../s6`; separate stack, so DB and ports never overlap with S5 |

L4 = a command line check inside a stack shard: `deskctl replay ...` (S5) and `cargo test -p storage --locked <filter>` (S6, own `CARGO_TARGET_DIR=$PWD/target/t1-s6`, `CARGO_BUILD_JOBS=2`, never while another build runs; skip with a written reason if the lead says a build is in progress).

Each `playwright test` invocation runs its own `global-setup` on ephemeral ports; use a different `--output` per shard. S5 and S6 set `STACK_NO_BUILD=1` after the lead's single `cargo build`, and `STACK_NO_WEB_BUILD=1` once their own `web-dist` exists. Do not run `make dev-db`. Mock-world prerequisites come from A's mocks (`mocks/handlers/*`: `getPlanOptions` with the real 13 x 8 grid, `getAttention`, `rationale_seqs`, `getRunEvidence`); if a needed mock hook is missing report `BLOCKER:` naming the handler instead of stubbing it in the test.

## 2. S1 Desk decision queue (route `#desk`)

Source: `getAttention` (`GET /v1/accounts/{id}/attention`), order from the server: decisions by soonest expiry, unprotected, entries_paused, mandate_paused, models_staged. DOM (B §3): `section.card.strip[aria-label="Account at a glance"]`, `div.deskq` (queue + watch card), `div.panels`. Header `div.qhead` has `span.eyebrow` `Needs you · {i} of {n}`, `h1` title, and `button.rbtn` `aria-label="Previous item"`/`"Next item"` only when n>1, disabled at the ends. The desk renders the approval through `DeskCallCard({runId})`, never its own copy of the card logic.

| Id | Layer | Preconditions | Steps | Expected |
|---|---|---|---|---|
| D-01 | L1 | one `decision` item, paper | settle `#desk` | strip labels in order `Paper equity`, `Available`, `Reserved`, `Net after all costs`, `Loss headroom today`; `New research run` is not `.primary`; `Needs you · 1 of 1`; h1 `Approve or decline a paper order`; no nav; exactly one `section.callcard` in `.qitem`; Why card h2 `Why the crew wants this trade`, small `{display_id} · KITE · {strategyLabel}`, button `See it on the chart` |
| D-02 | L1+L2 | two decision items | open `#desk`, press Next | `1 of 2` (Previous disabled) then `2 of 2` (Next disabled); focus moves to Previous; `#announce` says `Needs you · 2 of 2: Approve or decline a paper order`; nothing announced on first render |
| D-03 | L1 | D-02, run B selected | answer run A elsewhere (mock API + SSE) | selection stays on run B (keyed, not indexed), `1 of 1`, nav gone, focus on the first focusable of the item body |
| D-04 | L1 | `unprotected` item | `#desk` | h1 `Shares held without a confirmed stop`; strong `{held_qty} KITE held · {confirmed_protective_qty} confirmed protected`; small `The stop order is waiting on the gateway. {working_qty} shares are still working at {working_limit_price}.`; buttons `Open the trade` (primary), `Flatten position` (danger) |
| D-05 | L1 | `unprotected` with `working_qty` 0 or null | `#desk` | second sentence omitted; counts shown exactly, never `0` replacing unknown |
| D-06 | L2 | D-04 world | click `Flatten position`; Escape | flatten dialog opens; focus returns to the button on close |
| D-07 | L1+L2 | `mandate_paused` item | `#desk`; click `Resume entries` | h1 `A mandate is paused`; strong `New entries are paused on “{mandate_name}”`; small `The crew can research but cannot propose orders until you resume it.`; toast `Entries resumed`; item gone after refetch |
| D-08 | L1 | `entries_paused` item only | `#desk` | exactly one item; Resume uses the account resume, not `setMandatePaused` |
| D-09 | L1 | `models_staged` staged=1, then 2 | `#desk` | h1 `Model changes are staged`; `1 agent has a staged model change` / `2 agents have a staged model change`; small `New runs keep using the published models until you test and publish.`; `Review model routing` links to `#models` |
| D-10 | L1 | all five kinds | walk with Next | order = server order; counts `i of N`; `deskQueueTitles(items, env)` equals the h1 text of each (same table E's Ask uses) |
| D-11 | L1+L2 | empty attention, no active run, no closed trades | `#desk` | `section.card.clear`: pill `All clear`; h2 `Nothing needs you right now.`; p `No approvals are waiting and no shares are held.`; primary `Start a research run`; link `Open Agent Room`; no h1, no nav; `#announce` `All clear. Nothing needs you right now.` only after a queue change |
| D-12 | L1 | active run Open with shares | `#desk` | p `KITE is in play with {n} shares held. …will raise a hand here if a decision becomes yours.`; primary `Watch the trade` routes to `#room` on that run |
| D-13 | L1 | one closed reconciled trade | `#desk` | p `The last trade is closed and reconciled at {±$} after every cost. The crew is scanning for the next setup.` |
| D-14 | L1 | delayed `getAttention` or `summary` | `#desk` early | `Loading…` in the queue column; all-clear never shown before every source loaded |
| D-15 | L1 | attention empty but `summary.pending_approvals>0` (or `partial_fill_unprotected`) | `#desk` | `Notice` `Something may need you. Refreshing…`, attention and runs refetched; failing `getAttention` shows a `Notice` with the error, never all-clear |
| D-16 | L1+L2 | any | watch card | h2 `What the crew is watching`; 9 `.crewcell`; state words from `Thinking/Using a tool/Done/On watch/Queued/Waiting/Answered`; `Next triggers` lists every candidate, strategy without version, null `valid_until` shows `—`; radar subtitle `Ranked by risk-adjusted score` |
| D-17 | L1 | decision item whose run has `rationale_seqs=[a,b,c]` | `#desk` | Why rows appear in exactly that order, each `b {title}.` + detail as plain text. With `rationale_seqs=[]` and events that carry the four mock titles ("Release verified", "Spread checked", "Downside estimated", "Strategy selected"): zero rows, `Empty` `The crew's reasons are not in the record yet.` (no title-match fallback) |
| D-18 | L1+L2 | decision item | click `See it on the chart`; approve and decline from the Desk card | route `#room` on that run; paper approve: toast, item leaves, next selected, Orders shows the order; decline: item leaves, Room shows declined. A desk draft (drag in Room, then open Desk) shows the same numbers and `terms_digest` as the Room card (shared draft store) |
| X-01 | L1+L2 | Live book, live locked | switch to Live | strip `Live equity`; h1 `Approve or decline a live order`; locked `attn-item` above the screen; `New research run` toasts `Live trading is locked. Finish live access setup first.` and routes to `#golive`; desk card button disabled with `Live trading is locked: …`; no unlock control. Unlocked mock (L1): button `Review live order` opens the same live review dialog as the Room (never bypassed) |

Parity: `sameMarkup` against v8 `#main` for pending, two-pending, partial, paused, staged, active, closed, quiet, dark, live book, with `section.callcard` removed on both sides. Vendor wording (rulings §5): in a Market world `#main` minus `section.callcard` matches neither `/\bissuer\b/i` nor `/\bconfirmed\b/i`, except the allowed `confirmed protected` / `without a confirmed stop` stop-protection copy (match it away explicitly, case by case).

## 3. S2 Room Live: negotiable plan (A's `plan-options`, no preview calls)

Preconditions: fixture run KITE advanced (`tick`) to Review ready, approval-required, Live view, no scrub, paper book unless stated. `GET /v1/decisions/{id}/plan-options` returns `PlanOptions{editable, not_editable_reason, crew, bounds{stop,target2}, points[]}`: fixture grid is 13 stops (49.35..49.95, step 0.05) x 8 targets (50.90..51.25, step 0.05) = 104 points, crew point `is_crew`. Handles: `button#drag-stop.drag.stop`, `button#drag-t2.drag.t2`; labels `Stop at {price}. Drag, or use the up and down arrow keys, to change it.` and `Target 2 at {price}. …`. Count network calls with `page.route`/`mock.calls()`: the only plan reads are `plan-options` GETs; approve is the only write.

| Id | Layer | Steps | Expected |
|---|---|---|---|
| N-01 | L1+L2 | open `#room` | seg group `View` with `Live Story Crew Evidence`, Live `aria-pressed`; two handles, stop before T2 in tab order; card eyebrow `Your call · Portfolio planner asks`; `.draghint` `Negotiate it: drag the Stop or Target 2 handle on the chart and watch these numbers and the crew’s view update.`; `Risk against reward · 1.4 to 1` on the fixture crew point; `.rr` has 3 `<i>`; row `−{planned_loss}` and `+{reward_target1} at T1 · +{reward_target2} at T2`; chart tags `STOP …`, `T2 …`; zones `Target 2 · +…` and `Risk · −…`; exactly one `plan-options` GET, none after, while idle |
| N-02 | L2 | drag stop up 3 grid steps by pointer, release | zero requests during and after the drag (no preview, no debounce); handle, tags, zones, quad and ladder change in the same frame; value is a grid value (two decimals); `Stop trigger` cell shows `<em>crew proposed {crew stop}</em>`; draghint `You changed the crew’s plan.` + `Reset to the crew’s plan`; announce only on release |
| N-03 | L2 | drag the T2 handle to a higher grid value | same, for `T2 {price}`; `+{reward_target2}` and `risk_reward_label` change to the server string for that point (compare against `points[]`, never recompute); `.rr` flex values come from the point |
| N-04 | L2 | focus stop, ArrowUp once, ArrowDown twice; focus T2, ArrowUp | each press moves exactly one index (+0.05 / -0.05) up = higher price, aria-label updates, `preventDefault`, zero requests; at min/max the key is a no-op; Home/End unbound |
| N-05 | L2 | ArrowUp 20 times on stop | clamps at 49.95 (max), still zero requests |
| N-06 | L2 | move both handles back to the crew point | draft cleared (sessionStorage key `desk.planDraft:{decision_id}:{proposal_digest}` removed), draghint back to `Negotiate it:` |
| N-07 | L1 | both stops and targets exercised over the whole grid | for every `points[]` entry the card shows that point's strings verbatim (spot check 10 incl. corners); no `Number()` money: DOM text equals the server string |
| N-08 | L1+L2 | pick a point whose `issues` has a blocking code (`PLANNED_LOSS_OVER_LIMIT`, `STRESS_OVER_LIMIT`) | `.issue.block` rendered, voting glyph of that role red, `object` count includes it, `.callbtn.yes` disabled, no duplicate gate Notice. Standing Challenger line comes from the first `dissents` record with `on_plan` equal to the current version |
| N-09 | L1+L2 | non-blocking issues: stop above 49.54; T2 below / above crew | `.issue` (no `block`) with role Technicals/Strategy glyph: `STOP_INSIDE_RECENT_RANGE`; `A final target of {t2} gives up {x} of modelled reward.` (below); `A final target of {t2} is beyond the move the model supports. It may not fill before the {time limit} time limit.` (above); Approve stays enabled |
| N-10 | L2 | Reset after a draft | zero requests, draft gone, announce `Back to the crew’s plan.`; with two runs pending, Reset acts on the card's own run only |
| N-11 | L1+L2 | approve with a draft (paper) | one POST approve; body has `plan_override{stop_trigger,target2,terms_digest}` equal to the on-screen point; `Idempotency-Key` ends `approve:{terms_digest}`; announce `Paper order approved. Entry submitted.`; handles gone; chart, ladder and card keep the human's stop and T2 (effective terms); draft cleared |
| N-12 | L1 | approve with no draft, and with a draft equal to the crew | no `plan_override` (or equal-to-crew sends none); key `approve:crew` |
| N-13 | L1+L2 | mock returns 409 `PRECONDITION_FAILED` with `current` | card shows `current` at once, server message in the Notice slot, grid refetched, no auto retry; second click sends a new key `approve:{new digest}`; no `TERMS_CHANGED` string anywhere |
| N-14 | L1+L2 | mock returns 422 `POLICY_REJECTED` `LOSS_LIMIT` with `violations[]` | one Notice line per `violations[].text`; draft kept; grid refetched; handles stay |
| N-15 | L1 | 422 `VALIDATION` (off grid) and "can only be changed on a decision that waits…" | grid refetched, draft dropped, server text shown |
| N-16 | L1 | 409 `REQUOTE_REQUIRED`; 410 `EXPIRED`; 403 `LIVE_DISABLED` | requote: new run selected, old draft key lapses; expired: `This decision expired. Nothing was sent.`, handles removed; live disabled: gate Notice, draft kept |
| N-17 | L1+L2 | emit an SSE event for the run; change `mandate_revision` | events in one tick coalesce into one `plan-options` GET; a revision change refetches; if the dragged value no longer exists the draft is dropped and `The crew’s plan changed. Your change was cleared.` is announced; an SSE event during a drag keeps pointer capture (`#drag-stop` stays the same node) |
| N-18 | L2 | Replay a closed trade; scrub the timeline | no handles in replay or scrub; history card keeps the amended numbers; `Jump to latest` shown; handles return on live. Also none in Story, Crew, Evidence, auto-authorised, `editable:false` (`not_editable_reason` shown), or `staticMode` charts |
| N-19 | L1+L2 | Live book, locked | handles shown (negotiation allowed in Live), draft works; gate Notice `Live trading is locked: …`, Approve disabled; server stays the gate (403 `LIVE_DISABLED`) |
| N-20 | L1 | Live book, unlocked (mock) | drag a draft, button `Review live order` / `Opens the final terms. Nothing is sent yet.`; dialog rows (`Stop trigger`, `Planned loss`, `Gap-loss scenario`, `Target 2 {price}` only with a draft) read the same point; after the acknowledgement the POST has the override and `live_acknowledged`; Alpaca live is never contacted |
| N-21 | L1 | strategy with `bounds.target2 === null` | only the stop handle; no T2 tag/zone, `.rr` shows the trailing leg; Ask-style request for a target answers `This plan has no second target` |
| N-22 | L1 | draft store shared | draft made in Room is read by `DeskCallCard`, `openLiveReview` and `applyPlanEdit` (`ok:true` sets the draft only, never approves; out of bounds returns `nearest` with the bound labelled, no silent clamp) |

Also in this shard: Decline copy `Nothing is sent. The {spend} of research stays with the run.`; footnote `If this expires, nothing is sent.`; Market expired shows `Get fresh terms`.

## 4. S3 Story, Crew, Evidence (1440x900, plus 1100)

Click the seg button (`data-do="roomView"`), assert `aria-pressed`. Evidence comes from `getRunEvidence` (`EvidenceCard{ref, section, type, role, bar, event_seqs[], number, source_label, verification, untrusted}`); Story/Crew link rows to cards by `event_seqs`.

| Id | Layer | Preconditions | Steps | Expected |
|---|---|---|---|---|
| V-01 | L1+L2 | fixture, Review ready | Story | `h3.chap` per phase with the exact blurbs (Research `The crew gathers evidence before anyone talks about a trade.`, Decide `A strategy is chosen, challenged and turned into a sized plan.`, Enter, Manage, Exit, Blocked per D §3.1); each `.sstep` has `h4`, `Rests on:` chips from `event_seqs` inversion; pending run shows the call card slot after the steps; chart is `staticMode` (no `.hit`, no handles) |
| V-02 | L2 | V-01 | click a `.sstep` | class `on`; chart redraws to that bar; `#tv[data-hl]` changes; pinned panel `Position … shares \| flat`, `P&L` with `pos/neg` and `—` when null |
| V-03 | L1 | empty run | Story | `The story starts when the crew speaks.` |
| V-04 | L1+L2 | abstained (Blocked) | all three views | Story ends at the Blocked chapter; Crew still renders; Evidence terminal |
| V-05 | L1+L2 | fixture mid-run | Crew | h2 `How the crew is working`; subtitle `Work moves through five stages. Each card shows what that agent is thinking as of {HH:MM} ET. Select one for its reasoning and evidence.` (v8; not "flows left to right"); 11 `.cnode` (v8 CREW_COLS: 1+3+3+2+2); `svg.clinks` and `#cchips` present at desktop; `Handoff`/`Thought` rows with role -1 (Gateway) and -2 (You) render without error |
| V-06 | L2 | V-05 | click a node (`data-do="teamNode"`) | detail with thoughts, handoffs, `Evidence it produced · {n}`; another node replaces it |
| V-07 | L1+L2 | pending / declined / auto / flattened | Crew | You node `The crew is waiting for your call.` / `You declined. Nothing was sent.` / `Not needed. The mandate allows automatic execution.` / flattened copy |
| V-08 | L2 | fixture | Crew, resize 1440 to 1180 | links re-route (ResizeObserver, one rAF); no `pageerror` |
| V-09 | L1+L2 | fixture mid-run | Evidence | h2 `Everything this decision rests on`; stat `Recorded so far` `{n}` only, **never** ` of M` (deviation `room-evidence-total`) in any run; `Still to come as the run continues: … .` while not ended; `evsec` h2s in fixed order (`The starting point`, `Why KITE, and why now`, …), pill `{k} item(s)`; `E-{number}` badge stable (number does not change as the clock advances: compare before/after `tick`) |
| V-10 | L2 | V-09 | click an evidence jump button | switches to Live, `aria-pressed` moves, scroll top, scrub bar set to that bar (latest if bar >= known) |
| V-11 | L1 | empty run | Evidence | `No evidence recorded yet.`, stat `0` |
| V-12 | L1 | one card per `verification` value, plus an unknown value and a missing one | Evidence | source line = `{source_label} · {suffix}` with the closed map: `synthetic_issuer_release`, `syndication`, `commentary` -> `synthetic feed`; `vendor_reported` -> `vendor-reported`; `computed` -> `desk calculation`; `broker` -> `broker report`; `ledger` -> `ledger`; `snapshot` -> `snapshot`; unknown/missing -> `unverified`; no text contains `issuer` (outside the enum name) or `confirmed`; `source_label` carries no server-side suffix |
| V-13 | L1+L2 | Market run | Evidence | News cards `vendor-reported`, `facts` Kind `Vendor-reported`, no body `p`, never `synthetic feed`; Market Quote/Feature `snapshot` or `market data` per mock; fills in the live book `broker report`; same in Paper and Live book labels |
| V-14 | L2 | Market run | Story, Crew | no `Replay position` control (`room-market-no-controls`, `room-market-no-scrub`); crew state from `snap.crew`; few handoffs `Not involved yet.`; Story label from the server |
| V-15 | L1 | fixture, replay of a closed trade | three views | Story and Evidence use `known`; Crew uses the replay bar; `Jump to latest` in Crew |
| V-16 | L1 | `untrusted:true` card or headline `<img src=x onerror=...>` | Evidence, Story, feed detail | rendered as text; `querySelector('img')` null |
| V-17 | L1 | parity | `parity-v8.test.tsx` states approved bars, pending, abstained, declined, dark | `sameMarkup` vs v8, excluding the contents of `svg.clinks`/`#cchips`; fixture KITE shows plan with `target2` level and `Target 2 · sell {qty}` ladder row |
| V-18 | L1 | Ask and Desk in a Market world | vendor wording | no UI-composed string says `issuer` or `confirmed` about vendor news in Evidence, Desk (see S1 parity note) or the Ask news answer; fixture runs keep the mock copy |

## 5. S4 Phone at 390x844 (`open(page, route, {width:390, height:844})`)

| Id | Route | Expected (v8 mock CSS at <=760px; assert computed style/visibility) |
|---|---|---|
| P-01 | any | `a#mbrand.mbrand` first child of `header.top`, text `Ennead`, `href="#desk"`, `aria-label="Ennead home"`; `.cmd` hidden; `.chip.attn.hide-sm` hidden; header on one row |
| P-02 | any | `button.fab[aria-label="Ask the desk"]` after `nav.bottomnav`, outside `.shell`, 52px, `.lbl` hidden; click opens Ask, Escape returns focus to the FAB; Ctrl/Cmd+K still works |
| P-03 | `#desk` | `.strip` 2-column grid, `.grow` hidden, button spans both columns; `.qhead h1` 20px; `.deskq` one column; watch `crewgrid` keeps its inline columns |
| P-04 | `#desk` | `.opp>.rank`, `.opp>.o-inst`, `.opp>.pill` on row 1 |
| P-05 | `#desk` | approval card and `.callbtn` reachable; `scrollWidth <= 390`; content clears the FAB (main padding-bottom 96px); no handles on the desk card |
| P-06 | `#room` Live | run head 2-column grid, `.inst` and Flatten span both, `.grow` and sigil hidden, price 22px; room top bar: select r1c1, `New research run` r1c2, `.seg` row 2 with four equal buttons >= 38px |
| P-07 | `#room` Live | smaller `.drag`; touch-drag a handle moves one grid index per step with zero requests; keyboard still works; `.ctlrow .jump` margin-left 0 |
| P-08 | `#room` Story | chart pinned at top 62px, 250px, steps one column, `.sstep` no overflow |
| P-09 | `#room` Crew | `.cflow` block; `svg.clinks`, `#cchips` hidden; columns stack; `.csay` clamps to 4 lines; no `pageerror`/console error from link measurement (skips when `.clinks` is `display:none`) |
| P-10 | `#room` Evidence | one column `.evgrid`; `.evhead` aligned; vendor-reported label visible and not clipped |
| P-11 | `#studio` | `.studiogrid` one column (and its class exists on the Agents studio grid) |
| P-12 | Desk, Room (all four views), Studio, shell | parity at 390x844 against the v8 reference through `sameMarkup` (L1 where jsdom can, L2 screenshots via `e2e/20-structure.spec.ts` `[route][theme][env][width]` names for width 420/390 additions); light and dark |
| P-13 | `#desk`, `#room` | a11y: FAB, seg buttons, nav, handles have accessible names; no new contrast failures beyond `tests/ui-parity/a11y-known-contrast.json` |

## 6. S5 and S6 Real stack (L3 via `tests/ui-parity/stack.sh`)

Seed: `deskctl migrate --load-reference --seed`; fixtures from `e2e/stack/live.ts`, names from `e2e/stack/stack.ts`. Every report states "Alpaca live was not exercised against the real service." Inspect the throwaway DB read-only with `psql "$STACK_DB"` as the superuser role only for counts; never `desk_dev`.

| Id | Shard | Phase | Steps | Expected |
|---|---|---|---|---|
| R-01 | S5 | off | `#desk` on fresh seed | all-clear, strip money strings 2 dp, no console errors |
| R-02 | S5 | off | start a fixture run, wait Review ready | `#desk` `Needs you · 1 of 1` with a callcard; numbers equal `#room`; Why rows equal the run's `rationale_seqs` events |
| R-03 | S5 | off | second fixture run; Next/Previous; approve first from the Desk | `1 of 2`/`2 of 2`; queue drops it; Orders lists one order |
| R-04 | S5 | off | in `#room` move stop with ArrowUp x2 and T2 with ArrowUp x1, approve | server `plan-options` point matches on-screen strings; approve carries the override; the order/amendment stores stop and T2 (`desk.decision_amendment` has one row, `approval.granted` payload has `amendment`); `#audit` shows it; Room, Desk and ladder show the effective terms |
| R-05 | S5 | off | run to Closed; Story, Crew, Evidence | V-01, V-05, V-09, V-12 on real data; `synthetic feed` on fixture cards; no ` of M`; the T2 never fires on `earnings-session` (closes never reach 51.10), exit stays scale-out then trailing/time stop |
| R-06 | S5 | off | Market run (vendor feed) | News `vendor-reported`; no scrub; no ` of M`; `rationale_seqs` filled from the News analyst + `strategy.selected` events so the Desk Why card is not empty; skip with a reason if the vendor is unreachable |
| R-07 | S5 | off | decline from the Desk | item gone; Room declined; no fill in `#receipts` |
| R-08 | S5 | off | pause a mandate; return | paused item; `Resume entries`; toast |
| R-09 | S5 | off | stage a model change; return | `Model changes are staged` with the right count |
| R-10 | S6 | off | Live book (locked) | lock UI as X-01; direct approve of a live run returns 403 `LIVE_DISABLED` |
| R-11 | S6 | live | operator flag on, live access incomplete | same lock behaviour (fail closed); negotiation handles still work, Approve disabled |
| R-12 | S6 | live | complete the five steps via the helpers in `81-live-on.spec.ts` against the Alpaca live stub, make a draft, approve through `Review live order` | dialog shows the draft point, nothing sent before acknowledgement; stop here and report if the stack cannot stub Alpaca live |
| R-13 | S6 | off | draft a point, then change the terms underneath (a second tab approves/requotes first, or the mandate revision changes) and click Approve | 409 `PRECONDITION_FAILED` with `current`: fresh point shown, message in Notice, no order created, second click with the new digest succeeds |
| R-14 | S5 | off | craft an override whose loss exceeds the mandate limit (via the API if the UI blocks it) | 422 `POLICY_REJECTED` `LOSS_LIMIT` with `violations[]`; `Notice bad` lines; no order, zero amendment rows for that decision |
| R-15 | S6 | off | two tabs on one pending run; approve in A, then B | B shows history or 409/410 notice; exactly one order; same idempotency key with a different override returns 409 `IDEMPOTENCY_CONFLICT` |
| R-16 | S5 | off | L4: `deskctl replay` twice at seed 42 with `--approve-stop 49.60 --approve-target2 51.00` (flags from A §8; if absent, `BLOCKER:`), then once without flags | the two override runs have identical economic digests/events (`economic_digest`); `strategy_version` `@5` differs from the `@3` digest by design; the no-override run still matches its golden. If the replay cannot carry a human answer say so plainly |
| R-17 | S6 | live, then off | override plus `LIVE_DISABLED`: live run with a draft, flag/authority missing; count rows in `desk.decision_amendment` before and after; plus `cargo test -p storage --locked amendment` (name per A's test list) | 403 `LIVE_DISABLED`; zero new amendment rows and unchanged decision state; after the same decision is later approved legitimately exactly one row is written |

## 7. Coverage map and exit criteria

- Desk: kinds (D-01/02, D-04..09), order D-10, prev/next D-02/03, approve/decline D-18/R-03/R-07, all-clear D-11..13/R-01, paper vs live and locked X-01/R-10..12, `getAttention` and rationale D-10/15/17, shared draft D-18/N-22.
- Room Live: drag N-02/03, keyboard N-04/05, no preview calls N-01..06, blocking N-08, issues N-09, reset N-10, override N-11/12/R-04, T2 handle N-03/04/09, "1.4 to 1" N-01, rejections N-13..16/R-13/14, live negotiation N-19/20/R-11/12, replay N-18, amendment-vs-LIVE_DISABLED R-17, seed-42 replay R-16.
- Views: Story V-01..04, Crew V-05..08, Evidence V-09..13/16, Market vs fixture V-13/14/R-06, vendor wording V-12/13/18/S1 note, phone P-01..13.
- A shard passes when all its cases pass or are skipped with a written reason (only for an unreachable vendor or no Alpaca stub). If the v8 mock or A's contract differs from this plan's expectation, report `DEVIATION:` or `CONTRACT ISSUE:` and never rewrite an assertion silently. The lead merges shard reports and reruns failures with `--grep '\[T1\]\[<id>\]'`.
