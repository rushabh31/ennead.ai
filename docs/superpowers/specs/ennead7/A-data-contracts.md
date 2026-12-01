# Ennead_8 · Area A: data and contracts (revision 3)

**Status.** Design only. Revision 2, 2026-12-01, after `03-rulings.md` (§2, §3, §6 and §7 belong to A) and `02-reconciliation.md` §2.

**Revision 3** (rulings §11–§12). Sections changed: §4.1 (labels, live allowlist, new fixture), §5.2 (policy/seed bullet), §5.4.1 (new), §7 (mock default), §9 (`@3` invariance tests), §10, §11 items 15–16. Changed passages are marked *Revision 3*.

**Build target: Ennead_8** (`docs/design/ennead-v8-reference.html`). `01-v8-addendum.md` says v8 adds no data over v7, so every data item here applies to v8 unchanged.

**Inputs:** CLAUDE.md, `contracts/`, `crates/{domain,risk,strategy,execution,storage}`, `services/desk-api/src/routes`, `services/research-worker`, `apps/deskctl/src/api.rs`, `apps/desk-web/src/{api,mocks}`.

**Consumers:** B (Desk), C (Room live), D (Story, Crew, Evidence) and E (Ask, shell). They must not compute money, gates or fills in the browser. **A wins on data** (rulings §0).

## 1 Scope

1. **Real Target 2** (user decision, rulings §7). This is a new final-target exit rule, built end to end:
   - the manifest schema and new strategy versions;
   - the digest-bound proposal;
   - the strategy and research code that fill it;
   - the supervisor;
   - fixtures, golden vectors and replay;
   - the room projection;
   - negotiation of T2.
2. **Negotiable plan.** In both books, the user (and only the user) may move the stop and Target 2 while a decision waits for approval.
   - Rust computes the whole grid of allowed values.
   - T1 re-validates the user's choice.
   - The choice is stored as an amendment to the same decision, with the same expiry, written only on the accept path.
3. **Read models.** Evidence dossier, thoughts, handoffs, rationale, open-position risk and the attention queue.
4. **Copy changes** in the server transcript: "You approved", "You declined", "You flattened", "You cancelled".
5. **Mock world.** `apps/desk-web/src/mocks` mirrors these shapes so the app works offline.

**Not covered:** DOM, CSS or layout (B to E), and the Ask router module (E). §4.7 gives E its data map.

### Findings in code that drive the design
- **The proposal is digest-bound** (`proposal.v1.json`; `exit_policy` is a `$ref` to the manifest `ExitPolicy`). `reserve_entry` binds `d.digest`. So an override is stored beside the proposal, never inside it.
- **`accept_in_tx` runs inside `tx::with_retry`** (`tx.rs:53`). Any `Err` rolls the whole tx back, and only `Ok` commits. The one `Ok`-with-a-write path before the gates is `Committed::Expired`, at the expiry check, which runs before any override work. Even so, the amendment is computed in memory and inserted last (§5.3), and a test pins this.
- **`exit_rule` is in `crates/storage/src/positions.rs:1027`,** not in `crates/execution`. On each bar close it evaluates scale-out, then trailing, then time stop, and returns one exit per bar.
  - `supervise_tx` passes `open = held − pending`, where `pending = pending_exit(&live)` covers working sell orders. `clamp_exits` keeps any sell at or below what is held.
  - `position_episode.scale_out_done` is set when the scale-out **order is inserted** (`positions.rs` ~1239), not when it fills.
  - So today a trailing exit that fires while the scale-out is still working sells only the shares not already in that order.
- **Mandates pin strategies by id.** `mandates.rs:137` converts the label through `strategy_id_for_label` into `strategy_version_ids` when the mandate is created or edited, so fixture runs of an existing mandate stay on `@3`.
  - **Market runs are different.** `domain::policy::market_strategies_for(pinned)` maps each pinned id's *label* to the **current** `MARKET_STRATEGIES` entry.
  - Changing that table would silently move every existing mandate's Market runs, live ones included, to a new version. §4.1 prevents this.
- **The supervisor reads `position_episode.exit_policy`** (`positions.rs:340`), which is copied when the episode is inserted (`positions.rs:1822`).
- **Existing strategy ids.** `event-continuation@4` already exists as the market version (`domain::policy::MARKET_STRATEGIES`). The fixture version is `@3`. A new version must therefore take a new number.
- **`deskctl replay` creates an `auto_paper` mandate** (`apps/deskctl/src/api.rs::replay_mandate`). Today it never gives a human answer. While a decision is `pending_approval`, `clock::held` keeps the run clock at the approval bar, so a replay can wait for the decision and then approve it.
- **Fixture prices never reach 51.10.** Closes after the bar-19 scale-out are 50.80, 50.72, 50.59 and 50.60 (`session.json#bars`). Target 2 at 51.10 therefore never fires in `earnings-session`, and its receipt and economic events are unchanged.
- **Migration numbering.** The highest existing migration is 0022 and 0012 is a gap. 0023 is the amendment table. Target 2 needs **no migration**.
- **The research worker never calls `/v1`.**

## 2 Mock sources

The data-carrying functions (full lists in `00-delta-inventory.md`):

| Area | Functions and constants |
|---|---|
| Plan | `planNums`, `planIssues`, `planText`, `setPlan`, `stopOf`/`t2Of`, `dragHandle`, `newClick` (`planReset`, `askApply`) |
| Plan-aware screens | `chartMarkup`, `callCard`, `ladderMarkup`, `sideCards`, `liveClick` |
| Evidence | `EVID`, `EV_LINK`, `EV_SECTIONS`, `EV_TYPE`, `evidFor`, `evForEvent` |
| Crew and thoughts | `THOUGHTS`, `thoughtsFor`, `teamEdges` |
| Desk and Ask | `deskQueue`, `desk`, `askAnswer` |
| Smaller changes | `eventsFor` (copy), `laneData` (abstained cut) |

## 3 Data inventory

| Datum (mock) | Source today | Status |
|---|---|---|
| T2 51.10, "sell 15" | none (only the mock fakes it, at `mocks/handlers/room.ts:106`) | **NEW** `exit_policy.final_target` + `plan.levels[target2]` |
| r2 16.05, "1.4 to 1" | none | **NEW** `PlanPoint.reward_target2`, `risk_reward_label` |
| stop/T2 bounds and step | hardcoded in the mock | **NEW** `PlanOptions.bounds` (Rust) |
| `planNums` at a moved stop or T2 | none | **NEW** `PlanOptions.points[]` (2-D grid) |
| `planIssues` | `evaluate_gates` (first gate only) | **NEW** `PlanIssue[]` with codes |
| override on approve | none | **NEW** `ApproveRequest.plan_override` |
| plan after approval | none | **NEW** `desk.decision_amendment` (0023), `Decision.amendment` / `effective` |
| `deskQueue` | `listRuns`, `AccountSummary`, `listMandates`, `getModelRoutingSummary` | aggregated **NEW** `getAttention` |
| "Why the crew wants this trade" | title match (mock) | **NEW** `RunSnapshot.rationale_seqs` |
| `EVID` / `EV_LINK` | pinned `evidence_item`, `news_item`, trace payloads, opportunities, receipt | **NEW** `getRunEvidence` (`event_seqs[]`, `number`) |
| `THOUGHTS` | research envelope `summary` | **NEW** projected `RunSnapshot.thoughts` |
| `teamEdges` | `parent_event_ids` (`research.rs::derived_causes`) + server events | **NEW** projected `RunSnapshot.handoffs` |
| worst case now, "gaps 60 cents" | none | **NEW** `RunSnapshot.risk_now` (with `gap_offset`) |
| chosen / runner-up name and score | `proposal.score_bp`, `proposal.runner_up` (no names) | **NEW** `proposal_extras.chosen`, `.runner_up` |
| spend, P&L, candidates, dissents | `spend`, `role_states[].cost`, `AccountSummary`, `Opportunities`, `dissents` | exist |
| "You approved…" copy | `runs_room::transcript` | copy change + `room.json` |

## 4 Contracts

Shared rules:
- Money is a Decimal string, `^-?(0|[1-9][0-9]{0,15})\.[0-9]{2}$`, 2 dp half-even.
- New operations use `x-owner: ennead8-A`.
- Every edit goes through `/contract-change`, then `scripts/gen-contract-types.sh`.

### 4.1 Final target (`strategy-manifest.v1.json`, and through it `proposal.v1.json`)

**`$defs.ExitPolicy` gains an optional `final_target`:**
```json
"final_target": { "type": "object", "additionalProperties": false, "required": ["trigger_close_gte"],
  "description": "After the scale-out, sell every remaining share at market on the first bar close >= trigger_close_gte. Quantity is the remainder; it never adds size.",
  "properties": { "trigger_close_gte": { "$ref": "defs.v1.json#/$defs/Decimal" } } }
```

