# Quant Methods Catalog for the Agent Trading Desk

Status: research note (slice Q-research), 2026-11-30. Not a spec. Nothing here changes a contract or a manifest.

## 0. How to read this document

**Desk constraints used for every "Fit" line** (from CLAUDE.md and the fixtures):
- Intraday, long-only, cash-only US equities (`instrument_class: us_equity_long_only_cash`). No shorting, no margin, no overnight carry.
- 1-minute bars. Today's fixtures give a 20-bar feature lookback (`lookback_bars` in `crates/features/src/lib.rs`) and `warmup_bars = 5` in all three strategy manifests (`strategies/{trend-following,range-breakout,event-continuation}/manifest.json`). Any method that needs more than about 20 bars is flagged "needs longer windows than today's fixtures".
- Pure deterministic Rust. Money, prices and quantities are `rust_decimal` only, never `f64`. `rust_decimal` (with its `maths` feature) has `sqrt`, `ln`, `exp`, `powd`; it also has `norm_cdf`. The desk now adds an inverse normal CDF (`stats::performance::norm_inv`, Acklam) and a small Gauss-Jordan solver (private to `stats::timeseries`). FFT, random sampling and numerical optimisers are still NOT available (fix parameters instead of fitting them).
- A model's text never advances a trade. Agents propose; deterministic code scores. So every method below must be a deterministic function of bars (and explicit time), or it is marked "future".

**Verification convention.** "Verified" means the bibliographic record (authors, year, venue, title) was fetched from a live source during this research: the Crossref API for journal articles and SSRN working papers, Open Library for books. It does not mean the paper's results were read. Statements about what a paper found, and all formulas, are from established textbook knowledge and are tagged **(unverified claim)** where they carry a specific empirical number or a claim I could not source. Items I could not fetch are tagged **(unverified citation)**. Reference keys in square brackets resolve in section 9.

**Fixture-length caveat that applies everywhere.** With a 20-bar lookback, only the short-window indicators (SMA/EMA up to 20, RSI(14), ATR(14), Bollinger(20), Donchian(20), Stochastic(14), CCI(20), MFI(14), CMF(20), z-scores, short VWAP/OBV) can be computed from the feature window alone. Anything marked "needs longer windows" requires either raising the lookback or carrying state across the session in the worker.

---

## 1. Executive summary: ranking for this desk

Ranked by fit to intraday, long-only, cash-only, 1-minute bars, deterministic scoring, and by strength of published evidence. Ranks 1 to 3 map directly onto the three existing strategy manifests.

| # | Strategy | Why it fits | Main risk or gap |
|---|---|---|---|
| 1 | **Opening-range breakout (ORB) with a relative-volume filter** [ZBA24] | Pure OHLC rule, long leg only is natural, fully deterministic, matches `range-breakout`. Needs only the first N minutes of the session plus a volume baseline. Clear stop (the range). | Evidence is a single SSRN working paper (the headline performance numbers are **unverified claims**, not read). Edge depends on the "in play" volume filter; needs a prior-days volume baseline the fixtures do not hold. |
| 2 | **Trend following on short channel/MA slope with an ADX or Donchian filter** (SMA/EMA slope, Donchian breakout) [BLL92, W78] | Matches `trend-following` (`trend_slope`, `volatility` features). Computable in 5 to 20 bars. Donchian breakout is stateless and cheap. | On 1-minute bars, costs (spread plus `adverse_execution_per_share`) eat most of the edge unless the filter is selective. ADX needs about 28 bars. |
| 3 | **Event continuation (intraday post-event drift)** [BT89] | Matches `event-continuation`. The daily-horizon PEAD effect is well documented; an intraday continuation after a large volume and range shock is the same behavioural idea. | Bernard and Thomas measure drift over days to weeks, not minutes. The intraday transposition has no direct citation here (**unverified claim**). Needs an event feed (fixture `earnings-session`). |
| 4 | **Intraday momentum on ETFs/indices (first-30-minute return predicts last-30-minute return)** [GHLZ18] | Published in JFE; only needs a full session of 1-minute bars; long-only version is "buy into the close if the open half-hour was up". | Needs a whole session (about 390 bars) and a liquid index ETF, not single names. Effect strength in recent years is **unverified**. |
| 5 | **VWAP-anchored trend (price above session VWAP, hold while above)** [ZA23] | One running sum, trivial in Decimal, natural stop (cross below VWAP). | Working-paper evidence only (**unverified claim** on magnitudes). VWAP is meaningless in the first few bars (warmup). |
| 6 | **Short-term mean reversion: buy short-horizon oversold (z-score / RSI(2..14) / Bollinger lower band)** [Jeg90, Leh90] | Reversal is documented at weekly and monthly horizons; the same shape on minutes is a standard retail and CTA tactic. Long-only buys the dip, fits cash accounts. | The cited papers are weekly/monthly. A 1-minute version is untested here (**unverified claim**). Falling knives and spread costs. Must be gated by regime (ADX/variance ratio). |
| 7 | **Volatility-aware sizing and stops (ATR, Yang-Zhang, volatility targeting)** [W78, YZ00] | Not an alpha source; a risk overlay that makes ranks 1 to 6 comparable across symbols. All Decimal. | Estimator choice matters: on 1-minute bars the open-to-previous-close term in Yang-Zhang is degenerate. |
| 8 | **Relative-strength screen (cross-sectional momentum, shortened)** [JT93] | A ranking over the day's universe fits `screen.rs`/`rank.rs`. Long the top decile only (long-only half). | JT is a 3 to 12 month formation effect (**per the paper title and common knowledge, not re-read**). An intraday variant is an adaptation, not the cited result. |
| 9 | **Volume confirmation overlays (OBV slope, CMF, A/D, MFI)** [W78, Murphy] | Cheap, bar-only, useful as a veto on weak breakouts. | Weak standalone evidence. Use as filters, never as the trigger. |
| 10 | **Fractional-Kelly cap on position size** [Kel56, Tho06] | Deterministic sizing ceiling that fits `min_of_caps`; limits ruin risk when edge estimates are noisy. | Needs a credible edge and variance estimate; inputs are noisy, so use 0.1x to 0.5x of Kelly (**convention, not a verified rule**). |

**Poor fits for this desk (read before proposing them):** pairs trading [GGR06] and statistical arbitrage [AL10] need a short leg; time-series momentum [MOP12] needs 12-month daily history on futures; factor/low-volatility strategies [FF93, ANG06, FP14] are monthly rebalanced and need cross-sections and fundamentals; GARCH/HMM need hundreds of observations to fit. They are documented below because the catalog was requested to be complete, not because they are recommended.

**Cross-cutting warning.** Any of these rankings can be an artefact of selection. Section 3.8 (data snooping) applies to every backtest produced on this desk: report the number of variants tried, and compute a Deflated Sharpe Ratio and a PBO before believing a result.

---

## 2. Family 1: Classical technical analysis

Primary source for the formulas in this family is Wilder [W78] and the standard practitioner texts (Murphy [Mur99], Bollinger [Bol01], Kaufman [Kau13]); books are verified as existing via Open Library, but their pages were not read, so formula details are from standard definitions. The only peer-reviewed evidence base for the family as a whole is [BLL92] and [LMW00] (section 3.7).

Notation: `O,H,L,C,V` are the bar's open/high/low/close/volume; `TP=(H+L+C)/3`; `n` the window; `HH_n/LL_n` highest high/lowest low over the last `n` bars.

Common Decimal note: everything in this family uses only `+ - * /`, `max/min`, and (for Bollinger/Keltner/volatility) `sqrt`/`ln`, so all of it computes in `rust_decimal` exactly. Wilder smoothing is the recursion `S_t = S_{t-1} + (x_t - S_{t-1})/n` (equivalent to an EMA with alpha = 1/n).

### 2.1 Trend (target file `crates/features/src/ta/trend.rs`)

**SMA.** Mean of the last n closes. `SMA_n(t) = (1/n) * sum_{i=0}^{n-1} C_{t-i}`. Cite [Mur99]. Min bars: n. Fit: good; n of 5, 10, 20 fits the 20-bar lookback; n above 20 does not. Decimal: yes. Status: implemented in crates/features/src/ta/trend.rs.

**EMA.** Exponentially weighted mean. `alpha = 2/(n+1); EMA_t = alpha*C_t + (1-alpha)*EMA_{t-1}`, seeded with the SMA of the first n bars (or the first close). Cite [Mur99]. Min bars: n for a seeded value (it is more reliable after about 3n). Fit: good for n up to about 7 at 20 bars; EMA(12/26) needs more. Decimal: yes. Status: implemented in crates/features/src/ta/trend.rs.

