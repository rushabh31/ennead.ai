# TA strategy library and chandelier trailing exit (design record, 2026-12-01)

## Intent

The user asked for well-known technical-analysis strategies in the desk, and for exits that stop trades from giving back gains. Fixed exit levels sit at a set distance from the entry, so a position that runs up and then falls back can still end at the stop. This adds seven library strategy versions for Market runs and one optional exit refinement, a chandelier trail.

All seven versions are unvalidated. Nothing here is proven or implies profit.

## Approaches considered

1. **Fixed bp exits, as today.** Stop, trail, scale-out, Target 2 and time stop are fixed offsets from the average entry. Simple and deterministic, but the trailing level never follows price, so gains are given back. Kept for the existing strategies.
2. **ATR chandelier ratchet on the existing trailing level (chosen).** At each bar close of a held Market position the trailing level is raised to the highest close since the first entry fill minus a multiple of ATR, and never lowered. The existing trailing-exit rule is unchanged and sells the remainder on the first close at or below the level. No new exit rule, so the tape and UI are unchanged. Raise-only fits `check_revision`, because a protection revision may tighten risk but never loosen it.
3. **Strategy signal exits (deferred).** Exiting when the entry signal reverses (for example an EMA cross down). Deferred: it needs a rule per strategy and new tape wording.

## Decisions

- **Seven new Market-only versions** in `strategies/market/<slug>/manifest.json`. Status `draft`, reviewer `unreviewed`, `run_sources: ["market"]`, uuids `...0000e4` to `...0000ea`. Each manifest `notes` cites its source literature, and parameters live in the manifest `parameters`.

| Version | Entry rule |
|---|---|
| `ema-crossover@1` | EMA 9 crosses above EMA 21 on the bar just closed |
| `opening-range-breakout@1` | Close above the high of the first 15 bars, on volume of at least 1.5x the prior 20-bar volume |
| `macd-adx-trend@1` | MACD(12,26,9) histogram above 0 and ADX(14) at least 25 |
| `rsi-bollinger-reversion@1` | RSI(14) below 30 and close at or below the lower Bollinger(20,2) band |
| `vwap-reversion@1` | Close at least 30 bp below session VWAP, after 15 bars |
| `zscore-reversion@1` | z-score at or below -2 over 20 bars |
| `squeeze-breakout@1` | Bollinger(20,2) leaves Keltner(20,10,1.5) within 3 bars, and close above the upper band |

- **Wiring.** `strategy::market_signal` (`crates/strategy/src/market_run.rs`) maps `implementation` to rules in `crates/strategy/src/signals/{trend,reversion,regime}.rs`. A missing or malformed parameter gives `unsupported_implementation`, never a default.
- **Exit geometry** (`relative_exit`, bp from the average entry):

| Family | Stop (native) | Trail start | Scale out 0.5 | Target 2 | Time stop | Chandelier |
|---|---|---|---|---|---|---|
| Trend and breakout | -100 | -60 (`after_scale_out: false`, protects from entry) | +100 | +250 | 120 min | 3 x ATR(14) |
| Reversion | -80 | -50 | +50 | +100 | 45 min | 2 x ATR(14) |

  All stay flat before the session close (existing rule).
- **Chandelier** is a new optional `relative_exit.chandelier {atr_period, atr_mult}` in `contracts/schemas/strategy-manifest.v1.json`. `storage::positions::ratchet_chandelier` sets the pinned trailing level to `highest close since first entry fill - atr_mult * ATR(atr_period)`. ATR is Wilder's, over the session's stored 1-minute bars. The level is floored to the 0.01 tick (`strategy::signals::exits::chandelier_level`) and never lowered (`ratchet_trailing`).
- **Trace.** Each raise emits a `protection.updated` event with payload kind `trail_raised` (from, to, atr_period, atr_mult).
- **Carry-over.** A later entry fill's re-resolution keeps the raised level (`market_exit_policy`, chandelier versions only).
- **Compatibility.** Versions without a chandelier behave exactly as before. The four existing market manifests and all fixture manifests are byte-identical.
- **Native stop.** The venue stop does not follow the trail. If the worker stops, the position rests on its original stop. The raised trail may sit above the scale-out or Target 2 trigger in the pinned episode policy; this is intended.

## Limits

- **No Market run can trade any strategy today.** Production scoring is `NoCalibration` (`crates/storage/src/scoring.rs`, wired in `services/desk-api`), so every pair abstains with `NO_MODEL_SUPPORT` until a calibrated model built from backtested statistics exists. This is deliberate: no score is invented.
- A library version is used only when a mandate pins its id; no label selects it. It becomes live-eligible only after a person approves it (strategy approval, digest-checked), like any Market version. Never run against real Alpaca.
- Parameters are untuned. On 1-minute bars a 3 x ATR trail sits close to the entry (about 20 bp below after the first bar in one test), so most trades will exit on the trail and rarely at the targets.
- The existing strategies (range-breakout, trend-following, event-continuation) still use fixed exit levels.
- Known wording gap: the "Stop triggered" tape template says "after the scale-out", which is wrong when the chandelier trail fires before any scale-out.

## Follow-ups

- Calibration and a backtest source, so a Market scoring model can replace `NoCalibration`.
- Chandelier versions of the existing strategies.
- Native stop following the trail.
- Tape wording for a trail exit before any scale-out.
- Signal-based exits.
- Parameter tuning, with validation.
