# Agent Trading Desk

A multi-agent research desk that runs locally, end to end: research roles (Python/LangGraph) propose a trade, deterministic Rust code scores, sizes, gates, executes on a **paper** venue (or, behind the gate described under the invariants, Alpaca live), supervises the position and books it into a balanced ledger, and the Ennead UI (React) shows every step. **Live trading is off by default and gated; see "Live orders are gated, not banned" below.**

## Read first (source of truth, in this order)
1. `docs/requirements/specification.md`: authoritative spec (19 chapters). Read-only.
2. `docs/superpowers/specs/2026-11-30-agent-trading-desk-design.md`: approved system design (architecture, data model, transaction boundaries).
3. `docs/superpowers/plans/2026-11-30-agent-trading-desk.md`: the implementation plan. §0 has the rules every agent follows and the glossary of fixed values (seed UUIDs, the two expiries, role order).
4. `docs/superpowers/plans/ownership.md`: which task owns which path in each wave. **Edit only paths your task owns.**
5. `contracts/`: OpenAPI, AsyncAPI, JSON Schemas, test vectors, reference DDL. Code conforms to the contracts, not the other way round.

Look things up in these files; don't guess. If code and contract disagree, report `CONTRACT ISSUE: <file>#<pointer>: <problem>` and don't silently change the contract.

## Layout
| Path | What |
|---|---|
| `crates/domain` | IDs, Decimal money types, enums, canonical digest, Clock trait. No IO, never reads the wall clock |
| `crates/{market,features,strategy,risk,execution,sim,ledger}` | Pure logic: take explicit time/snapshot/config, return decisions |
| `crates/brokers` | `BrokerAdapter` + Simulator, Alpaca paper, Robinhood MCP. The only code that talks to a venue |
| `crates/storage` | The only code that touches SQL. RLS-scoped tx, trace append, T1–T4 transactions |
| `services/desk-api` | Axum: `/v1` public, `/internal/v1` (service token), SSE hub |
| `services/account-worker` | Writer lease/epoch, session driver, dispatch, booking, supervisor, reconciler |
| `services/research-worker` | Python 3.13, LangGraph graph, model gateway (fixture provider by default) |
| `apps/desk-web` | React 19 + TS + Vite port of the Ennead reference (`docs/design/ennead-v8-reference.html`) |
| `apps/deskctl` | CLI: serve, worker, migrate, replay, receipt, backup/restore |
| `db/migrations` | Every existing migration (`0001`–`0035`) is frozen; new changes go in the next free number (`0036+`) |
| `fixtures/`, `strategies/` | Deterministic sessions and strategy manifests (loaded as reference data) |
| `tests/{contract,acceptance,ui-parity}` | Contract validation, end-to-end acceptance, screenshot parity |

## Environment
```bash
export PATH="$HOME/.cargo/bin:$PATH"
export DATABASE_URL=postgres://localhost:5432/desk_dev
export DESK_FIXTURES_DIR="$PWD/fixtures" DESK_STRATEGIES_DIR="$PWD/strategies"
export CARGO_BUILD_JOBS=2                 # shared machine, parallel agents
export CARGO_TARGET_DIR="$PWD/target/<task-id>"   # when working as a parallel task
```
PostgreSQL 16 via Homebrew (`brew services start postgresql@16`). Node 25 + pnpm, Python 3.13 + uv.