**WMA.** Linearly weighted mean. `WMA_n = sum_{i=0}^{n-1} (n-i)*C_{t-i} / (n(n+1)/2)`. Cite [Mur99]. Min bars: n. Fit: good for n up to 20. Decimal: yes. Status: implemented in crates/features/src/ta/trend.rs.

**MACD.** Difference of two EMAs with an EMA signal line. `MACD = EMA_12 - EMA_26; signal = EMA_9(MACD); hist = MACD - signal`. Cite: Appel (practitioner origin, **unverified citation**); also [Mur99]. Min bars: 26 for the line, about 34 for the signal. Fit: needs longer windows than today's fixtures at the default 12/26/9; scaled-down parameters (for example 5/10/4) fit but are non-standard. Decimal: yes. Status: implemented in crates/features/src/ta/trend.rs.

**ADX / DMI.** Trend-strength index from directional movement. `up=H_t-H_{t-1}; dn=L_{t-1}-L_t; +DM=up if up>dn and up>0 else 0; -DM=dn if dn>up and dn>0 else 0; TR=max(H-L,|H-C_{t-1}|,|L-C_{t-1}|); +DI=100*W(+DM)/W(TR); -DI=100*W(-DM)/W(TR); DX=100*|+DI - -DI|/(+DI + -DI); ADX=W(DX)` where `W` is Wilder smoothing over n=14. Cite [W78]. Min bars: about 2n (28 at n=14) for a stable ADX. Fit: needs longer windows than the fixtures unless n is cut to about 7 to 9. Useful as a regime filter (ADX above about 20 to 25 means trending; a threshold convention, **unverified claim**). Decimal: yes. Status: implemented in crates/features/src/ta/trend.rs.

**Aroon.** Time since the n-bar extreme. `AroonUp = 100*(n - barsSinceHH_n)/n; AroonDown = 100*(n - barsSinceLL_n)/n; Osc = Up - Down`, over the last n+1 bars. Cite: Chande (practitioner origin, **unverified citation**). Min bars: n+1 (25 conventional). Fit: n of 14 to 19 fits 20 bars. Decimal: yes (integers and a division). Status: implemented in crates/features/src/ta/trend.rs.

**Ichimoku Kinko Hyo.** Five-line equilibrium system. `Tenkan=(HH_9+LL_9)/2; Kijun=(HH_26+LL_26)/2; SenkouA=(Tenkan+Kijun)/2 shifted +26; SenkouB=(HH_52+LL_52)/2 shifted +26; Chikou=C shifted -26`. Cite: Hosoda (practitioner origin, **unverified citation**). Min bars: 52 plus a 26-bar shift. Fit: poor; needs far longer windows than the fixtures, and it was designed for daily bars. Decimal: yes. Status: not implemented.

**Parabolic SAR.** Trailing stop-and-reverse. `SAR_{t+1} = SAR_t + AF*(EP - SAR_t)`; `EP` is the extreme point of the current trend; `AF` starts at 0.02, steps by 0.02 on each new extreme, caps at 0.20. Cite [W78]. Min bars: 2 to start, but it needs a stable trend history (about 10 or more) to be meaningful. Fit: usable as a trailing stop on 1-minute bars; state-carrying (the series is path-dependent), so it needs session state. Decimal: yes. Status: not implemented.

### 2.2 Momentum oscillators (target `crates/features/src/ta/momentum.rs`)

**RSI.** Relative strength index. `RS = W(gain)/W(loss)` over n (Wilder smoothing); `RSI = 100 - 100/(1+RS)`; gains and losses are the positive and negative parts of `C_t - C_{t-1}`. Cite [W78]. Min bars: n+1 (15 at n=14); stabilises with more. Fit: fits the 20-bar window at n=14, or n=2 to 5 for mean-reversion use. Decimal: yes. Status: implemented in crates/features/src/ta/momentum.rs.

**Stochastic oscillator.** Close position within the recent range. `%K = 100*(C - LL_n)/(HH_n - LL_n); %D = SMA_3(%K)`; slow stochastic smooths %K by 3 first. Cite: Lane (practitioner origin, **unverified citation**); also [Mur99]. Min bars: n+2 (16 at n=14). Fit: good. Guard `HH=LL` (division by zero). Decimal: yes. Status: implemented in crates/features/src/ta/momentum.rs.

**Williams %R.** Inverted stochastic. `%R = -100*(HH_n - C)/(HH_n - LL_n)`. Cite: Williams (practitioner origin, **unverified citation**). Min bars: n. Fit: good at n=14. Decimal: yes. Status: implemented in crates/features/src/ta/momentum.rs.

**ROC.** Rate of change. `ROC_n = 100*(C_t/C_{t-n} - 1)`. Cite [Mur99]. Min bars: n+1. Fit: good (n up to 19). Decimal: yes. Status: implemented in crates/features/src/ta/momentum.rs.

**CCI.** Commodity channel index. `CCI = (TP - SMA_n(TP)) / (0.015 * MD)`, `MD = mean(|TP_i - SMA_n(TP)|)`. Cite: Lambert (practitioner origin, **unverified citation**). Min bars: n (20 conventional). Fit: exactly the 20-bar lookback. Decimal: yes. Status: implemented in crates/features/src/ta/momentum.rs.

**MFI.** Volume-weighted RSI. `MF = TP*V; PMF/NMF = sums of MF over n bars where TP rose/fell; MFI = 100 - 100/(1 + PMF/NMF)`. Cite: Quong and Soudack (practitioner origin, **unverified citation**). Min bars: n+1. Fit: good at n=14. Decimal: yes. Guard `NMF=0`. Status: implemented in crates/features/src/ta/momentum.rs.

### 2.3 Volatility (target `crates/features/src/ta/volatility.rs`)

**ATR.** Average true range. `TR = max(H-L, |H-C_{t-1}|, |L-C_{t-1}|); ATR_t = ((n-1)*ATR_{t-1} + TR_t)/n`, seeded by the mean of the first n TRs. Cite [W78]. Min bars: n+1. Fit: good at n=14; the natural stop-distance and sizing unit. Decimal: yes. Status: implemented in crates/features/src/ta/volatility.rs.

**Bollinger Bands.** Mean plus or minus k standard deviations. `mid=SMA_n(C); upper/lower = mid +/- k*s`, `s` the population standard deviation of the last n closes; default n=20, k=2. Cite [Bol01]. Min bars: n (20). Fit: exactly the 20-bar lookback. Decimal: yes (`sqrt`). Status: implemented in crates/features/src/ta/volatility.rs.

**Keltner Channels.** Mean plus or minus a multiple of ATR. `mid=EMA_n(C) (original: SMA of TP); upper/lower = mid +/- m*ATR_k`; common n=20, k=10, m=2. Cite: Keltner (practitioner origin, **unverified citation**); see [Mur99]. Min bars: max(n, k+1). Fit: good. Decimal: yes. Status: implemented in crates/features/src/ta/volatility.rs.

**Donchian Channels.** Rolling extremes. `upper = HH_n; lower = LL_n; mid = (upper+lower)/2`. Breakout rule: buy when `C_t > HH_n` of the previous n bars (exclude the current bar). Cite: Donchian (practitioner origin, **unverified citation**); the n-day-high breakout is one of the rules tested in [BLL92]. Min bars: n+1. Fit: good for n up to 19. Decimal: yes (comparisons only). Status: implemented in crates/features/src/ta/volatility.rs.

**Parkinson estimator.** High-low range variance. `sigma^2 = (1/(4*n*ln 2)) * sum ln(H_i/L_i)^2`. Cite [Par80]. Min bars: n (about 5 to 20). Fit: good; about 5 times more efficient than close-to-close for driftless diffusions (**unverified claim**, widely quoted). Decimal: yes (`ln`, `sqrt`). Status: implemented in crates/features/src/ta/volatility.rs.

**Garman-Klass estimator.** OHLC variance. `sigma^2 = (1/n) * sum [ 0.5*ln(H/L)^2 - (2 ln 2 - 1)*ln(C/O)^2 ]`. Cite [GK80]. Min bars: n. Fit: good. Decimal: yes. Status: implemented in crates/features/src/ta/volatility.rs.

**Rogers-Satchell estimator.** Drift-robust OHLC variance. `sigma^2 = (1/n) * sum [ ln(H/C)*ln(H/O) + ln(L/C)*ln(L/O) ]`. Cite [RS91]. Min bars: n. Fit: good. Decimal: yes. Status: implemented in crates/features/src/ta/volatility.rs.

