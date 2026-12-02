# Ennead_10 gap plan (web UI)

Date: 2026-12-01 · Author: design lead (Opus) · Reference: `docs/design/ennead-v10-reference.html` (Ennead_10) · App: `apps/desk-web`

**Bottom line.** In mock mode, the React app already has every Ennead_10 feature and interaction except one, and that one was removed on purpose. The owner most likely didn't see these features because of how the stack was running, not because the code is missing:

- At 22:04 the owner ran `scripts/dev-up.sh`. An orphaned `deskctl serve` (PID 27106, started at 21:50 by an earlier run) still held port 8080. The new API died with "Address already in use", but the script's readiness probe accepted the old process.
- The new research worker held a different service token from the old API, so it got `401 UNAUTHENTICATED` on every heartbeat and usage call (119 times in `.dev-logs/research.log`). No research run could progress, which left these empty: the Desk crew grid, the proposal queue, the Agent Room, Story/Crew/Evidence, the model spend bar, the Ask answers about the run, and the receipts.
- A fresh real desk also opens in **Review every proposal** authority. That is ruling `seed-paper-book-review`. Ennead_10's headline view, the autonomous "The crew is researching KITE" panel, therefore only appears after the owner switches to Automatic execution.
- Separately, the only prebuilt bundles on disk are older than v10: `apps/desk-web/dist` (00:57) and `.stack-state/*/web-dist` (13:54–14:12, against the v10 reference saved at 15:48). The real-backend suite has never run against a v10 bundle.

Live trading: Alpaca live has never been exercised against the real service. Nothing in this plan touches live gating.

## Work packages

No two packages share a file. W1–W5 are web, tooling or docs. A1 is an optional API package.

| id | title | owns (exclusive) | needs server change | depends on | priority |
|---|---|---|---|---|---|
| W1 | Dev stack fails fast on stale processes | `scripts/dev-up.sh` | no | none | **P0** |
| W2 | "How to see the current UI" docs | `README.md` (Quick start section only), `apps/docs/content/docs/getting-started/configuration.mdx` | no | none (text follows W1/W3) | P0 |
| W3 | Build stamp: tell which bundle is being served | `apps/desk-web/vite.config.ts`, `apps/desk-web/index.html`, `apps/desk-web/src/main.tsx`, `apps/desk-web/e2e/normalize.ts` (only if needed), new `apps/desk-web/src/__tests__/buildStamp.test.ts` | no | none | P1 |
| W4 | Feature-interaction suite, reference vs app (mock), states matched | new `apps/desk-web/e2e/34-features.spec.ts`, new `apps/desk-web/e2e/features.ts` | no | none | P1 |
| W5 | Real-backend v10 walk-through on a fresh v10 bundle | new `apps/desk-web/e2e/stack/72-v10-features.spec.ts` | no (each finding becomes an API row if one is needed) | cargo free; W3 helps | P1 |
| A1 | (optional) `deskctl serve` says whether it serves a UI | `services/desk-api/src/lib.rs` (startup log only) | yes, a log line only, no contract change | cargo free | P3 |

No package reproduces a missing reference feature, because the inventory below found none that isn't ruled. If W5 finds a feature that is fed only by `src/mocks/*` with no real endpoint behind it, the W5 agent records `needs API: <what>` as a new row here with a separate Rust/contract owner. It never fills the gap in the browser.

---

## Task 2: how the owner runs the UI, and is that build stale?

### How the UI is served

- `desk-api` serves a UI only when `DESK_WEB_DIR` is set: `services/desk-api/src/config.rs:82`, and the `ServeDir` + SPA fallback in `services/desk-api/src/lib.rs:70-88`. Nothing is embedded in the binary.
- `Dockerfile.desk` builds the web app from source (`pnpm exec vite build`, line 17) into `/usr/share/desk/web` and sets `DESK_WEB_DIR`. A Docker image is therefore as fresh as its last `docker compose ... build`. I couldn't inspect it: `docker images` / `docker ps` hung. Port 3070 belongs to Docker Desktop itself, not the desk.
- `README.md` Quick start and `scripts/dev-up.sh` both serve the UI with `pnpm dev` (Vite, port 5173), proxying `/v1` to `127.0.0.1:8080` (`vite.config.ts`). **Vite serves the current source, so this path is never stale.** That is the path the owner used: `.dev-logs/web.log` shows Vite on 5173 from 21:53 to 22:21.
- `tests/ui-parity/stack.sh` rebuilds a real bundle into `.stack-state/<id>/web-dist` on every run unless `STACK_NO_WEB_BUILD` is set.

### What was stale

