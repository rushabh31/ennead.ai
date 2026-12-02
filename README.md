<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/ennead-banner-hd-dark.gif">
  <source media="(prefers-color-scheme: light)" srcset="assets/ennead-banner-hd-light.gif">
  <img src="assets/ennead-banner-hd-light.gif" alt="Ennead AI: your autonomous AI trading team. You set the limits, then research, challenge, trade." width="1000">
</picture>

### Nine agents research every trade. Deterministic code checks, sizes and books it.

Agents propose. Your limits decide. Every step is on screen and on the record.

<p>
  <img alt="Rust" src="https://img.shields.io/badge/Rust-engine-B7410E?logo=rust&logoColor=white">
  <img alt="Python" src="https://img.shields.io/badge/Python_3.13-LangGraph-3776AB?logo=python&logoColor=white">
  <img alt="React" src="https://img.shields.io/badge/React_19-Ennead_UI-5B45E0?logo=react&logoColor=white">
  <img alt="PostgreSQL" src="https://img.shields.io/badge/PostgreSQL_16-RLS-336791?logo=postgresql&logoColor=white">
  <img alt="Paper by default" src="https://img.shields.io/badge/trading-paper_by_default-17A672">
</p>

</div>

---

## What it is

Ennead is a multi-agent research desk that runs locally, end to end.

- **A crew researches.** Nine roles, built on Python and LangGraph, read the market and news, rank candidates, challenge each other and propose one trade.
- **Code decides.** Deterministic Rust scores the proposal, sizes it against your mandate, runs every risk gate and either refuses it or sends it to the venue.
- **The position is managed.** A supervisor handles stops and targets, a reconciler checks the books against the venue, and each fill is booked exactly once into a balanced double-entry ledger.
- **You see everything.** The Ennead UI shows each agent's work, each decision and the receipt for every trade, live.

> A model's text never moves money. Agents can only propose; the decision and the order always come from deterministic code inside limits you set.

## See it in action

<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/ennead-desk-hd-dark.gif">
  <source media="(prefers-color-scheme: light)" srcset="assets/ennead-desk-hd-light.gif">
  <img src="assets/ennead-desk-hd-light.gif" alt="The Ennead desk: the crew researching KITE inside the limits you set, with each agent's status and the next triggers" width="1000">
</picture>

<sub>The desk on a paper account replaying fixture data: the crew researches inside your limits while every agent's status updates live.</sub>

</div>

## The crew

| | Role | Job |
|:-:|---|---|
| ⚪ | Coordinator | Schedules the bounded research from the mandate and a frozen market snapshot |
| 🔵 | News analyst | Checks release timing and whether the news is actually new |
| 🩵 | Technical analyst | Measures trend and liquidity from the versioned feature service |
| 🟣 | Quant researcher | Estimates payoff and downside with deterministic scenario tools |
| 🩷 | Strategy selector | Explains the ranking; Rust has already ranked the strategies |
| 🟡 | Challenger | Looks for whatever would break the trade |
| 🟠 | Portfolio planner | Writes the sized proposal; the size must equal Rust's preview |
| 🟢 | Position monitor | Explains the open position after the entry fills |
| 🍏 | Outcome reviewer | Reconciles the outcome against the ledger once the position closes |

## How a trade flows

```text
 research crew ──propose──▶ desk-api ──T1: score · size · gate──▶ intent + reservation
   (Python)                  (Axum)                                       │
                                                                 T2: dispatch to venue
                                                                          │
 Ennead UI ◀──SSE── trace ◀── T4: receipt ◀── T3: book fill ◀── fill ◀────┘
  (React)                    (2 dp, half-even)   (exactly once, balanced)
```

Every step appends to an ordered trace, so any decision can be reconstructed afterwards. Two seed-42 replays of the same fixture produce identical economic events.

## Strategy library

Besides the original range-breakout, trend-following and event-continuation strategies, `strategies/market/` holds seven well-known technical-analysis versions for Market runs: `ema-crossover@1`, `opening-range-breakout@1`, `macd-adx-trend@1`, `rsi-bollinger-reversion@1`, `vwap-reversion@1`, `zscore-reversion@1` and `squeeze-breakout@1`. Each exits on a chandelier trail (highest close since entry minus a multiple of ATR) that is raised at every bar close and never lowered, besides a native stop, a scale-out, Target 2 and a time stop.