**Yang-Zhang estimator.** Combines overnight, open-to-close and Rogers-Satchell terms. `sigma^2 = sigma_o^2 + k*sigma_c^2 + (1-k)*sigma_RS^2`, with `sigma_o^2` the variance of `ln(O_t/C_{t-1})`, `sigma_c^2` the variance of `ln(C_t/O_t)`, `k = 0.34/(1.34 + (n+1)/(n-1))`. Cite [YZ00]. Min bars: n+1 (n at least 2). Fit: designed for daily bars. On contiguous 1-minute bars `O_t ~ C_{t-1}`, so the overnight term is near zero and the estimator collapses toward Rogers-Satchell; use it on daily or 5-minute aggregates. Decimal: yes. Status: implemented in crates/features/src/ta/volatility.rs.

### 2.4 Volume (target `crates/features/src/ta/volume.rs`)

**OBV.** Cumulative signed volume. `OBV_t = OBV_{t-1} + V_t*sign(C_t - C_{t-1})`. Cite: Granville (practitioner origin, **unverified citation**); see [Mur99]. Min bars: 2. Fit: use the slope over 10 to 20 bars, not the level (the level depends on the session start). Decimal: yes. Status: implemented in crates/features/src/ta/volume.rs.

**VWAP.** Volume-weighted average price. `VWAP_t = sum_{i<=t} TP_i*V_i / sum_{i<=t} V_i`, anchored at the session open and reset daily. Cite: standard definition; trading use in [ZA23]. Min bars: 1 (reliable after about 5, the warmup). Fit: excellent; one running pair of sums. Decimal: yes. Status: implemented in crates/features/src/ta/volume.rs.

**Accumulation/Distribution line.** `CLV = ((C-L) - (H-C))/(H-L); AD_t = AD_{t-1} + CLV*V`. Cite: Williams/Chaikin tradition; see [Mur99] (**unverified citation** for attribution). Min bars: 1; use the slope. Fit: good; guard `H=L`. Decimal: yes. Status: implemented in crates/features/src/ta/volume.rs.

**Chaikin Money Flow.** `CMF_n = sum_{n} CLV_i*V_i / sum_{n} V_i`, n=20 or 21. Cite: Chaikin (practitioner origin, **unverified citation**). Min bars: n. Fit: exactly the 20-bar lookback. Decimal: yes. Status: implemented in crates/features/src/ta/volume.rs.

---

## 3. Family 2: Research-backed strategies

For each: the idea, the rule, the paper, what the desk could do with it. "Verified" refers only to the bibliographic record (section 0). All signal rules, if built, belong under `crates/strategy/src/signals/`; none is implemented today.

### 3.1 Time-series momentum (TSMOM)

**Definition.** Go long an instrument whose own past excess return (typically 12 months) is positive, short if negative, sized inversely to volatility.
**Formula.** `signal_t = sign(r_{t-12m,t}); position_t = signal_t * (sigma_target / sigma_t)`; `sigma_t` an exponentially weighted volatility estimate.
**Cite.** Moskowitz, Ooi, Pedersen (2012), "Time series momentum", Journal of Financial Economics [MOP12]. The sample is liquid futures and forwards, not single-name equities (**unverified claim**, recalled from the abstract).
**Min bars.** About 12 months of daily data (roughly 250 daily bars), versus 20 one-minute bars in the fixtures.
**Fit.** Poor. Needs far longer windows than the fixtures, a daily history store, and a short leg (the long-only variant is just "hold when trailing return is positive"). Could be a daily regime filter on a market ETF (an adaptation, not the cited result).
**Decimal.** Yes (returns, `sqrt`).
**Status.** implemented as an intraday, volatility-scaled signal: `time_series_momentum` in crates/strategy/src/signals/trend.rs (the 12-month futures version is not).

### 3.2 Cross-sectional momentum

**Definition.** Rank stocks on past 3 to 12 month return; buy winners, sell losers; hold 3 to 12 months.
**Formula.** `score_i = prod(1+r_{i,t-k}) - 1` over the formation window J, skipping the most recent month in many implementations; long top decile, short bottom decile, hold K months.
**Cite.** Jegadeesh and Titman (1993), "Returns to Buying Winners and Selling Losers: Implications for Stock Market Efficiency", Journal of Finance [JT93]. Reviews: [JT11] (Annual Review of Financial Economics), [MG99] (industry momentum), [Car97] (momentum factor).
**Min bars.** Months of daily bars.
**Fit.** Poor for 1-minute intraday; a long-only top-quantile relative-strength screen over a shortened window (for example "today's return since open") is a heuristic in the same family but is not the cited result (**unverified claim** of efficacy).
**Decimal.** Yes.
**Status.** not implemented.

### 3.3 Short-term reversal

**Definition.** Last week's or last month's losers outperform next period (liquidity-provision premium).
**Formula.** `signal_i = -r_{i,t-1:t}` (weekly or monthly return), cross-sectionally ranked; buy the bottom decile.
**Cite.** Jegadeesh (1990), "Evidence of Predictable Behavior of Security Returns", Journal of Finance [Jeg90]; Lehmann (1990), "Fads, Martingales, and Market Efficiency", Quarterly Journal of Economics [Leh90].
**Min bars.** One return observation at the chosen horizon; for an intraday adaptation about 20 bars.
**Fit.** Moderate for a long-only "buy the oversold name" rule, but both papers are weekly/monthly; a minute-scale version is an adaptation (**unverified claim**). Trading costs matter a lot for reversal; see [FIM18], [NMV15] for cost-adjusted anomaly evidence.
**Decimal.** Yes.
**Status.** not implemented.

### 3.4 Post-earnings-announcement drift (PEAD)

**Definition.** After an earnings surprise, abnormal returns continue in the direction of the surprise for weeks.
**Formula.** `SUE = (EPS_t - E[EPS_t]) / sigma(EPS surprise)`; buy the top SUE decile, hold about 60 days.
**Cite.** Bernard and Thomas (1989), "Post-Earnings-Announcement Drift: Delayed Price Response or Risk Premium?", Journal of Accounting Research [BT89]. A companion 1990 Journal of Accounting and Economics paper exists (**unverified citation**, not fetched).
**Min bars.** Needs an earnings feed (actual vs consensus) and multi-day holding, not bars.
**Fit.** Partial. The `event-continuation` manifest and the `earnings-session` fixture are an intraday cousin: continuation after the announcement-day gap. Needs the event data to be an input, not text (an agent may summarise, but the score must come from a numeric surprise field).
**Decimal.** Yes.
**Status.** not implemented.

### 3.5 Opening-range breakout and intraday momentum

**Opening-range breakout (ORB).**
**Definition.** Define the range of the first N minutes (N = 5, 15, 30); enter long when price breaks above the range high, with the range low as the stop; exit at a target or at the close.
**Formula.** `OR_high = max(H over first N bars); OR_low = min(L over first N bars); enter long if C_t > OR_high; stop = OR_low; risk R = OR_high - OR_low; optional target = OR_high + k*R`. Filter: relative volume in the first N minutes above about 1.0 to 1.5 of its typical level ("stocks in play").
**Cite.** Zarattini, Barbon, Aziz (2024), "A Profitable Day Trading Strategy For The U.S. Equity Market", SSRN 4729284 [ZBA24] (working paper; Crossref title). Its headline returns and Sharpe are **unverified claims**; read the paper's own transaction-cost assumptions before using them. Practitioner background: Crabel (1990), "Day Trading with Short Term Price Patterns and Opening Range Breakout" (**unverified citation**).
**Min bars.** N plus 1. Plus a volume baseline across prior days for the relative-volume filter (not in the fixtures).
**Fit.** Excellent; this is the `range-breakout` manifest. The long leg only is natural.
**Decimal.** Yes.
**Status.** implemented: `opening_range_breakout` in crates/strategy/src/signals/trend.rs (relative volume against the prior bars, via `ta::volume::relative_volume_prior`).

**Intraday momentum (market).**
**Definition.** The return from the previous close to 30 minutes after the open predicts the return of the last 30 minutes.
**Formula.** `r_last30 = a + b * r_first30 (+ c * r_12th_half_hour)`; trade the last half-hour in the direction of the sign of `r_first30` (long-only: only if positive).
**Cite.** Gao, Han, Li, Zhou (2018), "Market intraday momentum", Journal of Financial Economics 129(2) [GHLZ18]. Sample is the S&P 500 ETF and other index/ETF products (**unverified claim**, recalled).
**Min bars.** A full session; about 390 one-minute bars. Longer than the 20-bar lookback.
**Fit.** Good conceptually (long-only half is natural), but it needs session-length state and an index ETF instrument. Recent-period persistence is **unverified**.
**Decimal.** Yes.
**Status.** not implemented.

