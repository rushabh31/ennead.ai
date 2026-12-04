# Path ownership

Each path has exactly one owner per wave. A task edits only the paths it owns. A path not listed here belongs to W0 in Wave 0, then becomes read-only (ask the lead).
Wave 1 owners take over their stub files from W0 once Wave 1 starts. In Wave 2, ownership moves as shown in the last column. "RO" means read-only for everyone in that wave.

Task IDs: **W0** Foundation · **A** Research numeric core · **B1** Order execution & account worker · **B2** Admission & trading API · **C** Brokers · **D** API platform · **E** Research worker · **F1** Web shell & account screens · **F2** Web Agent Room & configuration screens · **G** Ledger & economics · **I** Integration · **P** Packaging · **U** UI parity.

| Path | Wave 0 | Wave 1 | Wave 2 |
|---|---|---|---|
| `docs/requirements/**` | RO | RO | RO |
| `docs/superpowers/**` | lead | lead | lead |
| `contracts/**` | RO (lead-authored) | RO | I (additive fixes only, announced) |
| `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml` | W0 | RO | I |
| `Makefile`, `.gitignore`, `scripts/dev-db.sh`, `scripts/gen-contract-types.sh` | W0 | RO | I |
| `scripts/dev-seed.sh`, `scripts/release-lock.sh` | n/a | n/a | P |
| `db/migrations/0001…0006`, `db/reference/**` | W0 | RO | RO (I may add `0007+`) |
| `fixtures/**` | W0 | RO | I |
| `strategies/**` | W0 | RO | I |
| `crates/domain/**` | W0 | RO | I |
| `crates/market/**` | W0 stubs | A | I |
| `crates/features/**` | W0 stubs | A | I |
| `crates/strategy/**` | W0 stubs | A | I |
| `crates/risk/**` | W0 stubs | A | I |
| `crates/execution/**` | W0 stubs | B1 | I |
| `crates/sim/**` | W0 stubs | C | I |
| `crates/brokers/**` | W0 stubs | C | I |
| `crates/ledger/**` | W0 stubs | G | I |
| `crates/storage/Cargo.toml`, `crates/storage/src/{lib,error,tx,trace,activity,idempotency,reference,testkit}.rs` | W0 | RO | I |
| `crates/storage/src/seed.rs` | W0 | RO | I |
| `crates/storage/build.rs`, `crates/storage/tests/{shared,dto_examples}.rs`, `services/desk-api/tests/skeleton.rs`, `crates/domain/tests/**` | W0 | RO | I |
| `crates/storage/tests/**`, `services/desk-api/tests/**` (any other new file) | n/a | creator (name it after your area) | I |
| `crates/storage/src/research.rs` | W0 stub | A | I |
| `crates/storage/src/{dispatch,booking,clock,positions,reconcile,lease}.rs` | W0 stubs | B1 | I |
| `crates/storage/src/{admission,decisions,orders}.rs` | W0 stubs | B2 | I |
| `crates/storage/src/{ledger,usage,receipts,settlement,summary}.rs` | W0 stubs | G | I |
| `crates/storage/src/{identity,mandates,workspace,providers,profiles,connections,runs_read}.rs` | W0 stubs | D | I |
| `services/desk-api/Cargo.toml`, `src/{lib,config,error,extract,testkit}.rs`, `src/routes/mod.rs` | W0 | RO | I |
| `services/desk-api/src/routes/{research,internal_research}.rs`, `src/research/**` | W0 stubs | A | I |
| `services/desk-api/src/routes/{trading,internal_trading}.rs`, `src/trading/**` | W0 stubs | B2 | I |
| `services/desk-api/src/routes/{economics,internal_usage}.rs`, `src/economics/**` | W0 stubs | G | I |
| `services/desk-api/src/routes/{identity,workspace,mandates,runs_read,sse,models,connections,admin}.rs`, `src/{sse,models,ratelimit}.rs`, `src/platform/**` | W0 stubs | D | I |
| `services/account-worker/**` | W0 stubs | B1 | I |
| `services/research-worker/pyproject.toml`, `uv.lock`, `.python-version`, `src/research_worker/models.py`, `tests/test_models.py` | W0 | RO | I |
| `services/research-worker/**` (everything else) | W0 stubs | E | I |
| `apps/desk-web/package.json`, `pnpm-lock.yaml`, `src/api/schema.d.ts`, `src/styles/vector.css`, `vite.config.ts`, `tsconfig*.json`, `index.html` | W0 | RO | U |
| `apps/desk-web/src/ui/{format.ts,primitives.tsx}`, `src/shell/{dialog.ts,toast.ts}`, `src/routes.ts`, `src/screens/index.ts`, `src/__tests__/prototype.ts`, `src/__tests__/smoke.test.ts` | W0 (implemented, frozen) | RO | U |
| `apps/desk-web/src/{main.tsx,App.tsx,copy.ts}`, `src/api/client.ts`, `src/state/**`, `src/mocks/**`, `src/shell/**` (other files), `src/components/ReceiptDialog.tsx`, `src/screens/{desk,opportunities,orders,receipts,mandates,audit,settings,live}.tsx`, `src/screens/f1/**`, `src/__tests__/f1/**` | W0 stubs | F1 | U (fixes) |
| `apps/desk-web/src/api/sse.ts`, `src/room/**`, `src/components/{ReviewDialog,NewRunDialog}.tsx`, `src/screens/{room,studio,providers,brokers,strategies,lab,performance}.tsx`, `src/screens/f2/**`, `src/__tests__/f2/**` | W0 stubs | F2 | U (fixes) |
| `apps/desk-web/src/**` (any other new file) | n/a | creator (F1 or F2; never both: F1 puts helpers under `src/screens/f1/`, F2 under `src/room/` or `src/screens/f2/`) | U (fixes) |
| `apps/desk-web/e2e/**`, `apps/desk-web/playwright.config.ts` | n/a | n/a | U |
| `apps/deskctl/**` | W0 skeleton | RO | P |
| `deploy/**`, `Dockerfile.desk`, `Dockerfile.research`, `.dockerignore`, `.sqlx/**` | n/a | n/a | P |
| `tests/contract/**` | W0 | RO | I |
| `tests/acceptance/**` | W0 skeleton crate | RO | I |
| `tests/ui-parity/**` | W0 (empty) | RO | U |
| `target/<task>/` (build output) | per task | per task | per task |

