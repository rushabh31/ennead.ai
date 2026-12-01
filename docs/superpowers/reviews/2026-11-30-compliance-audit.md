# Requirements compliance audit: Agent Trading Desk

Date: 2026-11-30. Tree: uncommitted working tree at the repo root.
Baseline: `docs/requirements/specification.md` (19 chapters). The UI follows `docs/requirements/Vector-Trading-Desk.html`.
Scope given to the user: release gates A to C, plus the parts of D and E that can be tested locally. Live trading stays disabled, gate F is out of scope, and no real credentials are used.
Method: I read the implemented code (routes, storage, workers, research graph, web client, deploy files). I did not take plans or agent reports as evidence. I checked whether each behaviour can be reached from the UI or the public API. I did not review UI pixels, and I did not run builds or tests. "Met" means the code path exists and an acceptance or unit test covers it; I did not re-run those tests.

Legend: **met** · **partial** · **missing** · **deferred** (out of scope: gate D live, gate F global, or hosted-only).

## Headline findings (ranked by user impact)

1. **Alpaca paper can never trade (gate C fails).** Admission hard-codes the simulator (`crates/storage/src/admission.rs:267-268`). An account worker started with `--gateway alpaca-paper` refuses every intent stamped `simulator` (`services/account-worker/src/dispatch.rs:29-33`). Even with routing fixed, three more blocks remain:
   - Every run must use a fixture (`crates/storage/src/admission.rs:273`, `crates/storage/src/research.rs:997-1010`). Fixture symbols are `SYN:*`, and no market-data adapter exists (`crates/market/src` has only fixture, bars, evidence and snapshot code).
   - Compose puts the worker on the `book` network, which is `internal: true` (`deploy/compose.yaml:80,109`). There is no paper-broker overlay (`deploy/` has only `compose.yaml`, `compose.build.yaml` and `release.lock`).
   - "Test connection" for Alpaca is a constant failure that never calls a host (`services/desk-api/src/routes/connections.rs:100-125`). The UI never calls it.
2. **Most mandate risk fields the user fills in are ignored.** The mandate form posts every policy field (`apps/desk-web/src/screens/f1/MandateForm.tsx:59-103`). Outside validation (`crates/storage/src/mandates.rs:146-155`), nothing reads these fields: `max_active_positions`, `max_orders_per_day`, `trading_window`, `max_quote_age_ms`, `allowed_order_types`, `authority_expires_at`, `consecutive_loss_cooldown`, `drawdown_limit`, `max_gross_exposure`, `max_issuer_concentration_pct`, `leverage_cap`, `overnight_exposure`, `max_slippage_bp`, `stop_type`, `trigger_reference`, `protective_limit_offset`, `trailing_distance`, `loss_reset`, `settlement_currency`. The "daily loss" gate compares the limit with the planned loss of one trade. It does not use realized plus marked loss, and nothing latches (`crates/risk/src/gates.rs:38-41`). Chapter 7's loss circuit breakers do not exist.
3. **A critical break freezes an account for good.** Admission refuses while any critical break is open (`crates/storage/src/admission.rs:128-139`, `crates/storage/src/dispatch.rs:238,294`). Two kinds of break never close:
   - `conflicting_execution` (`crates/storage/src/booking.rs:423`) and `external_activity` (`crates/storage/src/booking.rs:477`) have no code path that resolves them. `resolve_break` is called only for cash and unknown-submission breaks (`crates/storage/src/reconcile.rs:64`, `crates/storage/src/dispatch.rs:1191-1229`).
   - No API, deskctl command or UI surface sets a break's disposition. `setAccountEgress` takes a free-text disposition but leaves breaks open (`crates/storage/src/reconcile.rs:161-230`).

   The spec's own failure drill (a conflicting E2) therefore ends with an account that can never trade again unless someone edits the database with SQL.
