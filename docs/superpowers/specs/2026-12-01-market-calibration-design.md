# Market-run calibration (design, 2026-12-01)

Status: design for review. Nothing here is built. No part of it has run against real Alpaca (data or trading), and that must be repeated wherever results are reported.

Owner decision this implements (2026-12-01): replace the rule "production never loads a calibration" with a principled, auditable calibration, so Market runs can propose trades on Alpaca paper and, behind the unchanged live gate, on Alpaca live.

## 1. One-screen summary

- **Today.** Every production Market run abstains with `NO_MODEL_SUPPORT`, because `AppState.scoring` is `NoCalibration` (`services/desk-api/src/lib.rs:57`, `crates/storage/src/scoring.rs`). That abstention is the only thing that stops Market entries today. This design removes it for pairs that earn a calibration, so every other gate matters more, not less.
- **Method.** For each (symbol, strategy version) a deterministic backtest replays the strategy's own entry signal (`strategy::market_signal`) and exit rules (`execution::next_exit`, `execution::resolve_exit_policy`, `strategy::signals::exits::chandelier_level`) over stored one-minute bars, session by session, with pessimistic fills and costs. It yields a per-trade net P&L series in USD per 2000.00 of reserved capital.
- **Statistics.** Sessions are split into a selection window A (first 30) and an evaluation window B (last 60). Only B produces the numbers used: `ev_net` (mean), `lower_bound` (the smaller of a session-clustered normal bound at a Bonferroni-adjusted level and a session-block bootstrap bound), `es95` (mean of the worst 5%, floored at the stop loss). No parameter is fitted; manifests are fixed.
- **Artifact.** A calibration is an immutable, digest-addressed row (`desk.calibration`, migration 0034). Its status is derived from an append-only event log (`desk.calibration_event`) and its expiry. Paper may use a draft; live needs a person's typed approval and a paper track record. Expired, revoked, suspended, superseded, missing or unreadable all mean no calibration, so the run abstains with `NO_MODEL_SUPPORT`.
- **Wiring.** A `StoredCalibration` source is loaded inside the Market run's own transaction (tenant, mandate, environment and `now` are in scope there). `NoCalibration` behaviour stays the fallback. The run snapshot pins each calibration id and digest; T1 re-checks the pinned calibration.
- **Monitoring.** Realized trades of each calibration are compared with its predicted distribution; three tests suspend it automatically (worker inserts a `suspend` event; the worker can never approve).
- **Live gate.** Unchanged. Calibration only supplies scores. The operator flag, five steps and GO LIVE, unexpired and unrevoked authority, the Alpaca live connection, an approved Market manifest version (fixture versions never) all still apply and fail closed. Exits-only, revoke, expiry and the kill switch are untouched.
- **Main gap found.** Nothing starts a Market run without a person today (only HTTP routes do; `autonomy.dispatch.eligible()` excludes Market runs). "Without a click" is true from run start onward, not before it. Package I adds a deterministic scan, off by default.

## 2. What this does and does not promise (owner-facing)

What it does:

- A Market run proposes a trade only when the stored evidence says so: the conservative, after-cost expected payoff per trade, measured on a later period than the one used to shortlist the pair, is positive after a penalty for tail loss, and the gap scenario fits the mandate's stress limit.
- When that is not the case it abstains and says why (`NO_MODEL_SUPPORT`, `LOWER_BOUND_NOT_POSITIVE`, `SCORE_NOT_POSITIVE`, `CAPACITY`, `STRESS_LIMIT`), with the calibration label in the transcript.
- Every number a run used can be traced: the receipt and replay show the calibration id, digest, data window, sample size and seed.
- If real trades do worse than the calibration predicted, the calibration is suspended automatically and runs abstain again.

What it does not promise:

- **It does not promise profit.** No method does. A positive lower bound at 90% one-sided confidence is wrong about one time in ten for a pair with no edge, by construction, before any of the biases below.
- **The past is not the future.** Ninety sessions of one-minute bars describe one market regime. An edge that existed can stop existing the day after approval.
- **The data is partial.** The default feed is IEX, a small share of consolidated volume. Prices are usually close to the consolidated tape, volume is not, and thin symbols print few bars. The capacity check is therefore conservative and fills are modelled, not observed.
- **Fills are a model.** History has no order book. Spread and slippage come from a basis-point model; real fills can be worse, especially on stops in fast markets.
- **The universe is chosen by you.** Symbols picked because they did well recently make every backtest look better than it is (survivorship and selection bias). The design cannot remove this; it records the universe and warns.
- **The strategy parameters are untuned defaults** (see the TA library design). On one-minute bars many trades exit on the trail near the entry. Expect most pairs to fail calibration. That is the design working.
- **Expect a high bar.** With a 100 bp stop the tail penalty alone is about 10.7 bp per trade; the lower bound must exceed it. Few intraday rule-based strategies clear that after costs.
- **Live Alpaca has never been exercised.** Neither has the real Alpaca data API. Paper comes first, and the first live use is itself a test.

Four owner decisions are still open and are not assumed (section 12): whether the scan may start live runs, whether an approval may carry over to a successor calibration, the size of the paper record, and whether that record may count earlier calibrations of the same pair.

## 3. Work packages

P0 is done first by the lead, serially. A, B, C1, C2, D, E, F, G and I then run in parallel with no shared files. H runs last.