| artifact | time | v10? | used by |
|---|---|---|---|
| `apps/desk-web/dist` (gitignored) | Dec 1 00:57 | **no** (no "Ennead AI" string) | only if someone points `DESK_WEB_DIR` at it by hand; nothing rebuilds it |
| `.stack-state/t1-s5`, `t1-s5b`, `t1-s6` `/web-dist` | 13:54–14:12 | **no** | old real-backend runs |
| `deskctl serve` PID 27106 on 127.0.0.1:8080 | started 21:50, binary rebuilt 22:04 | n/a | **answered the 22:04 dev-up session**. Its service token file is `$TMPDIR/tmp.uYB…` from the 21:50 run, which never cleaned up |
| `.dev-logs/api.log` (22:04 run) | 22:04 | n/a | `error: Address already in use (os error 48)`: the fresh API never started |
| `.dev-logs/research.log` | to 22:21 | n/a | 119 × `401 UNAUTHENTICATED` on heartbeat and `/usage/attempts`: research never ran |

Not a cause: the routes the v10 UI needs exist in the old process too. `POST`/`GET /v1/decisions/{id}/plan-options` answered 401/405 rather than 404. So the break is the token mismatch, which stops the crew, rather than missing endpoints. 28 `.rs` files did change after 21:50, so other server behaviour may also differ in that process.

### The exact commands that serve the current UI

1. Full Ennead_10 story with no backend, the closest match to the owner's file:
   `cd apps/desk-web && VITE_MOCK=1 pnpm dev` and open the printed `http://127.0.0.1:5173/`.
2. The real paper stack:
   - First stop the orphan: `kill 27106`. Check with `lsof -nP -iTCP:8080 -sTCP:LISTEN`. Leave PIDs 60729/60744 alone: they are another agent's test stack on `target/bd`.
   - Then run `scripts/dev-up.sh` and open the setup URL it prints, which is on port 5173.
   - To see the autonomous panel, open Mandates, edit the mandate and set authority to **Automatic execution** (or use the Desk `authToggle` after a run).
3. Same-origin build (the Docker shape):
   `(cd apps/desk-web && pnpm build) && DESK_WEB_DIR=$PWD/apps/desk-web/dist DESK_DATABASE_URL=postgres://desk_api:dev@localhost:5432/desk_dev target/debug/deskctl serve`

**Is a rebuild step missing from the normal path?** Not for the normal `pnpm dev` / `dev-up.sh` path. What is missing there is a guard against stale processes, which W1 adds. For the `DESK_WEB_DIR` path, yes: nothing builds `apps/desk-web/dist`, and the README never says to. W2 documents it and W3 makes the served build visible.

---

## Task 1: feature inventory

### Method

1. I listed every function in the reference script (lines 706–1545: about 170 functions), every `data-do` action (the 33 static ones plus about 50 handled through `case` and `act===` branches), every key handler (`Ctrl K`, `Escape`, `Enter`, `ArrowUp`/`ArrowDown` on `[data-drag]`, arrows on the equity chart), and every listener (pointer down/move/up, scroll, resize, hashchange, focusin/out, input/change/submit).
2. For each action I searched the app source for its handler.
3. I ran both the mock app (`VITE_MOCK=1`) and the reference in headless Chromium:
   - a class, `data-do`, heading and control diff on all 17 routes at 1440 px;
   - a click-every-`data-do` probe on Desk and Agent Room;
   - targeted probes for Ctrl K, drag keyboard and mouse, plan reset, transcript detail, the four room views, Ask "move the stop to 49.40", model staging, the equity chart and mobile.
   - The Desk and Room comparisons were redone with **matched states**: both at R-1042 Closed. The earlier runs had the reference at bar 2 Researching and the app at bar 10 Review ready. Probe scripts are in the session scratchpad; the screenshots are disposable.

Results:

- **15 of 17 routes** have identical class sets, `data-do` sets, headings and control lists at seed. The other two:
  - Desk and Room differ only by run state.
  - Settings is missing **Reset workspace**, which is ruled out by `settings-reset-workspace`.
- At matched state (R-1042 Closed):

  | view | reference | app | gap |
  |---|---|---|---|
  | Live | 20 feed rows | 21 | 1 |
  | Story | 20 steps | 21 | 1 |
  | Crew | 93 SVG paths | 94 | 1 |
  | Evidence | 11 sections, 28 cards | 11 sections, 28 cards | none |

  The +1 in each case is the human "you approved" step: the app went the review path, the reference the automatic one.

Totals, over 118 inventoried features (rows 1–98 below plus the 20 accessibility and detail rows):

| status | count | notes |
|---|---|---|
| Implemented | **117** | **105** equivalent; **12** headline items differ by an existing ruling (rows 10, 22 and the ≠R-only behaviour rows; 97 deviation rows in `e2e/deviations.ts` in total: 87 behaviour, 9 text, 1 remove) |
| Missing without a ruling | **0** | |
| Missing by ruling | **1** | Reset workspace |

