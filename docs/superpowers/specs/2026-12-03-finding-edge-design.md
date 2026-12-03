# Finding edge: why the crew found none, and what to build next (design, 2026-12-03)

Status: design for review. Nothing here is built. Design only, no code.
Builds on `2026-12-01-market-calibration-design.md` (calibration) and `2026-12-02-real-desk-design.md` (discovery).
Numbers in section 2 were read today from the owner's paper desk database (read-only queries, Alpaca paper, IEX feed).

Not verified, and repeated wherever results are reported: Alpaca live has never been exercised against the real
service. Live Target 2 has never run against real Alpaca. Alpaca **news history**, **historical quotes** and the
**screener** have never been exercised by this codebase for history; every path, limit and history depth named here
is from memory of Alpaca's public documentation and must be confirmed by the lead before the slice that uses it starts.
What has run on the real paper desk: live polling of quotes, bars and news, and the screener, assets and snapshots
calls (`source_status` shows each `ok` on 2026-12-02 and 2026-12-03). History paths have not.

## 1. One-screen summary

- **The no-trade result is real, not a bug in the bar.** The nine technical strategies have a gross edge of about
  zero on one-minute bars. The loss you see is almost exactly the modelled trading cost. The 3 bp spread floor is
  under half of that cost on ETFs. Fixing it is right and makes no pair qualify.
- **Two real faults were found.** (1) The spread filter rejects AAPL, NVDA, JPM and 33 others on a single bad IEX
  snapshot quote (AAPL "114 bp", ABBV "1086 bp"; real spreads are about 1 bp). (2) The cost model uses one floor for
  every symbol, which is too high for ETFs and too low for some stocks on IEX quotes.
- **News cannot work today for two separate reasons.** There is no news history, and `event-continuation` needs
  `event_surprise` (actual vs consensus earnings), which no source provides. A backfill fixes the first only.
- **What to build first (wave 1, no new permission needed):** measured per-symbol costs, a robust spread for
  discovery, a news backfill, and two new intraday strategies that trade less and hold longer
  (`intraday-momentum@1`, `news-reaction@1`). Same engine, same bar.
- **What needs your decision (wave 2):** a paper-only exploration lane, pooled calibration for rare events (gap and
  earnings drift), and overnight holds (daily-bar swing and relative strength).
- **Honest expectation.** Published edges on liquid large caps are small next to this bar. After wave 1 the most
  likely screen is still "none showed an edge". The design never lowers the bar and never claims profit. One trade
  that wins or loses proves nothing about edge.

## 2. Diagnosis

### 2.1 Units first

`ev_net`, `lower_bound` and `es95` are **USD per 2000.00 of reserved capital**, not basis points (calibration design
4.4). 1.00 USD here is 5 bp. So an `ev_net` of -2.2 is about **-11 bp per trade**. The brief's "bp" label was wrong;
the numbers are right.

### 2.2 What the 110 calibrations say (10 symbols x 11 versions, 2026-07-28 to 2026-12-02)

| Strategy | Trades in B (avg) | `ev_net` avg (min to max) | `lower_bound` avg | `es95` |
|---|---|---|---|---|
| ema-crossover@1 | 208 | -2.18 (-2.55 to -1.83) | -2.63 | 22.40 |
| macd-adx-trend@1 | 203 | -2.24 (-2.98 to -1.52) | -2.76 | 22.40 |
| opening-range-breakout@1 | 161 | -2.03 (-2.46 to -1.59) | -2.54 | 22.40 |
| range-breakout@3 | 998 | -2.16 (-2.43 to -1.89) | -2.35 | 23.59 |
| trend-following@5 | 927 | -2.16 (-2.39 to -1.94) | -2.35 | 23.59 |
| rsi-bollinger-reversion@1 | 121 | -2.10 (-2.77 to -1.15) | -2.60 | 18.40 |
| vwap-reversion@1 | 402 | -2.41 (-3.10 to -1.98) | -2.75 | 18.40 |
| zscore-reversion@1 | 379 | -2.25 (-2.52 to -1.83) | -2.54 | 18.40 |
| squeeze-breakout@1 | 24 | -2.00 (-2.83 to -0.63) | -3.44 | 22.40 |
| event-continuation@4, @6 | 0 | none | none | none |

All 110 fail `selection_failed`. The family size is 1 everywhere, so Bonferroni is not what stops them.

### 2.3 How much is cost

Modelled cost of one round trip, per 2000.00 (1 bp = 0.20):

| Exit | Spread + slippage | Fees | Total |
|---|---|---|---|
| Rule exit (trail, target, time stop) | 2 x (3 + 2) bp = 2.00 | 0.20 to 0.30 | **2.20 to 2.30** |
| Stop exit | (3 + 2) + (3 + 5) bp = 2.60 | 0.20 | **2.80** |

The average `ev_net` per strategy is -2.0 to -2.4. So **the gross edge is about zero (within roughly 0.5 either way)
for every strategy on average.** Single pairs range from -3.10 to -0.63; none is positive. The strategies are not
losing on direction. They are flat, and the costs are the loss.