**Schema changes:**
- `required` is unchanged, and `schema_version` stays `1` because the change is additive and optional. "New manifest version" means new strategy versions, not a new schema.
- The relative (market) policy, `$defs.RelativeExitPolicy` (mirrored by `strategy::manifest::RelativeExitPolicy`), gains `final_target: {trigger_offset_bp: Decimal}`.
- `proposal.v1.json` needs no edit. Its `exit_policy` references the manifest `ExitPolicy`, so `final_target` is digest-bound automatically.
- A proposal without `final_target` serializes exactly as today, so old digests are unchanged. A vector pins this (§9).

**Validation (manifest load and proposal submit):**
- `stop < trailing_exit.trigger_close_lte < scale_out.trigger_close_gte < final_target.trigger_close_gte`.
- Two decimal places.
- `scale_out.quantity < quantity` whenever `final_target` is present. Otherwise there is no remainder, and the proposal is rejected with 422 VALIDATION "A final target needs shares left after the scale-out."

**New strategy versions.** Old versions are never edited, so pinned runs replay as before.

| New id | Directory | Base | Change |
|---|---|---|---|
| `event-continuation@5` (fixture) | `strategies/event-continuation-5/manifest.json` (new) | copy of `@3` | `version: 5`, `semver: 5.0.0`, `final_target.trigger_close_gte: "51.10"`, new `content_digest` |
| `event-continuation@6` (market) | `strategies/market/event-continuation-6/manifest.json` (new) | copy of market `@4` | `final_target.trigger_offset_bp: "213.87"` |

The market offset uses the same method as the existing offsets. The anchor is 50.03: 143.91 bp gives 50.75 and 113.93 bp gives 50.60, so (51.10 ÷ 50.03 − 1) × 10⁴ = 213.87 bp. `exit_resolve` resolves it at the entry anchor and rounds to the tick.

**Strategy labels** (`crates/domain/src/policy.rs`). *Revision 3.* Some of this is already landed by dev step 1.
- `STRATEGIES` maps "Event continuation" to `@5`, for newly created or edited mandates only.
- `MARKET_STRATEGIES` maps it to `@6`.
- `LEGACY_IDS` contains **fixture `@3` only** (landed). **Ruling: accepted** that market `@4` stays out, so receipts and runs keep printing `event-continuation@4`.
  - A display label for `@4` ("Event continuation") must come from the reverse of `MARKET_SIBLING`, not from `LEGACY_IDS`.
  - A test asserts that `strategy_label_for_id` and the run and receipt label for `@4` still read "Event continuation".
- `market_strategies_for` is the fixed pairing `MARKET_SIBLING` (landed): `@3 → @4`, `@5 → @6`. A mandate pinned to `@3`, live ones included, keeps market `@4` with no Target 2 until the user edits or re-creates it (rulings §11).
- **New `fixture_strategies_for(pinned, fixture_versions)`.** It returns each pinned id, plus any **older** fixture version of the same label that the fixture contains. It never returns a newer one.
  - A new `@5` mandate can run `earnings-session`, which selects `@3`. So replay and the `@3` golden are unchanged.
  - A `@3`-pinned mandate on `earnings-session-t2` fails `STRATEGY_NOT_APPROVED` with the fixed gate message. Rulings §11 still holds: adoption happens only through an edit.
- **Live allowlist.** `live_access::check_strategy` / `strategy_live_approved` gains `event-continuation@6` **only**. `@5` is fixture-only and never live. Every live gate a–d still applies, and Alpaca live has never been exercised against the real service.
- Range breakout and Trend following get no final target in this wave (`bounds.target2: null`).

**New fixture `earnings-session-t2`** (*revision 3*, option (a); see §5.4). The `FixtureId` enum in `defs.v1.json` gains `earnings-session-t2`; the change is additive. The run select options are as follows:
- **`Mandate` gains `runnable_fixtures: FixtureId[]`.** These are the fixtures in which `fixture_strategies_for(mandate.strategy_version_ids, …)` allows the fixture's primary pair. The new-run dialog maps "Earnings session" to `earnings-session-t2` when that is in the list, and to `earnings-session` otherwise.
- **The `StartRunRequest.fixture` description** gains the new value.
- The server never substitutes a fixture.

### 4.2 `GET /v1/decisions/{decisionId}/plan-options` (`getPlanOptions`, tag `trading`, scope `trade:approve`, read-only)

`PlanOptions` (`additionalProperties:false`):
- `decision_id`, `proposal_digest`, `mandate_revision`, `environment`.
- `editable: bool`: `pending_approval`, `approval_required`, and not expired on the run clock.
- `not_editable_reason: string|null`.
- `quantity: int`: fixed; moving a level never resizes.
- `crew: PlanPoint`.
- `bounds: { stop: Bounds, target2: Bounds|null }`, where `Bounds = {min, max, step}` (Decimal strings). `target2` is null when the proposal's `exit_policy` has no `final_target`.
- `points: PlanPoint[]`: the full grid, stop ascending then T2 ascending.
  - The fixture has 13 stops × 8 targets = 104 points.
  - A drag or arrow key snaps to an index and reads its point, with no per-frame request (rulings §1).
  - With no T2, the grid has one point per stop.
- `computed_at`: informational only.

`PlanPoint`:

| field | type | rule |
|---|---|---|
| `stop_trigger` | Decimal | |
| `target2` | Decimal \| null | |
| `planned_loss` | Decimal | `proposal.planned_loss + q·(crew_stop − stop)` |
| `stress_exit_price` | Decimal | `stop − gap_offset`, where `gap_offset = crew_stop − proposal.stress_exit_price` |
| `stress_loss` | Decimal | `proposal.stress_loss + q·(crew_stop − stop)` |
| `reward_target1` | Decimal | `scale_qty·(t1 − entry_ref)` |
| `reward_target2` | Decimal \| null | `(q − scale_qty)·(t2 − entry_ref)` |
| `reward_rest` | Decimal \| null | `= reward_target2` when a T2 exists; otherwise the trailing leg `rest·(trail − entry_ref)` |
| `rest_kind` | `target2` \| `trailing_exit` \| `none` | |
| `reward_total` | Decimal | `reward_target1 + reward_rest` |
| `risk_reward` | `^\d+\.\d$` | `reward_total / planned_loss`, 1 dp half-even |
| `risk_reward_label` | string | `"1.4 to 1"`, or `"under 1 to 1"` when below 1.0 |
| `issues` | `PlanIssue[]` | §5.1 |
| `blocking` | bool | |
| `is_crew` | bool | |
| `terms_digest` | Digest | `canonical_digest` of {decision_id, proposal_digest, mandate_revision, stop_trigger, target2, planned_loss, stress_exit_price, stress_loss, issue codes} |

**Definitions.** `q` = `proposal.quantity`. `entry_ref` follows the rule in `runs_room::plan`: the fixture's `expected_entry_price` (or the limit) before any fill, and the average fill price after.

**`PlanIssue`** = `{code, role (0..8), blocking, gate: GateCode|null, text}`:

| code | blocking | role |
|---|---|---|
| `PLANNED_LOSS_OVER_LIMIT` | yes | 6 |
| `DAILY_LOSS_OVER_LIMIT` | yes | 6 |
| `STRESS_OVER_LIMIT` | yes | 5 |
| `GATE` | yes | 6 |
| `STOP_INSIDE_RECENT_RANGE` | no | 2 |
| `TARGET2_BELOW_MODEL` | no | 3 |
| `TARGET2_BEYOND_MODEL` | no | 3 |

- The issue codes are separate from `GateCode`. `evaluate_gates` order and messages do not change.
- The role is the domain owner shown with a deterministic rule, never model text.

**Errors.** 404 NOT_FOUND. A decision that cannot be edited still returns 200, with `editable:false` and `points:[crew]`.

**`Decision` gains:**
- `amendment: {stop_trigger, target2, planned_loss, stress_exit_price, stress_loss, terms_digest, amended_at} | null`.
- `effective: {stop_trigger, target2, planned_loss, stress_exit_price, stress_loss}`. This equals the proposal unless there is an amendment.

After approval, the readers and `review.stop_trigger` / `modeled_gap_loss` follow `effective`.

### 4.3 `POST /v1/decisions/{decisionId}/approve` (changed)

`ApproveRequest.plan_override` (optional):
```json
{ "type":"object","additionalProperties":false,"required":["stop_trigger","terms_digest"],
  "properties":{ "stop_trigger":{"$ref":"#/components/schemas/Decimal"},
                 "target2":{"oneOf":[{"type":"null"},{"$ref":"#/components/schemas/Decimal"}],"description":"null/absent = the crew target; must be null when bounds.target2 is null."},
                 "terms_digest":{"$ref":"../schemas/defs.v1.json#/$defs/Digest"} } }
```

**What the client sends.** The client always sends the **selected point's** `target2` value, even when it equals the crew target. It sends `null` only when `bounds.target2` is null. The `terms_digest` covers `target2`, so an omitted or different value fails the digest check. An override whose point equals the crew point is treated as no override.

