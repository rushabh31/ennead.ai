# Ennead_8 design review: rulings (lead + Fable, 2026-12-01)

Fable reviewed 00, 01, A, B, C, D and E.
- **Approved:** A (with the amendments in §6), the v8 addendum, and B, D and E once remapped to A.
- **Not approved:** C. Rewrite §5–7, §9 and §11 onto A.
- **No development until the revised sections are re-reviewed.** The lead may do the serial cutover (§8) now.

**Rule: A wins on data.** Where a UI doc named a field or endpoint differently, use A's name and shape.

## 1 Plan negotiation
- `GET /v1/decisions/{id}/plan-options` (`getPlanOptions`) replaces C's `plan-preview` and E's `plan:preview`. It returns the whole grid; a drag or arrow key snaps to a grid index and reads that `PlanPoint`.
- **Removed from C:** debounce, abort, LRU cache, rate cap, the stale state and `aria-busy`, `substitute()`, `review.negotiation`, `standing_issue`, `TERMS_CHANGED`.
- **Crew terms:** `PlanOptions.crew`.
- **The standing Challenger line:** the existing `RunSnapshot.dissents`.
- **Approve** sends `plan_override {stop_trigger, terms_digest}`.
- **Rejections:**
  - 409 `PRECONDITION_FAILED` with `current`: show the fresh point, the user approves again.
  - 422 `POLICY_REJECTED` (`LOSS_LIMIT`): show the violation texts.
  - 422 `VALIDATION`: off the grid.
  - The existing 409 `REQUOTE_REQUIRED` / 410 `EXPIRED` paths are unchanged.
- **Grid freshness:** refetch the grid on any run SSE event, on a mandate revision change and after a 409.
- **Idempotency** key: `approve:{terms_digest ?? 'crew'}`.
- **Ask planEdit** reads the grid. If N is out of bounds it says so and shows the nearest bound, labelled as the bound. It never clamps silently. Apply sets C's draft store only.
- **Draft store** (owned by C): keyed by `(decision_id, proposal_digest)`, kept in sessionStorage, shared by the Room, the Desk and Ask.
- **Vote colouring** follows the mock: issues recolour their domain role's glyph. This is a UI overlay only; `RunSnapshot.votes` is never changed.
- **Target 2:** see §7 (user decision).

## 2 Evidence
- A's `GET /v1/runs/{id}/evidence` (`getRunEvidence`) and `EvidenceCard` replace `snapshot.evidence`, `TranscriptRow.evidence_ids` and `evidence_expected`. Rows link to cards by `EvidenceCard.event_seq`.
- **Evidence header:** drop " of M" for all runs. Add the deviation row `room-evidence-total`.
- **Source line:** the UI composes the suffix from A's `verification` enum through one closed map:
  - `synthetic_issuer_release`, `syndication`, `commentary` (fixture) → `synthetic feed`
  - `vendor_reported` → `vendor-reported`
  - `computed` → `desk calculation`
  - `broker` → `broker report`
  - `ledger` → `ledger`
  - `snapshot` → `snapshot`
  - unknown → `unverified`
- **Server labels:** A changes `source_label` to carry only the source name (publisher or vendor). The server-side "· synthetic fixture" and "· vendor-reported, not confirmed by the issuer" suffix templates are dropped. A keeps the contract rule that Market News cards are `vendor_reported`.
- **`untrusted`** content is rendered as plain text only.

## 3 Desk and attention
- `getAttention` is the single source for B's queue and for E's "What needs me".
- B keeps its all-clear guard: every source must have loaded, and the counts must agree with `summary.pending_approvals` / `partial_fill_unprotected`.
- A adds `RunSnapshot.rationale_seqs: int[]` (the events behind the proposal, in order; Market runs fill it from the News analyst event and the strategy selection). B's title-match fallback is not allowed.

