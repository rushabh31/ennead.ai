# Market data, news and wall-clock runs (BE-MARKET)

## Phase 4 status (2026-12-01, BE-MARKET4)

Built and tested against local mocks only. Nothing has run against real Alpaca, paper or live.

- **Market proposals (`storage::market_proposal`).** When the scoring source qualifies a pair, the server builds the proposal from the run's own snapshot (`run.created` payload `snapshot.terms`) and sends it through the same decision path as any run (`decisions::submit_server_proposal`, then T1). The production source is still `NoCalibration`, so a real run abstains with `NO_MODEL_SUPPORT`. `AppState::scoring` can be replaced only in code, by tests.
  - The entry limit is the latest ask. The manifests define no other entry rule.
  - Exits are resolved from `relative_exit` at that limit.
  - Sizing uses `risk::size_long` and the fixture gates (`research::assess_sized`).
  - The modelled inputs are documented in the module: liquidity cap, issuer cap, stress exit, 4 executions, no model cost.
  - Decision expiry is wall clock: `as_of` + 60 s.
  - An unpriceable quote abstains the run with `NO_EXECUTABLE_QUOTE`.
  - A Market run never routes to the simulator.
- **Live accounts.** There is no blanket refusal any more. The live gate decides when the decision is created and again in T1.
- **Relative exits through the position's life.** At every entry fill the episode's policy is resolved again from the actual fills. The stop never drops below the approved stop. The supervisor reads closes of ingested bars.
- **Wall-clock driver.** `storage::clock::market_tick` and `driver::market_step` handle the session-minute bar, wall-clock decision expiry and the session close. The Alpaca live worker drives the live book (`clock::account_work_in`).
- **API and CLI.**
  - `RunDto.run_source` and `market_symbol` are present for Market runs.
  - `StartRunRequest.fixture` is required only for fixture runs.
  - New commands: `deskctl market universe set|show`, `market status`, `market poll-once`.
- **End-to-end proofs.** `tests/acceptance/tests/market_proofs.rs` covers paper, live and abstain.

Research roles on Market runs (FIX3-NEWS, 2026-12-01). Tested against loopback mocks and stub providers only:
- **Start.** A Market start pins its book's published model profiles, as a fixture run does. It also enqueues the research worker (`run.start`).
- **News analyst.** It is the only role that calls a model on a Market run. It reads the vendor news whose refs the run's snapshot pinned at start, as bounded, escaped `<untrusted-evidence>` data that keeps the `vendor_reported` label.
- **Other roles.** Each one gets a "No model call: <reason>" line at start, in its lane and in the transcript:
  - the coordinator: the server fixes the plan;
  - the technical analyst: there is no Market feature tool;
  - the quant researcher, strategy selector, challenger and portfolio planner: their tools are fixture-only, or the server decided this at start;
  - the position monitor and outcome reviewer: not on Market runs yet.
- **Research tools.** `score`, `size-preview` and `scenario` refuse a Market run (409).
- **What the desk refuses from the worker.** On a Market run it refuses `abstainRun` and `submitProposal` (409), and role events from any role but the News analyst (422). Role output is commentary only: the proposal, its digest and the abstain outcome are the server's, with or without the roles.
- **Charges.** A real call's model charge is journaled once and appears on the Market receipt.
- **Default setup.** The default setup runs no model on Market runs. The seeded profiles use the fixture provider, which has no recording for a Market run, so the News analyst's lane says so. The News analyst runs only with a real-provider profile and a worker started with `--provider profile|live`. If the worker runs in fixture mode against a real profile, it records that reason through `recordNoModelCall`.
- **Never exercised** against the real Alpaca news API or a real LLM provider.

Not built:

- Receipts for Market runs: `settle_receipt` writes none, and the trace, executions and ledger are the record.
- The `RunSnapshot` view of a Market run: it returns a precise 409, because `runs_room` needs a market input.
- Requote of a Market decision: refused, and the user starts a new run.

## Phase 3 status (2026-12-01)

Built and tested (mock servers or direct writes only):

- **Migration 0015.** A Market run has no fixture: `market_symbol` and `market_connection_id` are set exactly when `run_source` is `market`. `run_clock.bar` runs 0..389 on a wall clock and 0..23 otherwise, and `trace_event.display_bar` runs 0..389. A trigger checked at commit refuses `market` without a wall clock. Existing owners get the `live:unlock` scope.
- **Fixture readers.** The six fixture readers refuse a Market run with a precise error. `runs_read` returns `fixture: null` for it.
- **Reference data.** `strategies/market/*` is loaded as reference data. Fixture selection, snapshot pins and the strategy list filter on `research::FIXTURE_VERSIONS`.
- **Scoring source.** `storage::scoring` provides `NoCalibration` as the default and `FixtureScoring`.
- **Market run start.** `storage::market_runs::start_market_run`, exposed through `POST /v1/mandates/{id}/runs` with `run_source = market`. It needs the regular session to be open and fresh data, and it builds its snapshot from ingested data. It always abstains with the reason in the transcript:
  - With no calibration the reason is `NO_MODEL_SUPPORT`.
  - With a qualifying calibration it is `MARKET_PROPOSAL_UNAVAILABLE`.

