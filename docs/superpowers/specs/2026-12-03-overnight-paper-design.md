# Overnight execution on paper (SW2): design, 2026-12-03

Status: design for review. Nothing here is built. Design only, no code.
Builds on `2026-12-03-finding-edge-design.md` (sections 5.3, 9 Wave 2, 13: the owner chose D-S, both parts).
Runs after wave 1 and SW1 merge. Migration `0039_overnight.sql`.

Not verified, and repeated wherever results are reported: Alpaca live has never been exercised against the real
service. Live Target 2 has never run against real Alpaca. No overnight position has ever been held by this desk on
any venue. Every statement below about how Alpaca paper treats a good-till-cancelled stop over a gap, how long such
an order lives, splits and dividends on paper accounts, and the corporate-actions and calendar paths is from memory
of public documentation. The lead confirms each before the slice that uses it starts.

SW1 is not merged. Where this design depends on the daily engine's rules it says so. If the merged engine differs,
the engine wins and this document is corrected before any slice starts.

## 1. One-screen summary

- **Paper only.** An overnight entry is refused on a live account at the four lock points (section 10). Live
  overnight would be a widening only the owner can state. It is not proposed.
- **Opt-in per strategy version.** Two new optional manifest fields mark an overnight version. Every existing
  version keeps today's behaviour: time stop in minutes, flat before the close, the "held after close" break.
  Fixture runs and the seed-42 digests do not change.
- **Model support is still required.** An overnight run opens only for a (symbol, version) pair with a usable
  daily calibration. The bar is unchanged. If SW1 shows no support, nothing here is built.
- **One run is one trade is one receipt**, even over several days. The run's clock rolls to each new session.
- **The stop rests at the venue** as a good-till-cancelled stop order (already built). The worker checks it at
  every session open. The worker being down overnight leaves the position on that stop.
- **Exits are counted in sessions**, not minutes, and decided on completed daily bars, as the daily engine does.
- **Gap stress** uses the symbol's own worst overnight drop, with a 10% floor, and caps the size.
- **Corporate actions: never hold through an ex-date** (split or dividend) in this version. No share or price
  adjustment code and no ledger change. Anything that slips through opens a break; nothing is auto-adjusted.

## 2. What is in the code today (read 2026-12-03)

| Piece | Where | Today |
|---|---|---|
| Overnight gate | `storage::decisions::policy_context`, `risk::policy` (`OVERNIGHT_EXPOSURE`) | A Market run forces `policy.overnight_exposure = false` and refuses an entry whose time stop passes the last full bar |
| Time stop | `execution::exit_resolve` | `entry_bar + time_stop_after_entry_minutes`, clamped to `session_close_bar` |
| Close flatten | `storage::positions` (`Rule::SessionClose`, `market_flatten_bar`) | Every held Market position is sold from the last full bar |
| Held after close | `storage::positions::held_after_close` (V-13) | Critical `position_mismatch` break, exit retried each minute |
| Stop order duration | `storage::positions::stop_time_in_force` | `gtc` for a Market position where the venue offers it (Alpaca does; the simulator offers `day` only) |
| Stop intent expiry | `storage::positions::insert_reducing` | `clock_timestamp() + 24 hours` |
| Run clock | `desk.run_clock`, `storage::clock::market_tick` | One session: `bar` = minute since `session_start`, capped at `last_bar` (389), never goes back |
| Stress | `storage::market_proposal` | Stress exit = stop minus one more stop distance |
| Halts | `storage::market_data::halted` | A halted quote is stored as not executable; data goes stale; entries are blocked |
| Corporate actions | none | "No adapter operation expresses them" (`brokers::conformance`) |
| Live strategy rule | `storage::live_access::check_strategy` | Any person-approved version with a `market` run source |

## 3. How a version becomes an overnight version

Two optional manifest fields (schema `strategy-manifest.v1.json`; absent means today's behaviour, and absent fields
are not serialised, so existing manifest digests do not change):

- `session_rules.hold_overnight: true`
- `relative_exit.time_stop_after_entry_sessions: N` (integer, 1 to 10)

Manifest load refuses a version that has one without the other, or that has `hold_overnight` with
`time_stop_after_entry_minutes` other than 0, or with a `chandelier` block (it needs minute bars). A malformed
value is a load error, never a default.

`relative_exit` still requires `scale_out` and `trailing_exit`, the resolved `ExitPolicy` always carries both, and
`risk::negotiate` reads both. So an overnight manifest keeps them, and section 5 evaluates them on daily closes.
Whether the daily engine simulates them is lead question L-3.

