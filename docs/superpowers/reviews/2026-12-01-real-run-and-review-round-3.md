# First real run (Alpaca paper + Groq) and review round 3, 2026-12-01

Eight read-only reviewers (Opus) covered the tree in parallel, and the desk was run for the first time against the real Alpaca paper API and the real Groq API. This file merges both. Earlier rounds: `2026-12-01-end-to-end-findings.md`.

**Scope of the real run.** A throwaway stack per run (databases `desk_it_paper_151851` and `desk_it_paper_154106`, never `desk_dev`), `DESK_LIVE_TRADING` unset, worker `--gateway alpaca-paper`, fixture `earnings-session` with `SYN:KITE` mapped to SLB. The Rust binary was `target/lead/debug/deskctl` built at 14:59, older than the uncommitted `crates/storage` edits of another session; the Python worker was the working tree. **Alpaca live has still never been exercised. Market runs, market-data ingest and news ingest were not exercised against the real service.**

## What ran

| Run | Research | Result at Alpaca paper | Desk books |
|---|---|---|---|
| R-1042 (db 151851) | fixture provider | buy 40 SLB @ 49.77, sell 25 + 15 @ 49.74; cash 100000.00 → 99998.80 | receipt final, 8 executions, basis 1990.80, proceeds 1989.60, cash change -1.20; no duplicate journal keys, all journals balance; **one critical break left open** (A1) |
| R-1043 (db 151851) | Groq, 7 roles | no order: stuck in Researching (G2) | 7 Groq calls final, 0.0044 USD at estimated prices |
| R-1043 (db 154106) | Groq, coordinator + news analyst | no order: abstained on the model's own deadline (G4) | |
| R-1044 (db 154106) | Groq, coordinator + news analyst (2 calls, `chatcmpl-…` ids stored) | buy 40 @ 49.70; stop 40 @ 49.50 placed, replaced to 15, cancelled; sell 25 + 15 @ 49.69; cash 99998.80 → 99998.40 | receipt final, 9 executions, cash change -0.40, no breaks, journals balance |

The paper account ended flat with no open orders. Groq prices in the price table were an operator estimate, not Groq's published tariff.

## Found by the real run

- **A1, critical, confirmed on real Alpaca.** A protective stop sent while the entry is still partly filled is refused by Alpaca as `wash_trade`. After two refusals `protect()` never places a stop again for the run (`crates/storage/src/positions.rs:24, 697-736`). In R-1042, 36 then 40 shares were held with no stop until the exits. The `uncovered_quantity` critical break then stays open after the position is flat and blocks the account (`positions.rs:1474-1484`). The mocks and `market_proofs.rs:440-465` assert the opposite behaviour. R-1044 filled in one piece, so its stop was accepted.
- **G1, major, fixed here.** `response_schema()` sent every provider a schema with a dangling `#/$defs/TapeKind`; Groq refused every call with HTTP 400. Fix in `services/research-worker/src/research_worker/gateway/registry.py`, test `tests/test_response_schema.py`.
- **G2, major, open.** `CONTRACT ISSUE: contracts/schemas/defs.v1.json#/$defs/TapeKind: lists 11 kinds (also the worker's Literal and domain::enums::TapeKind), but the CHECK trace_event_display_kind_check in db/migrations/0006_experience_billing.sql:24 stores only 7.` A real model chose a kind outside the seven; the API answered 500 five times, the job died and the run stayed in Researching. Needs a decision: the server assigns the kind per role (also closes R-F F6), or a migration widens the CHECK.
- **G3, minor, confirmed.** The provider's error body is discarded (`gateway/providers.py:222-228`): all the desk recorded for G1 was "HTTP 400".
- **G4, minor, confirmed.** The coordinator's `deadline_ms` comes from model text; one run abstained "research deadline passed before news_analyst" (`graph/build.py:428-430`).
- **G5, minor.** `paper.technical_analyst` ("does not match the role output schema") and `paper.portfolio_planner` ("cites evidence outside the packet") failed four of four metered tests on `openai/gpt-oss-120b`; the test has no repair turn, so they could not be published and stayed on the fixture provider.
- **G6, minor.** The seeded Groq model `groq-reasoning-demo` is not a Groq model, and a provider edit must keep it listed ("Retain models assigned to published agent profiles").
- **Disproved for limit prices:** Alpaca accepted `limit_price` sent as `50.05000000` (R-A 3).
- **Corroborated:** `deskctl worker --gateway` does not accept `alpaca-live` (binary `--help`), so `deploy/compose.live.yaml:52` cannot start (R-H 1).

