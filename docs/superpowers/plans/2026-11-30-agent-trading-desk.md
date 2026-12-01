# Agent Trading Desk: implementation plan

> For agentic workers: you start with zero context. Read **section 0** completely, then your task section. Do not read other task sections unless your task tells you to. Design rationale: `docs/superpowers/specs/2026-11-30-agent-trading-desk-design.md` (the "design doc"). Path ownership: `docs/superpowers/plans/ownership.md`. Use test-first development: write the failing test, run it, implement, re-run. Do **not** commit (the lead commits). Do not edit paths you do not own.

**Goal.** A local, offline, paper-only Agent Trading Desk (spec gates A, B, C plus local D/E parts). The Vector UI is ported exactly and wired to a Rust + Python + PostgreSQL backend.

**Architecture.** One Rust binary `deskctl` (serve | worker | migrate | health | host CLI). A Python LangGraph research worker that talks to Rust only through `/internal/v1`. PostgreSQL 16 with RLS. A React app that is a markup-identical port of `docs/requirements/ui-reference/app.js`. Shared truth lives in `contracts/`.

**Waves.**

| Wave | Tasks | Parallel? |
|---|---|---|
| 0 | W0 Foundation | single agent |
| 1 | A Research numeric core · B1 Order execution & account worker · B2 Admission & trading API · C Brokers · D API platform · E Research worker (Python) · F1 Web shell & account screens · F2 Web Agent Room & configuration screens · G Ledger & economics | all 9 in parallel |
| 2 | I Integration & acceptance · P Packaging & deskctl · U UI visual parity | I and U start together; P starts together and re-runs acceptance after I reports green |

---

## 0. Rules every agent follows

### 0.1 Environment (macOS arm64)
```bash
export PATH="$HOME/.cargo/bin:$PATH"          # Rust stable 1.100 via rustup
export DATABASE_URL=postgres://localhost:5432/desk_dev   # owner connection, used by sqlx macros and #[sqlx::test]
export DESK_FIXTURES_DIR="$PWD/fixtures"
export DESK_STRATEGIES_DIR="$PWD/strategies"
```
- PostgreSQL 16 (Homebrew) on localhost:5432. The current macOS user is superuser. Start it with `brew services start postgresql@16` if `pg_isready` fails.
- Node 25 + pnpm 11, Python 3.13 + uv, Docker 29.
- `scripts/dev-db.sh` (from W0) is idempotent. It creates the roles `desk_api`, `desk_worker` and `desk_research` (LOGIN, password `dev`, NOSUPERUSER, NOBYPASSRLS), recreates `desk_dev`, applies `db/migrations` and loads reference data. **Wave 1 agents never run it.** Schema is frozen, and re-creating `desk_dev` under other agents breaks their builds. If `desk_dev` is missing, stop and report.

### 0.2 Shared tree, shared machine: how not to break each other
1. **Per-task Cargo target dir.** Always export `CARGO_TARGET_DIR=$PWD/target/<task-id>` (for example `target/A`). Never run `cargo clean` without it.
2. **Build only your crates.** Use `cargo test -p <your-crate>` or `cargo check -p <crate>`. Never run `cargo test --workspace` in Wave 1.
3. **Never edit `Cargo.toml`, `Cargo.lock`, `pyproject.toml`, `uv.lock`, `package.json` or `pnpm-lock.yaml`.** W0 pre-declares every dependency. If one is truly missing, write `BLOCKER: need <dep>` in your final report and work around it. Use offline flags: `cargo --locked`, `uv sync --frozen`, `pnpm install --frozen-lockfile`.
4. **Keep owned crates compiling at all times.** Other tasks compile your crate as a dependency. Change in small steps and run `cargo check -p <crate>` after each. Never leave a public W0 signature changed. Public signatures defined in this plan are **frozen**. You may add new public items but must not rename or remove these.
5. **Database isolation.** Rust DB tests use `#[sqlx::test(migrator = "storage::MIGRATOR")]`, which creates a fresh database per test. Python tests use `desk_research_test_<pid>` (see task E). Integration tests (Wave 2) use `desk_it_<random>`. Nobody writes to `desk_dev` except W0's script.
6. **Ports.** Unit and API tests are in-process (no ports). Anything that must listen binds `127.0.0.1:0` (random free port).
7. **Cross-task calls.** If your code calls a function owned by another Wave 1 task, that function is a `todo!()` stub until its owner finishes. Test your own layer with fakes and data you insert directly. Mark any test that needs the other task's implementation `#[ignore = "needs task X"]` (pytest: `@pytest.mark.skip(reason="needs task X")`). Wave 2 removes those markers.
8. **Contracts are read-only for Wave 1.** If a contract is wrong, implement the closest compliant behaviour and report `CONTRACT ISSUE: <file>#<pointer>: <problem>`.
9. **Library versions.** Versions below were checked against the registries on 2026-11-30. W0 re-verifies them with `cargo search`, `uv pip index versions` / `uv add --dry-run` and `pnpm view <pkg> version`, and pins what resolves.
10. **Final report** (every task): files changed, commands run with pass/fail counts, ignored tests and why, BLOCKER / CONTRACT ISSUE lines.
11. **Machine load.** Nine agents share 10 cores / 16 GB. Always `export CARGO_BUILD_JOBS=2`. Run `cargo check` before `cargo test`. Never start a second build while one of yours is running.
12. **desk-api test filters.** Acceptance commands filter `cargo test -p desk-api` by a word (`research`, `trading`, `economics`, `platform`). Every desk-api test you write must have that word in its module path: A puts tests in `routes::research` / `routes::internal_research` / `research::*`, B2 in `trading::tests`, G in `economics::tests`, D in `platform::tests` (put **all** D handler tests under `src/platform/tests/`, even for identity or SSE routes).
13. **Database roles in tests.** `TestApp` and the worker test context run handlers with pools connected as `desk_api` / `desk_worker` (not the superuser), so RLS is real. Seeding and fixture inserts use the owner pool `TestApp.pool`. A tenant-isolation test that passes under the superuser proves nothing.