Status keys:
- **=** equivalent, verified by probe.
- **=s** equivalent by source: handler and DOM present, but the probe selector couldn't measure it.
- **≠R** different by ruling (deviation id given).
- **–R** missing by ruling.

### Shell

| # | feature | ref fn (line) | app file | status |
|---|---|---|---|---|
| 1 | Rail, 3 groups, 17 routes, active state | `navMarkup` 758 | `shell/Nav.tsx`, `routes.ts` | = |
| 2 | Brand "Ennead AI" + animated crew logo (`logoSVG`, `markHTML`, `crewStates`) | 753–757 | `ui/primitives.tsx`, `shell/Nav.tsx` | = |
| 3 | Crumb "Ennead workspace / <screen>" | `render` 1124 | `App.tsx` | = |
| 4 | "Ask the desk" command button + Ctrl K | `search` case, `askOpen` 1384 | `shell/ask/AskDialog.tsx` | = (probe: both open "Ask the desk") |
| 5 | Top chip: decisions waiting | `topstats` 760 | `shell/status.ts`, `App.tsx` | = |
| 6 | Crew mark with working count | `markHTML` 754 | `shell/Nav.tsx` | = |
| 7 | Clock chip (sim time ET) | `clockAt` 840 | `shell/status.ts` | = |
| 8 | Theme toggle light/dark | `theme` case | `theme/*` | = (probe flips to dark) |
| 9 | Paper/Live switch | `switchEnv` 1212 | `App.tsx` | = (live behaviour ≠R `shell-live-strip*`) |
| 10 | Live strip | `envPill` 714 | `App.tsx` | ≠R `shell-live-strip`, `shell-live-strip-expiry`, `shell-locked-banner-reason` |
| 11 | Mobile header brand, bottom nav (Desk/Ideas/Agents/Positions) + More sheet "All screens" | `quicknav` 761, `more` | `shell/Nav.tsx` | = (probe at 390 px) |
| 12 | FAB "Ask the desk" | `quicknav` | `shell/Nav.tsx` | = |
| 13 | Toasts | `toast` 828 | `ui/primitives.tsx` | = |
| 14 | Screen-reader announcements | `announce` 829 | `ui/primitives.tsx` (aria-live) | =s |
| 15 | Modal open/close, Escape, focus return | `modal`/`closeModal` 830–831 | `shell/dialog.ts` | = |
| 16 | Reduced motion (story scroll, logo) | 1392 etc. | 7 files use `prefers-reduced-motion` | =s |
| 17 | Hash routing, unknown hash falls back to desk | `route`/`go` 833–834 | `routes.ts` | = |

### Desk

| # | feature | ref fn (line) | app file | status |
|---|---|---|---|---|
| 18 | Strip: equity, available, reserved, net after all costs, loss headroom, New research run | `desk` 1269 | `screens/desk/Strip.tsx` | = (server data; ≠R `desk-loss-headroom`, `desk-market-valuation`) |
| 19 | Decision queue "Needs you · n of m" with prev/next | `deskQueue` 1259, `deskNav` | `screens/desk/DeskQueue.tsx`, `queue.ts` | = |
| 20 | Why the crew wants this trade: evidence lines + "See it on the chart" | `deskQueue` | `screens/desk/ApprovalItem.tsx` | = |
| 21 | Call card: expiry, cash, stop, planned loss, gap stress, risk/reward bar, votes "where the crew stands", issues, drag hint, Approve/Decline | `callCard` 1023 | `room/CallCard.tsx` | = (≠R `room-call-card-stress-missing`, `room-call-standby-count`) |
| 22 | Autonomous panel: badges, headline, actor line, steps Research→Exit, limits quad, actions (Watch it live / Edit limits / Ask me before each order) | `autoPanel` 1280 | `screens/desk/AutoPanel.tsx` | = in the automatic book; the app's seed book is Review: **≠R `seed-paper-book-review`** (headline v10 difference) plus `desk-autopanel-*` rows |
| 23 | `authToggle` (Automatic execution ⇄ Review every proposal) + toast | 1395 | `AutoPanel.tsx`, `book/MandateForm.tsx` | = (≠R `desk-authtoggle-activity`) |
| 24 | Edit mandate from the panel (`mandate` action) | `mandateForm` 906 | `AutoPanel.tsx` → `MandateForm.tsx` | = (≠R `desk-autopanel-mandate-arg`) |
| 25 | Crew watch grid (9 agents, state lines) + link to Agent Room | `desk` | `screens/desk/data.ts`, `DeskQueue.tsx` | = (≠R `desk-crewfeed`) |
| 26 | Next triggers list | `desk` | `screens/desk/*` | = (≠R `desk-next-trigger-null`) |
| 27 | Equity chart: 1W/1M/3M | `eqPaint` 773, `period` | `screens/desk/EquityChart.tsx` | = (probe: 1W changes the since-date) |
| 28 | Equity hover readout, arrow keys, click to pin a comparison, `eqClear` | `eqReadout`/`eqIndex` 770–779 | `EquityChart.tsx` | arrows = (probe: Nov 19 readout both); hover/pin =s |
| 29 | Opportunity radar (ranked, score bars, Eligible/Skipped, Inspect) + View all | `opportunities` 785 | `screens/desk/OppRows.tsx` | = |