## Reviewer findings, de-duplicated (not re-verified unless marked)

Critical
- R-D 1: an order ended as cancelled from the venue status while `filled_qty` exceeds the booked quantity; the late fill opens a position on a terminal run that nothing supervises (`storage/dispatch.rs:1830-1871`, `positions.rs:1793-1844`).
- R-A 1 / R-D 2: the wash-trade refusal (A1 above, now confirmed); also applies to exits sent while the entry cancel is pending.
- R-A 2 / R-E 3: the reverse symbol map renames venue positions when a mapped ticker is also traded by a Market run; stop target becomes 0 and sells are capped at 0 (`brokers/alpaca.rs:828-831`, `storage/reconcile.rs:440-446`).

Major
- R-E a / R-G 1: production scoring is `NoCalibration` (`desk-api/src/lib.rs:56`), so every Market run abstains and the live path can never place an entry. Decision for the owner.
- R-B 1 / R-H 6: restore brings back a revoked live unlock and leaves live exits without egress (`deskctl/src/compose.rs:284-290`).
- R-H 1: live worker cannot start in Compose (corroborated above).
- R-G 4 / R-H 2: health report hard-codes `mode: paper`, `egress.live: disabled` (`routes/admin.rs:122-137`). CONTRACT ISSUE on `HealthReport`.
- R-G 2: in worker mode a failed Alpaca probe still stamps the broker read, so Test connection and the routing switch pass with bad keys (`account-worker/src/lib.rs:1017-1048`).
- R-G 3: `PUT /market-universe` on the live connection needs no `live:unlock` and does not re-lock.
- R-D 3: an order can stay `submitting` until restart if recording the outcome fails. R-D 4 / R-A 5: an unknown entry with a 404 lookup is never resolved. R-D 5: a cancel with unknown outcome is dropped. R-D 6: flatten refused forever once a held run reaches its last bar. R-D 7: takeover recovery is all-or-nothing. R-D 8: a stop that never reaches the venue raises no page.
- R-C 1: FIFO lot matching across runs loses realized P&L on per-run receipts. R-C 2: re-activating a mandate resets its allocation. R-C 3: quarantined fills never reach the ledger. R-C 4: GO LIVE can leave zero cash after a pre-unlock model charge.
- R-E 1: news requests send `limit=1000` (Alpaca allows 50). R-E 2: Market runs ignore `allowed_symbols`. R-E 4: quiet IEX symbols read stale. R-E 5: universes over 100 symbols fail. R-E 6: bar backfill can exceed the data rate limit.
- R-F F1: 429/5xx from a model provider never retried. R-F F2: provider-side schema rejection bypasses repair. R-F F3: reasoning control per provider type. R-F F4: editing a provider retargets published profiles with no re-test. R-F F5: `display.bar` up to 389 accepted by the worker, refused above 23 by the server.
- R-A 4: streamed fill price may be the order average. R-A 6: any foreign open order becomes a critical break.
- R-H 3: a row's Flatten flattens the whole account. R-H 4: success toasts ahead of the server. R-H 5: cancel disabled for a partly filled entry.

Minor: R-A 7-12, R-B 2-6, R-C 5-7, R-D 9-12, R-E 7-10, R-F F6-F14, R-G 5-11 (four more CONTRACT ISSUE lines), R-H 7-14. Full text is in the session transcript of 2026-12-01.

## Left behind
- Databases `desk_it_paper_151851` and `desk_it_paper_154106` (drop with `dropdb`).
- Uncommitted: `services/research-worker/src/research_worker/gateway/registry.py`, `services/research-worker/tests/test_response_schema.py`, this file.
