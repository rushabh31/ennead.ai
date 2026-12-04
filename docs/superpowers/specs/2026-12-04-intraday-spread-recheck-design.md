# Intraday spread re-check (paper)

Date: 2026-12-04. Owner request: "write up the intraday spread re-check and build it", option A chosen
("jump the queue": the 5-a-day new-symbol cap stays, re-checked symbols go first).

## Why

The daily discovery scan skips a symbol as `SPREAD_WIDE` when its measured full spread (2 x the median half
spread of historical IEX quote samples at 10:30, 12:00 and 15:00 ET over the last 5 sessions) is above the
policy's `max_spread_bp` (10). On 2026-12-04 that skipped 78 of 147 symbols (median measured 46 bp). IEX
quotes overstate spreads for many names, and a five-session median can lag a name whose spread has
tightened. The owner wants a second look on recent live quotes so a name that trades tightly now is not
left out for days.

## Goals, non-goals, anti-goals

- **Goal.** During a paper connection's session, re-measure the spread of today's `SPREAD_WIDE` symbols on
  the last hour of Alpaca quotes. The next daily scan treats a symbol whose re-check passed as passing the
  spread filter, and ranks it first among new symbols for the `max_new_per_day` cap.
- **Non-goals.** No same-day trade on a re-checked symbol (it still needs history, a calibration and an
  edge; the cap was already used by the morning scan). No change to the cost a calibration assumes, to the
  run-time spread gate, or to any live path. No SIP feed. No new UI.
- **Anti-goals.** A quiet hour must never make a strategy look cheaper: calibration keeps its own
  multi-session spread cost model, and every run still checks the live quote's spread before entry. Live
  connections are never re-checked. No score is invented.

## Approaches

1. **Record re-checks; the next scan reads them (chosen).** An append-only table of re-check results; the
   morning scan merges the newest measured re-check into the spread check and the cap order. Keeps the
   one-scan-per-day rule (`UNIQUE (connection, session_date)`) and the pure filter testable.
2. Calibrate passing symbols immediately, intraday. Rejected: the cap is spent by the morning scan, so under
   option A nothing could be calibrated until the next day anyway, and it would add a second calibration
   path.
3. Re-run the whole scan intraday. Rejected: breaks the one-scan-per-day rule and repeats ~150 symbols of
   venue calls every hour.

## The design

**When.** The account worker's discovery tick, for a **paper** connection with discovery on, once the day's
scan exists: at most once per hour, from 10:30 to 15:00 ET (slots 10:30, 11:30, 12:30, 13:30, 14:30), while
the session is open. One re-check per (connection, session date, slot); single flight under the existing
scan lock.

**Which symbols.** Today's scan's candidates with `reason_code = 'SPREAD_WIDE'`, in scan rank order, at most
10 per re-check (a symbol that already passed today is not re-checked). About 10 x 12 = 120 quote calls an
hour.

**Measurement.** `AlpacaDataClient::sample(symbol, at, feed)` (one minute of quotes) at 12 instants, every
5 minutes over the last hour. Full spread = 2 x the median half spread, when at least 9 instants returned a
valid quote; otherwise no result (fails closed, counts as not passed). Same rate-limit retry as the daily
sampler.

**Record.** Migration `0049_spread_recheck.sql`: `desk.discovery_spread_recheck` (tenant, connection,
session_date, slot, symbol, checked_at, spread_bp numeric(12,4) NULL, samples int, passed bool), primary key
(tenant, connection, session_date, slot, symbol). Append-only: RLS tenant scope; `desk_worker` SELECT,
INSERT; `desk_api` SELECT; no UPDATE or DELETE for anyone. Mirrored in `contracts/db/schema.sql`.

**Use by the next scan.** For each symbol, the newest **measured** re-check (non-null spread, latest slot) from the most recent session
date before the scan's date; it counts only when that spread is at most `max_spread_bp` at scan time. A
later wider measurement therefore overrides an earlier pass (stricter than reading the newest pass). `market::discovery::SymbolFacts`
gains `recheck_spread_bp: Option<Decimal>` (serde default). In `select`:
- the spread check passes when `spread_bp <= max` **or** `recheck_spread_bp <= max`; the stored candidate's
  `spread_bp` stays the multi-session number;
- survivors sort pins first, then re-checked, then dollar volume descending, then symbol, so re-checked
  symbols take the new-symbol slots first. The cap is unchanged.

**Live.** Live connections are never re-checked, and the scan reads re-checks only for a paper connection.
D2 (a live universe addition needs a person-approved calibration) is untouched.

## Tests (written first)

- `crates/market/tests/discovery.rs`: a passing re-check lifts `SPREAD_WIDE`; a failing one does not; a
  re-checked new symbol takes a cap slot ahead of a higher dollar-volume one; pins still first.
- `crates/calibration` (cost): the re-check spread needs 9 samples, one session is enough, 2 x median.
- `crates/storage/tests`: record and read re-checks as `desk_worker`/`desk_api`; tenant isolation; no
  UPDATE/DELETE; the scan reads only the most recent earlier session's newest measured row.
- `services/account-worker`: the slot schedule (pure); `run_recheck` measures at most 10
  `SPREAD_WIDE` symbols in rank order, fails closed on a quote error, and skips today's passes.

## Left to the builder

Exact module placement, log lines, and the docs paragraph in
`apps/docs/content/docs/trading/candidate-discovery.mdx`.