What the floor is worth: with a true ETF half-spread of 0.5 bp the same round trip costs 1.20 to 1.80. The floor is
about 1.00 of the 2.20 to 2.80, **under half**. With measured costs the ETF pairs would sit near -1.2, still negative.

And there is a second hurdle on top: the score needs `lower_bound > lambda x es95 = 0.10 x 22.40 = 2.24` (about
11 bp per trade, after costs, at the conservative bound). A strategy with zero gross edge is about 3.5 to 4.5 USD
(17 to 22 bp) per trade away from qualifying. No cost fix closes that. Only a strategy with a real gross edge does.

This matches what is generally known: simple indicator rules on one-minute bars of the most liquid US names do not
beat costs. Hundreds of trades per pair mean this is a firm measurement, not bad luck.

### 2.4 Fault: the discovery spread

Today's scan (93 considered): 36 `SPREAD_WIDE`, 23 `NEW_SYMBOL_CAP`, 19 `PRICE_BELOW_MIN`, 5 `ILLIQUID`, 10 passed.
The `SPREAD_WIDE` spreads are not real: MA 10.6 bp, META 41, NVDA 85, AAPL 114, TSLA 151, GOOGL 262, JPM 553,
UNH 1044, ABBV 1086. The scan ran at 10:15 New York time, in session. The filter reads one IEX snapshot quote per
symbol (`discovery.rs`, `spread_bp(s.bid, s.ask)`). The exact cause is **unconfirmed**: either the quote is stale
(`SnapshotRow` carries no quote time, so staleness cannot be checked today) or IEX's own book is thin and its top
quote is far from the national best. Both are likely. Either way a single sample is not a measurement. A freshness
check alone would only turn these into `NoData`, still unwatched, so the fix is a robust measured spread (section 3),
not a looser threshold. Slice E also reads the snapshot quote time and records how old it was, to settle the cause.

Also: 23 symbols already passed every check and wait only on `max_new_per_day = 5`. They join over the next days.

### 2.5 Fault: the cost floor

Stored quotes on the desk (about 375 per symbol, one to two days, IEX, so under the 500 needed and the floor applied):

| Symbol | Median half-spread (bp) | p90 (bp) | Today's model | Measured would be |
|---|---|---|---|---|
| IWM | 0.36 | 0.36 | 3 | lower |
| TLT | 0.63 | 1.25 | 3 | lower |
| QQQ | 0.67 | 2.17 | 3 | lower |
| XLE | 0.79 | 1.58 | 3 | lower |
| XLV | 0.82 | 0.82 | 3 | lower |
| TQQQ | 0.95 | 1.89 | 3 | lower |
| KO | 1.05 | 1.06 | 3 | lower |
| SPY | 2.04 | 3.40 | 3 | about the same |
| AMZN | 3.87 | 9.14 | 3 | **higher** |
| MSFT | 7.08 | 15.62 | 3 | **higher** |

So a measured model moves costs both ways. IEX quotes overstate the national spread (SPY's real half-spread is near
0.1 bp), which errs on the safe side.

## 3. Measured costs (replaces calibration design 4.3)

### 3.1 The samples

One table, `desk.spread_sample` (migration 0036), one row per (connection, symbol, feed, session date, sample
instant): `half_spread_bp numeric`, `quotes int`, `source text` (`history` or `stored`). RLS, worker writes, API reads.

- **`history` (preferred).** Alpaca historical quotes, `GET {data}/v2/stocks/{symbol}/quotes?start&end&limit&feed`
  (**unverified path, limits and plan coverage**; GET-only, new `crates/brokers/src/alpaca_quotes.rs`). Six fixed
  instants per session in New York time: 09:35, 10:30, 12:00, 13:30, 15:00, 15:55. For each, the quotes in
  `[T, T + 60 s)`, at most 100. The sample is the **median** `(ask - bid) / (ask + bid) x 10000` of the valid quotes
  (bid > 0, ask > bid, not flagged halted). No valid quote means no sample. Feed: `sip` when the plan serves it,
  otherwise the connection's feed. The open and close instants are in on purpose: spreads are widest there.
- **`stored` (fallback).** The same statistic from `desk.market_observation` quotes the ingest already stores, bucketed
  to the same instants (nearest quote within 60 s). Exists only for universe symbols.

Sessions sampled for a calibration: every 5th session of the data window plus the last 5 (about 40 of 180). This is
the answer to "recent quotes applied to a 4-month window": the samples come from the window itself when history is
served. When only `stored` samples exist the model says so (`source`), and the calibration is as honest as today's.

Budget: about 240 calls per symbol once, then 6 per session. The existing throttle applies. The job runs off the
ingest loop, as calibration does.

### 3.2 The rule (pure, `crates/calibration/src/cost.rs`, TDD)

