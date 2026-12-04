# Harness rebuild against the Rust Technical Design (plan, 2026-12-04)

Spec: "Rust design for an AI trading desk", 3 December 2026, 38 pages. It is the user's upload, not in the repo:
`/Users/rushabhpatel/.claude/uploads/d3a6b13f-5846-4770-b687-e113825e4795/d74f749a-Rust-AI-Trading-Desk-Technical-Design (1).pdf`.
The Read tool cannot open it on this machine (no poppler). PyMuPDF is installed: `python3 -c "import fitz,sys;
print('\n'.join(p.get_text() for p in fitz.open(sys.argv[1])))" "<path>"`. An implementer needs the spec only
for wording; every number a test needs is in section 5. Section numbers used below: 1–20, 3A–3C, 8A–8D,
16A–16G, App A/B.

Read `CLAUDE.md` first. Every invariant and dated decision there stands. This plan never loosens a live gate.
Everything planned here is **paper only** unless a row says otherwise.

How to read this file: section 1 says what exists, section 2 lists what only the user can decide, section 3 is
the work that needs no decision (wave 1 can start now), section 4 is what is left out, section 5 holds the
golden numbers.

Facts were checked against the code on 2026-12-03 at commit `7e488ea`. One claim of the earlier review was
**not** re-checked: "110 calibrations, all `selection_failed`, `ev_net` about -11 bp" (database state). Nothing
below depends on it; D1 and D9 mention it as context only.

---

## 1. Spec-to-code gap table

Classes: **BUILT**, **PARTIAL**, **MISSING**, **CONFLICT** (with a dated user decision), **EXTERNAL** (paid feed,
entitlement or credentials). "D#" points at section 2, "WP" at section 3.

