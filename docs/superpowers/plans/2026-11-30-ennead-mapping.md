# Ennead re-port and live routing: mapping pass (read-only)

**Current reference: Ennead_8, `docs/design/ennead-v8-reference.html`** (see `docs/superpowers/specs/ennead7/00-delta-inventory.md`
and `01-v8-addendum.md`). The app imports `src/styles/ennead8.css` only (pinned by `src/__tests__/ennead8-css.test.ts`). The
Shell and Ask sections below use v8 line numbers; the other screen sections keep their original (v3) numbers until
their owners re-base them. The original header follows.

Mock line numbers refer to `docs/design/ennead-reference.html`. Two facts up front:
- `apps/desk-web/src/styles/ennead.css` already exists, and `src/__tests__/ennead-css.test.ts` pins its sha256 and the mock's sha256. `main.tsx:6` still imports `vector.css`, and the `index.html` title is "Vector Trading Desk".
- The CSS breakpoints are at mock lines 470 (≤1320), 471 (761–1180), 480 (≤1100), 482 (≤760) and 514 (≤420), plus reduced motion at 515. The light theme is `html[data-theme=light]` (line 28 on). The live tint is `body.is-live` (lines 26, 36, 47). The mock loads Google Fonts (lines 8–9), which is a network dependency the app must decide on: self-host the fonts or allow the external load.

---

## 1. Screen map

Labels: **EXISTS** = endpoint and field present today. **MISSING** = backend work needed. **DISPLAY** = view state only, with no money arithmetic.