**Turning it on.** The mandate policy already has `overnight_exposure` (in the API contract and the web mock's
book handler). The Ennead_10 reference has no control for it, and the UI is an exact copy, so this design adds
none: when a person saves a **paper** mandate that pins an overnight version through the existing form, the server
sets `overnight_exposure = true`; when the last overnight version is unpinned it is set back to false. Pinning the
version is the person's consent (owner question ON-5). On a live mandate the same save is refused (section 10).
The mandate's existing limits (positions, gross exposure, issuer concentration, orders per day, stress limit,
daily loss) all apply unchanged.

**Dependency on SW1 (lead question L-1).** `daily-reversal@1` and `relative-strength@1` are written by SW1 without
these fields. Adding them changes the manifest digest. Either the lead lands the two schema fields before SW1
merges so `@1` carries them, or SW2 ships `@2` of each (same parameters) and recalibrates. A calibration is
stored with its `manifest_digest` and reads as unusable when the digest changes (`storage::calibration`), so it
never carries over. Today (2026-12-03) the SW1 files exist as stubs only.

## 4. Entry

- **When.** The daily engine enters at the next open after the signal day. The desk has no auction orders (finding
  edge 5.4), so the scan starts overnight runs in an entry window from 2 to 15 minutes after the regular open, on
  the wall clock, inside the open session, exactly as a Market run starts today.
- **Signal.** Computed from stored daily bars up to and including the prior session. If the prior session's daily
  bar is not stored, the run abstains (`feature_unavailable:daily_bar`). Nothing from today's partial session
  feeds the signal.
- **Order.** The existing marketable limit from the latest ask, order duration `day`. Same sizing, spread,
  freshness and slippage gates. An entry not filled inside the window is cancelled; it never rests overnight.
- **Model support.** Scoring is `StoredOrNone` as today. An overnight version is scored only from a daily-method
  calibration (`calib-d@1`), an intraday version only from `calib@2`. Any mismatch is `NO_MODEL_SUPPORT`.
- **Named gap against the engine.** The engine fills at the official open print; the desk fills a few minutes
  later at the ask. Each receipt records the difference to the open in bp. The calibration monitor already
  suspends a pair whose realized trades fall short.
- **Portfolio shape.** `relative-strength@1` is not a basket. Each symbol is its own run and needs its own
  calibration with support. "Top names of the peer group" is the entry signal for one symbol. The mandate's
  position limit bounds how many are held. No weights, no rebalance orders.
- **Exploration lane.** Never overnight. A run with `lane = exploration` refuses an overnight version.

## 5. Exit policy in sessions

The resolved `ExitPolicy` gains one optional field, `time_stop_session: u32` (sessions after the entry session;
absent and not serialised for every intraday policy). When it is present:

| Rule | Overnight version |
|---|---|
| Protective stop | Native stop resting at the venue, good-till-cancelled (section 6) |
| Stop breached | Unchanged: a fresh bid at or below the trigger during the session sells at once |
| Session-close flatten | **Off.** `Rule::SessionClose` is not applied |
| Time stop | Due once `sessions_held >= time_stop_session`; sent as a market order in the first minutes after that session's open |
| Signal exit | Only if SW1's signal exposes an exit condition; then the supervisor calls the same pure function on completed daily bars, once per session after the open |
| Scale-out, trailing exit, Target 2 | The same level rules, checked once per session on the prior completed **daily** close, sent after the open. Only if the daily engine simulates them (L-3) |
| Chandelier trail | Not allowed in an overnight manifest (section 3) |