## Wave 2 conflict rule
I has fix authority over product code in `crates/**`, `services/**` and `fixtures/**`. U has fix authority over `apps/desk-web/**`. P owns packaging and `apps/deskctl/**`. If P or U needs a change in an I-owned path, they send the exact diff to I, who applies it. If I needs a UI change, I sends it to U. `deskctl migrate --seed` (P) calls `storage::seed::{seed_workspace, store_setup_token}` (I-owned in Wave 2) and `storage::research::start_run`.

## Wave Q: quant methods library (2026-11-30, additive, library only)
Nothing here changes `features::compute()` (`features@1`), manifests, fixtures or test vectors. The lead owns the skeleton files (`crates/features/src/{lib.rs,ta/mod.rs,stats/mod.rs}`, `crates/strategy/src/{lib.rs,signals/mod.rs}`).

| Path | Owner |
|---|---|
| `docs/research/quant-methods-catalog.md` | Q-research |
| `crates/features/src/ta/trend.rs` | Q-trend |
| `crates/features/src/ta/momentum.rs` | Q-momentum |
| `crates/features/src/ta/volatility.rs` | Q-volatility |
| `crates/features/src/ta/volume.rs` | Q-volume |
| `crates/features/src/stats/{descriptive,performance}.rs` | Q-stats |
| `crates/features/src/stats/timeseries.rs` | Q-timeseries |
| `crates/strategy/src/signals/*.rs` (except `mod.rs`) | Q-signals (after the others compile) |

## Ennead wave: UI re-port, live access, market data (2026-11-30)
Migrations: one file per slice (0009 live access and the shared DDL, 0010 guards and preferences, 0011 model routing, 0013 market data, 0014 run source). `contracts/**` was edited additively by each slice for its own operations, then reconciled by BE-INTEG. Frozen merge points (`services/desk-api/src/routes/mod.rs`, `crates/storage/src/seed.rs`) were edited only by the lead or BE-INTEG.

| Path | Owner |
|---|---|
| `crates/domain/src/live.rs`, `crates/storage/src/live_access.rs`, `services/desk-api/src/routes/live_access.rs`, `crates/brokers/src/alpaca*.rs` (live venue), live gates in `crates/risk`, `crates/storage/src/{admission,decisions,connections,orders}.rs` (live checks), `db/migrations/0009_live_access.sql` | BE-LIVE |
| `crates/storage/src/{guards,orders_bulk}.rs`, `services/desk-api/src/routes/guards.rs`, `db/migrations/0010_guards_prefs.sql` | BE-GUARDS |
| `crates/storage/src/model_routing.rs`, `crates/storage/src/profiles.rs` (bulk publish, discard), `services/desk-api/src/routes/model_routing.rs`, `db/migrations/0011_model_routing.sql` | BE-ROUTING |
| `crates/storage/src/{runs_room,orders_read,research_read}.rs`, Room fields of `runs_read.rs` and `summary.rs`, `contracts/test-vectors/room.json`, fixture titles | BE-ROOM |
| `crates/market/**`, `crates/features/**` (market inputs), `crates/brokers/src/{alpaca_data,alpaca_news}.rs`, `crates/storage/src/market_data.rs`, run start for Market runs in `crates/storage/src/research.rs`, run_source threading in `decisions.rs`/`admission.rs`, `services/account-worker/src/{lib,driver,dispatch,ingest}.rs`, `services/research-worker/**`, `services/desk-api/src/routes/market.rs`, the run-start handler in `routes/research.rs`, `apps/deskctl/**`, `db/migrations/0013_market_data.sql`, `0014_run_source.sql` | BE-MARKET |
| `crates/strategy/**`, `crates/execution/**`, `strategies/market/**` | BE-STRAT |
| `apps/desk-web/**` | PAR-FINAL (web port) |
| Wiring (`routes/mod.rs`, `seed.rs` scopes, `identity.rs` readable), contract reconciliation and type regeneration, shared test fixes, `deploy/**`, `docs/superpowers/STATUS.md`, this table | BE-INTEG |