All seven are unvalidated drafts: not backtested, not paper tested and untuned. Market runs abstain with `NO_MODEL_SUPPORT` until a calibrated scoring model exists, so none of them trades today. A mandate must pin a version by id to use it, and live use needs a person's approval. None has run against real Alpaca. See [`docs/superpowers/specs/2026-12-01-ta-strategy-library-design.md`](docs/superpowers/specs/2026-12-01-ta-strategy-library-design.md).

## Safety posture

- **Paper by default.** The built-in Simulator replays deterministic fixtures, so you need no broker account and no model key to run the desk.
- **Live trading is gated, not banned.** It is off unless all of these hold:
  - the operator flag `DESK_LIVE_TRADING=enabled` is set on both the API and the worker
  - you have completed the five live-access steps and typed **GO LIVE**
  - your live authority has not expired or been revoked
  - the account's active connection is Alpaca live

  Any missing or unreadable condition fails closed. Agents can never unlock live trading or widen limits.
- **Untested against real money.** Alpaca live, including the Target 2 exit, has never been exercised against the real Alpaca service. Robinhood live is refused.
- **Exact money.** Money uses Decimal everywhere: `rust_decimal`, Python `Decimal` and strings in TypeScript. There is no floating point anywhere money is handled.
- **Tenancy.** Every private table is scoped with PostgreSQL row-level security.

No outcome is guaranteed. This is research software.

## Quick start (paper, on fixtures)

You need Rust stable, PostgreSQL 16, Python 3.13 with `uv`, and Node with `pnpm`.

```bash
export DATABASE_URL=postgres://localhost:5432/desk_dev
export DESK_FIXTURES_DIR="$PWD/fixtures" DESK_STRATEGIES_DIR="$PWD/strategies"

brew services start postgresql@16
scripts/dev-db.sh          # roles, database, migrations, reference data
scripts/dev-seed.sh        # seed workspace; prints a one-use setup URL

export DESK_SERVICE_TOKEN_FILE="$(mktemp)"; openssl rand -hex 32 > "$DESK_SERVICE_TOKEN_FILE"

# terminal 1: API
DESK_DATABASE_URL=postgres://desk_api:dev@localhost:5432/desk_dev cargo run -p deskctl --locked -- serve
# terminal 2: account worker on the simulator
DESK_DATABASE_URL=postgres://desk_worker:dev@localhost:5432/desk_dev cargo run -p deskctl --locked -- worker --gateway simulator
# terminal 3: research crew with the offline fixture model
cd services/research-worker && DESK_API_URL=http://127.0.0.1:8080 \
  DESK_RESEARCH_DSN="host=localhost dbname=desk_dev user=desk_research password=dev" \
  uv run --frozen research-worker --provider fixture
# terminal 4: the UI, then open the setup URL
cd apps/desk-web && pnpm install --frozen-lockfile && pnpm dev
```

### See the current UI

- **No backend, whole Ennead_10 story:** `cd apps/desk-web && VITE_MOCK=1 pnpm dev`, then open the printed `http://127.0.0.1:5173/`. All data is mocked.
- **A fresh desk opens in *Review every proposal*.** To see the autonomous Desk panel ("The crew is researching ..."), open Mandates, edit the mandate and switch authority to *Automatic execution*.
- **Stale processes.** A leftover `deskctl serve` still holding port 8080 can answer in place of the new API, and its service token will not match the new research worker (every research call then fails with `401 UNAUTHENTICATED` and no run progresses). `scripts/dev-up.sh` now refuses to start while 8080 or 5173 is held and names the process; `scripts/dev-up.sh --kill-stale` stops a leftover `deskctl serve` or `vite` (and nothing else), and `scripts/dev-up.sh --mock` starts the mocked UI only. It also stops with a clear message when the research worker is refused with a token mismatch. You can check by hand with `lsof -nP -iTCP:8080 -sTCP:LISTEN`. Do not kill processes you do not recognise.
- **`DESK_WEB_DIR` serves whatever is in that folder.** Nothing rebuilds `apps/desk-web/dist` for you, so run `pnpm build` in `apps/desk-web` first. `pnpm dev` always serves current source.
- **Which build am I looking at?** Every bundle logs `[desk] build {sha, at, mock}` in the browser console and carries `<meta name="desk-build" content="<sha>@<built-at>">` in the page head.