### Opportunities

| # | feature | ref | app | status |
|---|---|---|---|---|
| 30 | Filter segment incl. Watchlist (`opfilter`) | `opportunities` 785 | `screens/opportunities.tsx` | = |
| 31 | Ranked rows | `oppRows` 784 | `OppRows.tsx` | = |
| 32 | Candidate dialog (`candidate`) | `candidate` 901 | `screens/desk/CandidateDialog.tsx` | = (probe: same title and buttons) |
| 33 | Watch toggle (`watch`) | `candidate` | `CandidateDialog.tsx` | =s |
| 34 | Open run from a candidate (`openRun`) | | `CandidateDialog.tsx` | = |

### Agent Room

| # | feature | ref fn (line) | app file | status |
|---|---|---|---|---|
| 35 | Run picker (`session` select) | `room` 1095 | `room/Room.tsx` | = |
| 36 | View switch Live/Story/Crew/Evidence (`roomView`) | 1391 | `Room.tsx`, `room/uiState.ts` | = |
| 37 | Run header: instrument, price/chg, stats, model spend bar | `liveMarkup` 1067, `spendAt` 1066 | `room/RunHead.tsx` | = |
| 38 | Phases bar, clickable (`phase`) | `phasesFor`/`phasesMarkup` 934–943 | `room/Timeline.tsx` | = |
| 39 | Chart: zones, lines, markers, fills, P&L pill, hover band | `chartMarkup` 944–993 | `room/Chart.tsx` | = |
| 40 | Drag handles Stop / Target 2, pointer drag | `dragHandle` 1251, `setPlan` 1252, pointer listeners | `room/DragHandle.tsx`, `room/negotiation.ts` | = (probe: drag → Planner objection at $49.40 / −$28.80) |
| 41 | Drag handles ArrowUp/ArrowDown in $0.05 steps, clamped (stop 49.35–49.95, T2 50.90–51.25) | keydown listener after 1252 | `DragHandle.tsx:91` | = |
| 42 | Live recomputation of the call card and crew objections while dragging | `planNums`/`planIssues` 1242–1243 | `negotiation.ts` + server `plan-options` | = (server-computed, not browser: correct per invariants) |
| 43 | Plan reset (`planReset`) | 1394 | `CallCard.tsx` | = (≠R `desk-plan-reset-run`, `room-plan-*` rows) |
| 44 | Caption with prev/next event (`evStep`) | `capHTML` 1015 | `room/Controls.tsx` | = |
| 45 | Lanes "Who is doing what" | `laneData`/`lanesMarkup` 994–1007 | `room/Timeline.tsx` | = |
| 46 | Scrubber with ticks (`scrub`) | `xp`, `stopTape` 925–930 | `room/Controls.tsx`, `room/tape.ts` | = |
| 47 | Play/pause, speed, jump to latest (`tplay`, `tspeed`, `tfollow`) | `onTPlay` 1115, `startReplay` 1114 | `Controls.tsx` | = (play label "Waiting for your call" while pending, matches ref state logic) |
| 48 | Transcript, candle filter (`candle`, `clearFilter`) | `feedMarkup` 1016 | `room/Transcript.tsx` | = |
| 49 | Transcript row detail: model, profile, tokens, cost, event id, Evidence behind this line, developer event JSON | `feedOpen`, `evForEvent` 1495 | `Transcript.tsx`, `room/views/EvCard.tsx` | = (≠R `room-developer-event-json`) |
| 50 | Side: call card | `sideCards` 1051 | `room/Side.tsx`, `CallCard.tsx` | = |
| 51 | Side: thinking card | `thinkCard` 1483 | `Side.tsx` | = |
| 52 | Side: trade plan ladder | `ladderMarkup`/`rung` 1043–1046 | `Side.tsx` | = (≠R `room-t2-*`) |
| 53 | Side: why this strategy (duel) | `sideCards` | `Side.tsx` | = (≠R `strategy-score-unscored`) |
| 54 | Side: challenger dissent | `sideCards` | `Side.tsx` | = |
| 55 | Story view: steps, sticky chart following scroll, `storyStep` | `storyMarkup`/`storySet`/`storySync` 1296–1307 | `room/views/StoryView.tsx` | = (20/21 steps, sticky true in both) |
| 56 | Crew view: five-stage flow, SVG connectors, disagreement chips | `teamMarkup`/`drawCrewLinks` 1318–1356 | `room/views/CrewView.tsx`, `useCrewLinks.ts`, `crewRoute.ts` | = (93/94 paths at Closed) |
| 57 | Crew agent panel: reasoning, evidence (`teamNode`) | `agentPanel` 1485 | `room/views/AgentPanel.tsx` | = |
| 58 | Handoffs list + Live commentary | `commentaryCard` 1493 | `CrewView.tsx` | = (≠R `room-crew-*`) |
| 59 | Evidence dossier: 11 sections, cards, jump to bar (`evJump`) | `evidenceMarkup` 1444, `evCard` 1443 | `room/views/EvidenceView.tsx` | = (28/28 cards at Closed; ≠R `room-evidence-*`) |
| 60 | Agent table "who ran on which model" + Change model (`goModels`) | `agentTable` 1094 | `room/AgentTable.tsx` | = |
| 61 | Approve / Approve-review (live) / Decline | `approve`/`decline` 1117–1118 | `CallCard.tsx`, `components/ReviewDialog.tsx` | = (≠R `room-live-review-*`) |
| 62 | Flatten review + go | `flattenReview`/`flattenGo` 1119–1120 | `screens/book/FlattenDialog.tsx` | = (≠R `flatten-requested-toast`) |
| 63 | New research run dialog | `newRun` 1196 | `components/NewRunDialog.tsx` | = (≠R `room-new-run-*`) |
| 64 | Streaming tick of a running run | `startStream`/`tick` 1100–1101 | `room/useRun.ts`, `api/sse.ts` | = (SSE, server-driven) |

