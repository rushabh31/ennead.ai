# Agent Trading Desk: system design

Date: 2026-11-30 · Status: approved for implementation · Owner: lead architect
Inputs: `docs/requirements/specification.md` (authoritative, 19 chapters), `docs/requirements/appendix/*`, `docs/requirements/Vector-Trading-Desk.html` (UI, split into `docs/requirements/ui-reference/`).
Companion files: implementation plan `docs/superpowers/plans/2026-11-30-agent-trading-desk.md`, ownership map `docs/superpowers/plans/ownership.md`, shared contracts `contracts/`.

---

## 1. Intent

Build the Agent Trading Desk end to end on one machine: a multi-agent research desk that finds an opportunity, ranks strategies with a deterministic Rust scorer, sizes a whole-share long under a user mandate, gets approval (or acts under mandated paper authority), executes on a paper venue, supervises the position with deterministic exit rules, books every fill once in a balanced ledger, and produces a trade receipt that `check_receipt.py` accepts. The user sees all of it in the Vector UI, ported pixel-for-pixel and wired to the backend. On a fresh install the screens show exactly the prototype's numbers because those numbers are seeded server data.

## 2. Goals and non-goals

### Goals (release gates A, B, C plus the locally testable parts of D and E)
1. **Gate A, reproducible local paper.** `deskctl init`, compose up, synthetic feed, deterministic strategy, ledger, receipt, backup and clean restore. Two replays with seed 42 produce identical economic events. No credentials are needed.
2. **Gate B, agent research desk.** Point-in-time ingest (knowledge time), two-stage ranking, strategy registry, a bounded LangGraph graph with a PostgreSQL checkpointer, Agent Room, six provider adapters (OpenAI, Anthropic, Google, OpenRouter, Ollama, Groq) plus custom, and an offline fixture provider. Schema, retry, cost, unsupported-setting and fallback fixtures pass. A baseline / news-analyst / full-team comparison is published in the Evaluation lab.
3. **Gate C, broker paper.** An Alpaca paper adapter and a Robinhood MCP adapter, both tested against mock servers. Reconciliation of cash and quantity across partial, cancel and unknown sequences. A distinct paper namespace and reconcile-on-restart.
4. **D/E local parts.** Approval with digest and expiry, mandated paper execution, pause / cancel / flatten as distinct actions, writer-epoch fencing, egress disabled after restore until reconcile and operator confirmation.
5. **UI.** The Vector prototype ported as is: same CSS file byte-for-byte, same DOM structure, classes, copy, routes, breakpoints and interactions. States the spec requires and the prototype lacks are added in the same visual language and never alter existing elements.

### Non-goals (explicitly out)
- Any live order. Live is hard-disabled at four layers: the DB CHECK on `desk.account`, the T1 gate `LIVE_DISABLED`, the API (403), and the worker gateway allowlist.
- Gate F (global cells, regional capacity leases, identity directory, Kafka, ClickHouse, Redis, multi-region DR). Interfaces stay cell-compatible (section 13.3).
- Real broker or LLM credentials, hosted identity (OIDC, passkeys), commercial and legal work.

## 3. Constraints

| Constraint | Consequence |
|---|---|
| Stack fixed by the spec | Rust stable (1.100 installed) with Tokio, Axum 0.8, SQLx 0.8 (checked queries) and Serde. Python 3.13 with Pydantic 2, LangGraph 1.x and `langgraph-checkpoint-postgres`. React 19 + TypeScript 5.9 + Vite. PostgreSQL 16. Docker Compose. |
| macOS arm64, 10 cores, 16 GB, Docker VM 11.7 GB | One Compose stack stays under 4 GB. amd64 images are built with buildx but verified only by `docker buildx build` (no emulated run, see section 15). |
| No LLM keys | The fixture provider is the default and runs every graph path offline. Real adapters are exercised only against recorded/mocked HTTP. |
| Parallel Sonnet agents with zero context | Contracts are frozen before Wave 1. Each task owns disjoint paths. The schema is frozen in Wave 0. Shared primitives (domain types, trace append, scoped transactions) ship complete in Wave 0. |
| "Exact as is" UI | `styles.css` is copied verbatim and checked by sha256. Components emit the same markup as `app.js` template strings. Playwright screenshot parity is measured against the prototype itself. |

## 4. Approaches considered

**A. Simulated session clock: server-paced versus client-paced.**
- *Client-paced (prototype style).* The server finishes a fixture run instantly and the browser reveals bars on a timer. This is simple, but the account state is ahead of the UI (Desk shows Closed while the tape shows a partial fill), the "Partial fill" desk notice never appears, and approval would happen after the fact.
- *Server-paced (chosen).* Each fixture run has a `run_clock` row (bar 0–23). The account worker's session driver advances it at `pace_ms/speed` and processes each bar to quiescence: simulator fills, then booking, then supervision, then dispatch. Research events carry a `display_bar` and are released to SSE when the clock reaches it. Pause and speed act on the server clock. Replay of a finished run happens in the client only. With `pace_mode=instant` the same driver runs as fast as possible, deterministically. That is the Gate A replay mode.

**B. Internal transport: gRPC/Protobuf (spec chapter 2) versus versioned JSON/HTTP.**
- gRPC adds tonic, prost, protoc and grpcio, plus a second schema language, for one internal consumer.
- *Chosen:* `/internal/v1` JSON on the same Axum process, guarded by a service token and the internal Docker network. It is specified in `contracts/openapi/internal.v1.yaml`. This is a recorded deviation (C-12). Payloads are transport-neutral.

**C. UI port: embed `app.js` as is versus a React re-implementation with identical markup.**
- Embedding keeps parity trivially, but it cannot be "React + TypeScript wired to a typed API". It also keeps localStorage state and client-only economics, which the spec forbids (tokens in browser storage, UI computing fills).
- *Chosen:* a React 19 component tree that renders the same HTML as each template function. Hash routing (`#desk`, …) is kept because the prototype uses it. `styles.css` is imported verbatim. A small store holds server state. A typed client is generated from OpenAPI. Parity is enforced by Playwright screenshots and DOM-text diffs against the prototype file.

**D. Who emits the 16 tape events.** Options were all-Rust (fabricating agent outputs) or all-Python (the model would drive fills). *Chosen:* split by fact owner. Research roles (Python) emit bars 2–10, 15 and 23. The gateway and simulator (Rust) emit 11, 12, 13, 20 and 23. The deterministic supervisor (Rust, role 7 lane) emits 19 and 22. A model's text never advances a trade (spec 19.8).