## Live-readiness wave (2026-12-01)
Plan: `docs/superpowers/plans/2026-12-01-live-readiness-plan.md` (package table there). W0 froze contracts, migrations 0031-0033, the testkit features and the signatures below before P1-P6 start. **`crates/brokers/**` is reassigned from task C to P1 for this wave** (C's Wave 1 ownership is closed). No package except W0 edits `contracts/**`, `contracts/db/schema.sql`, `apps/desk-web/src/api/schema.d.ts`, any `Cargo.toml` or `Cargo.lock`; a package that needs a contract change reports `CONTRACT ISSUE:` to the W0 owner. Migration numbers 0034+ belong to the market calibration design (`crates/calibration/**`, `crates/storage/src/{scoring,calibration}.rs`, `AppState.scoring` in `services/desk-api/src/lib.rs`); no package here touches them.

| Path | Owner |
|---|---|
| `contracts/**`, `db/migrations/0031_venue_health.sql`, `0032_alert_outbox.sql`, `0033_live_baseline.sql`, `apps/desk-web/src/api/schema.d.ts`, `crates/domain/src/live.rs` (break-kind constants only), every `Cargo.toml` / `Cargo.lock` (testkit features only), this section | W0 |
| `crates/brokers/**` (incl. W0 stubs `src/host_policy.rs`, `src/testkit/mod.rs`, `read_live_positions`, `read_clock`) | P1 |
| `crates/storage/src/{live_access,reconcile,lease,booking,positions}.rs`, W0 stubs `crates/storage/src/{venue_health,alerts,live_baseline}.rs`, `crates/storage/tests/live_*.rs` | P2 |
| `services/account-worker/**` | P3 |
| `services/desk-api/src/routes/{admin,live_access}.rs`, `services/desk-api/src/config.rs`, `services/desk-api/src/platform/tests/**` | P4 |
| `apps/deskctl/**`, `deploy/compose.live.yaml`, `deploy/env.example`, `docs/runbooks/live.md`, `apps/docs/**/account-worker.mdx`, `scripts/check-release-features.sh` | P5 |
| `apps/desk-web/src/**` except `api/schema.d.ts` and `styles/**`; never `e2e/stack/**` | P6 |
| `tests/acceptance/tests/live_{e2e,drills,negative}.rs`, `tests/acceptance/src/**`, `services/research-worker/tests/test_no_broker_reach.py` | P7a (after P1-P4) |
| `tests/ui-parity/stack.sh` (stub phase), `e2e/stack/{t1-71-live-reject,81-live-on}.spec.ts` (with session bc) | P7b (blocked on calibration) |

W0 touched, mechanically and without changing any assertion, every `BrokerReading { .. }` literal (added `positions: Vec::new()`) in `crates/storage/tests/*`, `services/desk-api/src/{routes/live_access,trading/plan_options}.rs`, `services/account-worker/src/{lib,supervisor}.rs`, `tests/acceptance/tests/market_proofs.rs`, plus one exhaustive-match arm in `crates/brokers/src/alpaca_data.rs`.

## One-command setup (2026-12-03)
Design: `docs/superpowers/specs/2026-12-03-one-command-setup-design.md`. No contract, migration, compose file, API, worker or UI change.

| Path | Owner |
|---|---|
| `ennead`, `tests/cli/**`, `apps/deskctl/src/{api,main}.rs` (in-container session, `connection save-paper-setup`), `.github/workflows/ci.yml` and `Makefile` (shellcheck and the script tests), `apps/docs/content/docs/getting-started/*.mdx`, `apps/docs/content/docs/index.mdx`, `README.md`, `docs/runbooks/live.md`, `deploy/env.example` | ONECMD |

## Rust design rebuild (plan 2026-12-04-rust-design-rebuild.md, added by W0)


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

W0 also touched, mechanically, `apps/desk-web/src/api/client.ts` (four entries in the operation map, needed for `pnpm typecheck` after regenerating `schema.d.ts`).
