# Build status, 2026-11-30 (Ennead wave: UI re-port, live access, market data)

Nothing is committed. Earlier waves: `plans/integration-notes.md`, `reviews/`. Ownership of this wave: `plans/ownership.md` (last table). Design and decisions: `plans/2026-11-30-ennead-mapping.md`.

## What is built
- **v1 desk (earlier waves):** research roles propose, Rust scores, sizes, gates, executes on the simulator or Alpaca paper, supervises and books into a balanced ledger; receipts, replays, reconciliation, backup/restore, Docker packaging.
- **Two books in one UI:** runs, summary, orders, receipts, mandates and performance of the live account are readable while it is locked (`Me.accounts[].readable`); `enabled` stays the live-entry flag.
- **Live access (B2):** `GET /v1/live-access` plus the five steps (broker, paper proof, limits, authority, typed GO LIVE) and revoke; owner scope `live:unlock` (revoke also accepts `risk:pause`). Every layer fails closed: DB CHECK on `desk.account`, T1 gate `LIVE_DISABLED`, API 403, worker gateway allowlist, and a fresh readiness read at send time.
- **Alpaca live venue:** `AlpacaVenue::Live` with fixed hosts, its own key files, a separate `alpaca-live` worker gateway that refuses to start without the flag. Robinhood live stays refused.
- **Safety controls (B3):** per-account guards (daily loss, stale data, agent timeout, uncovered, authority expiry; in the live book stale data, uncovered and authority expiry cannot be switched off), bulk cancel of working orders.
- **Model routing (B4):** model catalog with cost levels, routing summary, presets (balanced, frugal, deep), stage, discard all, all-or-none publish, per-role draft discard (`DELETE /v1/model-profiles/{id}/draft`).
- **Agent Room projection (B5):** crew, lanes, phases, votes, dissents, trade plan, quote and per-bar series, position by bar, trade entry and the Ennead transcript (Plan, Dissent, Asked, Answered; role -2 = You) on `RunSnapshot`; journal marks, flatten estimate and cancel leaves; candidate validity and per-pair notes; equity anchor; per-strategy costs.
- **Market data (BE-MARKET, next phase in progress):** Alpaca market-data and news adapters, ingest in the worker (`DESK_MARKET_DATA`), per-connection market universe and feed status (`/v1/connections/{id}/market-universe`, `/market-feed`), the research worker's labelled news read (`/internal/v1/market/news`, always `vendor_reported`), Market runs (`run_source`), market-only strategy versions (`strategies/market/*`, unvalidated research versions). Research roles on Market runs (FIX3-NEWS): only the News analyst calls a model. It runs only with a real-provider profile and the worker in `profile`/`live` mode. The default setup (fixture provider) runs no model on Market runs. Every other role's lane says why it makes no call. Role output never changes the server's proposal or abstention. Never exercised against a real news API or LLM provider.
- **Ennead UI:** `apps/desk-web` port of the Ennead mock (PAR-FINAL, in progress).

## Verified, and how (BE-INTEG, whole tree, `CARGO_TARGET_DIR=target/be-live`)
- Per crate `cargo test -p <crate> --locked`: domain, market, features, risk, execution, sim, ledger, brokers, strategy, storage, account-worker, desk-api (all areas plus skeleton), deskctl. Counts are in the BE-INTEG report; nothing ignored.
- `cargo test -p acceptance` (end to end against a real Postgres, the API in-process and a worker process on the simulator), including the two pins below.
- Two seed-42 replays produce identical economic events, and the earnings receipt equals the fixture's expected receipt (acceptance `journeys`: `replay_determinism`, `seeded_approval_full_trade`; `fixtures/earnings-session/check_receipt.py` via `make contracts`).
- `make contracts`; `tests/contract/openapi_conformance.py`: 108/108 operations with a validated 2xx, `unlockLiveAccess` by a validated example only (see below).
- Research worker: pytest, ruff, mypy.
- `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -D warnings` clean (one cargo manifest warning: unused `market` dependency of `crates/sim`).

## Never run against a real service
- **Alpaca paper:** mock/wiremock only (fee format and activity ids assumed). `up` with the paper-broker overlay has never been run.
- **Alpaca live:** never exercised against the real service, not even a read. No automated test reaches a real Alpaca host; the unlock read and the live order path are tested only against loopback mocks.
- **Alpaca market data and news:** recorded/mocked responses only.
- **LLM providers:** fixture provider and hand-written recordings only.
- Robinhood MCP (tool names are placeholders), amd64 runtime, Linux host.

## Turning live trading on (runbook)
A live order routes only when all of these hold; any missing or unreadable one refuses with `LIVE_DISABLED`:
1. **Operator flag:** `DESK_LIVE_TRADING=enabled` (exactly) on the API and on the live worker. Default unset = off.
2. **Five steps done and unlocked:** broker (Alpaca live), paper proof (at least one closed paper trade with a final receipt), limits, authority, then GO LIVE typed in the app. Any later change to broker, limits or authority re-locks.
3. **Authority current:** not expired (`session` ends 16:00 New York time; `7d`, `30d`) and not revoked.
4. **Connection:** the live account's active connection is Alpaca live.
5. **Market run:** the run takes real quotes (`run_source = market`, `DESK_MARKET_DATA=live` on the live worker). Fixture runs never route live.

How: put the live order keys and live data keys in files named in `deploy/.env` (`deploy/env.example`), set the flag, then `docker compose -f deploy/compose.yaml -f deploy/compose.live.yaml --profile live up -d`, and complete Go live in the app. Use the smallest limits; this path has never touched the real service.

Key scope (finding V-14; documentation only, `deploy/.env` and `deploy/secrets/` were not read or changed): the API reads the live venue only at GO LIVE (`GET /v2/account` and `GET /v2/account/configurations`, through `DESK_ALPACA_LIVE_KEY_ID_FILE` / `DESK_ALPACA_LIVE_SECRET_FILE`) and never submits, replaces or cancels an order. Only the live account worker sends orders. So the API container needs read-only account keys at most. Use read-only keys if the broker issues them. If it does not, at least keep the API's key files separate from the worker's so that each set can be rotated or withdrawn on its own. `deploy/compose.live.yaml` currently gives the API container the live order keys. Narrowing that is an operator change that has not been made yet.

After revoke or expiry: new entries stop at once. Protective stops, exits, cancels and a user flatten of an open live position still route while the flag is on and the connection is Alpaca live. Positions are never sold by revoke.

With the flag off the live worker does not start, so nothing is sent: an open live position then relies on the protective stop resting at the broker.

## Known gaps
- `unlockLiveAccess` has no recorded 2xx (it needs a real Alpaca live account read); its response shape is covered by the other five live-access operations and a validated example.
- The SSE stream and `RunSnapshot.events` carry the stored events (their kinds match `fixtures/earnings-session` `expected_tape`); the Ennead vocabulary is only in `RunSnapshot.transcript`, which the client refetches after each event.
- Earlier gaps still open: symbol mapping for Alpaca is operator-set (`DESK_ALPACA_SYMBOL_MAP`, `DESK_ALPACA_LIVE_SYMBOL_MAP`); the Alpaca switch is one-way after a fill; loss-limit breakers latch only at decision, approval, requote and after a booked fill; fixture runs share one session date; deferred by design: global cells, OIDC/passkeys, webhooks, developer console, signed packages, calibration research, corporate actions.

## Local housekeeping
- `deploy/.env` and `deploy/secrets/` were generated during verification: move aside before the next `deskctl init`.
- `target/<task>/` build caches can be deleted when no agent is building (disk is tight).