**Check order** (the real order in `admission::accept_in_tx`; §5.3 uses the same list). Existing steps are marked *E*, new ones *N*:
1. *E* `accept_acknowledged`: a live approval without `live_acknowledged` is 422 VALIDATION.
2. *E* Idempotency replay. The request hash now includes `plan_override`. The same key with a different body is IDEMPOTENCY_CONFLICT.
3. *E* Live operator flag and live environment match: LIVE_DISABLED.
4. *E* Digest, account, environment and expiry echo must match the decision: 409 CONFLICT.
5. *E* Decision status: an earlier approval with the same terms is replayed (a different plan, including crew terms after an amended approval, is 409 CONFLICT, rulings §22); expired gives 410 EXPIRED; superseded gives REQUOTE_REQUIRED.
6. *E* Authority and run state: 409 CONFLICT.
7. *E* Decision expiry against the run clock: 410 EXPIRED, committed.
8. *N* Override on a decision that is not `approval_required`: 422 VALIDATION.
9. *N* Off the grid or out of bounds: 422 VALIDATION, `violations[].field = plan_override.stop_trigger | plan_override.target2`. There is no clamping.
10. *E* Mandate revision changed: 409 REQUOTE_REQUIRED.
11. *N* The recomputed `terms_digest` differs: 412 PRECONDITION_FAILED, `current` = the fresh `PlanPoint`.
12. *N* A blocking **loss** issue (`PLANNED_LOSS_OVER_LIMIT`, `DAILY_LOSS_OVER_LIMIT`, `STRESS_OVER_LIMIT`): 422 POLICY_REJECTED with `gate: LOSS_LIMIT`, the fixed gate message, and the issue texts in `violations[]`.
    - `GATE` issues are not refused here. Step 13 re-runs those gates and returns each one's own code.
13. *E* Account open, then `gate_live` (on effective terms), native protection, `recompute_run`/`unchanged` (409 REQUOTE_REQUIRED), Market executable quote (`QUOTE_STALE`), unmarked lots (`DAILY_LOSS_LATCHED`), then, for live only, `check_strategy` and `check_live_account` (on effective terms).
14. *N* `INSERT desk.decision_amendment`.
15. *E* `reserve_entry` on the original digest, then the approval row and `approval.granted`.

**Idempotency.** The request JSON built at `admission.rs:198–199` gains `plan_override`. The same key sent with a different override is 409 IDEMPOTENCY_CONFLICT. The client key is `approve:{terms_digest ?? 'crew'}` (rulings §1).

### 4.4 `GET /v1/runs/{runId}/evidence` (`getRunEvidence`, tag `trace`)

**Query.** `bar` (optional; default `runs_read::visible_bar`). Cards with `bar <= bar` are returned.

**Response.** `RunEvidence = {run_id, run_source, as_of_bar, independent_events: int, cards: EvidenceCard[]}`.
- `independent_events` counts the distinct issuer events among visible news cards. Cards are grouped by `syndicated_of` / document; the fixture has 1. E uses it for its intro wording.
- There is no `expected` field (rulings §2 drop " of M"; D adds the deviation row).

`EvidenceCard` (`additionalProperties:false`):

| field | notes |
|---|---|
| `number` | int ≥ 1, the E-n badge. Assigned over the **whole run** in citation order (first `event_seqs` value, then `ref`), then filtered by bar, so a card's number never shifts as the clock moves |
| `ref` | `E-14@1` for an evidence item; `N-<venue_id>` for vendor news; `T-<seq>` for a trace-derived card |
| `section` | `setup,why,tradable,payoff,strategy,risk,plan,order,manage,exit`. Titles are UI copy (`EV_SECTIONS`) |
| `type` | `Snapshot,News,Check,Quote,Feature,Model,Score,Scenario,Rule,Broker,Ledger` |
| `role` | RoleIndex −2..8 |
| `bar` | |
| `event_seqs` | `int[]`, the trace events the card supports. Many-to-many, replacing `EV_LINK`; the client inverts it |
| `seen_at_label` | `"10:04:10"`, ET |
| `title`, `body` | |
| `source_label` | **The source name only** (publisher, vendor, "Desk", "Broker gateway"). There is no suffix: the UI maps `verification` to the suffix through rulings §2's closed map |
| `verification` | `synthetic_issuer_release, syndication, commentary, vendor_reported, computed, broker, ledger, snapshot`. There is **no** primary-source or issuer-confirmed value |
| `facts` | `[[label, value]]`, server-formatted strings |
| `untrusted` | bool |
| `syndicated_of` | string \| null |
| `correction_of` | string \| null |

**Rules:**
- News cards come only from evidence pinned in the snapshot. The fixture pins `E-14@1`, `E-14S1@1`, `E-14S2@1` and `E-90@1` (`expected_snapshot_at_cutoff`). `E-14@2` is not pinned, so it is never shown.
- E-90 has `untrusted:true`.
- On Market runs, the News analyst's event cites `news_item` rows, and every News card is `vendor_reported` (contract test plus Rust test). No string in a Market response says "issuer" or "confirmed".

### 4.5 `RunSnapshot` additions (optional)

- **`rationale_seqs: int[]`**: the events behind the proposal, in order. Fixture runs list the research events of roles 1–4 up to the proposal. Market runs list the News analyst event and the `strategy.selected` event. B's title-match fallback is not allowed.
- **`thoughts`**: `{seq, bar, role: RoleIndex −2..8, text, origin: model|fixture|no_model_call|server, untrusted}[]`. `server` covers −1/−2 rows if a later wave adds them. Cut rules are in §5.5.
- **`handoffs`**: `{seq, bar, from: RoleIndex −2..8, to: RoleIndex −2..8, label, detail, tension, event_id}[]`. Rules are in §5.5.
- **`risk_now`**: `{held_qty, avg_entry_price, protective_stop, gap_offset, gap_price, loss_at_stop, loss_at_gap, trailing_exit_close, final_target}`, or null when flat.
  - `protective_stop` and `final_target` are effective terms.
  - `gap_offset = crew_stop − proposal.stress_exit_price` (0.60). It is a Decimal string, so E can print "60 cents" without arithmetic.
  - The losses are signed.