## 4 Seams (canonical names)
- **`Chart` (C):** prop `staticMode?: boolean`, and `onCandle` becomes optional.
- **D owns** `EvCard`, `EvidenceBehind`, `ThoughtRow` and `ThinkCard` (`room/views/`). C imports them and deletes its planned `ThinkCard.tsx`.
- **C exports** `CallCard`, `useCallCard(runId)` and `DeskCallCard({runId})` from `room/CallCard.tsx`, per B §4.1. A Desk approve in the live book must open the same live review dialog.
- **C exports** `useNegotiation(runId)` and `applyPlanEdit(runId, stop)` for E.
- **`room/uiState.ts` (C)** gains `roomView` and exports `setRoomView`, plus `selectRunId(runs, ui)` for E and B.
- **B exports** `deskQueueTitles` from `screens/desk/queue.ts`.
- **One shared v8 jsdom loader:** `__tests__/ennead-ref.ts` is repointed at v8 by the lead, with `matchMedia` and `scrollIntoView` stubs. B, C and D drop their local loaders.
- **`prototype.ts`** stays untouched (E's recommendation, accepted).

## 5 Vendor wording
- E's news intro needs a Market branch. No UI-composed string may say "issuer" or "confirmed" about vendor news.
- Fixture runs keep the mock copy.
- D's no-"issuer"/"confirmed" test is extended to Ask answers and the Desk.

## 6 Amendments to A
1. **Amendment insert point.** Verify in the code whether `accept_in_tx` can commit when a later gate (`gate_live`, `check_live_account`) refuses. Compute effective terms in memory first, and insert `decision_amendment` only on the accept path. Test: override plus `LIVE_DISABLED` leaves zero amendment rows.
2. **Replay determinism with an override.** Add a test: two seed-42 replays with the same human override give identical economic events. If the replay can't carry a human answer, say so plainly in the report.
3. **`RunSnapshot.rationale_seqs`** (see §3).
4. **Roles −1 and −2.** `Handoff.from`, `Handoff.to` and `Thought.role` allow RoleIndex −1 (gateway) and −2 (you).
5. **`source_label`** carries the source name only (see §2).

## 7 User decisions (answered 2026-12-01)
- **Target 2: build a real second target.**
  - A adds a final-target exit to the exit policy: `strategy-manifest.v1.json`, `proposal.v1.json` (digest-bound), the strategy that builds proposals, the `crates/execution` supervisor (scale-out at T1, then sell the rest at T2, while the trailing/raised stop still protects the rest), the golden test vectors (`contracts/test-vectors/*`), fixtures, replay determinism and the room projection (`plan.levels[target2]`).
  - `bounds.target2` becomes non-null for strategies that have one. The T2 handle is negotiable like the stop.
  - The `TARGET2_BELOW_MODEL` / `TARGET2_BEYOND_MODEL` advisories are emitted.
  - `reward_target2` and `reward_total` follow from the real target.
  - The mock's fake target2 in `mocks/handlers/room.ts` is replaced by the real server shape.
  - Migration and replay rules are unchanged: a new strategy manifest version, so old runs replay as before. Two seed-42 replays must stay identical.
- **Live book: stop and target negotiation are allowed, the same as Paper.** Every live gate still applies, and T1 re-validates against the live limits. This does not widen the gate: a–d still decide whether any live order can be sent. Alpaca live has never been exercised against the real service.

## 8 Cleared now (lead, serial)
- E §7 cutover with v8 names (`ennead8.css`, v8 sha pins, `main.tsx` import, harness and e2e `REFERENCE_HTML`).
- Shared v8 loader.
- CLAUDE.md UI section update.
- Red baseline run.

## 9 Dev-wave shape
1. **Serial seam-stub step:**
   - API types regenerated from A's contracts.
   - `roomView` / `setRoomView` / `selectRunId`.
   - `Chart.staticMode`.
   - `CallCard` / `useCallCard` / `DeskCallCard`, `EvCard` / `ThinkCard` and `deskQueueTitles` signatures, all compiling.
2. **Parallel slices:** web B, C, D and E, plus A-web (mocks and api).
3. **Rust:** serialized within `crates/storage` (shared uncommitted tree); `crates/risk` in parallel. Each agent uses its own `CARGO_TARGET_DIR` and 2 jobs.
4. Agents report typecheck errors outside their own paths and do not fix them.

## 10 Baseline follow-up (04-red-baseline.md)
- The 12 failing `agents/studio.test.tsx` / `agents/states.test.tsx` tests are v8 addendum item #9: the Studio grid needs the `studiogrid` class. **E owns that change in `src/screens/studio.tsx` line 32** (the grid is there, not under `screens/agents/**`). E fixes only that class and reports any further difference it uncovers as ESCALATE; it must not restyle the agents screens.

## 11 User decisions, round 2 (2026-12-01)
- **Live Target 2: add `event-continuation@6` to the live strategy allowlist** (the user chose "Add v6 to live"). Live Market runs may use Target 2 once a mandate is on @6. Every live gate a–d still applies, and `check_strategy` gains @6 only. @5 (fixture) is not a live strategy. Alpaca live has never been exercised against the real service.
- **Existing mandates move to @5/@6 only when the user edits or re-creates them** (`MARKET_SIBLING` pairing; no automatic adoption).

## 12 Step 1 blockers (dev A step 1 report)
- `/contract-change` is user-invocable only (`disable-model-invocation`). Contract edits wait for the user's choice.
- **@5 fixture visibility.** Adding an @5 manifest changes @3 runs: the snapshot pins every fixture-visible manifest (`research.rs:962`, `decisions.rs:2190`), ranking treats every loaded manifest as approved (`research.rs:166`), and `validate_contracts.py` requires the fixture file to be byte-identical to the @3 golden and exactly 3 fixture manifests. A redesigns this (see A §5.4 revision 3) and Fable reviews it before any fixture or manifest edit.
- Landed and green: `crates/domain` `FinalTarget`, `LEGACY_IDS` (fixture @3 only; market @4 kept out so receipts keep printing `event-continuation@4`), and `MARKET_SIBLING`. `cargo test -p domain`: 37 pass (baseline 31). `cargo test -p execution`: 32 pass.
- **Contracts (user decision, round 2):** the user chose "Let agents edit contracts". Agents edit `contracts/**` directly, following /contract-change's steps: additive changes only, regenerate the TS types with `scripts/gen-contract-types.sh`, and `make contracts` must pass. This overrides the skill's user-only rule for this wave only.

## 13 Revision-3 consequences (Fable, third review)
- **Ordering, which blocks the manifest and fixture files.** `strategies/event-continuation-5/**` and `fixtures/earnings-session-t2/**` must not exist on disk before the `research::fixture_versions` scoping and the `pin_snapshot` filter land. The sequence:
  1. Record the `storage` test baseline.
  2. Land the scoping with three manifests.
  3. Show the @3 snapshot digest, `ranking_id` and proposal digest unchanged (a test).
  4. Add the files.
  5. Show it again.
- **Version label.** The Target 2 strategy is `@5`, so the app prints "Event continuation v5" where the reference prints "v3". Ruling: one deviation row, `strategy-version-label` (owner E), plus one normaliser replacement in the parity harness (E), and the t2 fixture copy says v5 throughout (A). Eight test/e2e files assert "v3"; each owner updates its own when A's mocks switch the default fixture.
- **New-run dialog** (`components/NewRunDialog.tsx`, owner **E**). Keep the reference's two options, "Earnings session" and "Wide-spread session". "Earnings session" resolves to the fixture the selected mandate can run (`Mandate.runnable_fixtures`: t2 for a @5 mandate, earnings-session for a @3 one). No third option is shown.
- **Strategies list.** The server filters to the newest version per label (A's slice, `research.rs:2157`), so the UI tests stay green. No UI change.
- **Seed vs parity.** A fresh DB seeds the existing @3 mandate (it is the golden). The real-stack parity stack (`tests/ui-parity/stack.sh`, owner E) creates a @5 mandate through the API before running t2-fixture parity. The test plans' real-stack preconditions say so.
- **Gates.** `domain::policy::fixture_strategies_for` (a mandate may run an older version) applies to **fixture runs only**: never Market, never live. A test proves this (A).
- **Live.** CLAUDE.md's live invariant now records @6 on the allowlist. The report must say live Target 2 has never run against real Alpaca.

## 14 Open-question rulings
- All-clear state: keep the mock's `h2` (no `h1`).
- `show_exposure_alerts`: leave it as is (not retired in this wave).
- C's `room-live-review-target2` row (a Target 2 row in the live review dialog when changed): accepted.
- D reduced motion: `ennead8.css` has the rule. Closed.
- `entries_paused` attention item: adopted (A).
- Staged-models count: per book (A).
- Target 2 fill marker: green `mk-t1` styling (C). Accepted.
- Strategies list duplicates: filtered on the server (§13).

## 15 Ownership for the dev wave (supersedes any area doc where they differ)
| Slice | Owns | Order |
|---|---|---|
| **A1** contracts, vectors, domain | `contracts/**` (direct edits, user decision §12), `crates/domain/**`, `scripts/gen-contract-types.sh` output `apps/desk-web/src/api/schema.d.ts` | serial, first |
| **A2a** execution | `crates/execution/**` (exits.rs, plan.rs, exit_resolve.rs) | parallel after A1 |
| **A2b** risk | `crates/risk/**` (negotiate.rs) | parallel after A1 |
| **A2c** strategy + worker | `crates/strategy/**`, `services/research-worker/**` | parallel after A1 |
| **A2d** web data | `apps/desk-web/src/api/{client.ts,types.ts}`, `apps/desk-web/src/mocks/**`, `apps/desk-web/src/__tests__/{mocks,api}/**` | parallel after A1 |
| **A3** storage (serial inside) | `crates/storage/**`, `db/migrations/0023_*`, `strategies/event-continuation-5/**`, `strategies/market/event-continuation-6/**`, `fixtures/earnings-session-t2/**`, `crates/market/**` (`FixtureId` map) | after A2a/A2b; order: fixture scoping → supervisor/T2 → T1 + amendment → read models (evidence, attention, thoughts/handoffs, risk_now) → live allowlist @6 |
| **A4** api + cli | `services/desk-api/**`, `apps/deskctl/**`, `tests/acceptance/**` | after A3 |
| **S0** seam stubs (lead, serial) | compiling stubs only: `room/uiState.ts` (`roomView`, `crewSel`, `setRoomView`, `selectRunId`), `room/CallCard.tsx` (signatures), `room/negotiation.ts` (signatures, `resolveGridPrice`, `applyPlanEdit`), `room/ticks.ts`, `room/Chart.tsx` (`staticMode`, `focusChart`), `room/views/index.ts` (`EvCard`, `EvidenceBehind`, `ThoughtRow`, `ThinkCard`, `useRunEvidence`), `screens/desk/queue.ts` (`toDeskItems`, `deskQueueTitles`), `ui/primitives.tsx` (`tagStyleByLetter`) | after A1 types |
| **B** desk | `screens/desk.tsx`, `screens/desk/**`, `__tests__/desk/**` | parallel after S0 |
| **C** room live | `room/**` except `room/views/**`, `components/ReviewDialog.tsx`, `__tests__/room/**` except `views/`, `e2e/32-plan.spec.ts`, `e2e/33-room.spec.ts` | parallel after S0 |
| **D** room views | `room/views/**`, `__tests__/room/views/**` | parallel after S0 |
| **E** shell + Ask | `shell/**`, `App.tsx`, `main.tsx`, `routes.ts`, `copy.ts`, `ui/**`, `screens/studio.tsx` (class only), `components/NewRunDialog.tsx`, `__tests__/shell/**`, `__tests__/ennead-ref*.ts`, `__tests__/ennead8-css.test.ts`, `e2e/**` except 32/33, `playwright.config.ts`, `tests/ui-parity/**`, the mapping doc | parallel after S0 |
| **B's e2e** | `e2e/31-desk.spec.ts` (B writes it) | with B |

- Rust slices: each has its own `CARGO_TARGET_DIR=target/ennead-<slice>` with `CARGO_BUILD_JOBS=2`, and records its crate's baseline pass count before the first edit.
- Every agent reports typecheck or build errors outside its own paths and does not fix them.

## 16 After A1 (step 1 landed)
- **Storage blocker:** 10 storage tests fail because `decisions::requote` loads every FixtureId and the t2 fixture directory does not exist yet. Ruling: option 1. A3's **first** change makes `requote` load only the run's own fixture; then the 10 tests pass again before anything else.
- The A1 contract issues are resolved as follows:
  - Only t2 gets the `exit.final_target` template; the existing sessions stay unchanged.
  - The t2 `expected_receipt` overrides only `strategy_version`.
  - `role_trace_info` and `expected_receipt` are on the override allowlist.
  - There is no `desk_mcp` grant in 0023 (the role is not created by migrations).
  - `display_label_for_id` is used for display; `strategy_label_for_id` keeps the raw market id on receipts.
  - **The Target 2 monitor row uses kind `Decision`** (it matches the existing Target 1/exit rows), not `Order`.
  - The `openapi_conformance` responses for the three new operations come from A4.
- `exit-rules.json` `expect` is now `{rule, qty, close, trigger}` (A2a's request).
- **A2b landed** (crates/risk `negotiate`, 46 tests). Its contract issues are resolved as follows:
  - **`plan-negotiation.json` digest pinning:** the lead adds `decision_id`, `proposal_digest` and `mandate_revision` inputs to the vector when pinning after A3. The `terms_digest` input key is `issue_codes`.
  - **`DAILY_LOSS_OVER_LIMIT` text:** accepted as "A stop at $X means a planned loss of $Y, over your $Z daily loss ceiling. This cannot be sent."
  - **`STRESS_OVER_LIMIT`:** uses the v8 mock text.

## 17 Coordination with the parallel session "ai-trader-harness-bc" (Playwright E2E fixes)
Keep these. No slice may undo them:
- **Request volume** in `src/state/store.tsx`, `src/state/reads.ts`, `src/state/routeKeys.ts`, the `src/App.tsx` polling and stream wiring, and `src/room/useRun.ts`: freshness-gated reads, per-screen keys, event-driven invalidation, and 429 handling with Retry-After. The guard is `__tests__/data/request-budget.test.tsx` (idle ≤40 requests a minute, moving run ≤80).
- **Removed `meRef`.** Readiness comes from held data (`__tests__/data/first-me-refused.test.tsx`).
- **Mock rate limit** `src/mocks/ratelimit.ts` (on by default in `main.tsx`; 240 reads and 60 writes a minute).
- **Per-book connections** (`GET /v1/connections?environment=live`; `src/mocks/handlers/agents.ts`).
- **Removed `connection_gateway`** from LiveAccess. Unlock and revoke activity rows are kind "Live".
- **Real-backend Playwright suite:** `apps/desk-web/playwright.stack.config.ts` and `e2e/stack/**` are owned by that session. Do not edit them.
- **desk_dev needs recreating** (migrations 0016 and 0021 were edited in place by that session): ask the user before `make dev-db`, and never while agents build.

## 18 After A2d (web data landed)
- **Evidence source suffix (overrides the §2 map for fixture runs):** when `RunEvidence.run_source == 'fixture'`, every card's suffix is `synthetic feed` (the v8 reference). Market runs use the §2 closed map per `verification`. The server and the mock send **honest** `verification` values (`computed`, `broker`, `ledger`, `snapshot`, …); the UI never infers from a faked value. D updates `sourceLine`, and A2d reverts the mock's `commentary` stand-ins.
- **Plan-options freshness:** C calls `invalidatePlanOptions({runId})` on every run SSE event (or passes `{fresh:true}` on its SSE refetch).
- **Accepted:**
  - the mock's handoffs follow the reference `teamEdges` exactly (no extra flatten handoffs);
  - the T2 advisory uses the vector's time label;
  - `runner_up_note` keeps the strategy-card copy, while `runner_up.note` holds the ORLN copy.
- **Failing tests outside any slice, for the final lead fix-up:** `data/contract-shape.test.ts` (compare against `target2_cases` or use `fixture:'earnings-session'`), `data/book-admin.test.ts` (v5 / "You approved"), `book/performance.test.tsx` (v5 label, `strategy-version-label` normaliser), and `agents/states.test.tsx` brokers in the live book (from the parallel session's per-book connections: it is that session's to confirm).

## 19 After C (Room live landed)
- **`GATE` issues** (the live lock and other gate refusals in `PlanPoint.issues`) show their text in the call card's `Notice bad` slot and do not recolour a vote. `PlanPoint.blocking` still disables Approve. This matches the v8 reference, where gate failures are a notice, not a crew objection. It refines rulings §1: only rule issues (loss, stress, range, T2 advisories) recolour their role.
- **New deviation row** `room-call-standing-summary`: the standing Challenger line is the server's `RoomDissent.summary`, while the reference hard-codes "…trigger. Sized so the gap case stays inside your limit." E adds the row.

## 20 Receipt status (from the parallel session's real-backend run)
- **Provisional receipts.** The spec (specification.md:270) allows a receipt to be provisional while a broker fee or model invoice is pending (the fixture's first revision is net 26.45, the final 26.40). Ruling: wherever a receipt's money is shown (ReceiptDialog, the receipts screen, the orders screen), a provisional receipt carries `<span class="pill warn">Provisional</span>` next to its status pill, and the dialog adds one muted line: "Final figures arrive when pending fees and model charges are booked." It reuses existing classes. Deviation row `receipt-provisional` (behaviour; the reference has no provisional state).
- **Live update.** ReceiptDialog re-reads the receipt when the run's stream reports a new receipt revision, or when the store invalidates the receipt, so an open dialog moves from provisional to final without reopening. The request budget stays green.
- Owner: fix-up slice R (`src/components/ReceiptDialog.tsx`, `src/screens/receipts.tsx`, `src/screens/orders.tsx`, `src/__tests__/book/**` receipt tests). E adds the deviation row.

## 21 After A3 (storage landed: 510 passed, 0 failed)
- **Stale terms_digest is HTTP 412 PRECONDITION_FAILED** (the existing `domain::ErrorCode` mapping, which the contract already uses for stale If-Match). The A §4.3 and OpenAPI approve text change from 409 to 412; the mocks and the web code follow.
- **Migration 0024** (`0024_workflow_run_fixture_t2.sql`) widens the `desk.workflow_run.fixture` CHECK to include `earnings-session-t2`. `contracts/db/schema.sql` restores the 0023 section (it was lost in an 11:03 rewrite) and adds 0024.
- **`domain::policy`:** STRATEGIES maps "Event continuation" to @5 and MARKET_STRATEGIES to @6. New or edited mandates pick them; existing mandates stay pinned by id (the user's decision).
- **t2 vector and fixture:** `gateway_tape_templates.exit.final_target.kind` is `Decision` (rulings §16).
- **Pinned** (the earnings-session-t2 vector): snapshot `sha256:20cf7b53…c351`, ranking `sha256:f7bedbee…fb18`, proposal `sha256:739a4852…194c` (seed mandate revision 2 pinning @5).
- **Known gaps** (A3 report): `final_target.rs` proves the T2 fill on a range-breakout Market run carrying @6's resolved T2, because @6 abstains without `event_surprise`; Market plan options have no recent-range advisory; no tests yet for override+QUOTE_STALE, the `unprotected` attention item, or Market `vendor_reported` evidence (code paths exist).

## 22 After the test rounds (2026-12-01)
- **Approval with other terms:** after an amended approval, an approve with no plan_override (crew terms) is a conflicting approval: 409 CONFLICT "The decision was already approved with other plan terms." The same key and the same terms still replay. Server, mock and A §4 item 5 agree.
- **Mandate version adoption:** saving an @3 mandate, even with no field changed, adopts @5/@6. That save is a person's edit, so it matches the user's "only when I edit them": it changes policy_digest, writes a "Mandate edited" activity row, and activation must confirm the new digest. Nothing moves a mandate automatically.
- **Live strategy allowlist:** `check_strategy` is structural. A strategy version can go live only if its manifest is a Market manifest (`run_sources ? 'market'`) and a person of the tenant approved it, in addition to gates a–d. Fixture versions (@3, @5) never go live. Today the Market manifests are event-continuation@4 and @6, range-breakout@3 and trend-following@5, all shipped draft/unreviewed. So "@6 joins the live set" means @6 is eligible once approved, not that it is the only one; the others have been eligible since FIX-APPROVE. **User decision 2026-12-01: keep it as is.** Approved Market versions only; no explicit id list.
- **Receipt trace order:** ORDER BY display_bar, then a producer pipeline rank, then producer, then seq. The authoritative rank is in `crates/storage/src/receipts.rs`, checked against each fixture's expected tape (see tests/06-final-report.md).
- **Crew:** 11 `.cnode` (v8 CREW_COLS).
