# Exploration watches the shortlist's tested pairs (small change)

Date: 2026-12-04. Owner request ("write up option 2 and build it"), following decision X-1 (the paper-only
exploration lane, `2026-12-03-finding-edge-design.md` section 7).

## Why

The exploration lane exists to trade on Alpaca paper when no pair shows an edge. But the market scan only checks a
mandate's symbols (`discovery::mandate_symbols`): its `allowed_symbols` plus the newest shortlist's `eligible`
candidates, and `eligible` means "showed an edge". A mandate that follows discovery with no allowed symbols, on a
day with no edge (2026-12-04: 147 considered, 3 calibrated, 0 with edge), gives the scan nothing to check, so the
lane can never fire. Found on the first real shakedown; the storage tests set `allowed_symbols` directly, so they
did not see it.

## Goal, non-goals, anti-goals

- **Goal.** A paper mandate with exploration on that follows discovery also watches the newest shortlist's
  candidates that were calibrated but showed no edge, so the lane can pick one when its strategy signals.
- **Non-goals.** No change to how exploration selects or limits a trade (one open position, one entry a day,
  notional at most 200.00, 20 entries, paper only, never evidence). No new UI. No change to live.
- **Anti-goals.** Never widen a live mandate or a mandate without exploration. Never add a symbol that was not
  calibrated (filtered, spread-wide, no data, new-symbol cap). Never invent a score.

## Approaches

1. **Widen `mandate_symbols` when the mandate is in the exploration lane (chosen).** One query change in the one
   function every caller already uses (scan, Market run start, Desk status), so the scan, the run start and the
   Desk agree on what is watched.
2. Widen only inside the scan (`market_scan.rs`). Rejected: the Market run start re-checks `mandate_symbols` and
   would refuse the symbol the scan picked (`SYMBOL_NOT_ALLOWED`).
3. Ask the owner to add `allowed_symbols` by hand. Works today (done for SPY, IWM, MSFT on 2026-12-04) but has to be
   redone as the shortlist changes; kept as the manual fallback.

## The change

`storage::discovery::mandate_symbols`: when the mandate follows discovery **and** `desk.mandate.exploration` is
true, also add the newest scan's candidates with `state = 'skipped'`, `calibration_id IS NOT NULL` and
`valid_until > now`. Excludes still win.

- "Calibrated" is the structural marker (`calibration_id` set), not a reason-code list, so a new support reason
  needs no code change.
- Paper only by construction: `desk.mandate.exploration` is held to paper by the DB CHECK
  `mandate_exploration_paper` (0037), and every later gate (T1 `EXPLORATION_NOT_PAPER`, API, worker) is unchanged.
- No migration, no contract change.

## Tests (written first)

`crates/storage/tests/discovery.rs`: a following mandate with an empty allow-list sees a calibrated skipped
candidate only while exploration is on; an uncalibrated skipped one and an expired one never; excludes still win.

## Left to the builder

Docs line in `apps/docs/content/docs/trading/candidate-discovery.mdx` (the `mandate_symbols` paragraph).