| § | Spec asks for | What exists (file:line) | Gap | Class |
|---|---|---|---|---|
| 1 | Named owners, typed handoffs; approval chain strategy → mandate → plan → risk authorization | Roles `crates/domain/src/enums.rs:38-41`; strategy approval `crates/storage/src/strategy_approval.rs`; mandate gates `crates/risk/src/gates.rs:39`; proposal `crates/domain/src/proposal.rs:81` | No `RiskDecision` record; no `Candidate` record on Market runs; position agent is one-shot | PARTIAL (S2, S1, D2) |
| 2 | Rust gateway + API + one fenced account writer + Python LangGraph worker; outbox; Postgres authoritative | `services/desk-api`, `services/account-worker` (writer epoch `crates/storage/src/lease.rs:1`), `services/research-worker`, outbox `db/migrations/0004_decisions_commands.sql:108` | No separate market-gateway process (ingest lives in the worker, `services/account-worker/src/ingest.rs`); no Parquet/object store; no firm-level allocation authority (one account) | PARTIAL (not planned, section 4) |
| 3 | Point-in-time data: event, publication, receipt and availability times; revisions; consensus snapshots; corporate actions | News stamps `crates/storage/src/market_runs.rs:404`; snapshots/evidence tables (0003); corporate actions `crates/storage/src/corporate_actions.rs`; halted quotes stored non-executable `services/account-worker/src/ingest.rs:231` | No consensus or guidance data; no EDGAR filings; no vendor sequence/revision columns | PARTIAL; consensus is EXTERNAL + CONFLICT (D6) |
| 3A | Alpaca `v2/sip` stream with statuses and LULD; feed whitelist, block arming on a different feed; Massive comparison feed | Feed is `iex` or `sip` by config `services/account-worker/src/lib.rs:1560`; default IEX; feed refusal handling `crates/brokers/src/alpaca_data.rs:189-195`; `trade_updates` stream `crates/brokers/src/alpaca.rs:1` | SIP not entitled; no LULD/status channels; Massive absent | CONFLICT with Q4 "IEX only" 2026-12-03 + EXTERNAL (D5); feed-identity check is B1 |
| 3B | Tick trigger → cap check → reserve → send; recheck quote, clock, pause before send; skip and release if price moved through the cap; latency budgets | Send-time recheck `services/account-worker/src/dispatch.rs:69-82`; pure `entry_quote_refusal` `crates/storage/src/dispatch.rs:500-523` (stale, bid at stop, `local:slippage_exceeded`); quote-age gate `crates/risk/src/policy.rs:15` | No trigger (entry = snapshot ask, `crates/storage/src/market_proposal.rs:13,281`); no skipped-opportunity record; no latency percentiles | PARTIAL (S3); trigger is CONFLICT (D1) |
| 3C | Feed recovery, gap repair, re-arm receipt; delay-injection study before buying faster data | Staleness blocks entries `services/account-worker/src/dispatch.rs:260-282`; feed status table `desk.market_feed_status` | No gap backfill/rebuild of opening levels; no feed epoch receipt; no delay study | PARTIAL (not planned; depends on D1, D5) |
| 4 | Pre-registered research, walk-forward, trial ledger, `StrategyRelease` | Calibration engine `crates/calibration/src/{engine,run,pool,daily}.rs`; selection/evaluation windows and `family_size` on `desk.calibration`; person approval (#6) `services/desk-api/src/routes/calibrations.rs` | 1-minute research is frozen; no rules-only vs agent-enriched arm comparison | CONFLICT with #2, 2026-12-03 (D1) |
| 5 | Cheap screen over the universe; archive the whole funnel with reasons; rank by conservative net dollars; same-minute-median RVOL | Per-pair codes `crates/storage/src/market_runs.rs:79-84`; abstained run keeps `pairs` (`:1246`); fixture runs write `desk.candidate_score` (`crates/storage/src/research.rs:711,1157`); daily shortlist `desk.discovery_candidate` | Scan "no" writes nothing (`services/account-worker/src/market_scan.rs:354-356`, `would_qualify` is a read-only bool `crates/storage/src/market_runs.rs:1696`); Market runs do not call `insert_candidates`; `relative_volume` is after-news mean / before-news mean (`crates/features/src/context.rs:142-146`), not same-minute median | PARTIAL (S1); RVOL is CONFLICT (D1) |
| 6 | Plan with research cutoff, arming time, trigger, entry cap, entry expiry, forced-exit clock; append-only revisions; never widen a losing stop | Revision rule `crates/execution/src/plan.rs:57` (stop never lowered, time never extended); `desk.decision_amendment`; exits `crates/execution/src/exits.rs:53`; relative exits from fills `crates/execution/src/exit_resolve.rs:197` | No trigger; cap is the snapshot ask plus mandate slippage; entry expiry not tied to the time stop; no `ExitDue` state for a halt at the deadline | PARTIAL (S3); trigger CONFLICT (D1) |
| 7 | Whole-book risk; binding constraint and intermediate numbers always output, also when denied; sector and net caps; stress; atomic reservation | Sizing with `binding` `crates/risk/src/sizing.rs:45,113-126`; gross and account caps (#10) `crates/risk/src/policy.rs:34-38`; issuer cap; T1 SERIALIZABLE `crates/storage/src/admission.rs:2`; reservation + outbox in one tx (`reserve_entry`, 0004) | `binding` returned only by size-preview (`services/desk-api/src/routes/internal_research.rs:382`), never stored; `risk.reserved` carries only cash (`crates/storage/src/admission.rs:756-761`); `risk.rejected` is never emitted (only `crates/domain/src/events.rs:25`); no sector cap; stress cap only on overnight versions | PARTIAL (R1, S2); sector cap needs data (D10) |
| 8 | Marketable limit at the cap; reason code on every send/skip/amend; adapter conformance; Robinhood proposal-only | Limit entries only (`crates/domain/src/proposal.rs:95`); conformance `crates/brokers/src/conformance.rs`; capabilities `crates/brokers/src/capabilities.rs`; Robinhood live refused (CLAUDE.md) | Skips have a `local:*` code but no ledger; passive/sliced execution absent | PARTIAL (S3) |
| 8A | Position session per episode; 1 s `PositionFrame`; model on material change; one inference per position | Monitor wakes once per run (`docs/superpowers/specs/2026-12-01-team-in-trade.md`); position in `getRunContext` | No frames, no stream; fixture team runs only (`services/research-worker/src/research_worker/autonomy/dispatch.py:83-89`); never on Market trades | CONFLICT (D2) |
| 8B | Exit-policy registry, ranked by incremental net dollars vs closing now; cooldown, dwell | Deterministic rules in `crates/execution/src/exits.rs:16`; chandelier `crates/strategy/src/manifest.rs:126-140` | No registry, no ranking | MISSING (D2) |
| 8C | `POST /v1/positions/{episode}/exit-intents`: Hold, Trim, TightenStop, SwitchExitPolicy, ExitAll with generation checks | `POST /internal/v1/runs/{runId}/exit` (`services/desk-api/src/routes/agent_exit.rs:15`, `crates/storage/src/agent_exit.rs`): reduce only, paper only, `auto_paper` only, one per run | Several intents, policy switch, position generation, Market runs, live | CONFLICT (D2) |
| 8D | Shadow comparison of exit selectors; operator view with intent/ack/fill markers | none | all | MISSING (D2, D3) |
| 9 | LangGraph from a role manifest; parallel analysts, join, one challenge; checkpoints; budgets (shortlist 5, 3 roles, 4 tool rounds, 1 repair, 90 s) | Graph `services/research-worker/src/research_worker/graph/build.py:54-88`; `PostgresSaver` `checkpoint.py:6-28`; node results; usage reservations (`/internal/v1/usage/*`); team limits `autonomy/team.py:98-100` (8 turns, 120 s) | On Market runs only `news_analyst` may call a model (`build.py:88`, `crates/storage/src/research.rs:2023`); limits differ from the proposed values | PARTIAL (D7) |
| 10 | Prompt registry; per-role tool allowlists; typed outputs; untrusted document content | `desk.prompt_version`, `desk.model_profile_version`; `contracts/schemas/role-outputs.v1.json`; typed tools `autonomy/tools.py`; untrusted-text handling in `context.py`, `market_news.py` | `read_filing`, `get_prior_consensus`, `cohort_report`, `cost_curve` tools absent | PARTIAL (D6, D7) |
| 11 | Working, episodic, strategy and mandate memory; context compiler; model-independent eval fixtures | `context.py` (140 lines); `desk.node_result`; mandate versions | No episodic memory, no retrieval; eval fixture set incomplete | PARTIAL (PY1 covers the fixtures only) |
| 12 | Workspace of pure crates; integer price and money units; `Strategy`, `RiskPolicy`, `BrokerResult` traits | 11 crates, pure core, injected clock (`crates/domain/src/time.rs`); `BrokerAdapter` in `crates/brokers` | Spec crate names and integer micros differ | CONFLICT with "Money is Decimal everywhere" and "don't edit Cargo.toml" (D8) |
| 13 | Event envelope; uniqueness keys; `POST /v1/runs`, `GET /v1/candidates/{id}`, `POST /v1/plans/{id}/arm`, `POST /v1/accounts/{id}/commands`, `GET /v1/trades/{id}/events`; idempotency 409; `risk.authorized` event | Envelope `crates/domain/src/events.rs:53`; idempotency `crates/storage/src/idempotency.rs`; account pause/flatten/cancel-working (`contracts/openapi/desk-api.v1.yaml:606-708`); run events with `after` cursor (`:391`) | No candidate read by id; no arm step; `risk.authorized` fields (binding, policy generation) absent | PARTIAL (S1, S2, API1) |
| 14 | Order state machine incl. Unknown, CancelPending, corrections; one active strategy per account/symbol; protection after every fill | `crates/execution/src/order.rs:39-133,269`; states `crates/domain/src/enums.rs:134-138`; protection `crates/execution/src/protection.rs:74`; reconcile `crates/storage/src/reconcile.rs` | `ExitDue` on a halt at the deadline is not a named state | BUILT (ExitDue: not planned) |
| 15 | Incident table; SLOs; 1 s unprotected alarm blocks entries; 60 s reconciliation; dual authorization for live limits | Reconcile every 30 s (`services/account-worker/src/lib.rs:363`); uncovered alert (`crates/storage/src/positions.rs:2228`, `services/account-worker/src/lib.rs:1221`); alert outbox (0032); venue health (0031); live limits re-lock | No latency percentiles; no dual authorization (single-person desk) | PARTIAL (not planned) |
| 16 | Golden tape: +$780, gap loss -$720, SkippedPrice, time exit, timeout recovery | Fixture sessions `fixtures/earnings-session*`; drills `tests/acceptance/tests/drills.rs`; sim faults `crates/sim/src/exchange.rs:45` | The spec's own numbers are not a fixture | MISSING (L0, L1, AC1) |
| 16A | Full autonomous paper day | `tests/acceptance/tests/{autonomy_team,auto_paper_record}.rs` | Opening-range version cannot trade (D1) | PARTIAL |
| 16B | Scenarios 02–05: agent exit, trail, time limit, gap loss | Time stop, trail, stop exist as deterministic rules; one agent exit | 02 and 03 need D2 | PARTIAL |
| 16C–D | Scenarios 06–10: take profit, close position, take control, races | Account-level flatten only (`services/desk-api/src/routes/trading.rs:38-41`); `cancelOrder` | No per-position command | MISSING (X1, S4; UI is D3) |
| 16E | 11 reject, 12 fits 400, 13 SkippedPrice, 14 model offline, 15 halt | 11: abstain path; 14: supervisor independent of the model; 12: sizing caps | 13 has no ledger; 12 has no stored binding | PARTIAL (S2, S3) |
| 16F | `POST /v1/positions/{episode}/operator-commands` | none | all | MISSING (X1, S4; live is D4) |
| 16G | 17 close during partial entry, 18 reconnect by key; five acceptance invariants | Idempotency keys; `fill_after_cancel` sim fault | Depends on S4 | MISSING (S4, AC1) |
| 17 | Gates; win rate with a 95% one-sided bound, opportunities, fill and abstention rates | #6 approval gate (40 trades, mean net > 0 at 90%, within 2 SE); `crates/calibration/src/stats.rs`; `/v1/accounts/{id}/performance` | No win-rate bound; no opportunity, fill-rate or abstention report | PARTIAL (C1, G1); as a gate it is D9 |
| 18 | Stat-arb pair strategy with a short leg | none | all | CONFLICT (long-only release; short selling out of scope, finding-edge §12, 2026-12-03). Not planned |
| 19 | Live trade view controls, position-agent panel, lane states, 125M-user sizing | Ennead v10 Room (`apps/desk-web/src/room/**`), lanes, chart, tape | "Take profit", "Close position", "Take control": 0 matches in `docs/design/ennead-v10-reference.html` | CONFLICT with the "exact as is" UI rule (D3); scale path not planned |
| 20 | Six-step build order; definition of done | Steps 1, 3, 4 largely built | DoD items missing: rejected alternatives, binding limit, "why it passed" | PARTIAL (S1, S2, S3, API1, UI1) |
| App A | Playbook config; loader rejects unknown fields, deadline before entry expiry | Manifest loader `crates/strategy/src/manifest.rs`; `strategies/market/opening-range-breakout/manifest.json` (15-minute range, 1.5x prior-20-bar volume, unvalidated) | No `entry` block (trigger, cap, expiry) | CONFLICT (D1) |
| App B | Reservation transaction; evidence workflow keys; operator drill | T1 SERIALIZABLE; `reserve_entry`; `UNIQUE (run_id, kind, dedupe_key)` (`db/migrations/0003_market_research.sql:116`); drills | No firm pool (one account) | BUILT |

Other review findings, re-checked: `event_surprise` has no real source (`crates/features/src/lib.rs:198`,
`crates/storage/tests/final_target.rs:6`); `ensemble` is not called outside `crates/strategy` (only
`regime::squeeze_release` is, `crates/strategy/src/market_run.rs:219`); `scout.py` is not referenced by the
graph, the CLI or the job loop.

---

## 2. Decisions only the user can make

Most important first. None of the recommendations loosens a live gate.

**Decided 2026-12-03 by the user: every recommendation accepted.** D1 (a), D2 (b), D3 (a), D4 (a), D5 (a),
D6 (a), D7 (b), D8 (a), D9 (a), D10 (a). This releases P1, M1 (per-day model cap: $5.00, set by the user 2026-12-03) and
K1 (sector cap 40% of the mandate capital per sector, confirmed by the user 2026-12-03); U1 waits for the Ennead_11 mock; T1, O1, F1, E1 and W1 are not built.

| # | Conflict | Options | Recommendation |
|---|---|---|---|
| D1 | The spec's first playbook is a tick-level opening-range breakout with a trigger print, same-minute RVOL and intraday research (§3B, 4, 5, 6, App A). **#2 (2026-12-03) froze 1-minute Market research.** A trigger also needs a new manifest version, which #9 (stop ≥ 1.5 x ATR) and person approval apply to. | (a) Keep the freeze: build the cap, expiry, skip ledger and funnel now; no trigger, no new intraday version. (b) Lift the freeze for this one playbook, paper only, pre-registered. (c) Shadow only: record trigger crossings, send nothing. | (a) now. The funnel and skip ledger (S1, S3) start collecting the forward evidence that would justify (b) or (c) later. |
| D2 | The spec's position agent starts repeated exits by itself, switches exit policy and tightens stops, on "a paper or live mandate" (§8A–8D). Today: one reduce-only exit per run, paper, `auto_paper`, fixture team runs only (team-in-trade, 2026-12-01). Invariant: "a model's text never advances a trade". | (a) Keep as is. (b) Paper only: several reduce-only intents per episode, on Market paper runs; the agent picks a policy **id** from a Rust registry, Rust computes every level and validates. (c) The same on live. | (b). Not (c): live stays exits-by-rule only (2026-12-01 exits-only decision). |
| D3 | §16C–D and §19 need new screens: Take profit, Close position, Take control, Resume, a position-agent panel, intent/ack/fill markers. The UI rule is "exact as is" to Ennead v10, and the mock has none of them. | (a) You supply an Ennead_11 mock. (b) Allow building them from existing classes (`ctlrow`, cards, modal) as "new states". (c) API and `deskctl` only. | (a). S4 builds the API now, so the screen is the only missing part. |
| D4 | Operator position commands on a **live** account. They only reduce, and a person starts them, but the exits-only decision says "never widen this further without the user saying so". | (a) Paper only. (b) Also live, reduce-only, after the paper drill of scenarios 06–10 and 16–18 passes. | (a) now; ask again after the drill. Account-level flatten already works live. |
| D5 | §3A wants the SIP stream with LULD and status channels, and Massive as a second feed. **Q4 (2026-12-03): "IEX only. No SIP."** Both are paid entitlements. | (a) Stay on IEX. (b) Buy SIP. (c) Buy SIP and Massive. | (a). B1 adds the fail-closed check that the feed in use is the feed configured. |
| D6 | §3, §5 and §10 need dated consensus and guidance (LSEG I/B/E/S) and filings. **Q5 (2026-12-03): "not decided; not built"**, recommendation then was no. `event_surprise` has no source. | (a) No feed; `gap-drift` stays the proxy. (b) Free SEC EDGAR filings as evidence only (new egress host, no consensus). (c) Paid consensus. | (a), or (b) if you want filing passages in the evidence panel. |
| D7 | §9–10 run catalyst, technical, quant, reviewer and PM roles with models on every shortlisted candidate. Today only `news_analyst` calls a model on a Market run, and finding-edge §12 (2026-12-03) left "real model providers for the crew" out of scope. This costs money per candidate. | (a) Keep. (b) Paper Market runs get the full crew, typed observations only, Rust scoring still decides, budget as §9. | (b), with a per-day cap you set. |
| D8 | §12–13 use integer micros and eleven differently named crates. Invariants: Decimal money; no `Cargo.toml` edits unasked. | (a) Keep Decimal and the current crates. (b) Rewrite. | (a). Nothing is gained by (b). |
| D9 | §17 proposes a majority-win gate (95% one-sided lower bound of win rate above 50%). **#6 (2026-12-03)** is the approval rule. Adding the bound only tightens. | (a) Report only. (b) Add as a second approval condition. | (a). C1 and G1 report it. |
| D10 | §7 sector cap needs a sector for each symbol; the repo has none. | (a) A checked-in sector map for the base list, kept by a person. (b) SEC SIC codes (new egress). (c) No sector cap. | (a). The cap only tightens. |

---

## 3. Work packages that need no decision

Rules for every WP:
- Paper only. No WP touches `live.rs`, `live_access.rs`, `check_strategy` or any gate. No manifest changes.
- Edit only the paths you own. No `Cargo.toml`, lock file, existing migration or `ennead*.css` edits.
- Failing test first. Golden numbers come from `contracts/test-vectors/rust-design.json` (section 5); assert
  against them, never re-derive.
- Money is `Decimal` (2 dp strings on the wire). Pure crates take time as a parameter.
- Append-only tables are never UPDATEd. Every new table has RLS and grants (`/new-migration`).
- Do not rename or change a frozen signature. Add a new function instead.
- Environment as in `CLAUDE.md`, with `CARGO_TARGET_DIR="$PWD/target/<wp-id>"` and `CARGO_BUILD_JOBS=2`.
- Finish with the `verify` skill, then the `invariants-reviewer` subagent, then the report format of `CLAUDE.md`.
- If the "check first" line of a WP finds the thing already built, report that and stop.
- A tests-only WP (L1, PY1, AC1) never edits source. A case that cannot pass is reported as `BLOCKER:` with
  the reason, and left `#[ignore]`d / `xfail`ed with that reason.
- Generated ids (`gen_random_uuid()`) never go into a trace event payload: two seed-42 replays must produce
  identical economic events.

### Step 0 (lead, minutes, before anything else)

**L0.** Copy section 5 verbatim into `contracts/test-vectors/rust-design.json`, add one line to
`contracts/test-vectors/README.md`, run `make contracts`, commit. Wave 1 reads this file.

### Wave 1 (start now, 8 agents in parallel)

No two rows share a path. Only W0 touches a shared merge point.

| Id | Goal (spec §) | Paths owned | Failing tests first | Accept | Size |
|---|---|---|---|---|---|
| **W0** | Freeze the contracts, migrations, events and stubs that wave 2 builds on (§5, 7, 13, 16E, 16F) | `contracts/**` except `test-vectors/rust-design.json`; `contracts/db/schema.sql`; `db/migrations/0043`–`0046`; `crates/domain/src/{events,enums}.rs`; `crates/storage/src/lib.rs` and new stubs `crates/storage/src/{funnel,risk_decision,missed,position_commands}.rs`; `services/desk-api/src/routes/mod.rs` and new stubs `routes/{funnel,position_commands}.rs`; `apps/desk-web/src/api/schema.d.ts`; `docs/superpowers/plans/ownership.md` (add the table at the end of this section); and, only where a new `EventType` variant breaks an exhaustive `match`, the one mechanical arm in `crates/storage/src/{dispatch,run_evidence,runs_room}.rs` and `services/account-worker/src/dispatch.rs` | `tests/contract` validates the new schemas and examples; `crates/storage/tests/rust_design_ddl.rs`: each new table refuses another tenant's rows as `desk_api` and refuses UPDATE where append-only | `make contracts`; `cargo check -p storage -p desk-api --locked`; `cargo test -p storage --locked rust_design_ddl`; `scripts/gen-contract-types.sh`; `cd apps/desk-web && pnpm typecheck` | L |
| **R1** | Sizing that explains itself: every cap's quantity, the binding one, and a result when the answer is zero (§7) | `crates/risk/**` | `crates/risk/tests/explain.rs` against `rust-design.json#sizing`: 1,000 shares binding `planned_loss`; 400 binding `stress`; a zero-size case still returns all caps | `cargo test -p risk --locked` | S |
| **X1** | Pure reducers for operator commands and target split (§6, 16F) | `crates/execution/**` | `crates/execution/tests/operator.rs` against `rust-design.json#operator` and `#allocation` | `cargo test -p execution --locked` | M |
| **L1** | Prove the spec's cash arithmetic through the existing ledger (§16, 16A–16G) | `crates/ledger/tests/rust_design_tape.rs` (tests only) | One test per entry of `rust-design.json#scenarios`: book the listed fills with the listed fees, assert gross, net, flat position, balanced postings | `cargo test -p ledger --locked rust_design` | M |
| **C1** | Report-only statistics: win-rate lower bound, per-opportunity numbers (§17) | `crates/calibration/**` | `crates/calibration/tests/win_rate.rs` against `rust-design.json#win_rate` | `cargo test -p calibration --locked` | S |
| **B1** | The feed in use must be the feed configured, or entries do not arm (§3A, 3C) | `crates/brokers/**` | `crates/brokers/tests/feed_identity.rs` with the existing testkit: a reply for another feed is an error, never data | `cargo test -p brokers --locked feed_identity` | S |
| **SIM1** | The simulator can play the spec's tape (§16) | `crates/sim/**` | `crates/sim/tests/rust_design_tape.rs`: entry fills 500 @ 50.00 then 500 @ 50.02; a stop at 49.62 fills at 49.30; a cancel crosses a 100-share fill | `cargo test -p sim --locked` | S–M |
| **PY1** | Model-independent evaluation fixtures (§11), fixture provider only | `services/research-worker/tests/eval/**` (new) | Cases: evidence first available after the cutoff is rejected; text inside a document that gives an instruction is ignored; a level the crew typed is refused; a handle of another tenant is refused; missing passage gives abstain | `cd services/research-worker && uv run --frozen pytest tests/eval && uv run --frozen ruff check .` | M |

Details the table cannot hold:

**W0.**
- Migrations (all additive, RLS, grants for `desk_api`, `desk_worker`, read for `desk_mcp`):
  - `0043_selection_funnel.sql`: `desk.selection_funnel`, append-only. Columns: `tenant_id`, `funnel_id`,
    `mandate_id`, `account_id`, `environment`, `symbol`, `session_date`, `bar` (0–389), `scan_key`,
    `qualified bool`, `reason_code text`, `pairs jsonb` (the `PairOutcome` list), `inputs jsonb` (features,
    spread, quote age), `codes_digest text`, `run_id uuid NULL`, `as_of timestamptz`.
    `UNIQUE (tenant_id, mandate_id, symbol, session_date, bar)`. `scan_key` is a plain column: a review
    mandate reuses one day key across bars (`scan_review_key`), so it cannot be the key.
  - `0044_risk_decision.sql`: `desk.risk_decision`, append-only. `tenant_id`, `risk_decision_id` (never put
    in an event payload), `run_id`,
    `decision_id NULL`, `authorized bool`, `quantity bigint`, `binding text NULL`, `caps jsonb` (cap name →
    quantity), `inputs jsonb` (the sizing input, money as strings), `gate_code text NULL`,
    `gate_message text NULL`, `policy_digest text`, `as_of timestamptz`.
  - `0045_missed_opportunity.sql`: `desk.missed_opportunity`, append-only. `tenant_id`, `intent_id` (unique),
    `run_id`, `decision_id`, `account_id`, `environment`, `symbol`, `code` CHECK in (`SKIPPED_PRICE`,
    `STALE_DATA`, `BID_AT_STOP`, `ENTRY_EXPIRED`), `entry_cap numeric(18,2)`, `max_slippage_bp`, `bid`, `ask`,
    `quote_at`, `refusals int` (how many send attempts were held), `at`. One row per intent, written when the
    intent ends unsent.
  - `0046_position_command.sql`: `desk.position_command` (append-only: `command_id`, `episode_id`,
    `account_id`, `environment` CHECK = `paper`, `action`, `requested_qty`, `accepted_start_qty`,
    `desired_residual_qty`, `remainder_owner`, `actor_user_id`, `clicked_at`, `accepted_at`, `request_hash`,
    `idempotency_key` unique per tenant, `controller_epoch`), `desk.position_command_event` (append-only
    status rows: `Accepted`, `Working`, `PartFilled`, `Completed`, `Expired`, `AlreadyFlat`, `Rejected`,
    `Reconciling`), and two columns on `desk.position_episode`: `controller text NOT NULL DEFAULT 'agent'`
    CHECK in (`agent`, `human`), `controller_epoch int NOT NULL DEFAULT 0`.
  - `0047`–`0049` are reserved for the decision-gated packages. Do not use them.
- Contracts (`/contract-change` convention):
  - `desk-api.v1.yaml`: `GET /v1/accounts/{accountId}/selection-funnel?session_date&symbol&after`,
    `GET /v1/accounts/{accountId}/missed-opportunities`, `POST` and `GET
    /v1/positions/{episodeId}/operator-commands` (actions `TakeProfitQty`, `TakeProfitPercent`, `CloseAll`,
    `TakeControl`, `ResumeAuto`; immediate execution only; 403 `LIVE_DISABLED` for a live episode; same key
    and body returns the stored receipt, same key with another body 409, stale `expected_held_qty` 409 with a
    fresh preview; scope `risk:flatten`, which exists, so `seed.rs` is not touched), and an optional `risk`
    object on the decision DTO.
  - `asyncapi/events.v1.yaml` and `EventType`: add `entry.skipped`, `operator.command`. `risk.rejected`
    already exists; extend the `risk.reserved` and `risk.rejected` payload schemas with optional `binding`,
    `caps`, `quantity` (no generated id). Check first whether a DB CHECK lists event types; if so the new
    kinds go in `0043`.
  - New fields are optional and absent when unset. Nothing is added to `Proposal` or `ExitPolicy` (both are
    `deny_unknown_fields` and fully digested).
- Stubs: each new storage and route file compiles, holds the signatures below with `todo!()`-free bodies
  that return `ErrorCode::Validation` "not built", and is wired in `lib.rs` / `routes/mod.rs`.

  ```rust
  // storage::funnel
  pub struct FunnelRow { /* the 0043 columns */ }
  pub async fn archive(tx: &mut Tx<'_>, row: &FunnelRow) -> Result<bool, StorageError>; // false: unchanged since the last row
  pub async fn list(tx: &mut Tx<'_>, account: AccountId, q: &FunnelQuery) -> Result<Vec<FunnelRow>, StorageError>;
  // storage::risk_decision
  pub async fn record(tx: &mut Tx<'_>, d: &RiskDecisionRow) -> Result<Uuid, StorageError>;
  pub async fn for_decision(tx: &mut Tx<'_>, id: DecisionId) -> Result<Option<RiskDecisionRow>, StorageError>;
  // storage::missed
  pub async fn record(tx: &mut Tx<'_>, m: &MissedRow) -> Result<(), StorageError>; // idempotent on intent_id
  pub async fn list(tx: &mut Tx<'_>, account: AccountId) -> Result<Vec<MissedRow>, StorageError>;
  // storage::position_commands
  pub async fn submit(pool: &PgPool, tenant: TenantId, user: UserId, episode: EpisodeId, c: CommandInput, now: DateTime<Utc>) -> Result<CommandReceipt, StorageError>;
  pub async fn receipt(pool: &PgPool, tenant: TenantId, episode: EpisodeId, key: &str) -> Result<Option<CommandReceipt>, StorageError>;
  ```

  Use the id types that exist in `crates/domain/src/ids.rs`; where one is missing, use `Uuid` and do not add
  a type.

**R1.** Add `pub fn explain_long(i: &SizingInput, stress_cap_qty: Option<i64>) -> SizingExplained` in a new
`crates/risk/src/explain.rs`. `SizingExplained { quantity: i64, binding: Option<Binding>, caps: Vec<(Binding,
i64)>, loss_per_share: Option<Decimal>, error: Option<RiskError> }`. It must agree with `size_long_capped` on
every existing vector (`numeric.json#sizing`, `gap-stress.json`); add that as a test. `size_long`,
`SizingResult` and `Binding` do not change.

**X1.** New `crates/execution/src/operator.rs`, pure, long only:
- `resolve_take_profit(held, pct_bp | qty) -> Result<i64, Refusal>`: round down, reject zero, never above held.
- `remaining_to_sell(accepted_start_qty, desired_residual_qty, held_now, pending_exit) -> i64`: scenario 16
  (held 900 → 150; held 700 → 0). Never negative, never more than `held_now - pending_exit`.
- `close_all(held, pending_exit, working_entry) -> ClosePlan { cancel_entry: bool, sell: i64 }`; held 0 with
  no working entry is `AlreadyFlat`.
- `is_stale(command_epoch, controller_epoch) -> bool`.
- `split_by_bps(qty, &[bps]) -> Vec<i64>`: integer arithmetic, odd shares to the last stage.

**B1.** Check first: `crates/brokers/src/alpaca_data.rs:189-195` already handles a refused feed. Add only
what is missing: a response or stream acknowledgement that names a feed other than the one requested is
`BrokerError::Scope`, never data. No SIP work.

**SIM1.** Check first: `crates/sim/src/exchange.rs:45` already has `fill_after_cancel` and partial fills. Add
only what the three tests need (most likely a scripted stop fill price below the trigger).

### Wave 2 (after W0 and wave 1 merge; 4 agents in parallel)

| Id | Goal (spec §) | Paths owned | Failing tests first | Accept | Size |
|---|---|---|---|---|---|
| **S1** | Archive the whole selection funnel: scan "no", per-pair codes, and the candidates of runs that did start (§5, 20 DoD). This replaces the pending "shadow book option 1" idea. | `crates/storage/src/{funnel,market_runs}.rs`; `crates/storage/tests/funnel.rs`; `services/account-worker/src/market_scan.rs`; `services/account-worker/tests/market_scan.rs` | A scan "no" leaves one row with the pair codes; the same outcome on the next bar leaves none; a changed code leaves a second row; a started run's row carries `run_id` and every pair; rows of another tenant are invisible as `desk_worker` | `cargo test -p storage --locked funnel`; `cargo test -p account-worker --locked market_scan` | M |
| **S2** | Persist the risk decision with the binding limit and every intermediate number, also when denied; emit `risk.rejected` (§7, 13) | `crates/storage/src/{risk_decision,research,market_proposal,admission,decisions}.rs`; `crates/storage/tests/risk_decision.rs` | A sized proposal stores a row whose `caps` equal R1's; a gate refusal stores `authorized=false` with the gate code and still the caps; `risk.reserved` carries `binding` and `caps`; two seed-42 replays still give identical events; proposal digests of every existing vector are unchanged | `cargo test -p storage --locked risk_decision`; `cargo test -p storage --locked`; `cargo test -p desk-api --locked trading` | M |
| **S3** | Missed-opportunity ledger and an explicit entry cap and entry expiry at send time (§3B, 6, 8, 16E-13) | `crates/storage/src/{missed,dispatch}.rs`; `crates/storage/tests/missed.rs`; `services/account-worker/src/dispatch.rs` | `rust-design.json#skipped_price`: limit 50.02, slippage 10 bp, ask stays 50.10 → nothing is sent on any attempt; when the intent expires there is exactly one `SKIPPED_PRICE` row with `refusals >= 1`, one `entry.skipped` on the trace, the reservation is released and exposure is zero. If the ask comes back inside the tolerance before expiry the entry sends and no row is written. An intent that expires with no quote refusal records `ENTRY_EXPIRED`. Exits and cancels are never held back | `cargo test -p storage --locked missed`; `cargo test -p account-worker --locked dispatch` | M |
| **S4** | Operator position commands, paper only (§16C, 16D, 16F, 16G) | `crates/storage/src/{position_commands,agent_exit}.rs`; `crates/storage/tests/position_commands.rs`; `services/desk-api/src/routes/position_commands.rs`; `services/desk-api/src/trading/position_commands.rs` (tests) and its one `mod` line in `trading/mod.rs` | Scenarios 06, 07, 10 (`AlreadyFlat`), 16 (both branches), 17, 18 from `rust-design.json#operator`; a live episode is 403 `LIVE_DISABLED`; `TakeControl` bumps the epoch and a later agent exit is refused; the supervisor's stop and time stop still fire under human control | `cargo test -p storage --locked position_commands`; `cargo test -p desk-api --locked trading` | L |

Details:

**S1.**
- `would_qualify` keeps its signature (three test doubles implement the port). Add a sibling
  `pub async fn evaluate_for_scan(...) -> Result<ScanVerdict, StorageError>` returning `{ qualified,
  reason_code, pairs, inputs }` from the same shared `evaluate`, still in the READ ONLY snapshot. Add a port
  method `archive(...)` with a default no-op body so the doubles keep compiling. The scan writes the row in
  its own short transaction after the verdict.
- Key rows on mandate, symbol, session date and bar (store `scan_key` beside them). Insert only when `codes_digest` (sha256 of the sorted
  `strategy_version:code` list plus `qualified`) differs from the latest row of that mandate, symbol and
  session date. Worst case is one row per mandate, symbol and minute (about 39,000 a day for 100 symbols);
  the normal case is a handful per symbol per day. State the measured count in the report.
- A started run writes its row inside `start_in_tx` with `run_id` (this is the candidate record of a traded
  run; `desk.candidate_score` and `research.rs` are not touched).

**S2.** Call `risk::explain_long` next to the existing `size_long` call sites
(`crates/storage/src/research.rs:636`, `crates/storage/src/market_proposal.rs:264`) and record the row in the
same transaction that writes the decision or the abstention. A refusal must commit its row (see how
`agent_exit.rs` commits a refusal line before answering with an error). Record only at the sites that write a
decision or a refusal, never inside sizing code that `size-preview` also reaches (a preview stores nothing).
The Market abstention is written in `crates/storage/src/market_runs.rs:1246`, which is S1's file: if a Market
denial needs a call there, do not edit it; report the exact one-line call and the lead applies it after S1
merges.

**S3.**
- The entry cap is the decision's existing `limit_price`; the tolerance is the mandate's existing
  `max_slippage_bp`. Nothing new is added to the proposal. Map the existing `local:*` codes of
  `entry_quote_refusal` (`crates/storage/src/dispatch.rs:500-523`) to the ledger codes.
- **Two expiries, never a third.** "Entry expiry" is the existing intent expiry (`reserve_entry`'s
  `p_expiry`, wall clock). The decision expiry stays sim time and is checked only in T1. S3 records the skip
  when the intent expiry passes unsent; it does not change how either expiry is computed.
- Today a refused entry is **held, not dropped**: `refuse_tx` (`crates/storage/src/dispatch.rs:1110-1119`)
  closes the attempt as `rejected` with the `local:*` status and gives the command back to the queue; the
  worker retries until `recheck` disposes of the expired intent (`services/account-worker/src/dispatch.rs:91-94`).
  Keep that. Write the ledger row where the expired or revoked entry is disposed of, with the last `local:*`
  status of its attempts and their count. Emit `entry.skipped` once per intent, at the same point.
- Entry expiry against the time stop (App A): no check is added. On a Market run the time stop is counted
  from the entry fill (`time_stop_after_entry_minutes`, resolved in `crates/execution/src/exit_resolve.rs:189`),
  so it cannot precede the entry expiry.

**S4.**
- Reuse the supervisor's path exactly as `agent_exit.rs` does: `positions::insert_reducing`, `clamp_exits`,
  `protect`. An operator command only ever reduces. No compensating buy exists.
- Immediate close only. A sell limit with a user expiry (scenario 09) is left out (section 4).
- Serialise on the account writer: the command and broker fills go through the same fenced transaction.
- The route requires the existing scope `risk:flatten`. No new scope.
- Under `controller = 'human'` only discretionary agent exits are refused. Stops, targets, the time stop
  and account flatten are untouched.
- `position_commands.rs` must not edit `positions.rs`; if a helper is not `pub(crate)`, report it.

### Wave 3 (after wave 2; 5 agents in parallel)

| Id | Goal (spec §) | Paths owned | Failing tests first | Accept | Size |
|---|---|---|---|---|---|
| **API1** | Read endpoints for the funnel and missed opportunities (§13, 20 DoD) | `services/desk-api/src/routes/funnel.rs`; `services/desk-api/src/research/funnel.rs` (tests) and its one `mod` line in `research/mod.rs`; read functions only in `crates/storage/src/{funnel,missed}.rs` | Lists are tenant-scoped as `desk_api`, cursor-paged, money as strings | `cargo test -p desk-api --locked research` | S |
| **G1** | Performance report: wins / closed positions with breakevens in the denominator, C1's lower bound, eligible opportunities, fill rate, abstention rate; paper, shadow and live kept apart (§17) | `crates/storage/src/summary.rs`; `services/desk-api/src/routes/economics.rs`; `services/desk-api/src/economics/**` | Against `rust-design.json#win_rate`; a mandate with no closed trade reports nulls, never zero-division | `cargo test -p desk-api --locked economics` | M |
| **UI1** | Opportunities screen lists passed-on candidates with their reason | `apps/desk-web/src/**` except `api/schema.d.ts` and `styles/**` (the only web WP of this plan; expected files: `screens/opportunities.tsx`, `screens/desk/OppRows.tsx`, `api/client.ts`, one handler under `mocks/handlers/`, a test) | Renders funnel rows with the mock's `opp` row and the `Skipped` state (mock lines 784–798); parity test unchanged | `cd apps/desk-web && pnpm test && pnpm typecheck` | S |
| **UI2** | Room tape shows `entry.skipped`, `risk.rejected` (with the binding limit in the detail text) and `operator.command` as existing `Gate` and `Answered` rows | `crates/storage/src/runs_room.rs`; `contracts/test-vectors/room.json` is **not** edited (new kinds get their own test) ; `crates/storage/tests/room_rust_design.rs` | Each new event maps to an existing tape kind (mock line 868 "Entry blocked", 883 "You cancelled"); no new class, no new DOM | `cargo test -p storage --locked room` | S |
| **AC1** | End-to-end acceptance on the existing `earnings-session` fixture and simulator (no new fixture): after one paper run the funnel row, the risk decision with its binding limit and the trace line exist; a held entry ends as one missed-opportunity row; operator commands `TakeProfitPercent`, `CloseAll`, a repeat with the same key, and a worker restart between acceptance and fill | `tests/acceptance/tests/rust_design_tape.rs` (tests only) | Assert the 16G invariants (one position, realized means filled, no duplicate order, flat only when reconciled) with the fixture's own prices. The spec's dollar figures are proven in L1 and SIM1, not here | `cargo test -p acceptance --locked rust_design_tape` (sole builder) | L |

UI1 and UI2 claim reuse of existing Ennead classes. Each implementer cites the mock line for every element
in the report before building; if an element has no match, stop and move it under D3.

After each wave: Fable reviews the merged diff (`/code-review`), then `make ci` once, as the sole builder.

### Packages waiting on a decision (not started)

| Id | Needs | What it would build |
|---|---|---|
| T1 | D1 (b) or (c) | Trigger hold in dispatch, same-minute-median RVOL and opening-range features, an `entry` manifest block, a new opening-range version (must meet #9 and be approved by a person) |
| P1 | D2 (b) | `PositionFrame`, exit-policy registry in Rust, `exit-intents` endpoint with position generation, several reduce-only intents per episode, paper Market runs (`0047`) |
| U1 | D3 | Take profit / Close position / Take control controls and the position-agent panel |
| O1 | D4 (b) | Operator commands on live episodes |
| F1 | D5 (b/c) | SIP stream, LULD and status channels, comparison feed |
| E1 | D6 (b/c) | EDGAR or consensus evidence tools |
| M1 | D7 (b) | Full crew on paper Market runs within the §9 budget |
| W1 | D9 (b) | Win-rate bound as a second approval condition |
| K1 | D10 (a/b) | Sector map and sector cap (`0048`) |

### Ownership table for this plan (W0 appends it to `ownership.md`)

| Path | Wave 1 | Wave 2 | Wave 3 |
|---|---|---|---|
| `contracts/test-vectors/rust-design.json` | L0 (lead) | RO | RO |
| `contracts/**` (rest), `db/migrations/0043`–`0046`, `crates/domain/src/{events,enums}.rs`, `crates/storage/src/lib.rs`, `services/desk-api/src/routes/mod.rs`, `apps/desk-web/src/api/schema.d.ts` | W0 | RO | RO |
| `crates/risk/**` | R1 | RO | RO |
| `crates/execution/**` | X1 | RO | RO |
| `crates/ledger/tests/rust_design_tape.rs` | L1 | RO | RO |
| `crates/calibration/**` | C1 | RO | RO |
| `crates/brokers/**` | B1 | RO | RO |
| `crates/sim/**` | SIM1 | RO | RO |
| `services/research-worker/tests/eval/**` | PY1 | RO | RO |
| `crates/storage/src/funnel.rs` | W0 stub | S1 | API1 (reads) |
| `crates/storage/src/market_runs.rs`, `services/account-worker/src/market_scan.rs`, `services/account-worker/tests/market_scan.rs` | RO | S1 | RO |
| `crates/storage/src/{risk_decision,research,market_proposal,admission,decisions}.rs` | W0 stub / RO | S2 | RO |
| `crates/storage/src/missed.rs` | W0 stub | S3 | API1 (reads) |
| `crates/storage/src/dispatch.rs`, `services/account-worker/src/dispatch.rs` | RO | S3 | RO |
| `crates/storage/src/{position_commands,agent_exit}.rs`, `services/desk-api/src/routes/position_commands.rs`, `services/desk-api/src/trading/position_commands.rs` | W0 stub / RO | S4 | RO |
| `services/desk-api/src/routes/funnel.rs`, `services/desk-api/src/research/funnel.rs` | W0 stub | RO | API1 |
| `crates/storage/src/summary.rs`, `services/desk-api/src/routes/economics.rs`, `services/desk-api/src/economics/**` | RO | RO | G1 |
| `apps/desk-web/src/**` except `api/schema.d.ts`, `styles/**` | RO | RO | UI1 |
| `crates/storage/src/runs_room.rs` | RO | RO | UI2 |
| `tests/acceptance/tests/rust_design_tape.rs` | n/a | n/a | AC1 |
| New `crates/storage/tests/*.rs` | creator | creator | creator |

---

## 4. Deliberately not planned

| Item (§) | Why |
|---|---|
| New crates and integer micros (§12, 13) | Conflicts with the Decimal invariant and the `Cargo.toml` rule (D8); no gain |
| Separate market-gateway process, Parquet/object store, bounded-queue journal (§2, 3B) | One paper account on IEX polls; nothing measured says it is needed |
| Latency percentiles and SLO dashboards (§3B, 15) | Meaningless without a tick stream (D5) |
| Feed gap repair and delay-injection study (§3C) | Needs the trigger playbook (D1) and SIP (D5) |
| Firm pool, risk envelopes, 125M-user scale path (§7, 19, App B) | One account; the spec itself calls these load-test inputs |
| Stat-arb pair strategy (§18) | Short selling is out of scope (finding-edge §12, 2026-12-03); long-only release |
| A fixture session with the spec's own prices ($50.00 range high and so on) (§16) | `fixtures/**` and `FixtureId` are frozen reference data; the arithmetic is proven in L1 and SIM1 |
| A stored "stress exceedance" record for a gap loss beyond the planned loss (§16, scenario 05) | The receipt already shows planned stop, fill and loss; the spec uses the record to feed research, which is frozen (D1) |
| Stress as a sizing cap on intraday versions (§7, scenario 12) | Today intraday stress is a gate that refuses (`crates/risk/src/gates.rs:45`), the cap exists for overnight versions only; changing intraday sizing changes every golden vector. R1 explains the cap where it applies |
| A check that the exit deadline is after the entry expiry (App A) | True by construction on Market runs (time stop counts from the fill); see S3 |
| Net-exposure cap (§7) | Long only, so net equals gross, which is already capped (#10) |
| Passive posting and order slicing (§8) | The spec says "separately qualified policy"; no evidence yet |
| Native OCO/bracket orders (§8) | Spec says only after certification; the supervisor's own exits work |
| Sell limit with user expiry, "I manage remainder" hand-back flows (§16D scenario 09) | Needs an exit order type the supervisor does not issue today; revisit after S4 |
| `ExitDue` as a named state for a halt at the deadline (§6, 14, 16E-15) | Halted quotes already block sends; a new state changes the order state machine for a rare case |
| Episodic memory and hybrid retrieval (§11) | No closed-trade history worth retrieving yet |
| Robinhood MCP facade (§8) | Robinhood live stays refused (CLAUDE.md) |
| Dual authorization for raising live limits (§15) | Needs a second person; any limit change already re-locks |
| Massive comparison feed (§3A) | Paid; D5 |
| Changing the §9 limits to 4 tool rounds / 90 s | The spec calls them proposed; current limits (8 turns, 120 s) apply only to fixture team runs |
| Wiring `ensemble`, `scout.py` | Not asked for by the spec; unused code stays unused |
| Any change to a live gate, the two expiries, `Proposal`/`ExitPolicy` shape or an existing manifest | Invariants |

---

## 5. Golden numbers (`contracts/test-vectors/rust-design.json`, copied by L0)

All from the spec's synthetic fixtures. Money and prices are 2 dp strings; quantities are integers.
`fees` is the spec's assumed total for the round trip.

```json
{
  "source": "Rust design for an AI trading desk, 2026-12-03, sections 6, 7, 16, 16A-16G, 17",
  "sizing": [
    { "name": "planned_loss_binds",
      "input": { "allocation_available": "100000.00", "fee_reserve": "10.00", "entry_limit": "50.02",
        "stop_trigger": "49.62", "adverse_execution_per_share": "0.08", "planned_loss": "480.00",
        "liquidity_cap_qty": 100000, "exposure_cap_qty": 100000, "sizing_ceiling_qty": 100000, "lot_size": 1,
        "stress_exit_price": "49.30", "expected_entry_price": "50.02", "fee_per_execution": "0.00",
        "expected_executions": 3, "expected_model_cost": "0.00", "other_allocated_cost": "0.00" },
      "stress_cap_qty": null,
      "expect": { "quantity": 1000, "binding": "planned_loss", "loss_per_share": "0.48",
        "caps": { "cash": 1999, "planned_loss": 1000, "liquidity": 100000, "exposure": 100000, "ceiling": 100000 },
        "cash_reservation": "50030.00", "planned_loss_at_stop": "480.00", "stress_loss": "720.00" } },
    { "name": "stress_binds", "input": "same as planned_loss_binds",
      "stress_cap_qty": 400, "stress_cap_from": { "stress_budget": "500.00", "stress_loss_per_share": "1.25" },
      "expect": { "quantity": 400, "binding": "stress",
        "caps": { "cash": 1999, "planned_loss": 1000, "liquidity": 100000, "exposure": 100000, "ceiling": 100000, "stress": 400 } } },
    { "name": "zero_size_still_explains", "input": "same as planned_loss_binds, with planned_loss 0.40",
      "stress_cap_qty": null,
      "expect": { "quantity": 0, "error": "ZERO_SIZE", "binding": "planned_loss",
        "caps": { "cash": 1999, "planned_loss": 0, "liquidity": 100000, "exposure": 100000, "ceiling": 100000 } } }
  ],
  "allocation": [
    { "quantity": 1000, "bps": [5000, 5000], "expect": [500, 500] },
    { "quantity": 1001, "bps": [5000, 5000], "expect": [500, 501] },
    { "quantity": 400,  "bps": [5000, 5000], "expect": [200, 200] }
  ],
  "skipped_price": { "limit": "50.02", "stop_trigger": "49.62", "bid": "50.08", "ask": "50.10", "max_slippage_bp": "10.00",
    "drift_bp": "15.99", "expect": { "local_status": "local:slippage_exceeded", "code": "SKIPPED_PRICE", "sent": false, "exposure": 0 } },
  "scenarios": [
    { "id": "01", "buys": [[500, "50.00"], [500, "50.02"]], "sells": [[500, "50.60"], [500, "51.00"]],
      "fees": "10.00", "avg_entry": "50.01", "cash_paid": "50010.00", "proceeds": "50800.00", "gross": "790.00", "net": "780.00" },
    { "id": "02", "buys": [[1000, "50.01"]], "sells": [[500, "50.60"], [500, "50.68"]], "fees": "10.00", "gross": "630.00", "net": "620.00" },
    { "id": "03", "buys": [[1000, "50.01"]], "sells": [[500, "50.60"], [500, "50.90"]], "fees": "10.00", "gross": "740.00", "net": "730.00" },
    { "id": "04", "buys": [[1000, "50.01"]], "sells": [[1000, "50.08"]], "fees": "10.00", "gross": "70.00", "net": "60.00", "exit_reason": "TIME_LIMIT" },
    { "id": "05", "buys": [[1000, "50.01"]], "sells": [[1000, "49.30"]], "fees": "10.00", "gross": "-710.00", "net": "-720.00",
      "stop_trigger": "49.62", "planned_loss": "480.00", "gross_loss_beyond_planned": "230.00" },
    { "id": "06", "buys": [[1000, "50.01"]], "sells": [[100, "50.73"], [150, "50.71"], [750, "50.88"]], "fees": "10.00",
      "human_gross": "177.00", "agent_gross": "652.50", "gross": "829.50", "net": "819.50", "preview_gross_at_bid_50_74": "182.50" },
    { "id": "07", "buys": [[1000, "50.01"]], "sells": [[500, "50.60"], [500, "50.70"]], "fees": "10.00", "gross": "640.00", "net": "630.00" },
    { "id": "08", "buys": [[1000, "50.01"]], "sells": [[500, "50.60"], [200, "50.70"], [300, "50.66"]], "fees": "10.00", "gross": "628.00", "net": "618.00" },
    { "id": "12", "buys": [[400, "50.01"]], "sells": [[200, "50.60"], [200, "51.00"]], "fees": "4.00", "gross": "316.00", "net": "312.00" },
    { "id": "14", "buys": [[1000, "50.01"]], "sells": [[500, "50.60"], [500, "50.55"]], "fees": "10.00", "gross": "565.00", "net": "555.00" },
    { "id": "17", "buys": [[400, "50.01"], [100, "50.01"]], "sells": [[500, "50.40"]], "fees": "5.00", "gross": "195.00", "net": "190.00" }
  ],
  "operator": [
    { "id": "06-resolve", "held": 1000, "action": "TakeProfitPercent", "percent_bp": 2500, "expect": { "qty": 250, "desired_residual": 750 } },
    { "id": "zero-result", "held": 3, "action": "TakeProfitPercent", "percent_bp": 2500, "expect": { "refused": true } },
    { "id": "16a", "accepted_start": 1000, "desired_residual": 750, "held_now": 900, "pending_exit": 0, "expect": { "sell": 150 } },
    { "id": "16b", "accepted_start": 1000, "desired_residual": 750, "held_now": 700, "pending_exit": 0, "expect": { "sell": 0, "status": "Completed", "remaining": 700 } },
    { "id": "10", "held": 0, "working_entry": false, "action": "CloseAll", "expect": { "status": "AlreadyFlat", "sell": 0 } },
    { "id": "17", "held": 400, "working_entry": true, "action": "CloseAll", "late_entry_fill": 100, "expect": { "cancel_entry": true, "total_sold": 500, "flat": true } },
    { "id": "18", "held": 500, "action": "CloseAll", "same_key_twice": true, "expect": { "orders_added_by_repeat": 0, "same_receipt": true } }
  ],
  "win_rate": [
    { "wins": 60, "closed": 100, "z_one_sided_95": "1.64485363", "expect": { "rate": "0.60", "wilson_lower_bound_6dp": "0.517810", "above_half": true } },
    { "example": "nine wins of 1.00, one loss of 15.00", "wins": 9, "closed": 10, "expect": { "rate": "0.90", "net": "-6.00" } }
  ]
}
```

Scenario 09 (sell limit, 80 of 200 filled, +64.80) and scenario 15 (halt) are in the spec but not in this
file, because the work that would use them is not planned (section 4).