## Commands
| Goal | Command |
|---|---|
| Fast compile check, one crate | `cargo check -p <crate> --locked` |
| Test one crate | `cargo test -p <crate> --locked` |
| desk-api area tests | `cargo test -p desk-api --locked <research\|trading\|economics\|platform>` |
| Python worker | `cd services/research-worker && uv run --frozen pytest` (lint: `uv run --frozen ruff check .`, types: `uv run --frozen mypy src`) |
| Web | `cd apps/desk-web && pnpm test && pnpm typecheck` |
| Contracts valid | `make contracts` |
| Regenerate TS API types | `scripts/gen-contract-types.sh` |
| Everything | `make ci` (heavy: only when you're the sole builder) |
| Recreate dev DB | `make dev-db`: **destructive**, drops `desk_dev`. Never run it while other agents are building |

Prefer `-p <crate>` over `--workspace`. Run `cargo check` before `cargo test`. Don't start a second build while one is running.

## Non-negotiable invariants
- **Live orders are gated, not banned.** The user decided on 2026-11-30 to build real-money routing: an unlocked live account routes orders to Alpaca live. A live order is allowed only when all of these hold, and each is checked where the old lock was (DB CHECK on `desk.account`, T1 gate `LIVE_DISABLED`, API 403, worker gateway allowlist): (a) the operator flag `DESK_LIVE_TRADING=enabled` is set on the API and the worker (default off; without it everything behaves as before); (b) the user completed all five live-access steps and unlocked by typing GO LIVE; (c) the live authority has not expired or been revoked; (d) the account's active connection is Alpaca live. Robinhood live stays refused (its tool names are placeholders). On 2026-12-01 the user added `event-continuation@6` (Market, with the Target 2 final-target exit) to the live strategy allowlist (`check_strategy`); the fixture version `@5` is never live; on 2026-12-01 the user confirmed the live strategy rule is structural: any Market-manifest version a person of the tenant approved (not an explicit id list), and fixture versions never, and existing mandates adopt `@5`/`@6` only when the user edits them. Live Target 2 has never run against real Alpaca. Agents and the research worker can never unlock live, change live limits or widen authority. Failing closed is the rule: any missing or unreadable condition means `LIVE_DISABLED`. Alpaca live has never been exercised against the real service, so say so wherever results are reported. On 2026-12-01 the user chose an exits-only supervisor: with the flag off, a live worker may still route stops, targets, time stops and flatten for existing live exposure, never entries, and unlock stays refused (`LiveMode::ExitsOnly`, built in S0). With exits-only, the flag is no longer a full kill switch: the hard stop is stopping the live worker, which leaves a position on its resting stop. Never widen this further without the user saying so. On 2026-12-02 the user decided O-1: autonomous live is ON by design. The crew's market scan may start live runs by itself, but only when every gate above holds, the person set live authority to Automatic execution, and both the strategy version and its calibration were approved by a person (calibration needs at least 40 closed paper trades whose mean net of all model and allocated cost is above zero at 90% one-sided confidence and within 2 standard errors of the calibrated `ev_net`: firm review #6, decided 2026-12-03). With review authority the crew only proposes. Never remove a gate to make autonomy work, and never claim profits. Also on 2026-12-02 (D2): the crew's daily shortlist may add a symbol to the live universe without re-locking only when that symbol has a person-approved calibration and the live limits are unchanged; any other live universe change still re-locks. On 2026-12-03 the user decided firm review #2 (1-minute Market research is frozen: the scan no longer calibrates intraday families; daily and pooled paper-only calibration go on), #9 (a new Market version's stop must be at least 1.5 x ATR; the 15 existing versions are grandfathered) and #10 (an account gross-exposure cap at the mandate's capital, and from half the drawdown limit the planned loss is halved for sizing and gating). All only tighten. Also on 2026-12-03 the user accepted every recommendation of the Rust design rebuild (plan `docs/superpowers/plans/2026-12-04-rust-design-rebuild.md` §2): the 1-minute freeze stays (no trigger playbook); the position agent may send several reduce-only exits on **paper** Market runs only, choosing a Rust policy id while Rust computes every level (live stays exits-by-rule); new position screens wait for an Ennead_11 mock; operator position commands are paper only; IEX only (no SIP/Massive); no consensus feed; the full crew may call models on paper Market runs under a per-day model cap of $5.00 (user, 2026-12-03; a cap only, raising it needs the user); Decimal and the current crates stay; the win-rate bound is report-only; a person-kept sector map backs a sector cap.
- **Money is Decimal everywhere**: `rust_decimal`, Python `Decimal`, TS strings. Never `f64`/`float`/JS `number` for money, prices or quantities. Receipt and proposal money: exactly 2 dp, half-even.
- **Determinism.** Pure crates take time as a parameter, never `Utc::now()`. Fixture facts use sim time (bar *i* = `2026-11-20T15:00:00Z + i min`). Two seed-42 replays must produce identical economic events. `serde_json` must not enable `preserve_order` (canonical digests rely on sorted keys).
- **Two expiries, never mixed.** The decision expiry is sim time and is checked only in T1 against the run clock. The intent expiry (`reserve_entry`'s `p_expiry`) is always wall clock. See plan §0.3.
- **Tenancy.** Every private table uses RLS through `storage::tx::scoped(pool, tenant)`. Tests run handlers as the `desk_api`/`desk_worker` roles, never the superuser, or RLS proves nothing.
- **Ledger.** Each fill is booked exactly once (`journal_transaction.source_key UNIQUE`). Postings balance per currency. Append-only tables are never UPDATEd.
- **A model's text never advances a trade.** Agents propose. Deterministic Rust decides, sizes and executes.
- **Research worker** has no broker token or cash access. Every effect goes through `/internal/v1`.

## Testing rules
- Rust DB tests: `#[sqlx::test(migrator = "storage::MIGRATOR")]` (a fresh DB per test). Nothing writes to `desk_dev` except `scripts/dev-db.sh`.
- Python tests use `desk_research_test_<pid>`. Integration tests use `desk_it_<random>`.
- Anything that listens binds `127.0.0.1:0`.
- desk-api tests must have their area word (`research`/`trading`/`economics`/`platform`) in the module path so the filters above pick them up.
- Write the failing test first for any reducer, gate, scorer or ledger change. Golden values live in `contracts/test-vectors/*.json`: assert against them and don't re-derive.

## UI: "exact as is" to Ennead
The UI reference is `docs/design/ennead-v10-reference.html` (Ennead_10, supplied by the user on 2026-12-01; it supersedes Ennead_8 at `docs/design/ennead-v8-reference.html`, Ennead_7 at `docs/design/ennead-v7-reference.html` and Ennead_3 at `docs/design/ennead-reference.html`, which stay unmodified as history, and the Vector prototype and "Departures" v2 direction before them). The v8 design docs and rulings are in `docs/superpowers/specs/ennead7/`; the v10 delta (the "Ennead AI" brand, the Desk autonomous panel, "Automatic execution" as the label of the existing paper authority) and its rulings are in `docs/superpowers/plans/2026-12-01-round3-fix-brief.md`. `apps/desk-web/src/styles/ennead10.css` is a byte-for-byte copy of that file's `<style>` block (checked by sha256), so never edit it; `ennead.css`, `ennead7.css` and `ennead8.css` are retired and unimported. Components emit the same DOM, classes, copy, routes, themes (light default, dark) and breakpoints as the mock. New states the spec needs reuse existing classes and never change existing elements. `vector.css` and `apps/desk-web/v2/` are retired: leave them untouched and unimported. The mock computes fills, receipts, equity, gates and costs in the browser from a hardcoded fixture; the app never does: those are server data, and money stays a string.

## Don't
- Edit `Cargo.toml`, `Cargo.lock`, `pyproject.toml`, `uv.lock`, `package.json` or `pnpm-lock.yaml` without being asked. Use `--locked` / `--frozen` / `--frozen-lockfile`.
- Rename or remove frozen public signatures from the plan (adding new items is fine).
- Edit `docs/requirements/**`, `docs/design/ennead*-reference.html`, any existing migration (add a new one instead), `vector.css` or `ennead*.css`.
- Run `cargo clean`, `cargo test --workspace` or `make dev-db` on the shared machine without being asked.

## Workflow and skills
- **Plan / design / review on Opus. Sonnet subagents implement in parallel**, one ownership slice each (see `ownership.md`). Use `superpowers:subagent-driven-development` to run plan tasks and `superpowers:writing-plans` for new multi-step work.
- **TDD** (`superpowers:test-driven-development`) for reducers, gates, scorers, ledger and anything with a test vector.
- **Before saying "done":** run the project `verify` skill (`.claude/skills/verify`), then the `invariants-reviewer` subagent on any change to `crates/`, `services/`, `db/` or UI economics.
- Project skills: `/contract-change` (edit `contracts/` and propagate), `/new-migration` (the next free number, with RLS and grants).
- Hooks (`.claude/settings.json`) auto-format edited `.rs`/`.py` files and block edits to the spec, `vector.css`, lock files and secrets. They ask before you touch contracts, frozen migrations or manifests.

## MCP servers (`.mcp.json`)
- `context7`: current library docs (Axum, SQLx, LangGraph, React, Vite). Check it before using an unfamiliar API, with the versions pinned in plan §0.4. Queries leave the machine, so never put project code, data or secrets in them.
- `desk-postgres`: read-only SQL and schema search on `desk_dev` as role `desk_mcp`. RLS applies and shows the seed tenant only. It is for inspection, not for tests or fixes. After `make dev-db`, reconnect it with `/mcp` to restore its grants.

## Reporting
End each task with: files changed, commands run with pass/fail counts, ignored tests and why, plus any `BLOCKER:` / `CONTRACT ISSUE:` lines.
