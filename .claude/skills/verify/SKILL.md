---
name: verify
description: Run the smallest correct set of checks for the files changed in this repo (Rust crates, desk-api areas, Python research worker, React web app, contracts) and report pass/fail counts. Use before claiming any change in this repo is done, fixed or passing.
---

# Verify changed code

Run only what the change touches. The machine is shared with other agents, so never run `cargo test --workspace` or `make ci` unless the user asks.

## 1. Find what changed
```bash
git status --porcelain; git diff --name-only HEAD 2>/dev/null
```
If the repo has no commits yet, use the files you edited this session.

## 2. Map paths to checks
Set up the environment once:
```bash
export PATH="$HOME/.cargo/bin:$PATH" CARGO_BUILD_JOBS=2
export DATABASE_URL=${DATABASE_URL:-postgres://localhost:5432/desk_dev}
export DESK_FIXTURES_DIR="$PWD/fixtures" DESK_STRATEGIES_DIR="$PWD/strategies"
```

| Changed path | Run (in this order, stop at first failure) |
|---|---|
| `crates/<name>/**` | `cargo check -p <name> --locked`, then `cargo clippy -p <name> --locked -- -D warnings`, then `cargo test -p <name> --locked` |
| `crates/domain/**` or `crates/storage/src/{lib,tx,trace,…}.rs` (shared) | as above, then `cargo check --workspace --locked` (dependents must still compile) |
| `services/desk-api/src/{research,trading,economics,platform}/**` or `routes/<area>.rs` | `cargo check -p desk-api --locked`, then `cargo test -p desk-api --locked <area>` |
| `services/account-worker/**` | `cargo test -p account-worker --locked` |
| `apps/deskctl/**` | `cargo check -p deskctl --locked` |
| `tests/acceptance/**` | `cargo test -p acceptance --locked` (needs a running Postgres) |
| `services/research-worker/**` | `cd services/research-worker && uv run --frozen ruff check . && uv run --frozen mypy src && uv run --frozen pytest -q` |
| `apps/desk-web/**` | `cd apps/desk-web && pnpm typecheck && pnpm test` |
| `contracts/**` | `make contracts`, then `scripts/gen-contract-types.sh`, then the web and Python checks above |
| `db/migrations/**` | `cargo test -p storage --locked` (sqlx::test applies every migration to a fresh DB) |

If `pg_isready` fails, say that PostgreSQL is down (`brew services start postgresql@16`). Don't skip the DB tests silently.

## 3. Report
For each command: the command, PASS or FAIL, and the counts (`test result: ok. N passed; M failed; K ignored`). Quote the first real error for each failure. List `#[ignore]` / `skip` tests you saw and their reasons. Don't call the work done if anything failed or didn't run.