```
samples   = spread_sample rows of the symbol and feed inside the data window, regular session only
qualified = samples.len() >= 60  and  distinct sessions >= 12
half_tick_bp = 0.005 / median_close x 10000            (a spread cannot be under one cent)

half_spread_bp =
    qualified:      max( p75(samples), half_tick_bp, 0.25 )     rounded up to 0.01
    not qualified:  3                                           (today's floor becomes the default, not a floor)

half_spread_source = "history_sip" | "history_iex" | "stored_iex" | "default"
slippage_bp = 2, stop_slippage_bp = 5, fee_per_execution = manifest value      (all unchanged)
```

- p75, not the median: a conservative percentile, taken over samples that include the open and the close.
- It can go **above** 3 (MSFT and AMZN on IEX today). There is no cap.
- The synthetic quote of the engine (4.1) and the fill model (4.2) read `half_spread_bp` as before. Nothing else changes.
- `CostModel` gains `half_spread_samples`, `half_spread_sessions`, `half_spread_percentile`. They are stored and
  digested, so `METHOD_VERSION` becomes `calib@2`. Old `calib@1` rows stay as history and are superseded by the next job.
- Realized fills are already compared with the calibration by the monitor. That stays the check on this model.
- The 0.10 fee per execution is far above Alpaca's real regulatory fees. It is a manifest value and is left alone.

### 3.3 Discovery uses the same samples (full spread, not half)

`SymbolFacts.spread_bp` is the **full** spread; the cost model uses the **half** spread. Rule for the filter:

```
spread_bp = 2 x median(samples of the last 5 sessions)   when >= 9 samples from >= 3 sessions
          = unknown (NoData, fail closed)                otherwise
```

For candidates the scan samples three instants (10:30, 12:00, 15:00) of the last 5 sessions: 15 calls per new
candidate, 3 per day after. `max_spread_bp = 10` does not change. If the history endpoint is refused, the scan keeps
today's snapshot rule and reports `spread: snapshot` in `source_status`, so it is never worse than now.

Expected effect: most of the 36 `SPREAD_WIDE` names pass on `sip` samples. On IEX-only samples large caps may still
measure wide (MSFT full spread about 14 bp) and stay out. That is a data-plan limit, not a filter fault (owner
question Q4).

## 4. News

### 4.1 Backfill

- Source: `AlpacaNewsClient::news` (`GET {data}/v1beta1/news`, 50 items a page, 100 pages a call). **Never run
  against the real service for history; depth and rate are unverified.** A busy large cap can exceed 5,000 items in
  four months, so the backfill asks one symbol and one week per call.
- Store: the existing `desk.news_item` through `market_data::record_news` (idempotent on the vendor id). No new table.
  Checked: `latest_news_at` reads `max(published_at)`, and the run readers use freshness windows, so older rows change
  nothing live.
- New worker module `news_backfill.rs`, run by the calibrate job for the symbols and window it is about to calibrate,
  and by `deskctl market news-backfill`.
- **No look-ahead.** A backfilled row's `received_at` is today, so replay never reads it. An item is usable from
  `published_at + 120 s`, rounded up to the next bar close. The 120 s is a first guess for the poll interval plus
  vendor delay; P0 replaces it with the p90 of `received_at - published_at` over live-polled rows once a week of
  them exists (4 rows today), never below 120 s. It is a method constant and is digested. Headline edits
  (`updated_at`) are ignored.
- News joins the calibration's data digest (`[published_at, venue_id, symbols]` per item).

### 4.2 What `event-continuation` needs, and why backfill does not unblock it

It depends on `event_surprise`: actual vs consensus earnings. Alpaca news has headlines only. The manifest and
`market_signal` both say no proxy is substituted. That stays. A real source would be a paid or third-party earnings
feed (a new outside service and key: owner question Q5). Until then `event-continuation@4/@6` keep abstaining.

### 4.3 Per-symbol news features (pure, new `crates/features/src/context.rs`)

From clustered headlines (`market::news::cluster_news`, so one story counts once) and the session's bars:

| Feature | Meaning |
|---|---|
| `news_age_min` | minutes since the newest usable story cluster about the symbol; none if older than 30 |
| `news_cluster_size` | headlines in that cluster (more sources, more weight) |
| `news_reaction_bp` | return from the close of the bar before the story became usable to the current close |
| `relative_volume` | volume since the story vs the same minutes' average over prior bars of the session |

A new strategy uses them (5.2). The engine gets news as an input (`PairData.news`), and the live Market run computes
the same features from `news_item`, or the strategy would calibrate and then abstain live.

## 5. Strategy families

### 5.1 The constraint that sorts them

A calibration is one (symbol, strategy version) and needs, in the evaluation window: at least 40 trades, 20
sessions with a trade, a 40-session span, and 5 trades in the last 20 sessions. These numbers do not change.
What that means per family:

| Family | Trades per symbol | Fits today's unit? |
|---|---|---|
| Intraday, at most one trade a day, held to near the close | 30 to 60 in 120 sessions | Yes, with a longer window |
| News reaction, intraday | unknown until backfilled; busy names may reach 40 | Yes |
| Gap or earnings drift | 5 to 12 a year | **No.** Needs pooling across symbols (owner decision) |
| Daily-bar swing (2 to 10 day holds) | 15 to 25 a year | **No.** Needs years of daily bars, weekly clusters and overnight holds (owner decision) |
| Cross-sectional momentum / relative strength | about weekly | **No.** Same as swing |

The hurdle scales with the stop: `lambda x es95` is about 10% of the stop distance plus costs. A 50 bp stop needs a
lower bound near 6 bp per trade, 100 bp needs 11, a 300 bp swing stop needs about 31.

Longer window: the job default becomes 60 selection + 120 evaluation sessions (about 8.5 months of one-minute bars,
twice the storage and compute; **how far back one-minute bars go on the plan is unverified**). Said plainly: the
trade-count thresholds become easier to reach because there is more time to reach them. The statistical test
(`alpha`, the bounds, `lambda`, every threshold number) does not loosen, and more data tightens the bounds for a real
edge and for a fake one alike. Part of `calib@2`. Owner question Q6.

### 5.2 Wave 1: fit the engine as it is (build now)

Each is a manifest under `strategies/market/<name>/`, a pure signal file in `crates/strategy/src/signals/`, one
dispatch arm in `market_signal`, and calibration like the others. `status: draft`, never live until a person approves
the version and its calibration, as today.