**E. Seeding the fresh-install state.** Options were static SQL inserts of a finished-looking run, or running the real pipeline. *Chosen:* the seed creates tenant, accounts, mandate, providers and profiles with SQL, then **starts R-1042 through the normal run path** with `pace_mode=seed`. The run moves at instant pace until it awaits approval, then streams at 1.8 s/bar. The research worker produces real checkpoints, so approving R-1042 resumes a genuine graph. The cost is that the seeded state appears a few seconds after the stack starts (parity tests wait for `Review ready`).

## 5. Architecture

```
 Browser (apps/desk-web, React)                      deskctl (host CLI, HTTP + docker)
        │  cookie session, REST + SSE                       │ bearer token
        ▼                                                   ▼
 ┌──────────────────────────── desk image: `deskctl serve` (services/desk-api) ─────────────────┐
 │ /v1 public routes ── auth/scopes ── RLS-scoped tx ── storage::* ── trace NOTIFY → SSE hub     │
 │ /internal/v1 (service token) ── market/features/strategy/risk (pure crates) ── decisions/T1   │
 │ serves built UI from /usr/share/desk/web                                                      │
 └───────────────▲─────────────────────────────────────────────────────────────▲────────────────┘
                 │ JSON/HTTP (book network)                                    │ PostgreSQL 16
 ┌───────────────┴──────────────┐      ┌───────────────────────────────────────┴───────────────┐
 │ research image:               │      │ desk image: `deskctl worker --gateway simulator`        │
 │ `research-worker --provider   │      │ (services/account-worker)                               │
 │  fixture` (Python, LangGraph) │      │ writer lease+epoch ─ session driver (run_clock) ─       │
 │ jobs (SKIP LOCKED) ─ graph ─  │      │ T2 dispatch ─ brokers::{Simulator,AlpacaPaper,RhMcp} ─  │
 │ model gateway (fixture + 6)   │      │ T3 booking ─ supervisor ─ reconciler ─ T4 settlement    │
 │ checkpointer schema `research`│      └─────────────────────────────────────────────────────────┘
 └──────────────────────────────┘
```

Process identities: `desk_api`, `desk_worker` and `desk_research` DB roles, plus the migrator (owner). The research worker has no broker token, no cash access and no intent dispatch (DB grants: `research_job` select/update plus its own schema; every other effect goes through the internal API).

## 6. Module boundaries

Repository layout follows spec section 19.2 exactly:

| Path | Kind | Responsibility | Depends on |
|---|---|---|---|
| `crates/domain` | lib | IDs, Decimal/Money/Price/Quantity, Environment, enums (RunStatus, OrderState, RoleKey, TapeKind, GateCode), EventEnvelope, Proposal, canonical digest, Clock trait, error codes. No IO and no DB driver. | serde, rust_decimal, uuid, chrono, sha2 |
| `crates/market` | lib | Fixture session loader, security master, calendar, evidence knowledge-time filter, syndication resolve, snapshot freeze + manifest digest, marks | domain |
| `crates/features` | lib | spread_bp, dollar volume, ATR, volatility, trend slope from immutable bar windows, warm-up checks | domain, market |
| `crates/strategy` | lib | Manifest load and digest verify, Stage-1 screen, Stage-2 pair scoring, ranking, tie-breaks, rejection codes, baseline proposal builder | domain, market, features |
| `crates/risk` | lib | `size_long`, `evaluate_gates` (exact messages), stress, policy defaults | domain |
| `crates/execution` | lib | Pure order reducer (state machine), protection planner, flatten planner | domain |
| `crates/brokers` | lib | `BrokerAdapter` trait, typed envelopes and errors, SimulatorAdapter, AlpacaPaperAdapter, RobinhoodMcpAdapter, conformance harness | domain, sim, execution |
| `crates/sim` | lib | Seeded deterministic paper exchange (fill schedule, market-at-next-close, stops, splitmix64 PRNG) | domain, market |
| `crates/ledger` | lib | Journals, postings, FIFO lots, usage cost, allocation, receipt projection | domain |
| `crates/storage` | lib | Pool, migrations (`MIGRATOR`), RLS-scoped tx, trace append, activity, idempotency (Wave 0), plus per-area repositories and transactions T1–T4 (Wave 1) | domain, pure crates (market, features, strategy, risk, execution, ledger), sqlx |
| `services/desk-api` | lib | Axum router, auth, SSE hub, handlers per area | storage + pure crates + brokers (capabilities) |
| `services/account-worker` | lib | Writer lease, session driver, T2/T3/T4, supervisor, reconciler | storage, brokers, execution, ledger, risk, sim |
| `apps/deskctl` | bin `deskctl` | serve / worker / migrate / health (in container), init / doctor / replay / receipt / reconcile / backup / restore (host) | desk-api, account-worker, storage, reqwest |
| `services/research-worker` | Python pkg | Job lease, LangGraph graph, model gateway, context builder | internal API only |
| `apps/desk-web` | React app | Vector UI | public OpenAPI |
| `contracts/` | data | OpenAPI, JSON Schemas, AsyncAPI, test vectors, examples, reference DDL | none |

Dependency rule (spec 19.2): reducers and scorers take explicit time, snapshot and configuration and return decisions or transitions. Only `storage` touches SQL. Only `brokers` touches venues. Nothing in `domain` reads the wall clock.

## 7. Data model

The authoritative DDL is `contracts/db/schema.sql`, split into migration families 001–006 (spec 19.5). Key decisions:

- **Tenancy and RLS.** Every private table has `tenant_id`, `ENABLE` + `FORCE ROW LEVEL SECURITY` and a policy on `desk.current_tenant()`. That value is set by `SET LOCAL desk.tenant_id` inside a transaction opened by `storage::tx::scoped(pool, tenant)`. App roles are non-owners without BYPASSRLS. Pre-tenant lookups (session, setup token) and cross-tenant worker discovery use narrow `SECURITY DEFINER` functions that return IDs only.
- **Global, read-only tables.** `strategy_version`, `evidence_item`, `mark` and `snapshot`/`feature_window` (rights-tagged synthetic data) are loaded by the migrator from `fixtures/` and `strategies/`.
- **Account admission state.** `desk.account(available_usd, reserved_usd, writer_epoch, paused, pause_epoch, egress_enabled)` plus `desk.mandate_allocation` per mandate. Cash = available + reserved. The ledger is the economic source of truth, and the reconciler asserts that `account.available + account.reserved == Σ cash:broker:trade_date postings` (the opening journal is created idempotently by `storage::ledger::ensure_opening`, which `ledger_cash` calls first, so a fresh account never shows a false break). T3 moves the mandate allocation by the same amounts as the account (buy consumes reserved, terminal entry releases the remainder, sell credits `qty*price − fee`). After the fixture trade the seeded allocation is 2077.40, which equals the receipt's `broker_cash_after_fills`.
- **Two expiries.** The decision expiry (`decision.expires_at`, sim time for fixture runs) is checked only by T1, against the run clock. The intent expiry (`order_intent.expires_at`, the `p_expiry` of `reserve_entry`, which compares with `clock_timestamp()`) is always wall clock: `now + 24 h` for simulated-clock runs. Passing the sim decision expiry (2026-11-20 15:11 UTC) to `reserve_entry` would reject every fixture approval.
- **Research job queue.** `desk.research_job` is the one tenant-bearing table without RLS. It is a cross-tenant service queue leased by `desk_research` (SELECT/UPDATE only). Job effects go through `/internal/v1` with the job's tenant.
- **Append-only.** App roles have no UPDATE on `activity`, `trace_event`, `pause_event`, `journal_transaction`, `posting` or `lot_match` (contract DDL).
- **Appendix slice.** `desk.reserve_entry` keeps the appendix parameters, checks and error text. It adds trailing `p_mandate, p_run, p_decision_id, p_gateway` and the mandate-allocation check. It writes `order_intent` (which generalises `entry_intent`), `risk_reservation` and `outbox`. The verbatim appendix `core.sql` is kept in `db/reference/` and is tested in a scratch DB.
- **Ledger.** `journal_transaction(source_key UNIQUE)` with `posting` rows, balanced per currency by a deferred constraint trigger. FIFO `lot`/`lot_match`. The account vocabulary and the fixture journals are in `contracts/test-vectors/accounting.json`.
- **Trace.** `trace_event` has a per-run `seq` allocated from `workflow_run.last_seq` under row lock, `UNIQUE(run, producer, producer_key)` for idempotent producers, and typed display columns for the candle tape. `pg_notify('desk_trace')` fans out to the SSE hub.
- **Usage.** `usage_budget` (run and day, CHECK settled+reserved ≤ limit), `usage_reservation` and `usage_attempt` (raw usage persisted before normalisation, mutually exclusive token buckets, finality).
- **Receipts.** `receipt_revision` (provisional, then final) with watermarks. Adjustments create a new revision and link the adjusting event.

### 7.1 Money and determinism rules
- Decimal everywhere (rust_decimal, Python `Decimal`, TS strings). Wire format: `defs.v1.json#/$defs/Decimal`. Receipt and proposal money uses exactly 2 dp, half-even.
- Canonical digest: sorted-key compact JSON with decimals as strings, then sha256 (vectors in `numeric.json`).
- Simulated time: bar *i* = `session_start + i min`. Every economic fact for fixture runs is stamped in sim time. Replay equality compares `(type, display, payload money/qty, occurred_at)` and ignores IDs and `recorded_at`.

## 8. Process and transaction boundaries

All money transactions run at `SERIALIZABLE` in `storage::tx::scoped`. They retry up to 5 times on SQLSTATE 40001/40P01 with backoff of 10·2ⁿ ms plus jitter, re-reading every check. No network I/O happens inside a transaction.

### T1, accept proposal (`storage::admission::accept`, task B2)
Triggered by `POST /v1/decisions/{d}/approve` (human) or `submitProposal` with `auto_paper` authority (mandate). Steps, in one transaction:
1. Idempotency: look up `(tenant, scope, key)`. If it exists with the same request hash, return the stored response. If the hash differs, return 409. If the decision is already approved, return the prior disposition with `replayed=true` (covers two tabs and reloads).
2. Lock in stable order: `account` → `mandate_allocation` → `mandate` → `decision` → `run_clock` (`SELECT … FOR UPDATE`).
3. Verify: the decision is `pending_approval` (or authority `mandate_authorized`), digest/account/environment match, `run clock now < expires_at` (else 410 EXPIRED and status `expired`), mandate active revision equals `decision.mandate_revision` (else 409 REQUOTE_REQUIRED), account not paused and egress enabled, environment is paper (else 403 LIVE_DISABLED), the worker writer epoch is current, gates pass via `risk::evaluate_gates` (else 422 with the exact message), and `risk::size_long` recomputed on current state equals the proposal quantity and reservation (else 409 REQUOTE_REQUIRED).
4. `SELECT desk.reserve_entry(...)` with `p_expiry` = the wall-clock intent expiry (section 7). This reserves cash at account and mandate level and inserts intent, reservation and outbox `entry.ready`. T1 also refuses while a critical break is open or egress is disabled (409 PAUSED).
5. Insert `approval` (`approved`, or `mandate_authorized` with decision status `auto_authorized`), update `decision.status`, append trace `approval.granted` and `risk.reserved`, enqueue research job `run.resume` (human approval only; the graph interrupts only for `approval_required`), store the idempotency response. For human approval of a fixture run, also set run status `Accepted`, `run_clock.bar = approval_resume_bar (11)`, `awaiting = null`, `pace_mode = stream` (prototype `r.bar = 11`). For mandate authority, leave the clock alone: the driver shows `Review ready` at bar 10 and `Accepted` at bar 11, and T2 claims a fixture entry only once `bar ≥ 11`.

### T2, dispatch (`storage::dispatch`, account worker, task B1)
Claim an outbox row (`FOR UPDATE SKIP LOCKED`, `published_at IS NULL`, lease expired or null). Check `lease_epoch = account.writer_epoch` held by this worker. Insert `dispatch_attempt(outcome in_flight, client_order_id)`, set intent `submitting`, commit. Then the gateway rechecks revocation, pause, intent expiry (wall clock) and the egress flag, and calls `adapter.submit` with a deadline. Outcome transaction: accepted → `acknowledged` plus trace `order.acknowledged` (tape "Entry submitted"); rejected → release reservation; unknown → `submission_unknown`, reservation held, break `unknown_submission`, overlapping actions frozen. On SIGTERM the worker stops claiming and marks its in-flight attempts unknown. Resend happens only after `get_order`/`list_open_orders`/`list_fills` lookups, and only with the same `client_order_id` when `capabilities.idempotent_client_order_id` is true.

### T3, book execution (`storage::booking::book_execution`, task B1; postings from `ledger`, task G)
Insert into `inbox(consumer 'broker.executions', message_key = execution_id)`. If the key exists with the same digest, return the prior disposition and append trace `fill.duplicate` (non-tape). A different digest opens break `conflicting_execution`. Otherwise lock intent, lots and reservation, apply `execution::apply` (filled can never decrease), insert `execution`, post journals through G's single entry point `storage::ledger::post_execution` (entry fill + lot + fee, or FIFO exit with `lot_match` + fee), consume the reservation (`qty*price + fee`), update account and mandate-allocation available/reserved, update `position_episode` and desired protection, and append the tape event from `gateway_tape_templates`. At terminal disposition of an entry, release the remaining reservation. An execution with no local intent goes to the `external_activity` break with journal kind `external_activity`.

