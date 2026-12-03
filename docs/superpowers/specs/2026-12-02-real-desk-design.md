# Real desk: no demo data, crew-found candidates, guidance on screen (design, 2026-12-02)

Status: designed by Fable (2026-12-02); built by parallel Sonnet agents (packages P0, A-I, L) and reviewed by Fable; merged in f811fd9 and 92aff8d. Base: branch `ennead-v8-baseline`, HEAD `2a015ba`, migrations up to `0034`.
Builds on `2026-12-01-market-calibration-design.md` (calibration, package I scan) and `plans/2026-12-01-live-readiness-plan.md`.

## 1. One-screen summary

- **Problem.** A paper or live install is seeded with the fixture workspace: synthetic `SYN:KITE`, run R-1042, 72 marks and 5 evidence items. "Start run" defaults to a fixture run, and with `DESK_ALPACA_SYMBOL_MAP` a fixture order becomes a real paper fill (TBIL). Nothing on screen separates recorded from real, the owner types the symbol list, every Market pair fails calibration on SPY, and the scan is off and not wired into Compose. The owner sees a demo and no real candidate.
- **Real workspace.** A workspace is `demo` or `real` (one column on `desk.tenant`, default `demo`). A `real` workspace is created by `deskctl migrate --workspace real`: owner, accounts, connections, model profiles, strategy manifests. No fixture evidence, marks or run. The server refuses fixture runs on it. Tests, replay, `VITE_MOCK` and parity keep using `demo` and change nothing.
- **Discovery.** Once per session day the account worker builds a watchlist itself: sources (a fixed liquid base list, Alpaca most-actives, owner pins, optional agent proposals) pass a deterministic Rust filter (price, liquidity, spread, tradability), the survivors are calibrated across the Market strategies with the existing calibration job, and are ranked by calibrated score. The existing per-bar scan then watches the pairs that showed an edge. The owner no longer types symbols; pins and excludes stay.
- **Guidance.** One read, `GET /v1/accounts/{id}/desk-status`, returns codes and counts (market open or closed, feed health, scanned N, calibrated X, Y showed an edge, watching, why no trade, proposal, order, stop, closed, receipt). The Desk shows them in elements Ennead v10 already has. The browser computes nothing.
- **Autonomous live.** Per the owner decision relayed by the orchestrator on 2026-12-02 (O-1 = yes, section 9), the scan may start live runs. Compose passes `DESK_MARKET_SCAN`. Every existing live gate still decides each order and fails closed. No gate is removed or loosened by this design.
- **Honest expectation.** After this is built the most likely daily screen is "Scanned N, calibrated X, none showed an edge. No trade." That is the calibration bar doing its job. The design never lowers the bar to produce candidates, and the UI never claims profit.

## 2. What the owner gets, and what it does not promise

Gets:

- A paper or live desk that shows only venue data and the desk's own records. An empty desk says what the crew is doing and what it waits for.
- A ranked candidate list the crew built, each with the reason it is eligible or skipped.
- The whole trade on screen: identify, enter, monitor (stop, trail, scale-out, targets, time stop), exit, receipt.

Does not promise:

- **A trade.** With today's untuned strategy defaults every pair on SPY failed selection. More symbols give more chances and a larger Bonferroni family, which raises the bar for each. Days or weeks without a trade are possible.
- **Profit.** Section 2 of the calibration design applies unchanged.
- **Tested venue paths.** The Alpaca screener, snapshot and asset endpoints in section 5.2 are written from memory of Alpaca's public documentation. I could not query them. They have never been exercised by this codebase. Alpaca live has never been exercised against the real service. Live Target 2 has never run against real Alpaca.
- **A base list free of bias.** A fixed list of large liquid names is chosen by size, not by recent return, but it is still a choice. Most-actives adds names that are active today, which is a selection effect. Calibrations record `universe_size` and the family size as they do today.

## 3. Real workspace mode

### 3.1 What the seed is today (three separate things)

| Step | Flag | Code | Writes |
|---|---|---|---|
| Reference | `--load-reference` | `storage::reference::load` | strategy versions, **fixture evidence items, fixture marks** |
| Workspace | `--seed` | `storage::seed::seed_workspace` | tenant, owner, accounts, three connections, six "fixture" model providers, prompts, profiles, mandate "Event-driven equities" (`event-continuation@3`, `allowed_symbols` KITE/ORLN/VLTA/MRDN), display sequence at 1042 |
| Demo run | `--seed` | `deskctl::migrate::seed_demo` | run R-1042 (fixture, seed 42) |

`--setup-token-file` requires `--seed`. `seed_workspace` is called by `storage::testkit`, `crates/storage/tests/shared.rs` and `tests/acceptance/tests/common/mod.rs`; its signature and output stay as they are.

### 3.2 The rule

`desk.tenant.workspace_kind text NOT NULL DEFAULT 'demo' CHECK (workspace_kind IN ('demo','real'))` (migration 0035). The default keeps every existing database, test and mock a demo workspace.

A `real` workspace:

1. **Created by** `deskctl migrate --bootstrap-roles --workspace real --setup-token-file F`. It runs `reference::load_strategies` (new: strategy versions only) and `seed::bootstrap_real` (new). `bootstrap_real` uses the same ids as the seed (the installation is single-tenant and `deskctl` resolves the seed tenant) and writes: tenant with `workspace_kind = 'real'`, owner, accounts, connections, providers, prompts, profiles, the setup token, display sequence at 1, and one paper mandate "Crew shortlist" in `review` authority, pinned to the Market manifest versions, with `allowed_symbols = []` and `follow_discovery = true` (section 5.6). No run.
2. **Refuses fixture runs on the server.** `storage::research::start_run` returns 409 `CONFLICT` "This workspace trades real market data only. Recorded sessions are not available." when the tenant is `real`. This covers `POST /v1/mandates/{id}/runs` without `run_source` (today's default is fixture), `deskctl replay` and the autonomous team's fixture dispatch. Hiding the option in the UI is not the control.
3. **Has no fixture facts to show.** No evidence, marks or fixture run exist, so no screen can read one. `summary.session_label` and `market_session` come from the venue calendar (`market_session`), never "Synthetic market session".
4. **Never flips silently, and never stops the stack.** `api` and `account-worker` wait for `migrate` to complete, and the worker supervises open positions, so a kind mismatch must not fail the migration. `--workspace real` on a database whose tenant is `demo` applies migrations, changes no data, prints a loud warning ("This database holds the demo workspace. It stays demo. Start a fresh database to move to real data.") and exits 0. The Desk then shows a `.notice` saying the same (row 19). `--workspace demo` on a `real` tenant likewise changes nothing and warns. `--workspace demo` is exactly today's `--load-reference --seed`; those two flags keep working.

Compose: `deploy/compose.yaml` (simulator only) keeps `demo`, because a simulator install has no real data source and is a demo by nature. `compose.paper-broker.yaml` and `compose.live.yaml` override the `migrate` command with `--workspace ${DESK_WORKSPACE:-real}`.

`DESK_ALPACA_SYMBOL_MAP` stays for demo installs and tests. On a real workspace it has nothing to map, because no fixture run can start.

### 3.3 The owner's existing stack (owner decision D1)

The running Compose database is a demo workspace with real TBIL paper fills booked in an append-only ledger. Rows cannot be deleted and the fills are part of equity.

- **Default (recommended): fresh database.** `deskctl backup`, then a new database volume, then `migrate --workspace real`. Alpaca paper keeps its own history; the desk starts from the broker's current cash through the existing reconcile and baseline path. The owner signs in again with a new setup link.
- **Alternative: keep and label.** `deskctl workspace make-real` flips the kind. Old fixture runs stay readable, each shown with the pill "Recorded session" (`Run.run_source`, already in the contract). The TBIL fills stay in equity and in receipts. New fixture runs are refused. This is not "only real data", so it is not the default.

### 3.4 What stays demo-only

Fixtures, `fixtures/**`, the seed, R-1042, `deskctl replay`, seed-42 digests, `VITE_MOCK`, parity tests, the Evaluation lab's recorded sessions. The lab stays on a real workspace: it is a backtest tool and already says "research fixture". The model providers stay too; they are named "fixture" and the Room already prints "No model call: the research worker runs the fixture model provider" for a Market run (owner decision D4).

### 3.5 What an empty real desk shows

Section 6. In short: the account strip with real zeros from the broker baseline, the status card with the current stage and what happens next, the nine roles idle, an empty candidate list that says when the first scan runs, and no chart, news or receipt that the desk did not record.

## 4. The crew's pipeline

```
sources ──> filter ──> calibrate ──> rank ──> watch ──> run ──> order ──> supervise ──> book ──> receipt
(worker)    (Rust,      (existing     (Rust)   (existing  (existing, unchanged from here on)
             pure)       job)                   scan)
```

| Stage | Who | Deterministic | Model text can change it |
|---|---|---|---|
| Sources | account worker; research worker may add proposals | yes, given the venue's answers | adds input symbols only |
| Filter | `market::discovery::select` | yes | no |
| Calibrate | `calibration` crate through `account_worker::calibrate::run` | yes (seed) | no |
| Rank | `market::discovery::rank` | yes | no |
| Watch and start | `account_worker::market_scan` | yes | no |
| Decide, size, gate, execute, supervise, book | existing Rust | yes | no |

"A model's text never advances a trade" holds: an agent proposal is a symbol that enters the filter like any other source. It cannot skip the filter, the calibration, the ranking or any gate.

## 5. Candidate discovery

### 5.1 Cadence and limits

- **Daily, before the open.** On every tick of the ingest loop, whether or not the poll stored anything, the worker checks whether the connection has a discovery scan for the current session date. If not, and the venue clock says a session opens today or is open, it runs one. One scan per connection per session date; a restart resumes by running it again (all writes are idempotent on `(connection, session_date)`).
- **Not intraday.** The watchlist does not change during a session. Chasing intraday movers selects on the outcome and breaks the comparison between calibrated and realized trades. Intraday work is the existing per-bar scan over the fixed list.
- **Recalibration.** A watchlist symbol is recalibrated when it has no calibration valid for at least one more day. Calibrations keep `valid_days = 7`.
- **Caps (policy, section 5.4).** `max_watch` 20 (hard ceiling 50), `max_new_per_day` 5 symbols that need a first backfill, screener `top` 50. The universe ceiling of 100 symbols per connection (`market::universe::MAX_UNIVERSE`) still applies to pins plus discovery.
- **API budget.** A first backfill is about 35,000 one-minute bars per symbol (90 sessions), four pages. Five new symbols a day is about 20 bar calls plus one screener, one assets and one snapshots call. The existing throttle (`alpaca_data::throttle_ms`) applies. Twenty symbols steady state is about 700,000 `calibration_bar` rows.
- **Not behind the bar hook.** Today `market_scan::after_poll` is called only when a poll stored a new bar (`ingest.rs`, `report.bars > 0`), and `poll_once` returns early on an empty universe. A fresh real install has an empty universe, so discovery hooked there would never run. It gets its own call at the top of the loop.
- **Runs off the ingest loop.** The scan is spawned as its own task with a per-connection advisory try-lock, so polling and exits are never delayed by a backfill.

### 5.2 Sources

| Source | Origin tag | Call | Notes |
|---|---|---|---|
| Base list | `base` | none | `market::discovery::BASE_UNIVERSE`, about 45 large liquid US stocks and ETFs, a Rust constant. Changing it is a code change. |
| Most actives | `screener` | `GET {data}/v1beta1/screener/stocks/most-actives?by=volume&top=50` | **Unverified path and cap.** |
| Owner pins | `pin` | none | From the discovery policy. A pin still passes tradability, and still needs a calibration to trade. |
| Agent proposals | `agent` | `POST /internal/v1/discovery/proposals` | Optional (package G). At most 10 symbols per session date, regex-checked. |
| Facts for the filter | | `GET {data}/v2/stocks/snapshots?symbols=…&feed=…`, `GET {trading}/v2/assets?status=active&asset_class=us_equity` | **Unverified shapes.** Last price, previous day's volume and close, latest quote; tradable, status, exchange. |

P0 (2026-12-02): none of these paths, `top` caps or response shapes was confirmed against Alpaca's documentation; the lead is asked to confirm them before package B starts. Until then they stay as written above and B's tests use recorded JSON shaped from the documentation the lead confirms.

Top movers are not a source: a list ranked by today's return is the selection bias section 2 warns about.

All venue calls are GET, use the data key the ingest already holds, go through `crates/brokers` (new `alpaca_screener.rs`, the only code that talks to the venue) and its host policy. The worker depends on a trait, tests use recorded JSON on `127.0.0.1:0`. A source that fails (404, 403 "subscription does not cover", timeout) is recorded in `source_status` and the scan continues with the others. With every venue source down the scan still runs on base list plus pins using stored bars and quotes, and says so.

### 5.3 Filter and rank (pure, `crates/market/src/discovery.rs`)

Frozen in P0; TDD with `contracts/test-vectors/discovery.json`.

```rust
pub struct DiscoveryPolicy {            // all money and ratios are Decimal
    pub enabled: bool,
    pub min_price: Decimal,             // default 5.00
    pub min_dollar_volume: Decimal,     // previous session, on the connection's feed; default 2000000.00 (IEX), see note
    pub max_spread_bp: Decimal,         // default 10
    pub max_watch: u32,                 // default 20, ceiling 50
    pub max_new_per_day: u32,           // default 5
    pub use_screener: bool,             // default true
    pub pins: Vec<String>,
    pub excludes: Vec<String>,
}
pub struct SymbolFacts {
    pub symbol: String, pub name: Option<String>, pub origins: BTreeSet<Origin>,
    pub tradable: Option<bool>, pub listed: Option<bool>,       // None = unknown
    pub last_price: Option<Decimal>, pub prev_dollar_volume: Option<Decimal>,
    pub spread_bp: Option<Decimal>, pub has_history: bool,      // enough calibration_bar rows already
}
pub enum Skip { ExcludedByOwner, NotTradable, NoData, PriceBelowMin, Illiquid, SpreadWide, OverCap, NewSymbolCap }
pub struct Selected { pub watch: Vec<SymbolFacts>, pub skipped: Vec<(SymbolFacts, Skip)> }
pub fn select(policy: &DiscoveryPolicy, facts: Vec<SymbolFacts>) -> Selected;

pub struct PairResult { pub symbol: String, pub strategy_version_id: String, pub calibration_id: String,   // uuid text; `market` has no uuid dependency
    pub model_support: bool, pub support_reasons: Vec<String>, pub score_bp: Option<Decimal>,
    pub ev_net: Option<Decimal>, pub es95: Option<Decimal>, pub lower_bound: Option<Decimal> }
pub enum CandidateState { Eligible, Skipped }
pub struct Ranked { pub symbol: String, pub rank: u32, pub state: CandidateState,
    pub reason_code: Option<String>, pub best: Option<PairResult> }
pub fn rank(watch: &[SymbolFacts], pairs: &[PairResult]) -> Vec<Ranked>;
```

Rules:

- Fail closed: an unknown fact is a skip (`NoData`), never a pass. `tradable == Some(false)` or `listed == Some(false)` is `NotTradable`.
- Checks in the order of the enum; the first that fails is the reason.
- Survivors are ordered by `prev_dollar_volume` descending, symbol ascending. Pins come first in symbol order. The first `max_watch` are the watchlist; the rest are `OverCap`. Among those, symbols without history beyond `max_new_per_day` are `NewSymbolCap` and are picked up on later days.
- `rank`: a symbol's best pair is the `model_support` pair with the highest `score_bp` (ties: strategy version id ascending). Symbols with one are `Eligible`, ordered by score descending, symbol ascending. The rest are `Skipped` with the first support reason of their best-scoring pair (`selection_failed`, `LOWER_BOUND_NOT_POSITIVE`, …) or `NOT_CALIBRATED`.
- No floats. No clock. No IO.

P0 check of `min_dollar_volume` (2026-12-02): the read-only `desk-postgres` role had no grant on schema `desk` (reconnect needed after `make dev-db`), and a read-only `SELECT` on `desk_dev` found no `calibration_bar` and no `market_observation` bar rows for AAPL, MSFT or SPY. The default stays `2000000.00` and is **unchecked**.

Note on `min_dollar_volume`: the default feed is IEX, a small share of consolidated volume, so the default is an IEX-scale number. P0 checks it against the stored AAPL, MSFT and SPY bars and adjusts the default before freezing; the policy carries the value, so a SIP install sets its own.

### 5.4 Calibration of the watchlist

The worker calls the existing `account_worker::calibrate::run` once per scan with the watchlist symbols that need a calibration and every Market strategy version that a following mandate pins. One call means one job, so the selection window, the family size (`calibration::run::family_size`: this job's selection-passed pairs plus prior lineages) and the Bonferroni level are computed over the whole batch, as the method requires. Nothing in `crates/calibration` changes. No threshold changes.

A paper mandate may use a draft calibration (unchanged). A live mandate needs a person's typed approval of each calibration at its digest and the paper record (unchanged). Discovery never approves anything.

### 5.5 Storage (migration `0035_real_desk.sql`)

RLS on every table through `desk.current_tenant()`, grants per role, as `/new-migration` prescribes.

```sql
ALTER TABLE desk.tenant ADD COLUMN workspace_kind text NOT NULL DEFAULT 'demo'
    CHECK (workspace_kind IN ('demo','real'));

-- Who put a symbol in the universe. Owner rows are today's rows.
ALTER TABLE desk.market_universe ADD COLUMN origin text NOT NULL DEFAULT 'owner'
    CHECK (origin IN ('owner','discovery'));
GRANT INSERT, DELETE ON desk.market_universe TO desk_worker;   -- today: desk_api only
-- P0: no UPDATE for the worker; RESTRICTIVE policies confine its INSERT and DELETE to origin = 'discovery'.

-- One row per connection. Mutable settings, changed by a person through the API.
CREATE TABLE desk.discovery_policy (
    tenant_id uuid NOT NULL, connection_id uuid NOT NULL,
    policy jsonb NOT NULL,                       -- DiscoveryPolicy
    revision integer NOT NULL DEFAULT 1 CHECK (revision >= 1),
    updated_by uuid, updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, connection_id),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection);
-- desk_api: SELECT, INSERT, UPDATE. desk_worker: SELECT.

-- Progress of the running scan. Diagnostics only; never read by a decision.
CREATE TABLE desk.discovery_state (
    tenant_id uuid NOT NULL, connection_id uuid NOT NULL,
    session_date date,
    phase text NOT NULL CHECK (phase IN ('idle','sources','filter','backfill','calibrate','rank','done','failed')),
    total integer NOT NULL DEFAULT 0, done integer NOT NULL DEFAULT 0,
    phase_started_at timestamptz NOT NULL, last_error text CHECK (last_error IS NULL OR length(last_error) <= 500),
    scan_mode text NOT NULL DEFAULT 'off' CHECK (scan_mode IN ('off','paper','paper+live')),   -- this worker's own settings,
    live_mode text NOT NULL DEFAULT 'off' CHECK (live_mode IN ('off','exits_only','enabled')), -- written each tick
    seen_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, connection_id),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection);
-- desk_worker: SELECT, INSERT, UPDATE. desk_api: SELECT.

-- One row per finished scan. Append-only.
CREATE TABLE desk.discovery_scan (
    tenant_id uuid NOT NULL, scan_id uuid NOT NULL DEFAULT gen_random_uuid(),
    connection_id uuid NOT NULL, session_date date NOT NULL,
    policy_revision integer NOT NULL, policy jsonb NOT NULL,
    source_status jsonb NOT NULL,                -- {"base":"ok","screener":"ok|unavailable|off","agent":"ok|none"}
    considered integer NOT NULL, passed_filter integer NOT NULL,
    calibrated integer NOT NULL, with_edge integer NOT NULL,
    digest text NOT NULL CHECK (digest LIKE 'sha256:%'),   -- canonical digest of policy, facts and ranked list
    finished_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, scan_id),
    UNIQUE (tenant_id, connection_id, session_date),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection);

-- The ranked list of a scan, eligible and skipped. Append-only.
CREATE TABLE desk.discovery_candidate (
    tenant_id uuid NOT NULL, scan_id uuid NOT NULL,
    symbol text NOT NULL CHECK (symbol ~ '^[A-Z]{1,5}([.][A-Z]{1,2})?$'),
    name text, origins text[] NOT NULL,
    rank integer NOT NULL CHECK (rank >= 1),
    state text NOT NULL CHECK (state IN ('eligible','skipped')),
    reason_code text,
    last_price numeric(24,8), prev_dollar_volume numeric(24,2), spread_bp numeric(12,4),
    calibration_id uuid, strategy_version_id text REFERENCES desk.strategy_version,
    score_bp numeric(12,4), ev_net numeric(24,2), es95 numeric(24,2), lower_bound numeric(24,2),
    valid_until timestamptz,
    PRIMARY KEY (tenant_id, scan_id, symbol),
    FOREIGN KEY (tenant_id, scan_id) REFERENCES desk.discovery_scan);
-- scan, candidate: desk_worker SELECT, INSERT. desk_api SELECT. Added to the append-only guard of 0028.

-- Agent proposals (optional source). Append-only.
CREATE TABLE desk.discovery_proposal (
    tenant_id uuid NOT NULL, connection_id uuid NOT NULL, session_date date NOT NULL,
    symbol text NOT NULL CHECK (symbol ~ '^[A-Z]{1,5}([.][A-Z]{1,2})?$'),
    reason_code text NOT NULL CHECK (reason_code IN ('news','sector','earnings','other')),
    proposed_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, connection_id, session_date, symbol));
-- desk_api: SELECT, INSERT (the internal route). desk_worker: SELECT.

-- Whether a mandate trades the shortlist. Kept outside mandate_version.policy on purpose:
-- MandatePolicy is deny_unknown_fields and digested, and a new field would change every policy digest.
CREATE TABLE desk.mandate_discovery (
    tenant_id uuid NOT NULL, mandate_id uuid NOT NULL,
    follow_discovery boolean NOT NULL DEFAULT false,
    updated_by uuid, updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, mandate_id));
-- desk_api: SELECT, INSERT, UPDATE. desk_worker: SELECT.
```

A scan is a second "one scan per session date" row only by a new date; a failed scan writes `discovery_state.phase = 'failed'` and no scan row, and is retried on the next poll after five minutes.

### 5.6 The three allowlists, and how discovery reaches each

A Market run on a symbol needs all three today, and still does:

| Allowlist | Today | With discovery |
|---|---|---|
| Connection universe (`market_universe`) | owner types it | owner rows are pins (unchanged path, `origin = 'owner'`); on a **paper** connection the worker upserts `origin = 'discovery'` rows for the watchlist (on a **live** connection only symbols with a person-approved calibration, D2 = yes, 5.7) and deletes discovery rows that left it and hold no open position or working order (P0: the worker has INSERT and DELETE on its own `origin = 'discovery'` rows only, never UPDATE). `set_universe` (owner PUT) only touches `origin = 'owner'` rows. |
| Mandate (`policy.allowed_symbols`) | owner types it | unchanged list, plus: when `mandate_discovery.follow_discovery` is true, the symbols that are `eligible` in the connection's newest scan. One function decides: `storage::discovery::mandate_symbols(tx, mandate, now)`. `market_runs::evaluate` (line 349 today) and `market_scan::plan` both call it. |
| Usable calibration | operator runs `deskctl calibrate` | the discovery scan runs the same job. Usability rules unchanged. |

Excludes win everywhere: an excluded symbol is never in the watchlist, and `mandate_symbols` removes it even if `allowed_symbols` names it.

### 5.7 Live: nothing widens without a person

- The **discovery policy of a live connection is a term of live access**. Saving it calls the existing `live_access::relock_for_connection(.., "discovery")`. Toggling `follow_discovery` on a live mandate re-locks through the mandate's connection. Pins on a live connection re-lock as today.
- **Superseded by D2 = yes (see the P0 lines below); kept for the record. Was: discovery never changes a live universe.** On a live connection the worker runs the scan, stores the ranked list and shows it, and writes nothing to `market_universe`. `sync_discovery_universe` refuses a live connection in storage, whatever the caller passes. A person adopts a symbol for live through the existing universe PUT ("Always include"), which re-locks live as today. The Opportunities list on the live book marks each candidate "in your live symbols" or "not in your live symbols" and links to Broker connections.
- **D2 (the owner said yes on 2026-12-02):** let the worker add to the live universe, without re-locking, a symbol that has a person-approved, unexpired, unsuspended calibration, while the discovery policy is unchanged. The argument for it: such a calibration was approved by a person at its digest for that symbol and strategy, so no symbol could become live-tradable that a person did not name. The argument against: it is a worker write to a live allowlist, which the brief says must not widen silently. O-1 covers who may start a run, not this.
- What the code says today (read, not assumed): approval is per calibration id and requires that calibration's own closed paper trades (`calibration::approve` reads `calibration_monitor::paper_record(tx, id)`, minimum `min_paper_trades`), and `desk.calibration` rows carry a `connection_id`. So an approved calibration is one that paper runs used. P0 must trace whether a run on the live connection can load a calibration row recorded for the paper connection (`calibration.rs` loader near line 434-490, `scoring.rs`). If it cannot, no live Market entry is possible today regardless of this design: report `BLOCKER:`.
- **P0 finding (read 2026-12-02, not a blocker).** A run on the live connection can load a calibration recorded for the paper connection. `calibration::load_for_run` selects `SELECT_JOINED … AND c.symbol = $1 AND c.strategy_version_id = $2` under `c.tenant_id = desk.current_tenant()`: `connection_id` is stored but never filtered, so the candidates are every calibration of the tenant for that symbol and version, and `pick_usable(.., Environment::Live, ..)` keeps only an `approved` one. `check_pinned` at T1 re-loads by `calibration_id` alone, and its lineage query (`symbol`, `strategy_version_id`) and the `superseded` subquery are tenant-wide too. `calibration_monitor::paper_record` reads the calibration's paper trades by id (`environment == Paper`). So a calibration recorded and paper-traded on the paper connection, then approved by a person, is usable by a live run of the same tenant. Consequence for D2: "has a person-approved calibration" is the same tenant-wide `pick_usable` test, so C1's live universe rule calls it rather than filtering by connection.
- **D2 (owner: yes, 2026-12-02), as frozen in P0.** `storage::discovery::sync_discovery_universe` may add a symbol to a live connection's universe without a re-lock only when that symbol has a person-approved, usable calibration for an approved strategy version and the live policy and limits are unchanged; it refuses any other live addition. Removing a discovery row never re-locks. The bullets above that describe D2 as "not built" are superseded by this line.
- A position keeps its stop and its exits whatever happens to any list; exits never read the universe, the shortlist or the scan flag.
- Paper: the worker adds the whole watchlist. Paper trades of a draft calibration are how a pair earns the record that a person later approves for live.

## 6. Guidance on screen

### 6.1 One read, codes not sentences

`GET /v1/accounts/{accountId}/desk-status` (new, `platform` area). Computed on read from existing tables plus section 5.5; nothing stored. Polled by the store every 5 s while the Desk or Agent Room is mounted, with the store's existing freshness gate. No new SSE event.

```yaml
DeskStatus:
  required: [workspace_kind, stage, market, feed, discovery, watching, lifecycle, autonomy, as_of]
  properties:
    workspace_kind: { enum: [demo, real] }
    stage: { enum: [SETUP_NEEDED, FEED_DOWN, MARKET_CLOSED, SCAN_PENDING, SCANNING, CALIBRATING, NO_EDGE,
                    WATCHING, RESEARCHING, PROPOSAL_READY, ORDER_SENT, IN_POSITION, CLOSED, PAUSED, LIMIT_REACHED] }
    stage_reason: { type: [string, 'null'] }       # a reason code: NO_DATA_CONNECTION, INGEST_OFF, NO_FOLLOWING_MANDATE,
                                                   # DAILY_LOSS_LATCHED, ACCOUNT_PAUSED, LIVE_DISABLED, EXITS_ONLY, NO_MODEL_SUPPORT, ...
    market: { session: [open, closed], opens_at, closes_at, session_date }          # venue calendar, Timestamps or null
    feed:   { state: [ok, stale, down, off], age_ms, kinds: [{kind, last_success_at, consecutive_failures}] }
    discovery: { enabled, phase, total, done, session_date, last_scan_at,
                 considered, passed_filter, calibrated, with_edge, source_status, next_scan_at }
    watching: [{ symbol, strategy_version_id, strategy_name, score_bp, valid_until }]   # eligible and followed, max 20
    lifecycle:                                       # the newest run of the account today, or null
      { run_id, display_id, symbol, status, step: [research, decide, enter, manage, exit, receipt],
        quantity, entry_price, stop_price, stop_state: [none, working, moved, lost], target_prices, realized_net, reason_code, reason }
    autonomy: { authority, scan_mode: [off, paper, paper+live], live_mode: [off, exits_only, enabled],
                live_sessions_traded, live_sessions_recommended: 3 }
    as_of: Timestamp
```

All money and prices are Decimal strings from the server (`realized_net` 2 dp half-even, taken from the receipt). `stage` is chosen by the server in a fixed priority: `PAUSED`, `LIMIT_REACHED`, a non-terminal run's stage (`IN_POSITION`, `ORDER_SENT`, `PROPOSAL_READY`, `RESEARCHING`), `SETUP_NEEDED`, `SCANNING`, `CALIBRATING`, `FEED_DOWN` (only while a session is open), `MARKET_CLOSED`, `SCAN_PENDING`, `WATCHING`, `NO_EDGE`, `CLOSED`. The scan runs before the open, so `SCANNING` and `CALIBRATING` outrank `MARKET_CLOSED`; the market state always has its own pill. `WATCHING` is returned only when a mandate that follows the list can have a run started for it by the scan in this process's modes; otherwise the stage is `WATCHING` with `stage_reason = MANUAL_START` ("the crew found candidates; start a run from the list"), so the screen never says the crew is waiting for an entry it cannot take. The mapping from code to sentence lives in `apps/desk-web/src/copy.ts` only.

P0 mapping of a discovery item to `Candidate` (required: `instrument_id, sym, name, strategy, strategy_version, v, score, edge, tail, state, why, candidate_rank, pairs`; `CandidateDialog.tsx` reads `c.edge, c.pairs, c.score, c.state, c.strategy, c.strategy_version, c.tail, c.v, c.valid_until, c.why`, and per pair `p.note, p.score, p.strategy_version`):

| Field | From |
|---|---|
| `instrument_id`, `sym` | `discovery_candidate.symbol` (a venue symbol, no `SYN:`) |
| `name` | `discovery_candidate.name` (venue asset name), else the symbol |
| `strategy`, `strategy_version`, `v` | the best pair's `strategy_version_id`, its display name from `desk.strategy_version`, and the number after `@`; a symbol with no calibrated pair uses the first Market version the following mandate pins |
| `score`, `edge`, `tail`, `ev_net` | `score_bp`, `lower_bound`, `es95`, `ev_net` as Decimal strings (null when not calibrated) |
| `state` | `Eligible` / `Skipped` from `state` |
| `why` | server sentence from `reason_code` and the calibration label |
| `rejection_code`, `reason_code` | `reason_code` (null when eligible) |
| `candidate_rank` | `rank` |
| `valid_until` | the calibration's `valid_until` as a workspace-time label, else null |
| `pairs` | every calibrated pair of the symbol in this scan from `desk.calibration` (`strategy_version`, `strategy`, `score`, `state`, `rejection_code`, `edge`, `tail`, `note` = first support reason sentence); `[]` when none |

`GET /v1/accounts/{accountId}/opportunities/latest` keeps its `Opportunities` shape. On a real workspace, and on a demo workspace with no scored run, it is built from the newest discovery scan: `items` from `discovery_candidate` (eligible first, then skipped), `last_evaluation_at = finished_at`, `next_trigger` a code-free server sentence as today. Two optional fields are added: `source: run | discovery` and per item `reason_code`. `run_id` and `display_id` are already nullable in the contract. A discovery item fills every field the `Candidate` schema requires, including what the Inspect dialog reads: `pairs` (every calibrated pair of the symbol in this scan, from `desk.calibration`), `why` (a server sentence built from the reason code and the calibration label), `strategy`, `v`, `strategy_version`, `name` (the venue's asset name).

### 6.2 Where each item shows

No new CSS. `ennead10.css` is not edited. Every row reuses a v10 element. The parity suite runs the mock (a demo workspace with a run), where none of these states occur, so the reference cells do not change; each new state still gets a `behaviour` row in `apps/desk-web/e2e/deviations.ts` so it is recorded and tested.

| # | What the owner reads | Screen | v10 element reused | Data | Deviation row |
|---|---|---|---|---|---|
| 1 | Market open or closed, with the next open | Desk status card | `section.card.clear` > `.actions` > `span.pill.mint` + `span.dot.live` ("Market open") or plain `span.pill` ("Market closed · opens 09:30 ET") | `market` | `desk-status-card` |
| 2 | Authority | same | first `.pill` (`.vio` when automatic), copy unchanged from `AutoPanel` | `autonomy.authority` | none (existing) |
| 3 | The stage sentence: "Scanning 45 stocks", "Calibrating 7 of 20", "Scanned 45, calibrated 20, 2 showed an edge", "Watching AAPL and MSFT for an entry", "No trade today: none of 20 showed an edge" | same | `h2` of `.card.clear`, detail in `p.muted` | `stage`, `discovery`, `watching` | `desk-status-card` |
| 4 | Pipeline position | same | `.asteps` > `span.astep(.done|.cur)`: Scan, Calibrate, Watch, Enter, Manage, Exit, Receipt | `stage`, `lifecycle.step` | `desk-status-card` |
| 5 | Today's scan in four numbers | same | `.eyebrow` "Today's scan · the crew chose these, you set the rules" + `.quad.quad4` (Scanned, Passed filters, Calibrated, Showed an edge) | `discovery` counts | `desk-status-card` |
| 6 | What to do next | same | `.actions` > `Btn`/`LinkTo`: "See the candidates" (opportunities), "Edit limits", "Open Broker connections" when `SETUP_NEEDED` | `stage_reason` | `desk-status-card` |
| 7 | Feed down or stale; screener unavailable; scan failed | every screen | `.notice` through the existing `useBanners` (abnormal states only) | `feed`, `discovery.source_status`, `phase = failed` | `status-banners-discovery` |
| 8 | Watched symbols | Desk, "What the crew is watching" | "Next triggers" `Row`s (`Watch.tsx`), already fed by `candidates` | `opportunities/latest` | none (same DOM) |
| 9 | Ranked candidates with score, net edge, tail loss, state, reason | Desk "Opportunity radar"; Opportunities | `.opps` > `.opp` (`OppRows`); state in `Pill`; skip reason in the existing `.o-valid.dim` cell; filter tabs All, Eligible, Skipped | `opportunities/latest` | `opps-skip-reason` (the cell shows a reason for a skipped row) |
| 10 | Last evaluation and next trigger | Opportunities card sub | existing `Card` `sub` | same | none |
| 11 | No candidates yet | Opportunities | `.empty`: "The crew has not scanned yet. The first scan runs before the next open." | `discovery.last_scan_at == null` | `opps-empty-real` |
| 12 | Proposal ready, order sent, filled, stop resting, trail moved, scale-out, target, time stop, closed, receipt | Desk `AutoPanel` (unchanged) and Agent Room timeline (unchanged) | existing `AutoPanel` head, `.asteps`, `.feedmini` events, `.phases`, `ReceiptDialog` | run, room snapshot, receipt (existing reads) | none |
| 13 | Nothing to show in the Room | Agent Room with no run | `.empty` + `LinkTo` Desk: "No run yet. The crew starts one when a watched stock gives a signal." | `runs` empty | `room-empty-real` |
| 14 | Recorded runs are not available | New run dialog | the "Price source" `Field` is not rendered on a real workspace; Symbol `Select` lists the watched symbols | `workspace_kind`, universe | `newrun-real` |
| 15 | Pins, excludes, discovery on or off | Broker connections, Alpaca form | the "Symbols" `Field` becomes "Always include (optional)"; one more `Field` "Never trade"; one `label.switch` "Let the crew find candidates" | discovery policy | `broker-discovery-fields` |
| 16 | A mandate follows the shortlist | Mandates form | one `label.switch` "Trade the crew's shortlist" | `mandate_discovery` | `mandate-follow-switch` |
| 17 | Live first-use path | Live access; Desk status card when the book is live | `.notice`: "Recommended: supervise the first 3 live sessions in review mode. 1 of 3 so far. This is advice, not a lock." | `autonomy.live_sessions_traded` | `golive-first-use` |
| 19 | This install still holds the demo workspace | every screen on a paper-broker or live install | `.notice` through `useBanners`: "This desk still shows the demo workspace (recorded session, synthetic prices). See the guide to move to real data." | `workspace_kind = demo` and a non-simulator market connection is active | `demo-on-real-install` |
| 18 | Performance header on a real paper book | Performance | text only: "Closed trades · attributed economics in USD" (no "fixture", no "simulated results") | `workspace_kind` | `performance-real-sub` |

The status card is the Desk's left card whenever no item needs the person and no non-terminal run exists (today's `AllClear` fallback of `AutoPanel`). With a run in flight the existing `AutoPanel` shows it, unchanged. On a demo workspace with a run the Desk is exactly as today.

Wording rules for `copy.ts`: state what happened and what is next; counts come from the server; never "profit", "winning", "opportunity guaranteed"; calibrated numbers are labelled "expected, after costs, from history" and receipts "realized".

## 7. Contracts, APIs, jobs

### 7.1 Public API (`contracts/openapi/desk-api.v1.yaml`)

| Operation | Route | Scope | Notes |
|---|---|---|---|
| `getDeskStatus` | `GET /v1/accounts/{accountId}/desk-status` | read | section 6.1 |
| `getDiscovery` | `GET /v1/connections/{connectionId}/discovery` | read | policy, revision, newest scan summary |
| `putDiscovery` | `PUT /v1/connections/{connectionId}/discovery` | `connection:write`, plus `live:unlock` on a live connection (P0 read `put_universe`: that is what `putMarketUniverse` requires, not `workspace:write`) | validates bounds; activity row; re-locks a live connection |
| `putMandateDiscovery` | `PUT /v1/mandates/{mandateId}/discovery` | `mandate:write` (P0 read `mandates.rs`: create and patch) | `{follow_discovery}`; activity row; re-locks when the mandate is live |
| `getLatestOpportunities` | existing | | optional `source`, `reason_code` |
| `Mandate` | existing schema | | optional `follow_discovery: boolean` |
| `AccountSummary` | existing schema | | optional `workspace_kind` |
| `startRun` | existing | | 409 on a real workspace for a fixture run |

### 7.2 Internal API (`contracts/openapi/internal.v1.yaml`)

`POST /internal/v1/discovery/proposals` (service token): `{connection_id, symbols: [..max 10], reason_code}`. Stores rows for the current session date; duplicates are ignored. 422 on a bad symbol. It returns nothing the research worker could use to learn the list's effect on a trade.

### 7.3 Worker

- `services/account-worker/src/discovery.rs`: `tick(pool, cfg, source, data, now)` called once per loop iteration of `ingest::run`, before `poll_once` and independent of its result (P0 adds the one call). It also records the worker's own `scan_mode` and `live_mode` in `discovery_state`, so the status read never guesses another process's settings. Spawns `run_scan` under the try-lock when a scan is due. Steps: read policy; gather sources; `select`; upsert discovery universe rows (paper: the whole watchlist; live: only symbols with a person-approved calibration, D2, 5.7); `calibrate::run` for the symbols that need it; read pair results; `rank`; write `discovery_scan` and `discovery_candidate` in one transaction; update `discovery_state` at each phase.
- Setting: `DESK_DISCOVERY` = `off` | `on` (default `off` in the binary so every existing test is unaffected; Compose paper and live pass `on`). Exactly `on` enables it; anything else is off. The per-connection `policy.enabled` is the owner's switch.
- `market_scan.rs`: symbol list from `mandate_symbols` instead of `allowed_symbols` alone; `review` mandates per 7.5 (D3). Otherwise unchanged: one start per mandate per bar for `AutoPaper`, the dry `would_qualify` first, `scan:{mandate}:{symbol}:{date}:{bar}` keys.
- `deskctl market discover [--connection C] [--dry-run]` runs one scan in process and prints the table (like `deskctl calibrate`).

### 7.4 Research worker (optional, package G)

A scout step, off unless `DESK_SCOUT=enabled` and model egress is allowed: reads vendor headlines through the existing `GET /internal/v1/market/news`, asks the News analyst's pinned model for up to 10 tickers, posts them to the proposals route. No broker token, no cash, no database write of its own. With the fixture provider it posts nothing. It can only add symbols to the filter's input.

### 7.5 Review-authority mandates

Today the scan starts runs only for `AutoPaper` ("Automatic execution") mandates (`market_scan::plan`). The relayed owner line says "with review authority, the crew proposes and the person approves", and the real bootstrap seeds a `review` mandate, so without a change the default desk would find candidates and never propose. Decision D3, default **yes**: the scan also starts runs for `review` mandates that follow the shortlist, bounded so an absent owner is not flooded with 60-second proposals:

- at most one scan-started proposal per mandate, symbol and session date (idempotency key `scan-review:{mandate}:{symbol}:{session_date}`, no bar);
- the proposal waits in the Desk queue as every review proposal does; when it expires the person uses the existing requote (`POST /v1/runs/{id}/requote`), which takes fresh quotes;
- nothing is sent without the person's approval. On a live book this is still subject to every live gate at approval, T1 and send.

If the owner says no to D3, the scan stays `AutoPaper` only and the status says `MANUAL_START`.

## 8. What stays unchanged

- Every live gate, in every layer: DB CHECK on `desk.account`, T1 `LIVE_DISABLED`, API 403, worker gateway allowlist; operator flag; five steps and GO LIVE; unexpired, unrevoked authority; Alpaca live connection; a person-approved Market manifest version; fixture versions never live; Robinhood live refused.
- A person-approved calibration with its paper record for every live pair. Automatic suspension by the monitor.
- Mandate limits, account limits, daily loss ceiling, staleness, quote confirmation, drift and baseline guards, the reconciler's lost-stop rule (two consecutive "gone" readings), venue health.
- Exits are never blocked: no code in this design is on an exit path. Exits-only mode, flatten, stops, targets, time stops are untouched. Stopping the live worker remains the hard stop and leaves a position on its resting stop.
- Agents and the research worker cannot unlock live, change limits, change the discovery policy, approve a calibration or widen authority.
- Decimal money, the two expiries, RLS, exactly-once booking, append-only tables, `serde_json` without `preserve_order`.
- Fixtures, replay digests, the mock UI and parity: untouched files, untouched behaviour on a demo workspace.
- `crates/calibration`: no change. No threshold, window or level is altered.

## 9. Autonomous live (O-1)

The orchestrator relayed this owner decision on 2026-12-02: "I want autonomous live trading on as the whole design of this app is to work as a worldclass experts of traders or trading team to identify, enter, monitor and exit the trade using what expert traders do to take profits." I have it second-hand; `CLAUDE.md` still records O-1 as open. **Package L (the Compose wiring of the live scan) must not merge until the owner's decision is written into `CLAUDE.md` by the lead.** Everything else in this design is independent of it.

What O-1 = yes changes:

- `deploy/compose.live.yaml` passes `DESK_MARKET_SCAN: ${DESK_MARKET_SCAN_LIVE:-paper+live}` and `DESK_DISCOVERY: on` to the live worker. `compose.paper-broker.yaml` passes `DESK_MARKET_SCAN: ${DESK_MARKET_SCAN:-paper}` and `DESK_DISCOVERY: on`. `ScanMode::scans` is unchanged: a live mandate is scanned only with `paper+live` **and** `DESK_LIVE_TRADING=enabled`.
- No code gate is added or removed. A live run started by the scan passes `live_access::check_entry` (flag, five steps, GO LIVE, unexpired and unrevoked, authority "Automatic execution", Alpaca live), `check_strategy`, the pinned approved calibration at T1, the limits, and `check_send_command` at dispatch, exactly as a run started by a click does. `tests/acceptance/tests/auto_live_scan.rs` already asserts the preconditions and stays.
- With live authority "review", the crew proposes and the person approves each order (unchanged).
- D2 = yes: the live scan can start runs on symbols a person put in the live universe and on shortlist symbols with a person-approved calibration that discovery added without a re-lock.
- The reviewers' "three supervised sessions" becomes a recommended first-use path shown in the UI (row 17), counted by the server, never enforced in code.

The lifecycle the owner asked to see, and where it already exists:

| Practice | Code today | Shown |
|---|---|---|
| No trade without edge | calibration lower bound, score, `NO_MODEL_SUPPORT` abstention | status stage `NO_EDGE`, skipped rows with reason |
| Fixed risk per trade | mandate `planned_loss`, `risk::sizing` | limits quad, proposal |
| Volatility stop | ATR-based stop of the TA manifests, `execution::protection` | stop price, "stop resting" event |
| Trail | `strategy::signals::exits::chandelier_level` | "trail moved" events on the timeline |
| Scale-out and targets | `execution::exits`, Target 1 and Target 2 | timeline, receipt legs |
| Time stop, flat by the close | `execution::next_exit`, trading window | timeline |
| Stop if results diverge | calibration monitor suspension | candidate becomes skipped with `suspended` |

Nothing new is claimed here: live Target 2 and Alpaca live have never run against the real service, and the screen must not say otherwise.

## 10. Work packages

P0 is serial and done by the lead. Then A, B, C1, C2, C3, C4, D, E, F1, F2, G, L run in parallel: no two own the same file. H is last. Briefs: `scratchpad/prompts/rd_<id>.md`.

| Id | Title | Owns (new unless marked edit) | Needs |
|---|---|---|---|
| P0 | Freeze: migration, contracts, types, stubs, registrations | `db/migrations/0035_real_desk.sql`; `contracts/openapi/{desk-api,internal}.v1.yaml`, `contracts/db/schema.sql` (edit); `apps/desk-web/src/api/schema.d.ts` (regenerated); stubs and one-line registrations: `crates/market/src/{discovery.rs,lib.rs}`, `crates/brokers/src/{alpaca_screener.rs,lib.rs}`, `crates/storage/src/{discovery.rs,desk_status.rs,lib.rs}`, `services/account-worker/src/{discovery.rs,lib.rs,ingest.rs}`, `services/desk-api/src/routes/{discovery.rs,mod.rs}`, `services/desk-api/src/platform/tests/{mod.rs,discovery.rs}`, `apps/deskctl/src/{main.rs,discover.rs}` and `migrate.rs` (the `MigrateOptions.workspace` field only), `apps/desk-web/src/{state/store.tsx,state/reads.ts,api/types.ts,copy.ts,mocks/handlers/index.ts,mocks/handlers/discovery.ts}` | none |
| A | Pure filter and rank (TDD) | `crates/market/src/discovery.rs`, `crates/market/tests/discovery.rs`, `contracts/test-vectors/discovery.json` | P0 |
| B | Alpaca screener, snapshots, assets adapter | `crates/brokers/src/alpaca_screener.rs`, `crates/brokers/tests/alpaca_screener.rs`, `crates/brokers/tests/data/screener/*.json` | P0 |
| C1 | Storage: policy, state, scan, candidates, universe origin, `mandate_symbols` | `crates/storage/src/discovery.rs`, `crates/storage/src/market_data.rs` (edit: `set_universe` and `save_universe` owner-origin filter only), `crates/storage/src/mandates.rs` (edit: `follow_discovery` on the `Mandate` DTO only), `crates/storage/tests/discovery.rs` | P0 |
| C2 | Storage: desk status read | `crates/storage/src/desk_status.rs`, `crates/storage/tests/desk_status.rs` | P0 |
| C3 | Real workspace: bootstrap and the fixture refusal | `crates/storage/src/{seed.rs,reference.rs,research.rs,summary.rs}` (edit), `apps/deskctl/src/{migrate.rs,compose.rs}` (edit), `crates/storage/tests/real_workspace.rs` | P0 |
| C4 | Eligibility wiring | `crates/storage/src/{market_runs.rs,scan.rs}` (edit), `services/account-worker/src/market_scan.rs` (edit), `crates/storage/tests/discovery_eligibility.rs`, `services/account-worker/tests/market_scan.rs` (edit) | P0 |
| D | Worker discovery job and `deskctl market discover` | `services/account-worker/src/discovery.rs`, `services/account-worker/tests/discovery.rs`, `apps/deskctl/src/discover.rs` | P0 |
| E | API routes | `services/desk-api/src/routes/discovery.rs`, `services/desk-api/src/routes/research.rs` (edit: opportunities fallback), `services/desk-api/src/platform/tests/discovery.rs` | P0 |
| F1 | Web: Desk status card, banners, Room empty state, deviations | `apps/desk-web/src/screens/desk/{StatusCard.tsx,DeskQueue.tsx,Watch.tsx}`, `apps/desk-web/src/shell/status.ts`, `apps/desk-web/src/screens/room.tsx` (edit), `apps/desk-web/src/__tests__/desk/status*.test.tsx`, `apps/desk-web/e2e/deviations.ts`, `tests/ui-parity/DEVIATIONS.md` (regenerated) | P0 |
| F2 | Web: candidates, forms, real-mode copy, mock handler | `apps/desk-web/src/screens/{opportunities.tsx,performance.tsx,golive.tsx}`, `apps/desk-web/src/screens/desk/OppRows.tsx`, `apps/desk-web/src/components/NewRunDialog.tsx`, `apps/desk-web/src/screens/agents/BrokerForm.tsx`, `apps/desk-web/src/screens/book/MandateForm.tsx`, `apps/desk-web/src/mocks/handlers/discovery.ts`, tests beside them | P0 |
| G | Research worker scout (optional) | `services/research-worker/src/*/scout.py`, `services/research-worker/tests/test_scout.py` | P0 |
| L | Deploy and docs | `deploy/{compose.yaml,compose.paper-broker.yaml,compose.live.yaml,env.example}` (edit), `apps/docs/content/docs/getting-started/{paper-trading,live-trading,run-locally}.mdx` (edit) | P0; the live scan line waits for `CLAUDE.md` |
| H | End to end | `tests/acceptance/tests/real_desk.rs` | all |

F1 is the only owner of `deviations.ts`; F2 sends its rows to F1 in its report (ids are fixed in section 6.2). `copy.ts` is filled by P0 with every string of section 6.2, so neither web package edits it.

Acceptance for the whole (H asserts these in process, on `127.0.0.1:0`, no real host):

1. `migrate --workspace real` on an empty database: no run, no evidence, no marks; `POST …/runs` without `run_source` is 409; `desk-status` is `SETUP_NEEDED` with `INGEST_OFF`. On a demo database the same command exits 0 and changes nothing.
2. With a fake data server (recorded screener, assets, snapshots, bars) and an **empty universe**: the first loop tick runs one scan; `considered`, `passed_filter`, `calibrated`, `with_edge` match the vector; a second poll the same day writes nothing.
3. No pair has support: stage `NO_EDGE`; opportunities list every watched symbol as skipped with a reason; no run starts.
4. One pair given support (a stored calibration fixture as in `tests/acceptance/tests/calibration.rs`): stage `WATCHING`; the scan starts a paper run on the simulator for an `AutoPaper` following mandate; the status walks `ORDER_SENT`, `IN_POSITION`, `CLOSED`; the receipt nets to the ledger.
5. Excluded symbol never appears in the watchlist or `mandate_symbols`.
6. Live connection: a scan writes candidates; it adds a universe row only for a symbol with a person-approved calibration (D2) and never for any other symbol; saving the live discovery policy re-locks; with the operator flag off no entry is sent and exits still route (reuse the live harness).
7. A demo workspace: every existing acceptance test and the seed-42 replay digests pass unchanged.

## 11. Owner decisions

| Id | Decision | Recommended default |
|---|---|---|
| D1 | The existing Compose database | Fresh database with `--workspace real`, after a backup. Alternative: keep and label. |
| D2 | May the daily shortlist change the **live** universe without re-locking? | **Built as no** until the owner answers: on live, discovery proposes and a person adopts (re-lock, GO LIVE again). My recommendation is yes, only for symbols with a person-approved calibration and only while the discovery policy is unchanged (5.7); without it autonomous live needs a manual step whenever the live list changes. This is a widening only the owner can state. |
| D3 | Should the scan also start runs for `review` mandates (the crew proposes, the person approves)? | Yes, at most one proposal per mandate, symbol and day (7.5). This follows the relayed owner line; it changes the scan's `AutoPaper`-only rule of the calibration design, so it is stated here, not assumed silently. |
| D4 | Crew text without model egress | Keep today's honest "No model call" lines; the status card carries the guidance. Connecting a real model provider is a separate step. |
| D5 | The seeded real mandate follows the shortlist from the start | Yes, in `review` authority; switching to "Automatic execution" stays a person's action. |
| D6 | Most-actives as a source | On, with the fixed base list. Off gives a slower-changing list and a smaller test family. |
| O-1 | The scan may start live runs | Yes, as relayed. To be written into `CLAUDE.md` by the lead before L merges. |

O-2 (approval carry-over), O-3 and O-4 of the calibration design stay open and matter more now: with a 7-day approval, unattended live trading pauses weekly until a person approves the next calibration.

## 12. Risks

1. **No trades.** Discovery multiplies the pairs tested and Bonferroni raises the bar with the family. The likely outcome is still few or no eligible pairs. The fix is strategy research (out of scope), not a lower bar.
2. **Unverified venue endpoints.** Screener, snapshots and assets paths, caps and plan coverage are from memory. The adapter isolates them and the scan degrades to the base list, but the first real run is a test.
3. **IEX volume.** Liquidity thresholds on IEX volume are rough; a symbol can pass or fail wrongly. Spread and the calibration's own capacity check are the second line.
4. **Worker write access to `market_universe`.** New grant. Bounded by `origin = 'discovery'`, the cap of 100, and the live rule of 5.7. C1 and H test that the worker path cannot enable an owner-disabled or excluded symbol.
5. **Live adoption (D2 = yes).** A shortlist symbol joins the live universe only with a person-approved calibration; everything else still needs the owner's universe PUT and a re-lock. P0 confirmed a live run can load a paper-recorded calibration (5.7).
6. **Calibration load.** A first day backfills five symbols; a full list takes four days. Disk grows by about 35,000 rows per symbol. The shared machine is at 94% disk; briefs stop at under 8 GB free.
7. **Real mode misses a fixture read.** A screen that still reads a fixture-shaped field on a real workspace would show blanks, not fake data, because the data does not exist. F2 greps the screens for "fixture", "simulated", "synthetic" strings (18 found today) and maps each to demo-only or reworded.
8. **Candidate shape.** A discovery item must fill every required `Candidate` field (`pairs`, `why`, …) or the Inspect dialog breaks; E's tests validate the response against the schema.
9. **Second-hand owner decision.** O-1 reached me through the orchestrator. Until it is in `CLAUDE.md`, the live scan wiring stays unmerged.

## 13. Not in scope

Tuning strategies or thresholds; new strategies; short selling; overnight holds; portfolio risk across pairs; a streaming status channel; a "scan now" button (the operator command exists); intraday re-discovery; real model providers for the crew; removing the Evaluation lab; any change to `crates/calibration`, the ledger, execution or the live gate.

## Owner decisions (2026-12-02, recorded by the orchestrator from the owner's answers)

- **O-1: YES.** Autonomous live is on by design (recorded in CLAUDE.md). Package L's live scan line may merge.
- **D1: fresh real database.** Back up the existing Compose database, start a new one with `migrate --workspace real`.
  No in-place `workspace make-real` conversion is needed.
- **D2: YES, approved only.** The daily shortlist may add a symbol to the LIVE universe without re-locking, only when
  that symbol has a person-approved calibration (for an approved strategy version) and the live policy/limits are
  unchanged. Any other live universe change still re-locks. Removing a symbol never needs a re-lock.
- **D3: YES.** The scan also starts runs for review-authority mandates, at most one proposal per mandate, symbol and day;
  nothing trades in review mode without the person's approval.
- D4 to D6: Fable's defaults stand (honest "No model call" text; the seeded real mandate follows the shortlist in review
  authority; Alpaca most-actives is a source).
