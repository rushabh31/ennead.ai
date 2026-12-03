<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/ennead-banner-hd-dark.gif">
  <source media="(prefers-color-scheme: light)" srcset="assets/ennead-banner-hd-light.gif">
  <img src="assets/ennead-banner-hd-light.gif" alt="Ennead AI Agents: your autonomous trading team. You set the limits, then research, challenge, trade." width="1000">
</picture>

### Nine agents research every trade. Deterministic code checks, sizes and books it.

**[Website](http://rushabh.info/ennead.ai/)** · **[Docs](http://rushabh.info/ennead.ai/docs/)** · **[Contributing](CONTRIBUTING.md)**

Agents propose. Your limits decide. Every step is on screen and on the record.

<p>
  <img alt="Rust" src="https://img.shields.io/badge/Rust-engine-B7410E?logo=rust&logoColor=white">
  <img alt="Python" src="https://img.shields.io/badge/Python_3.13-LangGraph-3776AB?logo=python&logoColor=white">
  <img alt="React" src="https://img.shields.io/badge/React_19-Ennead_UI-5B45E0?logo=react&logoColor=white">
  <img alt="PostgreSQL" src="https://img.shields.io/badge/PostgreSQL_16-RLS-336791?logo=postgresql&logoColor=white">
  <img alt="Paper by default" src="https://img.shields.io/badge/trading-paper_by_default-17A672">
  <a href="LICENSE"><img alt="MIT License" src="https://img.shields.io/badge/license-MIT-5B45E0"></a>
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

Besides the original range-breakout, trend-following and event-continuation strategies, `strategies/market/` holds seven well-known technical-analysis versions for Market runs: `ema-crossover@1`, `opening-range-breakout@1`, `macd-adx-trend@1`, `rsi-bollinger-reversion@1`, `vwap-reversion@1`, `zscore-reversion@1` and `squeeze-breakout@1`, plus `event-continuation@6` with the Target 2 final-target exit (it abstains on Market runs with `feature_unavailable:event_surprise` until a real earnings-surprise source exists). Each exits on a chandelier trail (highest close since entry minus a multiple of ATR) that is raised at every bar close and never lowered, besides a native stop, a scale-out, Target 2 and a time stop.

**The crew picks the symbols and calibration decides what may trade.** You don't type a watchlist. Each session the account worker scans liquid US stocks and ETFs (a base list plus Alpaca's most-actives), filters them on price, liquidity, spread and tradability, and calibrates every Market strategy on each survivor's own history. A calibration replays out-of-sample sessions with costs and stores the expected net result, its lower bound and the tail loss. Only a pair with model support and a positive calibrated score counts as an edge, and only those pairs are watched and traded.

- **No calibration, no trade.** A pair without a usable calibration is skipped with `NO_MODEL_SUPPORT` and the run abstains, visibly. No score is ever invented.
- **Paper earns the record.** A draft calibration may trade on paper.
- **Live needs a person.** A live entry needs a calibration that a person approved by typing `APPROVE CALIBRATION <label>`, after at least 10 closed paper trades (`DESK_CALIBRATION_PAPER_TRADES`, never fewer than 10). Calibrations whose realized trades drift from their prediction are suspended automatically.

On most days nothing shows an edge, and then the desk does not trade; the Desk page says so and why. Calibration describes past sessions, not future ones, and none of these strategies has run against real Alpaca. See the [strategies](apps/docs/content/docs/trading/strategies.mdx) docs and [`docs/superpowers/specs/2026-12-01-market-calibration-design.md`](docs/superpowers/specs/2026-12-01-market-calibration-design.md).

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

## Run it

Pick one.

| I want to | Follow | Needs |
|---|---|---|
| Look at the UI only, with sample data | `cd apps/desk-web && pnpm install --frozen-lockfile && VITE_MOCK=1 pnpm dev`, then open http://127.0.0.1:5173 | Node, pnpm |
| Run the whole desk on the built-in simulator | [Run it locally](apps/docs/content/docs/getting-started/run-locally.mdx) (Docker Compose) | Docker, Rust |
| Trade with **Alpaca paper** (fake money, real prices) | `./ennead paper`. See [Run with Alpaca paper trading](apps/docs/content/docs/getting-started/paper-trading.mdx) | Docker, an Alpaca paper key |
| Trade with **Alpaca live** (real money) | `./ennead live`, after paper. See [Run with Alpaca live trading](apps/docs/content/docs/getting-started/live-trading.mdx) | The above, plus an Alpaca live key |

Quick start on your Alpaca paper account. You need Docker Desktop, running, and an Alpaca paper API key. On Windows, use WSL2.

```bash
git clone https://github.com/rushabh31/ennead.ai.git
cd ennead.ai
./ennead paper
```

It asks for your paper key (nothing shows while you paste), builds and starts the desk (the first build takes several minutes), and prints a sign-in link. Then:

```bash
./ennead status   # is it running and healthy
./ennead logs     # watch it
./ennead open     # a new sign-in link
./ennead stop     # stop it; your data is kept
./ennead help     # every command
```

Live trading is off unless you run `./ennead live` and then unlock it yourself in the app. Alpaca live has never been exercised against the real service.

## Documentation

Read it online at **[rushabh.info/ennead.ai/docs](http://rushabh.info/ennead.ai/docs/)** (published from `main` by GitHub Pages). The source is in [`apps/docs`](apps/docs). It is built with Fumadocs, styled in the Ennead theme, and runs to 74 pages: architecture, the agent crew, the trading engine, the ledger, live-trading gates, the API reference, operations and development.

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

## License

[MIT](LICENSE). Research software: no outcome is guaranteed, and nothing here is investment advice.