### Book, receipts, mandates

| # | feature | ref | app | status |
|---|---|---|---|---|
| 65 | Positions & orders | `orders` 902 | `screens/orders.tsx` | = |
| 66 | Receipts list | `receipts` 903 | `screens/receipts.tsx` | = |
| 67 | Receipt dialog | `showReceipt` 904 | `components/ReceiptDialog.tsx` | = (≠R `receipt-provisional`, `receipt-market-label`) |
| 68 | Receipt export | `download` 1197 | `ReceiptDialog.tsx` (`exportReceipt`) | = |
| 69 | Mandates list | `mandates` 905 | `screens/book/*` | = |
| 70 | Mandate create/edit form | `mandateForm` 906 | `screens/book/MandateForm.tsx` | = (≠R `mandate-*`, `form-new-mandate-authority-live`) |
| 71 | Pause/resume mandate (`pause`) | | `screens/book/*` | = (≠R `desk-resume-mandate-arg`) |

### Live access and safety

| # | feature | ref | app | status |
|---|---|---|---|---|
| 72 | 5-step stepper | `liveSteps`/`golive` 1500–1501 | `screens/admin/Stepper.tsx` | = (identical text at seed) |
| 73 | Step forms: broker, limits, authority, acknowledgement | `liveSubmit` 1533 | `Stepper.tsx` | =s |
| 74 | GO LIVE typing (`armText`, `liveArm`) | `liveInput`/`liveClick` 1519–1520 | `Stepper.tsx` | = (≠R `golive-exact-phrase`) |
| 75 | Edit a step (`liveEdit`) | | `Stepper.tsx` | =s |
| 76 | Safety controls: four slabs | `guard`/`slab` 1512–1514 | `screens/guard.tsx` | = |
| 77 | Automatic guard switches, pause, cancel working, revoke, auto (`guardPause`, `guardCancel`, `liveRevoke`, `liveAuto`) | | `guard.tsx` | = (≠R `guard-cancel-toast`, `guard-revoke-after-expiry`) |

### Agents and research

| # | feature | ref | app | status |
|---|---|---|---|---|
| 78 | Model routing summary bar | `models` 1218 | `screens/models.tsx` | = |
| 79 | Presets (`routePreset`) | 1218 | `models.tsx` | = |
| 80 | Per-agent cards: model select, trait pips, reasoning segmented control (`routeReason`) | `pips` 1224, `modelClick` 1230 | `models.tsx` | = |
| 81 | Staged changes, Discard, Test & publish | `stagedCfg`/`stageQuiet`/`setModel` 1215–1217 | `models.tsx` (`routeDiscard`, `routePublish`) | = (probe: both show Discard and Publish after staging) |
| 82 | Agent Studio role list (`editRole`) | `studio` 915 | `screens/agents/*` | = |
| 83 | Profile form, advanced controls, tools | `readProfile` 916 | `screens/agents/StudioForm.tsx` | = |
| 84 | Save / test / publish | | `StudioForm.tsx` | = (≠R `studio-draft-status`) |
| 85 | Strategy library + strategy card (`strategy`) | `strategies` 907 | `screens/strategies.tsx` | = (≠R `strategy-version-label`, `strategies-live-approval-form`) |
| 86 | Evaluation lab + form (`evalForm`) | `lab` 908 | `screens/lab.tsx` | = |
| 87 | Performance KPIs, chart, table | `performance` 909 | `screens/performance*` | = (≠R `performance-subtitle-live`) |