### T4, settle receipt (`storage::settlement::settle_receipt`, task G)
Triggered on position close (provisional) and on `submitOutcomeReview` / usage settlement (final). Match usage attempts to the decision, post `model_charge` journals, apply allocations (`ledger::allocate` with shared pool 0.12 and other compute 0.16), compute `ledger::project_receipt`, insert `receipt_revision` (final only when no attempt is `pending` or `in_flight` and, for `full_team` runs only, the outcome review is in; baseline and news_analyst runs have no reviewer), and append `receipt.published`. A late fee or correction posts a compensating journal and a new revision linked through `adjusting_event_id`.

### Session driver (task B1)
For each non-terminal fixture run: `loop { wait pace (0 in instant); if paused or awaiting → sleep; process bar b: sim.on_bar(b) → T3 for each report → supervisor.evaluate(b) (protection replace, exits) → dispatch until outbox empty for this run → write activity rows for tape events at bar b → advance bar }`. A barrier stops the clock from passing bar 9 until the run has a decision or an abstention (`awaiting='decision'`) and holds it at 10 while awaiting approval. A run held at the decision barrier longer than `DESK_DECISION_DEADLINE_SECS` (default 345 = the 45 s research envelope + 300 s worker start grace, measured on the wall clock from the `run.created` event's `recorded_at`) abstains with `DEADLINE`, so a lost research job or a failed baseline submit cannot leave a run stuck. Activity rows for tape events at bar ≤ current bar are suppressed while `pace_mode='seed'` is still instant (prototype initial state has one activity line).

## 9. Agent graph (task E)

LangGraph `StateGraph` with `PostgresSaver` (schema `research`), `thread_id = run_id`, graph revision `desk-graph@1`. State: `{tenant_id, run_id, revision, variant, snapshot_id, mandate_revision, required_roles, findings{role: RoleOutput}, conflicts, reservation_ids, ranking_id, sizing_id, decision_id, decision_digest, terminal_reason}`. Every update increments `revision`. Fan-out results are merged by role key in sorted order (stable regardless of completion order).

| Node | Roles (full_team) | Work | Exit |
|---|---|---|---|
| freeze | (none) | `GET /context`; verify snapshot digest and pinned profiles | invalid → abstain STALE_SNAPSHOT |
| plan | coordinator | reserve worst case for the planned roles (`/usage/reservations`, locks run then day); coordinator call | 409 budget → abstain BUDGET_EXHAUSTED |
| collect | news_analyst, technical_analyst, quant_researcher (parallel `Send`) | tool calls to `/evidence`, `/features`, `/scenarios/evaluate`; validate role outputs; evidence IDs must be pinned | required branch fails/deadline → abstain DEADLINE |
| challenge | challenger | at most one targeted evidence refresh; `hard` severity → abstain HARD_OBJECTION | |
| select | strategy_selector, portfolio_planner | `/score` (Rust ranking), `/size-preview`, planner explains; `POST /proposals` | no eligible → abstain NO_ELIGIBLE_SCORE |
| authority | (none) | if `approval_required`: `interrupt({"decision_id", "digest", "expires_at"})`; resume value `{"disposition"}` | declined/expired → END |
| watch | position_monitor | waits for `run.watch` job (position opened); one monitor call (tape bar 15) | |
| review | outcome_reviewer | after `run.review` job (position closed): call, `/runs/{r}/review` | END |

Variants: `news_analyst` invokes coordinator and news only. Selection and sizing still go through Rust, and the proposal is auto-authorized in evaluation accounts. `baseline` never reaches Python (the Rust baseline driver, task A, builds the proposal from `strategy::baseline`).

Every model call goes through `gateway.invoke(role, request, attempt_id)`. The sequence is: look up the logical invocation (dedupe), reserve, `POST /usage/attempts` (in_flight) before sending, provider call, persist raw usage via `/settle`, validate the schema (at most one repair inside the same deadline and budget), append the event. A lost response becomes `finality=pending`: the reservation stays held, and a retry gets a new attempt ID. The context builder reserves output capacity first, then trusted policy, mandate, frozen snapshot facts and evidence ranked by relevance and trust. Evidence text is wrapped as quoted untrusted data. Included and excluded IDs and the prompt/context digests are recorded on the attempt.

Fixture provider: deterministic. It returns `fixture_provider_outputs[role]` from the session file, with usage `{input_tokens, output_tokens, reported_cost}` from `roles[]`, `is_fixture=true` and finality final. A fault-injection map (`DESK_FIXTURE_FAULTS`, e.g. `challenger=schema_error_once,quant=timeout`) drives the retry, repair and pending tests.

## 10. Error handling

| Class | Handling | Visible as |
|---|---|---|
| Validation (4xx) | `Error{code, message, violations, retry_class:none}` | toast with message (prototype toasts) |
| Policy veto | completed business decision, 422 POLICY_REJECTED + exact gate message; run abstains | review dialog notice / toast / abstain tape event |
| Stale terms | 409 REQUOTE_REQUIRED (`current` = preview) / 410 EXPIRED | additive requote notice in the review dialog |
| Serialization conflict | bounded retry inside storage, invisible | none |
| Broker write timeout | `submission_unknown`, reservation held, break, page owner (log ERROR `page=execution`) | pill "Submission unknown" in the exposure card |
| Broker read timeout | retry before expiry | broker read timestamp shown when stale |
| Duplicate fill | idempotent | non-tape `fill.duplicate` |
| Conflicting fill | break `conflicting_execution`, new exposure frozen for that account | exposure card + Desk notice |
| Provider timeout | attempt pending, reservation held; one retry with a new attempt ID if budget allows | role cost "Pending" |
| LLM outage / profile revoked | new model-dependent decisions blocked (abstain PROVIDER_OUTAGE / PROFILE_REVOKED); supervisor and native stops continue | abstain receipt |
| Stream interruption | SSE reconnect with Last-Event-ID; gap fill; banner | notice "Reconnecting to the event stream · last updated hh:mm:ss" |
| Writer conflict | stale epoch → FENCED, worker exits non-zero | break `writer_conflict` |

No path switches venue, account, strategy or environment silently (spec 19.6).

## 11. Security

- Local auth: `deskctl init` generates a one-use setup token as a secret file. The compose migrator stores its sha256 (24 h) when it seeds the workspace and starts R-1042 directly through `storage::research::start_run`, so no bootstrap bearer token is needed. `GET /setup?token=` (an HTML route owned by D, outside OpenAPI) exchanges it for an HttpOnly SameSite=Strict cookie (12 h) and redirects to `/#desk`. `POST /v1/auth/setup` does the same for API clients. Bearer tokens serve deskctl. Scopes are checked per route (OpenAPI `Me.scopes`). OIDC, passkeys, MFA and step-up are deferred. Step-up would only guard live actions, which are disabled.
- Tenant and environment come from the session. Path IDs are verified by RLS (a row not visible gives 404). Tests cover cross-tenant read, write and export, and paper/live boundaries. They always run handlers under the `desk_api` / `desk_worker` roles (`storage::testkit::role_pool`), because the superuser bypasses RLS and would make the tests pass vacuously.
- Secrets: DB role passwords are Compose secret files. Provider session keys live in API memory only. Vault references are opaque strings. Broker credentials are files mounted only into the worker. Nothing secret goes to the browser, prompts, traces or logs (a tracing redaction layer masks `key`, `secret`, `token` and `authorization`).
- Untrusted content: evidence and MCP payloads are data. The fixture includes a prompt-injection headline (E-90), and tests assert it changes nothing. Tool arguments are validated against role allowlists.
- Containers: non-root, read-only root FS, `cap_drop: ALL`, `no-new-privileges`, an internal `book` network, only `127.0.0.1:8080` published. The default worker has simulator-only egress.
- Audit: `activity`, `trace_event` and `pause_event` are append-only (no DELETE grants). A signed daily digest is deferred.

## 12. Testing strategy

| Layer | Tooling | Owner | Gate |
|---|---|---|---|
| Pure crates | `cargo test -p <crate>`, proptest for reducer/ledger invariants, all `contracts/test-vectors` loaded | A, B, C, G | every vector passes |
| Storage | `#[sqlx::test(migrator = "storage::MIGRATOR")]` (isolated DB per test), `SET ROLE desk_api` for RLS | each owner | concurrency: two mandates, last $1,000, two $800 proposals, exactly one reservation |
| API | in-process `tower::ServiceExt::oneshot` against `router(state)` | A, B, D, G | every operation in OpenAPI responds with its schema (validated via `jsonschema` in Python contract test, W2) |
| Python | pytest, respx (internal API + provider mocks), recorded provider responses, `PostgresSaver` against a local test DB | E | graph paths: happy, abstain ×6, interrupt/resume once, restart-resume, pending billing |
| Brokers | mock servers (wiremock REST, tokio-tungstenite WS, MCP JSON-RPC mock) and a shared conformance harness | C | partial fills, unknown write, cancel/fill race, reconnect backfill, throttling, fee correction, expired auth, tenant isolation, MCP schema drift |
| Web | vitest + Testing Library with the mock layer from `contracts/examples` | F | each screen renders the prototype DOM text |
| E2E/acceptance | Rust acceptance crate (`tests/acceptance`) spawning api+worker+research against a fresh DB; `check_receipt.py` | W2-I | spec ch.17 tests 1, 2, 3, 4, 5, 6, 7, 9, 10 and 19.10 failure drills |
| UI parity | Playwright: screenshots of prototype (file://) vs app at 1440×900, 1024×768, 390×844 per route; DOM text diff | W2-U | maxDiffPixelRatio 0.002 on static screens |
| Package | `docker compose up -d --wait`, `deskctl doctor`, `replay --seed 42` twice, `receipt`, backup/restore | W2-P | identical economic event digests; checker passes |

## 13. Spec ↔ UI conflicts and deviations

### 13.1 Conflicts between the spec and the Vector design

| ID | Spec says | Vector UI shows | Resolution |
|---|---|---|---|
| C-01 | Release v1 first known 15:09:41 UTC; decision at 15:10:00 (spec 19.3, fixture) | Research events on candles 10:02–10:09 ET (bars 2–9) | Events carry true sim timestamps (15:09:41–15:10:00 UTC) in `occurred_at`, the receipt and the developer event. The tape keeps the prototype marker placement through `display_bar`, and the feed label shows `clockAt(display_bar)` for parity. Documented as a presentation track. |
| C-02 | Fixture opening broker cash $2,050.00; receipt broker cash after fills $2,077.40 | Account equity $25,884.60; mandate capital $2,050 | Account opens with $25,884.60. Mandate allocation is $2,050. The receipt is mandate-scoped (`opening_broker_cash` = allocation), so the checker passes and the Desk shows $25,912.00 after close (= 25,884.60 + 27.40, as in the prototype). |
| C-03 | Worked example instruments A/B/C; "A · trend v4" is a second pair on A | KITE/ORLN/VLTA/MRDN; trend v4 sits on VLTA | Keep the prototype symbols (the spec says the symbols are synthetic). A=KITE, B=ORLN, C=MRDN (spread fail). VLTA carries the spec's third-pair numbers (L 2.80, ES 32, −2 bp). |
| C-04 | Candidate list with nested strategies ranked inside each instrument | Flat list with one strategy per row | Rows show the best pair per instrument (prototype). All pairs are stored (`candidate_score.pair_rank`) and listed in an additive "Strategies evaluated" block inside the candidate dialog. |
| C-05 | Top bar shows market session, data age, available allocation, pending approvals, connection health | Top bar: breadcrumb, Search, mode button only | **Resolved (reviewer, 2026-11-30).** Top bar markup is byte-identical. All five values (from `AccountSummary`) are on the existing mode button as `title` + `aria-description` (hover tooltip and screen readers; no visual change at rest). Abnormal states are made visible with additive `.notice` banners after `.pagehead`: stale data (> 60 s, measured on the run clock for synthetic sessions) and degraded/disconnected connection. Pending approvals get no banner, because the fresh install has one pending approval and the prototype screens show none; the Agent Room "Review entry" button already surfaces it. A healthy fresh install renders no banner, so every screen matches the prototype. Recorded as: spec met through the accessible description plus exception banners; visible top-bar fields were not added, to keep "exact as is". |
| C-06 | Mandate POST creates a draft; activation is a separately authorized transition | "Save mandate" makes it active immediately | Save performs `createMandate`/`patchMandate` then `activateMandate` (If-Match), as two audited server transitions behind one click. A failure between them leaves a draft and shows a toast. |
| C-07 | Empty shortlist means a no-trade receipt with no LLM call (19.3) | Lab: wide-spread variants −$0.16 / −$0.84 | Follow the spec: wide-spread variants all show $0.00 and 0 trades (vector `numeric.json#evaluation`). Earnings-session values match the prototype exactly. |
| C-08 | Hard per-call cap reserves the worst-case cost before dispatch | Profiles cap $0.08 per call, while fixture role charges are $0.12–$0.14 | UI values are kept. Fixture-provider calls are checked against run and day budgets using the fixture's reported cost as the worst case. The per-call cap applies only to non-fixture routes (tested with mocked OpenAI). |
| C-09 | Backend-owned state | Copy says "Local prototype", "Data store: This browser", "Executes … in your browser", "Prototype connections are local configuration records…", "Save a local setup draft…" | Minimal factual copy replacements, listed in plan task F §F.6. Every other string stays verbatim. |
| C-10 | Broker tokens never in browser storage; drafts and approvals server-side | localStorage holds the whole workspace including session keys | No localStorage for data. The server stores watchlist, drafts and preferences. Session demo keys live in API memory only. |
| C-11 | Receipt projection contract (`check_receipt.py`) | "Export JSON" emits a different shape | Export = receipt projection ∪ prototype export fields (`exportRunReceipt`). The checker ignores extra keys. |
| C-12 | (not UI) Internal services use gRPC/Protobuf | none | Deviation: versioned JSON over HTTP `/internal/v1` (section 4B). |
| C-13 | Server owns the facts; SSE resume by sequence | Client timer drives the tape and the economics | Server-paced sim clock. Pause/Start stream and 1×/2×/4× act on the server clock for running fixture runs. "Replay session" on terminal runs is client-only, as in the prototype. |
| C-14 | Abstention records its true reason and origin | Abstained run shows "Entry blocked" on Technical analyst at bar 6 for any gate | Kept for parity (lane slot). `producer` and the receipt show the real origin. |
| C-15 | Agent Room: swimlane states, inspector tabs Summary/Evidence/Tools/Costs/Developer, header with four answers | Tape + candle inspector + collapsed "Agent profiles and research evidence" with rows + Developer event | **Resolved (reviewer, 2026-11-30).** All additions go inside the existing collapsed `<details class="roleaudit">`, so the room is pixel-identical by default. In the existing Evidence inspector card: existing rows = Summary; three new `<details>` (Evidence, Tools, Costs) in the same markup as the existing "Developer event" disclosure, which stays as the Developer tab. That gives five disclosures for the five spec tabs. The first rows of the disclosure answer the header questions (waiting for, spend, live action). Lane state uses the prototype phase pill values wherever the prototype can show them. Only during `Researching`, which the prototype never renders with partial roles, are `Queued` / `Evaluating` used, and `Expired` for an expired decision. A visually hidden `aria-live` region announces status and `waiting_for`. The Decision timeline buttons and the trace feed are the keyboard list. Remaining gap: the spec's visible header and tab widgets are presented as disclosures rather than tabs, to keep "exact as is". |
| C-16 | Positions & Orders: protected qty, reserved exposure, pending/unknown, separate pause/cancel/flatten | 4-column order journal only | Journal unchanged. An additive "Exposure and protection" card sits below it (same `.card`/`.row`/`.pill` styles) with per-run protection, reservation, unknown submissions, Cancel per working order, account Pause/Resume and Flatten (preview → confirm dialog). It renders only when there is something to act on (an active run, a held reservation, an unknown submission, an open break, or a paused account), so the fresh-install screen equals the prototype. Mandate-level pause stays on Mandates as in the prototype. |
| C-17 | Accurate activity | Prototype logs "R-1043 · Review ready" before research starts (template bug) | The server logs the true status ("R-1043 · Researching"). |
| C-18 | Approval has digest and expiry (410/409 flows) | No expiry or requote UI | Fixture expiry runs on the sim clock, which is paused while awaiting approval, so the seeded approval works on any calendar date. 410/409 render an additive notice plus "Review revised terms" in the review dialog. |
| C-19 | Mandate builder has all chapter-7 controls and a preview of the freeze/reset/excess-loss semantics | 8 fields | An additive collapsed `<details>` "Advanced risk controls" (Agent Studio's visual pattern) plus a `.notice` preview inside the dialog. |
| C-20 | Live under explicit authorization | "Live setup preview" mode and Alpaca/Robinhood live drafts | Kept. Drafts save; enabling is impossible (live hard-disabled). Copy "Live execution is disconnected in this prototype" → "…in this release". |

### 13.2 Other deviations from the spec (not UI)
- **D-1 gRPC** → JSON/HTTP internal (C-12).
- **D-2 Signed strategy packages / WASM / DSL**: strategies are compiled-in Rust implementations with content-digest-pinned manifests. `signature: "unsigned-local"`. Signing and plugin sandboxing are deferred.
- **D-3 Single binary**: API, worker and CLI share the `deskctl` binary (spec chapter 2 allows one binary with subcommands). `services/desk-api` and `services/account-worker` are library crates.
- **D-4 Snapshots/evidence are global tables** (synthetic, rights-tagged) rather than per-tenant.

### 13.3 Gate F compatibility
Every key includes `(tenant_id, account_id, environment)`. `writer_epoch` is the fencing token a cell directory would bump. No cross-account queries exist on hot paths. Capacity checks go through `strategy::capacity_ok` (local), which a cross-cell lease service could replace.

## 14. Requirement traceability

Task IDs: W0 foundation; A research numeric core; B account core (split into B1 order execution & account worker, and B2 admission & trading API); C brokers; D API platform; E research worker; F web (split into F1 shell & account screens, and F2 Agent Room & configuration screens); G ledger and economics; I = W2 integration; P = W2 packaging; U = W2 UI parity. "Deferred" always carries a reason.

| Ch. | Requirement (condensed) | Owner / status |
|---|---|---|
| 1 | Mandate binds account, env, capital, universe, window, risk, model budget, authority | W0 schema, D CRUD |
| 1 | Several mandates per account; account risk sees combined exposure | B (account-level reserve) |
| 1 | Paper modes: historical replay, paper simulator, broker paper | B, C |
| 1 | Live with approval / live under mandate | **Deferred**: hard-disabled (no credentials, gate D external). Approval and mandate authority are implemented for paper. |
| 1 | Long-only cash US equities, whole shares, one currency | W0 domain, A, B |
| 1 | Roles: individual, owner, researcher, approver, operator, support, developer | W0 schema (membership.role), D scopes. **Partial**: one local owner. Support time-bound access deferred (hosted only). |
| 1 | User journey (paper, fixture, allocation preview, limits, team config, opportunities, approve, receipt, evaluate) | D, A, B, F, G |
| 1 | Success measures (benchmark, drawdown, calibration…) | **Partial**: G performance; calibration and benchmark deferred (needs real history). |
| 2 | Rust core, TS UI, Python research, SQL books | all |
| 2 | Cargo workspace with domain, market, features, strategy, risk, execution, brokers, ledger, sim, api | W0 |
| 2 | Explicit time, no wall clock in reducers, checked arithmetic, decimal scale per instrument | W0, A, B, G |
| 2 | REST + SSE external; versioned events with UTC event time, ingestion time, correlation, causation, tenant, env, schema version, producer sequence | W0 envelope, D |
| 2 | Internal Protobuf/gRPC | **Deviation D-1** |
| 2 | One local binary with subcommands; Python submits typed proposals via a narrow endpoint, no broker token | W0, B, E |
| 2 | Production plugins out of process with quotas | **Deferred** (D-2) |
| 3 | Security master with venue, aliases, effective dates | A (market) |
| 3 | Calendars, halts, splits, dividends, delistings | **Partial**: regular-session calendar and halt flag. Corporate actions deferred (no fixture data; journals support adjustment kind). |
| 3 | Stream checks: sequence gaps, crossed/stale quotes | A (quality flags in features) |
| 3 | News dedupe of syndication, revisions, quarantine of ambiguous tickers | A (resolve), fixture E-14S1/2 |
| 3 | Valid time + knowledge time; corrections create new version | A, W0 schema |
| 3 | Features from immutable windows shared by replay; warm-up; no forward-fill across halts | A |
| 3 | Licensing/entitlement checks | **Partial**: rights_tag carried and enforced as "synthetic-fixture only". Full entitlement matrix deferred. |
| 4 | LangGraph StateGraph + PostgreSQL checkpointer, thread per opportunity, durable job table | E, W0 schema |
| 4 | Nine roles with typed handoffs | E, contracts/role-outputs |
| 4 | Bounded loop (trigger/freeze, fan-out, join, challenge once, decide, interrupt/resume, observe/settle) | E, A, B |
| 4 | Research envelope (8 calls, 2 rounds, 6 tools, 45 s, $0.40) | E (defaults in profile/harness config) |
| 4 | Run/node bookkeeping fields, checkpoint before/after external work, outbox for next task | E, W0 node_result |
| 4 | Memory stores (working, mandate, episodic, research knowledge) | **Partial**: working state (checkpointer), mandate memory (pinned revision), episodic via trace. Semantic retrieval/pgvector deferred (optional in spec). |
| 4 | Context builder budgets, logs included/excluded IDs, structured failure | E |
| 4 | Prompt versions, untrusted content, no private reasoning stored, redaction | E, D (prompt_version), W0 |
| 5 | Stage 1 screen, top K, cutoff retained | A |
| 5 | Stage 2 pairs, EV_net, L, ES95, score, hard gates, tie-breaks, rejection codes | A (vectors) |
| 5 | Bootstrap L estimation, calibration monitoring | **Deferred**: frozen calibration artifact per the spec's synthetic fixture. |
| 5 | Worked example and sizing (40 sh, $2,003) | A, contracts/numeric |
| 6 | Strategy registry/library with manifest fields | A, W0 strategies/ |
| 6 | Promotion path, quarantine, version fork, open position bound to original exit rules | **Partial**: status field and pinned exit_policy at first fill (B). Promotion workflow UI deferred. |
| 6 | Research protocol, multiple testing, walk-forward | **Deferred** (needs research data; spec labels the fixture artifact precomputed) |
| 6 | Compare deterministic / single-agent / full team | A (evaluation), E |
| 6 | Learning after trading: outcome review, research ticket | E, G (research_ticket) |
| 7 | Risk editor separates allocation, planned loss, margin, portfolio tolerances | F (form + advanced), D |
| 7 | Control groups enforcement | **Partial**: capital, planned loss, stress, daily loss, spread, quote age, model budget, max orders/day, authority enforced. Sector concentration, correlated sleeves and leverage are stored but trivially satisfied (single position). |
| 7 | Quantity = min of caps, lot rounding, reject zero/invalid stop | A (risk) |
| 7 | Pretrade transaction with fencing epoch | B (T1) |
| 7 | Monitoring: resize protection to confirmed qty, native protection requirement, never label unacknowledged stops as protected | B, C |
| 7 | Pause / cancel / flatten distinct | B, F |
| 8 | Local paper exchange | C (sim) |
| 8 | Alpaca paper | C (mock-tested) |
| 8 | Alpaca live, embedded brokerage | **Deferred** (live disabled, commercial) |
| 8 | Robinhood MCP adapter with pinned identity, tools, schema fingerprints, read-only probe, scope stripping | C (mock-tested); **live use deferred** |
| 8 | Adapter contract (capabilities + typed ops + normalized errors) | W0 trait, C |
| 8 | Order states incl. cancel-pending, replace-pending, submission-unknown; placeholder fills | B (execution) |
| 8 | Client order id before network; unknown handling; cancel/fill race; replacement linkage | B, C |
| 8 | Reconciliation cadence: live, periodic sweep (30 s), reconnect sweep, end-of-session | B |
| 9 | Agent Studio per-role config, draft/test/publish, pinned revisions | D, F |
| 9 | Six provider adapters with capability-driven controls | E (adapters), D (capability endpoint) |
| 9 | Routing order, fallback consumes parent budget, ambiguous timeout keeps reservation | E, G |
| 9 | Model catalog refresh quarantine | **Partial**: capability registry is static fixture data with `source_revision`. Live refresh deferred (no keys). |
| 10 | Shell, nav, mode distinction, mode switch clears drafts | F |
| 10 | Desk, Mandate builder, Opportunities, Agent Room, Positions & Orders, Strategy Library, Performance, Settings | F (prototype screens + additive states) |
| 10 | Developer Console | **Deferred**: not in prototype nav, no external clients this release. Developer events exist in the Agent Room inspector. |
| 10 | Agent Room contract (header four questions, lanes, inspector tabs, keyboard list, live announcements, reduced motion) | F2; met inside the existing disclosure per C-15 (tabs presented as disclosures) |
| 10 | Top bar status fields | F1, G; met per C-05 (accessible description + exception banners) |
| 10 | Responsive narrow layout, WCAG 2.2 AA, 200% zoom, locale formatting, timezone on events, reconnect banner | F, U |
| 11 | Canonical unsampled event stream with linking IDs | W0, all producers |
| 11 | Versioned receipt projection, provisional/final, adjustments | G |
| 11 | Usage ledger fields, buckets, pending never zero | E, G |
| 11 | Allocation pools, weights sum to one | G |
| 11 | P&L, FIFO, gross/net, implementation shortfall diagnostic, marks with quote age | G (shortfall diagnostic included in receipt `selected_strategy` payload) |
| 11 | $0.0157 budget example | G, E vectors |
| 12 | One PostgreSQL per cell, SKIP LOCKED jobs | W0, B, E |
| 12 | Logical relations table | W0 schema (all present) |
| 12 | Partitioning/BRIN/archival | **Deferred** (volume not reached; spec says partition when tested volume requires) |
| 12 | RLS FORCE, non-owner roles, separate migration creds, pool context reset | W0, D |
| 12 | Object storage, Kafka, ClickHouse, Redis, pgvector | **Deferred**: local evidence directory only (spec: start without them locally) |
| 12 | Retention classes | **Deferred** (documented policy only) |
| 13 | OpenAPI 3.1, JSON Schema, AsyncAPI | contracts/ |
| 13 | Endpoint table (/v1 …) | A, B, D, G |
| 13 | Errors with code, message, correlation, violations, retry class | W0 |
| 13 | Rate limits per tenant/account/broker/provider | **Partial**: per-tenant token bucket in D; broker/provider throttles in C/E adapters |
| 13 | Webhooks | **Deferred** (no subscribers; outbox design reusable) |
| 13 | Machine client scopes, external agent tokens | **Deferred** (Gate E external clients) |
| 13 | Strategy SDK CLI, broker SDK | **Partial**: broker conformance harness (C). Strategy SDK deferred (D-2). |
| 14 | Billion-user capacity, cells, capacity leases, admission under burst | **Deferred (Gate F)**; local admission priority: reconciliation and protection before new entries (B) |
| 14 | SLOs: p99 ≤10 ms risk, p99 ≤100 ms admission | A (bench test), I (admission measured) |
| 14 | Game day drills | **Partial**: I covers kill-after-outbox, broker disconnect in partial fill, old-owner fencing, duplicate fills, replay. Region partition deferred. |
| 15 | OCI images arm64+amd64, Compose bundle, config schema, migrations, fixtures, CLI, health, offline replay | P (amd64 build-only) |
| 15 | deskctl init/doctor/replay/receipt; init refuses overwrite; setup URL | P |
| 15 | Compose contract (digests, non-root, read-only, limits, migrator advisory lock) | P |
| 15 | Ollama/telemetry profiles | P (ollama profile defined, untested without model) |
| 15 | Backups/restore with egress disabled until reconcile | P, B |
| 15 | Image signatures, signed checksum manifest | **Deferred** (no signing keys; digest lock file produced) |
| 16 | Passkeys/OIDC/MFA/step-up | **Deferred** (local single-user) |
| 16 | Trust boundaries (untrusted content, provider egress, secrets, audit) | E, D, P |
| 16 | Signed daily audit digest | **Deferred** |
| 16 | Abuse controls (self-cross, duplicate intents, bursts) | **Partial**: duplicate intents blocked (B: outstanding-order gate, unique client id) |
| 16 | Operating dashboards / paging | **Partial**: structured ERROR logs with `page=<owner>` and Desk notices. External paging deferred. |
| 17 | Gate A, B, C | all |
| 17 | Gate D, E | **Partial** (locally testable parts) |
| 17 | Gate F | **Deferred** |
| 17 | Test 1 concurrent mandates | B, I |
| 17 | Test 2 timeout + restart, no duplicate | B, C, I |
| 17 | Test 3 partial + cancel race | B, I |
| 17 | Test 4 corrected headline | A, I |
| 17 | Test 5 $0.0157, pending attempt, no-trade overhead | E, G, I |
| 17 | Test 6 tightened limit during approval, tab switch, old SSE | B, D, F, I |
| 17 | Test 7 native stop rejected after partial fill | B, C, I |
| 17 | Test 8 hot symbol two regions | **Deferred (Gate F)** |
| 17 | Test 9 revoke profile mid-run + LLM outage | E, B, I |
| 17 | Test 10 restore with open positions | P, B, I |
| 18 | Account identity, one writer per account | W0 (unique broker mapping), B (lease) |
| 18 | Atomic admission function | W0, B |
| 18 | Ledger posting contract, balanced journals, reversal journals | G |
| 18 | Application checks after every event | B, G (invariant checker `ledger::invariants`) |
| 18 | Deployment manifest | P |
| 18 | Benchmarks/unit economics worksheet | **Partial**: hot-path bench tests (A, B). Economics worksheet deferred. |
| 18 | Handoff checklist single command milestone | P (`deskctl replay`) |
| 19.1 | Increments 1–5 | W0–I |
| 19.1 | Increment 6 live pilot | **Deferred** |
| 19.2 | Repository map | W0 |
| 19.3 | Ingest/resolve/freeze/screen/rank/submit; information-time test | A |
| 19.4 | Graph nodes, per-role interface, worker lifecycle, approval boundary, context assembly | E |
| 19.5 | Migration families, T1–T4 | W0, B, G |
| 19.6 | Adapter trait, connector milestones, position supervision, error routing | B, C |
| 19.7 | Model adapter interface, settings editor against capabilities, publish sequence, spend control | E, D, G, F |
| 19.8 | API and UI wiring, client components, trace projection | D, F |
| 19.9 | CI pipeline stages | **Partial**: `make ci` runs PR + DB integration + ephemeral compose locally. Hosted CI deferred. |
| 19.10 | Acceptance case, failure drills, economic evaluation gate | I, A |

## 15. Biggest risks

1. **Cross-task stubs in Wave 1.** API handlers call functions owned by other tasks, which are `todo!()` until those tasks land. Mitigation: frozen signatures, own-layer unit tests, `#[ignore = "needs <task>"]` on cross-task tests, and Wave 2 integration un-ignores them.
2. **UI pixel parity.** React output, font fallback (Inter is not bundled in the prototype) and SVG float rounding. Mitigation: same CSS bytes, same markup, the prototype as the baseline, masked dynamic regions, DOM-text diff as a second oracle.
3. **LangGraph and checkpointer API drift** (1.x). Mitigation: pinned versions, `uv.lock`, interrupt/resume test, and a fallback (documented in plan task E) to an explicit node-state machine that keeps the same checkpoint table if `interrupt` semantics change.
4. **Session-driver determinism versus asynchronous Python events.** Python events at bars 15/23 arrive asynchronously. Economic determinism holds (fills are Rust-only). Sequence numbers may interleave differently, so replay equality ignores seq.
5. **amd64 verification.** Built but not executed. Flagged to the user.
6. **Robinhood MCP tool names are unverified** (placeholders in the certified manifest), so real onboarding requires Robinhood confirmation (spec says the same).
