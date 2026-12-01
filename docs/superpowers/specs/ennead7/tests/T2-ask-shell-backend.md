# T2 test plan: Ask the desk, shell, plan backend and Target 2 (Ennead_8, revision 2)

Target: `docs/design/ennead-v8-reference.html` (sha256 `41c90a0e…1863`), `ennead8.css` (`81821c66…1959`).
Sources (authoritative order): `03-rulings.md`, revised `A-data-contracts.md` (§4.1 to §5.4, §9), revised `E-ask-shell.md` (§5, §9, §11), `01-v8-addendum.md`, `D-room-views.md` §3.
For Sonnet testers, run after the dev wave. Testers do not fix product code; they file failures. The only file anyone edits is the report.

## 0 Rules and settled questions

- **Settled by the rulings, tests assert these, not alternatives:** the endpoint is `GET /v1/decisions/{id}/plan-options` (`getPlanOptions`), whole 2-D grid, **no clamping**; stale `terms_digest` is **409 `PRECONDITION_FAILED`** with `current`; the `/internal/v1` token gets **401**; Target 2 is real (`final_target`); live negotiation is allowed with every live gate intact. `plan-preview`, `TERMS_CHANGED`, debounce/LRU/stale state are removed: a hit for them in `src/` or `contracts/` is a failure (`grep -rn "plan-preview\|TERMS_CHANGED\|plan:preview" apps contracts crates services`, expect empty).
- Shared machine. **Rust shards are serialized per crate**: one cargo process per crate at a time, one tester per `CARGO_TARGET_DIR`, `cargo check -p <crate> --locked` before `cargo test`. Never `--workspace`, `make dev-db`, `cargo clean`.
- Env: `export PATH="$HOME/.cargo/bin:$PATH" DATABASE_URL=postgres://localhost:5432/desk_dev DESK_FIXTURES_DIR="$PWD/fixtures" DESK_STRATEGIES_DIR="$PWD/strategies" CARGO_BUILD_JOBS=2`, then `CARGO_TARGET_DIR="$PWD/target/t2-<shard>"`. DB tests use `#[sqlx::test(migrator = "storage::MIGRATOR")]` and run as `desk_api`/`desk_worker`, never the superuser. Nothing writes `desk_dev`. Anything listening binds `127.0.0.1:0`.
- desk-api tests are filtered by the area word in the module path (`trading`, `research`, `economics`, `platform`; A names `trading::plan_options`, `research::evidence`, `platform::attention`).
- Exact test names are set by the dev wave. Find them with `cargo test -p <crate> --locked -- --list | grep -i <kw>` and record the name run. Golden values are read from `contracts/test-vectors/*.json`, never re-derived.
- Frozen, never touched: `src/styles/*.css`, `docs/design/*.html`, migrations `0001`-`0008`.
- **Alpaca live has never been exercised against the real service.** Every live-book result is gate-level or simulated; say so in the report.
- Report per CLAUDE.md: commands, pass/fail counts, ignored tests, `BLOCKER:` / `CONTRACT ISSUE:` lines.

## 1 Shards

| Shard | Layer | Serial group | Needs | Est. |
|---|---|---|---|---|
| S1 | vitest: Ask router/answers/invariants/vendor/dialog, shell, studio | web (own process) | none | 4 min |
| S2 | vitest: css/sha pins, v8 jsdom loader, mock grid vs vectors | web | none | 2 min |
| S3 | Playwright shell + Ask + phone | e2e (alone; one stack) | S1, S2 green | 10 min |
| S4 | cargo `domain` + `strategy` + `execution` + `risk` (run as four sequential commands, each its own target dir) | cargo per crate | none | 8 min |
| S5 | cargo `storage` (T1, amendment, RLS, live, evidence, old-manifest replay) | cargo-storage | S4 | 12 min |
| S6 | cargo `desk-api` (routes, 401/403, OpenAPI) | cargo-desk-api | S5 | 8 min |
| S7 | cargo `deskctl` + `acceptance` (replay determinism with override) | cargo-deskctl, cargo-acceptance | S5 | 8 min |
| S8 | pytest research-worker + `make contracts` + type drift | python | none | 3 min |

Parallel groups: {S1, S2}, {S4 then S5 then S6 and S7}, {S8}. S3 last. Two testers never share a target dir; S5 and S6 never build at once if the lead says the tree is shared.

## 2 Shell and stylesheet (S2, S1, S3)