**VWAP-anchored trend (Zarattini and Aziz).** Hold long while price is above session VWAP; exit on a cross below. Cite [ZA23] (SSRN 4631351; magnitudes **unverified**). Min bars: 5 (warmup). Fit: good. Status: no dedicated VWAP-trend signal; `vwap_reversion` in crates/strategy/src/signals/reversion.rs uses the same VWAP input.

### 3.6 Donchian / turtle trend following

**Definition.** Buy a breakout of the n-period high, exit on the m-period low (classic turtle: 20/10 and 55/20 days), sized by ATR ("N" in turtle language).
**Formula.** `entry: C_t > HH_n(t-1); exit: C_t < LL_m(t-1); stop: entry - 2*ATR_20; unit = 1% of equity / ATR`.
**Cite.** Donchian (practitioner origin, **unverified citation**). Peer-reviewed support for channel-breakout rules: [BLL92] (Journal of Finance). The "turtle" rules are folklore; Covel's book is the usual source (**unverified citation**).
**Min bars.** n+1 (21 at n=20); ATR needs another 14 to 20 bars, so the turtle 20-day logic needs longer windows than the fixtures once ATR(20) is included. A 5 to 19 minute channel fits.
**Fit.** Good for the `trend-following` manifest in a shortened form.
**Decimal.** Yes.
**Status.** implemented: `donchian_breakout` in crates/strategy/src/signals/trend.rs (Turtle-style 20/10 defaults, with the prior-bar channel).

### 3.7 Technical trading-rule evidence

- **Brock, Lakonishok, LeBaron (1992)**, "Simple Technical Trading Rules and the Stochastic Properties of Stock Returns", Journal of Finance [BLL92]. Tests moving-average crossovers and trading-range breakouts on the Dow Jones index with bootstrap methods and reports that the rules had predictive power in that sample (**recalled, unverified claim**). Later work attributes the decline of such profits to data-snooping and costs; see 3.8.
- **Lo, Mamaysky, Wang (2000)**, "Foundations of Technical Analysis: Computational Algorithms, Statistical Inference, and Empirical Implementation", Journal of Finance [LMW00]. Uses kernel regression to detect chart patterns; finds some incremental information (**recalled, unverified claim**).
- **Fit.** These establish that simple rules are testable; they are daily-data results and do not validate a 1-minute implementation.

### 3.8 Data snooping and backtest overfitting

Every strategy on this desk is selected from a menu, so these corrections are mandatory in any research that reports a headline Sharpe.