**`intraday-momentum@1`** (best evidence among intraday rules: the first half hour's return predicts the last half
hour's, Gao, Han, Li and Zhou 2018, index ETFs).
- Data: session bars plus the prior session's close (`prev_close`, from stored bars; no new source).
- Signal, long only: at 15:30 New York, enter if the return from `prev_close` to 10:00 is above `min_open_return_bp`
  and the return from 12:00 to 15:30 is not negative. One trade a day at most.
- Exits: stop -50 bp, time stop 25 minutes (entry fills at 15:31, time stop at 15:56, before
  `last_full_bar` = the bar before the close bar, so the entry cut-off keeps it), no scale-out. ETFs only by intent
  (the manifest note says so; any symbol may be calibrated).
- Honest note: the published effect is a few bp per day and has weakened since publication. With a 5 bp measured
  round trip and a 6 bp hurdle it may well fail. It is cheap to test and trades rarely, which is why it is first.

**`news-reaction@1`** (what the owner asked for; evidence is weaker: on large caps news is priced within seconds, and
the desk sees it one to two minutes late).
- Data: 4.3 features. Needs the backfill.
- Signal, long only: `news_age_min <= 15`, `news_reaction_bp >= min_reaction_bp` (default 30),
  `relative_volume >= min_relative_volume` (default 2), spread within the manifest limit.
- Exits: stop -100 bp, chandelier trail, time stop 120 minutes. `evidence_policy.news_verification: vendor_reported`.
  A headline is never relabelled as issuer-confirmed.

Parameters are fixed defaults in the manifest. Nothing is fitted or searched per symbol.

**How a new version reaches the scan.** The scan calibrates only the versions a following mandate pins
(`discovery.rs::following_versions`), and an existing mandate adopts a version only when a person edits it. So after
the merge the owner adds `intraday-momentum@1` and `news-reaction@1` to the paper mandate (one edit on the mandate
form). No code does this for them. A fresh real install may seed them (P0 checks `seed.rs`).

### 5.3 Wave 2: need an owner decision first

**`gap-drift@1`** (earnings and news gap continuation; post-earnings drift is the best-evidenced anomaly of all, but
it is a multi-day effect).
- Data: daily context (prior close, 20-day average range and volume) from stored bars, plus a news item overnight.
  No consensus data: the gap and its volume are the surprise measure. That is a different, named feature
  (`gap_strength`), not a stand-in for `event_surprise`.
- Intraday form: enter after the first 15 minutes hold the gap, exit before the close. Trades are rare per symbol,
  so it needs **pooled calibration** (decision D-P): one calibration for the strategy over a fixed, recorded symbol
  group, statistics clustered by session as now. That changes what a calibration is (`symbol` is NOT NULL today;
  live approval is per calibration), so it is not assumed.
- Multi-day form: needs overnight holds (D-S).

**`daily-reversal@1`** (short pullback in an uptrend on daily bars, 2 to 5 day hold) and **`relative-strength@1`**
(buy the top names of a fixed peer group by 63-day return, weekly check; covers "sector tilt" with the sector ETFs
already in the base list).
- Data: daily bars, split and dividend adjusted, 5 years (**Alpaca daily history depth on the current plan is
  unverified**), in a new `desk.calibration_bar_daily`.
- Method: a daily mode of the engine. Entry at the next open, stops checked on each day's low with gaps filled at
  the open, statistics clustered by week, thresholds unchanged in number. A method change (`calib-d@1`), so it is
  stated as decision D-S, not slipped in.
- Execution: overnight holds. The real-desk design excluded them. They touch the session-close flatten, the
  time stop (minutes today), gap stress, and corporate actions on open positions. Protective stops already rest as
  `gtc` where the venue supports it (`storage::positions`), which is the one piece in place.
- **Order of work: calibrate first, build execution second.** The daily engine and the two signals are pure and
  cheap. If no pair shows support on five years of daily bars, the overnight execution is never built.

### 5.4 Dropped

- **Market cap.** Alpaca gives none. It would come from SEC filings (shares outstanding x price), a new outside
  service. Size tilts are weak evidence and the universe is all large and liquid already. Dropped; dollar volume
  stays the size and liquidity measure.
- **Top movers as a source, parameter search, per-symbol tuning.** All are selection on the outcome.
- **Auction (open/close) orders and overnight-only holds.** New order types on every broker path. Not now.

## 6. Universe

- The spread fix (3.3) is the widening. It re-admits most of the 36 names wrongly rejected today.
- `BASE_UNIVERSE` grows from 45 to about 100 by a stated rule: S&P 100 members, the 11 sector funds, the broad index
  and bond funds already listed. Chosen by size, not by return. It stays a Rust constant.
- `max_watch` (20), `max_new_per_day` (5) and `max_spread_bp` (10) stay. They are the owner's policy fields already;
  raising `max_new_per_day` is a setting, not a build.
- Leveraged and inverse funds arrive through most-actives (TQQQ, SPDN, KORU today). Fine intraday; the owner can
  exclude them. They must be excluded from any swing strategy (noted in those manifests).
- More symbols mean more pairs tested and a larger Bonferroni family when any pass selection. A wider list is more
  chances and a higher bar per chance. It is not an edge.

## 7. "At least one entry and exit": the exploration lane (OWNER DECISION X-1, not assumed)

The bar will not be lowered to force a trade. If the owner wants to see the whole trade happen on the real paper
venue before any pair qualifies, this lane does that and nothing more.

- **What.** A paper mandate may be switched to `exploration` by the owner (typed confirmation). The scan may then
  start a run for the best-ranked pair **without** model support. The entry still comes from the strategy's
  deterministic signal; no model text and no person picks it.
- **Limits, all in Rust.** Paper accounts only. One open position. One entry a day. Notional at most 200.00.
  20 entries in total, then the lane turns itself off. Every other gate holds: spread, freshness, stop required,
  stress, mandate limits, the two expiries.
- **Never live.** Refused at the same four points as the live lock (DB CHECK where the row carries the environment,
  T1 gate `EXPLORATION_NOT_PAPER`, API 403, worker gateway). A live account can never carry the flag.
- **Never evidence.** Runs, orders and receipts carry `lane = exploration`. They do not count toward the 10 closed
  paper trades a live approval needs and do not feed the calibration monitor. They do record realized fills against
  the modelled fill, which is useful data for the cost model.
- **Honest cost.** The stored calibrations expect about **-0.11% of notional per trade**: about -0.22 per 200.00
  trade, about -4.40 over the 20 trades, in paper money. Any single trade is noise of roughly plus or minus 0.25%.
  A winning trade here is not a profit claim and the UI must not present it as one (label: "Exploration: no edge
  shown").
- **What it buys.** Proof that entry, stop, exit, booking and receipt work against real Alpaca paper, and real fill
  data. It does not find edge.
- **Recommendation.** Yes, as a shakedown, with the limits above. It is the only honest way to meet "at least one
  entry and exit" today.

## 8. Risks and things to say out loud

1. **Still no trade.** Likely. Zero gross edge was measured on nine strategies. Two more intraday rules are two more
   chances, not a promise.
2. **A pass can be luck.** The bound is 90% one-sided per job. Pairs are retested every day on overlapping data, so
   over weeks a false pass will arrive. The defences are unchanged: paper first, 10 closed paper trades and a
   person's approval before live, automatic suspension when realized trades fall short.
3. **Unverified venue paths.** Historical quotes, news history and daily-bar depth. Each adapter isolates one path
   and each job degrades to today's behaviour when refused.
4. **IEX.** IEX quotes overstate spreads and IEX volume understates liquidity. Costs err high; some large caps may
   stay out until the plan serves SIP.
5. **Day-trade rule.** A live margin account under 25,000 USD is limited in day trades by FINRA's pattern day trader
   rule (the rule may have changed; not checked). Intraday strategies on a small live account can hit it.
6. **Compute and disk.** A longer window doubles bars and replay time; a 100-name base list fills the watchlist
   faster. The shared machine is short on disk.

## 9. Build slices

P0 is serial and done by the lead. Wave 1 slices then run in parallel; no two own a file. Z is last.
Wave 2 slices start only after the matching owner decision. Briefs go in `scratchpad/prompts/fe_<id>.md`.

### 9.0 Frozen interfaces (P0 writes these as stubs; slices fill them in and never change them)

```rust
// crates/calibration/src/cost.rs (A)
pub struct SpreadSample { pub session: NaiveDate, pub instant_min: u16, pub half_spread_bp: Decimal, pub source: SampleSource }
pub enum SampleSource { HistorySip, HistoryIex, StoredIex }
pub fn cost_model(samples: &[SpreadSample], median_close: Decimal, fee_per_execution: Decimal) -> CostModel;
pub fn discovery_spread_bp(samples: &[SpreadSample]) -> Option<Decimal>;      // full spread, 3.3; None = unknown

// crates/calibration/src/types.rs (P0). New fields are plain values; a "default" model stores 0 samples.
pub struct CostModel { /* existing five fields */ pub half_spread_samples: u32, pub half_spread_sessions: u32,
                       pub half_spread_percentile: Decimal }
pub struct NewsStamp { pub usable_at: DateTime<Utc>, pub venue_id: String, pub cluster_size: u32 }
pub struct PairData<'a> { /* existing */ pub news: &'a [NewsStamp], pub prev_closes: &'a BTreeMap<NaiveDate, Decimal> }

// crates/brokers/src/alpaca_quotes.rs (B)
pub struct QuoteSample { pub symbol: String, pub at: DateTime<Utc>, pub half_spread_bp: Option<Decimal>, pub quotes: u32 }
#[async_trait] pub trait QuoteHistory: Send + Sync {
    /// Ok(None) = the plan does not serve this feed (403); callers fall back.
    async fn sample(&self, symbol: &str, at: DateTime<Utc>, feed: &str) -> Result<Option<QuoteSample>, BrokerError>;
}

// crates/storage/src/spread.rs (C)
pub async fn record_samples(tx: &mut Tx<'_>, connection: ConnectionId, feed: &str, rows: &[SpreadSampleRow]) -> Result<u64, StorageError>;
pub async fn samples(tx: &mut Tx<'_>, connection: ConnectionId, symbol: &str, from: NaiveDate, to: NaiveDate) -> Result<Vec<SpreadSample>, StorageError>;
pub async fn stored_quote_samples(tx: &mut Tx<'_>, connection: ConnectionId, symbol: &str, from: NaiveDate, to: NaiveDate) -> Result<Vec<SpreadSample>, StorageError>;

// crates/features/src/context.rs (F)
pub struct DayContext<'a> { pub prev_close: Option<Decimal>, pub news: &'a [NewsStamp] }
/// Appends `prev_close`, `open_return_bp`, `news_age_min`, `news_cluster_size`, `news_reaction_bp`, `relative_volume`
/// to a set built by `compute_from_bars`. A value that cannot be computed is left out, so the signal abstains with
/// `feature_unavailable:<name>`.
pub fn add_context(set: &mut FeatureSet, bars: &[market::Bar], ctx: &DayContext<'_>, window_end: DateTime<Utc>);
```

`market_signal(manifest, bars, features)` keeps its signature: the new signals read the context features from the
`FeatureSet`. `NewsStamp` lives in `calibration::types` for the engine and is re-declared in `features` if the
dependency direction requires it (P0 decides and freezes one home). The names above are added to
`market::policy::MARKET_RUN_FEATURES`, or a Market run abstains before the signal is asked.

### Wave 1

| Id | Title | Owns (new unless marked edit) | Needs |
|---|---|---|---|
| P0 | Freeze: migration, types, stubs, registrations, vectors; keeps the tree green | `db/migrations/0036_spread_sample.sql`; `contracts/db/schema.sql`, `contracts/openapi/desk-api.v1.yaml` (edit: `CostModel` fields, `half_spread_source` values), `contracts/schemas/strategy-manifest.v1.json` (edit: two `implementation` enum values); `apps/desk-web/src/api/schema.d.ts` (regenerated), `apps/desk-web/src/mocks/handlers/calibrations.ts` (edit: new fields); `crates/calibration/src/{types.rs,lib.rs,run.rs,stats.rs,fill.rs}` (edit: `calib@2`, fields, window defaults; compile fixes only), `crates/calibration/tests/{run.rs,stats.rs}` (edit: `calib@2`, fields); stub `cost.rs`; `crates/market/src/policy.rs` (edit: `MARKET_RUN_FEATURES`); `crates/strategy/src/market_run.rs`, `signals/mod.rs` (edit: two dispatch arms, two stub modules), `crates/strategy/tests/market_versions.rs` (edit: the version lists); `crates/features/src/lib.rs` (edit: register `context`); `crates/storage/src/calibration.rs` (edit only if a field list needs it), `crates/storage/tests/{calibration,calibration_monitor,live_readiness,calibrated_market_run,discovery,shared,fix_gate}.rs` (edit: `CostModel` literals, method version, version lists); `services/desk-api/src/routes/calibrations.rs` (edit: DTO fields); `crates/brokers/src/lib.rs`, `crates/storage/src/lib.rs`, `services/account-worker/src/lib.rs`, `apps/deskctl/src/main.rs` (edit: one-line registrations); `crates/storage/src/seed.rs` (edit only if it lists Market versions); new vectors `contracts/test-vectors/{cost-model,context-features,signals-edge}.json` | none |
| A | Cost rule (TDD) | `crates/calibration/src/cost.rs`, `crates/calibration/tests/cost.rs`, `contracts/test-vectors/cost-model.json` | P0 |
| B | Historical quote sampler | `crates/brokers/src/alpaca_quotes.rs`, `crates/brokers/tests/alpaca_quotes.rs`, `crates/brokers/tests/data/quotes/*.json` | P0, lead confirms the path |
| C | Storage: spread samples | `crates/storage/src/spread.rs`, `crates/storage/tests/spread.rs` | P0 |
| D | Calibrate job wiring | `services/account-worker/src/calibrate.rs` (edit: sample, read samples, call `cost`, load news and prior closes), `apps/deskctl/src/calibrate.rs` (edit), `services/account-worker/tests/calibrate.rs` (edit) | P0; A, B, C by interface |
| E | Discovery: measured spread and wider base list | `crates/market/src/discovery.rs` (edit: `BASE_UNIVERSE` only), `services/account-worker/src/discovery.rs` (edit: spread fact from samples, `source_status.spread`), `services/account-worker/tests/discovery.rs` (edit), `contracts/test-vectors/discovery.json` (edit: add cases) | P0; B, C by interface |
| F | Context features (TDD) | `crates/features/src/context.rs`, `crates/features/tests/context.rs`, `contracts/test-vectors/context-features.json` | P0 |
| G | Engine: news availability and prior-day context | `crates/calibration/src/engine.rs` (edit), `crates/calibration/tests/engine.rs` (edit), `contracts/test-vectors/calibration.json` (edit: `calib@2` cases) | P0; F by interface |
| N | News backfill | `crates/brokers/src/alpaca_news.rs` (edit: week and symbol chunking), `services/account-worker/src/news_backfill.rs`, `services/account-worker/tests/news_backfill.rs`, `apps/deskctl/src/news_backfill.rs` | P0 |
| S1 | `intraday-momentum@1` (TDD) | `crates/strategy/src/signals/intraday_momentum.rs`, `crates/strategy/tests/intraday_momentum.rs`, `strategies/market/intraday-momentum/manifest.json` | P0 |
| S2 | `news-reaction@1` (TDD) | `crates/strategy/src/signals/news_reaction.rs`, `crates/strategy/tests/news_reaction.rs`, `strategies/market/news-reaction/manifest.json` | P0 |
| L | Live parity: Market run computes the context features | `crates/storage/src/market_runs.rs` (edit: build the context from stored bars and `news_item`), `crates/storage/tests/context_market_run.rs` | P0; F by interface |
| Z | End to end | `tests/acceptance/tests/finding_edge.rs` | all |

`contracts/test-vectors/signals-edge.json` is filled by P0 with the cases for both signals, so S1 and S2 only read it.
P0 leaves `calibrate.rs::cost_model` compiling against the new `CostModel` (default source, zero samples); D replaces it.
The existing `calibration.json` cases change digest under `calib@2` (new fields, new window): G regenerates them
from the engine and the lead reviews the diff. That is the one place where existing expected values change, and it
is a method bump, not a fix-up. Stored `calib@1` rows are safe: the digest is computed only at insert and
`cost_model` is read back as JSON, never re-parsed into `CostModel`.
No web slice in wave 1: the new strategies and calibrations show through existing screens; no new DOM.

TDD notes (failing test first; assert the vector, do not re-derive):

- **A.** Vectors: 59 samples gives `default` 3; 60 samples over 11 sessions gives `default`; qualified p75 below the
  half tick returns the half tick; qualified p75 of 7.08 returns 7.08 (above 3); rounding up to 0.01; `Decimal` only.
- **B.** Recorded JSON on `127.0.0.1:0`. Crossed, locked, zero and halted quotes dropped; empty window is no sample;
  403 maps to "not served" so callers fall back; GET-only; host policy.
- **C.** Runs as `desk_worker` and `desk_api`, never the superuser; a second tenant sees no rows; idempotent on the key.
- **D.** Same inputs give the same digest; a `calib@1` row is superseded, not updated; refused sampler leaves
  `half_spread_source = default` or `stored_iex`.
- **E.** One wild snapshot quote no longer rejects a symbol with good samples; fewer than 9 samples is `NoData`;
  sampler refused keeps today's result and sets `spread: snapshot`; `BASE_UNIVERSE` unique and valid (existing test).
- **F, G.** A story published at bar `t` is invisible until `published_at + 120 s`; a backfilled row with a late
  `received_at` still replays; `prev_close` comes only from the prior session; two runs give identical trades.
- **N.** One symbol and one week per call; a full 100-page week splits into days; a second run stores nothing.
- **S1, S2.** A missing or malformed parameter is unsupported, never a default; a missing feature is
  `feature_unavailable:<name>`; boundary cases at each threshold.
- **L.** A live Market run and the engine produce the same features for the same bars and news.
- **Z.** Fake data server: scan samples spreads, AAPL-like symbol with a wild snapshot passes; calibrations are
  `calib@2` with a measured source; a seeded supported `intraday-momentum@1` pair trades on the simulator and the
  receipt nets to the ledger; every existing acceptance test and the seed-42 replay digests pass unchanged (fixture
  runs do not use calibration; the calibration acceptance test moves to `calib@2` in P0's hands if it names the version).

### Wave 2 (each waits for its decision)

| Id | Title | Owns | Decision |
|---|---|---|---|
| X | Exploration lane | `db/migrations/0037_exploration.sql`; `crates/storage/src/{mandates.rs,market_runs.rs,admission.rs,calibration_monitor.rs}` (edit); `services/account-worker/src/market_scan.rs` (edit); `services/desk-api/src/routes/mandates.rs` (edit); web: the mandate form and receipt label, reusing existing classes; tests beside each | X-1 |
| P | Pooled calibration and `gap-drift@1` | `db/migrations/0038_pooled_calibration.sql`; `crates/calibration/src/pool.rs`; `crates/strategy/src/signals/gap_drift.rs`; `strategies/market/gap-drift/manifest.json`; storage and approval wiring to be split in its own plan | D-P |
| SW1 | Daily engine, daily bars, two swing signals (calibrate only) | `db/migrations/0039_daily_bars.sql`; `crates/calibration/src/daily.rs`; `crates/strategy/src/signals/{daily_reversal,relative_strength}.rs`; two manifests; `services/account-worker/src/calibrate_daily.rs` | D-S (part 1) |
| SW2 | Overnight execution, paper only | Own design first (exit policy in sessions, no close flatten, gap stress, corporate actions). Not sliced here. | D-S (part 2), and only if SW1 shows support |

Migration numbers are taken in order by whichever slice merges first; P0 of each wave fixes them.

## 10. Invariants check

- **Live gate.** Untouched. New strategy versions are `draft`; live still needs a person-approved version and
  calibration, the flag, the five steps, GO LIVE, unexpired authority and the Alpaca live connection. Exploration is
  refused on live at four points. Overnight live would be a widening only the owner can state; it is not proposed.
- **Money.** `Decimal` throughout; spreads, percentiles and features included. No floats.
- **Determinism.** `cost.rs`, `context.rs`, the signals and the engine are pure and take time as a parameter. Samples
  and news are in the data digest. Same inputs and seed give the same calibration.
- **Two expiries.** Not touched.
- **Tenancy.** `spread_sample` has RLS; tests run as `desk_worker` and `desk_api`.
- **Ledger.** Not touched. Exploration trades book like any paper trade, once.
- **A model's text never advances a trade.** Every entry, including exploration, comes from a deterministic signal.
- **Contracts first.** P0 edits the contracts and vectors before any slice starts.

## 11. Owner decisions and questions

| Id | Question | Recommendation |
|---|---|---|
| X-1 | Turn on a paper-only exploration lane (tiny size, 20 trades, expected small losses, never live, never evidence)? | Yes, as a shakedown. |
| D-P | Allow one calibration over a recorded group of symbols for rare-event strategies (`gap-drift@1`)? It changes what is approved for live. | Decide after wave 1 reports. Paper only at first. |
| D-S | Allow daily-bar strategies and overnight holds? Part 1 is calibration only. Part 2 is real overnight positions on paper. | Part 1 yes. Part 2 only if part 1 shows support. |
| Q4 | Does the Alpaca plan serve SIP quotes (even delayed history)? If not, costs and the filter use IEX and stay conservative. | Check the plan; no build depends on it. |
| Q5 | Buy or connect an earnings-consensus source so `event-continuation` can work? A new outside service and key. | No for now. `gap-drift@1` covers the idea without it. |
| Q6 | Longer calibration window (60 + 120 sessions): twice the storage and compute. It makes the trade-count thresholds easier to reach in time; the statistical test is unchanged. | Yes. |
| Q7 | Base list to about 100 names by the stated rule. | Yes. |

## 12. Not in scope

Lowering or changing any calibration threshold, `lambda` or `alpha`; tuning parameters; short selling; options;
market cap data; auction orders; real model providers for the crew; any change to the ledger, the two expiries or
the live gate.

## 13. Owner decisions (2026-12-03)

- **X-1: yes.** Build the exploration lane (slice X) in this round, with the limits in section 7.
- **D-S: both parts.** SW1 (daily engine, two swing signals, calibration only) is built now. SW2 (overnight
  execution, paper only) gets its own short design now and is built after it; overnight paper positions still open
  only for a pair with model support (the calibration bar is unchanged).
- **Q4: IEX only.** No SIP; costs and the filter use IEX.
- **Q6: yes** (60 + 120 sessions). **Q7: yes** (base list about 100).
- **D-P and Q5:** not decided; not built.
- Migration numbers: 0036 spread_sample (P0), 0037 exploration (X), 0038 daily bars (SW1).