| Id | Title | Owned paths (new unless marked) | Depends on |
|---|---|---|---|
| P0 | Seams and frozen interfaces (lead) | `crates/calibration/{Cargo.toml,src/lib.rs,src/types.rs}`; root `Cargo.toml` and `Cargo.lock` (edit, needs the owner's go-ahead: one workspace dependency line and the lock entry); `db/migrations/0034_calibration.sql`; `contracts/openapi/desk-api.v1.yaml`, `contracts/db/schema.sql` (edit); `apps/desk-web/src/api/schema.d.ts` (regenerated); stub modules and one-line registrations listed in 11.1 | none |
| A | Backtest engine | `crates/calibration/src/{engine.rs,fill.rs}`, `crates/calibration/tests/engine.rs` | P0 |
| B | Statistics and the pure job | `crates/calibration/src/{stats.rs,run.rs}`, `crates/calibration/tests/{stats.rs,run.rs}`, `contracts/test-vectors/calibration.json` | P0 |
| C1 | Storage: records, events, loader | `crates/storage/src/calibration.rs`, `crates/storage/tests/calibration.rs` | P0 |
| C2 | Storage: run wiring and T1 re-check | `crates/storage/src/{scoring.rs,market_runs.rs,admission.rs}` (edit), `crates/storage/tests/calibrated_market_run.rs` | P0 |
| D | Backfill and the calibrate job | `services/account-worker/src/calibrate.rs`, `apps/deskctl/src/calibrate.rs`, `services/account-worker/tests/calibrate.rs` | P0 |
| E | API routes and default wiring | `services/desk-api/src/routes/calibrations.rs`, `services/desk-api/src/lib.rs` (edit: the `scoring` field default and its doc comment only), `services/desk-api/src/platform/tests/calibrations.rs` | P0 |
| F | Web: Calibrations section | `apps/desk-web/src/screens/calibrations/**`, `apps/desk-web/src/screens/strategies.tsx` (edit: one import, one element), `apps/desk-web/src/mocks/handlers/calibrations.ts`, `apps/desk-web/src/mocks/handlers/index.ts` (edit: register the handler), `apps/desk-web/e2e/deviations.ts` (edit: one row), `tests/ui-parity/DEVIATIONS.md` (regenerated) | P0 |
| G | Monitoring and suspension | `crates/storage/src/calibration_monitor.rs`, `services/account-worker/src/calibration_monitor.rs`, `crates/storage/tests/calibration_monitor.rs` | P0 |
| I | Deterministic market scan (off by default) | `services/account-worker/src/market_scan.rs`, `services/account-worker/tests/market_scan.rs` | P0 |
| H | End-to-end acceptance | `tests/acceptance/tests/calibration.rs` | all |

Migration numbers: 0031 to 0033 are reserved for the live slices; this design uses 0034 only. If the live slices have not merged, 0034 still sorts after them.

## 4. Method

### 4.1 What is replayed, and fidelity to a live Market run

The engine mirrors `storage::market_runs::start_in_tx` and `storage::positions::market_exit` using the same pure functions they call. It re-implements no signal and no exit rule.

Per session, in time order, with `bars[0..=t]` the session's closed bars from the open (the same slice a Market run reads; the indicators never see a prior session, so raw unadjusted bars are correct and a split between sessions cannot distort a trade):

1. **Features.** `features::compute_from_bars(snapshot_id, symbol, &bars[0..=t], Some(&quote), window_end)` with `window_end = bars[t].start + 1 min`. History has no quotes, and every Market manifest depends on `spread_bp`, so the engine synthesizes the quote from the cost model: `bid = close_t * (1 - h)`, `ask = close_t * (1 + h)`, rounded outward to the cent, sizes 100, `observed_at = window_end`. Without this every replay would abstain with `feature_unavailable:spread_bp`.
2. **Signal.** `strategy::market_signal(manifest, &bars[0..=t], &features)`. `Ok` means enter. `Err` of any kind means no entry at this bar. News eligibility is not replayed (history has no stored news); a version whose manifest requires a news event, or a feature no real source provides, produces no signal. `event-continuation@6` needs `event_surprise`, so it calibrates to zero trades and never gets model support. That is stated, not worked around.
3. **One position at a time.** No signal is evaluated while a position is open or an exit is working (the mandate's outstanding-order gate does the same live). Re-entry in the same session is allowed after the position is flat.
4. **Entry cut-off.** The same rule as `decisions::policy_context` for a Market run: a signal is dropped when the exit policy resolved for entry bar `t+1` has `time_stop_bar > execution::exit_resolve::last_full_bar(session_close_bar)`. With a 120-minute time stop that removes the last two hours of the session, exactly as live refuses them. Dropped signals are counted (`late`), not treated as trades.

### 4.2 Fill model (`fill.rs`)

All prices are `Decimal`. `h = half_spread_bp / 10000`, `s = slippage_bp / 10000`, `ss = stop_slippage_bp / 10000`. Buys round up to the cent, sells round down.

| Event | Rule |
|---|---|
| Entry limit | `L = ceil_cent(close_t * (1 + h))`: the ask a run would see at the decision. Never the signal bar's close. |
| Entry fill | In bar `t+1` only (a Market decision lives 60 s). `a = ceil_cent(open_{t+1} * (1 + h + s))`. If `a <= L`, fill at `a`. Else if `ceil_cent(low_{t+1} * (1 + h)) <= L`, fill at `L`. Else no fill: counted in `unfilled`, no trade. A missing bar `t+1` is no fill. |
| Quantity | `Q = manifest.sizing.sizing_ceiling_qty` (the same anchor quantity `market_proposal::sizing_input` uses to resolve the stop). The P&L is normalized afterwards, so `Q` only has to make the scale-out resolvable. |
| Exit policy | `execution::resolve_exit_policy(&rel, &[EntryFill { quantity: Q, price: fill }], tick = 0.01, lot_size, entry_bar = t+1, session_close_bar)`, with `rel` the manifest's `relative_exit` converted exactly as `market_proposal::resolved_exit` does. A resolve error drops the signal and is counted. |
| Protective stop (native) | On every bar from the entry bar on, before any close rule: if `low <= stop`, sell all open shares at `floor_cent(min(stop, open) * (1 - ss))`. A gap through the stop fills at the open. The entry bar is included (pessimistic: the low may have come first). |
| Close rules | At the close of bar `c >= entry_bar`: session-close flatten when `c >= last_full_bar(session_close_bar)`; else raise the trail (`chandelier_level` over `bars[0..=c]`, then `ratchet_trailing`) when the manifest has a chandelier; else `execution::next_exit(policy, state, c, close_c, open_qty)`. One rule per close. |
| Close-rule fill | The order goes out after the close and fills at the next bar's open: `floor_cent(open_{c+1} * (1 - h - s))`. If the stop triggers in bar `c+1` first (its low at or below the stop), the stop rule wins for the shares still open. With no next bar in the session, fill at `floor_cent(close_c * (1 - h - s))`. |
| Scale-out state | `scale_out_submitted = true` from the close that fired it; `scale_out_working = false` once its fill bar has passed. Target 2 therefore waits one bar, as it does live. |
| Missing minutes | A minute with no bar (halt, thin IEX print) is skipped: no signal, no close rule. The stop is checked on the next bar that exists, at that bar's open if it gapped. |
| Fees | `manifest.cost_assumptions.fee_per_execution` per execution (entry, each exit leg). Alpaca charges no commission on equities; the manifest's figure stays as a reserve for regulatory fees and is recorded. |

Precedence is the same as live: flatten before the close, then a breached stop, then the pinned rules on the bar close, with the chandelier ratchet applied before `next_exit`. Package H carries a parity test for it.

### 4.3 Cost model

```
half_spread_bp   = max(3, median stored half-spread of the symbol over the window when >= 500 quotes exist)
slippage_bp      = 2      (marketable orders)
stop_slippage_bp = 5      (stop orders)
fee_per_execution = manifest value
```

Stored quotes are the `quote` rows of `desk.market_observation` (live ingest); when fewer than 500 exist the floor of 3 bp applies. The values used are stored in the calibration and take part in its digest.

### 4.4 Normalization

`reserved_capital R = 2000.00` and `lambda = 0.10` are method constants (the same values the fixture pair rows use, so `score_bp` is comparable). For a trade with entry fill price `P` and gross USD result `g` on `Q` shares:

```
net_per_reserved = g * R / (Q * P)  -  fee_per_execution * executions
```

Fees are charged unscaled against `R` (a small real trade pays the same per-execution cost), which is the conservative choice. Values keep full `Decimal` precision in the series; only stored statistics are rounded.

### 4.5 Windows and what "out of sample" means here

The data window is the last 90 complete sessions ending at `--to`. A is the first 30, B the last 60. Nothing is fitted, so A is not a training set. It has two jobs:

- **Selection.** A pair enters the tested family only if A has at least 10 trades and a positive mean. Selection on A is independent of B, so it shrinks the family without biasing B.
- **Nuisance values.** None in `calib@1` beyond the cost model, which uses the whole window's quotes (it is not a function of returns).

All four statistics come from B only. What OOS protects against is choosing pairs by their own evaluation data. It does not protect against parameters chosen by the library's authors with general market knowledge, or against the owner's choice of universe.

### 4.6 Statistics (B only; `x_i` = `net_per_reserved`, grouped by session)

Let `N` trades fall in `G` sessions, session sums `S_g`, session counts `n_g`.

- `ev_net = sum(S_g) / N`.
- **Clustered standard error** (trades inside a session are correlated; sessions are treated as independent): `r_g = S_g - ev_net * n_g`, `se = sqrt( G/(G-1) * sum(r_g^2) ) / N`.
- **Multiple testing: Bonferroni.** The family size `m` does not depend on how the job was invoked (one pair per invocation would otherwise always give `m = 1`). `m = max(1, pairs that passed selection in this job, lineages of the tenant that have a calibration with selection passed and the same `data_to`)`; the job reads the second number from storage and passes it in as `prior_family`. With `alpha = 0.10` one-sided and `z = norm_inv(1 - alpha/m)` (`features::stats::norm_inv`): `lcb_normal = ev_net - z * se`. Bonferroni controls the chance of any false positive in the job, is valid under any dependence between pairs (versions on one symbol are strongly dependent, which rules out the assumptions Benjamini-Hochberg needs), and errs on the conservative side, which is the side wanted here. `m` is recorded and takes part in the digest.
- **Session-block bootstrap.** Resample `G` whole sessions with replacement 4000 times with `sim::SplitMix64` seeded from the pair seed; statistic `sum(S*) / sum(n*)` (a resample with no trades is redrawn). `lcb_boot` = the `alpha` quantile (k-th smallest, `k = floor(alpha * 4000)`, unadjusted: 4000 draws cannot resolve `alpha/m`).
- `lower_bound = min(lcb_normal, lcb_boot)`. Taking the minimum guards against the normal approximation failing on skewed, heavy-tailed trade P&L and against the bootstrap being too narrow with few sessions.
- `es95 = max( features::stats::historical_es(x, 0.95), stop_floor, 0 )`, a positive loss in USD per `R`. `stop_floor = R * (|stop offset_bp| + 2 * half_spread_bp + stop_slippage_bp) / 10000 + 2 * fee_per_execution`. With 40 trades the worst 5% is two trades, so the floor keeps the tail from being understated by a lucky sample.
- `stdev` = sample standard deviation of `x` (ddof 1), stored for monitoring.
- `stress_ratio = max( worst_gap_loss / stop_floor, 2 )`, where `worst_gap_loss` is the largest single-trade loss in A and B together. The floor of 2 matches the gap scenario of `market_proposal::sizing_input` (one more stop distance below the stop).
- Rounding of stored values: `ev_net` half-even to 2 dp; `lower_bound` toward negative infinity to 2 dp; `es95` up to 2 dp; `stress_ratio` up to 4 dp.
- **Pair seed.** `u64` from the first 8 bytes (big-endian) of `sha256("{seed}|{symbol}|{strategy_version_id}")`. The job seed defaults to 42, must be at most `i64::MAX` (the column is `bigint`; the CLI refuses a larger value) and is stored; a non-default seed is shown as overridden.

`model_support` is true only when all hold (each failure is stored as a reason code):

| Reason code | Requirement |
|---|---|
| `selection_failed` | A: at least 10 trades and mean > 0 |
| `too_few_trades` | B: `N >= 40` |
| `too_few_sessions` | B: `G >= 20` sessions with a trade |
| `short_span` | at least 40 sessions between the first and last B trade |
| `stale` | a B trade in the last 20 sessions (at least 5 of them), and B ends at most 3 sessions before `--to` |
| `thin_data` | median session coverage (bars present / minutes of the session) at least 80% |
| `no_exit_policy` | the manifest has `relative_exit` and it resolves |
| `price_out_of_range` | median close between 1.00 and `R` |

`capacity_ok` (stored): `floor(p10 of B's bar volume * manifest.capacity.max_participation_pct / 100) >= ceil(R / median close)`. With IEX volume this understates capacity; that is accepted and the feed is shown.

`stress_ok` is not stored. It depends on the mandate and is resolved when the run loads the calibration: `stress_ratio * mandate.planned_loss <= mandate.stress_limit` (a position sized to lose `planned_loss` at the stop loses `stress_ratio` times that in the gap scenario). T1's own stress gate on the sized trade is unchanged and still applies.

The scorer is unchanged: `score_bp = (lower_bound - lambda * es95) / reserved_capital * 10000` in `strategy::score_pair`.

### 4.7 Determinism and overfitting guards

- Pure crate, no IO, no wall clock: the window end is the explicit `--to`; `created_at` is wall clock but is outside the digest.
- Same bars, sessions, manifests, parameters and seed give the same calibration digest.
- Manifest parameters are never searched or tuned per symbol. The engine reads them through `market_signal` only.
- Every job result is stored, including failures, so re-running with other seeds or windows until something passes leaves a visible trail. A newer failing calibration of the same lineage supersedes an older passing one (section 6.3).
- Known cost: signal functions take the whole session slice at each bar, so a pair costs on the order of 90 sessions x 390 bars x up to 390 bars of indicator work in `Decimal`. Budget minutes per pair; keep the universe small. Incremental indicators are a follow-up, not part of `calib@1`.

## 5. Data

- **Source.** `brokers::alpaca_data::AlpacaDataClient::bars` (one-minute, `adjustment=raw`, feed from the connection's universe: `iex` by default, `sip` when the subscription covers it) and `calendar` for the sessions, with the paper data credentials. The client is GET-only. Raw bars are right because each session is replayed on its own from the open (4.1).
- **Paging.** The client stops at 100 pages of 1000 bars. The backfill asks one session at a time for at most 20 symbols, which stays far below that.
- **Where it is stored.** A new table `desk.calibration_bar`, not `desk.market_observation`. Reasons: backfill must never touch the rows live freshness, marks and exits read; history can then be pruned or re-fetched on its own; the feed is part of the key, so IEX and SIP history never mix. Sessions go to the existing `desk.market_session` through `market_data::record_sessions` (past dates only; it is an upsert on the date).
- **How far back.** 90 complete sessions by default (`--from`/`--to` explicit). Fewer than 70 sessions available means no model support for every pair (`short_span`).
- **Corporate actions.** A split between sessions does not affect an intraday trade. A symbol change breaks the history; the pair then fails `too_few_trades`. Dividends are ignored (no position is held overnight).
- **Halts and missing data.** Missing minutes are skipped as in 4.2. Coverage is measured per session and gates `thin_data`.
- **Survivorship.** The universe is the connection's allowlist, chosen by the owner. Symbols that were delisted are absent and symbols added because they rose are present. The calibration records the universe size and the job prints a warning; nothing can correct it.
- **Data digest.** `canonical_digest` over `{feed, sessions: [{date, open_at, close_at}], bars: [[date, bar, open, high, low, close, volume]]}` for the symbol and window, values as decimal strings.

## 6. Artifact and governance

### 6.1 DDL (migration `0034_calibration.sql`, frozen)

```sql
CREATE TABLE IF NOT EXISTS desk.calibration_bar (
    tenant_id uuid NOT NULL,
    connection_id uuid NOT NULL,
    symbol text NOT NULL CHECK (symbol ~ '^[A-Z]{1,5}([.][A-Z]{1,2})?$'),
    feed text NOT NULL CHECK (feed IN ('iex','sip')),
    venue_ts timestamptz NOT NULL,
    open numeric(24,8) NOT NULL CHECK (open > 0),
    high numeric(24,8) NOT NULL CHECK (high > 0),
    low numeric(24,8) NOT NULL CHECK (low > 0),
    close numeric(24,8) NOT NULL CHECK (close > 0),
    volume numeric(24,8) NOT NULL CHECK (volume >= 0),
    trade_count bigint CHECK (trade_count >= 0),
    vwap numeric(24,8) CHECK (vwap > 0),
    received_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, connection_id, symbol, feed, venue_ts),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection,
    CHECK (low <= high)
);

CREATE TABLE IF NOT EXISTS desk.calibration (
    tenant_id uuid NOT NULL REFERENCES desk.tenant,
    calibration_id uuid NOT NULL DEFAULT gen_random_uuid(),
    digest text NOT NULL CHECK (digest LIKE 'sha256:%'),
    label text NOT NULL,                       -- 'cal-' || first 8 hex of the digest
    connection_id uuid NOT NULL,
    symbol text NOT NULL CHECK (symbol ~ '^[A-Z]{1,5}([.][A-Z]{1,2})?$'),
    strategy_version_id text NOT NULL REFERENCES desk.strategy_version,
    manifest_digest text NOT NULL CHECK (manifest_digest LIKE 'sha256:%'),
    method_version text NOT NULL,              -- 'calib@1'
    params jsonb NOT NULL,                     -- MethodParams
    cost_model jsonb NOT NULL,                 -- CostModel
    seed bigint NOT NULL CHECK (seed >= 0),
    feed text NOT NULL CHECK (feed IN ('iex','sip')),
    universe_size integer NOT NULL CHECK (universe_size > 0),
    data_from date NOT NULL,
    data_to date NOT NULL,
    selection_from date NOT NULL,
    selection_to date NOT NULL,
    evaluation_from date NOT NULL,
    evaluation_to date NOT NULL,
    data_digest text NOT NULL CHECK (data_digest LIKE 'sha256:%'),
    family_size integer NOT NULL CHECK (family_size >= 1),
    signals integer NOT NULL CHECK (signals >= 0),
    unfilled integer NOT NULL CHECK (unfilled >= 0),
    selection_trades integer NOT NULL CHECK (selection_trades >= 0),
    sample_size integer NOT NULL CHECK (sample_size >= 0),      -- B trades
    trade_sessions integer NOT NULL CHECK (trade_sessions >= 0),
    ev_net numeric(24,8),
    lower_bound numeric(24,8),
    es95 numeric(24,8) CHECK (es95 IS NULL OR es95 >= 0),
    stdev numeric(24,8) CHECK (stdev IS NULL OR stdev >= 0),
    stress_ratio numeric(24,8) CHECK (stress_ratio IS NULL OR stress_ratio >= 2),
    model_support boolean NOT NULL,
    support_reasons text[] NOT NULL DEFAULT '{}',
    capacity_ok boolean NOT NULL,
    lambda numeric(24,8) NOT NULL CHECK (lambda >= 0),
    reserved_capital numeric(24,8) NOT NULL CHECK (reserved_capital > 0),
    valid_until timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, calibration_id),
    UNIQUE (tenant_id, digest),
    FOREIGN KEY (tenant_id, connection_id) REFERENCES desk.broker_connection,
    CHECK (data_from <= selection_from AND selection_to < evaluation_from AND evaluation_to <= data_to),
    CHECK (NOT model_support OR (ev_net IS NOT NULL AND lower_bound IS NOT NULL
                                 AND es95 IS NOT NULL AND stdev IS NOT NULL AND stress_ratio IS NOT NULL))
);
CREATE INDEX IF NOT EXISTS calibration_latest
    ON desk.calibration (tenant_id, symbol, strategy_version_id, data_to DESC, created_at DESC);

CREATE TABLE IF NOT EXISTS desk.calibration_event (
    tenant_id uuid NOT NULL,
    seq bigint GENERATED ALWAYS AS IDENTITY,
    event_id uuid NOT NULL DEFAULT gen_random_uuid(),
    calibration_id uuid NOT NULL,
    action text NOT NULL CHECK (action IN ('approve_live','revoke','suspend')),
    actor_user_id uuid,
    reason_code text,
    detail jsonb NOT NULL DEFAULT '{}'::jsonb,
    note text CHECK (note IS NULL OR length(note) <= 500),
    occurred_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, seq),
    UNIQUE (event_id),
    FOREIGN KEY (tenant_id, calibration_id) REFERENCES desk.calibration,
    FOREIGN KEY (tenant_id, actor_user_id) REFERENCES desk.app_user (tenant_id, user_id),
    CHECK ((action = 'suspend') = (actor_user_id IS NULL)),
    CHECK (action <> 'suspend' OR reason_code IS NOT NULL)
);
CREATE INDEX IF NOT EXISTS calibration_event_latest
    ON desk.calibration_event (tenant_id, calibration_id, seq DESC);

-- One row per Market run that selected a pair scored from a stored calibration.
CREATE TABLE IF NOT EXISTS desk.calibration_use (
    tenant_id uuid NOT NULL,
    run_id uuid NOT NULL,
    calibration_id uuid NOT NULL,
    calibration_digest text NOT NULL,
    symbol text NOT NULL,
    strategy_version_id text NOT NULL,
    environment desk.environment NOT NULL,
    used_at timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, run_id),
    FOREIGN KEY (tenant_id, calibration_id) REFERENCES desk.calibration
);
CREATE INDEX IF NOT EXISTS calibration_use_by_calibration
    ON desk.calibration_use (tenant_id, calibration_id, used_at);
```

RLS and grants (same migration):

- All four tables: `ENABLE` and `FORCE ROW LEVEL SECURITY`.
- `calibration_bar`, `calibration`, `calibration_use`: one policy `tenant_scope` `USING (tenant_id = desk.current_tenant()) WITH CHECK (tenant_id = desk.current_tenant())`.
- `calibration_event`: three policies, so the database itself enforces who may do what:
  - `tenant_read FOR SELECT USING (tenant_id = desk.current_tenant())`
  - `person_writes FOR INSERT TO desk_api WITH CHECK (tenant_id = desk.current_tenant() AND action IN ('approve_live','revoke') AND actor_user_id IS NOT NULL)`
  - `worker_suspends FOR INSERT TO desk_worker WITH CHECK (tenant_id = desk.current_tenant() AND action = 'suspend' AND actor_user_id IS NULL)`
- `REVOKE ALL ... FROM PUBLIC, desk_api, desk_worker, desk_research` on all four, then:
  - `calibration_bar`: `SELECT, INSERT` to `desk_worker`; `SELECT` to `desk_api`.
  - `calibration`: `SELECT, INSERT` to `desk_worker`; `SELECT` to `desk_api`.
  - `calibration_event`: `SELECT, INSERT` to `desk_api` and `desk_worker`.
  - `calibration_use`: `SELECT, INSERT` to `desk_api` and `desk_worker`.
  - `desk_research`: nothing. `desk_mcp`: `SELECT` if that role is granted per table elsewhere (P0 follows the pattern of 0018).
- Nobody has `UPDATE` or `DELETE`. If 0028 defines a reusable append-only guard trigger, P0 attaches it to the four tables; otherwise the missing grants are the guard.

### 6.2 Identity and digest

`digest = canonical_digest(CalibrationBody)` where the body is every column of `desk.calibration` except `tenant_id`, `calibration_id`, `digest`, `label`, `connection_id` and `created_at`. Inserting the same digest again is a no-op (`ON CONFLICT (tenant_id, digest) DO NOTHING`) and returns the existing id. `label = "cal-" + first 8 hex characters`.

`valid_until = close of the last session of the data window + valid_days` (calendar days; default 7, about 5 trading days; maximum 28; `--valid-days`). It is a function of inputs, so it is inside the digest.

### 6.3 Status (derived, never stored)

Lineage = (tenant, symbol, strategy_version_id). For a calibration `c` at wall-clock `now`:

| Status | Rule (first match wins) |
|---|---|
| `revoked` | its latest event is `revoke` |
| `suspended` | its latest event is `suspend` |
| `expired` | `now >= valid_until` |
| `stale_manifest` | `manifest_digest` differs from `desk.strategy_version.content_digest` now |
| `superseded` | a calibration of the same lineage with a later `(data_to, created_at)` has `model_support = false` or `lower_bound <= 0` |
| `unsupported` | `model_support = false` or `method_version` is not the current one |
| `approved` | its latest event is `approve_live` |
| `draft` | otherwise |

Usable in a run:

- **Paper account:** the lineage's newest calibration with status `draft` or `approved`. Paper is where a calibration earns its record, so a draft may trade paper.
- **Live account:** the lineage's newest calibration with status `approved`. Nothing else.
- Anything else, including a read error, yields no calibration for that pair: `NO_MODEL_SUPPORT`.

### 6.4 Who may do what

| Action | Who | How |
|---|---|---|
| Create a calibration | the operator's job (`deskctl calibrate`, role `desk_worker`) | never the API, never an agent, never the research worker |
| Approve for live | a signed-in person of the tenant, scope `live:unlock` | types `APPROVE CALIBRATION <label>` and sends the digest they reviewed; a service token gets 401; nothing exists under `/internal` |
| Revoke | a person, scope `live:unlock` or `risk:pause` | one request, no phrase (stopping is always easy) |
| Suspend | the worker's monitor | automatic; there is no un-suspend: a suspended lineage needs a new calibration |

Approval preconditions, all checked in the approving transaction (409 `CONFLICT` with the named reason otherwise): status is `draft`; the digest sent equals the stored digest; the calibration has the paper record of section 9.2. Approval never unlocks live, never changes limits or authority, and never sends an order.

### 6.5 What a run pins and shows

- When a stored source was loaded, the `run.created` snapshot gains `"calibrations": [{strategy_version, calibration_id, digest, label, status, sample_size, evaluation_from, evaluation_to, ev_net, lower_bound, es95, stress_ratio, stress_ok, capacity_ok}]`, one entry per scored version, money as strings. It is inside the snapshot digest, so receipts and replays show exactly the numbers used. `scoring_source` becomes the source label. When no stored source was loaded the key is absent (the repo's rule: an absent field is never serialised), so every existing Market snapshot keeps its bytes and digest.
- Source label, which the transcript and role events already print: one calibration gives `calibration cal-3fa9c2e1 · 84 trades · OOS 2026-08-01..2026-11-28`; several give `stored calibrations (3): cal-3fa9c2e1, cal-77b0d4aa, cal-0c19e5f2`. With none usable the label stays `no calibration`, and the abstention text is the existing one.
- A `desk.calibration_use` row is written for the selected pair.

## 7. Wiring

### 7.1 The source (C2, `crates/storage/src/scoring.rs`)

The trait is synchronous and knows no tenant, mandate, environment or time, so a stored source cannot be a process-wide object. It is loaded per run inside the run's transaction. The trait gains one defaulted method, so the ten test files that implement it keep compiling:

```rust
pub trait ScoringSource: Send + Sync {
    fn label(&self) -> &str;
    fn calibration(&self, instrument_id: &str, strategy_version: &str) -> Option<Calibration>;
    /// True: the Market run loads the tenant's stored calibrations and scores from them; this
    /// source then only supplies the fallback (no calibration).
    fn defers_to_stored(&self) -> bool { false }
}

/// Production default: stored calibrations when the tenant has usable ones, otherwise exactly
/// `NoCalibration`.
#[derive(Debug, Clone, Copy, Default)]
pub struct StoredOrNone;   // label "no calibration", calibration() -> None, defers_to_stored() -> true
```

`NoCalibration`, `FixtureScoring`, `score_pairs`, `all_unsupported` and `MarketFacts` are unchanged.

### 7.2 Loader and records (C1, `crates/storage/src/calibration.rs`)

```rust
pub struct CalibrationRow { /* every column of desk.calibration, Decimal for numerics */ }
pub enum CalibrationStatus { Draft, Approved, Expired, Revoked, Suspended, Superseded, StaleManifest, Unsupported }
pub struct CalibrationView { pub row: CalibrationRow, pub status: CalibrationStatus,
    pub latest_event: Option<CalibrationEvent>, pub paper_trades: i64, pub live_trades: i64 }
pub struct PinnedCalibration { /* the snapshot entry of 6.5 */ }

/// In-memory source of one run: the usable calibrations of `symbol` for `versions`.
pub struct StoredCalibration { /* label + per-version (Calibration, PinnedCalibration) */ }
impl ScoringSource for StoredCalibration { /* label per 6.5 */ }
impl StoredCalibration { pub fn pinned(&self) -> Vec<PinnedCalibration>; }

/// None when no version has a usable calibration (the caller keeps the fallback source).
/// `stress_ok = stress_ratio * planned_loss <= stress_limit`; `capacity_ok` as stored.
pub async fn load_for_run(tx: &mut Tx<'_>, environment: Environment, symbol: &str,
    versions: &[String], planned_loss: Decimal, stress_limit: Decimal, now: DateTime<Utc>,
) -> Result<Option<StoredCalibration>, StorageError>;

/// T1: the pinned calibration of the run's selected version is still usable for `environment`.
/// Ok(()) for a run whose snapshot pins none. Err: PolicyRejected on paper, LiveDisabled on live.
pub async fn check_pinned(tx: &mut Tx<'_>, run: RunId, environment: Environment,
    now: DateTime<Utc>) -> Result<(), StorageError>;

pub async fn insert(tx: &mut Tx<'_>, connection: ConnectionId, body: &calibration::CalibrationBody)
    -> Result<(Uuid, bool /* created */), StorageError>;
/// Lineages (other than `excluding`) whose calibration for `data_to` passed selection.
pub async fn family_for(tx: &mut Tx<'_>, data_to: NaiveDate, excluding: &[(String, String)])
    -> Result<u32, StorageError>;
pub async fn record_use(tx: &mut Tx<'_>, run: RunId, pinned: &PinnedCalibration,
    symbol: &str, environment: Environment, now: DateTime<Utc>) -> Result<(), StorageError>;
pub async fn list(pool: &PgPool, tenant: TenantId, filter: ListFilter, now: DateTime<Utc>)
    -> Result<Vec<CalibrationView>, StorageError>;
pub async fn get(pool: &PgPool, tenant: TenantId, id: Uuid, now: DateTime<Utc>)
    -> Result<CalibrationView, StorageError>;
pub async fn approve(pool: &PgPool, tenant: TenantId, user: UserId, id: Uuid,
    input: ApproveCalibrationInput /* confirm, digest, note */, min_paper_trades: u32,
    now: DateTime<Utc>) -> Result<CalibrationView, StorageError>;
pub async fn revoke(pool: &PgPool, tenant: TenantId, user: UserId, id: Uuid,
    note: Option<String>, now: DateTime<Utc>) -> Result<CalibrationView, StorageError>;
pub async fn suspend(tx: &mut Tx<'_>, id: Uuid, reason_code: &str, detail: serde_json::Value)
    -> Result<bool, StorageError>;   // false when already suspended or revoked

pub async fn record_bars(tx: &mut Tx<'_>, connection: ConnectionId, bars: &[MarketBar])
    -> Result<u64, StorageError>;    // ON CONFLICT DO NOTHING
pub async fn bars_between(tx: &mut Tx<'_>, connection: ConnectionId, symbol: &str, feed: &str,
    from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Vec<MarketBar>, StorageError>;
pub async fn median_half_spread_bp(tx: &mut Tx<'_>, connection: ConnectionId, symbol: &str,
    from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Option<(Decimal, i64)>, StorageError>;
pub const APPROVE_PREFIX: &str = "APPROVE CALIBRATION ";
```

`approve` and `revoke` write an Activity entry through `crate::activity::log`, as `strategy_approval::approve` does (kind Live): `Calibration cal-… approved for live entries` and `Calibration cal-… revoked`.

### 7.3 Where it replaces `NoCalibration`

- **E, `services/desk-api/src/lib.rs`:** `scoring: Arc::new(storage::scoring::StoredOrNone)` in `AppState::new`, and the field's doc comment rewritten. Nothing else in the file changes. Tests that set `s.scoring` keep working.
- **C2, `crates/storage/src/market_runs.rs::start_in_tx`:** after `scorable` is built and before `score_pairs`:

```rust
let stored = if scoring.defers_to_stored() {
    crate::calibration::load_for_run(tx, mandate.environment, symbol, &scorable,
        mandate.planned_loss, mandate.stress_limit, now).await?
} else { None };
let scoring: &dyn ScoringSource = stored.as_ref().map_or(scoring, |s| s);
```

  then add `"calibrations"` to the snapshot JSON only when `stored` is `Some` (no key otherwise, so no existing snapshot digest changes), and call `calibration::record_use` when a pair is selected. The signatures of `start_market_run` and `requote_market_run` do not change.
- **Call sites, all checked:** `routes/research.rs:150` and `routes/market.rs:60` pass `state.scoring` and so pick up the new default with no edit. `trading/plan_options.rs:598` is a test that injects its own `TestCalibration`; it is unchanged. Nothing else in `services/` or `apps/` names `NoCalibration`. The doc comment at `routes/research.rs:127` ("In production that is `NoCalibration`") is rewritten by E (comment only; E owns that one edit).
- **C2, `crates/storage/src/admission.rs::accept_in_tx`:** for a Market run, after the live gate and before the strategy check, `crate::calibration::check_pinned(tx, d.run_id, d.environment, gate.now).await?`. A calibration revoked, suspended or expired between the decision and T1 refuses the entry; `admit_mandate_authorized` already turns `PolicyRejected` and `LiveDisabled` into a rejected run. This narrows what T1 admits and widens nothing.
- **C2 doc comments to rewrite** (the rule they state is the one the owner replaced): the module docs of `scoring.rs` and `market_runs.rs`, and the selection paragraph of `market_proposal.rs` (comment only, owned by C2 for that edit).

### 7.4 The job (D)

```
deskctl calibrate --symbols AAPL,MSFT --versions ema-crossover@1,range-breakout@3 \
                  --from 2026-07-24 --to 2026-11-30 \
                  [--connection <id>] [--gateway alpaca-paper] [--seed 42] [--valid-days 7]
                  [--no-backfill] [--dry-run]
deskctl calibrate list [--symbol AAPL]
```

`--symbols` defaults to the connection's universe, `--versions` to every Market manifest. Steps of `account_worker::calibrate::run`:

1. Resolve the tenant and connection as `deskctl market poll-once` does; build the data client with the paper data credential files (never the live trading key for data unless the gateway is `alpaca-live`, and then still GET-only).
2. Unless `--no-backfill`: fetch the calendar for the window and `record_sessions`; for each session and each group of 20 symbols fetch bars and `calibration::record_bars`. Idempotent; a session already complete in the table is skipped.
3. For each symbol: read bars and sessions, turn them into `SessionBars` with `market::session::session_bars` (the same function a Market run uses), read the half-spread, build the `CostModel`.
4. `calibration::run::calibrate(&inputs, &params, seed, prior_family)` (pure) for all pairs at once. `prior_family` comes from `storage::calibration::family_for(tx, data_to)`, so splitting the work over several invocations does not shrink the family.
5. Unless `--dry-run`: `storage::calibration::insert` each body in one transaction per pair. Print a table: label, pair, trades, `ev_net`, `lower_bound`, `es95`, score in bp, support and reasons.
6. Exit non-zero only on a data or storage error. "No pair has support" is a normal result.

```rust
pub struct CalibrateArgs { pub tenant: TenantId, pub connection: ConnectionId, pub symbols: Vec<String>,
    pub versions: Vec<String>, pub from: NaiveDate, pub to: NaiveDate, pub seed: u64,
    pub valid_days: u32, pub backfill: bool, pub dry_run: bool }
pub struct CalibrateReport { pub bars_stored: u64, pub pairs: Vec<PairReport> }
pub async fn run(pool: &PgPool, data: Option<Arc<AlpacaDataClient>>, strategies_dir: &Path,
    args: CalibrateArgs) -> anyhow::Result<CalibrateReport>;
```

A nightly schedule is an operator concern (cron calling `deskctl calibrate`); no daemon is added.

### 7.5 API (E) and contract (P0)

All under `/v1`, user session only (`Principal`); the service token is 401; nothing under `/internal`.

| Route | Scope | Result |
|---|---|---|
| `GET /v1/calibrations?symbol=&strategy_version_id=&status=` | `research:read` | `CalibrationList { items: Calibration[] }`, newest first |
| `GET /v1/calibrations/{calibrationId}` | `research:read` | `Calibration`; 404 |
| `POST /v1/calibrations/{calibrationId}/approve` | `live:unlock` | body `{confirm, digest, note?}`; 422 when `confirm` is not `APPROVE CALIBRATION <label>` or `digest` is missing; 409 `CONFLICT` with `reason` one of `not_draft`, `digest_mismatch`, `paper_record`; Idempotency-Key required |
| `POST /v1/calibrations/{calibrationId}/revoke` | `live:unlock` or `risk:pause` | body `{note?}`; idempotent; Idempotency-Key required |

`Calibration` (money and statistics as decimal strings, never numbers):

```
calibration_id, label, digest, symbol, strategy_version_id, manifest_digest, method_version,
feed, universe_size, seed, seed_overridden: bool,
data_from, data_to, selection_from, selection_to, evaluation_from, evaluation_to, data_digest,
family_size, signals, unfilled, selection_trades, sample_size, trade_sessions,
ev_net, lower_bound, es95, stdev, stress_ratio, score_bp,        // nullable strings
lambda, reserved_capital, model_support, support_reasons: string[], capacity_ok,
status: draft|approved|expired|revoked|suspended|superseded|stale_manifest|unsupported,
valid_until, created_at,
approval: { actor_name, occurred_at, note } | null,
suspension: { reason_code, detail, occurred_at } | null,
paper_trades, live_trades, paper_trades_required,
approve_phrase                                                    // "APPROVE CALIBRATION cal-…"
```

`score_bp` is computed by the server with `strategy::score_pair`'s formula for display; the browser does no arithmetic. `paper_trades_required` comes from `DESK_CALIBRATION_PAPER_TRADES` (default 10, minimum 1; a release build refuses 0).

Contract additions by P0: the four operations and the schemas in `contracts/openapi/desk-api.v1.yaml` (`x-owner: CALIB`), the four tables in `contracts/db/schema.sql`, the `calibrations` array in the Market snapshot description, then `scripts/gen-contract-types.sh`. Package B adds `contracts/test-vectors/calibration.json` (a 60-trade series over 24 sessions with the expected `ev_net`, `se`, `lcb_normal` for m = 1 and m = 5, `lcb_boot` for seed 42, `es95`, and `score_bp`); tests assert against it and do not re-derive.

### 7.6 Web (F)

A "Calibrations" section on the Strategy library screen (`apps/desk-web/src/screens/strategies.tsx`), inside each strategy's card dialog, after the existing "Live approval" form. It is placed there, not on the page body, for a reason found in the parity harness: `apps/desk-web/e2e/deviations.ts` has the kinds `text`, `attr`, `remove` and `behaviour` only, and the structural run compares the page body against the reference, so an added page-level section cannot be declared and would fail `20-structure`. Dialog content is covered by `behaviour` rows, which is how the Live approval form (`strategies-live-approval-form`) is recorded. The section lists that strategy version's calibrations across symbols and is built only from classes the dialog already uses: `eyebrow`, `muted`, `mono`, the `Row` label/value component, `formactions`, `btn primary` and `btn danger`.

- One block per calibration, newest first: eyebrow `Calibrations`, a line `AAPL · cal-3fa9c2e1`, rows for status, label, trades (`84 trades · 31 sessions`), out-of-sample window, expected payoff, conservative payoff, tail loss, score, feed, valid until, paper trades (`7 of 10`).
- A failing calibration shows its reasons in plain words (`Too few trades in the evaluation window.`).
- Approve: the same typed-phrase form as the existing Live approval form on that screen, enabled only when the server says status `draft` and `paper_trades >= paper_trades_required`. Revoke: one `btn danger`.
- The API's `strategy_version_id` filter feeds the dialog; the list is fetched when the dialog opens.
- A fixed line under the section title: `A calibration is evidence from past data. It does not promise a profit. Never run against real Alpaca.`
- Empty state: `No calibrations yet. Run deskctl calibrate.`
- Every figure is a server string. No arithmetic in the browser.

This is a state the Ennead_10 reference does not show. One deviation row in `apps/desk-web/e2e/deviations.ts`, then `node tests/ui-parity/gen-deviations.mjs`:

| id | route | kind | reference | app | reason |
|---|---|---|---|---|---|
| `strategies-calibrations-section` | strategies (both books) | behaviour | Strategy card dialog: `Compare in evaluation lab` is the last block | an added section `Calibrations` after the Live approval form (status, evidence figures, typed `APPROVE CALIBRATION <label>`, revoke) | Market runs score from stored calibrations; the owner reviews, approves and revokes them here. The reference predates calibration. |

The row's fields in `deviations.ts` follow `strategies-live-approval-form` (`where`, `ref`, `app`, `reason`). A flow spec asserts the section on the app side. No existing element changes. `ennead10.css` is not edited. If the owner wants a page-level list of all calibrations as well, that needs a new deviation kind in the harness first and is a follow-up.

## 8. Autonomous live: what already holds and what is missing

Traced in the code, not assumed:

1. `market_runs::start_market_run` builds the proposal and calls `decisions::submit_in_tx`. There `authority = mandate.authority`; `Authority::AutoPaper` (shown as "Automatic execution") becomes `DecisionAuthority::MandateAuthorized` (`decisions.rs` near 1915).
2. On a live account `submit_in_tx` calls `live_access::check_entry(..., run_source, automatic = authority == AutoPaper)`. `domain::live::live_gate` requires `live_ready` (flag, five steps, unlock, unexpired, unrevoked, Alpaca live connection), `LiveAuthority::Auto` when `automatic`, and `RunSource::Market`. Then `check_strategy` (an approved Market version; fixture versions never).
3. `decisions::admit_mandate_authorized` calls `admission::accept_gated(.., mandate_authority = true, ..)`. T1 repeats `check_entry` and `check_strategy` under the account lock and applies the live account limits.
4. The worker's dispatch checks again before sending (`live_access::check_send_command`, `dispatch::entry_is_automatic`).

So with a usable calibration, a mandate on "Automatic execution", live authority step 4 set to auto and every live condition met, a started Market run is proposed, admitted and routed without a click. That part already works and this design does not touch it, except that T1 also re-checks the pinned calibration.

What is missing:

| # | Gap | Resolution |
|---|---|---|
| M1 | Nothing starts a Market run without a person. Only `POST /v1/runs` (source market), the requote route and plan options call `start_market_run`; `research_worker.autonomy.dispatch.eligible()` excludes Market runs. | Package I. |
| M2 | The backtest enters at every signal bar. A live run evaluates the signal only at the minute it is started. Without a per-bar trigger the realized trades are a different sample from the calibrated one, and monitoring would compare unlike things. | Package I evaluates every closed bar, keyed per mandate, symbol and bar. |
| M3 | `event-continuation@6` cannot signal on Market data (no `event_surprise` source). It calibrates to zero trades. | None. Stated. The TA library versions are the candidates. |
| M4 | A mandate trades only versions it pins and symbols in `allowed_symbols`. Existing mandates adopt versions only when the user edits them. | The owner edits the mandate. No automatic adoption. |
| M5 | An approval lasts until `valid_until` (7 days by default). Unattended live trading beyond that needs a person to approve the next calibration. | Open decision O-2. |
| M6 | Alpaca live, Alpaca data and live Target 2 have never run against the real service. | Paper first; say so in every report. |

### Package I: deterministic scan

`services/account-worker/src/market_scan.rs`, called by the ingest loop after a poll that stored at least one new closed bar for a connection (P0 adds the one call). It involves no model and no text.

- Flag `DESK_MARKET_SCAN`: `off` (default), `paper`, or `paper+live`. `paper+live` is not used until the owner decides O-1; with it, every live condition still applies at submission, T1 and send, and with the operator flag off (including exits-only) no entry is possible.
- For the connection's account: each active, unpaused mandate with authority `AutoPaper` and no outstanding order or position, each symbol in `allowed_symbols` that is in the universe and has a usable calibration for at least one pinned version in the mandate's environment.
- Dry evaluation first, so an idle minute writes nothing: C2 exposes

```rust
/// Read-only: would a Market run of (mandate, symbol) at `now` select a pair? Runs the same
/// eligibility, signal, calibration load and scoring as `start_in_tx`, writes nothing.
pub async fn would_qualify(pool: &PgPool, tenant: TenantId, mandate: MandateId, symbol: &str,
    strategies_dir: &Path, now: DateTime<Utc>) -> Result<bool, StorageError>;
```

  (`start_in_tx` is refactored so both paths share one evaluation function.)
- When it would qualify: `start_market_run` with `trigger = "scan"`, `scoring = Arc::new(StoredOrNone)`, and `idempotency_key = "scan:{mandate_id}:{symbol}:{session_date}:{bar}"`. A repeated poll of the same bar is the same request. `workflow_run.trigger` is free text (no CHECK).
- First step for the implementer: confirm the `desk_worker` role may write what `start_market_run` writes (0006 grants `SELECT, INSERT, UPDATE` on the tables that existed then; later tables grant per migration). If one grant is missing, report `BLOCKER:` and do not add a grant without the lead.
- At most one start per mandate per bar; symbols in sorted order; the next symbol is tried only if the first start abstained.

## 9. Safety and proof

### 9.1 Monitoring and automatic suspension (G)

Run by the worker after booking closes a Market run's position (P0 adds the one call) and on the reconcile interval.

A realized trade of a calibration is a closed run with a `desk.calibration_use` row and at least one entry fill (a run whose entry never filled is not a trade, as an unfilled signal is not one in the backtest). Its normalized result uses the same convention as 4.4: `x = gross_usd * R / entry_notional - fee_per_execution * executions`, where `gross_usd` is the run's realized P&L before fees from the ledger postings (the same accounts `summary::performance` reads), `entry_notional` is the sum of quantity times price of the run's entry fills, `executions` is the run's count of fills and `fee_per_execution` is the calibration's cost-model value. Using the modelled fee on both sides compares like with like; the fees actually charged stay in the ledger and the receipt. Paper and live trades are tested together per calibration and reported separately.

With `n` realized trades, mean `x_bar`, and the calibration's `lower_bound`, `es95`, `stdev`:

| Reason code | Test | Why |
|---|---|---|
| `loss_streak` | the last 3 trades each have `x < -es95` | three tail-sized losses in a row is far outside the predicted tail |
| `below_lower_bound` | `n >= 8` and `(x_bar - lower_bound) / (stdev / sqrt(n)) < -2.58` | the realized mean is significantly below the conservative bound; a constant boundary checked after every trade, so false suspensions are somewhat more frequent than 0.5%, which is the safe direction |
| `drawdown` | cumulative `sum(x) <= -3 * es95` | bounds the total damage of one calibration |

On a trip: `calibration::suspend(tx, id, reason_code, detail)` with the figures in `detail`. Effects: the status becomes `suspended`; `load_for_run` no longer returns it; the next run of the pair abstains with `NO_MODEL_SUPPORT`; T1 refuses a pending decision that pinned it; an open position is not touched (its stops, targets, time stop and flatten continue as they are). A suspension never un-suspends.

Where it shows: the status and reason on the Calibrations section and in `GET /v1/calibrations`; an Activity entry (`Calibration cal-… suspended: realized trades fell below its lower bound`). It is not a reconciliation break (the break kinds are a CHECK in frozen 0005 and the live slices are adding kinds). When 0032 `alert_outbox` has merged, a follow-up writes one row there with kind `calibration_suspended`, severity `warning`; this design does not depend on it.

```rust
// crates/storage/src/calibration_monitor.rs
pub struct RealizedTrade { pub run_id: RunId, pub environment: Environment, pub closed_at: DateTime<Utc>, pub x: Decimal }
pub async fn realized(tx: &mut Tx<'_>, calibration: Uuid) -> Result<Vec<RealizedTrade>, StorageError>;
pub fn verdict(trades: &[RealizedTrade], lower_bound: Decimal, es95: Decimal, stdev: Decimal)
    -> Option<(&'static str, serde_json::Value)>;          // pure
pub async fn check(tx: &mut Tx<'_>, calibration: Uuid) -> Result<Option<&'static str>, StorageError>;
/// The calibration's own closed paper trades (9.2).
pub async fn paper_record(tx: &mut Tx<'_>, calibration: Uuid) -> Result<Vec<RealizedTrade>, StorageError>;
/// Whether any calibration of the lineage was suspended since `since`.
pub async fn lineage_suspended_since(tx: &mut Tx<'_>, symbol: &str, strategy_version_id: &str,
    since: DateTime<Utc>) -> Result<bool, StorageError>;
```

### 9.2 Paper first

A calibration can be approved for live only when it has a paper record. As the brief states it, and as built by default:

- the calibration itself has at least `K` closed paper trades (default 10, `DESK_CALIBRATION_PAPER_TRADES`);
- `verdict` over those trades returns nothing;
- no calibration of the lineage was suspended in the last 45 days.

This is strict on purpose and has a practical cost: a calibration lives 7 days by default, and ten paper trades of one pair in a week may not happen. The owner can lengthen `--valid-days` (up to 28) so a calibration has time to earn its record. Counting the paper trades of earlier calibrations of the same lineage would make approval much easier to reach and is a loosening of the brief, so it is not built: it is open decision O-4. `calibration::approve` calls `calibration_monitor::paper_record` and `calibration_monitor::lineage_suspended_since`. The paper trades come from Alpaca paper (a Market run never routes to the simulator), so the record also exercises the real paper venue.

### 9.3 Tests

Pure crate (A, B), written test-first:

| Test | Asserts |
|---|---|
| positive edge | synthetic sessions built so a known rule gains a fixed amount per trade: `ev_net` within 2% of the constructed edge less the modelled costs |
| zero edge, engine | 20 seeded driftless walks, 30 sessions each, real cost model: `ev_net <= 0` for at least 18, and `lower_bound <= 0` for all 20 |
| negative edge | a constructed losing rule: `ev_net < 0`, `lower_bound < ev_net`, no support |
| false-positive rate, statistics | 1000 seeded zero-mean trade series (60 sessions, 1 to 4 trades per session, within-session correlation 0.5, Student-t with 4 degrees of freedom scaled to the stop size), `m = 1`: the share with `lower_bound > 0` is at most 0.13 (nominal 0.10 plus three standard errors); with `m = 10` at most 0.03 |
| fills | entry never at the signal bar's close; no fill when the next bar never trades at the limit; a gap through the stop fills at the open less slippage; stop beats a target in the same bar |
| reuse | the engine's signal for a bar equals `strategy::market_signal` on the same slice (property test over random bars); exit decisions equal `execution::next_exit` |
| determinism | the same inputs and seed give the same `CalibrationBody` digest; another seed changes only `lcb_boot`-dependent fields |
| rounding | `lower_bound` rounds down, `es95` up, per the test vector |
| event-continuation@6 | zero signals, `too_few_trades`, no support |

Storage and services:

| Test | Package | Asserts |
|---|---|---|
| `NoCalibration` fallback | C2 | with `StoredOrNone` and no rows, a Market run abstains `NO_MODEL_SUPPORT`, label `no calibration`, as today |
| draft on paper, not on live | C1, C2 | the same draft scores a paper run and yields `NO_MODEL_SUPPORT` on a live account |
| expired, revoked, suspended, superseded, stale manifest | C1 | each yields no calibration; expiry is read against the passed `now` |
| pinned and re-checked | C2 | the snapshot holds id and digest; revoking between decision and T1 refuses the entry |
| append-only and roles | C1 | as `desk_worker`: an `approve_live` insert is refused by the policy; as `desk_api`: a `suspend` insert is refused; `UPDATE` and `DELETE` are refused for both; another tenant sees nothing |
| approve preconditions | C1, E | wrong phrase 422; digest mismatch, non-draft and missing paper record 409; service token 401 |
| suspension | G | each of the three verdicts on a constructed trade list; a suspended calibration stops scoring |
| scan | I | off by default; one run per mandate, symbol and bar; nothing written on a bar without a signal; a live mandate is skipped under `paper` |
| live still refused | H | an approved calibration on a live account with, in turn, the operator flag off, no GO LIVE, expired authority, revoked authority, a non-Alpaca-live connection, an unapproved strategy version: every case `LIVE_DISABLED`, no order intent |

Tests run handlers as `desk_api` / `desk_worker`, never the superuser. Storage tests use `#[sqlx::test(migrator = "storage::MIGRATOR")]`. desk-api tests live under a `platform` module path.

## 10. Invariants check

- **Live gate:** not widened. Calibration is one more condition that can refuse. Agents and the research worker have no route, grant or tool that creates, approves or revokes a calibration.
- **Decimal:** all prices, P&L and statistics are `rust_decimal`; the square root uses `rust_decimal`'s `maths` feature; API and TS carry strings. The bootstrap's random index is an integer from `SplitMix64`. No `f64`.
- **Determinism:** `crates/calibration` takes time and seed as inputs and never reads the clock. `serde_json` `preserve_order` stays off (digests rely on sorted keys).
- **Two expiries:** untouched. `valid_until` is a third, separate thing: wall clock, read only by the loader and `check_pinned`.
- **Tenancy:** RLS on all four tables through `storage::tx::scoped`.
- **Ledger:** untouched; monitoring only reads postings.
- **A model's text never advances a trade:** the scan and the scorer are deterministic Rust; no model output is an input to either.

## 11. Package details

### 11.1 P0: seams (lead, serial)

- Ask the owner before touching `Cargo.toml` and `Cargo.lock` (project rule). The workspace already globs `crates/*`; add `calibration = { path = "crates/calibration" }` to `[workspace.dependencies]` and let the lock gain the one package entry.
- `crates/calibration/Cargo.toml`: depends on `domain`, `market`, `features`, `strategy`, `execution`, `sim`, `rust_decimal`, `serde`, `serde_json`, `chrono`, `thiserror`; dev: `proptest`, `rust_decimal_macros`. No new external crate.
- `crates/calibration/src/lib.rs`: `pub mod types; pub mod fill; pub mod engine; pub mod stats; pub mod run;` with empty module files for A and B to fill.
- `types.rs` exactly as in 11.2.
- Migration 0034 exactly as in 6.1.
- Contract edits of 7.5 and type regeneration.
- **Stubs carry the frozen signatures, not empty modules.** Packages call each other (C1 calls G's `paper_record` and `lineage_suspended_since`; G calls C1's `suspend`; I calls C2's `would_qualify`; D calls C1 and B; E calls C1; B calls A's `backtest`). P0 therefore writes every public type and function signature of sections 7.1, 7.2, 7.4, 8, 9.1, 11.3 and 11.4 into its stub file with a body of `unimplemented!("<package id>")`, so each package compiles against the others from the first minute and replaces only the bodies in the files it owns. `would_qualify` is stubbed in `market_runs.rs` (C2 then owns that file). A test that reaches an `unimplemented!` body of another package is marked `#[ignore = "needs <package id>"]` and listed in the report; H removes the ignores.
- One-line registrations, each with its stub module so later packages touch only their own files: `pub mod calibration; pub mod calibration_monitor;` in `crates/storage/src/lib.rs`; `.merge(calibrations::routes())` and `mod calibrations;` in `services/desk-api/src/routes/mod.rs`; `pub mod calibrate; pub mod calibration_monitor; pub mod market_scan;` plus the two call sites (after booking closes a Market position; after an ingest poll) in `services/account-worker/src/lib.rs` / `ingest.rs`, each calling a stub that returns `Ok(())`; the `Calibrate` subcommand in `apps/deskctl/src/main.rs` delegating to `calibrate::run`; `storage` and `account-worker` gain the `calibration` dependency.
- Acceptance: `cargo check` of each touched crate passes with the stubs; `make contracts` passes.

### 11.2 Shared types (`crates/calibration/src/types.rs`, frozen)

```rust
pub const METHOD_VERSION: &str = "calib@1";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MethodParams {
    pub reserved_capital: Decimal,      // 2000.00
    pub lambda: Decimal,                // 0.10
    pub alpha: Decimal,                 // 0.10
    pub selection_sessions: u32,        // 30
    pub evaluation_sessions: u32,       // 60
    pub min_selection_trades: u32,      // 10
    pub min_trades: u32,                // 40
    pub min_trade_sessions: u32,        // 20
    pub min_span_sessions: u32,         // 40
    pub recent_sessions: u32,           // 20
    pub min_recent_trades: u32,         // 5
    pub max_gap_to_end_sessions: u32,   // 3
    pub min_coverage_pct: Decimal,      // 80
    pub bootstrap_resamples: u32,       // 4000
    pub stress_floor: Decimal,          // 2
    pub valid_days: u32,                // 7
}
impl Default for MethodParams { /* the values above */ }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CostModel {
    pub half_spread_bp: Decimal,
    pub slippage_bp: Decimal,
    pub stop_slippage_bp: Decimal,
    pub fee_per_execution: Decimal,
    pub half_spread_source: String,     // "floor" | "stored_quotes"
}

/// One regular session. `bars[i].bar` = whole minutes since `open_at`, ascending, gaps allowed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionBars {
    pub date: NaiveDate,
    pub open_at: DateTime<Utc>,
    pub close_at: DateTime<Utc>,
    pub bars: Vec<market::Bar>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExitLeg { pub rule: String, pub bar: u32, pub quantity: i64, pub price: Decimal }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Trade {
    pub session: NaiveDate,
    pub signal_bar: u32,
    pub entry_bar: u32,
    pub exit_bar: u32,
    pub quantity: i64,
    pub entry_price: Decimal,
    pub gross_usd: Decimal,
    pub executions: u32,
    pub net_per_reserved: Decimal,
    pub exits: Vec<ExitLeg>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Backtest {
    pub trades: Vec<Trade>,             // entry-time order
    pub signals: u32,
    pub unfilled: u32,
    pub unresolved: u32,
    pub late: u32,                      // dropped by the entry cut-off (4.1)
    pub median_coverage_pct: Decimal,
    pub p10_bar_volume: i64,
    pub median_close: Decimal,
}

#[derive(Debug, Clone)]
pub struct PairData<'a> {              // borrowed inputs of one pair; never serialised
    pub symbol: &'a str,
    pub manifest: &'a strategy::StrategyManifest,
    pub sessions: &'a [SessionBars],
    pub cost: CostModel,
    pub feed: &'a str,
    pub universe_size: u32,
}

/// Everything that is digested and stored (6.2). Money rounded as in 4.6.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalibrationBody {
    pub symbol: String, pub strategy_version_id: String, pub manifest_digest: String,
    pub method_version: String, pub params: MethodParams, pub cost_model: CostModel,
    pub seed: u64, pub feed: String, pub universe_size: u32,
    pub data_from: NaiveDate, pub data_to: NaiveDate,
    pub selection_from: NaiveDate, pub selection_to: NaiveDate,
    pub evaluation_from: NaiveDate, pub evaluation_to: NaiveDate,
    pub data_digest: String, pub family_size: u32,
    pub signals: u32, pub unfilled: u32, pub selection_trades: u32,
    pub sample_size: u32, pub trade_sessions: u32,
    pub ev_net: Option<Decimal>, pub lower_bound: Option<Decimal>, pub es95: Option<Decimal>,
    pub stdev: Option<Decimal>, pub stress_ratio: Option<Decimal>,
    pub model_support: bool, pub support_reasons: Vec<String>, pub capacity_ok: bool,
    pub lambda: Decimal, pub reserved_capital: Decimal,
    pub valid_until: DateTime<Utc>,
}
impl CalibrationBody { pub fn digest(&self) -> String; pub fn label(&self) -> String; }

#[derive(Debug, thiserror::Error)]
pub enum CalibrationError {
    #[error("no relative exit in {0}")] NoRelativeExit(String),
    #[error("sessions are not in ascending date order")] Unordered,
    #[error("arithmetic overflow")] Overflow,
}
```

Decimal fields serialise as strings (`rust_decimal` `serde-with-str` is already a workspace feature).

### 11.3 A: engine

```rust
// fill.rs
pub fn entry_limit(close: Decimal, cost: &CostModel) -> Decimal;
pub fn entry_fill(limit: Decimal, next: &market::Bar, cost: &CostModel) -> Option<Decimal>;
pub fn stop_fill(stop: Decimal, bar: &market::Bar, cost: &CostModel) -> Option<Decimal>;
pub fn close_rule_fill(next_open: Option<Decimal>, close: Decimal, cost: &CostModel) -> Decimal;
pub fn synthetic_quote(symbol: &str, bar: &market::Bar, cost: &CostModel) -> market::Quote;
// engine.rs
pub fn backtest(pair: &PairData<'_>, params: &MethodParams) -> Result<Backtest, CalibrationError>;
```

Tests: rows "positive edge", "zero edge, engine", "negative edge", "fills", "reuse", "event-continuation@6" of 9.3. Acceptance: `cargo test -p calibration --locked engine` passes; no `f64`, no `Utc::now`, no IO in the crate.

### 11.4 B: statistics and the pure job

```rust
// stats.rs
pub struct Split { pub selection: Vec<NaiveDate>, pub evaluation: Vec<NaiveDate> }
pub fn split(sessions: &[NaiveDate], p: &MethodParams) -> Option<Split>;
pub struct ClusterMean { pub mean: Decimal, pub se: Decimal, pub trades: u32, pub sessions: u32 }
pub fn cluster_mean(x: &[(NaiveDate, Decimal)]) -> Option<ClusterMean>;
pub fn bonferroni_z(alpha: Decimal, family_size: u32) -> Option<Decimal>;
pub fn bootstrap_lcb(x: &[(NaiveDate, Decimal)], alpha: Decimal, resamples: u32, seed: u64) -> Option<Decimal>;
pub fn stop_floor(manifest: &strategy::StrategyManifest, cost: &CostModel, p: &MethodParams) -> Option<Decimal>;
pub fn pair_seed(seed: u64, symbol: &str, strategy_version_id: &str) -> u64;
pub fn data_digest(feed: &str, sessions: &[SessionBars]) -> String;
// run.rs: backtests every pair (engine), selects on A, sets the family size, evaluates on B.
// `prior_family`: lineages already calibrated with selection passed for the same `data_to` (4.6).
pub fn calibrate(pairs: &[PairData<'_>], params: &MethodParams, seed: u64, prior_family: u32)
    -> Result<Vec<CalibrationBody>, CalibrationError>;   // one body per pair, input order
```

`run.rs` calls only `engine::backtest` from package A (signature frozen above), so B can build against a stub. Tests: "false-positive rate, statistics", "determinism", "rounding", the test vector. Acceptance: `cargo test -p calibration --locked stats run` passes.

### 11.5 C1, C2, D, E, F, G, I

Interfaces are in 6.1, 7.1 to 7.6, section 8 and 9.1. Acceptance per package: its rows of 9.3 pass with the commands of the project `verify` skill for the files it changed, then the `invariants-reviewer` subagent on the diff.

- **C1** owns only `calibration.rs` and its test file. It reads `desk.strategy_version` for the manifest digest and nothing of the ledger.
- **C2** owns the three edited storage files. It must keep every existing storage test green and unedited (`fix_mkt2`, `fix3_news`, `market_live`, `market_run_start`, `chandelier_trail`, `final_target`, `fix2_gate`, `scoring`): with an injected source no snapshot byte changes.
- **D** never writes `desk.market_observation`.
- **E** changes one expression and one comment in `lib.rs`, and one comment in `routes/research.rs`.
- **F** does not edit any `ennead*.css`.
- **G** inserts only `suspend` events (the policy would refuse anything else).
- **I** is inert unless `DESK_MARKET_SCAN` is set.

### 11.6 H: acceptance

`tests/acceptance/tests/calibration.rs`, built on the harness of `market_proofs.rs` (the local Alpaca stub; a Market run cannot route to the fixture simulator, so "fill on the simulator" in the brief becomes "fill on the Alpaca paper stub"):

1. Synthetic history with a constructed positive edge is written to `desk.calibration_bar` and `desk.market_session`; `account_worker::calibrate::run` with `backfill: false` stores a calibration with support.
2. Paper: with the scan on `paper`, live-shaped bars are ingested; a Market run starts on the signal bar, pins the calibration, is admitted (automatic execution), fills on the stub, exits by its rules, is booked once. The receipt names the calibration label and digest.
3. A zero-edge history yields no support; the same run abstains `NO_MODEL_SUPPORT` and names the calibration's reasons.
4. Approval is refused (409 `paper_record`) before the calibration has ten paper trades of its own and accepted after; a second tenant sees none of it.
5. Live: the row "live still refused" of 9.3, one case per missing condition, plus the positive case behind the testkit stub with every condition met (reported as "stub only, never real Alpaca").
6. Parity: for one replayed session, the engine's exits (rule, bar, quantity) equal the exits the worker's supervisor produced for the same bars on the stub.
7. Suspension: three constructed tail losses suspend the calibration; the next run abstains; the open position's stop is untouched.
8. Two runs of the whole test with seed 42 store the same calibration digest.

## 12. Open owner decisions (not assumed)

- **O-1. May the scan start live runs?** Default in this design: no (`DESK_MARKET_SCAN=paper`). `paper+live` exists as a value but is to be set only after the owner says so. Without it, a live Market run still needs a person to start it; from there on it is automatic.
- **O-2. May an approval carry over to the next calibration of the same lineage?** Default: no. Each calibration is approved by a person at its digest, as strategy versions are. Unattended live trading therefore pauses when the approved calibration expires (7 days by default, 28 at most). A standing approval would let a scheduled job put new numbers live without a person and is a widening the owner would have to state.
- **O-3. Paper record size.** Default `K = 10` paper trades of the calibration itself.
- **O-4. May the paper record count earlier calibrations of the same pair?** Default: no (the brief says the calibration must have produced the trades). Saying yes makes live approval reachable for slow-trading pairs within a 7-day calibration, at the price of approving numbers that have less paper evidence of their own.

## 13. Not in scope

- Tuning or optimising strategy parameters.
- Editing any manifest. Their `notes` still say "no calibration artifact … abstains with NO_MODEL_SUPPORT"; changing them would change the content digest and void approvals. The calibration lives in the database, not in the manifest's `calibration_artifact` field.
- Short selling, overnight holds, portfolio-level risk across pairs (the mandate's one-position gate and the live account limits remain the only cross-pair controls).
- A calibration API that runs jobs; jobs are run by the operator.
- Documents the lead updates after the build: the invariants paragraph of `CLAUDE.md` (one sentence: calibration supplies scores only and never widens the live gate) and the "Limits" section of the TA library design.