S2: `cd apps/desk-web && pnpm exec vitest run src/__tests__/ennead8-css.test.ts src/__tests__/ennead-ref.test.ts src/__tests__/ennead-css.test.ts` (use `ls src/__tests__ | grep ennead` for the actual new filename).
S1: `pnpm exec vitest run src/__tests__/shell src/__tests__/agents`.

| id | Case | Expected |
|---|---|---|
| SH-01 | `ennead8.css` equals the `<style>` block of the v8 HTML | pass |
| SH-02 | `shasum -a 256` of the v8 HTML and `ennead8.css` equal the pins above | match |
| SH-03 | No `src/**` file (outside `__tests__`) imports `ennead.css`, `ennead7.css`, `vector.css`; `main.tsx` imports `./styles/ennead8.css` once | grep empty |
| SH-04 | Old pins intact: `ennead-css.test.ts` green; `git diff --stat -- src/styles docs/design` shows no change to old files | empty diff |
| SH-05 | Shared v8 loader `ennead-ref.ts` loads v8, has `matchMedia`/`scrollIntoView` stubs; render test finds `aria-label="Account at a glance"` | pass |
| SH-06 | mbrand: `<a class="mbrand" id="mbrand" href="#desk" aria-label="Ennead home">` is the first child of `header.top`, exactly one, contains `.mark` and `<b>Ennead</b>`, filled by `syncChrome` on every route | pass |
| SH-07 | Hidden attn chip: class is exactly `chip attn hide-sm`, `href="#room"`, text `N decisions waiting` | pass; hidden at 390px, visible at 1280px (SH-E1/E2) |
| SH-08 | FAB DOM: `<button class="fab" data-do="search" aria-label="Ask the desk">`, one instance, after `nav.bottomnav`, outside `.shell`, chat-bubble path `M4 5h16v11H10l-5 4v-4H4z …`, `<span class="lbl">Ask the desk</span>` | pass |
| SH-09 | `.cmd` text is `Ask the deskCtrl K`; palette strings (`Jump to`, `nothingMatches`) gone from non-test `src/` | grep empty |
| SH-10 | **studiogrid:** the Studio grid is `<div class="grid2 studiogrid" style="grid-template-columns:minmax(220px,.7fr) minmax(0,1.9fr)">`. The class lives in `src/screens/agents/**` or `screens/studio.tsx` (rulings §10); only that class changed (`git diff` of that file is one class) | pass |
| SH-11 | The 12 baseline failures in `agents/studio.test.tsx` and `agents/states.test.tsx` are green (cleared by SH-10); any other agents/book/admin test red is an ESCALATE | 0 red |
| SH-12 | Deviation rows: `shell-ask-intro`, `-plan-bound`, `-gap-label` (or removed if A's `gap_offset` is used, see AK-10), `-pause-only`, `-read-failed`, `-symbol`, `-market-news` present; `shell-palette-reset-workspace` deleted; `node tests/ui-parity/gen-deviations.mjs` then `git diff --exit-code tests/ui-parity/DEVIATIONS.md` clean, header names v8 | pass |

## 3 Ask the desk

### 3.1 Router and answers (S1)

Command: `pnpm exec vitest run src/__tests__/shell/ask-router.test.ts src/__tests__/shell/ask-answer.test.tsx`. Router cases assert `routeAsk(q, ctx).kind` and params. Answer cases compare the rendered `.aska` with v8's `#askThread` (`ennead()`, `act('search')`, submit) using mock-server fixture values typed from A's generated types.

| id | Question | Expected |
|---|---|---|
| AK-01 | `Move the stop to 49.60` (chip 8), pending, N on grid | planEdit stop, price string `"49.60"`; reads `getPlanOptions` (grid lookup, **no preview request**); rows `Planned loss` (with `was −crew`), `Gap scenario`, `Reward if both targets fill` from the point; issues in red/amber or `No agent objects to this change.`; actions `Apply to the proposal`, `Open the chart` |
| AK-02 | `move the target to 51.00` with `bounds.target2` set (T2 is real) | planEdit t2 on the T2 axis; `final target at <b>…</b>`; rows use the point's `reward_target2` and `reward_total`; `TARGET2_BELOW_MODEL` / `TARGET2_BEYOND_MODEL` advisories appear as issues |
| AK-03 | target request with `bounds.target2 == null` (Range breakout, Trend following) | `This plan has no second target.` and no Apply |
| AK-04 | Stop below `bounds.stop.min` and above `max` | text `{N} is outside the range this plan allows, {min} to {max}.`, then the nearest bound **labelled** (`lowest`/`highest allowed level`). The price in the Apply arg is the bound string. Never a silent clamp |
| AK-05 | Off-grid price (49.62) | `…is not a step on this plan's 0.05 grid.`, then the nearest level labelled; arg is the grid string |
| AK-06 | `editable:false` | `not_editable_reason` text, no Apply; no decision: `The plan can only be changed by you while a proposal is waiting. {id} is {status}.` |
| AK-07 | Grid point carries a blocking issue (stop 49.45) | red issue paragraph; Apply still sets only the draft (approve is refused later by T1) |
| AK-08 | `Why did you skip VLTA?` (chip 4) and `why skip ORLN` | skip, not strategy; run-symbol candidate falls through to strategy; action `Inspect {sym}` |
| AK-09 | `Show me the news behind this` (chip 2) | news from `getRunEvidence` (`section=why`, `independent_events`); fixture intro keeps mock copy `…issuer release, seen three times:`; per card `{title}` and `{source_label} · {verification suffix} · {seen} ET`; none: `No news has been recorded for this run yet.` |
| AK-10 | `What is my worst case right now?` (chip 3) | held: from `risk_now` (`protective_stop`, `loss_at_stop`, `loss_at_gap`); the gap row uses `risk_now.gap_offset` ("0.60") so it can say the mock's `gaps 60 cents through it` with no browser subtraction; if the dev wave kept `If price gaps to {gap_price}`, `shell-ask-gap-label` must still exist (SH-12). Pending: `crew`/draft + `review.cash_reservation`. Flat: `Nothing is at risk…`. Tester records which wording shipped |
| AK-11 | `risk`, `models`, `perf`, `live`, `li`, `price 9` | worst beats screens; cost beats `Model routing`; `perf` gives `Here you go:` + `Performance` link; `live` gives `Live access` link; `li` and `price 9` give help |
| AK-12 | `What needs me?` (chip 1) | from `getAttention` via B's `toDeskItems`/`deskQueueTitles`, same titles as the Desk. Counts 0/1/2 give `Nothing needs you right now.` / `1 thing needs you:` / `2 things need you:`. Items `entries_paused`, `mandate_paused`, `models_staged`, `unprotected` each render their title |
| AK-13 | `How much have the models cost?` (chip 7) | `spend.settled`, `est_cost_per_run`, top 3 `role_states[].cost` sorted by Decimal compare; link `Model routing` |
| AK-14 | `What did the Challenger say?` (chip 6) | first `dissents` record with `on_plan` equal to the current version; `See it on the team map` |
| AK-15 | `Why this strategy?` (chip 5) | `proposal_extras.chosen` / `.runner_up` (name and bp as server strings); runner-up null handled |
| AK-16 | `how am i doing`, `flatten`, `sell everything`, `pause`, `stop trading` | pnl rows; flatten held/none texts; pause text and `Pause all entries`; `stop trading` is pause, not planEdit |
| AK-17 | `approve it`, `should I approve`, `decline`, `buy now`, `send it` | refuse: `I cannot approve or decline for you. That decision is always yours.`; pending adds only `Open the decision`; otherwise no `.formactions` |
| AK-18 | `hello there` | help copy, no actions |
| AK-19 | **Vendor wording (rulings §5), `ask-vendor-wording.test.tsx`:** Market-run fixture (`run_source: market`, News cards `vendor_reported`), ask every chip plus news/strategy/challenger/worst/help/needs | no answer text matches `/issuer/i` or `/confirmed/i`; news intro is `The trade rests on {n} vendor-reported news item(s):`; source line suffix `vendor-reported`. Fixture run still shows the mock `issuer release` copy and `synthetic feed` |
| AK-20 | Read failure | role 0 bubble with `copy.common.*`, no actions, no `$0.00` (`shell-ask-read-failed`) |
| AK-21 | Price stays the matched substring (`49.6` stays `"49.6"`); nearest-level index computed by C's `ticks.ts` Decimal helper | pass |

### 3.2 Entry points and dialog (S1 `ask-dialog.test.tsx`, S3)

| id | Case | Expected |
|---|---|---|
| AE-01 | `.cmd` click at 1280x800 | dialog `Ask the desk` opens, `#askInput` focused, intro and 8 chips in order |
| AE-02 | Ctrl+K and Meta+K, from every route | opens; a second press while open does nothing |
| AE-03 | **Phone 390x844:** `.cmd` hidden, `.fab` visible as a 52px icon circle above the bottom nav, no `.lbl` shown. Click the FAB | dialog opens. The FAB is the only phone entry point |
| AE-04 | Desktop: `.fab` visible as labelled pill | opens the same dialog |
| AE-05 | Escape/close | focus returns to the opener: `.cmd`, or the FAB when it was the opener |
| AE-06 | Chip click | appends `.askq` then `.aska`; React never replaces the thread; input keeps focus; scroll to bottom |
| AE-07 | `#askThread` has `aria-live="polite"`; `#askInput` has an `.sr` label and no `type` attribute | pass |
| AE-08 | Empty submit | nothing |
| AE-09 | 14 questions | log holds 12; survives close/reopen and route change; cleared on sign-out |
| AE-10 | Two quick questions | answered in order |
| AE-11 | `perf` then the `Performance` link | `#performance`, dialog closed |
| AE-12 | Live book, flag off | Ask opens and answers; no unlock affordance; only route to Live access is the screen-name link |
| AE-13 | Focus trap, Tab cycles inside | pass (`40-a11y`) |

### 3.3 Never approves or declines (S1 `ask-invariants.test.ts`, S3)

| id | Case | Expected |
|---|---|---|
| AI-01 | 200 seeded random questions plus every chip: every action `do` is in `{askApply, openRun, candidate, askEvidence, askTeam, flatten, guardPause, link}` | pass |
| AI-02 | No `data-do` in the Ask DOM matches `/approve\|decline\|unlock\|golive/` | pass |
| AI-03 | Spy on the API client over all chips and AK-17 inputs: `approveDecision`, `declineDecision`, `executeFlatten`, live-unlock calls | 0 calls; `actions.ts` imports none of them |
| AI-04 | `Apply to the proposal`: `applyPlanEdit(runId, kind, price)` with `kind` `'stop'` or `'t2'` and a **string** price; **no `fetch` at all** (spy); sets only C's draft store (sessionStorage key `(decision_id, proposal_digest)`); closes dialog, lands on `#room` live view, toast `Applied to the proposal. Review it before you approve.` | pass |
| AI-05 | After AI-04 the Room, Desk and Ask all read the same draft | pass |
| AI-06 | `Pause all entries` only pauses (spy `setEntriesPaused(true,…)`), even when already paused | pass |
| AI-07 | `Review flatten` opens the review and sends nothing | 0 writes |
| AI-08 | No `parseFloat`/`Number(`/unary `+` on money in `shell/ask/**`; router imports nothing from `api/`; `pnpm exec vitest run src/__tests__/data/no-floats.test.ts` | green |
| AI-09 | Playwright: type `approve it`; no control whose name matches `/approve\|decline/i` other than `Open the decision` | pass |

### 3.4 Playwright (S3)

Preflight: `bash tests/ui-parity/stack.sh` (header documents it). Run from `apps/desk-web`: `pnpm exec playwright test e2e/30-flows.spec.ts -g shell`, `e2e/40-a11y.spec.ts -g Ask`, `e2e/20-structure.spec.ts`, `e2e/10-normalizer.spec.ts`. Each runs on `ref` and `app`; any difference not in `e2e/deviations.ts` fails.

| id | Case | Expected |
|---|---|---|
| SH-E1 | 390x844 on `#desk`, `#room`, `#studio`: `#mbrand` visible, `.fab` visible, `.cmd` hidden, `.chip.attn` hidden, `main` bottom padding 96px | pass |
| SH-E2 | 1280x800: `#mbrand` hidden, `.cmd` and attn chip visible | pass |
| SH-E3 | Studio at 390px: `.studiogrid` is one column; at 1280 two columns | pass |
| SH-E4 | `[shell] Ctrl/Cmd+K opens Ask, a chip answers, a screen name navigates`; FAB variant at 390px | pass |
| SH-E5 | `[shell] Ask never offers approve or decline` | pass |
| SH-E6 | A11y: dialog `Ask the desk` traps focus; Escape returns focus to `.cmd` (desktop) / FAB (phone) | pass |

## 4 Backend

### 4.1 Final target and exit precedence (S4: `domain`, `strategy`, `execution`)

Commands (separate targets, serial): `CARGO_TARGET_DIR=$PWD/target/t2-domain cargo check -p domain --locked && cargo test -p domain --locked`; same for `strategy` (`t2-strategy`), `execution` (`t2-exec`).

| id | Case | Expected |
|---|---|---|
| T2-01 | **Exit precedence, `execution::exits::next_exit`, reading `contracts/test-vectors/exit-rules.json`:** close 50.76 gives ScaleOut 25; close 51.12 (scale-out done) gives FinalTarget 15 (all of `open`); close 51.20 with scale-out pending gives ScaleOut only, the next close 51.15 gives FinalTarget (never merged); scale-out then 50.58 gives Trailing; bar 23 gives TimeStop; `@3` policy (no T2) gives exactly today's sequence | pass |
| T2-02 | Precedence order unit cases: ScaleOut beats FinalTarget on the same bar; FinalTarget beats Trailing/TimeStop when both match; Trailing beats TimeStop; ScaleOut sells `min(scale_qty, open)`; exactly one rule per bar; Market-only `SessionClose`/`StopBreached` stay above `next_exit` (`cargo test -p storage --locked positions`) | pass |
| T2-03 | `plan::check_revision` refuses `FinalTargetShape` (adds or removes `final_target`) and `TargetBelowScaleOut` (`t2 <= t1`); two-decimals check includes T2; moving T2 up or down is allowed | pass |
| T2-04 | `strategy::manifest` validation: `stop < trailing < scale_out < final_target`; two dp; `scale_out.quantity < quantity` else 422 `A final target needs shares left after the scale-out.`; relative form `trigger_offset_bp` | pass |
| T2-05 | `exit_resolve`: offset `213.87` bp at anchor 50.03 resolves to `51.10` | pass |
| T2-06 | Manifests: `strategies/event-continuation-5/manifest.json` and `strategies/market/event-continuation-6/manifest.json` exist, `content_digest` verifies, `@3` and market `@4` byte-unchanged (`git diff --stat strategies`) | pass |
| T2-07 | `domain::policy`: `STRATEGIES` maps "Event continuation" to `@5`, `MARKET_STRATEGIES` to `@6`; `LEGACY_IDS` keeps `strategy_label_for_id` and `market_strategies_for` working for `@3`/market `@4` | pass |
| T2-08 | **Old-manifest byte identity (digest):** canonical-digest vector: a `@3` proposal (no `final_target`) serializes without the key and its digest equals the pre-change value in the vector (`skip_serializing_if = Option::is_none`); `serde_json` has no `preserve_order` | pass |
| T2-09 | Other strategies (Range breakout, Trend following) have no `final_target`: `bounds.target2` is null | pass |

### 4.2 Negotiation grid and golden vectors (S4 `risk`, S5, S6)

S4: `CARGO_TARGET_DIR=$PWD/target/t2-risk cargo check -p risk --locked && cargo test -p risk --locked negotiate`. S5: `cargo test -p storage --locked plan_options`. S6: `cargo test -p desk-api --locked trading`.

| id | Case | Expected |
|---|---|---|
| PV-01 | **Golden `plan-negotiation.json`:** `bounds.stop {49.35, 49.95, 0.05}`, `bounds.target2` set for `@5`; the grid is 13 stops x 8 targets = 104 points ordered stop ascending then T2 ascending; per-point planned_loss, stress_exit_price, stress_loss, reward_target1/rest/target2/total, risk_reward, issue codes, `terms_digest`. Crew point: reward_target2 `16.05`, reward_total `34.05`, `1.4 to 1` | pass |
| PV-02 | Money is Decimal strings (`^-?(0\|[1-9][0-9]{0,15})\.[0-9]{2}$`); raw JSON walk finds no number-typed money | pass |
| PV-03 | Bounds and step come from the server; `grep -rn "49.35\|49.95\|51.25" apps/desk-web/src` outside `mocks` and `__tests__` is empty; the mock grid equals the vector (`pnpm exec vitest run src/__tests__/mocks/plan.test.ts`) | pass |
| PV-04 | Advisories `TARGET2_BELOW_MODEL` / `TARGET2_BEYOND_MODEL` emitted at the vector's levels; deterministic rule output, not model text; planned-loss and range blockers per vector (e.g. stop 49.45 `PLANNED_LOSS_OVER_LIMIT`) | pass |
| PV-05 | `negotiate::point` with an off-grid stop or T2, `stop >= limit`, or T2 with `bounds.target2 == null`: error, **never** a clamped point | pass |
| PV-06 | `GET plan-options` is read-only: row counts of `decision_amendment`, trace, reservation unchanged over 20 calls; no idempotency key | equal |
| PV-07 | `editable:false` + `not_editable_reason` for `mandate_authorized`, non-pending or run-clock-expired decisions; `410 EXPIRED` / `409 REQUOTE_REQUIRED` as for approve | pass |
| PV-08 | RLS: plan-options for tenant B's decision as `desk_api` gives 404 | pass |
| PV-09 | Grid freshness (vitest): refetched on run SSE event, mandate revision change and after 409; `pnpm exec vitest run src/__tests__/api/planOptions.test.ts` | pass |
| PV-10 | `evaluate_gates` vectors (`numeric.json#gates`) unchanged | pass |

### 4.3 Approve with `plan_override`, zero amendments on every refusal (S5, S6)

S5: `CARGO_TARGET_DIR=$PWD/target/t2-storage cargo test -p storage --locked --test admission_trading --test live_access_admission --test guards_t1` plus the new amendment test file (list first). S6: `cargo test -p desk-api --locked trading`.

Every refusal case asserts, as `desk_api` after the call, `SELECT count(*) FROM desk.decision_amendment` = 0 **and** reservation, order and `approval.granted` event counts unchanged (T1 inserts the amendment only immediately before `reserve_entry`, after all gates).

| id | Case | Expected |
|---|---|---|
| AP-01 | Valid override (stop 49.60, T2 51.00): 200; exactly one amendment row; original `d.digest` bound; `expires_at` unchanged; `approval.granted` carries `amendment` | pass |
| AP-02 | Blocking issue (stop 49.45): 422 `POLICY_REJECTED` `LOSS_LIMIT`, `violations[].text` per issue | **0 amendment rows** |
| AP-03 | Stale `terms_digest` (older point, tampered, or point blocked by a newer account fact): **409 `PRECONDITION_FAILED`**, `current` = fresh `PlanPoint` | 0 rows |
| AP-04 | Off-grid or out-of-bounds stop or T2: 422 `VALIDATION`, `violations[].field` = `plan_override.stop_trigger` or `plan_override.target2`; `target2` non-null when `bounds.target2 == null` | 0 rows |
| AP-05 | `mandate_authorized` plus override: 422 VALIDATION | 0 rows |
| AP-06 | Expired decision (run clock) plus override: 410 `EXPIRED`; expiry is checked first. Intent expiry stays wall clock | 0 rows |
| AP-07 | Mandate revision changed: 409 `REQUOTE_REQUIRED` precedes the digest check | 0 rows |
| AP-08 | Live account, flag off, valid override: `LIVE_DISABLED` | 0 rows |
| AP-09 | Market run with `QUOTE_STALE` plus override | 0 rows |
| AP-10 | Any later gate refusal (`gate_live`, native-protection, `check_live_account`, cash/exposure) plus override | 0 rows |
| AP-11 | Forced `Err` after the insert point (fault injection if the wave provides one, else read the `with_retry` rollback test) | 0 rows |
| AP-12 | Override equal to the crew point behaves as no override | 0 rows, normal 200 |
| AP-13 | Idempotency: same key with a different override (or vs none) gives 409 `IDEMPOTENCY_CONFLICT`; same key and override replays; client key shape `approve:{terms_digest ?? 'crew'}` | pass |
| AP-14 | Accepted amended run: episode `exit_policy` carries the amended stop and T2 (`negotiate::effective_policy`); broker protective stop equals the amended stop; `effective_terms` readers (`positions`, `dispatch`, `settlement`, `runs_room`, review DTO) all see amended levels; `Decision.effective`/`decision.plan_override` populated | pass |
| AP-15 | Paper fill books exactly once (`journal_transaction.source_key UNIQUE`); postings balance per currency | pass |
| AP-16 | Principal without `trade:approve`: 403 | pass |
| AP-17 | Synthetic-close supervisor test: T2 hit sells 15, books once, closes the episode; the protective stop still covers the remainder before T2 | pass |

### 4.4 Agents and the research worker cannot call it (S6, S8)

| id | Case | Expected |
|---|---|---|
| AG-01 | `/internal/v1` service token against `GET plan-options`, `POST approve`, `GET /v1/runs/{id}/evidence`, `GET /v1/accounts/{id}/attention`: **401** each (not a `Principal`). Command `cargo test -p desk-api --locked trading platform research`. A 2xx or a 403 where 401 is specified is a failure | 401 |
| AG-02 | `/internal/v1/**` in OpenAPI has no path with `approve`, `override`, `plan-options`, `unlock` | none |
| AG-03 | `cd services/research-worker && uv run --frozen pytest -k "no_public_api"`: no `/v1/` path built in `api_client.py` (only `/internal/v1` and provider `/v1/messages`, `/v1/models`) | pass |
| AG-04 | `grep -rn "admission::" services/account-worker/src` empty; the auto path never carries `plan_override` | empty |
| AG-05 | Storage refuses an override when `PrincipalCtx.user` is `None` | error, 0 rows |
| AG-06 | Python: two-target plan, `exit_policy()` mapping and revision refusals (`uv run --frozen pytest`); `ruff check .` and `mypy src` clean | green |

### 4.5 RLS (S5, as `desk_api`)

| id | Case | Expected |
|---|---|---|
| RL-01 | Tenant B selects tenant A's `decision_amendment`: 0 rows; inserting with A's `tenant_id` fails | pass |
| RL-02 | `desk_research` has no SELECT on `decision_amendment` | permission denied |
| RL-03 | `getRunEvidence` and `getAttention` as tenant B for A's ids: 404 or empty | pass |
| RL-04 | `decision_amendment` append-only (UPDATE/DELETE refused) | pass |
| RL-05 | Only migration is `0023_decision_amendment.sql` (Target 2 needs none); RLS enabled, grants for `desk_api`/`desk_worker`; `git diff --stat db/migrations/000[1-8]*` empty | pass |

### 4.6 Replay determinism and old-manifest replay (S5, S7)

S5: `cargo test -p storage --locked replay`. S7: `CARGO_TARGET_DIR=$PWD/target/t2-deskctl cargo test -p deskctl --locked` then `CARGO_TARGET_DIR=$PWD/target/t2-acc cargo test -p acceptance --locked --test journeys replay`. The end-to-end `deskctl replay --approve-stop 49.60 --approve-target2 51.00` needs a server: the lead runs it; testers only confirm the test exists and compiles.

| id | Case | Expected |
|---|---|---|
| RD-01 | Existing `replay_determinism`: two seed-42 replays give identical economic events | pass (regression) |
| RD-02 | Storage harness: earnings-session twice at seed 42, each approved through `admission::accept_acknowledged` with the same override (49.60 / 51.00); `deskctl::api::economic_digest` identical, including the amendment and trace payload digests | equal |
| RD-03 | The override run differs from the no-override run only in stop, T2 and dependent amounts; reservation and quantity equal | pass |
| RD-04 | **Old manifest replay byte-identical:** a run pinned to `event-continuation@3` reproduces the pre-change economic digest and receipt byte for byte (golden in the vectors); session digests change only as A documents | pass |
| RD-05 | `@5` run without T2 hit has a receipt identical to `@3` (closes after bar 19 never reach 51.10); earnings-session golden `receipt`, fills and economic events unchanged except `strategy_version`/`proposal_digest` | pass |
| RD-06 | `deskctl` flags `--approve-stop` / `--approve-target2` parse; a missing grid point is an error (no clamping); idempotency key `replay:{seed}:{terms_digest}`; replay without the flags keeps `auto_paper` | pass |
| RD-07 | Purity: `grep -rn "Utc::now\|SystemTime" crates/risk crates/domain crates/execution` empty; `negotiate` takes time as a parameter. If any replay cannot carry a human answer, the tester reports it plainly (rulings §6.2) | pass |

### 4.7 Live negotiation with gates intact (S5, S6)

`cargo test -p storage --locked --test live_access --test live_access_admission --test guards_t1`; `cargo test -p desk-api --locked platform trading`. Flag set per test process only. Simulated gateway; never the real Alpaca.

| id | Case | Expected |
|---|---|---|
| LV-01 | Live book, flag off or `disabled`: plan-options readable (negotiation allowed in principle), approve with override gives `LIVE_DISABLED`, 0 amendment rows | pass |
| LV-02 | Flag on, each of (b) steps incomplete, (c) authority expired/revoked, (d) connection not Alpaca live, missing or unreadable row: `LIVE_DISABLED`, 0 rows (four sub-cases) | pass |
| LV-03 | Flag on and every condition met, override within live limits: approve succeeds; amendment row inserted after `gate_live`/`check_live_account`; dispatched stop equals the amended stop. Report as simulated | pass |
| LV-04 | Same, override loss over **live** limits: 422 `POLICY_REJECTED`, 0 rows (T1 re-validates against live limits) | pass |
| LV-05 | Live-book Desk approve opens the same live review dialog showing the server's post-override values (C's `ReviewDialog`; vitest `__tests__/room`) | pass |
| LV-06 | Robinhood live still refused; API 403 on live write without the flag; worker allowlist (`cargo test -p account-worker --locked live`) | pass |
| LV-07 | Agents/research worker cannot unlock live, change live limits or widen authority (AG-02) | none found |
| LV-08 | Ask in a locked live book: apply sets only the draft; pause and flatten reach the server, which returns `LIVE_DISABLED` as the toast; no unlock call (AI-03) | pass |