### Administration

| # | feature | ref | app | status |
|---|---|---|---|---|
| 88 | Providers cards | `providers` 910 | `screens/providers.tsx` | = (≠R `providers-notice`) |
| 89 | Provider form with credential method | `providerForm`/`credentialField` 911–912 | `screens/agents/ProviderForm.tsx` | = (≠R `providers-session-key-help`) |
| 90 | Probe provider (`probe`) | `providerReady` 913 | `providers.tsx` | = |
| 91 | Broker connections + form | `brokers`/`brokerForm` 917–918 | `screens/agents/BrokerForm.tsx` | = (≠R `brokers-*`) |
| 92 | Workspace settings form | `settings` 919 | `screens/settings.tsx` | = (≠R `settings-subtitle`, `-data-store`, `-schema`) |
| 93 | Reset workspace + confirm (`reset`, `resetGo`) | `settings` | none | **–R `settings-reset-workspace`** |
| 94 | Activity log + Export JSON | `audit`/`auditDownload` 920, 1198 | `screens/audit.tsx` | = (≠R `audit-subtitle-live`) |

### Ask the desk

| # | feature | ref | app | status |
|---|---|---|---|---|
| 95 | Dialog, thread, input, chips | `askRender`/`askOpen`/`askSend` 1383–1385 | `shell/ask/AskDialog.tsx` | = (same chip list) |
| 96 | Intents: what needs me, news behind this, worst case, skip reasons, why this strategy, challenger, costs | `askAnswer` 1363 | `shell/ask/answer.tsx`, `data.ts`, `router.ts` | = (≠R `shell-ask-*`, 13 rows) |
| 97 | "Move the stop to X" prepares a plan change with Apply (`askApply`) | 1397 | `shell/ask/actions.ts` | = (probe: app gives Apply with −$28.80 vs −$24.80. The reference run was already closed, so it answered "can only be changed while a proposal is waiting", which is the same rule) |
| 98 | Ask → Evidence / Crew jumps (`askEvidence`, `askTeam`) | 1399–1400 | `actions.ts` | = |

### Accessibility and other details (rows 99–118)

All present: candle buttons with aria-labels, the drag handle aria-label sentence, focus ring, skip link, dialog labelling, tab order. This is covered by `e2e/40-a11y.spec.ts` and the 17 functional specs in `e2e/functional/**` (for example `t1-room-negotiate`, `t1-room-views`, `t1-phone`, `t1-desk-queue`). Counted as 20 = rows; no gaps found.

### Minor observations (not gaps; for W4/W5 to confirm)

- Equity readout on Nov 19: reference **$25,871.95**, mock **$25,871.94**. The value is server/mock data, not browser maths. If no ruling covers it, the W4 agent reports it. The fix belongs in the mock series under `src/mocks/*` (outside every package here, so it needs approval first), never in app code.
- At close, the app opens the receipt dialog automatically on the review path; the reference's automatic path doesn't. Check this against `e2e/flows.ts` before calling it a gap.
- `room/RunHead.tsx:26` turns money into a bar width with `Number(...)`. This is presentation only, so it is allowed, but leave it alone.

---

## Package details

### W1: dev stack fails fast on stale processes (P0)

- **Owns:** `scripts/dev-up.sh` only.
- **Problem:**
  - Readiness is `curl -s http://127.0.0.1:8080/ && break`, which an orphan satisfies.
  - The trap covers `EXIT INT TERM` but not `HUP`, so closing the terminal can orphan all four processes. That is the likely origin of PID 27106 and its surviving `$TMPDIR/tmp.uYB…` token file.
- **Do:**
  1. Preflight before anything starts: if 8080 or 5173 is already listening, print `port 8080 is held by PID <n> (<command>, started <time>); stop it with: kill <n>` and exit 1. An opt-in `--kill-stale` kills it only when the command matches `deskctl serve` / `vite`.
  2. API readiness: loop until `kill -0 $api_pid` holds and `curl -fsS http://127.0.0.1:8080/v1/health` returns 200. Fail as soon as the PID dies, and print `tail -5 .dev-logs/api.log`.
  3. Research readiness: after start, poll `.dev-logs/research.log` for up to 20 s. Abort with a clear message on `401 UNAUTHENTICATED`, which means a token mismatch.
  4. Add `HUP` to the trap.
  5. Optional `--mock`: start only `VITE_MOCK=1 pnpm dev` (no DB, no cargo).