`sessions_held` counts regular sessions from the venue calendar: the entry session is 0. Weekends, holidays and
half days come from the calendar, never from counting 24-hour periods. `time_stop_bar` stays in the struct (set to
the entry session's close bar) and every reader checks `time_stop_session` first. The readers to change are listed
in section 12.

The exact exit timing (next open after the Nth close, as written here) must match `crates/calibration/src/daily.rs`.
A parity test feeds the same daily bars to the engine and to the supervisor's rule and compares the exit session.

## 6. The stop across the gap

**Decision: the stop rests at Alpaca paper as a plain `stop` order, `gtc`. It is not worker-managed.**

- A worker-managed stop protects nothing while the worker is down, and markets move overnight. The manifests
  already say `requires_native_protection: true`.
- A plain stop (not stop-limit) fills at the market after a gap through the trigger. That is the loss the daily
  engine models ("gaps filled at the open") and the loss the gap stress sizes for. A stop-limit could be left
  unfilled below its limit.
- An overnight entry is refused (`OVERNIGHT_EXPOSURE`) on any venue whose capabilities lack `gtc` or a native
  stop. Today that leaves Alpaca paper only. The simulator stays intraday.
- **Stop intent expiry.** The stop's intent expiry is wall clock, as the plan requires. For an overnight run it is
  set to the end of the last allowed session plus one day, not 24 hours, so a working stop is never treated as
  expired on day 2. A test proves a working `gtc` stop survives 24 hours on the books.
- **Checked at every session open.** The worker confirms one working stop for the full held quantity at the
  policy's trigger (`storage::reconcile::missing_stops` exists). A missing, expired or wrong stop is re-placed by
  the existing protection path and opens a break. Entries are blocked until it resolves.
- **Unverified:** whether Alpaca paper triggers a resting stop at the open after a gap as the real venue would,
  and how long a `gtc` order lives (holds here are at most 10 sessions). First paper run: watch one stop over one
  night before any more runs start (section 14).

## 7. Gap stress and size

Today the stress exit is one extra stop distance below the stop. That assumes a continuous market. Overnight:

- `g` = the largest one-night drop (prior close to next open) in the symbol's stored daily bars, split-adjusted,
  at least 250 sessions, never less than 10%. Fewer than 250 sessions: the entry is refused
  (`feature_unavailable:gap_stress`).
- Stress exit = the lower of today's rule and `entry limit x (1 - g)`. `Decimal`, 2 dp, a pure function with a
  test vector. Nothing is fitted or tuned.
- The existing gate (`stress_loss <= stress_limit`) stays. In addition the size is capped:
  `floor(stress_limit / (expected entry - stress exit))` in whole lots, reported as a new binding `stress`. So an
  overnight position is sized by its gap loss, not only by its stop loss.
- Cash account, long only: no margin, no borrow, no financing cost to book.
- Leveraged and inverse funds are excluded from overnight versions by a fixed list in Rust. A fund missing from
  the list is still sized by its own gap history, which is large.

## 8. Corporate actions and halts

**Decision for this version: the desk never holds through an ex-date.**

- **Source.** A daily read of the venue's corporate-action announcements for held and watched symbols, stored in
  `desk.corporate_action` (`tenant_id`, `connection_id`, `symbol`, `kind`, `ex_date`, `read_at`; tenancy as the
  other market-data tables keyed by connection). Path and coverage unverified.
- **Entry.** Refused (`CORPORATE_ACTION`) when a split, reverse split, spin-off, merger or cash dividend has an
  ex-date inside the planned hold plus one session. Refused too when the source was not read today: unknown
  fails closed.
- **Held.** If an action with an ex-date on the next session appears, the position is sold from the last full bar
  of today (the existing flatten path, rule name `corporate_action`).
- **Why so blunt.** It needs no share or stop adjustment, no dividend booking and no ledger change.
- **The cost is not small.** The daily engine uses adjusted bars and holds through these dates. A quarterly
  dividend payer (most of the S&P 100, and the index funds) has about 63 sessions between ex-dates, and the rule
  blocks an entry on `N + 1` of them: about 10% of entry days for a 5-session hold, about 17% for 10. Those
  trades are in the calibration and never taken by the desk. Visible on the receipt (exit rule
  `corporate_action`) and in the abstain reason. Owner question ON-1.
- **If one slips through** (late announcement, missed read): the reconciler sees shares or cash that differ from
  the books. It opens a critical break and blocks entries. It never adjusts quantity, stop or cash by itself. A
  person disposes of the break.
- **Halts.** No new logic for entries: a halted symbol has no executable quote and is already blocked. For a held
  position the stop stays resting, a due exit is retried every minute (existing), and an alert goes out once
  ("held symbol halted"). A halt that lasts over a close is simply carried: the session count goes on, the exit
  goes at the first executable quote. A reopening gap is what the gap stress is for.

## 9. Supervisor, clock and reconciler

**The clock rolls.** A run keeps one `run_clock` row. New append-only table `desk.run_session` (`tenant_id`, `run_id`, `environment`, `session_no`, `session_date` in New York,
`session_start`, `last_bar`; key `(tenant_id, run_id, session_no)`), RLS as every private table. When a regular session opens and the
run holds shares, one transaction inserts the next `run_session` row and sets `run_clock` to that session
(`session_start`, `bar = 0`, `last_bar` from the calendar, so a half day is right). Between sessions the clock
rests at the last bar and the run is not terminal.

- `sessions_held` is the number of `run_session` rows minus one. It is recorded, not recomputed from a calendar
  at read time, so a replay gives the same answer.
- Exit orders of a Market run are already keyed by wall-clock minute, so a bar number repeating on day 2 does not
  collide. The clock slice still audits every key or label built from (run, bar) and reports any it finds.
- **Held after close.** For an overnight run the V-13 break is not opened just because shares are held after the
  close. It is opened when shares are held after the close and no working stop covers them.
- **Worker down overnight, or for days.** The position rests on its stop. On restart the existing sweep books
  any fill the worker missed, once (`source_key`). Then the roll inserts one `run_session` row per session missed,
  from the calendar, so the count is right and an overdue time stop is due at once.
- **Reconciler.** An overnight position is expected: books and venue agree, one working `gtc` stop. No new break
  type. Position, cash and stop checks run as today, at any hour.
- **Day-scoped limits.** Orders per day count entries created that New York day, so a carried position does not
  use up day 2's count. It does count in open positions and gross exposure. Intended rule for the daily-loss
  guard: a carried position's realized loss lands on the day of the exit fill. How the guard dates a loss today
  was not read; the slice confirms it and writes one test per limit.
- **No model call after entry.** The supervisor is deterministic. The model budget's day scope is untouched.
- **Intraday runs do not roll.** The roll applies only to a run whose resolved policy has `time_stop_session`.
  An intraday Market run still held after the close keeps today's V-13 break and minute-by-minute exit retry.
- **A person's flatten.** In the session: a market sell, as today. After hours: there are no extended-hours
  orders, so the flatten is recorded, shown as waiting for the open, and sent in the first minute of the next
  session. The stop keeps resting until the sell is working.
- **Pause, mandate edit, calibration suspended or revoked.** Each blocks new entries only. A held position keeps
  the plan and policy pinned at its entry and still exits by its stop and time stop. Nothing sells it
  automatically; the person can flatten. (How pause treats exits today was not read; the slice confirms it.)

## 10. Paper only: refused for live at the four lock points

Fail closed: a manifest or flag that cannot be read counts as overnight and is refused on live.

| Lock point | What carries "overnight" | Refusal | Test |
|---|---|---|---|
| DB CHECK | New column `desk.order_intent.hold_overnight boolean NOT NULL DEFAULT false`; `CHECK (NOT hold_overnight OR environment = 'paper')`. Also `desk.run_session`: `CHECK (session_no = 0 OR environment = 'paper')` | Insert fails | A live intent with the flag and a live second session are both rejected by the database, run as `desk_worker` |
| T1 gate | The pinned strategy version's `hold_overnight` | `OVERNIGHT_NOT_PAPER` in the T1 transaction, before any reservation | A live decision on an overnight version is rejected with the flag on and every other live condition true |
| API 403 | (a) saving a live mandate with `overnight_exposure: true`; (b) approving an overnight version for live | 403 `OVERNIGHT_NOT_PAPER` | One per route, as `desk_api` |
| Worker gateway | `order_intent.hold_overnight` at dispatch; the scan's environment | No network call; the scan never starts an overnight run for a live account | Dispatch test against a recording adapter: zero requests |

**The structural rule would otherwise let it through.** `check_strategy` approves any person-approved Market
version for live. It gains one condition: a version with `session_rules.hold_overnight` is never live, whatever its
approval state, the same way a fixture-only version is never live. Paper overnight trades therefore never count
towards a live approval of that version. The exits-only mode, autonomous live (O-1) and the live universe rule
(D2) are untouched.

## 11. The two expiries, and receipts

**Two expiries, never mixed.** No decision is ever made across the gap: the signal is read after the open and the
decision is created and expires on the wall clock inside the entry session, checked only in T1 against the run
clock (which is the wall clock for a Market run). The entry's intent expiry is wall clock and ends with the entry
window. The stop's intent expiry is wall clock (section 6). Fixture runs and sim time are not touched.

**Receipts.** One per run, issued when the position is flat, as today. Additive optional fields on
`receipt.v1.json`: entry date, exit date, sessions held, the exit rule (`time_stop`, `stop`, `corporate_action`,
`signal`), and the entry's distance from the official open in bp. Times on an overnight receipt show the date as
well as the time. Money stays exactly 2 dp, half-even, strings in the UI. Each fill is booked once on the day it
happens. No per-day receipt. While the position is open the run page shows the server's mark as today; account
equity should mark a carried position at each stored close (`storage::summary` values open Market lots at a fresh
mark today; what it does after the close was not read, N-H confirms).

## 12. Build slices

N-P0 is serial and done by the lead. Then the slices run in parallel; no two own a file. N-Z is last. Each slice
writes its failing test first. Briefs go in `scratchpad/prompts/sw2_<id>.md`. Slice ids are N-…; owner questions are ON-…, so neither collides with the
decided O-1 (autonomous live).

| Id | Title | Owns (new unless marked edit) | Needs |
|---|---|---|---|
| N-P0 | Freeze: migration, contracts, types, stubs | `db/migrations/0039_overnight.sql` (`order_intent.hold_overnight` + CHECK, `run_session`, `corporate_action`, RLS and grants); `contracts/db/schema.sql`, `contracts/schemas/strategy-manifest.v1.json`, `contracts/schemas/receipt.v1.json`, `contracts/openapi/desk-api.v1.yaml` (edit: two manifest fields, `time_stop_session`, receipt fields, `OVERNIGHT_NOT_PAPER`, `CORPORATE_ACTION`, binding `stress`); `apps/desk-web/src/api/schema.d.ts` (regenerated); `crates/domain/src/{proposal.rs,enums.rs,error.rs}` (edit: optional field, codes); `crates/strategy/src/manifest.rs` (edit: fields and load rules); `crates/execution/src/lib.rs`, `crates/risk/src/lib.rs`, `crates/storage/src/lib.rs`, `crates/brokers/src/lib.rs`, `services/account-worker/src/lib.rs` (edit: one-line registrations); stubs for the new files below; new vectors `contracts/test-vectors/{overnight-exits,gap-stress}.json`; the two swing manifests (edit or `@2`, per L-1) | SW1 merged, L-1 answered |
| N-A | Exit rules in sessions (pure, TDD) | `crates/execution/src/overnight.rs`, `crates/execution/tests/overnight.rs`; `crates/execution/src/exit_resolve.rs` (edit: resolve `time_stop_session`, no clamp change for intraday). `risk::negotiate` is not edited: it reads the same `ExitPolicy` fields | N-P0 |
| N-B | Gap stress and stress size cap (pure, TDD) | `crates/risk/src/gap.rs`, `crates/risk/tests/gap.rs`; `crates/risk/src/sizing.rs` (edit: cap and binding) | N-P0 |
| N-C | Corporate actions: read and store | `crates/brokers/src/alpaca_corporate_actions.rs`, `crates/brokers/tests/alpaca_corporate_actions.rs` and recorded JSON; `crates/storage/src/corporate_actions.rs`, `crates/storage/tests/corporate_actions.rs`; `services/account-worker/src/corporate_actions.rs` | N-P0, lead confirms the path |
| N-D | Session roll | `crates/storage/src/run_session.rs`, `crates/storage/tests/run_session.rs`; `crates/storage/src/clock.rs` (edit: roll, rest between sessions); `services/account-worker/src/driver.rs` (edit: call the roll, catch up after downtime) | N-P0 |
| N-E | Gates and proposal | `crates/storage/src/decisions.rs` (edit: `can_hold_overnight`, corporate-action gate), `crates/storage/src/market_proposal.rs` (edit: gap stress input, `hold_overnight` on the intent), `crates/storage/src/market_runs.rs` (edit: daily signal, entry window, calibration method match), `crates/storage/src/admission.rs` (edit: T1 `OVERNIGHT_NOT_PAPER`), `crates/storage/src/live_access.rs` (edit: `check_strategy`); `crates/storage/tests/overnight_gates.rs` | N-P0; N-A, N-B, N-C by interface |
| N-F | Supervisor and reconciler | `crates/storage/src/positions.rs` (edit: no close flatten, session time stop, stop intent expiry, held-after-close rule, corporate-action exit), `crates/storage/src/reconcile.rs` (edit: stop check at the open), `services/account-worker/src/supervisor.rs` (edit); `crates/storage/tests/overnight_position.rs` | N-P0; N-A, N-D by interface |
| N-G | Worker and API lock points | `services/account-worker/src/dispatch.rs`, `services/account-worker/src/market_scan.rs` (edit); `services/desk-api/src/routes/mandates.rs`, `services/desk-api/src/routes/strategy_approval.rs` (edit: 403, and the paper-mandate `overnight_exposure` rule of section 3); `services/account-worker/tests/overnight_dispatch.rs`, `services/desk-api/tests/trading_overnight.rs` | N-P0 |
| N-H | Receipts and read models | `crates/storage/src/settlement.rs`, `crates/storage/src/receipts.rs`, `crates/storage/src/runs_room.rs`, `crates/storage/src/plan_options.rs`, `crates/execution/src/plan.rs` (edit: `time_stop_session` first, dates on labels); `crates/storage/tests/overnight_receipt.rs` | N-P0 |
| N-W | Web | `apps/desk-web/src/screens/receipts.tsx`, `apps/desk-web/src/room/Room.tsx` (edit: dates and "sessions held" as text inside existing elements; no new elements, no new control); `apps/desk-web/src/mocks/handlers/{book,room}.ts` (edit: new fields); `apps/desk-web/src/__tests__/overnight.test.tsx` | N-P0, N-H by contract |
| N-Z | End to end | `tests/acceptance/tests/overnight_paper.rs` | all |

`positions.rs` (N-F) and `decisions.rs` (N-E) are the collision points with slice X and wave 1 slice L; the lead
rebases N-P0 on both before the slices start.

TDD notes:

- **N-A.** Vectors: the entry session is 0; a weekend and a holiday do not count; a half day counts as one; time
  stop due at exactly `N`; an intraday policy (field absent) resolves byte-for-byte as before.
- **N-B.** 249 sessions refuses; worst gap 4% uses the 10% floor; worst gap 18% uses 18%; the cap rounds down to a
  whole lot; `Decimal` only; the intraday stress number is unchanged.
- **N-C.** Recorded JSON on `127.0.0.1:0`; GET only; a refused or empty read stores nothing and the gate then
  refuses entries; a second tenant sees no rows.
- **N-D.** Roll is idempotent per session; three missed sessions give three rows; a run that is flat never rolls;
  a fenced writer cannot roll.
- **N-E.** Each refusal has its own test: mandate flag off, live account, venue without `gtc`, no daily bar, no
  daily calibration, ex-date in the hold, stale corporate-action read, exploration lane.
- **N-F.** No flatten at the last full bar for an overnight run and the flatten still happens for an intraday
  run; a stop filled while the worker was down is booked once; a missing stop at the open is re-placed and opens a
  break; a working stop older than 24 hours is not expired.
- **N-G, section 10.** One test per lock point, run as `desk_api` / `desk_worker`.
- **N-Z.** Fake Alpaca paper server on `127.0.0.1:0` (whether `tests/acceptance/tests/common/mod.rs` already
  fakes Alpaca orders and a resting stop was not checked; if not, N-Z owns that addition too): a seeded supported `daily-reversal` pair enters after the open, holds two
  sessions with the worker stopped overnight, exits on the session time stop, and the one receipt nets to the
  ledger; a second run gaps through its stop and books the gap fill; the same flow on a live account is refused
  at T1; every existing acceptance test and the seed-42 replay digests pass unchanged.

## 13. Invariants check

- **Live gate.** Not widened. Overnight is refused on live at four points and by `check_strategy`.
- **Money.** `Decimal` throughout, gap stress included. Receipts 2 dp half-even.
- **Determinism.** The new exit, stress and roll rules are pure or take time as a parameter. Sessions held are
  recorded rows. Fixture runs and seed-42 digests are unchanged because every new field is optional and absent.
- **Two expiries.** Kept apart (section 11).
- **Tenancy.** `run_session` and `corporate_action` have RLS; tests run as `desk_api` / `desk_worker`.
- **Ledger.** Untouched. Each fill booked once. No dividend or split postings in this version.
- **A model's text never advances a trade.** Entry and every exit come from deterministic rules.
- **Frozen things.** New migration only. Public signatures are added to, not renamed.

## 14. Risks to say out loud

1. **SW1 may show no support.** Then none of this is built. That is the plan, not a failure.
2. **Paper is kinder than real.** A paper venue's fill after a gap may be better than a real one. A good paper
   result here is not evidence for live, and live overnight is not proposed.
3. **Open-print mismatch.** The desk enters minutes after the open. If that costs more than the calibration
   assumed, the monitor suspends the pair.
4. **Ex-date rule changes a few trades** against the calibration.
5. **First night.** Run one position, one night, and read the venue's order and position state by hand at the
   next open before allowing more.
6. **The worker is the only thing that sends time-stop exits.** If it stays down, the position sits on its stop
   past its time stop. Whether a stale-worker alert exists was not checked; N-F confirms, and reports if not.

## 15. Owner and lead questions

| Id | Question | Recommendation |
|---|---|---|
| ON-1 | Corporate actions: never hold through an ex-date, dividends included (simple, but skips about 10% of entry days on a quarterly payer at a 5-session hold, 17% at 10), or hold through cash dividends and book them (a ledger change and a venue path nobody has exercised)? Splits are skipped either way. | Never hold through, for this version. Revisit if the paper trade count is too thin. |
| ON-2 | Gap stress floor of 10% for every symbol. Higher makes positions smaller. | 10%. |
| ON-3 | Longest hold allowed in a manifest: 10 sessions. | Yes. |
| ON-4 | First real paper run: one position for one night, checked by hand, before the scan may open more. | Yes. |
| ON-5 | Turning overnight on: pinning an overnight version on a paper mandate is the consent (no new control, the UI stays an exact copy), or a separate switch (needs a UI ruling on new DOM)? | Pinning is the consent. |
| L-1 (lead) | Land the two manifest fields before SW1 merges, or ship `@2` of both swing versions and recalibrate? | Land the fields first if SW1 has not merged. |
| L-2 (lead) | Confirm the Alpaca paths and behaviours marked unverified (stop over a gap, `gtc` lifetime, corporate actions, calendar half days). | Before N-C and N-F start. |
| L-3 (lead) | After SW1 is filled in: which exits does `crates/calibration/src/daily.rs` simulate (stop, time stop, scale-out, trailing, Target 2, a signal exit), and at which price? Execution must do exactly those. If the engine has only stop and time stop, either the engine gains the others and pairs are recalibrated, or `scale_out`/`trailing_exit` become optional in their own contract change (readers: `exit_resolve`, `exits`, `risk::negotiate`, `storage::positions`, `runs_room`, `plan`). | Decide before N-P0. |

## 16. Not in scope

Live overnight. Short selling. Margin. Auction orders. Extended-hours orders. Holding through splits or dividends.
Dividend booking. Pooled calibration (D-P). Any change to a calibration threshold, the ledger or the live gate.

## 17. N-P0 frozen interfaces (2026-12-03)

Landed by N-P0 in the working tree (not committed). Every stub fails closed: nothing is held overnight
until its slice lands. Deviations from sections 3 to 12 are marked **Deviation**.

**L-1 / L-3 answered from the tree.** SW1 was not committed, so `daily-reversal@1` and `relative-strength@1`
carry the fields (`session_rules.hold_overnight: true`, `relative_exit.time_stop_after_entry_sessions: 5`,
`time_stop_after_entry_minutes: 0`); digests recomputed, so any stored `calib-d@1` row for these versions is now unusable and must be re-run. With minutes 0 the intraday `OVERNIGHT_EXPOSURE` check no longer catches these versions on a Market run; until N-E lands they are kept out only by the signal abstaining on minute bars (`not_daily_bars`) and `calib-d@1` never scoring (`NO_MODEL_SUPPORT`). `calibration::daily` simulates
the native stop and the session time stop only (its header); scale-out sits at +10000 bp and the trailing exit
waits for it, so neither acts, and both stay in the manifests unchanged.

**Migration `0039_overnight.sql`** (copied byte for byte into `contracts/db/schema.sql`):
- `desk.order_intent.hold_overnight boolean NOT NULL DEFAULT false`, CHECK `order_intent_overnight_paper`.
- **Deviation:** also `desk.workflow_run.hold_overnight` (CHECK `workflow_run_overnight_paper`). A BEFORE INSERT
  trigger stamps every order intent of the run with the run's flag (as 0037 does for `lane`), so
  `reserve_entry` and the Rust inserts need no change. Both flags may be set, never cleared (trigger). N-E sets
  the run's flag when the run's proposal pins an overnight version, before T1.
- `desk.run_session (tenant_id, run_id, environment, session_no, session_date, session_start, last_bar,
  created_at)`, key `(tenant_id, run_id, session_no)`, unique `(tenant_id, run_id, session_date)`, CHECK
  `run_session_overnight_paper`. A BEFORE INSERT trigger stamps `environment` from the run and refuses
  `session_no > 0` unless the run holds overnight. Append-only.
- `desk.corporate_action (tenant_id, connection_id, symbol, kind, ex_date, read_at)`, key
  `(tenant_id, connection_id, symbol, kind, ex_date)`; kinds `split`, `reverse_split`, `spin_off`, `merger`,
  `cash_dividend`. **Deviation:** plus `desk.corporate_action_read (tenant_id, connection_id, symbol, read_on,
  read_at)`, key `(..., symbol, read_on)` (New York date): an append-only table cannot otherwise tell "read
  today, nothing found" from "not read". A clean read stores a read row and no action row.
- RLS on the three new tables; `desk_worker` SELECT, INSERT; `desk_api` SELECT. Test:
  `crates/storage/tests/overnight_schema.rs`.

**Contracts.** `defs.v1.json` GateCode appends `OVERNIGHT_NOT_PAPER`, `CORPORATE_ACTION` (messages in
`numeric.json#gates.messages`: "Overnight holds run only on a paper account." / "A corporate action falls inside
the planned hold."). `strategy-manifest.v1.json#/$defs/ExitPolicy.time_stop_session` (optional, 1..10).
**Deviation:** the receipt fields are one optional object `receipt.v1.json#/properties/overnight`
(`entry_date`, `sessions_held` required; `exit_date`, `exit_rule` in `time_stop|stop|corporate_action|signal`,
`entry_vs_open_bp` optional), absent on every intraday receipt. `desk-api.v1.yaml`: prose on the mandate PATCH
(paper `overnight_exposure` rule, live 403), on `approveStrategyVersion` (403) and on `overnight_exposure`.
New vectors `test-vectors/overnight-exits.json` (N-A) and `gap-stress.json` (N-B), checked against a scratch
reference model; compare decimals by value.

**Rust (signatures frozen; bodies are the slices').**
- `domain::enums::GateCode::{OvernightNotPaper, CorporateAction}`; `domain::enums::CorporateActionKind`
  (wire names = the DB kinds); `domain::proposal::ExitPolicy.time_stop_session: Option<u32>` (absent not
  serialised).
- `strategy::manifest` load rules: `hold_overnight` iff `time_stop_after_entry_sessions`; then minutes 0, no
  chandelier, never `run_sources` fixture, and equal to the `max_hold_sessions` parameter when present.
- `execution::RelativeExitPolicy.time_stop_after_entry_sessions: Option<u32>`. `resolve` still sets
  `time_stop_session: None` (N-A resolves it).
- `execution::overnight` (N-A): `OvernightError { Unordered, EntryNotASession, BeforeEntry, NotCovered, NotBuilt }`;
  `sessions_held(calendar: &[NaiveDate], entry: NaiveDate, today: NaiveDate) -> Result<u32, OvernightError>`;
  `time_stop_due(policy: &ExitPolicy, sessions_held: u32) -> bool`; `flattens_at_close(policy: &ExitPolicy) -> bool`.
- `risk::gap` (N-B): `GAP_FLOOR = 0.10`, `MIN_SESSIONS = 250`, `GapDay { open, close }`,
  `GapError { TooFewSessions, InvalidPrice, InvalidStress, InvalidLot, Overflow, NotBuilt }`;
  `gap_fraction(&[GapDay]) -> Result<Decimal, GapError>`;
  `gap_stress_exit(today_stress_exit, entry_limit, gap) -> Result<Decimal, GapError>` (half-even 2 dp, at least
  0.01); `stress_cap_qty(stress_limit, expected_entry, stress_exit, lot_size: i64) -> Result<i64, GapError>`.
  `risk::sizing::Binding::Stress` (serialised `stress`).
- `brokers::alpaca_corporate_actions` (N-C): `CorporateAction { symbol, kind: CorporateActionKind, ex_date }`;
  `corporate_actions(&AlpacaDataClient, symbols: &[String], from, to) -> Result<Vec<CorporateAction>, BrokerError>`.
- `storage::corporate_actions` (N-C): `record_read(tx, ConnectionId, symbols, read_at, actions) -> Result<u64>`;
  `entry_gate(tx, ConnectionId, symbol, today, through) -> Result<Option<GateCode>>` (stub: always
  `Some(CorporateAction)`); `ex_date_on(tx, ConnectionId, symbol, session) -> Result<Vec<CorporateAction>>`.
- `account_worker::corporate_actions` (N-C): `ReadReport { symbols_read, actions_stored }`;
  `read_once(pool, &AlpacaDataClient, TenantId, ConnectionId, symbols, now, through) -> anyhow::Result<ReadReport>`.
- `storage::run_session` (N-D): `SessionSpec { date, start, last_bar }`, `RunSessionRow { session_no, session }`;
  `open_entry_session(tx, RunId, &SessionSpec)`; `roll_fenced(pool, TenantId, AccountId, epoch, RunId,
  &[SessionSpec]) -> Result<u32>`; `sessions(tx, RunId) -> Result<Vec<RunSessionRow>>`;
  `sessions_held(tx, RunId) -> Result<Option<u32>>`.

**Not done by N-P0, owners must pick up:** the sizing `binding` enum also lives in
`contracts/openapi/internal.v1.yaml` (`SizingResult.binding`) and
`services/research-worker/src/research_worker/models.py` (`Literal[...]`); neither is in the N-P0 row, so
neither lists `stress` yet. They must before N-B reports `Binding::Stress` anywhere the worker reads it.
