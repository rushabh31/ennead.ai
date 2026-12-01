# End-to-end review: rules for every reviewer

You are reviewing, not fixing. **Read-only: do not edit, create or delete any file, do not run builds or tests that write outside `target/`, do not start servers.** You may read code, grep, and run `git status`/`git diff` (nothing is committed, so the whole tree is the change). Read `CLAUDE.md` first: its invariants are the standard, especially "Live orders are gated, not banned". Then `docs/superpowers/STATUS.md` and `docs/superpowers/specs/2026-11-30-market-data-and-wallclock-runs.md` (including its "Phase 4 status").

## Context
The desk gained, in one day and by many parallel agents: a gated path that routes an unlocked live account's orders to Alpaca live (real money); real market-data and news ingest; wall-clock "Market" runs with relative exits; a new web UI. Each agent tested its own slice. Two end-to-end proofs pass against loopback mock Alpaca servers (`tests/acceptance/tests/market_proofs.rs`). **Nothing has ever run against real Alpaca.** The owner wants Alpaca paper and Alpaca live to work correctly the first time they are pointed at the real service. Your job is to find what would go wrong: with real money, with the real API's behaviour, under failure, under concurrency, and at the seams between agents' slices.

## How to review
- Trace real paths end to end through the code; do not trust comments, test names or reports. For each claim "X is refused" or "Y happens exactly once", find the code that makes it true and try to construct an input, ordering or failure that breaks it.
- Compare the Alpaca adapters with Alpaca's actual API behaviour as you know it (order lifecycle states, partial fills, replace/cancel races, client_order_id idempotency, rate limits and 429, stop orders and time-in-force, fractional and notional rules, market hours and extended hours, trade-update stream semantics, pagination, clock/calendar, data feed differences). Where the code assumes something the real API does not guarantee, that is a finding. Mark such findings "needs verification against real API" when you are not certain.
- Tests that pass prove little here: also say where a test asserts the wrong thing, mocks away the risk, or where an important path has no test.

## Report (your final message is the deliverable)
A ranked list, most severe first. For each finding:
- **Severity:** `critical` (can lose or misstate real money, send an order that should be refused, double-send or double-book, strand an unprotected position, leak credentials or cross a tenant) / `major` (wrong behaviour a user would hit, or a broken safety net) / `minor`.
- **Where:** file and line(s).
- **What is wrong** in one or two sentences.
- **Failure scenario:** the concrete sequence (inputs, timing, failure) that produces the wrong outcome.
- **Fix:** the smallest correct change, and the test that would have caught it.
- **Confidence:** confirmed by reading the code / plausible / needs verification against real API.
Then: a short list of things you checked and found sound (so the lead knows the coverage), and anything in your scope you could not review and why. Do not pad: no finding is better than a weak one, but do not hold back a real one because it is inconvenient.