- **Server data:** none.
- **Tests:** `bash -n scripts/dev-up.sh`. A manual check: run `python3 -m http.server 8080 --bind 127.0.0.1` in another shell, run `scripts/dev-up.sh`, and expect exit 1 with the PID message. The plan doesn't ask for automation here.
- **Acceptance:**
  - With an orphan on 8080 the script refuses to start and names it.
  - With a clean machine, behaviour is unchanged.
  - The README commands still work.

### W2: "How to see the current UI" docs (P0)

- **Owns:** the `README.md` "Quick start" section, and `apps/docs/content/docs/getting-started/configuration.mdx` (the `DESK_WEB_DIR` row plus a short note).
- **Do:**
  - Add "See the whole Ennead_10 story without a backend: `cd apps/desk-web && VITE_MOCK=1 pnpm dev`".
  - Add "A fresh desk opens in *Review every proposal*; switch the mandate to *Automatic execution* to see the autonomous Desk panel".
  - Add "`DESK_WEB_DIR` serves whatever is in that folder; run `pnpm build` in `apps/desk-web` first, since nothing rebuilds `dist/` for you".
  - Add the stale-port check and `kill` hint from W1.
- **Rules:** keep the claims honest. Paper only; Alpaca live has never been exercised against the real service. Don't touch `docs/requirements/**`.
- **Acceptance:** a newcomer following the README sees the v10 Desk in one command (mock) and knows the paper-stack caveats.

### W3: build stamp (P1)

- **Owns:** `apps/desk-web/vite.config.ts`, `apps/desk-web/index.html`, `apps/desk-web/src/main.tsx`, and the new test `src/__tests__/buildStamp.test.ts`.
- **Do:**
  1. In `vite.config.ts`, `define: { __DESK_BUILD__: JSON.stringify({ sha: <git rev-parse --short HEAD or 'unknown'>, at: <ISO build time>, mock: env.VITE_MOCK === '1' }) }`. Read git through `child_process` in the config. Don't edit `package.json`.
  2. In `main.tsx`, `console.info('[desk] build', __DESK_BUILD__)` and set `<meta name="desk-build" content="sha@at">` in `<head>`.
  3. Add nothing visible inside `<body>`. Parity compares body DOM, and the Ennead "exact as is" rule forbids new visible chrome.
- **Server data:** none.
- **Tests:**
  - vitest asserts the meta is set from a stubbed global.
  - Run `pnpm test && pnpm typecheck`.
  - Run parity `pnpm exec playwright test` for unchanged results; if the normalizer sees `<head>`, add a normalizer ignore in `e2e/normalize.ts`. W3 owns that file for this purpose only.
- **Acceptance:** `document.querySelector('meta[name=desk-build]').content` shows the served bundle's commit in every mode, and parity stays green.

### W4: feature-interaction suite, reference vs app (P1)

- **Owns:** new `apps/desk-web/e2e/34-features.spec.ts` and new `apps/desk-web/e2e/features.ts` (helpers). Reuse the existing `driver.ts`/`env.ts` read-only.
- **Why:** parity proves DOM at seeded states. This suite proves that each feature *does something* on both sides, in **matched states**: use `driver.ts` `alignPaperBook` / `DESK_STATES`, and wait for the same run status before comparing.
- **Assertions:** each runs against the reference and the app. Where a deviation row applies, assert the app side against that row.

  | # | feature | assertion |
  |---|---|---|
  | 1 | Ctrl K | opens a dialog titled "Ask the desk"; Escape closes it and returns focus |
  | 2 | Drag handles | at Review ready, focus `.drag.stop` and press ArrowDown ×2. The aria-label reads "Stop at 49.40", the call card planned loss reads −$28.80, the Planner objection mentions $25.00, and `[data-do=planReset]` appears. `planReset` restores $49.50 / −$24.80 |
  | 3 | Drag handles, mouse | dragging `.drag.t2` up changes the reward text |
  | 4 | Equity chart | ArrowLeft on `.eqwrap` shows "on Nov 19". Clicking a point and then hovering shows `[data-do=eqClear]`; `eqClear` removes it. The 1W period changes the since-date to Nov 14 |
  | 5 | Room views | at Closed: Evidence has 11 section headings and 28 cards; Story has `position: sticky` and ≥20 `storyStep`; Crew has 11 `teamNode` and >80 `svg path`; clicking a node opens the agent panel |
  | 6 | Transcript | `feedOpen` shows `.fdetail` with "Evidence behind this line" where the event has links |
  | 7 | Ask | "move the stop to 49.40" at Review ready gives `[data-do=askApply]`; clicking it lands on the Room with the stop at 49.40 and a toast |
  | 8 | Models | after `routePreset` the Discard and Publish controls appear; Discard removes the staged state |
  | 9 | Live access | typing anything but the exact phrase keeps `liveArm` disabled (ruled behaviour `golive-exact-phrase` on the app side) |
  | 10 | Phone (390×844) | the bottom nav has 4 items + More; More opens "All screens"; `.fab` is visible |
  | 11 | Autonomous panel | in the reference's automatic book and in the app after `authToggle`: steps Research→Exit, a 4-cell limits quad, and the 3 actions |