Not built:

- Market proposals from relative exits, and position supervision from the resolved exit policy.
- The wall-clock driver.
- The deskctl subcommand.
- The research graph wiring for Market runs (built later, see Phase 4 status: FIX3-NEWS).
- Both end-to-end proofs.

## Phase 2 status (2026-11-30)

Built and tested (mock servers only):
- `workflow_run.run_source` (migration 0014). It is frozen after start by a trigger, and the
  admission T1 gate, decision creation and the worker's send check all read it. Anything
  unreadable counts as `fixture`.
- A live decision is created only if the live gate would admit it now.
- Automatic live entries go through the gated accept (`automatic = true`).
- Live mandates are bounded by the live-access limits in sizing, in the gates and in the daily
  loss ceiling. If no limits are saved, the bound is zero.
- At send time, a Market entry is held without fresh data (`local:stale_market_data`).
- Ingest is registered in the worker. Live data needs `DESK_LIVE_TRADING=enabled`.
- `features::compute_from_bars`.
- `routes/market.rs`: written, but it is not compiled until `routes/mod.rs` registers it.
- The research worker's `market_news` module: bounded, quoted, keeps the `vendor_reported` label.

Not built: Market run start, wall-clock run clock and driver, the scoring-source interface, and
the two end-to-end proofs.
- `workflow_run.fixture` is `NOT NULL` with a CHECK, and six readers parse it.
- `run_clock.bar` is capped at 23.

A Market run needs these changed before it can exist. Even then it would abstain with
`NoModelSupport`, because no calibrated scoring source exists for real symbols.

Status: Phase 1 is built: pure logic, storage, clients and the ingest loop, all tested against local mocks. Phase 2 (wiring into run start, the session driver, the research worker and the API) is not started. **None of this has been run against the real Alpaca data or news API.** The tests use a local mock server that answers in the documented shapes. They show the code matches our reading of the docs, not that it works against Alpaca.

## What is and is not real
| Real (Phase 1) | Not real |
|---|---|
| Latest quotes and trades, closed 1-minute bars, `/v2/clock` and `/v2/calendar` from Alpaca, polled (no websocket, see below) | Issuer-confirmed news. Nothing here can mark an item `issuer_confirmed`, and the database CHECK refuses that value. |
| Alpaca news headlines (`GET /v1beta1/news`), labelled `vendor_reported` | `event_surprise` on Market runs: EPS actual and consensus come only from fixture payloads, so Event continuation abstains on Market runs (`feature_unavailable:event_surprise`) even when its news policy accepts vendor news |
| Staleness worked out at read time from the venue timestamp and wall `now` | Strategy exits for real symbols: every manifest has absolute fixture prices (stop `49.50`, scale-out `50.75`). A real symbol needs relative exits, which Phase 2 has to decide. |
| Session open/close from the venue calendar, with the UTC offset taken from the venue clock | Features from ingested bars: `features::compute` takes a `SessionFixture`, so the Phase 2 adapter is still to come (see `market::session_bars`) |

Polling, not streaming: the workspace has `tokio-tungstenite`, but the Alpaca data stream needs its own auth, subscription and reconnect protocol, which we can't check without the real service. Polling at a configured interval (default 5 s) with REST is simpler to test and fails safe, because a dead poller shows up as stale data.

## Data model (migration 0013, all tenant-scoped with RLS)
- `market_universe(tenant, connection, symbol, enabled, max_quote_age_ms)`: the per-connection allowlist. Symbol CHECK `^[A-Z]{1,5}([.][A-Z]{1,2})?$`, so `SYN:*` can never be listed. Market runs use it in place of `DESK_ALPACA_SYMBOL_MAP`, which stays for fixture runs on Alpaca paper. The API writes it and the worker reads it.
- `market_observation(tenant, connection, symbol, kind, venue_ts, received_at, feed, …prices numeric(24,8))`: kind is `quote | trade | bar_1m`, with PK `(tenant, connection, symbol, kind, venue_ts)`. It is append-only (`ON CONFLICT DO NOTHING`, no UPDATE grant). A bar is stored only once it has closed (`start + 60 s <= now`), so a partial minute is never frozen.
- `market_session(tenant, connection, session_date, open_at, close_at, fetched_at)`: absolute instants.
- `market_feed_status(tenant, connection, feed_kind, …)`: the last attempt, last success, last error and failure count per feed. This is diagnostic only: entry decisions never trust it, because a dead loop would leave it "ok".
- `news_item(tenant, connection, venue_id, published_at, updated_at, received_at, headline ≤500, source, url, symbols[], verification)`: PK on venue_id (a later revision of the same article is not taken). Article content is not stored. `verification` is CHECKed to `vendor_reported`.