4. **Agent Studio settings have no effect on runs.**
   - Compose starts research with `--provider fixture` (`deploy/compose.yaml:87`). With that setting, every role uses `FixtureAdapter` whatever its profile says (`services/research-worker/src/research_worker/gateway/registry.py:75-81`).
   - A key typed into the provider form stays in API memory (`apps/desk-web/src/screens/f2/ProviderForm.tsx:110`, `services/desk-api/src/routes/models.rs:84`). The worker reads keys only from environment variables or secret files (`services/research-worker/src/research_worker/gateway/providers.py:37-46`).
   - Research has no route to the internet (`book` is internal), and there is no model-egress overlay.
   - "Probe" marks a provider as verified without contacting it (`crates/storage/src/providers.rs:305-332`). "Test draft" never calls a model and reports a probe cost of "0.00" (`crates/storage/src/profiles.rs:378-441`). Capabilities are fixed per provider type, not looked up per model (`crates/storage/src/providers.rs:367+`).
5. **A crash can repeat a paid model call.** Deduplication by logical invocation lives in a dictionary in process memory (`services/research-worker/src/research_worker/gateway/registry.py:128,218-220`). A `desk.node_result` table exists, but the worker never looks results up in it before calling a provider (spec 19.4).
6. **Fixture data shown as if it were computed.**
   - Equity history is a sine/cosine curve with hard-coded date labels (`crates/storage/src/summary.rs:343-392`). It is flagged `illustrative: true`, but Desk and Performance present it as the account's history.
   - The candidate "why" text is copied word for word from the fixture (`crates/strategy/src/rank.rs:206-211`). The wide-spread fixture carries the same text as the earnings fixture ("executable spread cleared the strategy gates"). The "24 bp exceeds the 15 bp mandate limit" line ignores the user's own `max_spread_bp`.
   - The Desk "Agent activity" card always shows three roles as done (`apps/desk-web/src/screens/desk.tsx:88-103`, `apps/desk-web/src/copy.ts:72-76`).
   - The Desk subtitle has a fixed date (`apps/desk-web/src/copy.ts:51`).
   - The admin health report hard-codes `gateway: simulator`, `stream_lag_ms: 0` and `paper_broker: simulator` (`services/desk-api/src/routes/admin.rs:110-117`).
7. **The Agent Room inspector is starved of data.** Role events carry only `role, node_id, output, usage_attempt_ids` (`crates/storage/src/research.rs:1465-1468`), with empty `parent_event_ids` and no `causation_id` (`research.rs:1460-1461`). As a result the Tools and evidence detail sections show "Not reported" (`apps/desk-web/src/room/AgentAudit.tsx:14,44-45`).

## API endpoints with no UI caller