This is paper trading only. Alpaca live routing is gated and has never been exercised against the real service.

## Run with Docker

You need Docker Desktop, started and showing "Engine running". Everything runs in containers on `127.0.0.1`, on paper, with the built-in Simulator.

**First install**

```bash
cargo run -p deskctl --locked -- init                                  # secrets, deploy/.env, one-use sign-in URL
docker compose -f deploy/compose.yaml -f deploy/compose.build.yaml up -d --wait   # build images and start the stack
```

Open the URL `init` prints (`http://127.0.0.1:8080/setup?token=...`). It works once, within 24 hours.

**Existing install** (`init` says `deploy/.env exists: refusing to overwrite an existing installation`)

Skip `init`. Start the stack, then register a new sign-in link if you need one:

```bash
docker compose -f deploy/compose.yaml -f deploy/compose.build.yaml up -d --wait
openssl rand -hex 32 > deploy/secrets/setup_token
docker compose -f deploy/compose.yaml -f deploy/compose.build.yaml run --rm --no-deps -T migrate register-setup-token /run/secrets/setup_token
echo "http://127.0.0.1:8080/setup?token=$(cat deploy/secrets/setup_token)"
```

If you have already set up a workspace, just open http://127.0.0.1:8080.

**Options**

- **Research crew models:** the `research` container has no internet access by default. Add `-f deploy/compose.model-egress.yaml` to let it call hosted model providers, or `--profile ollama` to run a local model.
- **Alpaca paper:** add `-f deploy/compose.paper-broker.yaml` to trade against Alpaca's paper venue instead of the Simulator.
- **Check health:** `cargo run -p deskctl --locked -- doctor`
- **Stop:** `docker compose -f deploy/compose.yaml down`

**If every `docker` command hangs**, Docker Desktop's engine is stuck. That includes `docker info` and `docker compose ps`. Quit Docker Desktop from the menu bar (or run `killall Docker && killall com.docker.backend`), reopen it, wait for "Engine running", and check that `docker info` answers within seconds.

More detail: [quickstart](apps/docs/content/docs/getting-started/quickstart.mdx) (Path B) and [deployment](apps/docs/content/docs/operations/deployment.mdx).

## Documentation

The full documentation site is in [`apps/docs`](apps/docs). It is built with Fumadocs, styled in the Ennead theme, and runs to 74 pages: architecture, the agent crew, the trading engine, the ledger, live-trading gates, the API reference, operations and development.

```bash
cd apps/docs && pnpm install --frozen-lockfile && pnpm dev   # http://localhost:3000/docs
```

## Repository layout

| Path | What |
|---|---|
| `crates/domain` | IDs, Decimal money types, enums, canonical digests, the Clock trait. No IO |
| `crates/{market,features,strategy,risk,execution,sim,ledger}` | Decision logic that takes time and data as inputs |
| `crates/brokers` | Venue adapters: Simulator, Alpaca paper, Alpaca live (gated), Robinhood MCP |
| `crates/storage` | All SQL: RLS-scoped transactions, the trace, and transactions T1–T4 |
| `services/desk-api` | Axum: the public `/v1` API, `/internal/v1`, and the SSE hub |
| `services/account-worker` | Writer lease, session driver, dispatch, booking, supervisor, reconciler |
| `services/research-worker` | Python 3.13 LangGraph crew and the model gateway |
| `apps/desk-web` | The Ennead UI (React 19, TypeScript, Vite) |
| `apps/deskctl` | CLI: serve, worker, migrate, replay, receipt, backup and restore |
| `apps/docs` | The documentation site |
| `contracts/` | OpenAPI, AsyncAPI, JSON Schemas, test vectors. The code conforms to these |
| `db/migrations` | PostgreSQL migrations |
| `fixtures/`, `strategies/` | Deterministic sessions and strategy manifests |

## Development

```bash
cargo check -p <crate> --locked && cargo test -p <crate> --locked
cd services/research-worker && uv run --frozen pytest
cd apps/desk-web && pnpm test && pnpm typecheck
make contracts
```

The rules every change follows are in [`CLAUDE.md`](CLAUDE.md), and the design system is in [`DESIGN.md`](DESIGN.md).