Grants: `desk_worker` gets SELECT/INSERT, plus UPDATE on session and feed status only. `desk_api` gets SELECT, plus INSERT/UPDATE on the universe. `desk_research` gets nothing: news reaches models only through `/internal/v1` (Phase 2).

## Clock model
- Pure code (`market::{staleness, session, news, policy}`) takes `now` as a parameter. The clients stamp `received_at` from an injected `domain::time::Clock`. Only the binary passes `SystemClock`.
- A Market run's clock is the wall clock. Its decision expiry is `decided_at(wall) + ttl` and is checked in T1 against the same wall clock, and its intent expiry is `wall_now + (decision.expires_at − decided_at)` (plan §0.3, unchanged). Fixture runs keep the sim clock and are untouched. Replays and evaluations stay simulator-only.
- Session hours: `/v2/calendar` gives local `HH:MM`. The UTC offset is taken from `/v2/clock` (`timestamp` for today, `next_open` for the next session). Only those two days can be resolved, and a calendar that disagrees with `next_close` is refused. No timezone table is hardcoded.

## Staleness (the `stale_data` guard reads this)
`storage::market_data::staleness(tx, account, symbol, now)` looks up the account's non-withdrawn connection that lists the symbol, then the newest stored quote `venue_ts`, and gives `market::Freshness`:
`Fresh{age_ms}` when `age <= max_quote_age_ms` (stored per symbol, default 60 000), `Stale{age_ms}`, `NoData`, `ClockSkew{ahead_ms}` when the venue timestamp is more than 2 s ahead of `now`, or `NotAllowed` when no connection lists the symbol. Everything except `Fresh` blocks new entries. A gap is a quote that is too old. Quiet minutes without a bar are not gaps.

## Run lifecycle (Market run, Phase 2 wiring)
1. Start: the account has a market connection and the symbol is in its universe. The session state from `market_session` at wall `now` is `Open` (or the configured `AllowOutside` policy holds), else the run is refused with `outside_regular_hours`.
2. Snapshot: closed bars from the session open to `now` become `market::Bar` (bar index = minutes since open), plus the latest quote and fresh, symbol-matched, de-duplicated news events.
3. Eligibility (`market::policy::market_run_eligibility`): data freshness, session, features the strategy needs that have a real source, and the news policy. Any failure is an abstain with a reason code. No trade is ever advanced on model text.
4. Decision, T1 (with wall-clock expiry), T2 and dispatch as today. The live gate refuses fixture-derived live entries (`run_source = Fixture`). Market runs carry `run_source = Market`.

## News
- Source: Alpaca `GET /v1beta1/news` on `data.alpaca.markets` (OpenAPI `alpacahq/alpaca-docs` `oas/data/openapi.yaml`, read through context7). It is paged by `next_page_token`, uses `start`/`end` in RFC 3339 without fractional seconds, `sort=asc`, and `include_content=false`. The doc contradicts itself on the default `limit` (10 vs 1000) and describes `symbols` in crypto terms, so we always send an explicit small `limit`. Not verified.
- A vendor headline is not proof of an issuer release. Every Alpaca item is `vendor_reported`. It maps to the existing evidence shape as a `Syndication` copy of a derived cluster document (`news-cluster:<first venue id>`), so `resolve_syndication` gives one event per cluster with `confirmed: false`. Strategies need no second code path.
- Before an item can count: it must be fresh (`published_at` within the window, `received_at <= now`), its symbols must intersect the allowlist, and it is de-duplicated. Items about a shared symbol with headline token Jaccard ≥ 0.5 within 30 minutes count once. This is a heuristic.
- Policy: `NewsVerificationPolicy { IssuerConfirmed (default), VendorReported }`. Only a new Event continuation version (`@4`, Phase 2) will declare `vendor_reported`. `@3` and every golden stay byte-identical. Accepting vendor items never relabels them.
- News text is untrusted model input. Phase 2 passes it as quoted, length-bounded data, never as instructions.

## Hosts and credentials
Alpaca serves market data from one host, `data.alpaca.markets`, for paper and live keys alike; we found no separate paper data host. The separation is therefore:
- **Credentials:** paper keys come from `DESK_ALPACA_DATA_PAPER_KEY_ID_FILE` / `…_SECRET_FILE` (default `/run/secrets/alpaca_paper_data_*`), live keys from `DESK_ALPACA_DATA_LIVE_*` (`/run/secrets/alpaca_live_data_*`).
- **Clock and calendar host:** the trading host, `paper-api.alpaca.markets` for Paper and `api.alpaca.markets` for Live.

The data client is GET-only by construction: it never posts, so reading the live clock cannot place an order. **The lead should note this read-only use of the live trading host.** Secrets are sensitive headers and never appear in `Debug` output.

## Failure states
`Stale`, `NoData`, `ClockSkew`, `NotAllowed`, `OutsideSession` and `NoSession` block entries. Feed errors (auth, throttle, 5xx, schema drift) are recorded per feed and retried on the next poll. Throttling waits for `retry-after`. Exits and protective orders are not blocked by stale data; that is the guard owner's call.