The web client defines 60 operations (`apps/desk-web/src/api/client.ts:68-127`). The UI never calls these: `logout`, `getMandate`, `getRun`, `getRunOpportunities` (Opportunities always shows the latest run, so a past run's slate cannot be opened), `getTradeReceipt`, `getStrategyVersion`, `getEvaluation`, `getConnectionCapabilities`, `testConnection`, `getHealthReport`, `reconcileAccount` and `setAccountEgress`. deskctl reaches the last two (`apps/deskctl/src/api.rs:507-523`). `getHealth` is used only by deskctl and Compose health checks.

No API route exists for these: revoking a model profile or applying an emergency disable (migration `0007` adds a `revoked` status that only SQL can set), setting a break's disposition, webhooks, API tokens or scoped machine clients, strategy fork or compare, and settling pending usage.

## Requirement table

### 01 Product and operating model
| Requirement | Status | Evidence |
|---|---|---|
| Modes: historical replay, paper (simulator) | met | `services/account-worker/src/gateway.rs:21-52`, `apps/deskctl/src/api.rs:348` |
| Paper via a broker paper account | missing | headline 1 |
| Live with approval / under mandate | deferred | refused: `admission.rs:174-176`, `risk/src/gates.rs:43` |
| Several mandates per account, combined exposure | met | `reserve_entry` in `db/migrations/0004_*`; test `t17_01` |
| Journey: preview allocated vs reserved vs buying power | partial | server preview `mandate.preview.*` (`MandateForm.tsx:113-115`); buying power is not shown separately |
| Journey: test provider mapping against a fixture, estimate max spend, then activate | partial | the test is offline only (`profiles.rs:378-441`) |
| Journey: challenger version leads to a fresh evaluation; user picks certified versions | partial | evaluations exist (`research.rs:1686-1735`); fork/challenger creation is missing |
| Success measures (calibration, fill quality, cost per opportunity) | missing | not computed anywhere |

### 02 Architecture and runtime
| Requirement | Status | Evidence |
|---|---|---|
| Cargo crates domain, market, features, strategy, risk, execution, brokers, ledger, sim, api | met | `crates/*`, `services/desk-api` |
| One binary with serve/worker/migrate subcommands | met | `apps/deskctl/src/main.rs:155-223` |
| Python worker has no broker token or balance write | met | the worker calls only `/internal/v1/*` (`research_worker/api_client.py`) |
| Internal services use versioned Protobuf/gRPC | partial | internal REST plus `contracts/openapi/internal.v1.yaml`; no gRPC (an accepted deviation?) |
| Event envelope: correlation, causation, producer sequence, tenant, environment, schema | partial | columns exist (`0006_experience_billing.sql` trace_event); `causation_id` and `parent_event_ids` are never filled (`research.rs:1460-1461`) |

### 03 Data and point-in-time features
| Requirement | Status | Evidence |
|---|---|---|
| Valid time and knowledge time; replay reads only known records (v1/v2) | met | `crates/market/src/evidence.rs`; test `t17_04` |
| Security master, calendars, halts, corporate actions | missing | fixture only |
| Feeds: trades/quotes/news ingest with gap quarantine | missing | no feed adapters in `crates/market/src` |
| Shared feature implementation with warmup and quality flags | partial | `crates/features/src/lib.rs` (fixture bars) |
| A correction while a position is open triggers re-evaluation | met | `crates/storage/src/positions.rs:737-770` |
| Licensing and entitlement checks | deferred | hosted only |

### 04 Agent harness and memory
| Requirement | Status | Evidence |
|---|---|---|
| LangGraph StateGraph with a PostgreSQL checkpointer | met | `graph/build.py:616-648`, `checkpoint.py:6-28` |
| Nine roles | met | `crates/domain/src/enums.rs:38,99-107`, `build.py:57` |
| Bounded loop: freeze, plan, fan-out, challenge (one refresh), select, authority interrupt, watch, review | met | `build.py:242-580` |
| Joint cost reservation before fan-out | partial | each call reserves separately (`registry.py:169-206`), not one joint reservation before dispatch |
| Look up node results before a paid call; checkpoint around external work | missing | headline 5 |
| Context builder: budget, included/excluded ids, digests | met | `research_worker/context.py`; ids are sent at `registry.py:331-334` |
| External text treated as data (prompt-injection fixture) | met | `context.py`, `tests/test_context.py` |
| Episodic and semantic memory stores | missing | no episodic retrieval |

### 05 Candidate discovery and ranking
| Requirement | Status | Evidence |
|---|---|---|
| Stage 1 screen (liquidity, spread, universe) and top K | met | `crates/strategy/src/screen.rs:28` |
| Stage 2 pair score `[L − λ·ES95]/capital`; ties broken by ES95 then id | met | `crates/strategy/src/rank.rs:44-70,188-205` |
| L by time-block bootstrap; calibration support | partial | L and ES95 are precomputed fixture inputs (the spec allows this for the synthetic fixture); no estimator |
| Rejection codes and runner-up retained | met | `rank.rs`; `GET /v1/runs/{r}/opportunities` |
| "Why" text derived from the gates | partial | fixture text (headline 6) |

### 06 Strategy registry and validation
| Requirement | Status | Evidence |
|---|---|---|
| Immutable manifest with digest | met | `crates/strategy/src/manifest.rs:109-140` |
| Signature verified | missing | the signature is stripped, never checked (`manifest.rs:131`, `storage/src/reference.rs:62`) |
| Library: search/tags/filters, compare two versions, decision diff, fork a draft | missing | the UI has a card and a lab link (`screens/strategies.tsx`); the prototype has no surface |
| Promotion path and quarantine | missing | `status` is a string only |
| Variants (baseline / news / full team) on identical triggers | met | `research.rs:1686-1735` with per-variant books |

### 07 Mandates and deterministic risk
| Requirement | Status | Evidence |
|---|---|---|
| Sizing: min(cash, planned loss, liquidity…), legal lot | met | `crates/risk/src/sizing.rs:70` |
| Capital, planned loss, stress gates; strategy approval; model budget | met | `risk/src/gates.rs:34-60` |
| Portfolio limits (gross/net, concentration, leverage, overnight) | missing | headline 2 |
| Loss circuit breakers (daily realized+marked, drawdown, cooldown, latch, reset) | missing | headline 2 |
| Execution quality (quote age, window, order types, slippage, participation) | missing | headline 2 (only spread is enforced, in `screen.rs`) |
| Max orders/day, max active positions, authority expiry | missing | headline 2 |
| Pretrade transaction: lock, epoch, re-read, reserve, intent, outbox | met | `admission.rs:155-414` |
| Monitoring: resize protection on fills, native stop required | met | `positions.rs:556`, `decisions::native_protection` |
| Pause, cancel and flatten are distinct | met | `storage/src/orders.rs:452,581,714,913`; UI `ExposureCard.tsx` |

### 08 Broker gateways and order lifecycle
| Requirement | Status | Evidence |
|---|---|---|
| Local paper exchange (seeded, partial fills, fees) | met | `crates/sim/src/exchange.rs`, `brokers/src/simulator.rs` |
| Adapter contract (capabilities…reconcile, typed errors) | met | `crates/brokers/src/lib.rs:21-35`, `conformance.rs` |
| Alpaca paper, end to end | missing | headline 1. The adapter and stream exist (`brokers/src/alpaca.rs`, `account-worker/src/feed.rs`); FEE activities are not handled |
| Robinhood MCP | deferred (E) | read-only gateway (`account-worker/src/lib.rs:130-132`, `brokers/src/robinhood_mcp.rs`) |
| Order states including cancel_pending, replace_pending, submission_unknown | met | `domain/src/enums.rs:134-138`, `execution/src/order.rs` |
| Unknown submission held until correlated | met | `dispatch.rs:803`, test `t17_02` |
| External/manual trades journalled | met | `booking.rs:446-484` |
| Breaks: disposition before resuming | missing | headline 3 |
| End-of-session statement comparison | missing | — |

### 09 Model gateway and per-agent settings
| Requirement | Status | Evidence |
|---|---|---|
| Six provider adapters plus custom | met (code) | `gateway/providers.py:196-440` |
| Adapters reachable from the product | missing | headline 4 |
| Draft → test → publish, with active runs keeping their pins | partial | publish flow `profiles.rs:445-485`; the test is offline |
| Emergency disable and credential revocation | missing | no route; `0007` status only |
| Hard cap: reserve the worst case; run and day budgets | met | `storage/src/usage.rs:112-136`; the per-role `max_day` is stored but not enforced |
| Fallback routes consume the parent budget and are recorded | met | `registry.py:140-164,229` |
| Capabilities looked up per model | partial | fixed per provider type (`providers.rs:367+`) |

### 10 Screens and interaction design
| Requirement | Status | Evidence |
|---|---|---|
| Account and mode always visible; switching clears drafts and streams | met | `state/store.tsx:189-200`, `state/streams.ts` |
| Top bar: session, data age, allocation, approvals, health | met | `shell/status.ts`, `storage/src/summary.rs:323-330` |
| Desk: daily loss headroom | missing | not in the summary DTO |
| Opportunities: score inputs, filter no-trade | met | `screens/opportunities.tsx`, `f1/candidates.tsx` |
| Opportunities for a chosen past run | missing | `getRunOpportunities` is never called |
| Agent Room: inspector Tools/Costs/Evidence data | partial | headline 7 |
| Positions & Orders: unknown and uncovered states | met | `summary.partial_fill_unprotected`, `screens/orders.tsx` |
| Settings: test read-only connection | missing | headline 1 |
| Developer Console (tokens, webhooks, conformance) | missing | the prototype has only a "Developer tools" card |

### 11 Trace receipts and trade economics
| Requirement | Status | Evidence |
|---|---|---|
| Canonical sequenced events with an id per step | met | `storage/src/trace.rs` |
| Event linkage (parent spans, causation) | partial | empty (`research.rs:1460-1461`) |
| Usage ledger: buckets, reasoning as a subset, pending never zero | met | `registry.py:346-372`, test `t17_05` |
| Pending-usage reconciliation (nightly, by request id) | missing | `usage.rs:539` only labels `pending_reconciliation` |
| Shared-cost allocation | met | `crates/ledger/src/allocation.rs`, `charge_allocation` |
| FIFO lots, receipts versioned and provisional | met | `crates/ledger/src/journal.rs`, `storage/src/settlement.rs:577` |

### 12 PostgreSQL and storage
| Requirement | Status | Evidence |
|---|---|---|
| Families 001-006, keys, outbox, inbox dedup | met | `db/migrations/0001-0007` |
| RLS ENABLE+FORCE, non-owner roles, NOBYPASSRLS | met | `0006_experience_billing.sql:132-140`, `apps/deskctl/src/migrate.rs:65` |
| Retention classes, archive, restore index | deferred | hosted |

### 13 Public API and extensions
| Requirement | Status | Evidence |
|---|---|---|
| OpenAPI 3.1 and AsyncAPI | met | `contracts/openapi/desk-api.v1.yaml:1`, `contracts/asyncapi/events.v1.yaml` |
| Table endpoints (mandates, runs, opportunities, events, approve, pause, receipt, profile test, evaluations, capabilities) | met (routes) | `services/desk-api/src/routes/*` |
| Idempotency, If-Match/412, error envelope, rate limits | met | `extract.rs:174-191`, `ratelimit.rs`, `storage/src/idempotency.rs` |
| Webhooks | missing | no code |
| Scoped machine-client tokens | partial | `deskctl session-token` only |
| Strategy SDK and CLI | missing | — |
| Broker conformance kit | met | `crates/brokers/src/conformance.rs` |

### 14 Capacity and reliability
| Requirement | Status | Evidence |
|---|---|---|
| Capacity leases, cells, regional allocation | deferred (F) | — |
| An LLM outage leaves deterministic monitors running | met | test `t17_09` |
| Admission p99 under 100 ms | met (test) | `admission_latency_p99_is_below_100_ms` |
| Game day (kill after outbox, duplicate fills) | partial | `t17_02` and drills; no stream disconnect during a partial fill against a broker |

### 15 Local package
| Requirement | Status | Evidence |
|---|---|---|
| `deskctl init` (refuses to overwrite) / doctor / replay / receipt | met | `apps/deskctl/src/init.rs:89`, `api.rs:236,348,472` |
| Compose: digest-pinned images, read-only, non-root, healthchecks, 127.0.0.1 bind | met | `deploy/compose.yaml`, `deploy/release.lock` |
| Backup/restore with checksums; egress disabled after restore | met | `apps/deskctl/src/compose.rs:198-305` |
| Ollama profile | partial | the service exists; the research worker ignores it under `--provider fixture` |
| Overlays for model egress and a broker paper gateway | missing | `deploy/` |
| Signed release, multi-arch | deferred | digests only (`init.rs:36`) |

### 16 Security and operations
| Requirement | Status | Evidence |
|---|---|---|
| Broker and model secrets never in the browser | met | keys stay server-side (`ProviderForm.tsx:110` sends a demo key to API memory only) |
| Passkeys/OIDC, step-up for live | deferred | local setup-token sessions (`routes/identity.rs`) |
| Signed daily audit digest | missing | — |
| Paging on unknown order, uncovered quantity, cash mismatch | partial | only a break row and a trace event (test `t17_07`); no notification route |
| Abuse controls (self-cross, bursts) | deferred | — |

### 17 Release gates and decisive tests
| Gate/test | Status | Evidence |
|---|---|---|
| Gate A reproducible local paper | met | `replay_determinism`, `deskctl replay` digest (`api.rs:333-336`); "both CPU architectures" not verified |
| Gate B agent research desk | partial | provider adapters are unreachable (headline 4); no published model-free baseline report |
| Gate C broker paper | missing | headline 1 |
| Tests 1, 2, 3, 4, 5, 6, 7, 9, 10 | met (tests exist) | `tests/acceptance/tests/drills.rs` `t17_01`…`t17_10` |
| Test 8 hot-symbol global ceiling | deferred (F) | — |

### 18 Implementation appendix
| Requirement | Status | Evidence |
|---|---|---|
| `reserve_entry` atomic reservation with RLS | met | `0004_decisions_commands.sql`; `admission.rs:293-316` |
| Ledger posting contract, balanced journals, reversal | met | `crates/ledger/src/journal.rs` |
| Application invariants after every event | partial | `crates/ledger/src/invariants.rs` (34 lines) covers a subset |

### 19 End-to-end guide
| Requirement | Status | Evidence |
|---|---|---|
| 19.1 increments 1 to 3 | met | acceptance journeys |
| 19.1 increment 4 (Alpaca paper) | missing | headline 1 |
| 19.1 increment 5 (alternate providers) | partial | headline 4 |
| 19.3 empty shortlist gives a no-trade receipt with no LLM call | met | `decisions.rs:1136` abstain path |
| 19.4 worker lifecycle (lookup before calling) | missing | headline 5 |
| 19.7 adapter interface and unit tests per provider | met | `providers.py`, `services/research-worker/tests` |
| 19.7 metered publish test | missing | `profiles.rs:378-441` |
| 19.8 UI wiring: activate, run, snapshot+SSE, approve, receipt | met | `MandateForm.tsx`, `NewRunDialog.tsx`, `room/useRun.ts`, `api/sse.ts`, `ReviewDialog.tsx`, `ReceiptDialog.tsx` |
| 19.10 receipt checker parity | met | `seeded_approval_full_trade`; `deskctl receipt --format json` |
| 19.10 drill: conflicting E2 opens a break | partial | the break opens but can never be dispositioned (headline 3) |

## Fix batches (gaps buildable locally, ranked by user impact)

File ownership does not overlap between batches. **Run W0 alone first**, because every batch below needs its contract changes. After W0, W1 to W8 can run in parallel.

### W0: contracts and generated types (sequential, run first)
Owns `contracts/openapi/*.yaml`, `contracts/asyncapi/events.v1.yaml`, `contracts/schemas/*`, `apps/desk-web/src/api/schema.d.ts`, `services/research-worker/src/research_worker/models.py` (regenerate; it is read-only by convention), and `tests/contract/*`.
Add:
- `POST /v1/admin/breaks/{breakId}/disposition` and `GET /v1/accounts/{a}/breaks`
- `POST /v1/model-profiles/{p}/revoke` and `POST /v1/providers/{id}/disable`
- `GET /internal/v1/runs/{r}/node-results/{invocation}`
- `GET /internal/v1/providers/{id}/credential` (service token only)
- `POST /internal/v1/usage/attempts/{id}/reconcile`
- daily-loss headroom fields on `AccountSummary`
- `tool_calls`, `reasoning_tokens` and `evidence` on role event payloads

Also fix the unsatisfiable `allOf` in `Mandate` and in `ModelProfile` published/draft (integration-notes:23).

### W1 (highest impact): Alpaca paper end to end, against the mock (gate C)
Owns `crates/storage/src/admission.rs`, `crates/storage/src/dispatch.rs`, `crates/storage/src/connections.rs`, `services/account-worker/src/*`, `crates/brokers/src/alpaca.rs`, `crates/brokers/testdata/*`, `services/desk-api/src/routes/connections.rs`, and a new `deploy/compose.paper-broker.yaml`.
Work:
- Pick the gateway from the account's `broker_connection` instead of `admission.rs:268`.
- Add an instrument alias map so a fixture-driven paper run can route to a mapped real ticker on the mock. Or add a quote read from the Alpaca data API, kept behind the adapter.
- Book FEE activities.
- Make `testConnection` and capabilities perform a real read-only account probe against the configured endpoint, returning a typed `NO_CREDENTIAL` when no key is configured.
- Add an overlay that attaches the worker to an egress network and mounts `DESK_ALPACA_*_FILE`.
- Acceptance test: an approval on an alpaca-paper account dispatches to the mock, and then partial, cancel and unknown sequences reconcile.

### W2: enforce the mandate policy (safety)
Owns `crates/risk/src/*`, `crates/risk/tests/*`, `crates/storage/src/decisions.rs`, `crates/storage/src/mandates.rs`, a new `crates/storage/src/limits.rs`, and `crates/storage/src/lib.rs`.
Work:
- Daily realized+marked loss with a latch and the `loss_reset` window; drawdown from the high-water mark; consecutive-loss cooldown.
- `max_active_positions`, `max_orders_per_day`, `max_gross_exposure`, issuer concentration, leverage cap, overnight exposure.
- Trading window, quote age, allowed order types, `authority_expires_at` (mandate authority).
- Feed all of these into `decisions::gate` and the requote path, each with its own `GateCode`.
- Add a property test for each gate.

### W3: break disposition and the operator path
Owns `crates/storage/src/reconcile.rs`, `crates/storage/src/positions.rs` (only `open_break`/`resolve_break`), `crates/storage/src/activity.rs`, `services/desk-api/src/routes/admin.rs`, and `apps/deskctl/src/api.rs` + `main.rs`.
Work:
- A disposition endpoint and `deskctl breaks [--disposition]`.
- Resolve `conflicting_execution` and `external_activity` with an audited actor and reason.
- A notification record for critical breaks (paging stand-in).
- A health report built from real worker configuration, gateway kind and stream lag, replacing `admin.rs:110-117`.

### W4: make the research worker's model path real
Owns `services/research-worker/src/research_worker/{gateway/registry.py,gateway/providers.py,graph/build.py,api_client.py,cli.py,config.py}`, `services/research-worker/tests/*`, `services/desk-api/src/routes/internal_research.rs`, `crates/storage/src/research.rs`, and a new `deploy/compose.model-egress.yaml`.
Work:
- Pick the adapter per profile, so fixture profiles use the fixture adapter and others use their real adapter. This replaces the global `--provider`.
- Fetch credentials through the internal endpoint.
- Look up durable node results before reserving.
- Put `tool_calls`, `reasoning_tokens`, evidence detail, `parent_event_ids` and `causation_id` on role events (`research.rs:1460-1468`).
- Add an egress overlay plus an Ollama route.

### W5: Agent Studio controls do something
Owns `services/desk-api/src/routes/models.rs`, `crates/storage/src/profiles.rs`, `crates/storage/src/providers.rs`, `crates/storage/src/usage.rs`, and `services/desk-api/src/routes/internal_usage.rs`.
Work:
- A real probe (model list, or Ollama tags) behind the egress flag.
- A metered draft test, run as a research job on the standard evidence packet and charged within the test spend limit.
- Capabilities per model.
- Profile revoke and provider emergency disable.
- Enforce the per-role `max_day`.
- A pending-usage reconcile endpoint and the receipt revision it triggers.

### W6: replace fixture data shown as computed
Owns `crates/strategy/src/rank.rs`, `crates/strategy/src/screen.rs`, `fixtures/wide-spread-session/session.json`, and `crates/storage/src/summary.rs`.
Work:
- Derive the "why" text from actual gate outcomes and the user's mandate limit.
- Build equity history from journals and marks, or return an explicit empty series.
- Add daily-loss headroom to the summary.

### W7: UI wiring, within the prototype layout
Owns `apps/desk-web/src/**` except `api/schema.d.ts`.
Work:
- Agent activity card from the latest run snapshot (`desk.tsx:88-103`).
- Desk subtitle from the summary session date (`copy.ts:51`).
- A test-connection action and a capabilities view in `BrokerForm`.
- Opportunities and receipts for a selected run (`getRunOpportunities`, `getTradeReceipt`).
- Strategy card via `getStrategyVersion`; lab polling via `getEvaluation`.
- A sign-out action (`logout`).
- Show pending-cost and "uncovered" states from the new fields.
- Agree with the UI-parity agent before changing any visible markup.

### W8 (lowest): platform gaps
Owns `crates/strategy/src/manifest.rs`, `crates/storage/src/reference.rs`, a new `crates/storage/src/webhooks.rs`, a new `crates/storage/src/audit_digest.rs`, and new `services/desk-api/src/routes/webhooks.rs`.
Work:
- Verify the manifest signature.
- A signed daily audit digest.
- Outbox webhooks with HMAC, key ID and replay window (only if the product owner keeps them in scope; the prototype has no surface for them).

### Needs a product decision, not code
- Spec surfaces that the prototype lacks: Developer Console, strategy fork/compare/lineage, Desk daily-loss headroom tile, and an inspector Costs tab. The user asked for the UI to match the prototype exactly, so the user must choose between the prototype and the spec for these.
- gRPC versus internal REST (chapter 2).
- Real market-data ingest (chapter 3) needed for a non-fixture Alpaca paper session. Locally this can only be tested against a mock without credentials.