### 0.3 Glossary of fixed values
- Seed tenant `00000000-0000-4000-8000-000000000001`, user `…0003`, paper account `…0002` (opening cash 25884.60), live account `…0004` (disabled), mandate `…0010`, seeded run display id `R-1042`. Run UUID rule (A's `start_run`): when `pace_mode = seed`, `run_id = 00000000-0000-4000-8000-` + the display number zero-padded to 12 digits (R-1042 → `00000000-0000-4000-8000-000000001042`, exactly as in `fresh-install.json`); otherwise `Uuid::new_v4()`.
- Two expiries, never mixed: **decision expiry** (`decision.expires_at`, sim time for fixture runs = `decided_at + 60 s` = 15:11:00Z) is checked only in T1 against the run clock (`bar_time(session_start, run_clock.bar)`). **Intent expiry** (`order_intent.expires_at`, the `p_expiry` argument of `desk.reserve_entry`, which compares with `clock_timestamp()`) is always wall clock: `wall_now + 24 h` for simulated-clock runs (session-day TIF), `wall_now + (decision.expires_at − decided_at)` for wall-clock runs. T2's gateway recheck uses the intent expiry against the wall clock. Passing the sim-time decision expiry to `reserve_entry` would fail every fixture approval with 'invalid or expired terms'.
- Status vocabularies: mandate `Authority` (`review|auto_paper|research_only`) maps to `decision.authority` (`approval_required|mandate_authorized|research_only`). Decision status on creation: `pending_approval` (review), `auto_authorized` (auto_paper / evaluation, set by T1 with `approval.disposition = 'mandate_authorized'`), `rejected` (research_only or gate failure). Human approval → `approved`; decline → `declined`; expiry → `expired`; requote → old `superseded` (with `superseded_by`).
- Fixture session: `fixtures/earnings-session/session.json` (a copy of `contracts/test-vectors/earnings-session.json`). Bar *i* = `2026-11-20T15:00:00Z + i min` = 10:*ii* ET.
- Strategy ids: `event-continuation@3` ("Event continuation"), `range-breakout@2` ("Range breakout"), `trend-following@4` ("Trend following").
- Role order (index 0..8): coordinator, news_analyst, technical_analyst, quant_researcher, strategy_selector, challenger, portfolio_planner, position_monitor, outcome_reviewer. Index −1 = "Paper gateway".

### 0.4 Pinned dependency set (W0 declares; everyone uses)
Rust `[workspace.dependencies]`:
```toml
tokio = { version = "1.54", features = ["full"] }
tokio-util = { version = "0.7", features = ["rt"] }
tokio-stream = { version = "0.1", features = ["sync"] }
futures = "0.3"
async-trait = "0.1"
async-stream = "0.3"
axum = { version = "0.8", features = ["macros"] }
tower = { version = "0.5", features = ["util"] }
tower-http = { version = "0.6", features = ["trace", "fs", "timeout", "limit", "request-id", "set-header"] }
http-body-util = "0.1"
sqlx = { version = "0.8.6", default-features = false, features = ["runtime-tokio", "postgres", "macros", "migrate", "uuid", "chrono", "rust_decimal", "json"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
rust_decimal = { version = "1.37", features = ["serde-with-str", "maths"] }
rust_decimal_macros = "1.37"
uuid = { version = "1", features = ["v4", "serde"] }
chrono = { version = "0.4", features = ["serde"] }
thiserror = "2"
anyhow = "1"
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter", "json"] }
clap = { version = "4.5", features = ["derive", "env"] }
reqwest = { version = "0.12", default-features = false, features = ["json", "rustls-tls", "stream"] }
tokio-tungstenite = { version = "0.30", features = ["rustls-tls-webpki-roots"] }
sha2 = "0.10"
hex = "0.4"
base64 = "0.22"
url = "2"
wiremock = "0.6"
proptest = "1"
tempfile = "3"
```
If `tower-http 0.6` does not resolve against `axum 0.8`, use the newest that does and report it. `serde_json` must NOT enable `preserve_order` (canonical digests rely on BTreeMap ordering).

Python (`services/research-worker/pyproject.toml`, `requires-python = ">=3.13"`):
`langgraph>=1.2,<1.3`, `langgraph-checkpoint-postgres>=3.2,<3.3`, `psycopg[binary]>=3.3,<3.4`, `psycopg-pool>=3.3,<3.4`, `pydantic>=2.14,<3`, `httpx>=0.28,<0.29`, `jsonschema>=4.26,<5`, `referencing>=0.36`. Dev group: `pytest>=9`, `pytest-asyncio>=1.5`, `respx>=0.22`, `mypy>=2`, `ruff>=0.17`, `types-jsonschema>=4.25`. `.python-version` pins 3.13.

Web (`apps/desk-web/package.json`): `react@^19.3.1`, `react-dom@^19.3.1`. Dev: `typescript@~5.9.3`, `vite@^8.4.0`, `@vitejs/plugin-react@^6.3.0`, `vitest@^5.1.2`, `jsdom@^31.0.1`, `@testing-library/react@^16.3.3`, `@testing-library/user-event@^14.6.13`, `@types/react@^19.3.3`, `@types/react-dom@^19.3.0`, `@playwright/test@^1.65.1`, `openapi-typescript@^7.13.0`, `@testing-library/dom@^10.4.2`, `@types/node@^26.6.0`, `@types/jsdom@^28`, `@redocly/cli@^2` (only if openapi-typescript cannot resolve external `$ref`s). If a major does not resolve with the others, step down one major and report it. (W0 result: all resolve and run on Node 25.5; `vitest` 5 and `jsdom` 31 only warn about their `engines` ranges. `@redocly/cli` was not needed.)

---

## Wave 0: W0 Foundation (single agent)

**Goal.** Create the repository skeleton from spec 19.2, every manifest with every dependency, the complete `domain` crate, shared storage primitives, migrations, reference data, fixtures, strategies, Pydantic and TS contract types, and compiling stubs for every module. When W0 is done, all seven Wave 1 agents can start and build independently.

**Read first.** Design doc sections 5–8. All of `contracts/`. Spec chapters 2, 12, 18 and 19.2/19.5. `docs/requirements/appendix/*`.

**Owned paths (Wave 0).** Everything listed in `ownership.md` with owner W0, plus temporary creation of every Wave 1 stub file. Wave 1 owners take those files over when Wave 1 starts.

### W0.1 Repository skeleton
Create the following (all directories from spec 19.2 exist after W0):
```
Cargo.toml                    workspace; members = crates/*, services/desk-api, services/account-worker, apps/deskctl, tests/acceptance
rust-toolchain.toml           [toolchain] channel = "stable", components = ["rustfmt","clippy"]
.gitignore                    target/, node_modules/, .venv/, dist/, secrets/, *.local, .env, deploy/.env
Makefile                      targets below
scripts/dev-db.sh             roles + desk_dev + migrations + reference data (idempotent)
scripts/gen-contract-types.sh regenerates apps/desk-web/src/api/schema.d.ts and checks Python models load
crates/{domain,market,features,strategy,risk,execution,brokers,ledger,sim,storage}/
services/desk-api/  services/account-worker/  services/research-worker/
apps/desk-web/  apps/deskctl/
contracts/ (exists, read-only)  strategies/{event-continuation,range-breakout,trend-following}/
db/migrations/  db/reference/  fixtures/{earnings-session,wide-spread-session}/
deploy/ (empty .gitkeep; owned by P)  tests/{acceptance,ui-parity,contract}/
```
Makefile targets: `dev-db` (runs scripts/dev-db.sh), `check` (cargo check --workspace --locked), `test-rust` (cargo test --workspace --locked), `test-py` (cd services/research-worker && uv run pytest), `test-web` (cd apps/desk-web && pnpm test && pnpm typecheck), `contracts` (python3 tests/contract/validate_contracts.py), `ci` (contracts check test-rust test-py test-web).

### W0.2 Manifests (all dependencies pre-declared)
- Root `Cargo.toml`: `[workspace.dependencies]` exactly as in 0.4. `[profile.dev] debug = 1`, `[profile.release] lto = "thin"`.
- Crate dependencies (use `{ workspace = true }`):
  - domain: serde, serde_json, rust_decimal, rust_decimal_macros, uuid, chrono, thiserror, sha2, hex. dev: proptest.
  - market: domain, serde, serde_json, chrono, rust_decimal, thiserror, sha2, hex.
  - features: domain, market, rust_decimal, thiserror, serde.
  - strategy: domain, market, features, risk, serde, serde_json, rust_decimal, thiserror.
  - risk: domain, rust_decimal, serde, thiserror. dev: proptest.
  - execution: domain, rust_decimal, serde, thiserror, uuid, chrono. dev: proptest.
  - sim: domain, market, execution (for `Side`), rust_decimal, serde, serde_json, thiserror, chrono.
  - brokers: domain, sim, execution, async-trait, futures, tokio, tokio-stream, reqwest, tokio-tungstenite, serde, serde_json, rust_decimal, chrono, thiserror, sha2, hex, tracing, uuid. dev: wiremock, tokio, tempfile.
  - ledger: domain, execution (for `Side`), rust_decimal, serde, serde_json, chrono, uuid, thiserror. dev: proptest.
  - storage: domain, market, features, strategy, risk, execution, ledger, sqlx, serde, serde_json, rust_decimal, uuid, chrono, thiserror, tracing, tokio, futures, sha2, hex. (Area modules call the pure crates; none of those depend on storage. Keep this graph acyclic: pure crates never depend on storage, desk-api or account-worker. `storage` also depends on `brokers`, because the frozen `booking`/`dispatch` signatures take `BrokerFill` and `CommandOutcome`; `brokers` itself never depends on `storage`.)
  - W0 additionally declared (so Wave 1 does not need to): `url` (storage, desk-api, brokers), `chrono` (features, strategy), `uuid` (strategy), `sha2`/`hex`/`serde_json` (execution), `base64` (storage), `tokio-util` (desk-api, brokers), `async-trait` (desk-api), and common dev-dependencies (`rust_decimal_macros`, `proptest`, `tempfile`, `wiremock`, `serde_json`) where useful. Each `Cargo.toml` is authoritative.
  - desk-api (lib `desk_api`): domain, market, features, strategy, risk, execution, ledger, brokers, storage, account-worker (for reconcile delegation), axum, tower, tower-http, tokio, tokio-stream, futures, async-stream, serde, serde_json, sqlx, uuid, chrono, rust_decimal, thiserror, anyhow, tracing, sha2, hex, base64. dev: http-body-util, tower, tempfile. Feature `testkit` (default off; enabled in its own dev-dependencies via `desk-api = { path = ".", features = ["testkit"] }`, or with `#[cfg(any(test, feature = "testkit"))]`).
  - account-worker (lib `account_worker`): domain, market, risk, execution, ledger, sim, brokers, storage, tokio, tokio-util, futures, sqlx, serde, serde_json, rust_decimal, chrono, uuid, thiserror, anyhow, tracing. dev: tempfile.
  - deskctl (bin `deskctl`): desk-api, account-worker, storage, domain, clap, tokio, tokio-util, reqwest, serde, serde_json, anyhow, tracing, tracing-subscriber, sqlx, sha2, hex, uuid, chrono, tempfile.
  - tests/acceptance (package `acceptance`, `publish = false`, tests only): all of the above plus reqwest, tempfile, wiremock.
- Run `cargo generate-lockfile` and `cargo check --workspace --locked`.
- `services/research-worker/pyproject.toml` (hatchling build, package `research_worker` under `src/`, console script `research-worker = "research_worker.cli:main"`, pytest config `asyncio_mode = "auto"`, `testpaths = ["tests"]`). Run `uv lock` and `uv sync`.
- `apps/desk-web/package.json`: scripts `dev` (vite), `build` (tsc -b && vite build), `preview`, `test` (vitest run), `typecheck` (tsc -b --noEmit), `gen:api` (openapi-typescript ../../contracts/openapi/desk-api.v1.yaml -o src/api/schema.d.ts), `e2e` (playwright test). `vite.config.ts` proxies `/v1` and `/setup` to `http://127.0.0.1:8080`. `tsconfig.json` strict. `index.html` uses the prototype `<head>` meta tags verbatim (charset, viewport `width=device-width,initial-scale=1,viewport-fit=cover`, `theme-color #19182c`, title `Vector Trading Desk`). Run `pnpm install` to produce `pnpm-lock.yaml`. Install Playwright browsers: `pnpm exec playwright install chromium`.

### W0.3 `crates/domain`: implement fully, with tests
Public API (frozen; module names matter):
```rust
// lib.rs
pub mod ids; pub mod money; pub mod time; pub mod enums; pub mod events;
pub mod proposal; pub mod policy; pub mod digest; pub mod error; pub mod fixture;
pub use rust_decimal::Decimal;

// ids.rs: uuid newtypes, #[serde(transparent)], Copy, Eq, Hash, Ord, Display, FromStr, new_v4(), from_uuid(Uuid), as_uuid() -> Uuid
TenantId, UserId, AccountId, MandateId, RunId, DecisionId, IntentId, EpisodeId, EventId, TradeId, ReservationId, AttemptId, EvaluationId, ProviderId, ConnectionId

// money.rs
pub enum Currency { Usd }                    // serde "USD"; FromStr rejects everything else (DomainError::Currency)
pub fn parse_decimal(s: &str) -> Result<Decimal, DomainError>;   // contracts/test-vectors/numeric.json#decimal_parsing
pub fn fmt2(d: Decimal) -> String;           // round half-even to 2 dp, always 2 digits: "2003.00", "-2.00"
pub fn fmt_dp(d: Decimal, dp: u32) -> String;
pub fn usd(d: Decimal) -> String;            // "$50.00", "$2,001.20", "-$46.60" (2 dp, thousands sep)
pub fn usd_whole(d: Decimal) -> String;      // "$2,003" (used in gate message INSUFFICIENT_CAPITAL)
pub struct Money { pub amount: Decimal, pub currency: Currency }  // checked_add/checked_sub -> Result<Money, DomainError> (currency mismatch, overflow)
pub struct Price(Decimal);  impl Price { pub fn new(d: Decimal) -> Result<Self, DomainError> /* >0, <=8dp */; pub fn get(&self) -> Decimal; pub fn is_on_tick(&self, tick: Decimal) -> bool }
pub struct Quantity(i64);   impl Quantity { pub fn new(q: i64) -> Result<Self, DomainError> /* > 0 */; pub fn get(&self) -> i64 }

// time.rs
pub trait Clock: Send + Sync { fn now(&self) -> chrono::DateTime<chrono::Utc>; }
pub struct SystemClock; pub struct FixedClock(pub DateTime<Utc>);
pub fn bar_time(session_start: DateTime<Utc>, bar: u32) -> DateTime<Utc>;      // + bar minutes
pub fn bar_label_et(bar: u32) -> String;                                         // "10:02" (prototype clockAt)

// enums.rs: serde names exactly as in contracts/schemas/defs.v1.json
pub enum Environment { Paper, Live }          // "paper"/"live"
pub enum RoleKey { Coordinator, NewsAnalyst, TechnicalAnalyst, QuantResearcher, StrategySelector, Challenger, PortfolioPlanner, PositionMonitor, OutcomeReviewer }
impl RoleKey { pub const ALL: [RoleKey; 9]; pub fn index(self) -> i16; pub fn from_index(i: i16) -> Option<Self>;
               pub fn key(self) -> &'static str; pub fn display_name(self) -> &'static str; pub fn duty(self) -> &'static str;
               pub fn allowed_tools(self) -> [&'static str; 2]; pub fn event_type(self) -> EventType /* per internal.v1 appendRoleEvent */ }
pub enum RunStatus { Researching, ReviewReady, Accepted, PartialFill, Open, Exiting, Closed, Declined, Abstained } // serde "Review ready", "Partial fill"
impl RunStatus { pub fn is_terminal(self) -> bool; pub fn is_active_order(self) -> bool /* Accepted|PartialFill|Open|Exiting */ }
pub enum OrderState { RiskAccepted, Ready, Submitting, Acknowledged, PartiallyFilled, Filled, Rejected, Expired, Canceled, CancelPending, ReplacePending, SubmissionUnknown } // snake_case
pub enum TapeKind { Observe, Decision, Order, Buy, Sell, Gate, Review }
pub enum Authority { Review, AutoPaper, ResearchOnly }   // "review","auto_paper","research_only"; fn ui_label() -> "Review every proposal" | "Automatic paper execution" | "Research only"
pub enum RunVariant { Baseline, NewsAnalyst, FullTeam }
pub enum FixtureId { EarningsSession, WideSpreadSession } // "earnings-session"; fn dataset_label() -> "Earnings session" | "Wide-spread session"
pub enum PaceMode { Stream, Instant, Seed }
pub enum GateCode { MandatePaused, ResearchOnly, StrategyNotApproved, InsufficientCapital, LossLimit, ModelBudget, OutstandingOrder, SpreadLimit, AccountPaused, LiveDisabled } // SCREAMING_SNAKE
impl GateCode { pub fn message(self, reservation: Option<Decimal>, max_spread_bp: Option<Decimal>) -> String } // numeric.json#gates.messages
pub enum RejectionCode { SpreadLimit, ScoreNotPositive, LowerBoundNotPositive, NoModelSupport, NoExecutableQuote, Capacity, StressLimit, Warmup, NotInUniverse }
pub enum GatewayKind { Simulator, AlpacaPaper, RobinhoodMcp }  // "simulator","alpaca_paper","robinhood_mcp"

// events.rs: mirrors contracts/schemas/event-envelope.v1.json exactly (serde rename "type" <-> event_type)
pub enum EventType { RunCreated, SnapshotPinned, /* … every enum value, serde "run.created" … */ }
pub struct TapeDisplay { pub bar: u32, pub role: i16, pub kind: TapeKind, pub title: String, pub detail: String, pub qty: i64, pub price: Decimal }
pub struct EventEnvelope { pub schema_version: u32, pub event_id: EventId, #[serde(rename="type")] pub event_type: EventType, pub seq: i64,
  pub tenant_id: TenantId, pub account_id: AccountId, pub run_id: RunId, pub decision_id: Option<DecisionId>, pub environment: Environment,
  pub parent_event_ids: Vec<String>, pub correlation_id: uuid::Uuid, pub causation_id: Option<uuid::Uuid>, pub producer: String,
  pub occurred_at: DateTime<Utc>, pub recorded_at: DateTime<Utc>, pub strategy_version: Option<String>, pub evidence_refs: Vec<String>,
  pub summary: String, pub payload: serde_json::Value, pub display: Option<TapeDisplay>, pub tape: bool }

// proposal.rs: mirrors proposal.v1.json and strategy-manifest ExitPolicy
pub struct ExitPolicy { pub protective_stop: ProtectiveStop, pub scale_out: ScaleOut, pub trailing_exit: TrailingExit, pub review_after_entry_bars: u32, pub time_stop_bar: u32 }
pub struct Proposal { /* every field of proposal.v1.json, Decimal money with serde as 2-dp strings via domain::money::serde_money2 */ }
pub struct RunnerUp { pub strategy_version: String, pub instrument_id: String, pub score_bp: Decimal }
pub mod serde_money2 { /* serialize Decimal as fmt2 string; deserialize via parse_decimal */ }

// policy.rs: MandatePolicy with every field + Default exactly as OpenAPI components.schemas.MandatePolicy defaults
pub struct MandatePolicy { … }  impl Default for MandatePolicy
pub fn strategy_id_for_label(label: &str) -> Option<&'static str>;  // "Event continuation" -> "event-continuation@3", etc.
pub fn strategy_label_for_id(id: &str) -> Option<&'static str>;

// digest.rs
pub fn canonical_json(v: &serde_json::Value) -> String;     // numeric.json#canonical_digest
pub fn sha256_hex(bytes: &[u8]) -> String;
pub fn canonical_digest<T: serde::Serialize>(v: &T) -> String; // "sha256:<hex>"

// error.rs
pub enum DomainError { Decimal(String), Currency(String), Price(String), Quantity(String), Invalid(String) }   // thiserror
pub enum ErrorCode { Validation, Unauthenticated, Forbidden, NotFound, Conflict, IdempotencyConflict, PreconditionFailed, RequoteRequired, Expired, PolicyRejected, BudgetExhausted, Paused, Fenced, LiveDisabled, UnsupportedCapability, RateLimited, Unavailable, Internal } // SCREAMING_SNAKE serde
pub enum RetryClass { None, Safe, AfterReconcile, AfterRequote }
pub struct Violation { pub field: String, pub message: String }
pub struct ApiError { pub code: ErrorCode, pub message: String, pub violations: Vec<Violation>, pub retry_class: RetryClass,
                      pub next_action: Option<String>, pub gate: Option<GateCode>, pub current: Option<serde_json::Value> }
impl ApiError { pub fn http_status(&self) -> u16 /* VALIDATION 422, UNAUTHENTICATED 401, FORBIDDEN 403, LIVE_DISABLED 403, NOT_FOUND 404, CONFLICT 409, IDEMPOTENCY_CONFLICT 409, REQUOTE_REQUIRED 409, BUDGET_EXHAUSTED 409, FENCED 409, PAUSED 409, PRECONDITION_FAILED 412, EXPIRED 410, POLICY_REJECTED 422, UNSUPPORTED_CAPABILITY 422, RATE_LIMITED 429, UNAVAILABLE 503, INTERNAL 500 */;
               pub fn new(code, msg) -> Self; pub fn policy(gate: GateCode, msg: String) -> Self; pub fn not_implemented() -> Self /* INTERNAL "not implemented" 501 special-case: http_status 501 when message == "not implemented" */ }

// fixture.rs: serde mirror of contracts/schemas/fixture-session.v1.json. Pure (from_str only, no IO).
pub struct SessionFixture { … }   // maps that contain "$comment" keys use serde_json::Value or BTreeMap<String, Value>; accessor fns skip keys starting with '$'
impl SessionFixture { pub fn from_json_str(s: &str) -> Result<Self, DomainError>; pub fn bar_count(&self) -> u32; pub fn decided_at(&self) -> DateTime<Utc>; pub fn expires_at(&self) -> DateTime<Utc> }
```
Tests: every case in `numeric.json#decimal_parsing` and `#canonical_digest` (including `proposal_case`, digest equality), `GateCode::message` for all codes, serde round trip of the event-envelope example and proposal_case, RunStatus serde names, `bar_label_et(2) == "10:02"`, `usd_whole(2003) == "$2,003"`, proptest: `fmt2(parse(fmt2(x))) == fmt2(x)`.

### W0.4 Migrations, reference SQL, reference data
- Split `contracts/db/schema.sql` at the `-- @migration <file>` markers into `db/migrations/0001_identity.sql` … `0006_experience_billing.sql` (sqlx naming `<version>_<name>.sql`; keep the content byte-for-byte below each marker).
- Copy `docs/requirements/appendix/core.sql` to `db/reference/core.sql` unchanged.
- `scripts/dev-db.sh`: create roles if missing → `dropdb --if-exists desk_dev && createdb desk_dev` → `sqlx migrate run --source db/migrations --database-url $DATABASE_URL` (install `cargo install sqlx-cli --version ^0.8 --no-default-features --features postgres --locked` if missing) → `cargo run -p deskctl --locked -- migrate --load-reference --database-url $DATABASE_URL` (loads strategies, evidence, marks) → `psql desk_dev -c 'select count(*) from desk.strategy_version'` must print 3.

### W0.5 Fixtures and strategies
- `fixtures/earnings-session/session.json` = copy of `contracts/test-vectors/earnings-session.json`. `fixtures/earnings-session/fixture.json` and `check_receipt.py` = copies of the appendix files.
- `fixtures/wide-spread-session/session.json` = earnings session with `wide-spread-session.json#overrides` applied (deep-merge top-level keys), plus a `README` line is NOT needed.
- `strategies/<name>/manifest.json` for the three strategies (schema `strategy-manifest.v1.json`). Event continuation uses the fixture `exit_policy`, `cost_assumptions {fee_per_execution "0.10", adverse_execution_per_share "0.07"}`, `sizing {method min_of_caps, lot_size 1, sizing_ceiling_qty 500}`, `requires_native_protection true`, status `forward_paper`. Range breakout uses status `shadow`. Trend following uses status `backtest` and `requires_native_protection false`. Compute `content_digest` = `canonical_digest(manifest without content_digest and signature)`, `signature: "unsigned-local"`. `strategies/<name>/model.json` holds the frozen payoff artifact rows for that strategy, copied from the session `pairs.rows`.

### W0.6 `crates/storage`: shared primitives implemented fully; area modules stubbed
```rust
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../db/migrations");
pub async fn connect(url: &str, max_connections: u32) -> Result<sqlx::PgPool, StorageError>;
pub mod error {
  pub enum StorageError { Sqlx(sqlx::Error), Retryable(String) /* 40001/40P01 */, NotFound(&'static str), Conflict(String), Fenced, Api(domain::error::ApiError), Domain(domain::error::DomainError) }
  impl From<StorageError> for domain::error::ApiError  // NotFound->NOT_FOUND, Conflict->CONFLICT, Fenced->FENCED, Api(e)->e, else INTERNAL
}
pub mod tx {
  pub type Tx<'a> = sqlx::Transaction<'a, sqlx::Postgres>;
  /// BEGIN ISOLATION LEVEL SERIALIZABLE; SELECT set_config('desk.tenant_id', $1, true)
  pub async fn scoped(pool: &PgPool, tenant: TenantId) -> Result<Tx<'static>, StorageError>;
  /// scoped_snapshot: REPEATABLE READ, READ ONLY (getRunSnapshot)
  /// read committed variant for read-only projections
  pub async fn scoped_read(pool: &PgPool, tenant: TenantId) -> Result<Tx<'static>, StorageError>;
  /// Runs f in a scoped tx, commits, retries up to 5 times on Retryable/serialization failures with 10*2^n ms + jitter.
  pub async fn with_retry<T, F>(pool: &PgPool, tenant: TenantId, f: F) -> Result<T, StorageError>
    where F: for<'c> FnMut(&'c mut Tx<'static>) -> futures::future::BoxFuture<'c, Result<T, StorageError>> + Send, T: Send;
}
pub mod trace {
  pub struct NewEvent { pub run_id: RunId, pub account_id: AccountId, pub environment: Environment, pub decision_id: Option<DecisionId>,
    pub event_type: EventType, pub producer: String, pub producer_key: String, pub occurred_at: DateTime<Utc>,
    pub parent_event_ids: Vec<String>, pub causation_id: Option<Uuid>, pub strategy_version: Option<String>,
    pub evidence_refs: Vec<String>, pub summary: String, pub payload: serde_json::Value, pub display: Option<TapeDisplay>, pub tape: bool }
  pub struct AppendResult { pub seq: i64, pub event_id: EventId, pub replayed: bool }
  /// Idempotent on (run, producer, producer_key). Allocates seq via UPDATE workflow_run SET last_seq = last_seq+1 RETURNING.
  /// correlation_id = run_id. Activity rule (shared with B's driver, which calls `trace::activity_for_bar` when the clock reaches a bar):
  /// a tape event produces activity '<display_id> · <bar_label_et(bar)> ET · <title>' (kind 'Paper trace', at = wall now) exactly once,
  /// when BOTH the event exists and run_clock.bar >= display.bar, EXCEPT when run_clock.pace_mode = 'seed' (seed instant phase, bars <= 10).
  /// Dedupe key: activity message (unique per run+bar+title) checked inside the tx.
  /// `append` applies this rule to its own event (writes the activity at once when run_clock.bar >= display.bar already);
  /// `activity_for_bar` covers events appended earlier whose bar is reached later. Both are no-ops for non-tape events.
  pub async fn activity_for_bar(tx: &mut Tx<'_>, tenant: TenantId, run: RunId, bar: u32) -> Result<(), StorageError>;
  pub async fn append(tx: &mut Tx<'_>, tenant: TenantId, ev: NewEvent) -> Result<AppendResult, StorageError>;
  /// Events with seq > after; when visible_bar is Some(b) only events whose display is None or display.bar <= b.
  pub async fn list_after(tx: &mut Tx<'_>, run: RunId, after: i64, visible_bar: Option<u32>, limit: i64) -> Result<Vec<EventEnvelope>, StorageError>;
}
pub mod activity { pub async fn log(tx: &mut Tx<'_>, tenant: TenantId, kind: &str, message: &str, at: DateTime<Utc>, env: Option<Environment>) -> Result<(), StorageError>; }
pub mod idempotency {
  pub enum Lookup { Miss, Hit { status: u16, body: serde_json::Value }, Conflict }
  pub fn request_hash<T: serde::Serialize>(body: &T) -> String;          // canonical_digest
  pub async fn lookup(tx: &mut Tx<'_>, scope: &str, key: &str, request_hash: &str) -> Result<Lookup, StorageError>;
  pub async fn store(tx: &mut Tx<'_>, tenant: TenantId, scope: &str, key: &str, request_hash: &str, status: u16, body: &serde_json::Value) -> Result<(), StorageError>;
}
pub mod reference { /// owner connection only (migrator). Loads strategies/*/manifest.json into strategy_version, fixtures/*/session.json evidence into evidence_item and bars into mark. Idempotent (ON CONFLICT DO NOTHING).
  pub async fn load(pool: &PgPool, fixtures_dir: &Path, strategies_dir: &Path) -> Result<ReferenceReport, StorageError>; }
pub mod seed { /// owner connection. Inserts the seed workspace from session.seed_workspace + contracts/examples/fresh-install.json values:
  /// tenant, user (owner, all scopes in getMe), membership, paper account (writer_epoch 1, available 25884.60, opening 25884.60, entry_enabled true),
  /// live account (entry_enabled false, live_disabled_reason 'Live trading is turned off by the operator. Nothing can be sent to a live broker.', available 0),
  /// workspace_preferences, run_display_seq(1042), mandate + mandate_version r1 active + mandate_allocation(2050.00),
  /// 6 model_provider rows (sort_order 0..5), 9 published model_profile_version rows (rev 1), 9 prompt_version rows,
  /// 3 broker_connection rows (simulator paper 'paper_tested'; alpaca paper 'proposed'; robinhood_mcp live 'proposed').
  /// seed() writes NO activity and NO usage_budget rows (task G upserts budgets lazily). The single seeded activity line
  /// 'KITE proposal ready for review' is written by task B1's driver when R-1042 reaches Review ready (timestamp = decided_at in seed pace).
  /// Returns ids. Does NOT start R-1042 (deskctl init / scripts/dev-seed.sh call POST /v1/mandates/{m}/runs with pace_mode=seed).
  pub async fn seed_workspace(pool: &PgPool, fixtures_dir: &Path) -> Result<SeedIds, StorageError>;
  /// Creates a session row and returns the raw bearer token (for tests and deskctl).
  pub async fn issue_session(pool: &PgPool, tenant: TenantId, user: UserId, scopes: &[&str], ttl_hours: i64) -> Result<String, StorageError>;
  pub async fn issue_setup_token(pool: &PgPool, tenant: TenantId, user: UserId) -> Result<String, StorageError>;
  /// Stores sha256(raw) as a one-use 24 h setup token (raw generated by `deskctl init` and mounted as a secret file).
  pub async fn store_setup_token(pool: &PgPool, tenant: TenantId, user: UserId, raw_token: &str) -> Result<(), StorageError>; }
/// seed rules: every insert runs inside `tx::scoped(pool, seed tenant)` (FORCE RLS applies to a non-superuser owner too).
/// `seed_workspace` is idempotent: if the seed tenant row exists it returns the existing ids and inserts nothing
/// (the migrator runs on every `compose up`).
pub mod testkit { /// always compiled (small). seed_workspace + issue_session in one call.
  pub async fn seeded(pool: &PgPool) -> SeededTenant; pub struct SeededTenant { pub ids: SeedIds, pub token: String }   // `seeded` also calls reference::load
  /// Pool on the same database as `owner` but logged in as `role` ('desk_api' | 'desk_worker' | 'desk_research', password 'dev').
  /// Derives the URL from owner.connect_options() (same host/port/database). Used by TestApp and worker tests so RLS is enforced.
  pub async fn role_pool(owner: &PgPool, role: &str) -> PgPool;
  /// Inserts a second tenant (user, paper account, mandate) and returns its session token. For isolation tests.
  pub async fn second_tenant(owner: &PgPool) -> SeededTenant; }
// Area modules: create each file with `//! Owner: task X` and the frozen signatures from that task's section, bodies todo!():
pub mod research;   // A
pub mod dispatch; pub mod booking; pub mod clock; pub mod positions; pub mod reconcile; pub mod lease; // B1
pub mod admission; pub mod orders; pub mod decisions; // B2
pub mod ledger; pub mod usage; pub mod receipts; pub mod settlement; pub mod summary;  // G
pub mod identity; pub mod mandates; pub mod workspace; pub mod providers; pub mod profiles; pub mod connections; pub mod runs_read; // D
```
`SeedIds { tenant: TenantId, user: UserId, paper_account: AccountId, live_account: AccountId, mandate: MandateId, providers: Vec<ProviderId>, connections: [ConnectionId; 3] }`.
Seed passwords and tokens: random from `Uuid::new_v4()` pairs (hex), stored only as sha256.
**DTOs and helper types (W0 writes them completely, Wave 1 never changes their fields).** Every `…Dto` named in a task section is a public serde struct whose fields, names, optionality and enum strings are generated by hand from the OpenAPI component of the same name (`DecisionDto` ↔ `Decision`, `RunClockDto` ↔ `RunClock`, `AccountSummaryDto` ↔ `AccountSummary`, …; Decimal fields use `domain::money::serde_money2` when the schema says 2 dp, else `rust_decimal` string serde). Input types: `ClockAction` = OpenAPI `controlRunClock` request (`Pause | Resume | Speed(u8) | Advance`, serde tag `action`); `ReserveRequest`, `AttemptStart`, `AttemptSettle` = internal.v1 request bodies; `CandidateRow` = OpenAPI `Candidate`. Types whose fields are written `{ … }` or `/* … */` in a task section and that only the owning task constructs (`ReceiptInputs`, `SimExchange`, `SimulatorAdapter`, adapters, `BookOutcome`, `ClaimedIntent`, `SimOrderStatus`) may get their fields completed by that owner in Wave 1.

Tests (`#[sqlx::test]`): migrations apply; RLS hides rows across two tenants for `desk_api` (`SET ROLE desk_api`); trace append is idempotent and allocates 1, 2, 3; idempotency lookup Miss/Hit/Conflict; `reserve_entry` happy path and 'account admission failed'; balanced-journal trigger rejects an unbalanced journal at commit; the reference `db/reference/core.sql` applies to an empty scratch DB (create it via `sqlx::test` with `migrations = false`) and its own `reserve_entry` rejects expired terms; `seed_workspace` creates exactly the rows listed.

### W0.7 Service and app skeletons (compiling stubs)
- `services/desk-api/src/`:
  - `lib.rs` (W0, frozen): `pub struct AppState { pub pool: PgPool, pub cfg: Arc<ApiConfig>, pub clock: Arc<dyn Clock>, pub sse: crate::sse::SseHub, pub session_keys: crate::models::SessionKeyStore, pub platform: crate::platform::PlatformState /* D-owned in-memory state: heartbeats, rate-limit buckets */ }`, `AppState::new(pool, cfg)`, modules `research`, `trading`, `economics`, `platform` (each `<name>/mod.rs`, owned by A, B2, G, D), the router wraps `ratelimit::apply(router, &state)` (D), `serve` calls `SseHub::shutdown()` on cancel, `pub fn router(state: AppState) -> axum::Router`, `pub async fn serve(cfg: ApiConfig, shutdown: CancellationToken) -> anyhow::Result<()>` (router + static UI from `cfg.web_dir` with SPA fallback to index.html + graceful shutdown).
  - `config.rs` (W0; also reads `DESK_COOKIE_SECURE`): `ApiConfig { listen: SocketAddr, database_url: String, mode: Environment, web_dir: Option<PathBuf>, fixtures_dir: PathBuf, strategies_dir: PathBuf, service_token: String, cookie_secure: bool }` with `from_env()` (DESK_LISTEN, DESK_DATABASE_URL or DESK_DB_HOST/DESK_DB_NAME/DESK_DB_USER + password file `/run/secrets/db_api`, DESK_MODE, DESK_WEB_DIR, DESK_FIXTURES_DIR, DESK_STRATEGIES_DIR, DESK_SERVICE_TOKEN_FILE).
  - `error.rs` (W0): `impl IntoResponse for ApiErrorResponse` (JSON body per defs Error, `X-Correlation-Id`), `pub type ApiResult<T> = Result<T, ApiErrorResponse>`.
  - `extract.rs` (W0, implemented): `Principal { tenant: TenantId, user: UserId, scopes: Vec<String> }` extractor (cookie `desk_session` or `Authorization: Bearer`, sha256 then `desk.resolve_session`; 401 otherwise), `Principal::require(&self, scope) -> ApiResult<()>` (403), `ServicePrincipal { tenant: TenantId }` extractor (bearer == cfg.service_token constant-time + `X-Desk-Tenant`), `IdempotencyKey(Option<String>)`, `IfMatch(Option<i32>)`, `CorrelationId(Uuid)`, plus `ServiceAuth` (service token without a tenant, for the heartbeat) and `ApiJson<T>` (JSON body whose rejection is VALIDATION).
  - `routes/mod.rs` (W0, frozen): merges `identity::routes()`, `workspace::routes()`, `mandates::routes()`, `runs_read::routes()`, `sse::routes()`, `models::routes()`, `connections::routes()`, `admin::routes()` (D); `research::routes()`, `internal_research::routes()` (A); `trading::routes()`, `internal_trading::routes()` (B); `economics::routes()`, `internal_usage::routes()` (G).
  - `routes/<area>.rs`: one per name above. Each registers **every path of its operations** (OpenAPI `x-owner`) with handlers returning `ApiError::not_implemented()`.
  - `sse.rs` (D stub): `#[derive(Clone)] pub struct SseHub { … }` with `pub fn new(pool: PgPool) -> Self` and `pub fn subscribe(&self, run: RunId) -> tokio::sync::broadcast::Receiver<i64>`.
  - `models.rs` (D stub): `#[derive(Clone, Default)] pub struct SessionKeyStore(Arc<Mutex<HashMap<ProviderId, String>>>)`.
  - `routes/identity.rs` (D) additionally registers the non-API HTML route `GET /setup?token=` (see task D); it is the only route outside `/v1` and `/internal/v1` besides the static UI.
  - `testkit.rs` (W0, `#[cfg(feature = "testkit")]`): `pub struct TestApp { pub router: Router, pub pool: PgPool /* owner, for seeding/inserts */, pub api_pool: PgPool /* desk_api, used by the router's AppState */, pub seeded: SeededTenant, pub service_token: String }`; `TestApp::new` seeds with the owner pool and builds `AppState` with `storage::testkit::role_pool(&pool, "desk_api")`; `impl TestApp { pub async fn new(pool: PgPool) -> Self; pub async fn get(&self, path) -> (StatusCode, Value); pub async fn post(&self, path, body: Value, headers: &[(&str,&str)]) -> (StatusCode, Value); pub async fn internal_post(&self, path, body) -> (StatusCode, Value) }`.
- `services/account-worker/src/lib.rs` (stubs; B1 owns): `WorkerConfig { database_url, worker_id: String, gateway: GatewayKind, sim_state_dir: PathBuf, fixtures_dir: PathBuf, strategies_dir: PathBuf, alpaca: Option<brokers::alpaca::AlpacaConfig>, reconcile_interval: Duration, sim_faults: sim::SimFaults /* DESK_SIM_FAULTS, comma list of flag names, e.g. "drop_ack_once,reject_stop_after_partial" */, decision_deadline: Duration /* DESK_DECISION_DEADLINE_SECS, default 345 */ }` + `from_env()` (gateway allowlist = layer 4 of live-disable: accepts only `simulator` and `alpaca-paper`; `robinhood-mcp` is accepted only with `DESK_READ_ONLY=1` (reads/probes, every write returns `BrokerError::Unsupported`), because the connector is live-only and live is disabled; any Alpaca base URL other than the paper host is rejected); `pub struct WorkerCtx { pub pool: PgPool /* desk_worker */, pub cfg: Arc<WorkerConfig>, pub clock: Arc<dyn Clock>, pub adapter: Arc<dyn BrokerAdapter> /* non-simulator gateways */, pub sims: Arc<tokio::sync::Mutex<HashMap<RunId, Arc<brokers::simulator::SimulatorAdapter>>>> /* one simulator per fixture run, state file <sim_state_dir>/<run_id>.json, seed = workflow_run.seed */, pub epochs: Arc<tokio::sync::Mutex<HashMap<AccountId, i64>>>, pub shutdown: CancellationToken }`; `WorkerConfig::from_env_for(gateway: Option<&str>)` (the `--gateway` flag; `from_env()` calls it with `None`); `pub async fn run(cfg: WorkerConfig, shutdown: CancellationToken) -> anyhow::Result<()>`; modules `lease, driver, dispatch, booking, supervisor, reconcile, settle` with the frozen signatures from task B1.
- `apps/deskctl/src/main.rs` (W0 skeleton, P owns in Wave 2): clap subcommands `serve [--listen]`, `worker [--gateway simulator|alpaca-paper|robinhood-mcp]`, `migrate [--bootstrap-roles] [--load-reference] [--seed] [--setup-token-file <path>] [--database-url]`, `health [--local]`, `init`, `doctor`, `replay <fixture-dir> [--seed] [--variant]`, `receipt [--latest] [--run] [--format json]`, `reconcile [--confirm]`, `backup <dir>`, `restore <dir>`. W0 implements `serve`, `worker`, `migrate` (MIGRATOR.run + optional `reference::load` + optional `seed::seed_workspace`) and `health --local` (GET http://127.0.0.1:8080/v1/health, exit 0 on 200). The rest print "not implemented" and exit 2.
- `crates/{market,features,strategy,risk,execution,sim,brokers,ledger}`: `lib.rs` plus modules with **all frozen signatures from the owning task section**, bodies `todo!()`, types fully declared (fields included) so dependents compile.
- `services/research-worker/src/research_worker/`: `models.py` **implemented** (Pydantic v2 models for RoleOutput and the nine output variants, Proposal, EventEnvelope, RunContext, SnapshotManifest, EvidenceItem, FeatureSet, Ranking, SizingResult, UsageAttemptStart, UsageSettle, ProposalOutcome, ModelProfile; `model_config = ConfigDict(extra="forbid")`; Decimal fields typed `Decimal`, serialized as strings). Other modules exist as stubs that raise `NotImplementedError` with the frozen function names from task E. `cli.py` provides argparse `research-worker --provider fixture|live [--once]`. `tests/test_models.py` validates every `fixture_provider_outputs` entry and the proposal case against both the Pydantic models and the JSON Schemas (jsonschema with a local `referencing` registry).
- `apps/desk-web/`: `src/styles/vector.css` = byte copy of `docs/requirements/ui-reference/styles.css`. `src/api/schema.d.ts` is generated. `src/__tests__/smoke.test.ts` asserts the CSS sha256 equals the reference file's sha256. Because the web port is split between F1 and F2, W0 also writes these shared, frozen modules (exact ports of the prototype helpers, small):
  - `src/ui/format.ts` (implemented): `esc`, `money` (prototype `money` semantics on numbers; `moneyStr(d: string)` for Decimal strings), `dt`, `clockAt(bar)`, `nonce()`.
  - `src/ui/primitives.tsx` (implemented): React components emitting exactly the prototype helper markup: `Pill`, `Btn`, `LinkTo`, `Field`, `Input`, `Select`, `Card`, `Head`, `Row`, `Table` (with `data-label` cells), `Badge`, `Pair`, `Kpi`, `Notice`, `Empty`, `Icon` (prototype `icon(k)` SVGs).
  - `src/shell/dialog.ts` and `src/shell/toast.ts` (implemented): `openDialog(title: string, body: ReactNode)`, `closeDialog()`, `toast(message: string)` driving the single `#dialog` / `#toast` elements of shell.html. `dialog.ts` also exports `DialogHost`, which F1 mounts once inside `StoreProvider` (it portals the body into `#dialogBody`, so dialogs see React context); tests that call `openDialog` render it too.
  - `src/api/client.ts` (signatures + `throw new Error('not implemented')` bodies; F1 implements): `api.<operationId>(params, body?, opts?: { idempotencyKey?: string })` for every desk-api operation, typed from `schema.d.ts`; `class ApiError { status; code; message; violations; current }`.
  - `src/state/store.tsx` (signatures + minimal context; F1 implements): `StoreProvider`, `useStore()` returning `{ me, prefs, summary, mandates, runs, activity, providers, profiles, connections, evaluations, candidates, mode, setMode, refetch(keys) }`.
  - `src/routes.ts` (implemented): prototype `names`, `groups`, `route()`, `go(k)`; `src/screens/index.ts` (implemented) maps each route key to a component imported from `src/screens/<route>.tsx`; each screen file is a stub returning `null` and belongs to F1 or F2 (ownership.md).
  - `src/__tests__/prototype.ts` (implemented): `prototypeMainText(route: string): Promise<string>` loads `docs/requirements/Vector-Trading-Desk.html` in jsdom with an empty localStorage, sets `location.hash`, waits one tick and returns `#main.textContent`; `prototypeDialogText(action: string)` for dialogs. F1/F2 use it to generate their goldens.
- `tests/contract/validate_contracts.py` (W0): loads every schema and test vector, validates `fixture_provider_outputs` against role-outputs, the event example against the envelope, the proposal case against proposal.v1, and the earnings `expected_receipt` against the appendix `fixture.json` (`check_receipt.py` passes on `fixtures/earnings-session/fixture.json`). Exits non-zero on failure.

### W0 acceptance (all must pass)
```bash
make dev-db                                   # prints 3 strategy versions
cargo check --workspace --locked              # 0 errors (warnings allowed)
CARGO_TARGET_DIR=target/W0 cargo test -p domain -p storage --locked    # all pass
python3 tests/contract/validate_contracts.py  # "contracts ok"
python3 fixtures/earnings-session/check_receipt.py fixtures/earnings-session/fixture.json   # prints receipt JSON, exit 0
(cd services/research-worker && uv sync --frozen && uv run pytest -q)  # test_models passes
(cd apps/desk-web && pnpm install --frozen-lockfile && pnpm typecheck && pnpm test)        # smoke passes
grep -R "todo!()" crates/market/src | head -1  # stubs exist (expected output: a match)
```
**Out of scope for W0:** any business logic outside `domain`, the storage shared modules, `reference`/`seed`/`testkit`, Pydantic models and the web shared modules listed in W0.7.

---

## Wave 1 (seven parallel tasks)

Common to every Wave 1 task: section 0.2 rules. Run `cargo test -p <crate>` with your own `CARGO_TARGET_DIR`. Use `desk_api::testkit::TestApp` for handler tests (`#[sqlx::test(migrator = "storage::MIGRATOR")] async fn t(pool: PgPool) { let app = TestApp::new(pool).await; … }`).

---

### Task A: Research numeric core (market, features, strategy, risk, run start, evaluations)

**Goal.** Implement point-in-time data, features, the two-stage screen and ranking, sizing and gates, run creation (synchronous freeze + screen + gates), opportunities read, the strategy registry, the Rust baseline research driver, evaluations, and the research-facing internal endpoints.

**Read.** Spec ch. 3, 5, 6, 7 (sizing), 19.3. Design doc sections 4E, 8 (session driver barrier), 9 (variants). Contracts: `numeric.json` (scoring, sizing, gates, evaluation), `accounting.json#info_time`, `earnings-session.json`, `wide-spread-session.json`, OpenAPI operations with `x-owner: A` (public and internal).

**Owned paths.** `crates/market/**`, `crates/features/**`, `crates/strategy/**`, `crates/risk/**`, `crates/storage/src/research.rs`, `services/desk-api/src/routes/research.rs`, `services/desk-api/src/routes/internal_research.rs`, `services/desk-api/src/research/**` (helper module; W0 already declares `pub mod research;` in `lib.rs` with an empty `research/mod.rs`. Do not edit `lib.rs`).

**Produces (frozen signatures).**
```rust
// market
pub mod fixture { pub fn load_session(dir: &Path) -> Result<SessionFixture, MarketError>; /* reads dir/session.json */
                  pub fn load_by_id(fixtures_dir: &Path, id: FixtureId) -> Result<SessionFixture, MarketError>; }
pub struct Bar { pub bar: u32, pub start: DateTime<Utc>, pub open: Decimal, pub high: Decimal, pub low: Decimal, pub close: Decimal, pub volume: i64 }
pub fn bars(fx: &SessionFixture) -> Vec<Bar>;
pub struct Quote { pub instrument_id: String, pub bid: Decimal, pub ask: Decimal, pub bid_size: i64, pub ask_size: i64, pub observed_at: DateTime<Utc>, pub age_ms: i64 }
pub fn spread_bp(bid: Decimal, ask: Decimal) -> Decimal;               // half-even 2 dp
pub fn quote_at_decision(fx: &SessionFixture, instrument_id: &str) -> Option<Quote>;
pub struct EvidenceRevision { pub r#ref: String /* "E-14@1" */, pub evidence_id: String, pub revision: u32, pub source_version_id: String, pub document_id: String,
  pub publisher: String, pub published_at: DateTime<Utc>, pub known_at: DateTime<Utc>, pub instrument_id: Option<String>, pub headline: String,
  pub fingerprint: String, pub syndicated_of: Option<String>, pub category: EvidenceCategory /* IssuerRelease|Syndication|Commentary */ }
pub fn evidence_as_of(fx: &SessionFixture, cutoff: DateTime<Utc>) -> Vec<EvidenceRevision>;   // accounting.json#info_time
pub struct ResolvedEvent { pub document_id: String, pub evidence_ref: String, pub syndicated_copies: Vec<String>, pub confirmed: bool }
pub fn resolve_syndication(items: &[EvidenceRevision]) -> Vec<ResolvedEvent>;
pub fn primary_source_versions_at(fx: &SessionFixture, cutoff: DateTime<Utc>) -> Vec<String>;  // ["release-v1"] at 15:10:00
pub struct SnapshotManifest { pub snapshot_id: String, pub session_id: String, pub as_of: DateTime<Utc>, pub evidence_refs: Vec<String>,
  pub security_master_rev: String, pub calendar_rev: String, pub feature_versions: Vec<String>, pub strategy_versions: Vec<(String, String)>, pub digest: String }
pub fn freeze(fx: &SessionFixture, cutoff: DateTime<Utc>, strategy_versions: &[(String, String)]) -> SnapshotManifest;  // snapshot_id "snapshot:<session_id>:<yyyymmddThhmmssZ>"
// features
pub const FEATURE_VERSION: &str = "features@1";
pub struct FeatureValue { pub computation_id: String, pub name: String, pub value: Decimal, pub unit: String }
pub struct FeatureSet { pub snapshot_id: String, pub instrument_id: String, pub window_end: DateTime<Utc>, pub lookback_bars: u32, pub warmup_ok: bool, pub quality_flags: Vec<String>, pub values: Vec<FeatureValue> }
pub fn compute(fx: &SessionFixture, snapshot_id: &str, instrument_id: &str, window_end_bar: u32) -> Result<FeatureSet, FeatureError>;
// risk
pub struct SizingInput { pub allocation_available: Decimal, pub fee_reserve: Decimal, pub entry_limit: Decimal, pub stop_trigger: Decimal, pub adverse_execution_per_share: Decimal,
  pub planned_loss: Decimal, pub liquidity_cap_qty: i64, pub exposure_cap_qty: i64, pub sizing_ceiling_qty: i64, pub lot_size: i64, pub stress_exit_price: Decimal,
  pub expected_entry_price: Decimal, pub fee_per_execution: Decimal, pub expected_executions: i64, pub expected_model_cost: Decimal, pub other_allocated_cost: Decimal }
pub enum Binding { Cash, PlannedLoss, Liquidity, Exposure, Ceiling }
pub struct SizingResult { pub quantity: i64, pub loss_per_share: Decimal, pub cash_max: i64, pub loss_max: i64, pub binding: Binding, pub cash_reservation: Decimal, pub planned_loss_at_stop: Decimal, pub stress_loss: Decimal }
pub enum RiskError { InvalidStop, ZeroSize }   // serde "INVALID_STOP"/"ZERO_SIZE"
pub fn size_long(i: &SizingInput) -> Result<SizingResult, RiskError>;
pub struct GateMandate { pub paused: bool, pub authority: Authority, pub strategies: Vec<String>, pub capital: Decimal, pub planned_loss: Decimal, pub stress_limit: Decimal, pub daily_loss: Decimal, pub daily_model_budget: Decimal }
pub struct GateContext { pub mandate: GateMandate, pub account_available: Decimal, pub account_paused: bool, pub environment: Environment, pub outstanding_order: bool,
  pub strategy: String, pub cash_reservation: Decimal, pub planned_loss_at_stop: Decimal, pub stress_loss: Decimal, pub expected_model_cost: Decimal }
pub fn evaluate_gates(c: &GateContext) -> Option<(GateCode, String)>;  // order: LiveDisabled, AccountPaused, then numeric.json#gates.order
// (risk depends only on domain; the fixture/manifest -> SizingInput mapping lives in strategy to avoid a crate cycle)
// strategy
pub fn sizing_input_for(fx: &SessionFixture, manifest: &StrategyManifestLite, allocation_available: Decimal, planned_loss: Decimal, fee_reserve: Decimal) -> risk::SizingInput; // fixture sizing_inputs + mandate
pub struct StrategyManifest { /* every field of strategy-manifest.v1.json */ }
pub struct StrategyManifestLite { pub id: String, pub name: String, pub version: u32, pub content_digest: String, pub exit_policy: ExitPolicy, pub fee_per_execution: Decimal, pub adverse_execution_per_share: Decimal, pub sizing_ceiling_qty: i64, pub lot_size: i64, pub requires_native_protection: bool }
pub fn load_manifests(strategies_dir: &Path) -> Result<Vec<StrategyManifest>, StrategyError>;   // verifies content_digest
pub struct ScreenPolicy { pub max_spread_bp: Decimal, pub allowed_symbols: Vec<String>, pub top_k: usize }
pub struct ScreenRow { pub instrument_id: String, pub symbol: String, pub name: String, pub spread_bp: Decimal, pub conservative_edge_upper: Decimal, pub dollar_volume: Decimal, pub eligible: bool, pub exclusion: Option<RejectionCode> }
pub fn screen(fx: &SessionFixture, p: &ScreenPolicy) -> Vec<ScreenRow>;     // ordered edge desc, dollar_volume desc, id asc
pub struct PairInput { pub instrument_id: String, pub strategy_version: String, pub ev_net: Option<Decimal>, pub lower_bound: Option<Decimal>, pub es95: Option<Decimal>, pub lambda: Decimal,
  pub reserved_capital: Decimal, pub spread_bp: Decimal, pub max_spread_bp: Decimal, pub model_support: bool, pub executable_quote: bool, pub capacity_ok: bool, pub stress_ok: bool }
pub struct PairScore { pub input: PairInput, pub score_bp: Option<Decimal>, pub state: CandidateState /* Eligible|Skipped */, pub rejection: Option<RejectionCode> }
pub fn score_pair(i: &PairInput) -> PairScore;                               // numeric.json#scoring
pub struct Ranking { pub ranking_id: String, pub scorer_version: String /* "scorer@1" */, pub pairs: Vec<PairScore> /* display order */, pub selected: Option<PairScore>, pub runner_up: Option<PairScore>, pub strongest_rejection: Option<RejectionCode> }
pub fn rank(fx: &SessionFixture, screen: &[ScreenRow], p: &ScreenPolicy, approved: &[String]) -> Ranking;  // ranking_id = canonical digest of pairs
pub fn candidate_why(fx: &SessionFixture, instrument_id: &str) -> String;     // fixture candidate_copy
pub struct BaselineContext<'a> { pub fx: &'a SessionFixture, pub manifest: &'a StrategyManifestLite, pub ranking: &'a Ranking, pub sizing: &'a risk::SizingResult,
  pub run_id: RunId, pub account_id: AccountId, pub mandate_id: MandateId, pub mandate_revision: i32, pub policy_digest: String, pub snapshot: &'a market::SnapshotManifest, pub variant: RunVariant, pub expected_model_cost: Decimal }
pub fn build_proposal(c: &BaselineContext) -> Result<Proposal, StrategyError>;   // also used by the Python path's server-side recompute

// storage::research (A)
pub struct StartRunInput { pub mandate_id: MandateId, pub fixture: FixtureId, pub variant: RunVariant, pub pace_mode: PaceMode, pub trigger: String, pub seed: i64,
  pub idempotency_key: String, pub request_hash: String, pub evaluation: Option<(EvaluationId, AccountId)> /* evaluation runs use their own account and auto_paper */ }
pub struct StartRunOutput { pub run_id: RunId, pub display_id: String, pub status: RunStatus, pub reason: Option<String>, pub replayed: bool }
pub async fn start_run(pool: &PgPool, tenant: TenantId, fixtures_dir: &Path, strategies_dir: &Path, input: StartRunInput, clock: &dyn Clock) -> Result<StartRunOutput, StorageError>;
pub async fn latest_opportunities(tx: &mut Tx<'_>, account: AccountId) -> Result<Option<RunId>, StorageError>;
pub async fn read_candidates(tx: &mut Tx<'_>, run: RunId) -> Result<Vec<CandidateRow>, StorageError>;
```

**Behaviour.**
- `start_run` (one `with_retry` transaction):
  1. Idempotency (`scope "POST /v1/mandates/{m}/runs"`).
  2. Load the active mandate revision, account and policy.
  3. Allocate `display_id` from `run_display_seq` (`R-<next_number>`, then increment). Choose `run_id` by the glossary rule (deterministic for `pace_mode = seed`).
  4. Load the fixture.
  5. `freeze` at `decision_cutoff` and insert `snapshot` (ON CONFLICT DO NOTHING).
  6. Insert `workflow_run` (status Researching, `created_at = decided_at` for `pace_mode=seed`, else wall now; `profile_pins` from the published profiles; `mandate_revision`).
  7. Insert `run_clock` (simulated, `session_start`, bar 0, pace_mode, `pace_ms` 1800 or 0 for instant). Write `run.created` (non-tape).
  8. Run `screen` and `rank`, and persist all `candidate_score` rows (display order → `candidate_rank`; within an instrument → `pair_rank`; `why` from `candidate_copy`).
  9. Evaluate synchronous gates with the selected pair's sizing (`risk::size_long` + `evaluate_gates`) **and** the spread result. On failure (or when no instrument is eligible because of spread, giving gate `SPREAD_LIMIT` with message `"Spread exceeds the 15 bp ceiling."`):
     - run status `Abstained`, reason = message;
     - append the three tape events (bars 2 and 4 from `fixture_provider_outputs.coordinator/news_analyst.display` with producer `market.resolve`, plus `run.abstained` "Entry blocked" with detail = message at bar 6, role 2);
     - `run_clock.bar = 6`, terminal;
     - receipt is written by G when G's `settle_receipt` sees a terminal abstained run (call `storage::settlement::settle_receipt(tx, tenant, run)` inside the same transaction, an ignore-marked cross-task call; G implements it).
     - live-account mandates never reach this point: step 2 returns 403 LIVE_DISABLED before any insert.
  10. Otherwise:
      - `variant = baseline` → build the proposal via `strategy::build_proposal` and call `storage::decisions::submit_proposal(...)` (task B2) after commit (idempotent by digest; if it fails, still return 202: B1's driver abstains a run held at the decision barrier past `decision_deadline` with reason code `DEADLINE`);
      - `variant ∈ {news_analyst, full_team}` → insert `research_job(kind 'run.start', dedupe_key 'start')` and set `run_clock.awaiting='decision'` (the driver holds at bar 9).
  11. Activity `'<display_id> · <status>'` kind Research, except pace_mode seed (no activity).
  12. Store the idempotency response.
- Evaluations: `POST …/evaluations` creates an evaluation account (account_kind evaluation, opening cash = capital, writer_epoch 1, entry_enabled) plus a mandate copy (authority auto_paper, same limits as the seeded mandate, capital 2050), then three runs (instant pace) with `evaluation = Some`. `GET` computes variants from each run's latest receipt (`storage::receipts::latest`, task G): `net_result = net_contribution`, `trade_count = 1` if receipt kind is trade else 0, `model_cost = llm_total`. Status is complete when all three runs are terminal; then write activity `'Completed fixture comparison · <dataset>'`.
- Internal endpoints: `context` (pins, budgets from `usage_budget`, clock, decision/position when present), `evidence` (pinned only, `category`, `trusted:false`), `features`, `score` (re-ranks from the stored snapshot; persisted rows are authoritative; returns `ranking_id`), `size-preview` (stores nothing; `sizing_id` = canonical digest of the result), `scenarios/evaluate`, `events` (validate RoleOutput with `serde` into domain types; reject evidence refs not in the manifest with 422; map to `trace::append`; insert `node_result`; 409 FENCED if `lease_epoch` < the job's current `lease_epoch`).
- Run start requires scope `research:run`. Opportunities and strategies require `research:read`. Evaluations require `strategy:evaluate`.

**Tests first.**
1. `risk`: all `numeric.json#sizing` and `#gates` cases. Proptest: quantity never exceeds any cap, `cash_reservation <= allocation_available`. A bench-style test: 10,000 `size_long` + `evaluate_gates` calls with p99 < 10 ms (spec SLO).
2. `strategy`: all `#scoring` cases, `expected_display_order`, `expected_selected`, and manifest digests verify.
3. `market`: every `accounting.json#info_time` case. `resolve_syndication` gives one event with two copies. `freeze` is deterministic (same digest twice). `primary_source_versions_at(15:10)` is `["release-v1"]`. E-90 is classified Commentary.
4. `features`: KITE `spread_bp` at bar 10 is 8.00. `warmup_ok` is false for `window_end_bar < manifest.warmup_bars`.
5. API (`TestApp`):
   - start run earnings/full_team → 202 Researching with `R-1042`, one research_job, candidate rows match `fresh-install.json#getLatestOpportunities`;
   - same key + same body → identical body; same key + different body → 409;
   - wide-spread → Abstained with the exact reason, 0 jobs, 3 tape events;
   - paused mandate → Abstained 'Mandate is paused.';
   - live account mandate → 403;
   - internal `events` rejects an unknown evidence id (422) and replays idempotently.
6. Baseline: run variant baseline → `submit_proposal` is called (`#[ignore = "needs task B2"]` for the end-to-end assertion).
7. Seed pace: `pace_mode=seed` start returns `run_id = …001042`, `created_at = 2026-11-20T15:10:00Z`, and writes no activity.

**Acceptance.**
```bash
export CARGO_TARGET_DIR=$PWD/target/A
cargo test -p market -p features -p strategy -p risk --locked        # all pass
cargo test -p desk-api --locked --features testkit research          # A's API tests pass (ignored cross-task tests listed)
```
**Out of scope.** Decisions and T1 (B2), the clock driver (B1). Receipts (G). The SSE stream (D). Corporate actions, bootstrap estimation and calibration monitoring (deferred).

---

### Task B: Account core, run by two parallel agents B1 and B2

Task B is too large for one agent, so it is split into two agents with disjoint paths. Both read this whole section. Each implements only the items tagged with its ID; items owned by the other agent are cross-task calls (rule 0.2.7).

- **B1 Order execution & account worker.** Order state machine, T2 dispatch, T3 booking, positions, clock driver, supervisor, reconciler, writer lease, restart. **Owned paths:** `crates/execution/**`, `crates/storage/src/{dispatch,booking,clock,positions,reconcile,lease}.rs`, `services/account-worker/**`.
- **B2 Admission & trading API.** Decisions, `submit_proposal`, T1 `accept`, decline/requote, pause/cancel/flatten commands, order journal, all trading HTTP handlers. **Owned paths:** `crates/storage/src/{admission,decisions,orders}.rs`, `services/desk-api/src/routes/{trading,internal_trading}.rs`, `services/desk-api/src/trading/**`.

Interfaces between them: B2 calls B1's `storage::clock::control` (controlRunClock handler), `execution::plan_flatten` (flatten preview) and `account_worker::reconcile::*` only through D. B1 calls B2's `storage::decisions::abstain` (decision-barrier deadline) and inserts entry intents in its tests directly with `SELECT desk.reserve_entry(...)` instead of calling T1. B1 owns the `run_clock` writes made by the driver; B2 writes `run_clock` only inside T1 (bar 11 jump), `submit_proposal` (`awaiting`) and decline (`terminal`).

**Goal.** Everything that moves or guards money, except ledger postings and receipts. This covers the order state machine, decisions and approvals, T1, the account worker (writer lease, session driver, dispatch, booking, supervision, reconciliation), pause/cancel/flatten, clock control, and the order journal.

**Read.** Spec ch. 7, 8 (order state, external effects, reconciliation), 14 game day, 17 tests 1/2/3/6/7/10, 18, 19.5 (T1–T3), 19.6. Design doc sections 8 and 10. Contracts: `accounting.json` (all), `earnings-session.json` (`fill_schedule`, `exit_policy`, `expected_bars`, `gateway_tape_templates`, `status_by_bar`), OpenAPI `x-owner: B`, `internal.v1` `submitProposal`/`abstainRun`. Glossary 0.3 (two expiries, status vocabularies).

**Consumes.** `risk::{size_long, evaluate_gates}` and `strategy::{sizing_input_for, build_proposal, load_manifests}` (A). `market::{load_by_id, bars}` (A). `brokers::{BrokerAdapter, simulator::SimulatorAdapter, CommandOutcome, BrokerEvent, OrderRequest…}` (C). From G: `storage::ledger::{post_execution, ledger_cash, ensure_opening}` and `storage::settlement::settle_receipt` only (B never builds postings itself). `storage::{tx, trace, activity, idempotency}` (W0).

**Produces (frozen).** `execution`, `storage::{clock,dispatch,booking,positions,reconcile,lease}` and `account_worker` are B1; `storage::{decisions,admission,orders}` are B2.
```rust
// execution (B1)
pub struct ExecFact { pub execution_id: String, pub qty: i64, pub price: Decimal, pub fee: Decimal, pub at: DateTime<Utc> }
pub struct OrderView { pub intent_id: IntentId, pub side: Side, pub quantity: i64, pub state: OrderState, pub filled_qty: i64, pub leaves_qty: i64,
  pub broker_order_id: Option<String>, pub executions: Vec<ExecFact>, pub cancel_requested: bool, pub cancel_disposition: Option<String> }
pub enum Side { Buy, Sell }
pub enum OrderEvent { Submitted, SendTimedOut, Acknowledged { broker_order_id: String }, Rejected { reason: String }, Fill(ExecFact),
  CancelRequested, Canceled, CancelRejected { reason: String }, Expired, LookupFound { broker_order_id: String, status: String }, LookupNotFound }
pub enum Effect { HoldReservation, ReleaseReservation, FreezeOverlapping, EscalateReconciliation, BookFill(ExecFact), UpdateProtection }
pub enum BreakKind { ConflictingExecution, PositionMismatch, UnknownSubmission }
pub enum ApplyResult { Applied { view: OrderView, effects: Vec<Effect> }, Duplicate, Conflict { kind: BreakKind } }
pub fn new_order(intent_id: IntentId, side: Side, quantity: i64) -> OrderView;
pub fn apply(view: &OrderView, ev: &OrderEvent) -> ApplyResult;                    // accounting.json#reducer_sequences
pub fn resend_allowed(view: &OrderView, idempotent_client_order_id: bool) -> bool;
pub struct ProtectionPlan { pub desired: i64, pub command: Option<ProtectionCommand> }
pub enum ProtectionCommand { Place { qty: i64 }, Replace { qty: i64 }, Cancel }
pub fn plan_protection(held: i64, confirmed: i64, pending_exit: i64) -> ProtectionPlan;   // accounting.json#protection_vectors
pub struct PositionView { pub instrument_id: String, pub mandate_id: MandateId, pub held_qty: i64 }
pub struct FlattenLine { pub instrument_id: String, pub mandate_id: MandateId, pub sell_qty: i64, pub held_qty: i64 }
pub struct FlattenPlan { pub lines: Vec<FlattenLine>, pub cancels: Vec<IntentId>, pub blocked_reasons: Vec<String>, pub digest: String }
pub fn plan_flatten(positions: &[PositionView], open_orders: &[OrderView], market_open: bool) -> FlattenPlan;

// storage::booking (B1, T3) and storage::dispatch (B1, T2)
pub async fn book_execution(pool: &PgPool, tenant: TenantId, account: AccountId, env: Environment, fill: &brokers::BrokerFill, run_bar: Option<u32>) -> Result<BookOutcome /* Booked | Duplicate | Conflict | External */, StorageError>;
pub async fn claim_next(pool: &PgPool, tenant: TenantId, account: AccountId, worker_id: &str, epoch: i64) -> Result<Option<ClaimedIntent>, StorageError>;
pub async fn record_outcome(pool: &PgPool, tenant: TenantId, claimed: &ClaimedIntent, outcome: &brokers::CommandOutcome) -> Result<(), StorageError>;
// storage::decisions (B2)
pub struct SubmitContext { pub sizing_id: Option<String>, pub ranking_id: Option<String>, pub authority_override: Option<Authority> }
pub async fn submit_proposal(pool: &PgPool, tenant: TenantId, run: RunId, proposal: Proposal, ctx: SubmitContext, clock: &dyn Clock) -> Result<ProposalOutcomeDto, StorageError>;
pub async fn abstain(pool: &PgPool, tenant: TenantId, run: RunId, reason_code: &str, message: &str, display_bar: u32, role: i16) -> Result<(), StorageError>;
pub async fn get_decision(tx: &mut Tx<'_>, id: DecisionId) -> Result<DecisionDto, StorageError>;   // gate_message re-evaluated
pub async fn decline(pool: &PgPool, p: &PrincipalCtx, id: DecisionId, idem_key: &str, reason: Option<String>) -> Result<DispositionDto, StorageError>;
pub async fn requote(pool: &PgPool, p: &PrincipalCtx, id: DecisionId, idem_key: &str, fixtures_dir: &Path) -> Result<DecisionDto, StorageError>;
pub struct PrincipalCtx { pub tenant: TenantId, pub user: Option<UserId> }
// storage::admission (B2, T1)
pub struct ApproveInput { pub decision_id: DecisionId, pub proposal_digest: String, pub account_id: AccountId, pub environment: Environment, pub expires_at: DateTime<Utc>, pub idem_key: String }
pub async fn accept(pool: &PgPool, p: &PrincipalCtx, input: ApproveInput, mandate_authority: bool) -> Result<DispositionDto, StorageError>;
// storage::clock (B1)
pub async fn control(pool: &PgPool, tenant: TenantId, run: RunId, action: ClockAction) -> Result<RunClockDto, StorageError>;
pub async fn advance_bar(tx: &mut Tx<'_>, run: RunId) -> Result<u32, StorageError>;
// storage::orders (B2)
pub async fn journal(tx: &mut Tx<'_>, account: AccountId) -> Result<OrderJournalDto, StorageError>;
pub async fn pause_account(pool: &PgPool, p: &PrincipalCtx, account: AccountId, reason: &str, idem_key: &str, pause: bool) -> Result<PauseResultDto, StorageError>;
pub async fn request_cancel(pool: &PgPool, p: &PrincipalCtx, intent: IntentId, idem_key: &str) -> Result<OrderSummaryDto, StorageError>;
pub async fn preview_flatten(pool: &PgPool, tenant: TenantId, account: AccountId, mandate: Option<MandateId>) -> Result<FlattenPlanDto, StorageError>;
pub async fn execute_flatten(pool: &PgPool, p: &PrincipalCtx, account: AccountId, plan_digest: &str, reason: &str, idem_key: &str) -> Result<FlattenPlanDto, StorageError>;

// account_worker (B1)
pub mod lease { pub async fn acquire(pool: &PgPool, tenant: TenantId, account: AccountId, env: Environment, worker_id: &str) -> Result<i64 /* new epoch */, StorageError>; /* bumps account.writer_epoch, fencing the previous owner */ }
pub mod reconcile { pub async fn sweep(pool: &PgPool, tenant: TenantId, account: AccountId) -> Result<ReconcileReportDto, StorageError>;
                    pub async fn set_egress(pool: &PgPool, tenant: TenantId, account: AccountId, enable: bool, disposition: &str) -> Result<ReconcileReportDto, StorageError>; }
pub mod driver { pub async fn run_fixture_session(ctx: &WorkerCtx, tenant: TenantId, run: RunId) -> anyhow::Result<()>; }
```
DTO types (`…Dto`) serialize exactly to the OpenAPI component of the same name (`Decision`, `Disposition`, `RunClock`, `OrderJournal`, `PauseResult`, `OrderSummary`, `FlattenPlan`, `ReconcileReport`, `ProposalOutcome`). Define them in `storage::{decisions,clock,orders,reconcile}` as public serde structs. Task D's handlers re-export `ReconcileReportDto`.

**Behaviour highlights.**
- `submit_proposal` (B2):
  1. Recompute sizing via `strategy::sizing_input_for` + `risk::size_long` on current mandate/account state. Compare quantity, `cash_reservation`, `limit_price` and `stop_trigger` with the proposal; on mismatch return 422 TERMS_MISMATCH (ApiError VALIDATION with `next_action "abstain"`).
  2. Evaluate gates.
  3. Insert the decision (digest via `domain::digest::canonical_digest(&proposal)`, `expires_at` from the proposal).
  4. Append trace `approval.requested`.
  5. Authority:
     - review → `pending_approval`, `run_clock.awaiting='approval'` (do NOT move the bar; the driver advances to bar 10 at pace and holds there). When the clock reaches bar 10 the driver sets run status `Review ready` and writes activity `'KITE proposal ready for review'` kind Research (at `decided_at` when pace_mode seed, else wall now);
     - auto_paper or evaluation → call `accept(…, mandate_authority=true)` in the same flow. For simulated clocks `accept` does not move the bar; the driver shows `Review ready` at bar 10 and `Accepted` at bar 11 (prototype auto flow);
     - research_only → decision `rejected`, run `Abstained` with 'Research-only mandate.'.
     Decision `authority`/`status` values follow the glossary mapping (`approval_required` + `pending_approval`; `mandate_authorized` + `auto_authorized`; `research_only` + `rejected`).
  6. Simulated-clock rule for T2: an `entry.ready` outbox row of a fixture run is claimable only when `run_clock.bar >=` the fixture's `decision.approval_resume_bar` (11 in session.json). Human approval (T1) sets `bar = 11` immediately (prototype `r.bar=11`); mandate authority waits for the driver to reach 11.
- `accept` (B2) = design doc §8 T1 exactly. Activity: none from T1 (the tape activity is written by `trace::append` when bar 11 events become visible). `reserve_entry` gets `p_expiry` = the **intent** expiry (glossary 0.3, wall clock), never `decision.expires_at`. T1 enqueues research `run.resume` (`{"disposition":"approved"}`) **only** for `approval_required` decisions (the graph interrupts only then). T1 also refuses (409 PAUSED, `retry_class after_reconcile`) while the account has an open `critical` reconciliation break or `egress_enabled = false`.
- Decline (B2): decision `declined`, run `Declined`, tape event `approval.declined` at bar 10 (template), activity `'<display_id> · Declined'` kind Execution, `run_clock.terminal`, then call `settlement::settle_receipt` (G) for the declined receipt, and enqueue research `run.resume` with `{"disposition":"declined"}`.
- T2 (B1): the gateway recheck compares `order_intent.expires_at` with the wall clock; an expired intent becomes `expired`, its reservation is released (account and mandate allocation) and the run abstains with 'Entry expired before dispatch.'.
- T3 money (B1), applied in the same transaction as `storage::ledger::post_execution` (G), keeping account and mandate allocation in step (vector `accounting.json#reservation_trace` for the account; the mandate allocation moves by the same amounts):
  - buy fill: `risk_reservation.remaining −= qty*price + fee`; `account.reserved` and `mandate_allocation.reserved` decrease by the same amount;
  - terminal entry (filled, canceled, rejected, expired): release `remaining` to `available` on both account and mandate allocation, set reservation `released`;
  - sell fill: `account.available` and `mandate_allocation.available` increase by `qty*price − fee` (after close the seeded mandate allocation is 2077.40 = receipt `broker_cash_after_fills`).
  - Invariants checked after every booking (`ledger::invariants`): `account.available + account.reserved == storage::ledger::ledger_cash` and `Σ mandate_allocation(available+reserved) ≤ account.available + account.reserved`.
- Session driver (B1): design doc §8. Decision barrier deadline: if a run is held at the decision barrier with no decision for longer than `cfg.decision_deadline`, measured from the `run.created` trace event's `recorded_at` (wall clock; do not use `workflow_run.created_at`, which is sim time for seed runs), call `decisions::abstain(run, "DEADLINE", "Research deadline reached.", 6, 2)`. For bar 11 onwards it uses `SimulatorAdapter::advance_to(bar)` and `submit`. Status transitions follow `status_by_bar` but are **derived from facts**:
  - Accepted when the entry intent is admitted;
  - Partial fill when 0 < filled < qty;
  - Open when the entry is filled;
  - Exiting when the first exit fill is booked;
  - Closed when `held_qty = 0` after the last exit.

  On Closed: `position_episode.state = closed`, call `settlement::settle_receipt` (G), and enqueue `run.review` (dedupe 'review'). On the entry's first fill: create the `position_episode` with the pinned `exit_policy` and enqueue `run.watch` (dedupe 'watch'). Enqueue `run.watch` / `run.review` only for `variant = full_team` (other variants have no monitor/reviewer roles).
- Tape events use the `gateway_tape_templates` entries; the event **type** comes from the mapping in that block's `$comment` (fill templates → `fill.booked`, scale-out/trailing → `exit.triggered` with `payload.rule`). Never invent event types outside `event-envelope.v1.json`.
- Supervisor (B1; deterministic, role-7 lane):
  - on each bar close after entry, `plan_protection` → protective intents (kind protective, stop at `exit_policy.protective_stop.trigger`) dispatched through the outbox; coverage counts only after the broker ack;
  - scale-out when close ≥ trigger and not yet done: first replace protection to `held − qty`, then an exit market intent for `qty` (template `exit.scale_out`, type `exit.triggered`);
  - trailing exit when close ≤ trigger after the scale-out: cancel protection, then exit the remaining quantity (template `exit.trailing`, type `exit.triggered`);
  - time stop at `time_stop_bar`;
  - a strategy that requires native protection is ineligible when the adapter lacks `native_stop` (the T1 gate returns POLICY_REJECTED 'Broker lacks required native protection.');
  - stop rejected after a partial fill → `protection.uncovered` event, break `uncovered_quantity` (critical), log `ERROR page=execution`, and only the preauthorized protective response is allowed (retry the stop once).
- Reconciler: a periodic sweep (30 s by default, `DESK_RECONCILE_SECS`), a full sweep on worker start and on adapter `Reconnected`. It compares account cash (available+reserved) with the ledger, broker position/cash with local state, and resolves `submission_unknown` via `get_order`/`list_fills`. It opens breaks by severity, and new exposure for the account stays blocked while a critical break is open (T1 checks this).
- Writer lease: on start the worker calls `lease::acquire` per account (simulator paper accounts with non-terminal runs or open intents), which bumps `writer_epoch`. Every T2 claim and every gateway submit re-reads the epoch. A mismatch returns FENCED and the worker stops that account.
- Restart: on start, before any new entries, enumerate open episodes, working orders and `submission_unknown` intents and reconcile them (spec 19.6 position supervision).

**Tests first.** Items 1, 3, 4, 5, 6 are B1; items 2 and 7 are B2.
1. `execution`: every `reducer_sequences` and `protection_vectors` case. Proptest: filled never decreases; filled + leaves ≤ qty unless Conflict.
2. T1 (`#[sqlx::test]`, executed with `role_pool(…, "desk_api")`):
   - **spec ch.17 test 1**: two mandates on one account with available 1000, two concurrent `accept` calls with 800 reservations → exactly one Ok, the other POLICY_REJECTED / admission failure;
   - approve replay returns `replayed=true`;
   - expired returns 410;
   - mandate revision bump returns 409 REQUOTE_REQUIRED (**test 6**);
   - paused returns 422 'Mandate is paused.' or 409 PAUSED for an account pause;
   - live returns 403;
   - a fixture decision (expires 15:11:00 sim) approved on today's calendar date succeeds (intent expiry is wall-clock; regression test for the `reserve_entry` expiry trap);
   - mandate-authority accept enqueues no `run.resume`; human approve enqueues exactly one;
   - open critical break or `egress_enabled=false` → 409 PAUSED.
3. Dispatch:
   - a lost ack (sim fault `drop_ack_once`) gives `submission_unknown`;
   - worker restart: a new `WorkerCtx` against the same DB and sim state dir resolves the order via lookup with no second submit (**test 2**);
   - a stale epoch is fenced.
4. Booking: the E2 duplicate is idempotent; an E2 conflicting price opens a break; the reservation trace matches `accounting.json#reservation_trace` and the mandate allocation ends at 2077.40 (`#[ignore = "needs task G"]` for postings).
5. Driver: an instant-pace full session from an approved decision produces exactly `expected_bars` facts and the 9 Rust tape events (bars 11, 12, 13, 19, 20, 22, 23 plus the protection non-tape events); run status Closed; account cash 25912.00 (needs G, ignore-marked).
6. Cancel race (**test 3**) and native stop rejected after a partial fill (**test 7**) using sim faults.
7. API: decision GET shape, approve/decline/requote/pause/resume/cancel/flatten preview→execute, clock pause/resume/speed/advance, orders journal shape.

**Acceptance.**
```bash
# B1
export CARGO_TARGET_DIR=$PWD/target/B1
cargo test -p execution --locked
cargo test -p storage --locked -- dispatch booking clock positions reconcile lease
cargo test -p account-worker --locked
# B2
export CARGO_TARGET_DIR=$PWD/target/B2
cargo test -p storage --locked -- admission orders decisions
cargo test -p desk-api --locked --features testkit trading
```
**Out of scope.** Journal posting rules, receipts and summary numbers (G). Broker adapter internals (C). Run start and screens (A). SSE (D).

---

### Task C: Brokers and simulator

**Goal.** A seeded simulator exchange, the `BrokerAdapter` implementations (Simulator, Alpaca paper, Robinhood MCP) and a conformance harness, all tested offline against mocks.

**Read.** Spec ch. 8 (all), 13 (broker SDK test list), 19.6, 19.10 failure drills. Design doc section 8 (T2), 4D. Contracts: `broker-capabilities.v1.json`, `earnings-session.json#fill_schedule`, `accounting.json#reducer_sequences`.

**Owned paths.** `crates/sim/**`, `crates/brokers/**` (including `crates/brokers/tests/**`, `crates/brokers/testdata/**`).

**Produces (frozen).**
```rust
// sim
pub struct SplitMix64(u64); impl SplitMix64 { pub fn new(seed: u64) -> Self; pub fn next_u64(&mut self) -> u64; }
pub struct SimOrder { pub client_order_id: String, pub instrument_id: String, pub side: execution::Side, pub qty: i64, pub kind: SimOrderKind /* Limit(Decimal) | Market | Stop(Decimal) */, pub role: SimOrderRole /* Entry | Exit | Protective */ }
pub struct SimFaults { pub drop_ack_once: bool, pub reject_stop_after_partial: bool, pub fill_after_cancel: bool, pub conflicting_duplicate: bool, pub late_fee_after_close: Option<Decimal>, pub disconnect_at_bar: Option<u32> }
pub enum SimReport { Ack { client_order_id: String, sim_order_id: String, bar: u32 }, Fill { client_order_id: String, execution_id: String, side: execution::Side, qty: i64, price: Decimal, fee: Decimal, bar: u32 },
  Canceled { client_order_id: String, bar: u32 }, CancelRejected { client_order_id: String, reason: String }, Rejected { client_order_id: String, reason: String }, Replaced { client_order_id: String, qty: i64 },
  FeeCorrection { execution_id: String, fee: Decimal } }
pub struct SimExchange { … }   // serde Serialize/Deserialize (persisted venue state)
impl SimExchange {
  pub fn new(fx: &SessionFixture, seed: u64, faults: SimFaults) -> Self;
  pub fn load_or_new(path: &Path, fx: &SessionFixture, seed: u64, faults: SimFaults) -> std::io::Result<Self>; pub fn save(&self, path: &Path) -> std::io::Result<()>;
  pub fn submit(&mut self, o: SimOrder, bar: u32) -> Vec<SimReport>;   // ack (or nothing when drop_ack_once fires: the order IS live)
  pub fn cancel(&mut self, client_order_id: &str, bar: u32) -> Vec<SimReport>;
  pub fn replace(&mut self, client_order_id: &str, new_qty: i64, bar: u32) -> Vec<SimReport>;
  pub fn on_bar(&mut self, bar: u32) -> Vec<SimReport>;              // schedule fills (E2 twice), market at next-bar close, stops on low <= trigger
  pub fn lookup(&self, client_order_id: &str) -> Option<SimOrderStatus>;
  pub fn fills_since(&self, cursor: usize) -> (Vec<SimReport>, usize);
}
// brokers
pub struct CapabilityQuery { pub environment: Environment, pub instrument_id: String, pub session: String }
pub struct Capabilities { /* every field of broker-capabilities.v1.json */ }   // serde exact
pub fn capabilities_for(kind: GatewayKind, env: Environment) -> Capabilities;  // static defaults used by API
pub struct OrderRequest { pub client_order_id: String, pub instrument_id: String, pub symbol: String, pub side: execution::Side, pub qty: i64, pub order_type: String, pub limit_price: Option<Decimal>, pub stop_price: Option<Decimal>, pub time_in_force: String, pub role: SimOrderRole }
pub struct CancelRequest { pub client_order_id: String, pub broker_order_id: Option<String> }
pub struct ReplaceRequest { pub client_order_id: String, pub broker_order_id: Option<String>, pub new_qty: i64 }
pub enum OrderLookup { ByClientId(String), ByBrokerId(String) }
pub struct BrokerOrder { pub client_order_id: String, pub broker_order_id: String, pub status: String, pub qty: i64, pub filled_qty: i64 }
pub struct BrokerFill { pub execution_id: String, pub client_order_id: Option<String>, pub side: execution::Side, pub qty: i64, pub price: Decimal, pub fee: Decimal, pub venue_time: DateTime<Utc>, pub raw_digest: String }
pub struct FillPage { pub fills: Vec<BrokerFill>, pub next_cursor: Option<String> }
pub struct AccountSnapshot { pub cash: Decimal, pub buying_power: Decimal, pub read_at: DateTime<Utc> }
pub struct BrokerPosition { pub instrument_id: String, pub symbol: String, pub qty: i64 }
pub struct ReconcileSnapshot { pub account: AccountSnapshot, pub positions: Vec<BrokerPosition>, pub open_orders: Vec<BrokerOrder>, pub fills: Vec<BrokerFill> }
pub struct OrderPreview { pub estimated_cost: Decimal, pub warnings: Vec<String> }
pub enum BrokerError { Rejected { code: String, message: String }, Throttled { retry_after_ms: u64 }, AuthExpired, RetryableRead(String), UnknownWrite(String), Unsupported(String), SchemaDrift(String), Scope(String) }
pub enum CommandOutcome { Accepted { broker_order_id: String, native_status: String, response_digest: String }, Rejected { error: BrokerError, response_digest: Option<String> }, Unknown { reason: String, response_digest: Option<String> } }
pub enum BrokerEvent { Ack { client_order_id: String, broker_order_id: String }, Fill(BrokerFill), Canceled { client_order_id: String }, CancelRejected { client_order_id: String, reason: String },
  Rejected { client_order_id: String, reason: String }, Replaced { client_order_id: String, qty: i64 }, FeeCorrection { execution_id: String, fee: Decimal }, Disconnected, Reconnected }
#[async_trait] pub trait BrokerAdapter: Send + Sync { /* exactly the 13 methods listed in design doc §6 / spec ch.8 */
  fn kind(&self) -> GatewayKind;
  async fn capabilities(&self, q: &CapabilityQuery) -> Result<Capabilities, BrokerError>;
  async fn read_account(&self) -> Result<AccountSnapshot, BrokerError>;
  async fn list_positions(&self) -> Result<Vec<BrokerPosition>, BrokerError>;
  async fn list_open_orders(&self) -> Result<Vec<BrokerOrder>, BrokerError>;
  async fn get_order(&self, l: &OrderLookup) -> Result<Option<BrokerOrder>, BrokerError>;
  async fn list_fills(&self, cursor: Option<String>) -> Result<FillPage, BrokerError>;
  async fn preview(&self, r: &OrderRequest) -> Result<OrderPreview, BrokerError>;
  async fn submit(&self, r: &OrderRequest, deadline: std::time::Duration) -> CommandOutcome;
  async fn cancel(&self, r: &CancelRequest, deadline: std::time::Duration) -> CommandOutcome;
  async fn replace(&self, r: &ReplaceRequest, deadline: std::time::Duration) -> CommandOutcome;
  async fn subscribe_events(&self, from: Option<String>) -> Result<futures::stream::BoxStream<'static, BrokerEvent>, BrokerError>;
  async fn reconcile(&self) -> Result<ReconcileSnapshot, BrokerError>; }
pub mod simulator { pub struct SimulatorAdapter { … } impl SimulatorAdapter {
  pub fn open(state_path: PathBuf, fx: SessionFixture, seed: u64, faults: SimFaults) -> std::io::Result<Self>;
  pub fn set_bar(&self, bar: u32);                      // submit/cancel/replace act at the current bar
  pub async fn advance_to(&self, bar: u32) -> Vec<BrokerEvent>;  // on_bar + persist; events also pushed to subscribers } }
pub mod alpaca { pub struct AlpacaConfig { pub base_url: String, pub stream_url: String, pub key_id: String, pub secret: String, pub allow_non_paper_host_for_tests: bool }
  pub struct AlpacaPaperAdapter { … } impl AlpacaPaperAdapter { pub fn new(cfg: AlpacaConfig) -> Result<Self, BrokerError> /* rejects api.alpaca.markets (live) always; rejects hosts other than paper-api.alpaca.markets unless allow_non_paper_host_for_tests */ } }
pub mod robinhood_mcp { pub struct McpConfig { pub server_url: String, pub manifest: CertifiedManifest, pub bearer_token: String, pub account_scope: String }
  pub struct CertifiedManifest { pub server_name: String, pub protocol_version: String, pub tools: Vec<CertifiedTool> } pub struct CertifiedTool { pub name: String, pub schema_sha256: String, pub access: String, pub maps_to: String }
  pub struct RobinhoodMcpAdapter { … } impl RobinhoodMcpAdapter { pub async fn connect(cfg: McpConfig) -> Result<Self, BrokerError> /* initialize, tools/list, fingerprint verify, read-only probe */ } }
pub mod conformance { pub struct Report { pub passed: Vec<String>, pub failed: Vec<(String, String)> }
  pub async fn run(adapter: &dyn BrokerAdapter, driver: &mut dyn ScenarioDriver) -> Report; pub trait ScenarioDriver { /* hooks: induce_partial, induce_unknown_write, induce_disconnect, induce_throttle, induce_fee_correction, expire_auth */ } }
```
**Behaviour.**
- Simulator execution IDs: entries use the schedule IDs (E1, E2); exits take the next `exit_execution_ids` (X1, X2); protective stops that trigger use `S<n>`. Sim order IDs are `SIM-<n>`. Fees come from `fill_schedule.fee_per_execution`. The simulator is `idempotent_client_order_id = true` (a resubmit with a known client ID returns the existing ack), `native_stop = true` and `replace = true`, with no brackets.
- Alpaca paper (REST v2, headers `APCA-API-KEY-ID`, `APCA-API-SECRET-KEY`):
  - `GET /v2/account`, `GET /v2/positions`, `GET /v2/orders?status=open`, `GET /v2/orders:by_client_order_id?client_order_id=`, `POST /v2/orders` (`client_order_id`, symbol, qty, side, type, `time_in_force`, `limit_price`, `stop_price`), `DELETE /v2/orders/{id}`, `PATCH /v2/orders/{id}`, `GET /v2/account/activities/FILL?after=&page_token=`;
  - stream `wss://…/stream` with `{"action":"auth","key","secret"}` then `{"action":"listen","data":{"streams":["trade_updates"]}}`; events `new`, `fill`, `partial_fill`, `canceled`, `rejected`, `replaced`;
  - a timeout on POST gives `Unknown`; 429 gives Throttled with Retry-After; 401/403 gives AuthExpired;
  - `idempotent_client_order_id = false` (resend forbidden; lookup only);
  - on reconnect: backfill from the stored cursor via the activities endpoint.
  - Recordings: `crates/brokers/testdata/alpaca/*.json` hand-authored from Alpaca's public docs (state that in a header comment), served by wiremock. The WS mock is a tokio-tungstenite server in the test support module.
- Robinhood MCP (JSON-RPC 2.0 over streamable HTTP, POST `server_url`):
  - `initialize` (`protocolVersion "2025-06-18"`), `notifications/initialized`, `tools/list` → compute sha256 of each tool's canonical `inputSchema` and compare with the certified manifest; any drift → `SchemaDrift`, which suspends writes;
  - read-only probe: an account read tool;
  - responses filtered to `account_scope` (strip other accounts/holdings);
  - certified manifest `crates/brokers/testdata/robinhood/certified-manifest.json` with **placeholder tool names** (`get_account`, `get_positions`, `list_orders`, `get_order`, `place_order`, `cancel_order`) and a top-level `"unverified": true` note. A mock MCP server in tests.
  - Live-only per the prototype: `capabilities_for(RobinhoodMcp, Paper)` returns support_status `proposed` and degraded flag `paper_simulated_by_internal_simulator`.
- Conformance harness: one suite run against all three adapters (mocks), covering the spec ch.13 list: endpoint discovery, partial fills, unknown write, cancel/fill race, reconnect, throttling, fee correction, expired auth, tenant/account isolation (MCP scope stripping).

**Tests first.**
1. `sim`: an earnings schedule replay (submit entry at bar 11, `on_bar` 12..23 with exits submitted at 19 and 22) gives exactly E1, E2, E2 (duplicate), X1, X2 with the contract prices. Save/load round trip mid-session gives identical subsequent reports. Same seed gives identical outputs. Each fault flag behaves as named.
2. Adapter contract tests per adapter using the conformance harness.
3. Alpaca: live host rejected; timeout gives Unknown and no automatic resend; reconnect backfills missed fills.
4. MCP: schema drift detected; scope stripping; revoked token gives AuthExpired.

**Acceptance.**
```bash
export CARGO_TARGET_DIR=$PWD/target/C
cargo test -p sim -p brokers --locked     # all pass, no network access needed
```
**Out of scope.** DB writes (B1). Live trading. Real Robinhood onboarding.

---

### Task D: API platform, identity, read side, models and connections

**Goal.** Authentication and setup flow, scopes, rate limiting, workspace preferences and activity, mandate CRUD and activation, run read models and the SSE stream, providers / model profiles / capabilities, broker connections, admin health/reconcile/egress, and the internal heartbeat.

**Read.** Spec ch. 9, 10 (shell, settings), 12 (RLS), 13, 16, 19.7, 19.8. Design doc sections 11 and 13 (C-05, C-06, C-09, C-10). Contracts: OpenAPI ops with `x-owner: D`, `asyncapi/events.v1.yaml`, `examples/fresh-install.json`.

**Owned paths.** `crates/storage/src/{identity,mandates,workspace,providers,profiles,connections,runs_read}.rs`, `services/desk-api/src/routes/{identity,workspace,mandates,runs_read,sse,models,connections,admin}.rs`, `services/desk-api/src/{sse,models,ratelimit}.rs`, `services/desk-api/src/platform/**`.

**Consumes.** W0 `extract`, `storage::{tx,trace,activity,idempotency,seed}`. `brokers::capabilities_for` (C). `account_worker::reconcile::{sweep,set_egress}` (B1). `storage::summary::account_summary` (G) is not needed: role costs in `getRunSnapshot` are read directly from `usage_attempt`. `storage::research::read_candidates` is NOT needed.

**Produces.**
- All `x-owner: D` endpoints, with bodies exactly as the OpenAPI schemas and `fresh-install.json` (`getMe`, `getPreferences`, `listActivity`, `listMandates`, `listRuns`, `getRunSnapshot`, `listProviders`, `listModelProfiles`, `getModelCapabilities`, `listConnections`).
- `SseHub`: one dedicated `sqlx::postgres::PgListener` on channel `desk_trace`, connected with the API's own pool (`desk_api`; LISTEN needs no grant, and the API container has no owner credentials), parsing `tenant:run:seq` and broadcasting `seq` per run (`tokio::sync::broadcast`, capacity 1024). It reconnects with backoff.
- `streamRunEvents`:
  1. Verify run visibility.
  2. Start from `Last-Event-ID` / `after`.
  3. Send backlog via `trace::list_after(visible_bar = clock.bar for simulated clocks)`.
  4. Then on each notify (or on each 1 s tick for clock changes) send new visible events. When `run_clock.bar` changes, send `event: clock`; when status changes, send `event: run`.
  5. Keep-alive `: ka` every 15 s.
  6. `format=json` returns a page.

  Never send a seq ≤ the last sent.
- `getRunSnapshot`: one REPEATABLE READ transaction. `role_states` rules:
  - `phase`: Abstained run → all `Skipped`; else index < 7 → `Complete`; 7 → `Monitoring` if the run is active (Accepted, Partial fill, Open, Exiting) else (`Complete` if Closed else `Waiting`); 8 → `Complete` if Closed else `Waiting`. This is the prototype `agentAudit` logic.
  - `one_line` = `role_trace_info[i]` when Complete.
  - `input_tokens` / `output_tokens` / `cost` from final usage attempts of that role (null → "Pending").
  - `source` = `roles[i].source`.
  - `model` / `profile_revision` from `profile_pins`.

  `waiting_for`: "Your approval" | "Entry fill" | "Exit conditions" | null.
- Identity:
  - `completeSetup` (consume the setup token, create a 12 h session, set `desk_session` cookie HttpOnly SameSite=Strict Path=/, `Secure` only when `cfg.cookie_secure`; `mode=bearer` returns `bearer_token`);
  - `GET /setup?token=<raw>` (HTML route printed by `deskctl init`, not in OpenAPI): same consumption as `completeSetup` in cookie mode, then `303 See Other` to `/#desk`; invalid/used/expired token → 401 with a one-line plain-text body 'Setup link is invalid or already used. Run deskctl init again on a fresh install.'. Register it in `routes/identity.rs`;
  - `logout` (revoke);
  - `getMe`;
  - per-tenant token-bucket rate limit (300 req/min, 429 with `Retry-After` on safe reads).
- Mandates:
  - create/patch → new `mandate_version` (draft) with `policy_digest` = canonical digest of `{fields, policy}`; ETag = revision;
  - activate (If-Match, digest match) → active, supersede the previous one, upsert `mandate_allocation` (available = capital − reserved; reject when capital < reserved); on a live account activation returns 403 LIVE_DISABLED (drafts may be saved; nothing on a live account can become active in this release);
  - activity `'<name> · Mandate saved'` (Risk);
  - pause toggle → `mandate.paused`, `pause_event` (scope mandate), activity `'<name> · Paused new entries'` / `'<name> · Resumed entries'` (Risk);
  - `preview` strings as in the examples, computed from the values (freeze on daily loss, reset 09:30 ET, gap scenario from stop trigger 49.50 and stress 46.60 of the fixture strategy).
- Providers:
  - validation exactly as prototype providerForm, with the same messages as 422 `violations`/`message`: "Enter a name and at least one model identifier.", "Enter a valid endpoint URL.", "Use an HTTP(S) base URL without embedded credentials or query parameters.", "Retain models assigned to published agent profiles.", "Choose fixture, session or vault credentials for this provider.";
  - session keys go only into `SessionKeyStore`;
  - `credential_label` rules: fixture → "Built-in fixture"; session → "Session key loaded" | "Re-enter session key"; none → "None"; vault → "Vault reference";
  - probe → 409 "Re-enter a session demo key first." when a session key is missing, else verified=true + activity.
- Profiles:
  - draft upsert (validation message "Add instructions and a tool. Daily budget must cover one call.");
  - test (checks schema/route/tools/budget/fallback, provider verified and session key present; 409 "Check the selected provider and fallback fixture first."; on pass store `tested_digest` and `projected_max_cost = cap`);
  - publish (409 "Test this draft with a verified provider before publishing." unless the digest equals the tested digest and the model is in the provider's catalog) → new published revision, previous superseded, draft removed;
  - activities as in OpenAPI;
  - capabilities per `fresh-install.json#getModelCapabilities.$rule`.
- Connections: list (three tiles; `status_label` "Paper engine" for simulator, "Draft configured" when a draft exists else "Setup available"), save draft (`credential_ref` must match `vault:.+`; `environment` Live allowed for drafts only), capabilities (`brokers::capabilities_for`), test (read-only checks; for simulator always ok; for alpaca/robinhood without credentials → ok=false with the message "Credential reference not resolvable in this local install.").
- Admin:
  - `health-report` (schema version from `_sqlx_migrations`, fixture digests, worker heartbeats: research via `/internal/v1/heartbeat` stored in memory with a 60 s TTL, account worker via the `account_writer_lease.lease_expires_at` freshness);
  - reconcile and egress delegate to B.

**Tests first.**
- Every D endpoint returns its `fresh-install.json` body on a seeded DB (except run-dependent ones; insert R-1042 rows directly in the test to emulate "Review ready").
- RLS: a second tenant's token gets 404 on the first tenant's run, mandate, provider, export and SSE.
- SSE: backlog and live delivery, Last-Event-ID resume, no duplicates, display gating by clock bar, a stale stream for another environment's account returns 404 (**spec test 6**).
- Setup token is one-use (both `completeSetup` and `GET /setup`; the latter sets the cookie and redirects with 303).
- Live-account mandate activation → 403.
- Rate limit returns 429.
- Profile test → publish flow and its errors.
- Mandate ETag/412 flow.

**Acceptance.**
```bash
export CARGO_TARGET_DIR=$PWD/target/D
cargo test -p storage --locked -- identity mandates workspace providers profiles connections runs_read
cargo test -p desk-api --locked --features testkit platform
```
**Out of scope.** Writes to decisions/orders (B2) and the clock (B1). Opportunities and run start (A). Receipts and summary (G). OIDC.

---

### Task E: Research worker (Python, LangGraph, model gateway)

**Goal.** A durable research graph per design doc §9, a model gateway with a fixture provider and six real adapters plus custom (tested with recorded responses), budget/usage integration, and a context builder.

**Read.** Spec ch. 4, 9, 11 (usage ledger), 16 (untrusted content), 19.4, 19.7. Design doc section 9. Contracts: `internal.v1.yaml` (all), `role-outputs.v1.json`, `model-profile.v1.json`, `proposal.v1.json`, `earnings-session.json#fixture_provider_outputs`/`roles`, `numeric.json#usage_cost`.

**Owned paths.** `services/research-worker/**` except `pyproject.toml`, `uv.lock` and `src/research_worker/models.py` (W0; read-only for you).

**Produces (frozen Python API).**
```python
# config.py
@dataclass(frozen=True) class Settings: api_url: str; service_token: str; db_dsn: str; provider: Literal["fixture","live"]; worker_id: str; poll_interval_s: float = 0.5; lease_s: int = 30; fixtures_dir: Path
def load_settings() -> Settings   # env DESK_API_URL, DESK_SERVICE_TOKEN_FILE, DESK_DB_* or DESK_RESEARCH_DSN (+ /run/secrets/db_research), DESK_FIXTURES_DIR
# jobs.py
@dataclass class Job: job_id: int; tenant_id: UUID; run_id: UUID; kind: str; payload: dict; lease_epoch: int
class JobQueue:
    def __init__(self, pool: psycopg_pool.ConnectionPool, worker_id: str, lease_s: int): ...
    def lease_next(self) -> Job | None      # UPDATE … SET status='leased', lease_epoch=lease_epoch+1 … WHERE job_id = (SELECT … FOR UPDATE SKIP LOCKED) RETURNING
    def complete(self, job: Job) -> None; def fail(self, job: Job, error: str, retry_in_s: float | None) -> None   # dead after 5 attempts
# api_client.py: typed httpx client for every internal.v1 operation; methods named after operationIds in snake_case:
class InternalApi: get_run_context, get_snapshot_evidence, get_snapshot_features, score_run, size_preview, evaluate_scenario, append_role_event,
                   reserve_usage, start_usage_attempt, settle_usage_attempt, submit_proposal, abstain_run, submit_outcome_review, heartbeat
# gateway/base.py
class ProviderAdapter(Protocol):
    provider_type: str
    def discover_models(self) -> list[str]
    def capabilities(self, model: str) -> ModelCapabilities
    def validate(self, profile: ModelProfile) -> list[str]              # empty = valid
    def estimate_upper_bound(self, request: ModelRequest, tariff: Tariff) -> Decimal
    def invoke(self, request: ModelRequest, attempt_id: UUID) -> ModelResult   # raises ProviderTimeout / ProviderError(kind)
    def cancel_attempt(self, attempt_id: UUID) -> None
    def normalize_usage(self, raw: dict) -> NormalizedUsage
@dataclass class ModelResult: text: str; parsed: dict | None; provider_request_id: str | None; resolved_model: str; raw_usage: dict; latency_ms: int; finality: Literal["final","pending"]
# gateway/usage.py
def cost(n: NormalizedUsage, t: Tariff) -> Decimal                       # numeric.json#usage_cost -> Decimal("0.0157")
# gateway/registry.py
def adapter_for(profile: ModelProfile, settings: Settings, faults: dict[str,str]) -> ProviderAdapter   # provider=fixture setting -> FixtureAdapter for every role
class Gateway:
    def invoke_role(self, ctx: RunContext, role: str, node_id: str, request: ModelRequest, round_: int = 1) -> RoleOutput   # full lifecycle incl. dedupe, reserve, attempt, settle, validate+1 repair, fallback
# context.py
def build_context(ctx: RunContext, role: str, evidence: list[EvidenceItem], features: list[FeatureSet], budget_tokens: int) -> BuiltContext  # BuiltContext(messages, included_ids, excluded_ids, prompt_digest, context_digest); raises CriticalFieldsDoNotFit
# graph/build.py
def build_graph(api: InternalApi, gateway: Gateway) -> StateGraph   # nodes: freeze, plan, collect (Send fan-out), challenge, select, authority, watch, review
def compiled(checkpointer) -> CompiledGraph
# cli.py
def main(argv: list[str] | None = None) -> int   # loop: heartbeat every 10 s, lease job, dispatch by kind: run.start -> graph.invoke(thread_id=run_id); run.resume -> Command(resume={...}); run.watch / run.review -> resume watch/review
```
**Behaviour.**
- Checkpointer: `PostgresSaver.from_conn_string(dsn)` (or a pool) with `options="-c search_path=research"`, autocommit, `prepare_threshold=0`. Call `setup()` once at start.
- Graph per design doc §9. Interrupt at `authority` for `approval_required`. `run.resume` resumes with `Command(resume={"disposition": ...})`. Declined/expired → END without effects. Approved → continue to `watch`, which interrupts again waiting for `run.watch` (resume value `{"event":"position.opened"}`), invokes the position monitor (tape bar 15), then interrupts for `run.review` (`{"event":"position.closed"}`) and runs the reviewer. Replaying a node never re-sends a proposal: `submit_proposal` is guarded by node_result/logical-invocation idempotency, and the server dedupes by digest. A `run.resume` / `run.watch` / `run.review` job whose thread has no pending interrupt (auto-authorized runs, non-full-team variants, duplicates) is completed as a no-op and logged at INFO. The job queue connects as `desk_research` (grants: `research_job` SELECT/UPDATE only; it never INSERTs jobs: the Rust side enqueues them); `research_job` has no RLS by design (cross-tenant service queue) and every other effect goes through `/internal/v1` with `X-Desk-Tenant = job.tenant_id`.
- Fixture adapter: reads `fixture_provider_outputs` and `roles` from `DESK_FIXTURES_DIR/<fixture>/session.json`. It replaces `<from score tool>` / `<from scenario tool>` / `<from size-preview tool>` placeholders with the actual tool result IDs and returns usage `{input_tokens, output_tokens, reported_cost}`, `finality="final"`. Fault injection via `DESK_FIXTURE_FAULTS` (`role=schema_error_once|timeout|timeout_unbilled|outage`).
- Real adapters (requests built per provider docs; endpoints from the profile):
  - OpenAI Responses API `POST {endpoint}/responses` (`reasoning.effort`, `max_output_tokens`, `text.format` json_schema); usage `input_tokens`, `input_tokens_details.cached_tokens`, `output_tokens`, `output_tokens_details.reasoning_tokens` (reasoning ⊂ output);
  - Anthropic `POST {endpoint}/v1/messages` (`max_tokens`, `thinking` adaptive/effort per capability registry); usage `input_tokens`, `cache_read_input_tokens`, `cache_creation_input_tokens`, `output_tokens`;
  - Google `POST {endpoint}/v1beta/models/{model}:generateContent` (`thinkingConfig.thinkingBudget`, `responseSchema`); usage `promptTokenCount`, `cachedContentTokenCount`, `candidatesTokenCount`, `thoughtsTokenCount` (separate);
  - OpenRouter `POST {endpoint}/chat/completions` (`reasoning.effort`, `provider.allow_fallbacks=false`, `usage.include=true`); record `model` actually used;
  - Ollama `POST {endpoint}/api/chat` (`think` toggle, `format` schema); usage `prompt_eval_count`, `eval_count`; cost 0, `inference_ms` recorded;
  - Groq `POST {endpoint}/chat/completions` (`reasoning_effort`); usage `prompt_tokens`, `completion_tokens`, `completion_tokens_details.reasoning_tokens`;
  - Custom = OpenAI-compatible chat completions.

  Recorded fixtures live in `tests/recordings/<provider>/*.json`, hand-authored from public API docs and labelled so. Live calls happen only with `--provider live` **and** env `DESK_ALLOW_MODEL_EGRESS=1`. Without both, a non-fixture profile errors with PROVIDER_OUTAGE → abstain.
- Budget: reserve via `/usage/reservations` with `max_cost` = fixture reported cost (fixture) or `min(per-call cap, estimate_upper_bound)` (real). A fixture is exempt from the per-call cap (design C-08). Fallback routes consume the same parent budget and must be in `fallback_routes`. An unknown-billing timeout gives `finality pending` and the reservation is kept. A retry uses a new `attempt_no`.
- Context builder: order is trusted instructions, role policy and tool schemas, mandate summary, frozen snapshot facts, evidence (ranked by category issuer_release > syndication > commentary, then known_at), then prior episodes (none in fixture). Evidence is wrapped as `<untrusted-evidence ref="E-14@1">…</untrusted-evidence>`. Token estimate = `ceil(len(text)/4)`. Critical fields that do not fit raise a structured failure, which leads to abstain SCHEMA_FAILURE.
- Revoked profile mid-run (profile status superseded and run pins invalid, signalled via 409 from `/usage/reservations` with code FORBIDDEN) → abstain PROFILE_REVOKED.

**Tests first (pytest; respx mocks the internal API; a real local Postgres DB `desk_research_test_<pid>` for checkpointer tests, created and dropped by a session fixture using `psycopg` against `postgres://localhost/postgres`).**
1. `usage.cost` gives 0.0157 exactly. Each adapter's `normalize_usage` on its recording gives the expected buckets. Unsupported setting (for example `reasoning.kind=tokens` for OpenAI) → `validate` returns an error.
2. Full-team happy path on the fixture: event posts in role order with the exact display texts; proposal submitted once; interrupt; resume approved → watch → review; usage settle calls total 0.72.
3. Restart-resume: kill after the interrupt (new process objects, same checkpointer DB) → resume completes and the proposal is not re-sent (spec 19.1 increment 3).
4. Abstain paths: budget exhausted (409), hard objection (fixture fault), schema error twice (repair fails), deadline, provider outage, profile revoked.
5. Pending billing: `timeout` fault → settle `finality=pending`, the run continues with a retry attempt and the role cost shows pending (spec test 5).
6. Prompt injection: E-90 text never appears outside an `untrusted-evidence` block, and the outputs are unchanged.
7. news_analyst variant invokes exactly coordinator and news.

**Acceptance.**
```bash
cd services/research-worker && uv sync --frozen && uv run ruff check . && uv run mypy src && uv run pytest -q   # all pass
```
**Out of scope.** Rust endpoints (A/B/G). Real network calls in tests.

---

### Task F: Web app (Vector port, wired), run by two parallel agents F1 and F2

**Goal.** Port `docs/requirements/ui-reference/{shell.html,app.js,styles.css}` into React + TypeScript with identical DOM, classes, copy, routes, responsive behaviour and interactions, driven by the typed API. Add the spec states listed in the design doc in the same visual language.

**Split (disjoint paths; both agents read this whole section and the whole `app.js`).** W0 already provides the frozen shared modules `src/ui/{format.ts,primitives.tsx}`, `src/shell/{dialog.ts,toast.ts}`, `src/routes.ts`, `src/screens/index.ts`, `src/__tests__/prototype.ts` and the signatures of `src/api/client.ts` / `src/state/store.tsx`.
- **F1 Shell, data layer and account screens.** Owns `src/main.tsx`, `src/App.tsx`, `src/shell/**` (except W0's `dialog.ts`/`toast.ts`), `src/api/client.ts` (implements it), `src/state/**`, `src/mocks/**`, `src/copy.ts`, and the screens `desk`, `opportunities` (+ candidate dialog), `orders` (+ C-16 exposure card, cancel, pause/resume, flatten preview → confirm), `receipts` (+ `src/components/ReceiptDialog.tsx`, the prototype `showReceipt`, exported for F2), `mandates` (+ mandate form, C-06, C-19), `audit`, `settings`, `live` (prototype `liveView`). Also nav, top bar (C-05), search dialog, mode dialog, bottom quick nav and More sheet, routing rules (porting rule 2), copy replacements F.6, 401 handling.
- **F2 Agent Room and configuration screens.** Owns `src/api/sse.ts`, `src/room/**` (tape panel, candle chart, inspector, trace feed, agent audit, replay timer), `src/components/ReviewDialog.tsx`, `src/components/NewRunDialog.tsx`, and the screens `room`, `studio` (+ profile form), `providers` (+ provider form), `brokers` (+ broker form), `strategies`, `lab`, `performance`. Also C-13, C-15, C-18 and porting rules 4–5.
- Each agent owns the golden files and tests of its own screens: `src/__tests__/f1/**` and `src/__tests__/f2/**`. Cross-agent use: F2 imports `api`, `useStore` and `ReceiptDialog` from F1 (stubs during Wave 1: test F2 components with props and data loaded from `contracts/examples` directly); F1's Desk/Opportunities/Orders "Review in Agent Room" link only navigates to `#room`.

**Read.** `docs/requirements/ui-reference/app.js` (entire file, carefully), `shell.html`, `styles.css`. Spec ch. 10, 19.8. Design doc section 13 (all C-xx entries). Contracts: `desk-api.v1.yaml`, `asyncapi/events.v1.yaml`, `examples/fresh-install.json`, `earnings-session.json` (`expected_tape`, `bars`), `numeric.json#equity_history`.

**Owned paths.** See the split above. Never edit `package.json`, `pnpm-lock.yaml`, `src/api/schema.d.ts`, `src/styles/vector.css` or the W0 shared modules. `apps/desk-web/e2e/**` belongs to U.

**Structure.** `src/api/client.ts` (typed fetch wrapper: credentials 'same-origin', Idempotency-Key from `crypto.randomUUID()` stored per pending action so retries reuse it, parsing of the defs Error shape), `src/api/sse.ts` (EventSource with seq gap detection and gap fill), `src/state/*` (React context and reducer; query keys partitioned by tenant+account+environment), `src/screens/<route>.tsx` (one per prototype route + `live`), `src/copy.ts` (every string), `src/mocks/*` (fetch + SSE mock serving `contracts/examples/fresh-install.json`, enabled by `VITE_MOCK=1` and in tests; endpoints missing from that file are derived: `getEquityHistory` from `numeric.json#equity_history` formula, `getRunReceipt` / `exportRunReceipt` / post-close summary from `earnings-session.json#expected_receipt` and `expected_account_after_close`, the SSE replay from `expected_tape`).

**Porting rules (binding).**
1. Every prototype template function becomes a component that renders **the same elements, attributes, classes and text in the same order**. `data-do`/`data-arg`/`data-tape` attributes may be kept (harmless) or dropped. Event handling uses React handlers, but the resulting DOM structure must match. Tables keep `data-label` on `<td>` and the inner `<div>`.
2. Hash routing exactly as in the prototype: `names`, `groups`, the `#route` set, the fallback to `desk`, `document.title = names[k]+' · Vector'`, focus `#main` on route change, scroll to top, closing the dialog on navigation, the Cmd/Ctrl-K search dialog, Escape closing the mobile nav, the bottom quick nav with More.
3. Data sources (prototype `S` → API):
   - workspace name, tz, density, alerts and watchlist → preferences;
   - mandates → `listMandates`;
   - runs → `listRuns`;
   - activity → `listActivity`;
   - providers/profiles/drafts → models endpoints;
   - brokerConfigs → `listConnections`;
   - evaluations → `listEvaluations`;
   - candidates → `getLatestOpportunities` (render `Number(score)+' bp'`);
   - `economics()` → `getAccountSummary`;
   - `plot()` → `getEquityHistory` (same SVG math, server values);
   - KPI "Account equity" = `summary.equity`;
   - "Available cash" = `summary.available` with foot `money(reserved)+' reserved'`;
   - "Net trade contribution" foot `closed_trades+' closed fixture trades'`;
   - "Active mandates" foot `'Of '+configured`.
4. Agent Room: run select (all runs, newest first), status pill, the tape from `getRunSnapshot` + SSE. `knownBar = clock.bar` for running runs. The candle chart uses `snapshot.bars` (Decimal → Number). The tape feed shows tape events (display) sorted by (bar, seq), with time `clockAt(bar)` and actor `role<0 ? 'Paper gateway' : roles[role]`. Inspector `<small>` = `pin.model+' · profile v'+pin.revision` or `'Source · Local broker simulator'`. Play button labels and `streamtag` texts are verbatim. Play/Pause on a running fixture run calls `controlRunClock(pause|resume)`, speed calls `controlRunClock(speed)`. "Review entry" opens the review dialog. On terminal runs, "Replay session" / "Resume replay" are client-only replays at 1800/speed ms per bar exactly as `startTape`. Scrubber, follow latest and keyboard focus restoration are exactly as `refreshTape`.
5. Review dialog = prototype `review()` with `getDecision.review` values. If `gate_message` is set, show the notice and hide approve. Approve → `approveDecision` (disable the button while pending; after a network error re-fetch the decision). On 409 REQUOTE_REQUIRED / 410 EXPIRED show an additive `.notice` with the server message plus a "Review revised terms" `.btn` that calls `requoteDecision` and re-opens the dialog with the new decision. On 422 show `toast(message)` + `review()` exactly like the prototype gate path. After approve: navigate to `#room` and follow the stream. Toast texts are verbatim ("Paper research stream started", "Research gate blocked entry", stage toasts "Accepted", etc. as the prototype `advance()` does on each status change seen via SSE). When status becomes Closed, open the receipt dialog automatically (prototype behaviour).
6. Receipts: `listReceipts` rows. "+$27.40" / "+$26.40" come from the Decimal fields (`'+'+money()` for positive, '—' for null). `showReceipt` rows from `getRunReceipt`. Fills table from `receipt.fills`. "Export JSON" downloads `exportRunReceipt` as `<display_id>-receipt.json`.
7. Forms submit to the API with the same client validation and toast messages as the prototype, then show `toast('Saved to this workspace')` on success. Server 422 → `toast(message)`. The mandate form performs create/patch → activate (C-06). The profile form intents save/test/publish map to draft/test/publish. The fixture-check button maps to `probeProvider`. Run start maps to `startRun` (Earnings session → earnings-session) and navigates to `#room`, with toast 'Paper research stream started' or 'Research gate blocked entry'.
8. Mode switch: "Paper account" / "Live setup preview" dialog exactly as the prototype. Live renders `liveView()` for all routes except brokers/settings/providers. Switching closes SSE streams, discards any draft review state and refetches.

**F.6 Copy replacements (C-09/C-20; only these strings change).**

| Prototype string | Replacement |
|---|---|
| `Local prototype` (sidebar account) | `Local install` |
| Settings row `Data store` · `This browser` | `Data store` · `Local PostgreSQL` |
| Settings card subtitle `Preferences for this browser workspace.` | `Preferences for this workspace.` |
| Providers notice `Prototype connections are local configuration records. Use a vault reference or a temporary demo key. Connection checks validate the fixture configuration offline.` | `Connections are stored by the local desk. Use a vault reference or a temporary session key held in server memory. Connection checks validate the fixture configuration offline.` |
| Session key help `Held in memory until reload. Enter a test value only.` | `Held in server memory until restart. Enter a test value only.` |
| Broker simulator dialog `Executes the seeded KITE scenario in your browser. Partial fills, duplicate-fill suppression and trade economics are represented by a fixed replay.` | `Executes the seeded KITE scenario in the local paper simulator. Partial fills, duplicate-fill suppression and trade economics follow the seeded fill schedule.` |
| Broker form notice `Save a local setup draft. Broker authentication and external execution require the backend gateway.` | `Save a setup draft. Live execution is disabled in this release; paper credentials are read by the account worker only.` |
| Live notice `Live execution is disconnected in this prototype. …` | `Live trading is turned off by the operator. Nothing can be sent to a live broker. …` (rest unchanged) |
| `persist()` toast `Browser storage unavailable…` | removed (no browser storage) |
| `<noscript>` `Enable JavaScript to run the local trading simulation.` | unchanged |

**Additive states (same visual language, never altering existing elements).**
- Loading: `empty('Loading…')` inside the card body that is waiting.
- Error: `notice(message)`.
- Stream disconnected: `notice('Reconnecting to the event stream · last updated '+time)` inserted after `.pagehead` on Agent Room.
- Stale broker read (> 60 s): `notice('Broker data as of '+dt)` on Positions & orders (see the null rule below).
- Pending approval: **no** banner (the fresh install has one pending approval and the prototype Desk/Opportunities/Orders show none, so a banner would break parity on the default screens). Pending approvals are exposed through the mode button description (C-05) and the existing Agent Room "Review entry" button.
- Partial fill: the prototype desk notice (existing) driven by `summary.partial_fill_unprotected` and preferences `show_exposure_alerts`.
- Uncovered/unknown: pills `warn` inside the additive "Exposure and protection" card on Positions & orders (C-16; contains per-run rows, Cancel buttons on cancelable orders, account "Pause new exposure" / "Resume" and "Flatten" (preview dialog → confirm)). Visibility rule (parity): the card renders only when the journal has an active run (Accepted, Partial fill, Open, Exiting), a held reservation, an unknown submission, an open break, or the account is paused. On the fresh install none holds, so Positions & orders matches the prototype; mandate-level pause stays available on Mandates as in the prototype.
- Stale broker read: shown only when `broker_read_at` is non-null and older than 60 s (the simulator returns null).
- Candidate dialog additive `<details><summary>Score inputs and alternatives</summary>…` rows: Lower bound, ES95, λ, reserved capital, spread bp, as of, exclusion code, other strategies evaluated, next trigger.
- Mandate dialog additive `<details><summary>Advanced risk controls</summary>` with MandatePolicy fields plus a `.notice` with the three preview strings.
- Not signed in (any 401): `#main` renders `head('Desk overview', …)` unchanged plus `notice('Open the setup link printed by deskctl init to sign in.')`; no data requests are retried until reload.
- Agent Room inspector (C-15, resolved; F2). Everything goes inside the existing collapsed `<details class="roleaudit">` ("Agent profiles and research evidence"), so the room is pixel-identical while it is closed (its default). Inside the existing "Evidence inspector" card, after the existing rows and **before** the existing `<details><summary>Developer event</summary>`, add three `<details>` blocks in the same markup as "Developer event": `<details><summary>Evidence</summary>` (rows per pinned evidence ref: ref, publisher, observed time with explicit `UTC`, trust `Untrusted source text`), `<details><summary>Tools</summary>` (rows per tool call: tool, result id, latency ms) and `<details><summary>Costs</summary>` (rows: finality, input/output/reasoning tokens, attributed cost or `Pending`, wall time vs model latency). The existing rows act as the Summary tab and the existing Developer event as the Developer tab: the five spec tabs are present as five disclosures. Phase pill: prototype values (`Complete`, `Monitoring`, `Waiting`, `Skipped`) wherever the prototype can show them; only while the run is `Researching` (a state the prototype never renders with partial roles) a role with no event yet shows `Queued`, and a role whose node is running shows `Evaluating`; an expired decision shows `Expired` on the portfolio planner. The "Usage source" row stays `Illustrative fixture` for fixture-provider usage and becomes `Provider reported` otherwise. The spec's header questions (instrument and horizon, waiting for, spend, live action) are announced through the visually hidden live region below and listed as the first rows inside the roleaudit disclosure (`Waiting for`, `Spent so far`, `Live action` = `None. Live trading is turned off by the operator. Nothing can be sent to a live broker.`); the visible header is unchanged.
- A visually hidden `role="status" aria-live="polite"` element (class `sr`, appended after `#traceWorkspace`) announcing run status changes and `waiting_for`.
- Top bar status (C-05, resolved; F1). Top bar markup stays byte-identical. The values from `AccountSummary` (`market_session`, `data_age_ms`, `available` of the active mandate allocation, `pending_approvals`, `connection_health`) are exposed on the existing mode button as `title` and `aria-description` text: `'Market session: Synthetic · Data age: <n> s · Available allocation: <money> · Pending approvals: <n> · Connection: <Healthy|Degraded|Disconnected>'` (no visual change at rest). Abnormal states become visible through additive `.notice` banners inserted after `.pagehead` on every screen, and only then: data age > 60 s (`'Market data is stale · last updated '+time`; for synthetic fixture sessions `data_age_ms` is measured against the run clock, so the seeded session is never stale) and connection not ok (`'Connection degraded · '+detail`, or the stream reconnect notice on Agent Room). Pending approvals never produce a banner (see above). On a healthy fresh install no banner renders, so every screen matches the prototype. Desk already shows available cash as a KPI.

**Tests first (vitest + Testing Library with the mock layer).** F1 owns tests 1, 2 (its routes), 6, plus 401 and C-05 banners; F2 owns tests 2 (its routes), 3, 4, 5, 7, plus "closed roleaudit disclosure renders exactly the prototype markup".
1. The CSS file hash is unchanged.
2. For every route, `#main` text content equals the prototype's text for the same seeded state. Golden strings live in `src/__tests__/f1/golden/*.txt` / `src/__tests__/f2/golden/*.txt`. Generate them with W0's `prototypeMainText(route)`. Apply the F.6 replacements to the goldens before comparing.
3. Review → approve → SSE replay of `expected_tape` (mock) produces the prototype status sequence and toasts, then the receipt dialog with +$26.40.
4. 409/410/422 flows.
5. Two-tab replay: a second approve returns `replayed` and does not duplicate.
6. Account switch closes the stream (spec test 6 client side).
7. Narrow viewport (390 px) keeps quantity at risk and pending authority visible on the review dialog.

**Acceptance.**
```bash
cd apps/desk-web && pnpm install --frozen-lockfile && pnpm typecheck && pnpm exec vitest run src/__tests__/f1   # F1 (F2: src/__tests__/f2)
pnpm build             # F1 and F2 both: must succeed (typecheck covers the other agent's stubs)
VITE_MOCK=1 pnpm dev   # manual smoke: every route of yours renders
```
**Out of scope.** Playwright parity (U). Backend work.

---

### Task G: Ledger and economics (journals, lots, usage, receipts, summary, performance)

**Goal.** The economic truth: journal postings, FIFO lots, usage cost and budgets, allocations, the receipt projection (checker-exact), T4 settlement, account summary, equity history, performance, receipts list, and the internal usage endpoints.

**Read.** Spec ch. 11, 12 (ledger relations), 18 (ledger posting contract, application checks), 19.5 T3/T4, 19.7 (spend control), 19.10. Design doc §7–8. Contracts: `accounting.json`, `numeric.json` (usage_cost, allocation, equity_history, evaluation), `receipt.v1.json`, `earnings-session.json#expected_receipt`, `docs/requirements/appendix/check_receipt.py`, OpenAPI `x-owner: G`, `internal.v1` usage + review.

**Owned paths.** `crates/ledger/**`, `crates/storage/src/{ledger,usage,receipts,settlement,summary}.rs`, `services/desk-api/src/routes/{economics,internal_usage}.rs`, `services/desk-api/src/economics/**`.

**Produces (frozen).**
```rust
// ledger
pub struct Posting { pub account: String, pub amount: Decimal, pub currency: Currency, pub mandate_id: Option<MandateId>, pub instrument_id: Option<String> }
pub struct JournalEntry { pub source_key: String, pub kind: JournalKind, pub occurred_at: DateTime<Utc>, pub mandate_id: Option<MandateId>, pub run_id: Option<RunId>, pub postings: Vec<Posting> }
pub enum JournalKind { Opening, EntryFill, ExitFill, Fee, ModelCharge, Allocation, Reversal, Adjustment, ExternalActivity }
pub struct ExecutionFact { pub execution_id: String, pub instrument_id: String, pub side: execution::Side, pub qty: i64, pub price: Decimal, pub fee: Decimal, pub at: DateTime<Utc>, pub mandate_id: MandateId, pub run_id: Option<RunId> }
pub struct NewLot { pub open_execution_id: String, pub qty: i64, pub unit_cost: Decimal }
pub struct LotView { pub lot_id: Uuid, pub open_execution_id: String, pub opened_at: DateTime<Utc>, pub qty_open: i64, pub unit_cost: Decimal }
pub struct LotMatchFact { pub lot_id: Uuid, pub qty: i64, pub basis: Decimal, pub proceeds: Decimal, pub realized: Decimal }
pub fn opening(account_id: AccountId, amount: Decimal, at: DateTime<Utc>) -> JournalEntry;
pub fn entry_fill(e: &ExecutionFact) -> (JournalEntry, NewLot);
pub fn fee(e: &ExecutionFact) -> Option<JournalEntry>;                          // None when fee == 0
pub fn exit_fill(e: &ExecutionFact, open_lots_fifo: &[LotView]) -> Result<(JournalEntry, Vec<LotMatchFact>), LedgerError>;
pub fn model_charge(attempt_id: AttemptId, cost: Decimal, at: DateTime<Utc>, run: RunId) -> JournalEntry;
pub fn allocation(pool_id: &str, kind: AllocationKind, decision: DecisionId, amount: Decimal, at: DateTime<Utc>, run: RunId) -> JournalEntry;
pub fn reversal(original: &JournalEntry, source_key: String, at: DateTime<Utc>) -> JournalEntry;
pub fn is_balanced(j: &JournalEntry) -> bool;
pub fn allocate(pool_total: Decimal, weights: &BTreeMap<String, Decimal>) -> Result<BTreeMap<String, Decimal>, LedgerError>;
pub struct Tariff { pub price_table_version: String, pub uncached_input_per_million: Decimal, pub cached_input_per_million: Decimal, pub cache_write_per_million: Decimal, pub output_per_million: Decimal, pub reasoning_per_million: Option<Decimal> }
pub struct NormalizedUsage { pub uncached_input: i64, pub cached_input: i64, pub cache_write: i64, pub output: i64, pub reasoning: i64, pub reasoning_billing: ReasoningBilling }
pub fn usage_cost(u: &NormalizedUsage, t: &Tariff) -> Decimal;                  // 0.0157
pub struct ReceiptInputs { /* run/display ids, kind, environment, strategy_version, evidence_at_decision, opening_broker_cash (= mandate allocation at entry),
  entry_reservation, executions (unique, ordered), lot matches, usage rows (role, tokens, cost, finality, model, revision), shared allocation, other allocation,
  protection, approved terms, alternatives, watermarks, revision, reason */ }
pub fn project_receipt(i: &ReceiptInputs) -> serde_json::Value;                // receipt.v1.json; money via domain::money::fmt2
pub mod invariants { pub fn check_balanced_cash(account_available: Decimal, account_reserved: Decimal, ledger_cash: Decimal) -> Result<(), String>;
                     pub fn check_lots_vs_position(lots: &[LotView], position_qty: i64) -> Result<(), String>; }
// storage::ledger
pub async fn insert_journal(tx: &mut Tx<'_>, tenant: TenantId, account: AccountId, env: Environment, j: &JournalEntry) -> Result<bool /* false = source_key existed */, StorageError>;
pub async fn insert_lot(tx: &mut Tx<'_>, …) -> Result<Uuid, StorageError>; pub async fn open_lots_fifo(tx: &mut Tx<'_>, account: AccountId, mandate: MandateId, instrument: &str) -> Result<Vec<LotView>, StorageError>;
pub async fn apply_lot_matches(tx: &mut Tx<'_>, close_execution_id: &str, m: &[LotMatchFact]) -> Result<(), StorageError>;
pub async fn ledger_cash(tx: &mut Tx<'_>, account: AccountId) -> Result<Decimal, StorageError>;   // calls ensure_opening first, then Σ cash:broker:trade_date
pub async fn ensure_opening(tx: &mut Tx<'_>, tenant: TenantId, account: AccountId) -> Result<(), StorageError>;   // source_key opening:<account_id>, amount = account.opening_cash_usd; idempotent
pub enum PostOutcome { Posted { lot_id: Option<Uuid>, realized: Decimal }, AlreadyPosted }
/// The ONLY ledger entry point B1's T3 calls. Buy: entry_fill + insert_lot + fee. Sell: open_lots_fifo + exit_fill + apply_lot_matches + fee.
/// Idempotent by source_key (exec:<execution_id>, fee:<execution_id>). Runs inside the caller's transaction.
pub async fn post_execution(tx: &mut Tx<'_>, tenant: TenantId, account: AccountId, env: Environment, fact: &ledger::ExecutionFact) -> Result<PostOutcome, StorageError>;
// storage::usage
pub async fn reserve(pool: &PgPool, tenant: TenantId, req: ReserveRequest) -> Result<ReservationDto, StorageError>;   // locks run budget then day budget
pub async fn start_attempt(pool: &PgPool, tenant: TenantId, req: AttemptStart) -> Result<AttemptId, StorageError>;
pub async fn settle_attempt(pool: &PgPool, tenant: TenantId, attempt: AttemptId, s: AttemptSettle) -> Result<SettleDto, StorageError>;
// storage::receipts
pub async fn latest(tx: &mut Tx<'_>, run: RunId) -> Result<Option<serde_json::Value>, StorageError>;
// storage::settlement (T4)
pub async fn settle_receipt(tx: &mut Tx<'_>, tenant: TenantId, run: RunId) -> Result<Option<i32 /* revision */>, StorageError>;
// storage::summary
pub async fn account_summary(tx: &mut Tx<'_>, account: AccountId) -> Result<AccountSummaryDto, StorageError>;
pub async fn equity_history(tx: &mut Tx<'_>, account: AccountId, range: &str) -> Result<EquityHistoryDto, StorageError>;
pub async fn performance(tx: &mut Tx<'_>, account: AccountId) -> Result<PerformanceDto, StorageError>;
pub async fn receipts_list(tx: &mut Tx<'_>, account: AccountId) -> Result<Vec<ReceiptRowDto>, StorageError>;
```
**Behaviour.**
- Seeded opening journal: `settle_receipt` does not create it. Instead `storage::ledger::ensure_opening(tx, account)` is called lazily by `account_summary` and by `insert_journal` for the first journal of an account (source_key `opening:<account_id>`, amount = `account.opening_cash_usd`).
- Settlement:
  - trade receipt when the run's episode is closed;
  - provisional when any of the run's usage attempts is in_flight/pending OR (`variant = full_team` AND the outcome review has not been submitted); final otherwise. Baseline and news_analyst runs have no reviewer, so they finalize at close (otherwise `deskctl replay --variant baseline` and the evaluation lab would wait forever);
  - `llm_direct` = Σ final reported costs (estimated when not reported);
  - `llm_allocated` = shared pool for `full_team` runs only (fixture 0.12, single beneficiary);
  - `other_allocated` = 0.16 per resolved trade decision (policy `allocation-policy@1`);
  - declined and abstained receipts: `receipt_kind` declined/abstained, money fields "0.00" except `llm_total` = the run's spend, posted as research overhead (unallocated_research);
  - `evidence_at_decision` = `market::primary_source_versions_at(fx, decided_at)` (task A function; ignore-mark tests that need it, or compute from `snapshot.manifest` directly).
- Summary: `cash = ensure_opening + Σ cash:broker:trade_date`. `reserved = account.reserved_usd`. `available = account.available_usd` (assert the invariant). `equity = cash + Σ open lots qty × mark close at the run's current bar`. `closed_trades` = runs Closed. `net_trade_contribution` = Σ final receipt `net_contribution`. `partial_fill_unprotected` = any run status Partial fill. Top-bar fields (C-05): `market_session = 'synthetic'` for fixture accounts; `data_age_ms` = age of the newest mark relative to the latest non-terminal run's clock (`bar_time(session_start, bar)`), 0 when no run is active, never wall-clock age for synthetic data; `pending_approvals` = count of `pending_approval` decisions; `connection_health` = `'ok'` unless an open critical break exists (`'degraded'`) or the account writer lease expired more than 60 s ago while non-terminal runs exist (`'disconnected'`). Equity history per `numeric.json#equity_history` (`end = opening + Σ broker_cash_change of closed trades`).
- Performance: `gross_realized`, `broker_fees`, `model_charges` (closed trades only), `other_costs`, `net`, `by_strategy` (label `"<name> v<version>"`, always including Event continuation v3 even with 0 trades, prototype), `unallocated_research`.
- Export: union per OpenAPI `exportRunReceipt`. `traces` from tape events `{minute_et: bar_label_et(bar), actor, event: title, summary: detail, shares: qty, price}`. `profile_revisions` from pins.
- Internal: reserve/attempt/settle/review endpoints. `submitOutcomeReview` stores `research_ticket` and calls `settle_receipt`.

**Tests first.**
1. `ledger`: `accounting.json#fixture_journals` reproduced exactly (postings, lot matches); `fixture_totals`; every allocation case; usage cost 0.0157; proptest: every generated journal is balanced and FIFO realized = proceeds − basis.
2. `project_receipt` on the fixture inputs equals `expected_receipt` for all 14 checker keys, and `python3 check_receipt.py fixture.json out.json` passes (the test writes `out.json` to a tempdir and runs `python3`).
3. Storage: `post_execution` on the four fixture executions reproduces `fixture_journals` and lot matches, and a second call returns `AlreadyPosted`; `ledger_cash` on a fresh seeded account equals 25884.60 with no journal written beforehand; insert_journal is idempotent by source_key; the deferred trigger blocks an unbalanced journal; the usage reserve locks in order and rejects over-budget (409); settle `pending` keeps the reservation and never writes a zero cost.
4. Summary on a seeded DB equals `fresh-install.json#getAccountSummary`. After inserting the fixture journals, summary cash = 25912.00 and performance numbers are 27.80 / 0.40 / 0.84 / 26.40.

**Acceptance.**
```bash
export CARGO_TARGET_DIR=$PWD/target/G
cargo test -p ledger --locked
cargo test -p storage --locked -- ledger usage receipts settlement summary
cargo test -p desk-api --locked --features testkit economics
```
**Out of scope.** Booking orchestration (B1 calls `post_execution`, `ledger_cash`, `settle_receipt`). Account / mandate-allocation cash columns (B1). UI.

---

## Wave 2

### Task I: Integration and acceptance (owner of fixes across product code in Wave 2)

**Goal.** Make the whole system work end to end, remove every `#[ignore = "needs task …"]` / pytest skip, and implement the acceptance suite for spec ch.17 / 19.10.

**Read.** Design doc (all). All Wave 1 final reports (the lead passes them to you). Spec ch. 17, 19.10.

**Owned paths (Wave 2).** `tests/acceptance/**`, `tests/contract/**`, plus **write access to all product paths of tasks A, B1, B2, C, D, E and G** (bug fixes only; keep public signatures). It also owns `crates/storage/src/seed.rs` and `db/migrations/0007+` (additive only, if a schema fix is unavoidable; announce it to P and U).

**Work.**
1. `cargo test --workspace --locked` green (this is the first time the workspace builds and tests together; use `CARGO_TARGET_DIR=target/I`).
2. `tests/acceptance` (Rust integration crate) harness: create DB `desk_it_<uuid>`, run migrations + reference + seed (+ R-1042 start, exactly as `deskctl migrate --seed`) as owner. Every service connects with its app role, never the superuser: start the API (`desk_api::serve` on `127.0.0.1:0`, role `desk_api`), start the worker (role `desk_worker`, `account_worker::run`, instant pace unless stated), spawn the research worker (`uv run research-worker --provider fixture`, role `desk_research`) with env pointing at that API and DB, and issue a session token. Tests:
   - `fresh_install_matches_examples`: wait ≤ 30 s for R-1042 Review ready; compare every `fresh-install.json` key (placeholders ignored).
   - `seeded_approval_full_trade`: approve R-1042 → Closed → final receipt; `python3 fixtures/earnings-session/check_receipt.py fixtures/earnings-session/fixture.json <export>` exits 0; summary cash 25912.00; tape equals `expected_tape` (16 events); activity contains the prototype paper-trace lines.
   - `replay_determinism` (**Gate A**): two fresh DBs, same seed, instant pace, auto authority → identical list of `(event_type, display, payload money/qty fields, occurred_at)` and identical journals (excluding IDs/recorded_at).
   - Spec ch.17 tests 1, 2 (kill the worker process after T2 commit with sim `drop_ack_once`, restart, assert one broker order), 3, 4 (info-time: run frozen at 15:10 reads v1; a run with cutoff ≥ 15:12 reads v2; invalidation event for open exposure), 5, 6 (tighten limit during approval → 409; reconnect an old SSE for another environment → 404), 7, 9 (revoke profile + `DESK_FIXTURE_FAULTS=*=outage` while the position is open → no new decisions, supervisor still exits), 10 (backup/restore covered by P; here: set `egress_enabled=false`, assert T1/T2 refuse until reconcile + `setAccountEgress`).
   - 19.10 drills: E2 conflicting payload → break; withheld confirmation + dispatcher restart keeps the reservation; pause during approval → rejection with zero exposure; SSE disconnect between exits → reconnect shows all four unique fills.
   - Evaluation: both datasets equal `numeric.json#evaluation`.
   - Admission latency: p99 of 200 sequential T1 accepts (fresh decisions) < 100 ms (report the measurement).
3. `tests/contract/openapi_conformance.py`: walk every OpenAPI operation with a recorded response from the acceptance run and validate it against its schema (jsonschema + referencing).

**Acceptance.**
```bash
CARGO_TARGET_DIR=target/I cargo test --workspace --locked          # green, zero ignored tests remaining (grep -R 'ignore = "needs' returns nothing)
CARGO_TARGET_DIR=target/I cargo test -p acceptance --locked -- --test-threads=2
(cd services/research-worker && uv run pytest -q)                 # zero skips for "needs task"
python3 tests/contract/validate_contracts.py && python3 tests/contract/openapi_conformance.py
```

### Task P: Packaging, deskctl and Docker

**Goal.** Spec ch. 15 / 18 deployment: images, Compose, deskctl host commands, backup/restore, doctor, replay, receipt, and the SQLx offline data.

**Read.** Spec ch. 15, 18 (deployment manifest), 19.9 (bootstrap runbook), `docs/requirements/appendix/compose.yaml`. Design doc §11.

**Owned paths (Wave 2).** `deploy/**`, `apps/deskctl/**`, `.sqlx/**`, `Dockerfile.desk`, `Dockerfile.research` (repo root), `.dockerignore`, `scripts/dev-seed.sh`, `scripts/release-lock.sh`.

**Work.**
- `Dockerfile.desk`: multi-stage. Node stage builds `apps/desk-web/dist`. Rust stage (`rust:1-bookworm`, `SQLX_OFFLINE=true`) builds `deskctl --release`. Runtime `debian:bookworm-slim` with ca-certificates, `postgresql-client-16` (for backup), a non-root uid 10001, `ENTRYPOINT ["deskctl"]`, UI at `/usr/share/desk/web`, fixtures at `/usr/share/desk/fixtures`, strategies at `/usr/share/desk/strategies`.
- `Dockerfile.research`: `python:3.13-slim`, uv-installed frozen env, non-root, console script `research-worker` on PATH, `fixtures/` copied to `/usr/share/desk/fixtures` (`DESK_FIXTURES_DIR`), research worker connects with the `db_research` secret and `search_path=research`.
- `deploy/compose.yaml`: derived from the appendix manifest (same service names, anchors, networks `book` internal + `front`, volumes, secrets). Images come from `${DESK_IMAGE}`/`${RESEARCH_IMAGE}`/`${PG_IMAGE}` pinned by digest in `deploy/.env` (generated by `deskctl init` from `deploy/release.lock`). Additions:
  - secret `service_token` mounted into api and research; secret `setup_token` mounted into the migrator only;
  - `DESK_FIXTURES_DIR` and friends;
  - `deploy.resources.limits` (api 1 CPU/512 MB, worker 1 CPU/512 MB, research 1 CPU/1 GB, postgres 1 CPU/1 GB);
  - healthchecks as in the appendix;
  - migrator `deskctl migrate --bootstrap-roles --load-reference --seed` taking `pg_advisory_lock(727274)`;
  - profile `ollama` (`ollama/ollama` image, no default start).
  - A `build` override file `deploy/compose.build.yaml` for local images.
- `deskctl init --mode paper --bind 127.0.0.1`: refuses when `deploy/.env` or `deploy/secrets/` exists; generates random secrets (db_admin, db_api, db_worker, db_research, service_token, setup_token) with 0600 permissions; writes `.env`; prints the one-use setup URL `http://127.0.0.1:8080/setup?token=<setup_token>` (valid 24 h after the first `compose up`). No bearer token is needed on the host.
- `deskctl migrate --seed --setup-token-file /run/secrets/setup_token` (the compose migrator): after migrations and reference data, if the seed tenant does not exist yet, runs `seed::seed_workspace`, `seed::store_setup_token`, then starts R-1042 by calling `storage::research::start_run` directly (owner pool, `pace_mode = seed`, idempotency key `seed-R-1042`, variant full_team, fixture earnings-session). A second `compose up` changes nothing. `scripts/dev-seed.sh` does the same against `desk_dev` and prints the setup URL for `pnpm dev`.
- `deskctl doctor` → `GET /v1/admin/health-report`, prints a table, exits non-zero on any unhealthy item.
- `deskctl replay fixtures/earnings-session --seed 42 [--variant baseline|news_analyst|full_team]` (default `baseline`: Gate A's single deterministic strategy, no Python needed) → creates a dedicated replay mandate (auto_paper) and an instant run, waits for Closed + final receipt, and prints the economic event digest.
- `deskctl receipt --latest --format json` → `exportRunReceipt` of the newest terminal run.
- `deskctl reconcile [--confirm]` → admin reconcile; `--confirm` enables egress.
- `deskctl backup <dir>` (pg_dump custom format of desk + research schemas, evidence/sim-state tarball, manifest with schema version + sha256s) and `deskctl restore <dir>` (new volume/DB, verify checksums, restore, set `egress_enabled=false` on every account and bump `writer_epoch`, then print the instruction to run reconcile --confirm).
- `deploy/release.lock`: base image digests resolved with `docker buildx imagetools inspect` (postgres:16, debian:bookworm-slim, python:3.13-slim, node:25-slim, rust:1-bookworm).
- `cargo sqlx prepare --workspace` → `.sqlx/`.

**Acceptance (fresh clone, nothing running).**
```bash
cargo sqlx prepare --workspace --check
docker buildx build --platform linux/arm64 -f Dockerfile.desk -t desk:local --load .
docker buildx build --platform linux/arm64 -f Dockerfile.research -t desk-research:local --load .
docker buildx build --platform linux/amd64 -f Dockerfile.desk .          # build only (no run): must succeed
./target/release/deskctl init --mode paper --bind 127.0.0.1
docker compose -f deploy/compose.yaml -f deploy/compose.build.yaml config --quiet
docker compose -f deploy/compose.yaml -f deploy/compose.build.yaml up -d --wait
./target/release/deskctl doctor                                        # all healthy
./target/release/deskctl replay fixtures/earnings-session --seed 42 > r1.txt
./target/release/deskctl replay fixtures/earnings-session --seed 42 > r2.txt && diff <(tail -1 r1.txt) <(tail -1 r2.txt)   # identical digest
./target/release/deskctl receipt --latest --format json > actual-receipt.json
python3 fixtures/earnings-session/check_receipt.py fixtures/earnings-session/fixture.json actual-receipt.json            # exit 0
./target/release/deskctl backup /tmp/desk-bk && docker compose -f deploy/compose.yaml down -v
<restore into a fresh stack> && ./target/release/deskctl reconcile --confirm && ./target/release/deskctl doctor
docker compose -f deploy/compose.yaml exec api deskctl health --local
```
Only `127.0.0.1:8080` is published (`docker compose ps` shows no other host ports). Containers run as non-root (`docker compose exec api id -u` prints 10001).

### Task U: UI visual parity

**Goal.** Prove "exact as is". Playwright screenshots and DOM text of the prototype versus the app on a fresh install, then fix any differences in `apps/desk-web/src` (Wave 2 ownership).

**Owned paths (Wave 2).** `apps/desk-web/e2e/**`, `apps/desk-web/playwright.config.ts`, `tests/ui-parity/**`, and fix-only write access to `apps/desk-web/src/**`.

**Work.**
- Playwright config with two projects, `prototype` (baseURL `file://…/docs/requirements/Vector-Trading-Desk.html`, localStorage cleared, `Date` fixed to `2026-11-20T15:10:00Z` with `page.clock.install`) and `app` (baseURL `http://127.0.0.1:8080` against a fresh stack seeded by P's scripts, or `pnpm preview` against an API from `tests/acceptance` helpers; wait for R-1042 Review ready). Viewports: 1440×900, 1024×768, 390×844.
- For every route in `names` (14) plus `#room` with the review dialog open, the candidate dialog (KITE), the mandate dialog, the search dialog, the mode dialog and the More sheet: save prototype screenshots as baselines (`--update-snapshots` in the prototype project) and compare in the app project with `toHaveScreenshot({ maxDiffPixelRatio: 0.002, animations: 'disabled' })`. Mask the regions changed by F.6 copy replacements and the additive disclosures inside dialogs (candidate "Score inputs and alternatives", mandate "Advanced risk controls"). No mask is allowed on the screens themselves: on a healthy fresh install no additive banner or card renders (C-05/C-16 visibility rules), so any screen diff is a defect. The app project signs in by opening `/setup?token=<deploy/secrets/setup_token>` before the first route.
- Flow parity: on both, approve the seeded proposal and record screenshots at bars 11, 12, 13, 20 and 23 (prototype timer vs server clock; use speed 4× on both). Compare the tape panel and inspector screenshots plus the receipt dialog.
- DOM text parity per route (`#main` innerText) with the F.6 replacement map applied.
- Accessibility: `@axe-core/playwright` is NOT installed. Instead assert focus visibility, the dialog focus trap, the skip link, `aria-current` and 200 % zoom (`page.setViewportSize` + CSS zoom) without horizontal scroll on Desk.

**Acceptance.**
```bash
cd apps/desk-web && pnpm exec playwright test --project=prototype --update-snapshots && pnpm exec playwright test --project=app
# 0 failures; report lists each screen with its diff ratio
```

---

## Appendix: spec-to-task checklist for reviewers
Use the traceability table in design doc §14. Every row marked with a task ID must be demonstrably covered by a test in that task before the task reports done.