- **Server data:** mock only (`VITE_MOCK=1`).
- **Run:** `cd apps/desk-web && pnpm exec playwright test e2e/34-features.spec.ts`.
- **Acceptance:** all pass for `ref` mode (harness self-check) and `app` mode; no new deviation rows unless a reviewer approves them.

### W5: real-backend v10 walk-through (P1, needs cargo)

- **Owns:** new `apps/desk-web/e2e/stack/72-v10-features.spec.ts`.
- **Why:** every check so far ran with `VITE_MOCK=1`. The last real-backend bundles were pre-v10.
- **Do:**
  - Run `tests/ui-parity/stack.sh test e2e/stack/72-v10-features.spec.ts` with `STACK_NO_WEB_BUILD` **unset**, so a fresh v10 bundle is built.
  - On the fresh seeded DB with the fixture model, walk through:
    1. Start a run.
    2. Wait for Review ready. Check the Desk queue, the crew grid with states, the next triggers, the radar from `/v1/accounts/{id}/opportunities/latest`, and the equity from `/equity-history`.
    3. In the Room, check the model spend bar, then drag the stop. The numbers come from `POST /v1/decisions/{id}/plan-options`.
    4. Ask "move the stop to 49.40" and Apply.
    5. Approve, wait for close, and check the Story/Crew/Evidence views (`/v1/runs/{id}/events`, `/evidence`) and the receipt (`/v1/runs/{id}/receipt`).
    6. Set the mandate to Automatic execution and start another run. The autonomous panel should show steps and actions.
  - Assert each feature is **non-empty** with real data.
- **Output:** for every feature that is empty or erroring against the real API, add a row to this plan's package table: `needs API: <endpoint/field>`, owner Rust/contract package (`/contract-change` if it is a contract change). Never compute the missing value in the browser.
- **Acceptance:** the spec passes in the `off` phase, or every failure has a filed API row. Run `make contracts` if a contract row is filed.

### A1 (optional): `deskctl serve` says what it serves (P3)

- **Owns:** `services/desk-api/src/lib.rs` (startup log only).
- **Do:** log at info on startup either `web UI: serving <dir> (index.html modified <mtime>)` or `web UI: not served (DESK_WEB_DIR unset); use pnpm dev on :5173`.
- **Rules:** no behaviour change, no contract change.
- **Tests:** `cargo check -p desk-api --locked`, then `cargo test -p desk-api --locked platform`.
- **Review:** the invariants reviewer isn't needed, since the change is a log line.

---

## Deliberately different (do not "fix")

These existing rulings in `apps/desk-web/e2e/deviations.ts` explain every visible difference I found. Leave them alone:

- **`seed-paper-book-review`** (Round 3 ruling 2): a fresh page opens on *Review every proposal* with R-1042 Review ready, not on the autonomous Researching panel. This is the most visible v10 difference.
- `settings-reset-workspace`: no Reset workspace button, because no server-side reset exists.
- `shell-live-strip`, `shell-live-strip-expiry`, `shell-locked-banner-reason`, `live-locked-reason`, `golive-exact-phrase`, `guard-revoke-after-expiry`: live gating is real behind the operator flag and the five steps.
- `room-developer-event-json`, `room-evidence-*`, `room-crew-*`, `room-plan-*`, `room-t2-*`, `room-live-review-*`, `room-call-*`: server-truth wording and values replace the mock's in-browser economics.
- `desk-autopanel-*`, `desk-authtoggle-activity`, `desk-next-trigger-null`, `desk-crewfeed`, `desk-loss-headroom`, `desk-market-valuation`: the panel reads server state.
- `shell-ask-*` (13 rows): Ask answers are bound to server data and to the plan's bounds.
- The remaining rows (97 in total: 87 behaviour, 9 text, 1 remove) all follow the same rule: the app shows server data, money stays a string, and the browser never computes fills, receipts, equity, gates or costs.

## Notes for the orchestrator

- The machine disk had about **124 MB free** during this review (`/System/Volumes/Data` at 100%). Cargo builds (W5, A1) and Playwright runs may fail with ENOSPC until space is freed. Don't run `cargo clean` without the owner's approval.
- PID 27106 (orphan `deskctl serve` on 8080) is still running. Ask the owner before killing it.
- No `BLOCKER:` for the web packages. No `CONTRACT ISSUE:` found: every path in `apps/desk-web/src/api/client.ts` I checked by hand has a route in `services/desk-api/src/routes/*` (for example `plan-options`, `equity-history`, `opportunities/latest`, `attention`, `questions`, `market-feed`).