**White's Reality Check.** Tests whether the best of M rules beats a benchmark after accounting for the search. Statistic `V = max_k sqrt(n) * fbar_k`, with a p-value from the stationary bootstrap of the loss-differential series [Whi00, PR94]. Hansen's Superior Predictive Ability test [Han05] is a studentised refinement. Min bars: hundreds of observations per rule. Decimal: bootstrap needs a deterministic seeded PRNG (the desk's determinism rule: seed 42) and `sqrt`; feasible. Status: not implemented.

**Deflated Sharpe Ratio (DSR).** Adjusts the observed Sharpe for the number of trials N, non-normality, and sample length [BLdP14].
```
SR0   = sqrt(V[SR_hat_n]) * ( (1-g)*Phi^-1(1 - 1/N) + g*Phi^-1(1 - 1/(N*e)) ),   g = 0.5772... (Euler-Mascheroni)
DSR   = Phi( (SR_hat - SR0) * sqrt(T-1) / sqrt(1 - skew*SR_hat + ((kurt-1)/4)*SR_hat^2) )
```
Here `V[SR_hat_n]` is the cross-trial variance of Sharpe estimates, `T` the number of return observations, `skew`/`kurt` the (non-excess) skewness and kurtosis of returns. Its building block, the Probabilistic Sharpe Ratio, is in [BLdP12]. Min bars: a few hundred returns. Decimal: `norm_cdf` exists; `Phi^-1` does NOT and must be written (a rational approximation or bisection on `norm_cdf`). Status: not implemented (would sit with performance statistics).

**Probability of Backtest Overfitting (PBO).** Combinatorially symmetric cross-validation (CSCV): split the `T x N` matrix of strategy returns into `S` blocks; for each of the `C(S, S/2)` train/test partitions pick the best in-sample strategy, record its out-of-sample relative rank `w`, form the logit `lambda = ln(w/(1-w))`; `PBO = P(lambda < 0)` [BBLdPZ16]. Min bars: `S` blocks each of meaningful length (S=16 is common; **unverified claim**). Decimal: ranks and `ln`; feasible. Status: not implemented.

**Supporting references.** Bailey, Borwein, López de Prado, Zhu [BBLdPZ14] (Notices of the AMS) for the minimum backtest length argument; Harvey, Liu, Zhu [HLZ16] (multiple-testing t-statistic hurdle above about 3, **recalled claim**) and Harvey and Liu [HL15] on haircut Sharpe ratios.

**Desk rule of thumb (recommendation, not a verified rule):** log the number of parameter sets and strategies tried per research run; refuse to promote a strategy whose DSR is below 0.95 or whose PBO exceeds 0.5.

### 3.9 Pairs trading and statistical arbitrage

**Definition.** Trade the spread between two historically co-moving stocks; short the rich leg and buy the cheap leg when the spread is far from its mean, exit on convergence.
**Formula.** Distance method: normalise prices to a common start, choose the pairs with minimum sum of squared price differences over a formation period (12 months), open when the spread exceeds 2 standard deviations, close at crossing [GGR06]. Cointegration variant: see 4.7 to 4.10.
**Cite.** Gatev, Goetzmann, Rouwenhorst (2006), "Pairs Trading: Performance of a Relative-Value Arbitrage Rule", Review of Financial Studies [GGR06]; Avellaneda and Lee (2010), "Statistical arbitrage in the US equities market", Quantitative Finance [AL10] (PCA/ETF residual mean reversion with s-scores).
**Min bars.** Months of data for formation; minutes for trading.
**Fit.** Poor. Needs a short leg (the desk is long-only cash). A long-only "buy the laggard of a cointegrated pair" is a different, unvalidated strategy (**unverified claim**).
**Decimal.** Yes.
**Status.** no pairs signal (it needs a short leg, so it is a poor fit for a long-only cash desk). The building blocks exist: `engle_granger`, `kalman_hedge_ratio` and `ou_half_life` in crates/features/src/stats/timeseries.rs. A long-only single-name z-score reversion is `zscore_reversion` in crates/strategy/src/signals/reversion.rs.

### 3.10 Factor models (Fama-French) and low volatility

**Definition.** Cross-sectional return differences explained by market, size, value (and later profitability, investment, momentum) factors.
**Formula.** `r_i - r_f = a + b_m*(r_m - r_f) + b_s*SMB + b_v*HML (+ b_r*RMW + b_c*CMA + b_w*WML) + e` [FF93, FF15, Car97].
**Low volatility.** Low idiosyncratic or total-volatility stocks earn higher risk-adjusted returns [ANG06]; "betting against beta" [FP14]. Signal `score_i = -sigma_i` (or `-beta_i`).
**Min bars.** Monthly factor returns over 36 to 60 months for estimation.
**Fit.** Poor as signals for an intraday desk (monthly rebalanced, needs fundamentals and factor series). Useful as an attribution tool: regress daily desk P&L on a market return series to confirm the desk is not just long beta. Low-volatility is usable as a universe filter in the screener (prefer lower-volatility names).
**Decimal.** Yes (OLS).
**Status.** not implemented. (OLS beta, see 4.2, is implemented in crates/features/src/stats/descriptive.rs.)

---

## 4. Family 3: Mathematical and statistical methods

### 4.1 Z-score
**Definition.** Distance from the rolling mean in standard deviations. **Formula.** `z = (x - mean_n) / s_n`, `s_n` sample (n-1) or population standard deviation (state which). **Cite.** Standard statistics; used for spreads in [GGR06] and as the s-score in [AL10]. **Min bars.** n (20). **Fit.** Exactly the 20-bar lookback; guard `s=0`. **Decimal.** Yes (`sqrt`). **Status.** implemented in crates/features/src/stats/descriptive.rs.

### 4.2 OLS hedge ratio and beta
**Definition.** Least-squares slope of one series on another. **Formula.** `beta = Cov(x,y)/Var(x) = (n*sum xy - sum x*sum y)/(n*sum x^2 - (sum x)^2); alpha = ybar - beta*xbar`; use returns for market beta, prices (levels) for a cointegration hedge ratio. **Cite.** Standard; applied to hedge ratios in [EG87] and [GGR06]-style spreads. **Min bars.** At least 20 to 30 for a non-trivial standard error. **Fit.** Marginal at 20 bars (high estimation noise); fine as a rolling estimate. **Decimal.** Yes. **Status.** implemented in crates/features/src/stats/descriptive.rs.

### 4.3 Autocorrelation
**Definition.** Correlation of a series with its own lag. **Formula.** `rho_k = sum_{t=k+1}^{n} (r_t - rbar)(r_{t-k} - rbar) / sum_{t=1}^{n} (r_t - rbar)^2`. Under no autocorrelation `rho_k ~ N(0, 1/n)`. **Cite.** Standard; the basis of the variance ratio [LM88]. **Min bars.** At least 30 plus k; 20 bars is too noisy (standard error about 0.22). **Fit.** Needs longer windows than the fixtures to be informative. **Decimal.** Yes. **Status.** implemented in crates/features/src/stats/timeseries.rs.

### 4.4 Lo-MacKinlay variance ratio
**Definition.** Tests the random-walk hypothesis by comparing q-period and 1-period return variances. **Formula.** `VR(q) = Var(r_t^{(q)}) / (q * Var(r_t))`, `r^{(q)}` the q-bar overlapping return. `VR > 1` suggests momentum (positive autocorrelation), `VR < 1` mean reversion. Homoskedastic z-statistic: `z(q) = (VR(q)-1) / sqrt( 2(2q-1)(q-1) / (3qn) )`. A heteroskedasticity-robust version also exists in the paper. **Cite.** Lo and MacKinlay (1988), "Stock Market Prices Do Not Follow Random Walks: Evidence from a Simple Specification Test", Review of Financial Studies [LM88]. **Min bars.** About `10*q` returns at the very least (**rule of thumb, unverified**); q=2..5 needs 50 to 100+ bars. **Fit.** Needs longer windows than the fixtures; useful as a session-level regime flag (momentum vs reversion) once about 60 bars exist. **Decimal.** Yes. **Status.** implemented in crates/features/src/stats/timeseries.rs.

### 4.5 Hurst exponent (rescaled range)
**Definition.** Long-memory index: H = 0.5 random walk, above 0.5 persistent, below 0.5 anti-persistent. **Formula.** For a block of length `n` with demeaned cumulative deviations `Y_k`: `R = max(Y) - min(Y)`, `S` = block standard deviation; `E[R/S] ~ c * n^H`; estimate `H` as the OLS slope of `ln(R/S)` on `ln(n)` across several block sizes. **Cite.** Hurst (1951), "Long-Term Storage Capacity of Reservoirs", Transactions of the American Society of Civil Engineers [Hur51]; Mandelbrot and Wallis (1969), Water Resources Research [MW69]; Lo (1991), "Long-Term Memory in Stock Market Prices", Econometrica [Lo91] (shows the classical R/S is biased by short-memory and proposes a modified statistic). **Min bars.** At least 64 to 128 and several block sizes; unreliable below that. **Fit.** Needs far longer windows than the fixtures; the variance ratio is the better regime test here. **Decimal.** Yes (`ln`, `sqrt`, OLS). **Status.** implemented in crates/features/src/stats/timeseries.rs.

### 4.6 Augmented Dickey-Fuller (ADF) test
**Definition.** Unit-root test; rejecting the unit root supports stationarity (mean reversion). **Formula.** `Δy_t = a + γ*y_{t-1} + sum_{i=1}^{p} δ_i*Δy_{t-i} + e_t`; test statistic is the t-ratio on `γ` (null `γ=0`); compare with MacKinnon critical values (about -2.86 at 5% for the constant-only case, large-sample; **recalled, check against the table**). **Cite.** Dickey and Fuller (1979), JASA [DF79]; Dickey and Fuller (1981), Econometrica (likelihood-ratio versions); MacKinnon (1996), "Numerical distribution functions for unit root and cointegration tests", Journal of Applied Econometrics [Mac96]. **Min bars.** At least 50, better 100+, plus lags. **Fit.** Needs longer windows than the fixtures. Do not use ordinary t-table p-values. **Decimal.** Yes (OLS and a stored critical-value table; response-surface p-values via `powd`). **Status.** implemented in crates/features/src/stats/timeseries.rs.

### 4.7 Engle-Granger cointegration
**Definition.** Two I(1) series are cointegrated if a linear combination is stationary. **Formula.** Step 1: `y_t = a + β*x_t + u_t` (OLS, 4.2). Step 2: ADF on the residuals `û_t` using Engle-Granger/MacKinnon cointegration critical values (stricter than plain ADF). **Cite.** Engle and Granger (1987), "Co-Integration and Error Correction: Representation, Estimation, and Testing", Econometrica [EG87]; critical values [Mac96]. **Min bars.** At least 100 to 250. **Fit.** Needs longer windows than the fixtures, and the strategy needs a short leg (see 3.9). **Decimal.** Yes. **Status.** implemented in crates/features/src/stats/timeseries.rs.

### 4.8 Ornstein-Uhlenbeck half-life
**Definition.** Speed of mean reversion of a spread. **Formula.** Continuous model `dX = θ(μ - X)dt + σ dW`. Discretise as `X_t - X_{t-1} = a + b*X_{t-1} + e_t` (OLS); then `θ = -b/Δt` and `half_life = ln(2)/θ ≈ -ln(2)/ln(1+b)` bars, valid for `-1 < b < 0`. **Cite.** Standard; used in the s-score construction of Avellaneda and Lee [AL10]. **Min bars.** About 30 to 60. **Fit.** Marginal at 20 bars; useful to confirm a half-life well under the holding horizon. **Decimal.** Yes (`ln`). **Status.** implemented in crates/features/src/stats/timeseries.rs.

### 4.9 Kalman filter for a dynamic hedge ratio
**Definition.** Recursive estimate of a time-varying regression coefficient. **Formula.** State `β_t = β_{t-1} + w_t`, `w ~ N(0,Q)`; observation `y_t = β_t*x_t + v_t`, `v ~ N(0,R)`. Predict `β⁻ = β`, `P⁻ = P + Q`; innovation `e = y - β⁻*x`; `S = x²*P⁻ + R`; gain `K = P⁻*x/S`; update `β = β⁻ + K*e`, `P = (1 - K*x)*P⁻`. (Scalar form; a two-state intercept-and-slope form needs a 2x2 inverse, which is closed-form.) **Cite.** Kalman (1960), "A New Approach to Linear Filtering and Prediction Problems", Journal of Basic Engineering [Kal60]. Pairs-trading application is popularised by Chan's books (**unverified citation**). **Min bars.** A few dozen to converge. **Fit.** Needs a pair, hence a short leg; a Decimal-only scalar version is cheap. **Decimal.** Yes (scalar; 2x2 closed form). `Q` and `R` must be set by convention (no optimiser). **Status.** implemented in crates/features/src/stats/timeseries.rs.

### 4.10 GARCH(1,1)
**Definition.** Time-varying conditional variance. **Formula.** `r_t = μ + ε_t; σ²_t = ω + α*ε²_{t-1} + β*σ²_{t-1}`, with `α+β < 1`, long-run variance `ω/(1-α-β)`. Forecast `h` steps ahead: `σ²_{t+h} = V + (α+β)^{h-1}(σ²_{t+1} - V)`. **Cite.** Bollerslev (1986), "Generalized autoregressive conditional heteroskedasticity", Journal of Econometrics [Bol86]; Engle (1982), Econometrica (ARCH) [Eng82]. **Min bars.** Several hundred to estimate by maximum likelihood (**rule of thumb, unverified**). **Fit.** Needs longer windows than the fixtures. The recursion is trivial in Decimal with fixed `(ω,α,β)` (RiskMetrics-style EWMA is the `ω=0, α=1-λ, β=λ` special case); fitting needs an optimiser, which the desk does not have. **Decimal.** Recursion yes; MLE no (without a hand-written optimiser). **Status.** fixed-parameter filter implemented in crates/features/src/stats/timeseries.rs (`garch11_filter`); MLE fitting not implemented.

### 4.11 Regime models (HMM / Markov switching)
**Definition.** A latent discrete state (for example low/high volatility) with Markov transitions; observations are drawn from state-specific distributions. **Formula.** `P(s_t=j | s_{t-1}=i) = p_ij`; `r_t | s_t=j ~ N(μ_j, σ²_j)`; filtered probabilities via the Hamilton filter (forward recursion), parameters via EM/Baum-Welch. **Cite.** Hamilton (1989), "A New Approach to the Economic Analysis of Nonstationary Time Series and the Business Cycle", Econometrica [Ham89]. **Min bars.** Hundreds of observations. **Fit.** Needs far longer windows; a deterministic fixed-parameter two-state filter is possible, fitting is not (EM needs iterative numerics and log-space arithmetic to avoid underflow). A simple threshold on realised volatility or ADX is a cheaper proxy. **Decimal.** Filter yes (`exp`, `ln`); fitting impractical. **Status.** not implemented.

### 4.12 Risk and performance metrics (target `crates/features/src/stats/performance.rs`)

| Metric | Formula | Cite | Min bars |
|---|---|---|---|
| Sharpe | `SR = (mean(r) - r_f)/std(r)`; annualise by `sqrt(periods/yr)` (valid only for iid returns) | Sharpe (1966), Journal of Business [Sha66] | 30 returns minimum; statistically meaningful needs hundreds |
| Sortino | `(mean(r) - MAR)/DD`, `DD = sqrt(mean(min(r - MAR, 0)^2))` | Sortino and Price (1994), The Journal of Investing [SP94] | Same; downside samples are fewer |
| Calmar | `CAGR / MaxDD` (original uses 36 months) | Young (1991), Futures magazine (**unverified citation**) | Months of data |
| Max drawdown | `MDD = max_t (peak_t - E_t)/peak_t`, `peak_t = max_{s<=t} E_s` | Standard definition | Any; one pass |
| VaR | `VaR_α = -quantile_α(r)` (historical) or `-(μ + z_α*σ)` (parametric) | Standard; coherence discussion in [RU00] | At least 1/α observations, practically 250+ for 1 to 5% |
| Expected Shortfall (CVaR) | `ES_α = -E[r | r <= -VaR_α]` (mean of the worst α tail) | Rockafellar and Uryasev (2000), The Journal of Risk [RU00] | Same as VaR |

**Fit.** All are bar-agnostic summaries of an equity curve; they apply to the desk's backtests and ledger, not to a signal. Daily metrics need many sessions, which the fixtures (single sessions) do not contain. **Decimal.** Yes (`sqrt`; quantile by sort). **Status.** implemented in crates/features/src/stats/performance.rs (each of Sharpe, Sortino, Calmar, max drawdown, VaR, ES).

### 4.13 Kelly criterion and fractional Kelly
**Definition.** The growth-optimal fraction of capital to wager. **Formula.** Binary bet: `f* = (b*p - q)/b = p - q/b`, `q=1-p`, `b` the net odds. Continuous/Gaussian approximation: `f* ≈ (μ - r_f)/σ²`. Fractional Kelly: `f = c*f*`, `0 < c < 1`; it gives up some growth for a large drop in variance and in the probability of deep drawdown. **Cite.** Kelly (1956), "A New Interpretation of Information Rate", Bell System Technical Journal [Kel56]; Thorp (2006), "The Kelly Criterion in Blackjack, Sports Betting, and the Stock Market", Handbook of Asset and Liability Management [Tho06]; MacLean, Thorp, Zhao (2011), medium-term simulations of full and fractional Kelly [MTZ11]. **Min bars.** Not a bar quantity; requires a stable estimate of `μ` and `σ` (hundreds of trades). **Fit.** As a cap in the existing `min_of_caps` sizing, with an inflated denominator or `c` of 0.1 to 0.5 (convention, **unverified**); estimation error makes full Kelly dangerous. Never size above the risk gates. **Decimal.** Yes. **Status.** implemented in crates/features/src/stats/performance.rs.

---

## 5. Family 4: Algorithmic execution

None of this is implemented, and the desk's current order sizes (the manifests cap sizing at 500 shares) mean market impact is negligible; the desk's cost model today is a per-share adverse-execution term plus a per-execution fee. These methods matter only if order sizes grow or the Alpaca live path is used with larger size (Alpaca live has never been exercised against the real service).

**TWAP.** Split a parent order Q into N equal child orders at equal time intervals: `q_i = Q/N`. Cite: textbook; see [AC01] for the trade-off against risk. Min bars: N (the horizon). Fit: simple and deterministic; works in a replay. Decimal: yes; round to the lot size. Status: not implemented.

**VWAP execution.** Slice in proportion to the expected intraday volume profile: `q_i = Q * v_i/sum(v)`, `v_i` the historical average volume in bucket i. Benchmark: the day's VWAP. Cite: textbook (**unverified citation** for the original source). Min bars: needs a historical volume profile per symbol (not in the fixtures). Fit: only meaningful for orders big enough to matter. Decimal: yes. Status: not implemented.

**Participation-rate (POV).** Trade a fixed fraction `ρ` of observed market volume: `q_i = ρ*V_i` until Q is done (caps like 5% to 10%). Cite: textbook (**unverified citation**). Min bars: 1; adaptive to live volume. Fit: a deterministic rule if bar volume is the input. Decimal: yes. Status: not implemented.

**Implementation shortfall / Almgren-Chriss.** Minimise `E[cost] + λ*Var[cost]` over liquidation trajectories. With linear temporary impact `η`, per-share volatility `σ`, risk aversion `λ`, horizon `T`, the optimal holdings are `x(t) = X * sinh(κ(T - t))/sinh(κT)`, with `κ ≈ sqrt(λσ²/η)` (continuous-time form; the discrete form in the paper has a slightly different κ). `λ→0` recovers TWAP; large `λ` front-loads. Implementation shortfall as a measure comes from Perold (1988), Journal of Portfolio Management (**unverified citation**). **Cite.** Almgren and Chriss (2001), "Optimal execution of portfolio transactions", The Journal of Risk [AC01]. **Min bars.** Needs calibrated `σ`, `η`, `γ` per symbol. **Fit.** Overkill for 500-share orders. **Decimal.** Yes (`sinh` from `exp`). **Status.** not implemented.

**Square-root impact model.** Price impact of a metaorder grows with the square root of its size: `ΔP/P ≈ Y * σ_daily * sqrt(Q/V_daily)`, `Y` of order one (a fitted constant; **value unverified**). **Cite.** Tóth, Lempérière, Deremble, de Lataillade, Kockelkoren, Bouchaud (2011), "Anomalous Price Impact and the Critical Nature of Liquidity in Financial Markets", Physical Review X [TLD11]; Bouchaud, Gefen, Potters, Wyart (2004), "Fluctuations and response in financial markets: the subtle nature of 'random' price changes", Quantitative Finance [BGPW04]; also Almgren, Thum, Hauptmann, Li (2005), "Direct estimation of equity market impact", Risk (**unverified citation**, not fetched). **Min bars.** Needs daily volume and volatility, not bars. **Fit.** Use as a pre-trade cost estimate in scoring (cost grows as sqrt of size). **Decimal.** Yes (`sqrt`). **Status.** not implemented.

---

## 6. Family 5: Machine-learning approaches (all "future")

The desk's rule: a model's text never advances a trade. These methods would only be allowed if they produce a numeric feature or score consumed by deterministic Rust scoring, with the model frozen, versioned and replayable. None is implemented; every item below is **future**.

- **Tree ensembles on features (random forest, gradient boosting).** Fit a tree ensemble to predict forward return or direction from technical and statistical features (family 1 and 3). Cite: Breiman (2001), "Random Forests", Machine Learning [Bre01]; empirical equity evidence in Gu, Kelly, Xiu (2020), "Empirical Asset Pricing via Machine Learning", Review of Financial Studies [GKX20] (trees and neural nets outperform linear models in that sample, **recalled, unverified claim**); gradient boosting: Chen and Guestrin, XGBoost (arXiv 1603.02754, **unverified citation**, not fetched). Min bars: the features' windows plus thousands of labelled samples. Fit: the 20-bar feature window is a feasible input; inference is pure arithmetic, but training is off-line, and `rust_decimal` evaluation of a frozen tree is trivial (comparisons and additions). Status: not implemented (future).
- **Triple-barrier labelling.** Label each entry by which of three barriers is hit first: profit target (upper), stop loss (lower), or a vertical time limit; barriers scaled by volatility. `label = +1 / -1 / 0` (or the sign of return at the vertical barrier). Cite: López de Prado, *Advances in Financial Machine Learning*, Wiley 2018, chapter 3 [LdP18] (book verified to exist via Open Library; chapter content from recall). Min bars: horizon bars plus a volatility window. Fit: natural for the desk's intraday stop/target/time-exit logic. Status: not implemented (future).
- **Meta-labelling.** A secondary model decides whether to act on the primary rule's signal (and with what size), trading recall for precision. Cite: [LdP18], chapter 3. For this desk the primary signal is deterministic Rust and the meta-model may only output a numeric probability that feeds scoring. Status: not implemented (future).
- **Purged and embargoed cross-validation.** Remove training samples whose label windows overlap the test fold (purge) and a buffer after it (embargo) to stop leakage with overlapping labels. Cite: [LdP18], chapter 7. Min bars: enough samples for k folds. Fit: required by any ML work here; ties to PBO (3.8). Status: not implemented (future).

---

## 7. Fit matrix against today's fixtures (20-bar lookback, warmup 5)

| Fits inside 20 bars | Needs longer windows than the fixtures |
|---|---|
| SMA/EMA/WMA up to 20, ROC, RSI(14), Stochastic(14), Williams %R, CCI(20), MFI(14), ATR(14), Bollinger(20), Donchian(<=19), Keltner, Parkinson/GK/RS, VWAP, OBV, A/D, CMF(20), z-score, OLS beta (noisy), ORB with N up to about 15 | MACD(12/26/9), ADX(14), Aroon(25), Ichimoku, Yang-Zhang (as designed), autocorrelation, variance ratio, Hurst, ADF, Engle-Granger, OU half-life, Kalman convergence, GARCH, HMM, TSMOM, JT momentum, PEAD (multi-day), intraday-momentum (needs a full session), execution profile calibration, all ML training |

`warmup_bars = 5` means a signal may fire after 5 bars; indicators with n above 5 will return a partial or undefined value until n bars are present, and the code must say so explicitly instead of padding.

---

## 8. Implementation status summary

| Area | Status |
|---|---|
| Trend (SMA, EMA, WMA, MACD, ADX/DMI, Aroon) | implemented in crates/features/src/ta/trend.rs |
| Trend (Ichimoku, Parabolic SAR) | not implemented |
| Momentum (RSI, Stochastic, Williams %R, ROC, CCI, MFI) | implemented in crates/features/src/ta/momentum.rs |
| Volatility (Bollinger, Keltner, Donchian, ATR, Parkinson, Garman-Klass, Yang-Zhang) | implemented in crates/features/src/ta/volatility.rs |
| Volatility (Rogers-Satchell) | implemented in crates/features/src/ta/volatility.rs |
| Volume (OBV, VWAP, A/D, CMF) | implemented in crates/features/src/ta/volume.rs |
| Stats (z-score, OLS/beta) | implemented in crates/features/src/stats/descriptive.rs |
| Stats (autocorrelation, variance ratio, Hurst, ADF, Engle-Granger, OU half-life, Kalman) | implemented in crates/features/src/stats/timeseries.rs |
| Stats (Sharpe, Sortino, Calmar, max drawdown, VaR/ES, Kelly) | implemented in crates/features/src/stats/performance.rs |
| Stats (GARCH, HMM) | GARCH(1,1) filter with fixed parameters implemented in crates/features/src/stats/timeseries.rs (no fitting); HMM not implemented |
| Signals, trend (`ma_crossover`, `donchian_breakout`, `opening_range_breakout`, `time_series_momentum` intraday, `macd_adx_trend`) | implemented in crates/strategy/src/signals/trend.rs |
| Signals, reversion (`rsi_bollinger_reversion`, `vwap_reversion`, `zscore_reversion` with an optional OU half-life gate) | implemented in crates/strategy/src/signals/reversion.rs |
| Signals, regime (`classify_regime` by ADX, variance ratio and Hurst vote; `squeeze_release`) | implemented in crates/strategy/src/signals/regime.rs |
| Signals, combination (`combine` weighted vote with exit veto; `regime_gated`) | implemented in crates/strategy/src/signals/ensemble.rs |
| Strategies not implemented: market intraday momentum, VWAP-anchored trend, JT cross-sectional momentum, short-term reversal (cross-sectional), PEAD (beyond the existing event-continuation manifest), pairs, factors, DSR/PBO/Reality Check | not implemented |
| Execution (TWAP, VWAP, POV, Almgren-Chriss, square-root impact) | not implemented |
| ML (tree ensembles, triple-barrier, meta-labelling, purged CV) | not implemented (future) |

Signals are library functions only: no manifest, scorer or proposal path calls them yet, and they never size or place orders. On today's ~20-bar fixtures `macd_adx_trend` (needs 34 bars) cannot fire, and `classify_regime` (variance ratio needs 60 bars, Hurst 128) always returns `Unknown`, so `regime_gated` always holds.

---

## 9. References

Verified = the bibliographic record was fetched (Crossref API for articles and SSRN papers, Open Library for books) on 2026-11-30. Results inside each paper were not read, except where a note says so.

### Papers (verified records)

- [AC01] Almgren, R., Chriss, N. (2001). Optimal execution of portfolio transactions. The Journal of Risk. https://doi.org/10.21314/JOR.2001.041
- [AL10] Avellaneda, M., Lee, J.-H. (2010). Statistical arbitrage in the US equities market. Quantitative Finance. https://doi.org/10.1080/14697680903124632
- [ANG06] Ang, A., Hodrick, R., Xing, Y., Zhang, X. (2006). The cross-section of volatility and expected returns. Journal of Finance. https://doi.org/10.1111/j.1540-6261.2006.00836.x
- [BBLdPZ14] Bailey, D., Borwein, J., López de Prado, M., Zhu, Q. (2014). Pseudo-mathematics and financial charlatanism: the effects of backtest overfitting on out-of-sample performance. Notices of the AMS. https://doi.org/10.1090/noti1105
- [BBLdPZ16] Bailey, D., Borwein, J., López de Prado, M., Zhu, Q. (2016). The probability of backtest overfitting. The Journal of Computational Finance. https://doi.org/10.21314/JCF.2016.322
- [BGPW04] Bouchaud, J.-P., Gefen, Y., Potters, M., Wyart, M. (2004). Fluctuations and response in financial markets: the subtle nature of "random" price changes. Quantitative Finance. https://doi.org/10.1080/14697680400000022 (Crossref lists authors Bouchaud, Gefen, Potters; the fourth author is from memory)
- [BLdP12] Bailey, D., López de Prado, M. (2012). The Sharpe ratio efficient frontier. The Journal of Risk. https://doi.org/10.21314/jor.2012.255
- [BLdP14] Bailey, D., López de Prado, M. (2014). The deflated Sharpe ratio: correcting for selection bias, backtest overfitting and non-normality. The Journal of Portfolio Management. https://doi.org/10.3905/jpm.2014.40.5.094
- [BLL92] Brock, W., Lakonishok, J., LeBaron, B. (1992). Simple technical trading rules and the stochastic properties of stock returns. Journal of Finance. https://doi.org/10.1111/j.1540-6261.1992.tb04681.x
- [Bol86] Bollerslev, T. (1986). Generalized autoregressive conditional heteroskedasticity. Journal of Econometrics. https://doi.org/10.1016/0304-4076(86)90063-1
- [Bre01] Breiman, L. (2001). Random forests. Machine Learning. https://doi.org/10.1023/A:1010933404324
- [BT89] Bernard, V., Thomas, J. (1989). Post-earnings-announcement drift: delayed price response or risk premium? Journal of Accounting Research. https://doi.org/10.2307/2491062
- [Car97] Carhart, M. (1997). On persistence in mutual fund performance. Journal of Finance. https://doi.org/10.1111/j.1540-6261.1997.tb03808.x
- [DF79] Dickey, D., Fuller, W. (1979). Distribution of the estimators for autoregressive time series with a unit root. Journal of the American Statistical Association. https://doi.org/10.1080/01621459.1979.10482531
- [EG87] Engle, R., Granger, C. (1987). Co-integration and error correction: representation, estimation, and testing. Econometrica. https://doi.org/10.2307/1913236
- [Eng82] Engle, R. (1982). Autoregressive conditional heteroscedasticity with estimates of the variance of United Kingdom inflation. Econometrica. https://doi.org/10.2307/1912773
- [FF93] Fama, E., French, K. (1993). Common risk factors in the returns on stocks and bonds. Journal of Financial Economics. https://doi.org/10.1016/0304-405X(93)90023-5
- [FF15] Fama, E., French, K. (2015). A five-factor asset pricing model. Journal of Financial Economics. https://doi.org/10.1016/j.jfineco.2014.10.010
- [FIM18] Frazzini, A., Israel, R., Moskowitz, T. (2018). Trading costs. SSRN. https://doi.org/10.2139/ssrn.3229719
- [FP14] Frazzini, A., Pedersen, L. (2014). Betting against beta. Journal of Financial Economics. https://doi.org/10.1016/j.jfineco.2013.10.005
- [GGR06] Gatev, E., Goetzmann, W., Rouwenhorst, K. (2006). Pairs trading: performance of a relative-value arbitrage rule. Review of Financial Studies. https://doi.org/10.1093/rfs/hhj020
- [GHLZ18] Gao, L., Han, Y., Li, S., Zhou, G. (2018). Market intraday momentum. Journal of Financial Economics. https://doi.org/10.1016/j.jfineco.2018.05.009 (SSRN draft: https://doi.org/10.2139/ssrn.2440866)
- [GK80] Garman, M., Klass, M. (1980). On the estimation of security price volatilities from historical data. The Journal of Business. https://doi.org/10.1086/296072
- [GKX20] Gu, S., Kelly, B., Xiu, D. (2020). Empirical asset pricing via machine learning. Review of Financial Studies. https://doi.org/10.1093/rfs/hhaa009
- [Ham89] Hamilton, J. (1989). A new approach to the economic analysis of nonstationary time series and the business cycle. Econometrica. https://doi.org/10.2307/1912559
- [Han05] Hansen, P. R. (2005). A test for superior predictive ability. Journal of Business and Economic Statistics. https://doi.org/10.1198/073500105000000063
- [HL15] Harvey, C., Liu, Y. (2015). Backtesting. The Journal of Portfolio Management. https://doi.org/10.3905/jpm.2015.42.1.013
- [HLZ16] Harvey, C., Liu, Y., Zhu, H. (2016). ... and the cross-section of expected returns. Review of Financial Studies. https://doi.org/10.1093/rfs/hhv059
- [Hur51] Hurst, H. E. (1951). Long-term storage capacity of reservoirs. Transactions of the American Society of Civil Engineers. https://doi.org/10.1061/taceat.0006518
- [Jeg90] Jegadeesh, N. (1990). Evidence of predictable behavior of security returns. Journal of Finance. https://doi.org/10.1111/j.1540-6261.1990.tb05110.x
- [JT11] Jegadeesh, N., Titman, S. (2011). Momentum. Annual Review of Financial Economics. https://doi.org/10.1146/annurev-financial-102710-144850
- [JT93] Jegadeesh, N., Titman, S. (1993). Returns to buying winners and selling losers: implications for stock market efficiency. Journal of Finance. https://doi.org/10.1111/j.1540-6261.1993.tb04702.x
- [Kal60] Kalman, R. E. (1960). A new approach to linear filtering and prediction problems. Journal of Basic Engineering. https://doi.org/10.1115/1.3662552
- [Kel56] Kelly, J. L. (1956). A new interpretation of information rate. Bell System Technical Journal. https://doi.org/10.1002/j.1538-7305.1956.tb03809.x
- [Leh90] Lehmann, B. (1990). Fads, martingales, and market efficiency. Quarterly Journal of Economics. https://doi.org/10.2307/2937816
- [LM88] Lo, A., MacKinlay, A. C. (1988). Stock market prices do not follow random walks: evidence from a simple specification test. Review of Financial Studies. https://doi.org/10.1093/rfs/1.1.41
- [Lo91] Lo, A. (1991). Long-term memory in stock market prices. Econometrica. https://doi.org/10.2307/2938368
- [LMW00] Lo, A., Mamaysky, H., Wang, J. (2000). Foundations of technical analysis: computational algorithms, statistical inference, and empirical implementation. Journal of Finance. https://doi.org/10.1111/0022-1082.00265
- [Mac96] MacKinnon, J. G. (1996). Numerical distribution functions for unit root and cointegration tests. Journal of Applied Econometrics. https://doi.org/10.1002/(SICI)1099-1255(199611)11:6<601::AID-JAE417>3.0.CO;2-T
- [MG99] Moskowitz, T., Grinblatt, M. (1999). Do industries explain momentum? Journal of Finance. https://doi.org/10.1111/0022-1082.00146
- [MOP12] Moskowitz, T., Ooi, Y. H., Pedersen, L. (2012). Time series momentum. Journal of Financial Economics. https://doi.org/10.1016/j.jfineco.2011.11.003
- [MTZ11] MacLean, L., Thorp, E., Zhao, Y. (2011). Medium term simulations of the full Kelly and fractional Kelly investment strategies. In The Kelly Capital Growth Investment Criterion, World Scientific. https://doi.org/10.1142/9789814293501_0038
- [MW69] Mandelbrot, B., Wallis, J. (1969). Robustness of the rescaled range R/S in the measurement of noncyclic long run statistical dependence. Water Resources Research. https://doi.org/10.1029/WR005i005p00967
- [NMV15] Novy-Marx, R., Velikov, M. (2016). A taxonomy of anomalies and their trading costs. Review of Financial Studies. https://doi.org/10.1093/rfs/hhv063 (Crossref lists the record year as 2015, online first)
- [Par80] Parkinson, M. (1980). The extreme value method for estimating the variance of the rate of return. The Journal of Business. https://doi.org/10.1086/296071
- [PR94] Politis, D., Romano, J. (1994). The stationary bootstrap. Journal of the American Statistical Association. https://doi.org/10.1080/01621459.1994.10476870
- [RS91] Rogers, L. C. G., Satchell, S. (1991). Estimating variance from high, low and closing prices. Annals of Applied Probability. https://doi.org/10.1214/aoap/1177005835
- [RU00] Rockafellar, R. T., Uryasev, S. (2000). Optimization of conditional value-at-risk. The Journal of Risk. https://doi.org/10.21314/JOR.2000.038
- [Sha66] Sharpe, W. (1966). Mutual fund performance. The Journal of Business. https://doi.org/10.1086/294846
- [SP94] Sortino, F., Price, L. (1994). Performance measurement in a downside risk framework. The Journal of Investing. https://doi.org/10.3905/joi.3.3.59
- [Tho06] Thorp, E. (2006). The Kelly criterion in blackjack, sports betting, and the stock market. Handbook of Asset and Liability Management. https://doi.org/10.1016/S1872-0978(06)01009-X
- [TLD11] Tóth, B., Lempérière, Y., Deremble, C., de Lataillade, J., Kockelkoren, J., Bouchaud, J.-P. (2011). Anomalous price impact and the critical nature of liquidity in financial markets. Physical Review X. https://doi.org/10.1103/PhysRevX.1.021006
- [Whi00] White, H. (2000). A reality check for data snooping. Econometrica. https://doi.org/10.1111/1468-0262.00152
- [YZ00] Yang, D., Zhang, Q. (2000). Drift-independent volatility estimation based on high, low, open, and close prices. The Journal of Business. https://doi.org/10.1086/209650
- [ZA23] Zarattini, C., Aziz, A. (2023). Volume weighted average price (VWAP): the holy grail for day trading systems. SSRN. https://doi.org/10.2139/ssrn.4631351
- [ZBA24] Zarattini, C., Barbon, A., Aziz, A. (2024). A profitable day trading strategy for the U.S. equity market. SSRN. https://doi.org/10.2139/ssrn.4729284

### Books (existence verified via Open Library; content not read)

- [W78] Wilder, J. W. (1978). New Concepts in Technical Trading Systems. Trend Research. ISBN 0894590278 (Open Library record).
- [Mur99] Murphy, J. J. (1999). Technical Analysis of the Financial Markets. New York Institute of Finance.
- [Bol01] Bollinger, J. (2001). Bollinger on Bollinger Bands. McGraw-Hill. ISBN 0071373683.
- [Kau13] Kaufman, P. J. (2013). Trading Systems and Methods (5th ed.), Wiley. (Open Library lists the 1998 "New Trading Systems and Methods"; the 5th-edition year is from memory.)
- [LdP18] López de Prado, M. (2018). Advances in Financial Machine Learning. Wiley. ISBN 1119482089.

### Unverified citations (named in the text, not fetched or not found)

Appel (MACD), Chande (Aroon), Hosoda (Ichimoku), Lane (Stochastic), Williams (%R, A/D), Lambert (CCI), Quong and Soudack (MFI), Keltner (channels), Donchian (channels), Granville (OBV), Chaikin (CMF), Young (Calmar ratio, Futures 1991), Crabel (1990, opening range), Covel (turtle trading), Perold (1988, implementation shortfall), Almgren, Thum, Hauptmann, Li (2005), Chen and Guestrin (XGBoost, arXiv 1603.02754), Bernard and Thomas (1990, Journal of Accounting and Economics), Chan (Kalman pairs), the Bouchaud et al. fourth author. Also unverified: every empirical magnitude, parameter convention (ADX 20/25 threshold, Hurst/variance-ratio minimum-sample rules of thumb, GARCH sample size, Kelly fractions, DSR/PBO promotion thresholds) and the description of each paper's findings, which come from recall rather than from the fetched sources.