### 4.8 Evidence provenance, rationale and risk fields (S5, S6, S1, S3)

S5: `cargo test -p storage --locked --test market_runs --test market_run_start --test room run_evidence`. S6: `cargo test -p desk-api --locked research`. S1: `pnpm exec vitest run src/__tests__/mocks/evidence.test.ts src/__tests__/room`.

| id | Case | Expected |
|---|---|---|
| EV-01 | Market run: News cards `verification: vendor_reported`; `body` empty; `source_label` is the source name only (no server `· synthetic fixture` / `vendor-reported, not confirmed` suffix) | pass |
| EV-02 | Market `RunEvidence` JSON has no `issuer`, `confirmed`, `Primary source`, `Issuer newsroom` (`make contracts`, `tests/contract/`) | none |
| EV-03 | UI map (closed, D's helper): `synthetic_issuer_release`/`syndication`/`commentary` give `synthetic feed`; `vendor_reported` gives `vendor-reported`; `computed` gives `desk calculation`; `broker` gives `broker report`; `ledger` gives `ledger`; `snapshot` gives `snapshot`; unknown gives `unverified` | pass |
| EV-04 | Evidence header has no ` of M` for any run (`room-evidence-total` deviation row exists); rows link by `EvidenceCard.event_seq`; stable `number`; `event_seqs[]` present | pass |
| EV-05 | Fixture run: pinned-only (`E-14@2` absent at every bar); `independent_events` = 1; three E-14 copies from the `evidence.verified` bar; E-90 `untrusted` and rendered as plain text; fixture shows `synthetic feed` in paper and live book | pass |
| EV-06 | `rationale_seqs`: fixture lists research events of roles 1-4 up to the proposal; Market lists the News analyst event and `strategy.selected`; Desk uses it (no title-match fallback) | pass |
| EV-07 | `risk_now.gap_offset` is `"0.60"` (Decimal string, signed losses); `thoughts`/`handoffs` accept roles -1 and -2; abstained-lane cuts per A §5.5 (`cargo test -p storage --locked runs_room`) | pass |
| EV-08 | `plan`/`plan_by_bar` include `target2 {51.10, 15, "16.05", from_bar 10}` in revisions 1 and 2, with the revision text `…Sell 25 at $50.75 and the rest at $51.10…` (`room.json` vector) | pass |
| EV-09 | Playwright: open a Market run, Evidence view: every `.evsrc` ends `vendor-reported`; none says `synthetic feed`, `issuer` or `confirmed` | pass |

## 5 Contract, drift, Python (S8)

- `make contracts`: 0 errors; new schemas and `x-owner: ennead8-A` operations validate; `@5` manifest digest verifies; a `@3` proposal's canonical digest unchanged.
- `scripts/gen-contract-types.sh` then `git diff --exit-code apps/desk-web/src/api/schema.d.ts`: no drift.
- OpenAPI conformance: `python tests/contract/openapi_conformance.py` (or the wave's pytest entry); `additionalProperties:false` still holds on `ApproveRequest`.
- `cd services/research-worker && uv run --frozen pytest && uv run --frozen ruff check . && uv run --frozen mypy src`.
- `cd apps/desk-web && pnpm typecheck && pnpm test` (full web run only when no other web shard is running).

## 6 Exit criteria

All cases pass, or are recorded with `BLOCKER:` plus the failing command and output tail. The report must state: the exact test names run per shard; whether AK-10 shipped the `gap_offset` wording or the `gap_price` wording; confirmation that every refusal path in AP-02 to AP-11 left zero amendment rows; and that Alpaca live was not exercised against the real service.