### Shell (v8: header 673–678, `.fab` 683, topstats 739, syncChrome 1078, render 1102–1123, Ctrl/Cmd+K 1189)
| Element | Source |
|---|---|
| Rail brand plus mark, nav groups, room badge, account block, crumb, crew chip, clock chip, theme toggle, Paper / Live switch, live strip, locked banner, bottom nav and "More" | Unchanged from v3 (see the history rows in git); all wired (`shell/Nav.tsx`). |
| `.mbrand` phone brand, first in `header.top` (v8 #1) | DISPLAY: `ui/Mark` with `states={null}` plus `<b>Ennead</b>`; shown by `ennead8.css` at ≤760px only. |
| `.cmd` "Ask the desk" + `Ctrl K` (v7) | Opens Ask (`openAsk(opener)`); Ctrl/Cmd+K opens Ask when no dialog is open. |
| `.fab` "Ask the desk" after `nav.bottomnav`, outside `.shell` (v8 #2) | DISPLAY: the only Ask entry on phones (`.cmd` is hidden there). Focus returns to it on close (`openDialog` `returnTo`). |
| "N decisions waiting" chip gains `hide-sm` (v8 #3) | EXISTS `getAccountSummary.pending_approvals` |
| Command palette (`palette()` 1102) | **Retired**: v8 reaches it only from a dead handler. The screen-name fallback lives on as Ask's last branch. "Reset workspace" is gone with it. |

### Ask the desk (v8: `ASK_CHIPS` 1327, `askAnswer` 1328–1346, `askRender` 1348, `askOpen` 1349, `askSend` 1350, `newClick` 1353)
- `shell/ask/router.ts`: `routeAsk(q, ctx)`, the 14 tests in mock order, the price kept as the matched substring.
- `shell/ask/data.ts`: `loadAskData(intent, deps)` reads only what the intent needs, over A's endpoints: `getPlanOptions`
  (C's `resolveGridPrice` and draft, primed into C's store with `primePlanOptions`), `getLatestOpportunities`,
  `getRunEvidence` (source line = `source_label · provenance(verification)`, D's map), `RunSnapshot.risk_now` /
  `decision.review.cash_reservation` / `listOrders`, `getAttention` → B's `toDeskItems` / `deskQueueTitles`,
  `spend.settled` / `role_states[].cost` / `est_cost_per_run`, `dissents`, `proposal_extras.chosen` / `runner_up`,
  `AccountSummary`.
- `shell/ask/answer.tsx`: `answerFor(intent, data)`, mock copy and markup, no arithmetic (amounts are formatted only).
- `shell/ask/actions.ts`: the closed whitelist (`askApply` sets C's draft only, `openRun`, `candidate`, `askEvidence`,
  `askTeam`, `flatten` opens the preview, `guardPause` only pauses, `link`). No approve, decline, execute or unlock.
- `shell/ask/log.ts`: last 12 entries; cleared on reload, sign-out and `resetUi`.

### desk (briefing 613–620, desk 621–625)
| Element | Source |
|---|---|
| Briefing state (pending / partial / active / closed / quiet) | EXISTS: `summary.pending_approvals`, `partial_fill_unprotected`, `open_shares`, `closed_trades`, `listRuns.status` |
| Headline "The team wants to buy KITE" | EXISTS `getDecision.proposal.symbol` / `review.headline` |
| "Six agents back the entry and the Challenger dissents on gap risk" | **MISSING** votes / stances (support / dissent / standby per role, dissent topic) |
| "16 shares are held… stop not confirmed" | EXISTS `listOrders.items[].shares_held`, `protection.confirmed_qty` |
| "Flat and reconciled. +$26.40 after every cost" | EXISTS `summary.net_trade_contribution` |
| Crew grid (9 cells, last title or state word) | Last title EXISTS from `snapshot.events[].display.title` per role. State word **MISSING** (crew state). |
| Attention item "R-1042 · 16 shares held · 0 confirmed protected… 24 shares are still working" | Held/confirmed EXISTS in `listOrders`. "24 still working" EXISTS as `orders[].leaves_qty`. Gate on `prefs.show_exposure_alerts`. |
| KPI Account equity plus sparkline | EXISTS `summary.equity`; spark from `getEquityHistory.points` |
| KPI Available cash, hbar, "$X reserved for orders" | EXISTS `summary.available`, `reserved`. Bar width is DISPLAY (the ratio needs Number() for pixels only). |
| KPI Net trade contribution, "N closed trades" | EXISTS `net_trade_contribution`, `closed_trades` |
| KPI Daily loss headroom, "Of $100.00 · resets 16:00 ET" | EXISTS `summary.daily_loss.{headroom,limit}`. The reset time label is **MISSING** (`MandateFields.preview.reset` has text but says 09:30). |
| Equity chart (plot 599, eqReadout 598) | Points EXISTS. **MISSING** per-point date (`EquityHistory` has only 3 `axis_labels`). **MISSING** per-day change. The pinned-anchor comparison (`v - vals[anchor]`, %) is client arithmetic: **MISSING**, or a decision (see §7). The legend text "illustrative history" vs `illustrative:false`: see DEVIATIONS precedent CA-29. |
| Opportunity radar (top 3) | EXISTS `getLatestOpportunities.items[]` `sym/name/strategy/v/score/edge/tail/state`. **MISSING** `valid` ("Until 10:15 ET"): no validity field on `Candidate`. |
| "What the crew just said" (last 4 events) | EXISTS `getRunSnapshot.events[].display` |
| Active mandates list | EXISTS `listMandates` `name/strategy/authority/paused` |

### opportunities (626), candidate dialog (742)
| Element | Source |
|---|---|
| Tabs All / Eligible / Skipped / Watchlist | EXISTS `state`, `Preferences.watchlist` |
| Card subtitle "Last evaluation 10:08 ET · next trigger…" | EXISTS `Opportunities.last_evaluation_at`, `next_trigger` |
| Dialog: why, payoff, tail, score, validity | EXISTS `why/edge/tail/score`; validity **MISSING** |
| "Other strategies" rows `[name, bp, reason]` | `pairs[]` EXISTS but has no per-pair reason text: **MISSING** `pairs[].note` (fixture `candidate_copy` likely has it) |
| Add/remove watchlist | EXISTS `putPreferences` (full body with `watchlist`) |
| "Open live trade view" | DISPLAY (navigate to room) |

### room (room 928, liveMarkup 903–926, chartMarkup 785, laneData 833, lanesMarkup 845, feedMarkup 854, callCard 861, ladderMarkup 879, sideCards 887, agentTable 927, tick/replay 934–949)
| Element | Source |
|---|---|
| Run select | EXISTS `listRuns` (`display_id`, `status`) |
| New research run (newRun 1029, runForm 1036) | EXISTS `startRun` (`fixture`); mandate select from `listMandates` |
| Runhead: price, change ▲(abs, %), status pill | Bars EXISTS `snapshot.bars`. Change and % are arithmetic: **MISSING** `snapshot.quote.{last,change,change_pct}` (or per shown bar). |
| Runhead subtitle (strategy, mandate, authority, "paper simulator") | EXISTS `run.mandate_name`, `mandate_authority`, `profile_pins`; strategy from `decision.proposal.strategy_version`. The "simulated live broker" copy (915) is false under real routing: **deviation**. |
| Waiting for | EXISTS `snapshot.waiting_for` |
| Position "40 sh" | EXISTS `snapshot.position.held_qty` (untyped object, yaml 1152) |
| Market P&L | **MISSING** `snapshot.market_pnl` (and per bar for replay/scrub: `pnl_by_bar[]`) |
| Model spend plus bar (`spend/.84`) | EXISTS `snapshot.spend.settled`. The denominator is `decision.review.expected_model_cost`; width is DISPLAY. Per-bar spend for scrubbing (`spendAt` 902) is **MISSING** (`spend_by_bar[]`). |
| Flatten position button | EXISTS `previewFlatten` + `executeFlatten` (account-level). The dialog (952) rows: shares EXISTS `FlattenPlan.lines[].sell_qty`; working entry to cancel = `cancels[]` length; estimated price "≈ $50.80" **MISSING** `FlattenPlan.estimated_price`; market session EXISTS `summary.market_session`. |
| Phases bar (phasesFor 775) | **MISSING** `snapshot.phases[{start_bar,end_bar,name}]` |
| Candles, last tag, axes | EXISTS `bars` (Number() for geometry only) |
| Plan overlays: zones T1/T2/risk/entry/lock with "+$18.00", "+$16.05", "−$24.80", "Locked in +$8.55"; stop/target lines; time limit 10:30 | Partly EXISTS `proposal.limit_price`, `stop_trigger`, `planned_loss`, `exit_policy` (scale_out 50.75, trailing 50.60, time_stop_bar 23). **MISSING**: per-level P&L amounts and plan revisions (v1→v2 at bar 20). The fixture has **no T2 at 51.10** (exit_policy is scale-out at 50.75 then a trailing exit at ≤50.60). See CONTRACT ISSUE. |
| Markers "Bought 40 · avg 50.03", "Target 1 · sold 25 @ 50.80", exit | Fills EXISTS (`display.qty/price` of Buy/Sell events). Avg is arithmetic: **MISSING** `position.avg_entry_price` (receipt has `average_entry_price` only at close). |
| Agent pins under candles | EXISTS `display.role` per bar |
| Caption plus prev/next event | DISPLAY over events |
| Lanes "Who is doing what" (think/tool segments per role, Gateway lane, You lane) | **MISSING** `snapshot.lanes[{role,segs:[{start_bar,end_bar,kind:think|tool|wait|answer}],done_bar}]`. The trace has `payload.tool_calls`, `reasoning_tokens` and timestamps (asyncapi lines 25–27) but no bar-aligned segments. |
| Scrubber ticks, play/pause, speed 1/2/4×, "Jump to latest", replay | Pause/resume/speed EXISTS `controlRunClock`. Replay of a terminal run is DISPLAY (re-revealing received events) once P&L/spend/phases/lanes are per-bar server data. |
| Transcript rows, tag, "Only 10:xx" filter | EXISTS `display.{bar,role,kind,title,detail}`. **MISSING** kinds `Dissent/Plan/Asked/Answered` and role −2 (You) in `TapeKind`/`RoleIndex` (`defs.v1.json`). |
| Feed detail: model, profile rev, tokens in/out, attributed cost, evidence id, event id, "Developer event" JSON | Model/rev/tokens/cost EXISTS per role in `role_states[]` (`model`, `profile_revision`, `input_tokens`, `output_tokens`, `cost`). Evidence EXISTS `evidence_refs`. Event id EXISTS `event_id/seq`. The envelope itself serves as the developer JSON. |
| Call card (861–869): terms "Buy 40 KITE at up to $50.05", expires 10:15, cash to reserve $2,003.00, stop $49.50, planned loss −$24.80 (limit), gap to $48.90 −$46.60 (limit), RR bar, T1 +$18.00 / T2 +$16.05, votes 6/1/2 plus dissent summary, gate notice, Approve paper / Review live, Decline "$0.67 of research stays" | Terms EXISTS `proposal.quantity/symbol/limit_price`, `decision.expires_at`, `review.cash_reservation`, `review.stop_trigger`, `proposal.planned_loss`, `proposal.stress_exit_price`, `review.modeled_gap_loss`, `review.planned_loss_allowance`; stress limit from `listMandates.stress_limit`. Gate EXISTS `decision.gate_message`. Approve/decline EXISTS `approveDecision`/`declineDecision`. "$0.67" EXISTS `snapshot.spend.settled`. **MISSING**: target rewards (T1/T2 amounts), votes/stances, dissent severity summary. |
| Partial-fill attention card | EXISTS `snapshot.position.uncovered_qty`, orders `leaves_qty` |
| "Your call" history card (approved at 10:10, flattened at…) | EXISTS from `approval.granted` / `flatten.planned` events (time = `display.bar`) |
| Trade plan card: ladder rungs with amounts, "Revised 10:20", thesis-ends list | **MISSING** plan levels with P&L, plan revision text, invalidation list (fixture `exit_policy` covers stop/time; "spread past 15 bp" is `policy.max_spread_bp`) |
| Why this strategy: duel 18 bp vs 6 bp | EXISTS `proposal.score_bp`, `runner_up.score_bp`; explanation text from the `strategy.selected` event detail |
| Challenger's dissent: severity Low/Medium, time, "on Plan v1", claim, Answer | Partly EXISTS: the `challenge.raised` event payload carries `ChallengeOutput.severity` (`none/minor/material/hard`) and `objections[].claim`. **MISSING**: "answer" text (no planner response field) and second dissent on v2. |
| Agent table "Who ran on which model" | EXISTS `role_states[]` (`phase` mapped to Queued/Working/Complete), `run.profile_pins` |

### orders (743)
| Element | Source |
|---|---|
| Partial-fill notice | EXISTS `summary.partial_fill_unprotected` |
| Columns Run / Instrument / Order state / Held / Protected | EXISTS `listOrders.items[].display_id/instrument/status/shares_held/protection.confirmed_qty` |
| Avg price, Mark, Market P&L | **MISSING** `items[].avg_entry_price`, `mark_price`, `market_pnl` |
| Inspect on chart, Flatten | DISPLAY / `previewFlatten`+`executeFlatten` |

### receipts (744), receipt dialog (745)
| Element | Source |
|---|---|
| Archive rows | EXISTS `listReceipts` `display_id/status/broker_cash_change/net_contribution` |
| Closed dialog: unique fills, broker cash change, net, explanation sentence, rows (basis, proceeds, gross, fees, cash, model, other), fills table | EXISTS `getRunReceipt` (receipt.v1: `unique_executions`, `open_quantity`, `entry_basis`, `exit_proceeds`, `gross_realized`, `broker_fees`, `broker_cash_change`, `llm_total`, `other_allocated`, `net_contribution`, `fills[].{side,quantity,price,venue_time}`) |
| Declined/abstained dialog "Research cost kept $0.84" | EXISTS `reason`, `llm_total` |
| Export JSON | EXISTS `exportRunReceipt` |

### mandates (746), mandateForm (747)
| Element | Source |
|---|---|
| Tiles: status, env pill, name, strategy · authority, 5 money rows | EXISTS `listMandates` |
| Authority select `Review every proposal / Automatic execution / Research only` | `Authority` enum label is "Automatic paper execution" (`defs` `auto_paper`): **CONTRACT ISSUE** for the live book |
| Create / edit / pause | EXISTS `createMandate`, `patchMandate` (If-Match), `setMandatePaused` |

### guard (1087–1093, liveClick 1099–1102)
| Element | Source |
|---|---|
| Pause all entries / Resume | EXISTS `pauseAccount`/`resumeAccount` (account-level; the mock pauses every mandate, the same effect). Paused state EXISTS `listOrders.account.paused`. |
| Cancel working orders | EXISTS per intent `cancelOrder` (`OrderSummary.cancelable`). A bulk "cancel all working" is **MISSING** (optional; one call per intent is acceptable). |
| Flatten everything | EXISTS flatten preview/execute |
| Revoke live authority | **MISSING** |
| Automatic guards (5 switches, line 1072) | **MISSING** (see slice B3 and the decision in §7) |

### models (1051–1062, modelClick 1063–1069)
| Element | Source |
|---|---|
| Per-role select of provider × model (optgroup, "untested") | EXISTS `listProviders.models`, `verified`; current = `RoleProfile.draft ?? published` |
| Stage change, reason seg (Auto/Low/Med/High) | EXISTS `saveProfileDraft` (full `ProfileFields`); the control kind comes from `getModelCapabilities.reasoning.kind` |
| Traits: tier, depth pips, speed pips, cost/call | **MISSING** (`MODEL_META` 567 is illustrative; `ModelCapabilities` has no traits or price) |
| Sum bar: est. cost per run, providers in use, deep agents N of 9 | **MISSING** server-computed routing summary (cost is money) |
| Presets Balanced / Frugal / Deep thinkers | **MISSING** |
| Discard all staged | **MISSING** (no delete-draft endpoint) |
| Test & publish routing (all staged) | Per profile EXISTS `testProfileDraft` + `publishProfile`. Bulk atomic publish is **MISSING**. |
| Staged / vN pill | EXISTS `draft`, `published.rev` |
| Profiles per book | `listModelProfiles?environment=` gives no live profiles (asserted at `crates/storage/tests/platform.rs:112`). The mock's profiles are workspace-wide. Decision needed (see §7). |

### studio (756)
All EXISTS: `listModelProfiles`, `saveProfileDraft`, `testProfileDraft`, `publishProfile`, `getModelCapabilities` (reasoning label and values), `listProviders` (fallback). Advanced fields (`rounds/retries/context/memory`) are in `ProfileFields`.

### strategies (748)
| Element | Source |
|---|---|
| Tiles: name, version, horizon, observed score, validation stage pill ("Paper certified" / "Research") | EXISTS `listStrategyVersions` `name/version/horizon/observed_score_bp/status` |
| Strategy card: why, instrument, inputs, invalidation, known failure, validation | EXISTS `description/instrument/inputs/invalidation/validation`; **MISSING** `known_failure` |

### lab (749)
| Element | Source |
|---|---|
| Experiments table | EXISTS `listEvaluations.variants[].{label,net_result,trade_count}` |
| Form dataset + capital | EXISTS `startEvaluation` (needs a `strategyVersionId`: the form has none, so use the mandate's approved version) |

### performance (750)
| Element | Source |
|---|---|
| KPIs gross / fees / model / net | EXISTS `getPerformance` `gross_realized/broker_fees/model_charges/net_contribution` |
| Equity chart | as on the desk |
| By-strategy table columns Gross / Fees / Model + other / Net | `by_strategy` has `gross/other_costs/net` only: **MISSING** `broker_fees` and `model_and_other` per strategy |

### providers (751), providerForm (752)
All EXISTS: `listProviders` (`type/endpoint/models/credential_label/verified/assigned_roles`), `createProvider`, `updateProvider`, `probeProvider`. The notice copy already deviates (parity REPLACEMENTS).

### brokers (758), brokerForm (759)
| Element | Source |
|---|---|
| 3 tiles: status, execution | EXISTS `listConnections` `name/subtitle/status_label/execution_label` |
| Form env (Paper/Live), alias, ref, endpoint | EXISTS `saveConnectionDraft` (`ConnectionDraft`); test EXISTS `testConnection` |
| Simulator dialog copy "Executes the seeded KITE scenario in your browser" | copy deviation (the server simulator) |

### golive (1076–1086, liveSubmit 1108–1115)
Every step is **MISSING**: broker connection (broker, alias, vault ref) per live account; paper proof (closed paper trades count plus net, `paperProof` 1074); live limits (writes the live mandate); authority plus expiry (session / 7 / 30 days); typed GO LIVE unlock; edit a step; "Switch to Live" button. Paper proof numbers can come from `getPerformance` on the paper account (`closed_trades`, `net_contribution`), but the step must be server-evaluated.

### settings (760)
| Element | Source |
|---|---|
| Workspace name / timezone / density / alerts | EXISTS `getPreferences`/`putPreferences` |
| Developer rows: Schema, Data store, Workspace events count | Schema EXISTS `getHealth.schema_version`. "Local PostgreSQL" is a deviation. Count: **MISSING** `ActivityPage.total` (counting pages client-side is not money, but it is unbounded). |
| Export activity | EXISTS `exportActivity` |
| Reset workspace | **MISSING**, or drop it (§7) |

### audit (761)
EXISTS `listActivity`, `exportActivity`. Kinds `Live` and `Live trace` (used at 940, 1101, 1104, 1114) are **MISSING**: the activity CHECK is `activity_kind_check` in frozen `0001_identity.sql`, and `ActivityItem.kind` is an enum (yaml 906).

### Mock hardcodes that must become server data
| Mock value | Where | Server source |
|---|---|---|
| $2,003.00 reserve | 737, 865, 1098 | EXISTS `review.cash_reservation` |
| −$24.80 planned loss | 865, 804 | EXISTS `proposal.planned_loss` |
| $48.90 / −$46.60 | 865 | EXISTS `proposal.stress_exit_price` / `review.modeled_gap_loss` |
| +$18.00 / +$16.05 / +$8.55 | 801–806, 866, 884 | **MISSING** (plan levels with P&L) |
| votes 6/1/2 | 863, 867 | **MISSING** |
| $0.67 / $0.84 | 869, 1098 | EXISTS `spend.settled` / `review.expected_model_cost` |
| Lanes `defs`, `done` | 835–836 | **MISSING** |
| `roleCost` / `roleTokens` | 636–637 | EXISTS `role_states[]` |
| `MODEL_META` traits / cost | 567 | **MISSING** |
| `ROUTE_PRESETS` | 569 | **MISSING** |
| Equity `eqSeries` | 592 | EXISTS points; dates / changes **MISSING** |
| Paper cash 25,884.60 / live 5,000 | 736 | EXISTS `summary` (live from broker; see §3 risks) |
| "expires 10:15" | 864 | EXISTS `decision.expires_at` |
| "Last evaluation 10:08" | 626 | EXISTS |
| Ask plan grid, clamp 49.35–49.95 / 50.90–51.25 (v8) | 1331 | EXISTS `PlanOptions` (`getPlanOptions`) |
| Ask worst case "60 cents", held stop, gap loss (v8) | 1334 | EXISTS `RunSnapshot.risk_now` |
| Ask news "one issuer release, seen three times" (v8) | 1333 | EXISTS `RunEvidence` (`independent_events`, cards) |
| Ask "what needs me" (v8) | 1336 | EXISTS `AttentionItem` (`getAttention`) |
| Ask top-3 role costs, "A full run costs $0.84" (v8) | 1337 | EXISTS `role_states[].cost`, `ModelRoutingSummary.est_cost_per_run` |
| Ask Challenger text (v8) | 1338 | EXISTS `RunSnapshot.dissents` |
| Ask strategy sentence and runner-up (v8) | 1339 | EXISTS `proposal_extras.chosen` / `runner_up` / `rationale` |

---

## 2. Missing backend features (next free migration: **0009**; `db/migrations` ends at `0008_fix_wave.sql`)

Already present: account pause/resume, cancel, flatten preview/execute, watchlist (`Preferences.watchlist`), profile draft/test/publish, connection draft/test/activate, equity history, receipts, performance, `RoleState` tokens/cost, run clock pause/speed.

To keep file ownership disjoint, give each slice its own migration file: 0009 (B1 plus B2 shared DDL, lead-authored before fan-out), 0010 (B3), 0011 (B4), 0012 (B5). All are authored up front in the serial phase, so no two slices write one file.

### B1. Two-book read path (lead or slice "books")
- **Purpose:** read both books from one API and one UI.
- **Changes:**
  - Remove the `cfg.mode` filter in `runs_read::get` (`crates/storage/src/runs_read.rs:144`; callers `routes/runs_read.rs:56,68`, `routes/sse.rs:95`). Scope by tenant RLS plus the run's own account, and keep the 404 for a run whose `environment` ≠ the `?environment=` query the UI passes, so the asyncapi no-cross-mode rule still holds.
  - `Me.accounts[].enabled` stays the live-entry flag. Add `Me.accounts[].readable: true` (or document that the UI reads disabled accounts).
  - Make the live account's summary, orders, receipts, runs, mandates and performance readable when locked. They already accept any account id; verify that no read path refuses Live.
- **Tests first:** desk-api `platform` test that GET snapshot of a live run with `environment=live` → 200; with `paper` → 404. Update `tests/acceptance/tests/drills.rs:515–525`, which starts a Live-mode API.

### B2. Live access state machine plus unlock (slice "liveaccess")
- **Table** `desk.live_access` (0009): `tenant_id`, `account_id` (live), `connection_id` null, `limits_saved_at` null, `authority` (`review|auto`) null, `authority_expires_at` timestamptz null, `expiry_choice` (`session|7d|30d`), `unlocked_at` null, `unlocked_by` uuid null, `revoked_at` null, `revoked_by` null, `revision` int. Plus `desk.live_access_event` (append-only audit: step, actor, at, reason). RLS FORCE, grants: `desk_api` SELECT/INSERT/UPDATE; `desk_worker` SELECT only; the research role gets nothing.
- **Endpoints** (all `/v1`, user session only, new scope `live:unlock`, never on `/internal`):
  - `GET /v1/live-access` returns:
    ```json
    {"account_id":"…","operator_enabled":false,
     "steps":[{"key":"broker","done":true,"summary":"Alpaca · Main · vault:…"},
              {"key":"paper_proof","done":true,"closed_trades":1,"net":"26.40"},
              {"key":"limits","done":true,"capital":"2050.00","planned_loss":"25.00","stress_limit":"55.00","daily_loss":"100.00"},
              {"key":"authority","done":true,"authority":"review","expires_at":"…","expiry_choice":"session"},
              {"key":"unlock","done":false}],
     "unlocked":false,"live_ready":false,"blocked_reason":"Live trading is locked…","revision":3}
    ```
    `live_ready` is the server-evaluated conjunction (a)–(d), and the field the UI shows.
  - `PUT /v1/live-access/broker` `{broker:"Alpaca"|"Robinhood MCP", alias, ref}` creates or updates the live `broker_connection` draft. Robinhood is saved but `live_ready` stays false with "Robinhood live is not supported".
  - `PUT /v1/live-access/limits` `{capital, planned_loss, stress_limit, daily_loss}` (decimal strings, same cross-field rule as `MandateInput`) patches the live mandate.
  - `PUT /v1/live-access/authority` `{authority:"review"|"auto", expiry:"session"|"7d"|"30d"}`. `expires_at` is computed on the server in wall time.
  - `POST /v1/live-access/unlock` `{confirm:"GO LIVE"}` + Idempotency-Key. 409 unless steps 1–4 are done; 403 `LIVE_DISABLED` when the operator flag is off.
  - `POST /v1/live-access/revoke` `{reason}`.
  - "Edit" re-opens a step via the same PUTs. Any PUT after unlock re-locks: changing broker, limits or authority clears `unlocked_at`, so failing closed means "changed terms require a new GO LIVE".
- **Paper proof:** at least one Closed paper run with `receipt_status=final` (from `listReceipts` data, server-side).
- **Files:** new `crates/storage/src/live_access.rs`, new `services/desk-api/src/routes/live_access.rs` plus a `merge` in `routes/mod.rs` (frozen file: lead adds one line), `crates/domain/src/error.rs` (no change; `LiveDisabled` maps to 403 at `:91`).
- **Tests first** (storage `#[sqlx::test]` as `desk_api` role): step ordering; unlock refuses without steps; unlock refuses with the flag off; expiry in the past → `live_ready=false`; revoke → locked; a research/service principal → 401/403 on every route; PUT after unlock re-locks.

### B3. Safety controls: revoke plus automatic guards (slice "guards")
- Revoke is in B2.
- `GET/PUT /v1/accounts/{accountId}/guards` with body `{daily_loss:true, stale_data:true, agent_timeout:true, uncovered:true, authority_expiry:true}`. Table `desk.account_guard` (0010).
- **Recommendation:** in the live book, `uncovered`, `stale_data` and `authority_expiry` cannot be turned off. The PUT returns 422 and the switch renders `aria-checked=true` disabled-looking via existing classes. Otherwise a toggle would widen live authority, which the invariant forbids ("never widen further"). Needs a user decision (§7).
- Optional `POST /v1/accounts/{id}/orders/cancel-working` (bulk) in `crates/storage/src/orders.rs`.
- **Tests:** a guard read by T1 (`policy` path) and by the worker supervisor.

### B4. Model routing: catalog traits, summary, presets, bulk (slice "routing")
- `GET /v1/model-catalog` → `[{provider_type, model, tier:"Deep|Fast|Balanced|Local|Custom", depth:1-5, speed:1-5, cost_per_call:"0.14"|null, illustrative:true}]` (table `desk.model_catalog`, reference data, 0011).
- `GET /v1/model-routing/summary?environment=` → `{est_cost_per_run:"0.78", providers_in_use:4, deep_agents:5, staged:2}`.
- `GET /v1/model-routing/presets` → `[{key,label,description,assignments:[{role,provider_id,model}]}]`.
- `POST /v1/model-routing/presets/{key}/stage`.
- `DELETE /v1/model-profiles/{profileId}/draft`, or `POST /v1/model-routing/discard`.
- `POST /v1/model-routing/publish`: tests every staged draft, then publishes all or none, returning `{published:[{role,rev,model}], failed:[{role,message}]}`.
- **Files:** `crates/storage/src/profiles.rs`, `routes/models.rs`.
- **Tests:** publish is atomic; a preset maps to existing providers only.

### B5. Agent Room projection (slice "roomdata")
Add to `RunSnapshot` (computed in `crates/storage/src/runs_read.rs` from the trace plus fixture):
- `crew[{role, state:"queued|idle|think|tool|wait|answer|done"}]` at `clock.bar`
- `lanes[{role(-2..8), name, segs:[{start_bar,end_bar,kind}], done_bar}]` (bar-aligned from role event times plus `tool_calls`; fixture runs can carry them in `session.json` role metadata)
- `phases[{start_bar,end_bar,name}]`
- `votes[{role, stance:"support|dissent|standby"}]` plus `dissents[{role, severity:"Low|Medium|High", bar, on_plan:"v1", claim, answer}]`
- `plan{revision, levels[{kind:"target2|target1|entry|stop|stop_raised|old_stop", price, qty, pnl}], revisions[{bar, text}], invalidations[string]}`
- `quote{last, change, change_pct}`, `position.avg_entry_price`, `market_pnl`, plus per-bar arrays `pnl_by_bar[]` and `spend_by_bar[]` (decimal strings or null) for scrub/replay

Tape vocabulary: add `Plan/Dissent/Asked/Answered` to `TapeKind`, and role −2 = You to `RoleIndex` (approval/flatten/cancel events). Plus `Candidate.valid_until` label, `pairs[].note`, `OrderJournal.items[].{avg_entry_price,mark_price,market_pnl}`, `FlattenPlan.estimated_price`, `StrategyVersion.known_failure`, `Performance.by_strategy[].{broker_fees,model_and_other}`, `EquityHistory.dates[]` + `changes[]` (per-day), `AccountSummary.clock_now`.
- **Files:** `runs_read.rs`, `summary.rs`, `orders.rs` (read part), `research.rs` (event emission for Plan/Dissent/Asked/Answered), research-worker role-output mapping, fixtures (lead).
- **Tests:** golden snapshot at bars 10, 12, 20, 23 against new `contracts/test-vectors/room.json`.

### B6. Preferences theme plus activity kinds (lead, serial)
- 0009: `ALTER TABLE desk.workspace_preferences ADD COLUMN theme text NOT NULL DEFAULT 'light' CHECK (theme IN ('light','dark'))`.
- `Preferences.theme`; `putPreferences` stays a full body.
- 0009: drop and re-add `activity_kind_check` with `'Live'`, `'Live trace'` (the constraint name was read from `pg_constraint`).
- `ActivityPage.total`.

---

## 3. Live routing design

### The four lock layers, plus hidden ones
| # | Layer | Location | Can enforce |
|---|---|---|---|
| 1 | DB CHECK | `db/migrations/0001_identity.sql:73`, name `account_check` (checked in `pg_constraint`); seed writes the live row with `live_disabled_reason` at `crates/storage/src/seed.rs:50,236–244` | Only row-local facts: (b) as a column `entry_enabled`. Cannot see the env flag, the clock or other tables. |
| 2 | T1 gate `LIVE_DISABLED` | `crates/risk/src/gates.rs:42` (first check); context built at `crates/storage/src/decisions.rs:699–720` (`gate`) and `crates/storage/src/research.rs:333–423` | (a)(b)(c)(d) if given them as inputs |
| 3 | API 403 | No handler check exists. Storage entry points return `ErrorCode::LiveDisabled`, mapped to 403 at `crates/domain/src/error.rs:91`. Entry points: approve `crates/storage/src/admission.rs:174–176`; start run `crates/storage/src/research.rs:724–729`; flatten `crates/storage/src/orders.rs:807–809`; gateway resolution `crates/storage/src/connections.rs:100–105`; switch `connections.rs:236–246`; activate mandate `crates/storage/src/mandates.rs:472–474`; reset loss limits `mandates.rs:596–598` | all four (Rust has DB, flag and clock) |
| 4 | Worker allowlist | `services/account-worker/src/lib.rs:129–140` (`allowed_gateway`, comment "Layer 4"), fixed hosts `lib.rs:50–51,166–181`; adapter host refusal `crates/brokers/src/alpaca.rs:45–46,82–86,137–148` (`checked_url`); dispatch venue match `services/account-worker/src/dispatch.rs:46–47` | (a) at process start, (d) by gateway kind; must re-check (b)(c) at send |

Hidden layers:
- `domain::GatewayKind` has no live variant (`crates/domain/src/enums.rs:236`).
- CHECKs `order_intent_gateway_check` (`0004:79`) and `account_writer_lease.gateway` (`0008:26–27`).
- `brokers::capabilities_for` marks live `proposed` plus `live_disabled` (`crates/brokers/src/capabilities.rs:131–134`).
- `recompute` skips stop placeability for Live (`decisions.rs:525`).
- `RunSnapshot.live_authority const false` (yaml 1151).
- `RoutingSwitch.environment enum [paper]` and `gateway enum [simulator, alpaca_paper]` (yaml 1513–1514).
- `HealthReport.mode enum [paper]`, `egress.live const disabled` (yaml 1539, 1547).
- The `runs_read` `cfg.mode` filter (`runs_read.rs:144`).
- `store.tsx` `accountOf` requires `enabled`.

### Minimal changes ("refuse unless all four hold"; any read error means `LIVE_DISABLED`)
1. **DB (0009):** `ALTER TABLE desk.account DROP CONSTRAINT account_check, ADD CONSTRAINT account_live_entry_check CHECK (environment='paper' OR entry_enabled = false OR (live_disabled_reason IS NULL AND live_unlocked_at IS NOT NULL))`, with a new column `live_unlocked_at`.
   - Only `storage::live_access::unlock` sets `entry_enabled=true`, clearing `live_disabled_reason`. Revoke, re-lock and expiry sweeps set it back.
   - Add `'alpaca_live'` to `order_intent_gateway_check` and the lease gateway check. Also a trigger or check on `order_intent`: `gateway='alpaca_live'` requires the `environment='live'` account.
   - Add `desk.alpaca_live_bindings()` mirroring `0008:82–89`, filtered to `environment='live' AND broker='alpaca'`.
2. **T1:** replace `c.environment == Environment::Live` with `c.environment == Live && !c.live_ready`, where `GateContext.live_ready: bool` (new field, default false) is computed in storage by a single `live_access::ready(tx, account, now, flag)` that returns false on any missing row, NULL, error, expired `authority_expires_at <= now`, revoked, flag off, active connection ≠ Alpaca live, or `entry_enabled=false`. Keep the order (`LiveDisabled` first).
3. **API/storage:** each storage site listed in layer 3 calls the same `live_access::ready` instead of `env == Live`. The flag reaches storage as a parameter (`ApiConfig.live_trading: bool` from `DESK_LIVE_TRADING=enabled` in `services/desk-api/src/config.rs`; storage never reads env vars).
   - `connections::gateway_for_account` returns `GatewayKind::AlpacaLive` only when ready, else `LiveDisabled`.
   - `switch_target` stays paper-only. Live routing comes only from unlock.
4. **Worker:**
   - `allowed_gateway` accepts `"alpaca-live"` only when `DESK_LIVE_TRADING=enabled`. It uses separate secret files (`DESK_ALPACA_LIVE_KEY_ID_FILE`, `…_SECRET_FILE`, defaults `/run/secrets/alpaca_live_*`) and constant `LIVE_API="https://api.alpaca.markets"`, `LIVE_STREAM="wss://api.alpaca.markets/stream"`.
   - In `crates/brokers/src/alpaca.rs`, add `AlpacaConfig.venue: AlpacaVenue { Paper, Live }`. `checked_url` requires `host == PAPER_HOST` for Paper and `host == LIVE_HOST` for Live, with no port and HTTPS. Paper never reaches the live host and vice versa: today's live-host refusal becomes venue-conditional, and the test override `allow_non_paper_host_for_tests` applies to both.
   - Add an `AlpacaLiveAdapter` (or a single adapter with `kind()` returning `AlpacaLive` for the Live venue).
   - **dispatch preflight** (`dispatch.rs:44–50`) adds, for `claimed.gateway == AlpacaLive`, a fresh `live_access::ready` read at send time. If not ready, refuse **entries** with `local:live_disabled`.
5. **Robinhood live** stays refused: `gateway_of("robinhood_mcp")` with Live → `LiveDisabled`, and `allowed_gateway` keeps the read-only rule.

### Entries vs exits (user decision required)
Failing closed on every order would strand a live position without protection when authority expires, is revoked or the flag goes off. Proposal:
- (a)–(d) gate **entries and new risk**: entry, requote, auto-authorized runs.
- **Protective stops, exits, cancels and user flatten** on an existing live position still route while the flag is on and the connection is Alpaca live, even if authority is expired or revoked. The mock agrees: "Revoke… Positions are not sold" (1091), and flatten stays available.
- With the flag off, the live worker cannot start, so exits rely on resting broker-native stops. Say so in the UI and the runbook.

### Two expiries
Authority expiry is a third, wall-clock expiry (`authority_expires_at`; `MandatePolicy.authority_expires_at` already exists at yaml 985, and `AUTHORITY_EXPIRED` is in `GateCode`). It is checked in T1 against `Clock::now()` (wall), the same way as the intent expiry, and never against the run's sim clock. Document it in plan §0.3. "At the end of this session" needs a server definition (16:00 ET of the current trading day).

### Tests asserting LIVE_DISABLED today (keep for flag-off; add flag-on cases)
| Test | Keep (flag off) | Add (flag on) |
|---|---|---|
| `crates/risk/tests/vectors.rs:76–77` | yes, with `live_ready=false` | `live_ready=true` falls through to AccountPaused etc. |
| `crates/domain/tests/vectors.rs:294` (403 map) | unchanged | n/a |
| `crates/storage/src/orders.rs:1173` | yes | flatten on a ready live account queues `alpaca_live` |
| `crates/storage/tests/admission_trading.rs:944–949` | yes | approve on a ready account; then expired, revoked, wrong connection → 403 each |
| `crates/storage/tests/fix_p0s.rs:231–232` | yes | ready → `AlpacaLive` |
| `crates/storage/tests/shared.rs:171` (seed reason) | yes (seed stays locked) | n/a |
| `crates/brokers/tests/simulator.rs:244`, `capabilities.rs:131` | flag off | Alpaca live capabilities without `live_disabled` |
| `crates/brokers/tests/alpaca.rs:35–44` (live host refused) | refused for the Paper venue | Live venue accepts the live host and refuses the paper host |
| `services/account-worker/src/lib.rs:637–650` | `alpaca-live` refused without the flag | accepted with the flag |
| `services/desk-api/src/research/tests.rs:266`, `trading/tests.rs:181`, `platform/tests/mandates.rs:223`, `routes/fix_switch_tests.rs:130,134`, `platform/tests/sse.rs:181` | yes | research/trading/platform flag-on happy paths; the switch tests stay refused |
| `tests/acceptance/tests/drills.rs:515–525` | rework per B1 | live drill against wiremock |

### Risks
- **BLOCKER-level:** runs are fixture sessions with synthetic `SYN:KITE` prices and a simulated clock. Replays and evaluations are refused off the simulator (`crates/storage/src/research.rs:756–765`); there is no market-data ingest and no product path for wall-clock runs (STATUS.md). A "live" run today would send orders priced from a synthetic tape (KITE ≈ $50) to a real symbol mapped by `DESK_ALPACA_SYMBOL_MAP`. Real-money routing needs a real quote source and wall-clock runs first, or at minimum a hard refusal of fixture-derived live entries.
- **Live cash:** the seeded live account has `available_usd=0` (`seed.rs:240`). Opening cash must come from a broker `read_account` at unlock, with reconciliation, never typed in.
- **One shared broker account per binding:** paper uses `alpaca_paper_bindings` (exactly one connection). Live needs the same exactly-one rule, and a worker process per venue, because `cfg.gateway` is a single gateway per process (`gateway.rs:46–48`, `dispatch.rs:46`).
- **Alpaca live has never been exercised** against the real service. Every report and the UI must say so.
- `desk_dev` appears not to have the `0008` lease-gateway check, so it may be behind the migrations. Check before relying on MCP inspection.

---

## 4. Frontend port plan

### Keep
`api/client.ts` (extend `routes` for new operations), `api/sse.ts`, `state/streams.ts`, `state/store.tsx` (change `accountOf`, add keys `liveAccess`, `guards`, `routing`, `catalog`, and partition by environment for reads of the locked live book), `shell/dialog.ts`, `shell/toast.ts`, `shell/setup.ts`, `mocks/index.ts` (router), `room/useRun.ts` (snapshot plus stream), `ui/format.ts` (`moneyStr`, `dt`).

### Replace
`routes.ts` (17 Ennead routes, groups 542), `App.tsx`, `copy.ts` (Ennead copy), `ui/primitives.tsx` (Ennead signatures: `card` has `sub`, `table` has `numCols` plus `data-label`, `notice` has a class and icon, `kpi` has a class), `shell/Nav.tsx`, `screens/**`, `room/{model,TapePanel,AgentAudit,uiState}.ts*`, `components/*`, `main.tsx` (import `ennead.css`), `index.html` (title, theme-color, fonts). Delete nothing retired that is still imported elsewhere until the end. `vector.css` stays untouched and unimported.

### Layout
```
src/ennead/            (shared, serial, lands first)
  primitives.tsx       Icon(paths 547), AgentGlyph(aglyph 565), Mark(markHTML 585), Pill, Btn, LinkTo,
                       Field, Input, Select, Card, Head, Row, Table, Badge(sigil), Pair, Kpi, Notice, Empty,
                       EnvPill(545), TagChip(tagHTML 774), Switch, Seg
  agents.ts            AG colours (light/dark), roles, shortRole, duties
  theme.ts             data-theme + is-live + compact on <html>/<body>
src/shell/             Rail, TopBar(mbrand, crumb, cmd, topstats), BottomNav, Fab, LiveStrip, LockedBanner, MoreDialog
src/shell/ask/         AskDialog (openAsk), router, data, answer, actions, log   (replaces Palette; v8)
src/styles/ennead8.css the imported sheet (v8 <style> block, sha-pinned)
src/screens/desk/      desk.tsx, Briefing.tsx, EquityChart.tsx (eq* 595–611), OppRows.tsx, CandidateDialog.tsx
src/screens/opportunities.tsx
src/room/              Room.tsx, RunHead.tsx, Phases.tsx, TvChart.tsx, Lanes.tsx, Caption.tsx, Controls.tsx,
                       Transcript.tsx, CallCard.tsx, Ladder.tsx, SideCards.tsx, AgentTable.tsx, FlattenDialog.tsx,
                       LiveReviewDialog.tsx, tape.ts (view state: view/filter/open/cap/speed/replay)
src/screens/book/      orders, receipts (+ReceiptDialog), mandates (+MandateForm), performance
src/screens/agents/    models, studio, strategies, lab, providers (+ProviderForm), brokers (+BrokerForm)
src/screens/admin/     golive, guard, settings, audit
```

### Slices (disjoint ownership)
| Slice | Owns |
|---|---|
| S0 (serial) | `src/ennead/**`, `routes.ts`, `copy.ts` (keys stubbed per screen), `main.tsx`, `index.html`, `App.tsx` skeleton, `state/store.tsx`, `api/client.ts` routes, `api/schema.d.ts` regeneration |
| S1 shell | `src/shell/**` except dialog/toast/setup |
| S2 desk | `src/screens/desk/**`, `screens/opportunities.tsx` |
| S3 room | `src/room/**` |
| S4 book | `src/screens/book/**` |
| S5 agents | `src/screens/agents/**` |
| S6 admin | `src/screens/admin/**` |

Mocks: each slice owns its own `src/mocks/handlers/<slice>.ts`. S0 converts `mocks/desk.ts` into a registry so slices never edit one file. Tests go in `src/__tests__/<slice>/`.

### Rules
- Money is rendered only with `moneyStr` / a signed `smoneyStr` over server strings.
- Number() is allowed only for pixel geometry (candles, equity, bars, hbar widths).
- No `receiptOf` / `economics` / `gates` ports.
- Copy that becomes false under real routing (961, 915, 1098 "no real order is sent"; 759 "external execution require the backend gateway"; settings "This browser") gets a listed deviation in `tests/ui-parity/DEVIATIONS.md`.

### Mock dev server (`VITE_MOCK=1`)
The mock must serve the Ennead fixture state through the API shapes:
- Both books: paper with R-1042 Review ready; live with L-2001 and a locked live access.
- Every MISSING field (crew, lanes, phases, votes, dissents, plan levels with pnl, `pnl_by_bar`, `spend_by_bar`, quote, avg/mark/pnl, equity dates/changes, catalog traits, presets, routing summary, guards, live-access steps), with values copied from the mock (EV 682–702, `defs` 835).
- Theme persisted in prefs; advancing the clock; approve → fills → close → receipt.
- Mock values stay strings. `illustrative:true` only where the mock labels them illustrative.

---

## 5. Test plan

### Ennead_8 shell and Ask (E)
- vitest `src/__tests__/shell/`: `ask-router` (chips and mock-order quirks), `ask-answer` (each intent's `.aska` equals
  the v8 reference rendered in jsdom; planEdit bounds and grid labelling; held / pending / working / flat worst cases),
  `ask-invariants` (about 200 seeded questions: whitelisted actions only, no approve/decline/unlock control, `askApply`
  sends nothing, no floats or `innerHTML` in `shell/ask`), `ask-vendor-wording` (rulings §5), `ask-dialog` (the three
  entry points, focus return to the FAB, thread order and cap, pause only pauses), `shell` (`.mbrand`, `.fab`,
  `hide-sm`), `new-run` (rulings §13 fixture choice).
- e2e: `30-flows` `[shell]` Ask flows (Ctrl/Meta+K, FAB, chip, `approve it`, phone width), `40-a11y` focus trap and
  return to `.cmd` / `.fab`, `20-structure` at 390×844, and the behaviour-row check that accepts a `covered` test.

### Playwright parity
- `e2e/env.ts` sets `PROTOTYPE_URL` to `docs/requirements/Vector-Trading-Desk.html`. Repoint it to `docs/design/ennead-reference.html`.
- Baselines in `tests/ui-parity/baselines` (111 Vector files) are regenerated with `--project=prototype --update-snapshots`.
- Drop Vector `REPLACEMENTS` (`e2e/parity.ts`). Add Ennead ones for the false-copy deviations.
- **Reference states:** before load, `page.addInitScript` writes `localStorage['ennead-desk-v2']` with a `v:3` state built from `initial()` and changes for `theme:'dark'`, `env:'live'` (swap `runs/mandates` with `other`, as in `switchEnv` 1045), and `live.armed:true` plus the steps done. Fix time with `page.clock.install(2026-11-20T15:10:00Z)`.
- **App states:** theme through `putPreferences`; book through the env switch click; unlock through API calls with the flag on, against a mocked Alpaca live.
- **Matrix:** 17 routes × {light, dark} × {paper, live-locked, live-unlocked for golive/guard/room} × widths **1440, 1321, 1320, 1181, 1180, 1101, 1100, 761, 760, 421, 420, 390** (both sides of each breakpoint). Screens 1440/1180/1100/760/420 are full-page screenshots; the rest are text-and-layout assertions, to keep the run time down.
- **Dialogs:** candidate, mandate, provider, broker, receipt, flatten, search, more, live review, new run, reset (if kept).
- Masks: equity plot (real history) and the clock chip.

### Unit tests (vitest) per slice
- **S0:** primitives' DOM equals the mock helper output (render both and compare `outerHTML`); theme and is-live toggles; store reads the locked live account.
- **S1:** nav groups/current/badge; palette filter; env switch closes streams; locked banner.
- **S2:** briefing state table (5 states); equity keyboard/pointer (DISPLAY only); watchlist PUT.
- **S3:** chart overlays from snapshot fixtures at bars 10/12/20/23; lanes; feed filter; call card disabled on `gate_message`; live review requires the ack checkbox.
- **S4:** orders columns from server fields; receipt dialog rows; mandate validation messages from the 422.
- **S5:** stage / preset / discard / publish call sequence; reasoning seg from capabilities.
- **S6:** golive stepper states from `GET /v1/live-access` (locked/current/done/edit); the GO LIVE input enables the button; guard buttons call the right endpoints.

### Rust and API tests per backend slice
Listed in §2 and §3. Area words go in module paths (`platform`, `trading`, …). Run as the `desk_api`/`desk_worker` roles. Add `contracts/test-vectors/room.json` and `live-access.json`.

### End-to-end acceptance
- **Paper:** `tests/acceptance`: start run → Review ready → approve → fills 16@50.00, 24@50.05 (dup E2 once) → scale-out 25@50.80 → exit 15@50.60 → receipt equals `fixtures/earnings-session/session.json#expected_receipt` (gross 27.80, fees 0.40, llm 0.84, net 26.40). Assert the new snapshot fields at bars 11/12/13/20/23. A Playwright `03-flow` variant drives the Ennead UI and holds bars with the existing `desk.test_hold` trigger technique.
- **Live, flag on:** wiremock as `api.alpaca.markets` via the test-host override.
  1. Flag off: every live route returns 403 and the worker refuses `alpaca-live`.
  2. Flag on: the five steps, then GO LIVE.
  3. Approve live: the intent gateway is `alpaca_live`, and the order reaches the mock live host, never the paper one.
  4. Revoke: a new entry is refused, while a stop or flatten still routes (per the decision in §3).
  5. Expiry: advance the wall clock past `authority_expires_at` and expect `LIVE_DISABLED`.
  6. A Robinhood live connection makes `live_ready` false.
  7. A paper adapter configured with the live host fails to construct, and vice versa.

---

## 6. Order of work

**Serial (lead):**
1. Contracts: OpenAPI additions (§2), `defs` (`TapeKind`, `RoleIndex` −2, `Authority` label or new `auto`, activity kinds), asyncapi note, `RunSnapshot.live_authority` no longer const, `RoutingSwitch`/`HealthReport` enums, `Preferences.theme`, new test vectors, `make contracts`.
2. Migrations 0009–0012 plus `contracts/db/schema.sql`.
3. `domain`: `GatewayKind::AlpacaLive`, `GateContext.live_ready`.
4. Fixture copy update (the Ennead titles and the T2/plan-v2 story; see CONTRACT ISSUE).
5. `scripts/gen-contract-types.sh` → `src/api/schema.d.ts`.
6. S0 frontend foundation plus the mock registry.
7. `routes/mod.rs` merges for the new routers.

**Fan-out (parallel):**
| Owner | Paths |
|---|---|
| B1 books | `crates/storage/src/runs_read.rs` (env filter only), `services/desk-api/src/routes/{runs_read,sse}.rs`, `tests/acceptance/tests/drills.rs` |
| B2 live access | `crates/storage/src/live_access.rs` (new), `services/desk-api/src/routes/live_access.rs` (new), `crates/storage/tests/live_access_*.rs` |
| B2b live gating | `crates/risk/src/gates.rs`, `crates/storage/src/{admission,decisions,orders,connections,mandates}.rs` call sites, `research.rs:724` (coordinate with B5 on `research.rs`: give B5 only event emission, after B2b) |
| B2c worker / broker | `crates/brokers/src/{alpaca,capabilities}.rs`, `services/account-worker/src/{lib,dispatch,gateway,booking,reconcile}.rs`, `crates/storage/src/booking.rs` (live binding) |
| B3 guards | `crates/storage/src/guards.rs` (new), `routes/trading.rs` additions (or a new `routes/guards.rs`) |
| B4 routing | `crates/storage/src/profiles.rs`, `routes/models.rs` |
| B5 room data | `crates/storage/src/{runs_read.rs` snapshot part, `summary.rs}`, read parts of `orders.rs`; research-worker role mapping. Conflicts with B1/B2b on shared files, so either sequence B5 after B1 and B2b, or split functions into new modules (`runs_room.rs`, `orders_read.rs`). |
| B6 | Done in serial |
| S1–S6 | Frontend, per §4 |
| U (end) | `apps/desk-web/e2e/**`, `playwright.config.ts`, `tests/ui-parity/**` |

---

## 7. Issues and decisions

- `CONTRACT ISSUE: contracts/schemas/defs.v1.json#/$defs/TapeKind: lacks Plan, Dissent, Asked, Answered used by the Ennead transcript (mock 682–702, 712–722).`
- `CONTRACT ISSUE: contracts/schemas/defs.v1.json#/$defs/RoleIndex: minimum -1; the mock's "You" actor is -2 (562, 713).`
- `CONTRACT ISSUE: contracts/schemas/defs.v1.json#/$defs/Authority: auto_paper is labelled "Automatic paper execution"; Ennead uses "Automatic execution" (640) in both books.`
- `CONTRACT ISSUE: contracts/openapi/desk-api.v1.yaml#/components/schemas/ActivityItem/properties/kind and db/migrations/0001_identity.sql activity_kind_check: no 'Live' / 'Live trace' kinds (mock 940, 1101, 1114).`
- `CONTRACT ISSUE: contracts/openapi/desk-api.v1.yaml#/components/schemas/Preferences: additionalProperties false and no theme.`
- `CONTRACT ISSUE: contracts/openapi/desk-api.v1.yaml#/components/schemas/RunSnapshot/properties/live_authority: const false; also RoutingSwitch environment/gateway enums, HealthReport mode/egress consts, and info.description line 20 ("hard-disabled") contradict the gated-live invariant.`
- `CONTRACT ISSUE: fixtures/earnings-session/session.json#expected_tape: titles differ from the Ennead mock ("Entry proposed" vs "Plan v1 proposed", "Gap stress tested" vs "Gap risk challenged", "Scale-out triggered"/"First exit filled"/"Trailing exit triggered" vs "Target 1 reached"/"Target 1 filled"/"Stop triggered"); the mock's Plan v2, "Tight stop challenged", "Momentum fading" and Target 2 at 51.10 have no counterpart (exit_policy has scale_out 50.75 and trailing_exit ≤50.60, no T2). Either the fixture copy changes or the parity text masks these lines.`
- `CONTRACT ISSUE: contracts/openapi/desk-api.v1.yaml#/components/schemas/EquityHistory: no per-point dates or changes; the mock's pinned comparison (598) needs a difference between two arbitrary points, which is client arithmetic. Decide: drop the pin, accept an exact-decimal string subtract helper, or the server returns all pairwise deltas.`
- `CONTRACT ISSUE: contracts/openapi/desk-api.v1.yaml#/components/schemas/Performance/properties/by_strategy: lacks broker fees and model+other columns shown by the mock (750).`
- `CONTRACT ISSUE: crates/storage/src/runs_read.rs:144 filters runs by the API process mode (DESK_MODE), so one UI cannot show both books; asyncapi's no-cross-mode rule must be restated per request environment.`
- `BLOCKER: real-money live routing has no real market-data source or wall-clock run path; every run is a synthetic fixture session (STATUS.md "No real market-data ingest"; research.rs:756–765 confines replays/evaluations to the simulator). Live orders would carry fixture prices to a real mapped symbol. The user must decide what a live run is before B2c ships.`
- `BLOCKER (decision): after revoke/expiry/flag-off with an open live position, should stops/exits/cancel/flatten still route? Recommended yes (entries gated, risk-reducing orders allowed while the flag is on); otherwise failing closed strands an unprotected position.`
- `BLOCKER (decision): automatic guards in the live book — may the user switch off stale-data, uncovered-shares and authority-expiry guards? Allowing it widens live authority; recommended: not switchable in live.`
- Decision: are model profiles shared between books (as in the mock) or per environment (as in the contract: `ProfileId ^(paper|live)\.`, with no live profiles seeded)?
- Decision: "Reset workspace" (palette, settings, 1001–1002) has no safe server equivalent. Recommend dropping or hiding it, as a listed deviation. **Closed (Ennead_8):** the palette is retired; only `settings-reset-workspace` remains.
- Required copy deviations (false under real routing): mock 961, 915, 1098, 759, settings "This browser".
- `index.html` / fonts: the mock loads Google Fonts. The app should self-host Inter and JetBrains Mono, or accept an external request (no `package.json` change proposed).

### Critical files for implementation
- /Users/rushabhpatel/Desktop/projects/ai-trader-harness/docs/design/ennead-reference.html
- /Users/rushabhpatel/Desktop/projects/ai-trader-harness/contracts/openapi/desk-api.v1.yaml
- /Users/rushabhpatel/Desktop/projects/ai-trader-harness/crates/storage/src/runs_read.rs
- /Users/rushabhpatel/Desktop/projects/ai-trader-harness/crates/storage/src/connections.rs (gateway resolution), /Users/rushabhpatel/Desktop/projects/ai-trader-harness/crates/risk/src/gates.rs, /Users/rushabhpatel/Desktop/projects/ai-trader-harness/services/account-worker/src/lib.rs, /Users/rushabhpatel/Desktop/projects/ai-trader-harness/crates/brokers/src/alpaca.rs
- /Users/rushabhpatel/Desktop/projects/ai-trader-harness/apps/desk-web/src/state/store.tsx