- **`plan` / `plan_by_bar`**: gain the `target2` level (§5.4). They use `Decision.effective` once the decision is approved.
- **`proposal_extras`**: gains `chosen: {name, strategy_version, score_bp}` and `runner_up: {name, symbol, strategy_version, score_bp, note: string|null} | null`. The name comes from the manifest label and the symbol from the instrument, so there are no client joins.
  - `note` is the recorded reason the runner-up lost. Its source is the strategy-selector role output's explanation if one was recorded; otherwise the session fixture's `candidate_copy` for the runner-up instrument (today's `runner_up_note` source); otherwise null. Example: "its breakout was confirmed, but the conservative payoff was smaller".
  - It is text only (`untrusted` when it comes from a model), and E appends it to the strategy answer.
  - `runner_up_note` stays for compatibility and carries the same value.
- **`dissents`**: confirmed as `RoomDissent {role, severity, bar, on_plan, claim, topic, answer, summary}`. C uses the first record with `on_plan` equal to the current version as its standing Challenger line, and E uses the same record for its challenger intent. No new field.

### 4.6 `GET /v1/accounts/{accountId}/attention` (`getAttention`, tag `platform`)

**Response.** `{account_id, environment, watermark, items: AttentionItem[]}`.

**Order:** decisions (soonest expiry first), unprotected, entries paused, mandates paused, models staged.

`AttentionItem` is a `oneOf` keyed by `kind`:
- `decision{run_id, display_id, decision_id, symbol, expires_at, environment}`
- `unprotected{run_id, display_id, symbol, held_qty, confirmed_protective_qty, working_qty, working_limit_price}`
- `entries_paused{environment}`: the account is paused. B's "All mandates" item.
- `mandate_paused{mandate_id, mandate_name}`
- `models_staged{staged, environment}`: `ModelRoutingSummary.staged` for **this account's book**. The summary is per environment, so `staged` is scoped to the book.

It is the single source for B's queue and for E's "What needs me".

### 4.7 Ask data map (E: pure client router, no model)

| Intent | Reads | Action |
|---|---|---|
| move stop N / move target N | `getPlanOptions`. A target request with `bounds.target2 == null` answers "This plan has no second target". Out of bounds: say so and show the nearest bound, labelled as the bound | Apply: C's draft store only. Never approves |
| why skip SYM | `getLatestOpportunities.candidates` | |
| news / evidence | `getRunEvidence` (`section=why`, `independent_events`, count) | open Evidence |
| worst case | `risk_now`, or `crew` + `Decision.review.cash_reservation` when pending | the existing flatten preview |
| what needs me | `getAttention` | |
| cost | `spend.settled`, `role_states[].cost` (sorted by Decimal compare), `est_cost_per_run` | |
| challenger | `dissents` | |
| strategy | `proposal_extras.chosen` / `.runner_up` / `.rationale` | |
| P&L | `AccountSummary` | |

Ask never calls `approveDecision`, `declineDecision` or `executeFlatten`.

### 4.8 AsyncAPI

There are no new channels and no new envelope types.
- The `approval.granted` payload gains an optional `amendment: {crew_stop, stop_trigger, crew_target2, target2, planned_loss, stress_exit_price, stress_loss, terms_digest}`.
- The supervisor emits the existing `exit.triggered` type with `rule: "final_target"`.
- The transcript projects:
  - an `Answered` row (role −2): "You changed the plan" / "Stop $49.50 → $49.60. Target 2 $51.10 → $51.00. Planned loss $20.80." The parts that did not change are omitted.
  - a gateway row from the new tape template `exit.final_target`.

## 5 Rust changes

### 5.1 `crates/risk/src/negotiate.rs` (new, pure)

```rust
pub struct NegotiationInput<'a> { pub proposal: &'a Proposal, pub gate_ctx: &'a GateContext,
    pub recent_lows: &'a [Decimal], pub entry_ref: Decimal, pub time_limit_label: &'a str }
pub struct Bounds { pub min: Decimal, pub max: Decimal, pub step: Decimal }
pub fn stop_bounds(p: &Proposal) -> Bounds;
pub fn target2_bounds(p: &Proposal) -> Option<Bounds>;            // None without final_target
pub fn point(i: &NegotiationInput, stop: Decimal, t2: Option<Decimal>) -> Result<PlanPointTerms, NegotiateError>;
pub fn grid(i: &NegotiationInput) -> Vec<PlanPointTerms>;
pub fn effective_policy(p: &Proposal, t: &PlanPointTerms) -> ExitPolicy; // stop + final target replaced
pub fn terms_digest(..) -> String;
```

**Step.** `step = max(0.01, round_half_even(limit × 0.0010, 2))`, which gives 0.05.

**Stop bounds:**
- `min = crew_stop − 3·step` = 49.35, floored so that the stress exit stays above 0.
- `max = min(limit − 2·step, trailing − step)` = 49.95.

**T2 bounds:**
- `min = max(crew_t2 − 4·step, scale_out.trigger_close_gte + step)` = 50.90.
- `max = crew_t2 + 3·step` = 51.25.
- The crew value is always on the grid.
- These multipliers are policy constants in `negotiate.rs`, asserted by `plan-negotiation.json`.

**Issues:**
- `evaluate_gates` runs on a `GateContext` whose `planned_loss_at_stop` and `stress_loss` come from the point.
- A `LossLimit` failure is split into the three codes by comparing each limit; any other gate failure becomes `GATE`.
- `STOP_INSIDE_RECENT_RANGE` fires when the stop is above the lowest low of the 10 bars ending at the proposal bar (fixture: 49.54).
  - **This is a deviation, kept on purpose.** The mock chip "Move the stop to 49.60" answers "No agent objects to this change", but here 49.60 raises this advisory.
  - C (call card) and E (Ask chip answer) each add a deviation row for it.

**T2 advisories.** The thresholds are the "model target", which is the crew's `final_target` taken from the manifest (fixture) or resolved from the offset (market):
- `TARGET2_BELOW_MODEL` when `t2 < crew_t2`. Text: `A final target of {t2} gives up {rest·(crew_t2 − t2)} of modelled reward.`
- `TARGET2_BEYOND_MODEL` when `t2 > crew_t2`. Text: `A final target of {t2} is beyond the move the model supports. It may not fill before the {time_limit_label} time limit.`

**Stop issue texts** are as in revision 1: the planned-loss limit, the stress limit, the daily limit and the recent range.

**Fixture checks at the crew point:**
- 40 × (50.05 − 49.50 + 0.07) = 24.80.
- 40 × (50.03 − 48.90) + 0.40 + 0.84 + 0.16 = 46.60.
- r1 = 25 × (50.75 − 50.03) = 18.00.
- r2 = 15 × (51.10 − 50.03) = 16.05. The remainder is 15 = 40 − 25, and `entry_ref` is 50.03 both before a fill (the expected entry) and after (16 @ 50.00 and 24 @ 50.05 average 50.03).
- Total 34.05, and 34.05 / 24.80 = 1.37 → "1.4 to 1", which matches the mock.

### 5.2 Final target in execution, strategy and storage

- **`crates/domain/src/proposal.rs`.** Add `pub struct FinalTarget { #[serde(with="serde_money2")] pub trigger_close_gte: Decimal }` (`deny_unknown_fields`). `ExitPolicy` gains `#[serde(default, skip_serializing_if = "Option::is_none")] pub final_target: Option<FinalTarget>`, which keeps old canonical digests unchanged.
- **`crates/execution/src/exits.rs`** (new, pure). It moves the rule logic out of `positions.rs::exit_rule`:
  ```rust
  pub enum ExitRule { ScaleOut, FinalTarget, Trailing, TimeStop }
  pub struct ExitState { pub scale_out_submitted: bool /* = position_episode.scale_out_done */,
                         pub scale_out_working: bool  /* a scale_out exit intent is live (acknowledged/partially filled/submitted) */ }
  pub fn next_exit(policy: &ExitPolicy, s: ExitState, bar: u32, close: Decimal, open: i64 /* held − pending */)
      -> Option<(ExitRule, i64, Decimal)>
  ```
  **Terms.** `scale_out_filled = scale_out_submitted && !scale_out_working`. `open` is always `held − pending`, so no rule can sell shares that are already in a working sell order. `clamp_exits` remains the last guard. If `open ≤ 0`, nothing fires.

  **Precedence.** Exactly one rule fires per bar close, chosen in a fixed order:
  1. **ScaleOut:** `!scale_out_submitted` and `close ≥ t1`. Sell `min(scale_qty, open)`.
  2. **FinalTarget:** **`scale_out_filled`**, a `final_target` exists, and `close ≥ t2`. Sell `open`.
     - Profit-taking waits for the scale-out to fill. While the scale-out is still working, T2 does not fire on that bar, and it is re-evaluated on the next close.
  3. **Trailing:** `(scale_out_submitted || !after_scale_out)` and `close ≤ trail`. Sell `open`.
     - This mirrors today's behaviour: the protective exit does **not** wait for the scale-out fill, and sells only the shares outside working orders.
  4. **TimeStop:** `bar ≥ time_stop_bar`. Sell `open`.

  **Oversell cases**, all in `exit-rules.json`. Held 40, scale-out 25:
  - The scale-out is working (submitted, unfilled) and the close is at or above T2: no exit on that bar.
  - The next close is still at or above T2, but the scale-out has only partially filled (10 of 25): still no exit. `open` would be 40 − 10 − 15 working = 15, but `scale_out_filled` is false.
  - The scale-out has filled (held 15, pending 0) and the close is at or above T2: FinalTarget sells 15.
  - The scale-out is working and the close is at or below the trailing level: Trailing sells `held − pending` = 15, exactly as today.
  - The scale-out was rejected (`scale_out_done` is already true; no working order; held 40): FinalTarget sells 40.
    - This matches today's trailing behaviour after a rejected scale-out. It is recorded in §11 as a known consequence of `scale_out_done` meaning "submitted".

  Consequences of the order:
  - A close at or above T2 while the scale-out is still pending fires only the scale-out on that bar. The final target fires on a later close at or above T2, once the scale-out has filled, so the two steps are never merged.
  - Validation keeps `t2 > t1 > trail`, so FinalTarget and Trailing cannot both match one close.
  - Market-only rules in `positions.rs::market_exit` (SessionClose, then StopBreached) keep their precedence above `next_exit`.
  - The protective stop at the broker keeps covering the remainder: `protect()` resizes it to the held quantity after each fill, exactly as after a trailing exit today.
  - The time stop still applies.
- **`crates/storage/src/positions.rs`:**
  - `exit_rule` becomes a call to `execution::next_exit`. `market_exit` passes the same `ExitState`.
  - **`scale_out_working` is derived with no new column.** Every exit intent has `order_intent.kind = 'exit'`; the kind CHECK is `entry|exit|protective|flatten`. In the same tx, `supervise_tx` appends an `exit.triggered` trace event with `payload = {rule, quantity, intent_id, instrument_id}`, keyed `producer_key = "exit.scale_out:{intent}"` (`positions.rs` ~1268–1283). The rule is therefore recoverable from that trace link. The query, in a new `positions::scale_out_working(tx, run)` run inside `supervise_tx` before `next_exit`:
    ```sql
    SELECT EXISTS (
      SELECT 1 FROM desk.order_intent i
        JOIN desk.trace_event t
          ON t.tenant_id = i.tenant_id AND t.run_id = i.run_id
         AND t.event_type = 'exit.triggered'
         AND t.payload->>'rule' = 'scale_out'
         AND t.payload->>'intent_id' = i.intent_id::text
       WHERE i.tenant_id = desk.current_tenant() AND i.run_id = $1 AND i.kind = 'exit'
         AND i.state NOT IN ('filled','rejected','expired','canceled'))
    ```
    - A partially filled scale-out counts as working, because its state is `partially_filled`.
    - `scale_out_submitted` stays `position_episode.scale_out_done`.
    - No migration 0024 is needed (§5.7).
  - `Rule::FinalTarget` is named `"final_target"` and uses the tape template `exit.final_target`.
  - After a FinalTarget fill the episode closes through the existing path.
  - The episode insert (line 1822) writes `negotiate::effective_policy` (the amended stop and T2).
- **`crates/execution/src/plan.rs::check_revision`.**
  - New refusals: `FinalTargetShape` (a revision adds or removes `final_target`) and `TargetBelowScaleOut` (`t2 ≤ t1`).
  - The two-decimals check includes T2.
  - A revision may move T2 up or down, since that adds no loss.
- **`crates/execution/src/exit_resolve.rs`.** `RelativeExitPolicy.final_target: Option<RelativeFinalTarget{trigger_offset_bp}>`, resolved with `level(anchor, offset, tick)` and then validated.
- **`crates/strategy/src/manifest.rs`.** Parse and validate `final_target` (both the absolute and relative forms). `baseline.rs:130` already clones `manifest.exit_policy`, so fixture proposals from `@5` carry it.
- **`crates/storage/src/market_proposal.rs`** carries the resolved `final_target`.
- **`crates/storage/src/runs_room.rs::plan`.**
  - Adds `level("target2", t2, rest, Some(rest·(t2 − entry_ref)))` from the proposal bar. In revision 2 it stays, with `from_bar` unchanged, because the remainder is still targeted.
  - Revision text: `Plan v1: buy up to 40 shares at a $50.05 limit. Stop $49.50. Sell 25 at $50.75 and the rest at $51.10, or exit the rest on a close at or below $50.60 after that sale. Out by 10:23 ET.`
  - Invalidations are unchanged.
- **`crates/domain/src/policy.rs`.** `STRATEGIES`, `MARKET_STRATEGIES`, `LEGACY_IDS`, `MARKET_SIBLING` and `fixture_strategies_for`, as in §4.1.
  - *Revision 3:* `storage::seed` keeps its literal `ARRAY['event-continuation@3']` (`seed.rs:292`). The seed mandate, `contracts/examples/fresh-install.json` and every `@3` output are therefore unchanged.
  - `crates/domain` `FixtureId` gains `EarningsSessionT2` (`"earnings-session-t2"`).

### 5.3 Plan options, amendment and T1

- **`decisions::effective_terms(tx, &DecisionRow) -> EffectiveTerms`** is the single accessor. It reads `decision_amendment`, or falls back to the proposal. Revision 1's reader list is unchanged and was audited with a full grep:
  - `positions.rs` 541, 935, 1157, 1592, and the episode insert at 1822;
  - `dispatch.rs:504`;
  - `settlement.rs:447`;
  - `runs_room.rs:852` and the plan/target2 level;
  - `admission.rs`: `gate_live`, through `Exposure`, and `check_live_account`;
  - `decisions.rs:964` (`market_price_moved`), plus the review DTO and Exposure at 776–789, 995–1008 and 1920–1948;
  - requote and decline keep the crew proposal.
- **`storage::plan_options::get(tx, decision, now)`** (new). It reads the decision, the mandate, the bars (fixture or `market_tape`) and the account and live facts that T1 reads, then calls `negotiate::grid`.
- **T1 insert point** (`admission::accept_in_tx`, ruling §6.1). It follows exactly the 15-step order in §4.3:
  - Steps 8–9 run `negotiate::point`, in memory only.
  - Steps 11–12 refuse a stale digest or a blocking loss issue.
  - Step 13 passes the in-memory `EffectiveTerms` to `gate_live` and `check_live_account`. Native protection, `recompute_run`/`unchanged` and the Market quote checks do not depend on the stop or T2.
  - Step 14 is **`INSERT desk.decision_amendment` immediately before `reserve_entry`**, in the same tx.
  - `reserve_entry` binds the original `d.digest`, and `approval.granted` carries `amendment`.

  **Expiries.** The decision expiry is untouched (`d.expires_at`, run clock, checked only here). The intent expiry stays wall clock (`Utc::now()`).

  Even if code moved later, `with_retry` rolls back on any `Err`, so a refused approval can never leave an amendment.

### 5.4 Fixtures, vectors and replay

#### 5.4.1 How Target 2 fixture runs exist without changing `@3` output (*revision 3*)

**Problem** (dev step 1, rulings §12):
- Any fixture-visible `@5` manifest is pinned into every fixture snapshot (`research.rs:962` `strategy_digests` from `data.manifests`; `decisions.rs:2190` `pin_snapshot` via `FIXTURE_VERSIONS`).
- It is ranked as approved (`ResearchData::rank`, `research.rs:166`).
- `validate_contracts.py` pins the fixture bytes and the manifest count.

**Option (b), scoping pinning and ranking to the mandate's pinned versions: rejected.**
- Mandates pin **one** id per label (`mandates.rs:137`; the seed pins only `ARRAY['event-continuation@3']`).
- The `@3` snapshot today pins all three fixture manifests, and the ranking needs `range-breakout@2` as the runner-up (ORLN, 6 bp).
- Scoping to `[@3]` would change the `@3` snapshot digest, the `ranking_id`, the candidates and the selector copy, which is exactly what must not change.

**Option (a), a separate fixture whose own pairs define its strategy set: chosen.**
- **Rule.** A fixture run sees exactly the strategy versions named in its session's `pairs.rows`, intersected with `FIXTURE_VERSIONS`.
- **`earnings-session`** names `@3`, `range-breakout@2` and `trend-following@4`: the same three as today. Its manifests, snapshot pins, ranking, digests and outputs are therefore byte-identical, even though a fourth fixture manifest (`@5`) is loaded.
- **`wide-spread-session`** names the same three, so it is unchanged too.
- **`earnings-session-t2`** names `@5`, `range-breakout@2` and `trend-following@4`. `@3` is invisible to it.

**Functions:**
- `crates/storage/src/research.rs`:
  - New `pub fn fixture_versions(fx: &SessionFixture) -> BTreeSet<String>`: the distinct `pairs.rows[].strategy_version`.
  - `ResearchData::load` filters `strategy::load_manifests(..)` to `fixture_versions(&fx)`. So `rank`'s `approved` and the `strategy_digests` at line 962 are scoped automatically.
- `crates/storage/src/decisions.rs::pin_snapshot` (2190): the query adds `AND strategy_version_id = ANY($1)`, bound to `research::fixture_versions(fx)`, keeping `ORDER BY strategy_version_id`.
- Wherever `GateMandate.strategies` is built for a fixture run (`decisions::current_mandate_at` / `policy_context`): use `domain::policy::fixture_strategies_for(&mandate.strategy_version_ids, &fixture_versions)`.
- `crates/market` `load_by_id`: map the new `FixtureId` to its directory.
- `storage::reference::load` needs no change. It loads `fixtures/*/session.json` in sorted order, and shared evidence ids keep the `earnings-session` row.
- The other `FIXTURE_VERSIONS` users are the strategy list (`research.rs:2157`) and approvals. They list `@5` as an extra row. This is additive; the UI lists the newest version per label (§11).

**Fixture files:**
- **`fixtures/earnings-session/session.json` and `fixtures/wide-spread-session/session.json`: unchanged.** `@3` is untouched.
- **New `fixtures/earnings-session-t2/session.json`** = `earnings-session` plus top-level overrides (the same pattern as wide-spread):
  - `session_id: "earnings-session-t2"`, `fixture: "earnings-session-t2"`;
  - `pairs`: the three rows with `event-continuation@3` replaced by `event-continuation@5`, with identical numbers, so the score is still 18 bp and the ORLN runner-up is unchanged;
  - `exit_policy`: plus `final_target {trigger_close_gte: "51.10"}`;
  - `gateway_tape_templates`: plus `"exit.final_target": "Target 2 reached · sell {qty} at market (close ≥ {trigger})"`;
  - `expected_snapshot_at_cutoff.snapshot_id` (it carries the session id);
  - the planner's Plan v1 copy in `fixture_provider_outputs` / `expected_tape` ("Sell 25 at $50.75 and the rest at $51.10…").
  - **Bars, quotes, evidence, fills and `expected_receipt` are identical.** Target 2 never fills here (closes after bar 19 ≤ 50.80), so the trade still exits on the trailing rule, as in the v8 mock (gross 27.80, net 26.40).
- **New `strategies/event-continuation-5/{manifest.json, model.json}`.** `model.json` rows = the `earnings-session-t2` `@5` pair rows. The calibration is not refit (§11).
- **Market `@6`** needs no fixture.
- The lead reloads reference data (`deskctl init`); `make dev-db` is the lead's call.

**`tests/contract/validate_contracts.py`:**
- Line 101: unchanged. `fixtures/earnings-session/session.json` stays byte-identical to `test-vectors/earnings-session.json`.
- Line 104: unchanged (wide-spread = earnings + overrides).
- **New:** `t2 == {**earnings, **vectors["earnings-session-t2.json"]["overrides"]}`. Also assert that the override keys are exactly the allowlist above, and that `t2["bars"]`, `quotes_at_decision`, `evidence`, `fill_schedule` and `expected_receipt` equal earnings. Then validate `fixture-session.v1.json` on t2.
- Line 126: `len(manifests) == 3` becomes `== 4`. **New:** for each fixture session, its `fixture_versions` set has exactly 3 entries, each with exactly one manifest, and no two versions share a label within one fixture.
- Line 133: each manifest's `model.json` rows equal the pair rows for that version in **every** fixture that names it (`@3` in earnings and wide-spread; `@5` in t2; `rb@2` and `tf@4` in all three).
- Manifest schema: `ExitPolicy` has `additionalProperties:false`, so it gains the `final_target` property (§4.1). `@3`'s manifest still validates unchanged.
- The appendix and `check_receipt.py` checks stay `earnings-session`-only.

- **Golden vectors.** All numbers are hand-derived unless marked **"pinned from the implementation"**. Every new digest carries that mark: it is recorded by the first green run, then frozen.
  - **`earnings-session.json` (`@3`) is not edited.** It stays the golden that a pinned `@3` run must reproduce, including its proposal digest and economic events.
  - **New `contracts/test-vectors/earnings-session-t2.json`** sits beside it, with `{"overrides": {...}, "expected": {...}}`:
    - proposal `strategy_version: event-continuation@5`, with `exit_policy.final_target {trigger_close_gte: "51.10"}`;
    - `snapshot_digest`, `proposal_digest` and `ranking_id`: pinned from the implementation;
    - plan levels: target2 `51.10 × 15 = "16.05"`, target1 `"18.00"`, stop `"-24.80"`;
    - receipt, fills and economic events equal to `@3`, hand-checked. Only `strategy_version` differs in the economic lines.
  - **`room.json`:** the existing `@3` cases are unchanged. New `@5` cases add `target2 {51.10, 15, "16.05", from_bar 10, hit_bar: null}` in revisions 1 and 2, the new revision text and the new copy for "You approved…". The first `left_out` bullet applies to `@3` only.
  - **New `exit-rules.json`.** The positions use held 40, scale-out 25 and policy t1 50.75 / t2 51.10 / trail 50.60 / time stop 23. Columns are close, state and expected result:
    1. 50.76, nothing submitted → ScaleOut 25.
    2. 51.12, scale-out working (unfilled) → none.
    3. 51.15, scale-out partially filled 10/25 → none.
    4. 51.12, scale-out filled (held 15) → FinalTarget 15.
    5. 51.20, nothing submitted → ScaleOut 25 only.
    6. 50.58, scale-out working → Trailing `open = held − pending` = 15.
    7. 50.58, scale-out filled → Trailing 15.
    8. 51.12, scale-out rejected (submitted flag set, no working order, held 40) → FinalTarget 40.
    9. No final target (`@3`) → today's sequence on the fixture closes.
    10. Bar 23, held 15 → TimeStop 15.
  - **`canonical-digest` vector:** a `@3` proposal's digest is unchanged byte for byte (the existing value, untouched).
  - `plan-negotiation.json`: bounds, the 13 × 8 grid, issues and the crew digest.
  - `numeric.json` / `scoring`: the `@5` rows.
- **A path where T2 actually fills.** No fixture reaches 51.10 (the t2 fixture shares the earnings bars by design, §5.4.1). So the server path is proven with a Market run, whose closes come from the DB (`market_tape`), not from a fixture file.
  - **`crates/storage/tests/final_target.rs`** (new): a paper Market run on `event-continuation@6`, with seeded tape bars, quotes and simulated fills (as `fix_mkt1.rs` does). The test checks, in order:
    - the scale-out at T1 fills;
    - a close at or above T2 while the scale-out is still working sells nothing;
    - after the fill, T2 sells the remainder;
    - the T2 fill is booked once (a re-delivery is a duplicate);
    - the episode closes and the receipt is final;
    - the Room projection shows each row listed below.
  - **Room rows when T2 fires** (`runs_room` plus fixture templates):
    - **Monitor row:** role 7, kind `Order`, title "Target 2 reached", detail from the template `exit.final_target`: "The close of {close} reached {trigger}. Selling the last {qty} shares at market."
    - **Gateway fill row:** role −1, kind `Sell`, "Sold {qty} at {price}". It is projected from `fill.booked`, like the existing exit fills.
    - **Plan level:** `PlanLevel` gains `hit_bar: int|null` (optional). It is set **on `target2` only**, at the bar of the triggering close, and stays null until then. It is never emitted on `target1` or any other level, so the existing `@3` `room.json` cases are unchanged. It is additive in `desk-api.v1.yaml`; C renders the ✓.
    - **Receipt:** the existing receipt shape, with the T2 leg as an ordinary exit fill. No receipt schema change.
    - **Handoff:** 7→−1 "Sell the rest at target 2".
  - `exit.final_target` is added to both fixture sessions' `gateway_tape_templates`, and to the Market tape templates in `market_tape.rs`.
- **Replay** (`apps/deskctl/src/api.rs`). Today a replay never gives a human answer, because its mandate is `auto_paper`.
  - New flags `--approve-stop <price>` and `--approve-target2 <price>` switch the replay mandate to `approval_required`.
  - The replay then polls until status `Review ready` (the clock is held while pending), reads `getPlanOptions`, picks the point exactly (no clamping; a missing point is an error), and sends `approveDecision` with `plan_override` and `Idempotency-Key: replay:{seed}:{terms_digest}`. deskctl acts as the signed-in operator, a real user principal.
  - The economic digest is unchanged in form. `strategy_version` is an economic key, so `@5` replays differ from old `@3` digests by design.
  - Pinned `@3` reproducibility is proven by a storage test, not by deskctl: deskctl selects strategies by label.

### 5.5 Thoughts, handoffs and cuts (`runs_room`)

- **Handoffs.**
  - Research event E from role r: one edge per cause in `parent_event_ids`, from the cause's producer role to r.
  - The coordinator links to each `work_plan` role.
  - Challenger to planner (5→6) is a tension edge.
  - Server events:
    - `approval.requested` 6→−2
    - `approval.granted` −2→−1, or 6→−1 when the mandate authorized it
    - first `fill.booked` −1→7
    - supervisor exit orders 7→−1 (scale-out, final target, trailing, time stop, each labelled by rule)
    - `position.closed` −1→8
  - Market runs get News analyst edges plus server edges.
- **Thoughts:** one per research role event (its `summary`), plus `no_model_call` reasons on Market runs.
- **Cuts, applied after the clock-bar filter, with one vector case each in `room.json`:**

  | Path | Kept |
  |---|---|
  | declined | items with `bar ≤ decision bar`, plus the −2 `Answered` row |
  | flattened | `bar < flatten bar`, plus the flatten handoffs −2→−1 and −1→8 |
  | cancelled before a fill | `bar ≤ cancel bar` |
  | abstained | coordinator and roles 1–3 up to the abstain bar, plus the abstaining role's event |
  | auto (`mandate_authorized`) | no 6→−2 "asks for your call" edge and no coordinator wait thought; the 6→−1 edge instead |

### 5.6 desk-api

- Routes:
  - `routes/trading.rs`: `getPlanOptions`, and `plan_override` mapped into `ApproveInput`.
  - `routes/runs_read.rs`: `getRunEvidence`.
  - `routes/economics.rs`: `getAttention`.
- Human-only enforcement:
  - The `Principal` is always a signed-in user session.
  - The `/internal/v1` service token gets 401 on these routes.
  - The auto path never reaches `approveDecision` (`services/account-worker` makes no `admission::` call).
  - Storage refuses an override when `PrincipalCtx.user` is `None`.

### 5.7 Migration `0023_decision_amendment.sql` (the only migration)

Target 2 needs no migration. `scale_out_working` comes from the existing `exit.triggered` trace link (§5.2), so **there is no 0024**. If a later review prefers a column (`order_intent.exit_rule`), that would be 0024, serial after 0023, nullable, with no RLS or grant change because the table keeps its policies. It is not specified here.

```sql
CREATE TABLE desk.decision_amendment (
  tenant_id uuid NOT NULL, decision_id uuid NOT NULL,
  crew_stop numeric(18,2) NOT NULL, stop_trigger numeric(18,2) NOT NULL,
  crew_target2 numeric(18,2), target2 numeric(18,2),
  CHECK ((crew_target2 IS NULL) = (target2 IS NULL)),
  stress_exit_price numeric(18,2) NOT NULL,
  planned_loss numeric(18,2) NOT NULL CHECK (planned_loss > 0),
  stress_loss numeric(18,2) NOT NULL CHECK (stress_loss > 0),
  terms_digest text NOT NULL CHECK (terms_digest LIKE 'sha256:%'),
  actor_user_id uuid NOT NULL, created_at timestamptz NOT NULL,
  PRIMARY KEY (tenant_id, decision_id),
  FOREIGN KEY (tenant_id, decision_id) REFERENCES desk.decision);
```

- RLS on `desk.current_tenant()`.
- Grants: SELECT and INSERT to `desk_api`; SELECT to `desk_worker` and `desk_mcp`. No UPDATE or DELETE grant, and nothing for `desk_research`.
- Mirror the table in `contracts/db/schema.sql`.

## 6 Research worker

The role-output flow needs no change: thoughts and handoffs come from summaries and causes the worker already posts. The changes are for Target 2:
- **`research_worker/models.py`:** `class FinalTarget(Model): trigger_close_gte: Decimal`; `ExitPolicy.final_target: FinalTarget | None = None`. Serialization excludes `None`, so the digest matches Rust.
- **`research_worker/autonomy/plan.py`:**
  - `TradePlan.targets` becomes `max_length=2`, and the "exactly one target" comment is updated.
  - Validators: `targets[1].price > targets[0].price`, and `targets[1].quantity == quantity − targets[0].quantity`.
  - `exit_policy()` maps the second target to `final_target`.
  - `PLAN_SCHEMA` allows two targets.
  - The revision rules mirror `check_revision`: adding or removing T2 is refused.
- **`research_worker/autonomy/backend.py:159`:** the policy line adds "final target {t2}" when it is present.
- **Behaviour.** The server rebuilds `exit_policy` from the manifest (fixture) or the resolver (market) and never trusts worker numbers, so these changes only keep the worker's model valid.
- **Tests.** `tests/test_autonomy_plan.py` gains two-target cases, and `tests/test_no_public_api.py` is new (no `/v1/` path). The `@3` strings in the existing tests stay; add `@5` cases.

## 7 Mock world (`apps/desk-web/src/mocks`)

The mock may compute in integer cents (`money.ts`). It emits only strings in the new shapes.
- **`world.ts`:**
  - *Revision 3:* **the mock world's default fixture is `earnings-session-t2` (strategy `@5`, T2 51.10)**, because v8 parity shows Target 2. Seeded runs report `fixture: "earnings-session-t2"`, and the mock mandate's `runnable_fixtures` includes it.
  - `WorldOptions.fixture: 'earnings-session' | 'earnings-session-t2'` (default t2) **replaces `noFinalTarget`**. `'earnings-session'` gives the `@3` world with `bounds.target2: null`.
  - On the real stack, parity and e2e runs start on `earnings-session-t2` through the dialog mapping in §4.1.
  - `w.planGrid(r)`: §5.1 in cents. Stop step 5, min crew − 15, max limit − 10. T2 min crew − 20 (floored at T1 + 5), max crew + 15. Issue texts verbatim.
  - `w.approve(r, override?)`: mirrors §4.3 codes. The terms digest is a deterministic string hash.
  - **`WorldOptions.targetFills`** gives a world in which T2 fires. The mock bars from bar 21 become closes 51.14, 51.18, 51.05, with highs and lows following the fixture formula.
    - T2 triggers on the bar-21 close (the scale-out filled at bar 20).
    - The remaining 15 fill at the bar-22 close, 51.18.
    - Hand-derived receipt: proceeds 25 × 50.80 + 15 × 51.18 = 1,270.00 + 767.70 = 2,037.70. Cost 40 × 50.03 = 2,001.20. Gross 36.50. Net 36.50 − 0.40 fees − 0.84 model − 0.16 other = 35.10.
    - The mock world also emits the monitor and fill rows, `hit_bar` and the 7→−1 handoff.
  - The mock run's `proposal_extras.runner_up.note` is the fixture's runner-up copy (ORLN): "its breakout was confirmed, but the conservative payoff was smaller", taken from `fixture.ts`, plus `name: "Range breakout v2"`, `symbol: "ORLN"`, `score_bp: "6.00"`.
- **`handlers/room.ts`:**
  - Replace the fake `target2` at line 106 with the server shape: the level from the run's policy, plus the `target2` revision text.
  - `getPlanOptions`; `approveDecision` with `plan_override`; `Decision.effective` / `amendment`.
  - Snapshot `thoughts`, `handoffs` (§5.5 rules, roles −1/−2), `risk_now` (`gap_offset` 0.60), `rationale_seqs`, `proposal_extras.chosen` / `runner_up`, and the transcript copy.
- **`handlers/desk.ts`:** `getAttention` (with `entries_paused`).
- **`handlers/evidence.ts`** (new, registered in `handlers/index.ts`): `getRunEvidence`.
  - Cards carry `number`, `event_seqs` and `independent_events`.
  - `source_label` is the name only.
  - Market News cards are `vendor_reported`.
  - Pinned items only.
- **Parity copy rule.** `src/mocks` serves **the reference's copy in A's shapes**, exactly as it does for evidence:
  - `thoughts` use the reference's `THOUGHTS` text, two lines per role where the reference has them, origin `fixture`;
  - `handoffs` use the reference's `teamEdges` labels and details, including the 5→6 tension edges and the −2/−1 rows;
  - evidence cards use the `EVID` copy.

  The real stack differs: it emits one thought per role output, and handoff labels are event titles. Those real-stack differences are D's deviation rows, not mock changes.
- **`legacy.ts`:** stubs for the new operation ids.
- **`api/client.ts`:** route entries; `apiX.planOptions(decisionId)`, cached by `(decision_id, proposal_digest, mandate_revision)` and invalidated on any run SSE event and after a 409.
- **`api/types.ts`:** exports the new types. `schema.d.ts` is regenerated, never hand-edited.
- **Cross-area.** The real `target2` level and the copy changes affect `room/Chart.tsx`, `room/Side.tsx`, `__tests__/room/*` and the parity screenshots. C updates those in the same wave; the lead sequences it.

## 8 Invariant analysis

| Invariant | How it is preserved |
|---|---|
| Live gated | **Negotiation is allowed in the live book exactly as in paper** (rulings §7). It adds no path around the live conditions a–d. T1 still runs `gate_live` and `check_live_account` (both on the effective terms), the operator flag, the five steps, the authority's expiry and revocation, the Alpaca-live connection, the live acknowledgement and the worker allowlist. A moved level can only add a blocking issue, never remove a gate. A T2 exit is a reducing order, routed like scale-out and trailing exits today. Alpaca live has never been exercised against the real service. |
| Decimal money | Every new field is a Decimal string. Rust uses `rust_decimal`, 2 dp half-even, and `risk_reward` is 1 dp half-even. The UI snaps pixels to grid indices, never to computed prices. The mock uses cents. |
| Determinism | `negotiate` and `next_exit` are pure, with a fixed precedence and one rule per bar. Old manifests are untouched, and an absent `final_target` serializes as before, so `@3` digests and replays are unchanged. Two seed-42 replays, with or without the same override, give the same economic digest (tests in §9). |
| Two expiries | The decision expiry is checked only in T1, on the run clock. The amendment resets nothing. The intent expiry is wall clock. `editable` is for display only. |
| Tenancy / RLS | `decision_amendment` has RLS and grants. Reads go through `tx::scoped` / `scoped_snapshot`. Tests run as `desk_api` / `desk_worker`. |
| Ledger | T2 fills are booked once through the existing `source_key`. The episode closes through the existing path. |
| Model text never advances a trade | Issues are Rust rules. Thoughts and handoffs are display only. Only the human approve call amends, and T1 re-validates it. Worker plan targets are re-derived by the server. |
| Research worker | No new grant, endpoint or credential. |
| Vendor news | No primary-source or issuer-confirmed `verification` value. Market News cards are `vendor_reported`. `source_label` is the name only, and the suffix comes from the UI's closed map. |
| Untrusted text | The `untrusted` flag means plain-text rendering. E-90 is a test case. |

## 9 Tests to write first

**Contract checks (`make contracts`, `tests/contract/`):**
- The new and changed schemas validate their examples.
- A Market `RunEvidence` has no "issuer" / "confirmed" / "Primary source".
- A `@3` proposal's canonical digest is unchanged.
- The `@5` manifest digest verifies.

**Rust (failing first):**
- **`execution::exits`:** `exit-rules.json`, covering every precedence case including T2 on the scale-out bar.
- **`execution::plan`:** `FinalTargetShape`, `TargetBelowScaleOut`.
- **`exit_resolve`:** offset 213.87 bp at anchor 50.03 gives 51.10.
- **`strategy::manifest`:** validation of the ordering and of the remainder.
- **`risk::negotiate`:**
  - the `plan-negotiation.json` grid;
  - crew point r2 16.05, total 34.05, "1.4 to 1";
  - off-grid values for stop and for T2;
  - T2 below and beyond advisories;
  - `evaluate_gates` vectors unchanged.
- **storage** (`#[sqlx::test]`, run as `desk_api`):
  - **Amendment insert point (ruling §6.1):** an override plus LIVE_DISABLED (live, flag off) leaves **zero** `decision_amendment` rows. So do an override plus POLICY_REJECTED, an override plus an expired decision, and an override with `QUOTE_STALE` on a Market run.
  - **Accept path:** exactly one row, original digest bound, `expires_at` unchanged, payload `amendment` present.
  - The episode's `exit_policy` carries the amended stop and T2. The broker stop equals the amended stop.
  - A `@3`-pinned fixture run reproduces the **untouched** `earnings-session.json` vector: proposal digest, economic events and receipt.
  - *Revision 3:* with the `@5` manifest loaded, an `earnings-session` run (seed 42, mandate pinned `@3`, and again with a new mandate pinned `@5`) still matches the untouched `earnings-session.json`: snapshot digest, `ranking_id`, candidates (ORLN runner-up), proposal digest, economic events, receipt.
  - An `earnings-session-t2` run matches `earnings-session-t2.json`.
  - A `@3`-pinned mandate on `earnings-session-t2` fails `STRATEGY_NOT_APPROVED`.
  - `Mandate.runnable_fixtures` is `[earnings-session, wide-spread-session]` for `@3`, and all three fixtures for `@5`.
  - `check_strategy` admits `@6` and refuses `@5` for live.
  - The label for `@4` is still "Event continuation".
  - A mandate pinned to `@3` still gets market `@4` on a Market run (the `MARKET_SIBLING` pairing). One pinned to `@5` gets `@6`.
  - A `@5` run has an identical receipt to `@3` (T2 never hit).
  - `tests/final_target.rs` (§5.4): T2 sells the remainder only after the scale-out has filled, books once, closes the episode and makes the receipt final. The Room rows and `hit_bar` are asserted.
  - `admission`: the check order in §4.3. Each step's error wins over the later ones, with one test per adjacent pair that can both fail.
  - RLS: tenant isolation; no SELECT for `desk_research`.
- **`runs_room`:**
  - target2 level in revisions 1 and 2;
  - thoughts and handoffs with roles −1/−2;
  - each cut path in §5.5;
  - `risk_now.gap_offset` "0.60";
  - `rationale_seqs`.
- **`run_evidence`:**
  - pinned-only (`E-14@2` absent);
  - stable `number`;
  - `event_seqs`;
  - `independent_events` = 1;
  - E-90 untrusted;
  - Market `vendor_reported`.
- **desk-api** (module paths `trading::plan_options`, `research::evidence`, `platform::attention`):
  - 401 with the internal token; 403 without the scope;
  - OpenAPI conformance;
  - live with an override, flag on and all conditions met: approves;
  - live with an override, any condition missing: `LIVE_DISABLED`.
- **Replay determinism (ruling §6.2):** a storage-level harness test runs the earnings-session twice at seed 42, approving each time with the same override (49.60 / 51.00) through `admission::accept_acknowledged`. The economic digests (`deskctl::api::economic_digest`) must be identical. An end-to-end `deskctl replay --approve-stop 49.60 --approve-target2 51.00` run is added to `tests/acceptance` (the lead runs it; it needs a server).

**Python:** two-target plan, `exit_policy()` mapping, revision refusals, no `/v1/` path.

**Web (vitest):**
- the mock grid equals `plan-negotiation.json`;
- the plan-options cache invalidates on SSE and on 409;
- evidence `source_label` is the name only;
- the approve body sends `plan_override` only when it differs from the crew point;
- Ask never calls approve.

## 10 Owned paths (dev phase, area A)

- **Contracts and tests:**
  - `contracts/openapi/desk-api.v1.yaml`, `contracts/asyncapi/events.v1.yaml`
  - `contracts/schemas/strategy-manifest.v1.json`, `contracts/db/schema.sql`
  - `contracts/test-vectors/{plan-negotiation.json,exit-rules.json,earnings-session-t2.json}` (new), `contracts/schemas/defs.v1.json` (`FixtureId`), `fixtures/earnings-session-t2/session.json` (new), `strategies/event-continuation-5/model.json` (new), `crates/market` (`load_by_id`), `crates/storage/src/live_access.rs` (allowlist), `contracts/test-vectors/{room.json,numeric.json}` (additive cases only). `earnings-session.json` and the canonical-digest vector are **read-only**.
  - `crates/storage/tests/final_target.rs` (new), `crates/storage/src/market_tape.rs` (template)
  - `tests/contract/*`, `tests/acceptance/replay_override*` (new)
- **Strategies and fixtures:**
  - `strategies/event-continuation-5/manifest.json`, `strategies/market/event-continuation-6/manifest.json` (new)
  - `fixtures/{earnings-session,wide-spread-session}/session.json`: **read-only** (revision 3)
- **Rust crates:**
  - `crates/domain/src/{proposal.rs,policy.rs}`
  - `crates/execution/src/{exits.rs (new),plan.rs,exit_resolve.rs,lib.rs}`
  - `crates/strategy/src/{manifest.rs,baseline.rs}`
  - `crates/risk/src/{negotiate.rs (new),lib.rs}`
  - `crates/storage/src/{admission.rs,decisions.rs,positions.rs,dispatch.rs,settlement.rs,runs_room.rs,runs_read.rs,market_proposal.rs,seed.rs,lib.rs}`, `crates/storage/src/{plan_options.rs,run_evidence.rs,attention.rs}` (new)
- **Services and CLI:**
  - `services/desk-api/src/routes/{trading.rs,runs_read.rs,economics.rs}` and their area tests
  - `services/research-worker/src/research_worker/{models.py,autonomy/plan.py,autonomy/backend.py}` and its tests
  - `apps/deskctl/src/{api.rs,main.rs}`
- **Database:** `db/migrations/0023_decision_amendment.sql`
- **Web (data layer):**
  - `apps/desk-web/src/api/{client.ts,types.ts,schema.d.ts (generated)}`
  - `apps/desk-web/src/mocks/{world.ts,legacy.ts,fixture.ts}`, `mocks/handlers/{room.ts,desk.ts,evidence.ts (new),index.ts}`
  - `apps/desk-web/src/__tests__/{mocks,api}/` (new files; the lead to confirm)

**Not owned:** `apps/desk-web/src/{room,screens,ask,shell,styles}/**`.

**Serialization:** `crates/storage` is shared (rulings §9.3). `crates/risk` and `crates/execution` can run in parallel.

## 11 Open questions and deviations

1. **Calibration.** `@5` reuses `@3`'s payoff model and score (18 bp). The model was not refit for a final target, so the score ignores the T2 leg. Should the quant artifact be recalibrated later?
2. **Bounds constants** (step 10 bp of the limit; stop −3/+limit−2 steps; T2 −4/+3 steps) reproduce the mock's ranges for the fixture. Should they move into the manifest later?
3. **`planText` cannot be reproduced** on stored, append-only text. Before approval, only the call card, ladder, chart and review dialog show draft numbers. After approval, the server plan and an `Answered` row show the change.
4. **Votes.** The colouring follows the mock as a UI overlay (rulings §1); `RunSnapshot.votes` is never changed.
5. **Noise threshold** is 49.54 from the fixture's bars, against the mock's 49.60.
6. **The draft store** lives only in the client (C; sessionStorage).
7. **Evidence copy.** The fixture's news is a quarterly-results release, not the mock's guidance raise. `E-14@2` (a post-decision correction) is hidden.
8. **Thoughts:** one per role output, against the mock's two lines.
9. **Replay** chooses strategies by label, so it always uses the current version. A pinned `@3` replay is a storage test, not a deskctl flag.
10. **Market T2** ships for Event continuation only (`@6`). The other strategies keep `bounds.target2: null` until they get versions with a final target.
11. **Live:** negotiation is allowed and nothing else changes. Alpaca live has never been exercised against the real service.
12. **Strategy pinning (checked).** Mandates pin by **id** (`mandates.rs:137`).
    - Fixture runs of existing mandates stay on `@3`, without T2.
    - Without the change in §4.1, Market runs would have followed the label to the current market version, so existing mandates, live ones included, would have picked up `@6` and the T2 exit silently.
    - The `MARKET_SIBLING` pairing stops that. T2 reaches an existing mandate only when the user edits or re-creates it.
    - **The user may prefer automatic adoption.** That would be a one-line pairing change, but it changes live exit behaviour without the user acting, and it still needs `@6` approved for live.
13. **`scale_out_done` means "submitted" in code,** not "filled".
    - T2 adds its own filled check (no working scale-out order).
    - Trailing keeps today's behaviour.
    - After a rejected scale-out, T2 or trailing sells everything still held, which is today's trailing behaviour (`exit-rules.json` case 8).
    - Should a rejected scale-out instead be re-submitted? Out of scope here.
14. **Noise-threshold deviation** (§5.1). With the 49.54 threshold, the mock chip "Move the stop to 49.60" shows a Technical advisory, where the mock says "No agent objects". C and E add deviation rows.
15. *Revision 3:* **The Strategies list** shows `event-continuation@5` (and `@6` in the market section) as extra rows, because `FIXTURE_VERSIONS` queries are global. I recommend the UI list the newest version per label plus any version a mandate pins. B and E own that, with a deviation row if the parity count changes.
16. *Revision 3:* **Fixture-run adoption.** Under `fixture_strategies_for`, a `@3` mandate cannot run the T2 fixture until it is edited (rulings §11). A new `@5` mandate can still run `earnings-session`, which selects `@3`, so replay keeps reproducing the `@3` golden.

**Reconciliation §2 rulings:**

| Request | Ruling |
|---|---|
| 1 standing issue | `dissents` as is |
| 2 `rationale_seqs` | added |
| 3 | `number` and `independent_events` added; `expected` rejected |
| 4 `event_seqs[]` | adopted |
| 5 `gap_offset` | added |
| 6 | `proposal_extras.chosen` / `runner_up` added |
| 7 cuts | §5.5 |
| 8 | `entries_paused` added |
| 9 `staged` | per book |
