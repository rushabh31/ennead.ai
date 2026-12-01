//! Trend indicators: moving averages, MACD, ADX/DI, Aroon and linear regression.
//!
//! Every `*_series` function returns one element per input value (see [`Series`]); the plain
//! function returns the latest value. All arithmetic is `Decimal` with checked operations, a zero
//! period or a zero denominator yields `None`, and nothing here panics on data.
//!
//! Smoothing note: EMA and Wilder smoothing share one core ([`smooth_opt`]): seed with the simple
//! average of the first `period` defined values, then `s = s_prev + alpha * (x - s_prev)`. EMA uses
//! `alpha = 2 / (period + 1)`; Wilder uses `alpha = 1 / period`, which is algebraically identical to
//! Wilder's `(s_prev * (period - 1) + x) / period`. If a `None` appears after seeding, the smoother
//! resets and re-seeds from the next `period` consecutive defined values.

use super::{latest, true_range, Series};
use market::Bar;
use rust_decimal::Decimal;

/// MACD fast EMA period (Appel).
pub const MACD_FAST: usize = 12;
/// MACD slow EMA period (Appel).
pub const MACD_SLOW: usize = 26;
/// MACD signal EMA period (Appel).
pub const MACD_SIGNAL: usize = 9;
/// Wilder's default ADX / DI period.
pub const ADX_PERIOD: usize = 14;
/// Default Aroon look-back.
pub const AROON_PERIOD: usize = 25;

fn to_opt(values: &[Decimal]) -> Series {
    values.iter().map(|v| Some(*v)).collect()
}

fn mean(window: &[Decimal]) -> Option<Decimal> {
    let mut sum = Decimal::ZERO;
    for v in window {
        sum = sum.checked_add(*v)?;
    }
    sum.checked_div(Decimal::from(window.len()))
}

/// Shared recursive smoother: SMA seed over `period` consecutive defined values, then
/// `s = s_prev + alpha * (x - s_prev)`. Resets on `None` input.
fn smooth_opt(values: &[Option<Decimal>], period: usize, alpha: Decimal) -> Series {
    let mut out: Series = vec![None; values.len()];
    if period == 0 {
        return out;
    }
    let mut prev: Option<Decimal> = None;
    let mut run_len = 0usize;
    let mut run_sum = Decimal::ZERO;
    for (i, v) in values.iter().enumerate() {
        match (*v, prev) {
            (None, _) => {
                prev = None;
                run_len = 0;
                run_sum = Decimal::ZERO;
            }
            (Some(x), Some(p)) => {
                let next = x
                    .checked_sub(p)
                    .and_then(|d| d.checked_mul(alpha))
                    .and_then(|d| p.checked_add(d));
                if let Some(slot) = out.get_mut(i) {
                    *slot = next;
                }
                prev = next;
            }
            (Some(x), None) => match run_sum.checked_add(x) {
                Some(s) => {
                    run_sum = s;
                    run_len += 1;
                    if run_len == period {
                        let seed = s.checked_div(Decimal::from(period));
                        if let Some(slot) = out.get_mut(i) {
                            *slot = seed;
                        }
                        prev = seed;
                        run_len = 0;
                        run_sum = Decimal::ZERO;
                    }
                }
                None => {
                    run_len = 0;
                    run_sum = Decimal::ZERO;
                }
            },
        }
    }
    out
}

fn ema_opt(values: &[Option<Decimal>], period: usize) -> Series {
    let alpha = period
        .checked_add(1)
        .and_then(|d| Decimal::from(2).checked_div(Decimal::from(d)));
    match (period, alpha) {
        (p, Some(a)) if p > 0 => smooth_opt(values, p, a),
        _ => vec![None; values.len()],
    }
}

fn wilder_opt(values: &[Option<Decimal>], period: usize) -> Series {
    match Decimal::ONE.checked_div(Decimal::from(period)) {
        Some(a) if period > 0 => smooth_opt(values, period, a),
        _ => vec![None; values.len()],
    }
}

/// Simple moving average series: `SMA_t = (x_t + ... + x_{t-n+1}) / n`.
/// Source: StockCharts ChartSchool, "Moving Averages - Simple and Exponential".
pub fn sma_series(values: &[Decimal], period: usize) -> Series {
    let mut out: Series = vec![None; values.len()];
    if period == 0 {
        return out;
    }
    for (i, slot) in out.iter_mut().enumerate() {
        if i + 1 >= period {
            *slot = values.get(i + 1 - period..=i).and_then(mean);
        }
    }
    out
}

/// Latest simple moving average: `SMA = sum(x over last n) / n`.
/// Source: StockCharts ChartSchool, "Moving Averages - Simple and Exponential".
pub fn sma(values: &[Decimal], period: usize) -> Option<Decimal> {
    latest(&sma_series(values, period))
}

/// Exponential moving average series, seeded with the SMA of the first `period` values:
/// `EMA_t = EMA_{t-1} + alpha * (x_t - EMA_{t-1})`, `alpha = 2 / (period + 1)`.
/// Source: StockCharts ChartSchool, "Moving Averages - Simple and Exponential".
pub fn ema_series(values: &[Decimal], period: usize) -> Series {
    ema_opt(&to_opt(values), period)
}

/// Latest EMA: `EMA = EMA_prev + 2 / (n + 1) * (x - EMA_prev)`, seeded by the SMA of `n` values.
/// Source: StockCharts ChartSchool, "Moving Averages - Simple and Exponential".
pub fn ema(values: &[Decimal], period: usize) -> Option<Decimal> {
    latest(&ema_series(values, period))
}

/// Weighted moving average series with linear weights 1..n (newest has weight n):
/// `WMA_t = sum(i * x_{t-n+i}, i = 1..n) / (n (n + 1) / 2)`.
/// Source: StockCharts ChartSchool, "Moving Averages"; Hull (2005).
pub fn wma_series(values: &[Decimal], period: usize) -> Series {
    let mut out: Series = vec![None; values.len()];
    if period == 0 {
        return out;
    }
    let denom = period
        .checked_add(1)
        .and_then(|p1| period.checked_mul(p1))
        .map(|v| v / 2)
        .map(Decimal::from);
    for (i, slot) in out.iter_mut().enumerate() {
        if i + 1 < period {
            continue;
        }
        *slot = values
            .get(i + 1 - period..=i)
            .and_then(|w| wma_window(w, denom?));
    }
    out
}

fn wma_window(window: &[Decimal], denom: Decimal) -> Option<Decimal> {
    let mut sum = Decimal::ZERO;
    for (k, v) in window.iter().enumerate() {
        let weight = Decimal::from(k + 1);
        sum = sum.checked_add(v.checked_mul(weight)?)?;
    }
    sum.checked_div(denom)
}

/// Latest WMA: `sum(i * x_i) / (n (n + 1) / 2)` with the newest value weighted `n`.
/// Source: StockCharts ChartSchool, "Moving Averages"; Hull (2005).
pub fn wma(values: &[Decimal], period: usize) -> Option<Decimal> {
    latest(&wma_series(values, period))
}

/// Double EMA series (Mulloy 1994): `DEMA = 2 * EMA(x) - EMA(EMA(x))`.
/// Source: Patrick Mulloy, "Smoothing Data with Faster Moving Averages", TASC Jan 1994.
pub fn dema_series(values: &[Decimal], period: usize) -> Series {
    let e1 = ema_series(values, period);
    let e2 = ema_opt(&e1, period);
    e1.iter()
        .zip(e2.iter())
        .map(|(a, b)| {
            a.as_ref()?
                .checked_mul(Decimal::from(2))?
                .checked_sub((*b)?)
        })
        .collect()
}

/// Latest DEMA: `2 * EMA - EMA(EMA)`.
/// Source: Patrick Mulloy, TASC Jan 1994.
pub fn dema(values: &[Decimal], period: usize) -> Option<Decimal> {
    latest(&dema_series(values, period))
}

/// Triple EMA series (Mulloy 1994): `TEMA = 3 * E1 - 3 * E2 + E3` where `E2 = EMA(E1)`, `E3 = EMA(E2)`.
/// Source: Patrick Mulloy, "Smoothing Data with Less Lag", TASC Feb 1994.
pub fn tema_series(values: &[Decimal], period: usize) -> Series {
    let e1 = ema_series(values, period);
    let e2 = ema_opt(&e1, period);
    let e3 = ema_opt(&e2, period);
    let three = Decimal::from(3);
    e1.iter()
        .zip(e2.iter())
        .zip(e3.iter())
        .map(|((a, b), c)| {
            let a3 = a.as_ref()?.checked_mul(three)?;
            let b3 = b.as_ref()?.checked_mul(three)?;
            a3.checked_sub(b3)?.checked_add((*c)?)
        })
        .collect()
}

/// Latest TEMA: `3 * E1 - 3 * E2 + E3`.
/// Source: Patrick Mulloy, TASC Feb 1994.
pub fn tema(values: &[Decimal], period: usize) -> Option<Decimal> {
    latest(&tema_series(values, period))
}

/// The three MACD series, aligned with the input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacdSeries {
    /// `EMA(fast) - EMA(slow)`.
    pub macd: Series,
    /// `EMA(macd, signal)`.
    pub signal: Series,
    /// `macd - signal`.
    pub histogram: Series,
}

/// One fully defined MACD observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MacdPoint {
    pub macd: Decimal,
    pub signal: Decimal,
    pub histogram: Decimal,
}

/// MACD (Appel): `macd = EMA(fast) - EMA(slow)`, `signal = EMA(macd, signal_period)`,
/// `histogram = macd - signal`. Standard parameters are 12/26/9 ([`MACD_FAST`] etc.).
/// Source: StockCharts ChartSchool, "MACD"; Gerald Appel.
pub fn macd_series(
    values: &[Decimal],
    fast: usize,
    slow: usize,
    signal_period: usize,
) -> MacdSeries {
    let ef = ema_series(values, fast);
    let es = ema_series(values, slow);
    let macd: Series = ef
        .iter()
        .zip(es.iter())
        .map(|(f, s)| f.as_ref()?.checked_sub((*s)?))
        .collect();
    let signal = ema_opt(&macd, signal_period);
    let histogram: Series = macd
        .iter()
        .zip(signal.iter())
        .map(|(m, s)| m.as_ref()?.checked_sub((*s)?))
        .collect();
    MacdSeries {
        macd,
        signal,
        histogram,
    }
}

/// Latest MACD point, `None` until the signal line is defined.
/// Formula: `macd = EMA(fast) - EMA(slow)`; `signal = EMA(macd)`; `histogram = macd - signal`.
/// Source: StockCharts ChartSchool, "MACD"; Gerald Appel.
pub fn macd(
    values: &[Decimal],
    fast: usize,
    slow: usize,
    signal_period: usize,
) -> Option<MacdPoint> {
    let s = macd_series(values, fast, slow, signal_period);
    Some(MacdPoint {
        macd: latest(&s.macd)?,
        signal: latest(&s.signal)?,
        histogram: latest(&s.histogram)?,
    })
}

/// Wilder smoothing (RMA) series: seed with the mean of the first `period` values, then
/// `W_t = (W_{t-1} * (period - 1) + x_t) / period`.
/// (Wilder's tables carry the running sum, `S_t = S_{t-1} - S_{t-1}/n + x_t`; that is `n` times this
/// average, and every ratio built from it is identical.)
/// Source: J. Welles Wilder, "New Concepts in Technical Trading Systems" (1978).
pub fn wilder_smooth(values: &[Decimal], period: usize) -> Series {
    wilder_opt(&to_opt(values), period)
}

/// ADX with its directional indicators, aligned with the input bars.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdxSeries {
    pub adx: Series,
    pub plus_di: Series,
    pub minus_di: Series,
}

/// One fully defined ADX observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdxPoint {
    pub adx: Decimal,
    pub plus_di: Decimal,
    pub minus_di: Decimal,
}

/// Raw `(+DM, -DM, TR)` for bar `cur` after bar `prev`.
fn directional(prev: &Bar, cur: &Bar) -> Option<(Decimal, Decimal, Decimal)> {
    let up = cur.high.checked_sub(prev.high)?;
    let down = prev.low.checked_sub(cur.low)?;
    let plus = if up > down && up > Decimal::ZERO {
        up
    } else {
        Decimal::ZERO
    };
    let minus = if down > up && down > Decimal::ZERO {
        down
    } else {
        Decimal::ZERO
    };
    Some((plus, minus, true_range(Some(prev.close), cur)))
}

fn di(smoothed_dm: Option<Decimal>, smoothed_tr: Option<Decimal>) -> Option<Decimal> {
    smoothed_dm?
        .checked_mul(Decimal::ONE_HUNDRED)?
        .checked_div(smoothed_tr?)
}

/// ADX, +DI and -DI (Wilder 1978). With `+DM = up` if `up > down && up > 0` (`up = H - H_prev`,
/// `down = L_prev - L`), `-DM` symmetrically, and Wilder-smoothed `TR`, `+DM`, `-DM`:
/// `+DI = 100 * sm(+DM) / sm(TR)`, `-DI = 100 * sm(-DM) / sm(TR)`,
/// `DX = 100 * |+DI - -DI| / (+DI + -DI)` (0 when both DIs are 0), `ADX = Wilder-smooth(DX)`.
/// DI is `None` while `sm(TR)` is zero. First DI is at index `period`, first ADX at `2 * period - 1`.
/// Source: Wilder (1978) ch. 5; StockCharts ChartSchool, "Average Directional Index (ADX)".
pub fn adx_series(bars: &[Bar], period: usize) -> AdxSeries {
    let n = bars.len();
    let mut tr: Series = vec![None; n];
    let mut pdm: Series = vec![None; n];
    let mut mdm: Series = vec![None; n];
    for (k, w) in bars.windows(2).enumerate() {
        let i = k + 1;
        if let [p, c] = w {
            if let Some((a, b, t)) = directional(p, c) {
                tr[i] = Some(t);
                pdm[i] = Some(a);
                mdm[i] = Some(b);
            }
        }
    }
    let s_tr = wilder_opt(&tr, period);
    let s_p = wilder_opt(&pdm, period);
    let s_m = wilder_opt(&mdm, period);
    let plus_di: Series = s_p
        .iter()
        .zip(s_tr.iter())
        .map(|(d, t)| di(*d, *t))
        .collect();
    let minus_di: Series = s_m
        .iter()
        .zip(s_tr.iter())
        .map(|(d, t)| di(*d, *t))
        .collect();
    let dx: Series = plus_di
        .iter()
        .zip(minus_di.iter())
        .map(|(p, m)| {
            let (p, m) = ((*p)?, (*m)?);
            let sum = p.checked_add(m)?;
            if sum.is_zero() {
                return Some(Decimal::ZERO);
            }
            p.checked_sub(m)?
                .abs()
                .checked_mul(Decimal::ONE_HUNDRED)?
                .checked_div(sum)
        })
        .collect();
    AdxSeries {
        adx: wilder_opt(&dx, period),
        plus_di,
        minus_di,
    }
}

/// Latest ADX / +DI / -DI, `None` until ADX is defined. See [`adx_series`].
/// Source: Wilder (1978) ch. 5; StockCharts ChartSchool, "Average Directional Index (ADX)".
pub fn adx(bars: &[Bar], period: usize) -> Option<AdxPoint> {
    let s = adx_series(bars, period);
    Some(AdxPoint {
        adx: latest(&s.adx)?,
        plus_di: latest(&s.plus_di)?,
        minus_di: latest(&s.minus_di)?,
    })
}

/// Aroon up, down and oscillator, aligned with the input bars.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AroonSeries {
    pub up: Series,
    pub down: Series,
    pub oscillator: Series,
}

/// One Aroon observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AroonPoint {
    pub up: Decimal,
    pub down: Decimal,
    pub oscillator: Decimal,
}

/// Aroon (Chande 1995) over the last `period + 1` bars: `up = 100 * (period - bars_since_high) / period`,
/// `down = 100 * (period - bars_since_low) / period`, `oscillator = up - down`. Ties pick the most
/// recent extreme. First value at index `period`.
/// Source: StockCharts ChartSchool, "Aroon Indicator"; Tushar Chande.
pub fn aroon_series(bars: &[Bar], period: usize) -> AroonSeries {
    let n = bars.len();
    let mut up: Series = vec![None; n];
    let mut down: Series = vec![None; n];
    let mut oscillator: Series = vec![None; n];
    if period == 0 {
        return AroonSeries {
            up,
            down,
            oscillator,
        };
    }
    let p = Decimal::from(period);
    let Some(width) = period.checked_add(1) else {
        return AroonSeries {
            up,
            down,
            oscillator,
        };
    };
    for (k, w) in bars.windows(width).enumerate() {
        let i = k + period;
        let (mut hi_at, mut lo_at) = (0usize, 0usize);
        let (mut hi, mut lo) = match w.first() {
            Some(b) => (b.high, b.low),
            None => continue,
        };
        for (j, b) in w.iter().enumerate() {
            if b.high >= hi {
                hi = b.high;
                hi_at = j;
            }
            if b.low <= lo {
                lo = b.low;
                lo_at = j;
            }
        }
        let u = Decimal::from(hi_at)
            .checked_mul(Decimal::ONE_HUNDRED)
            .and_then(|v| v.checked_div(p));
        let d = Decimal::from(lo_at)
            .checked_mul(Decimal::ONE_HUNDRED)
            .and_then(|v| v.checked_div(p));
        up[i] = u;
        down[i] = d;
        oscillator[i] = u.zip(d).and_then(|(a, b)| a.checked_sub(b));
    }
    AroonSeries {
        up,
        down,
        oscillator,
    }
}

/// Latest Aroon point. See [`aroon_series`].
/// Formula: `up = 100 * (n - bars_since_high) / n`, `down` likewise for the low, `osc = up - down`.
/// Source: StockCharts ChartSchool, "Aroon Indicator"; Tushar Chande.
pub fn aroon(bars: &[Bar], period: usize) -> Option<AroonPoint> {
    let s = aroon_series(bars, period);
    Some(AroonPoint {
        up: latest(&s.up)?,
        down: latest(&s.down)?,
        oscillator: latest(&s.oscillator)?,
    })
}

/// Least-squares fit of `y` on `x = 0..n-1`: `(slope, r_squared)`.
fn linreg_window(w: &[Decimal]) -> Option<(Decimal, Option<Decimal>)> {
    let n = Decimal::from(w.len());
    let (mut sx, mut sy, mut sxy, mut sxx, mut syy) = (
        Decimal::ZERO,
        Decimal::ZERO,
        Decimal::ZERO,
        Decimal::ZERO,
        Decimal::ZERO,
    );
    for (i, y) in w.iter().enumerate() {
        let x = Decimal::from(i);
        sx = sx.checked_add(x)?;
        sy = sy.checked_add(*y)?;
        sxy = sxy.checked_add(x.checked_mul(*y)?)?;
        sxx = sxx.checked_add(x.checked_mul(x)?)?;
        syy = syy.checked_add(y.checked_mul(*y)?)?;
    }
    let num = n.checked_mul(sxy)?.checked_sub(sx.checked_mul(sy)?)?;
    let dx = n.checked_mul(sxx)?.checked_sub(sx.checked_mul(sx)?)?;
    let dy = n.checked_mul(syy)?.checked_sub(sy.checked_mul(sy)?)?;
    let slope = num.checked_div(dx)?;
    let r2 = dx
        .checked_mul(dy)
        .and_then(|d| num.checked_mul(num)?.checked_div(d))
        .map(|r| r.clamp(Decimal::ZERO, Decimal::ONE));
    Some((slope, r2))
}

fn linreg_series(values: &[Decimal], period: usize, pick_r2: bool) -> Series {
    let mut out: Series = vec![None; values.len()];
    if period == 0 {
        return out;
    }
    for (i, slot) in out.iter_mut().enumerate() {
        if i + 1 >= period {
            *slot = values
                .get(i + 1 - period..=i)
                .and_then(linreg_window)
                .and_then(|(s, r)| if pick_r2 { r } else { Some(s) });
        }
    }
    out
}

/// Least-squares slope series of the last `period` values against `x = 0..period-1`:
/// `slope = (n * sum(xy) - sum(x) * sum(y)) / (n * sum(x^2) - sum(x)^2)`. `None` for `period < 2`.
/// Source: ordinary least squares; StockCharts ChartSchool, "Linear Regression Slope".
pub fn linreg_slope_series(values: &[Decimal], period: usize) -> Series {
    linreg_series(values, period, false)
}

/// Latest linear-regression slope. See [`linreg_slope_series`].
/// Formula: `(n * sum(xy) - sum(x) * sum(y)) / (n * sum(x^2) - sum(x)^2)`.
/// Source: ordinary least squares; StockCharts ChartSchool, "Linear Regression Slope".
pub fn linreg_slope(values: &[Decimal], period: usize) -> Option<Decimal> {
    latest(&linreg_slope_series(values, period))
}

/// Coefficient of determination series of the same fit:
/// `R^2 = (n * sum(xy) - sum(x) * sum(y))^2 / ((n * sum(x^2) - sum(x)^2) * (n * sum(y^2) - sum(y)^2))`.
/// `None` when the window is flat (zero variance). Result lies in `[0, 1]`.
/// Source: ordinary least squares; StockCharts ChartSchool, "R-Squared".
pub fn linreg_r2_series(values: &[Decimal], period: usize) -> Series {
    linreg_series(values, period, true)
}

/// Latest linear-regression R squared. See [`linreg_r2_series`].
/// Formula: squared Pearson correlation of `y` with `x = 0..n-1`.
/// Source: ordinary least squares; StockCharts ChartSchool, "R-Squared".
pub fn linreg_r2(values: &[Decimal], period: usize) -> Option<Decimal> {
    latest(&linreg_r2_series(values, period))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ta::round_out;
    use chrono::{DateTime, Utc};
    use proptest::prelude::*;
    use rust_decimal_macros::dec;

    fn close_to(a: Option<Decimal>, b: Decimal, tol: Decimal) -> bool {
        a.is_some_and(|a| (a - b).abs() <= tol)
    }

    fn bar(i: u32, high: Decimal, low: Decimal, close: Decimal) -> Bar {
        Bar {
            bar: i,
            start: DateTime::<Utc>::default(),
            open: close,
            high,
            low,
            close,
            volume: 1,
        }
    }

    /// Deterministic OHLC series used for the ADX and Aroon cross-checks. The expected values were
    /// computed independently (Python `decimal`, Wilder's running-sum form) and pasted here: a
    /// self-consistent reference, not a published table.
    fn synthetic_bars(n: u32) -> Vec<Bar> {
        (0..n)
            .map(|i| {
                let low = Decimal::from(100 + (i * 5 % 7) + i);
                let high = low + Decimal::from(2 + (i * 3 % 4));
                let close = low + Decimal::from(1 + i % 2);
                bar(i, high, low, close)
            })
            .collect()
    }

    // StockCharts ChartSchool "Moving Averages - Simple and Exponential" sample closes.
    fn sc_closes() -> Vec<Decimal> {
        [
            "22.27", "22.19", "22.08", "22.17", "22.18", "22.13", "22.23", "22.43", "22.24",
            "22.29", "22.15", "22.39", "22.38", "22.61", "23.36", "24.05", "23.75", "23.83",
            "23.95", "23.63", "23.82", "23.87", "23.65", "23.19", "23.10", "23.33", "22.68",
            "23.10", "22.40", "22.17",
        ]
        .iter()
        .map(|s| s.parse().unwrap_or_default())
        .collect()
    }

    #[test]
    fn sma_hand_checked() {
        let v = [dec!(1), dec!(2), dec!(3), dec!(4), dec!(5)];
        assert_eq!(
            sma_series(&v, 3),
            vec![None, None, Some(dec!(2)), Some(dec!(3)), Some(dec!(4))]
        );
        assert_eq!(sma(&v, 3), Some(dec!(4)));
        assert_eq!(sma(&v, 6), None);
        assert_eq!(sma(&v, 0), None);
    }

    #[test]
    fn sma_stockcharts_first_values() {
        let s = sma_series(&sc_closes(), 10);
        assert_eq!(s.iter().take(9).filter(|x| x.is_some()).count(), 0);
        assert_eq!(s[9].map(|v| round_out(v, 2)), Some(dec!(22.22)));
        assert_eq!(s[10].map(|v| round_out(v, 2)), Some(dec!(22.21)));
        assert_eq!(s[11].map(|v| round_out(v, 2)), Some(dec!(22.23)));
    }

    #[test]
    fn ema_stockcharts_10_day() {
        let expected = [
            dec!(22.22),
            dec!(22.21),
            dec!(22.24),
            dec!(22.27),
            dec!(22.33),
            dec!(22.52),
            dec!(22.80),
            dec!(22.97),
            dec!(23.13),
            dec!(23.28),
            dec!(23.34),
            dec!(23.43),
            dec!(23.51),
            dec!(23.53),
            dec!(23.47),
            dec!(23.40),
            dec!(23.39),
            dec!(23.26),
            dec!(23.23),
            dec!(23.08),
            dec!(22.92),
        ];
        let s = ema_series(&sc_closes(), 10);
        for (k, want) in expected.iter().enumerate() {
            assert_eq!(s[9 + k].map(|v| round_out(v, 2)), Some(*want), "k={k}");
        }
        assert!(s[..9].iter().all(Option::is_none));
    }

    #[test]
    fn ema_period_edge_cases() {
        let v = [dec!(1), dec!(2), dec!(3)];
        assert_eq!(ema(&v, 0), None);
        assert_eq!(ema(&v, 4), None);
        assert_eq!(
            ema_series(&v, 1),
            vec![Some(dec!(1)), Some(dec!(2)), Some(dec!(3))]
        );
        assert_eq!(ema_series(&[], 3), Vec::<Option<Decimal>>::new());
    }

    #[test]
    fn wma_hand_checked() {
        // WMA(3) of [1,2,3,4]: (1*1+2*2+3*3)/6 = 14/6, (2+6+12)/6 = 20/6
        let v = [dec!(1), dec!(2), dec!(3), dec!(4)];
        let s = wma_series(&v, 3);
        assert_eq!(s[1], None);
        assert!(close_to(s[2], dec!(14) / dec!(6), dec!(0.0000000001)));
        assert!(close_to(s[3], dec!(20) / dec!(6), dec!(0.0000000001)));
        assert_eq!(wma(&v, 0), None);
    }

    #[test]
    fn dema_tema_hand_checked() {
        // Constant series: every EMA layer equals the constant, so DEMA = TEMA = c.
        let v = vec![dec!(7); 12];
        assert_eq!(dema(&v, 3), Some(dec!(7)));
        assert_eq!(tema(&v, 3), Some(dec!(7)));
        // Linear ramp 1..: EMA lags by a constant, DEMA removes the first-order lag exactly.
        let ramp: Vec<Decimal> = (1..=20).map(Decimal::from).collect();
        assert!(close_to(dema(&ramp, 3), dec!(20), dec!(0.0000001)));
        assert!(close_to(tema(&ramp, 3), dec!(20), dec!(0.0000001)));
        // Warmup: DEMA first defined at 2n-2, TEMA at 3n-3 (0-based).
        let d = dema_series(&ramp, 3);
        assert!(d[3].is_none() && d[4].is_some());
        let t = tema_series(&ramp, 3);
        assert!(t[5].is_none() && t[6].is_some());
    }

    #[test]
    fn macd_hand_checked() {
        // fast 3, slow 5, signal 3 on 1..12,10,8,9; independent Python decimal computation.
        let mut v: Vec<Decimal> = (1..=12).map(Decimal::from).collect();
        v.extend([dec!(10), dec!(8), dec!(9)]);
        let p = macd(&v, 3, 5, 3);
        let tol = dec!(0.000000000000001);
        let p = p.unwrap_or(MacdPoint {
            macd: dec!(99),
            signal: dec!(99),
            histogram: dec!(99),
        });
        assert!((p.macd - dec!(-0.0972222222222222222)).abs() < tol);
        assert!((p.signal - dec!(0.1180555555555555556)).abs() < tol);
        assert!((p.histogram - dec!(-0.2152777777777777778)).abs() < tol);
        let s = macd_series(&v, 3, 5, 3);
        assert!(s.macd[3].is_none() && s.macd[4].is_some());
        assert!(s.signal[5].is_none() && s.signal[6].is_some());
    }

    #[test]
    fn macd_default_warmup() {
        let v: Vec<Decimal> = (1..=40).map(Decimal::from).collect();
        let s = macd_series(&v, MACD_FAST, MACD_SLOW, MACD_SIGNAL);
        assert!(s.macd[24].is_none() && s.macd[25].is_some());
        assert!(s.signal[32].is_none() && s.signal[33].is_some());
        assert_eq!(macd(&v[..33], MACD_FAST, MACD_SLOW, MACD_SIGNAL), None);
    }

    #[test]
    fn wilder_smooth_hand_checked() {
        // period 2: seed (1+3)/2 = 2, next (2*1 + 5)/2 = 3.5
        let s = wilder_smooth(&[dec!(1), dec!(3), dec!(5)], 2);
        assert_eq!(s, vec![None, Some(dec!(2)), Some(dec!(3.5))]);
        assert_eq!(wilder_smooth(&[dec!(1)], 0), vec![None]);
    }

    #[test]
    fn adx_matches_independent_reference() {
        let bars = synthetic_bars(30);
        let s = adx_series(&bars, 5);
        let tol = dec!(0.0000000001);
        assert!(close_to(s.plus_di[5], dec!(57.142857142857142857), tol));
        assert!(close_to(s.minus_di[5], dec!(7.142857142857142857), tol));
        assert!(s.plus_di[4].is_none());
        assert!(s.adx[8].is_none());
        assert!(close_to(s.adx[9], dec!(67.829201045465739696), tol));
        let last = adx(&bars, 5).unwrap_or(AdxPoint {
            adx: dec!(-1),
            plus_di: dec!(-1),
            minus_di: dec!(-1),
        });
        assert!((last.plus_di - dec!(54.365419427187964654)).abs() < tol);
        assert!((last.minus_di - dec!(10.526904485858964878)).abs() < tol);
        assert!((last.adx - dec!(56.510652442304330913)).abs() < tol);
    }

    #[test]
    fn adx_degenerate_inputs() {
        let bars = synthetic_bars(10);
        assert_eq!(adx(&bars, 0), None);
        assert_eq!(adx(&bars[..5], 14), None);
        let flat: Vec<Bar> = (0..40)
            .map(|i| bar(i, dec!(10), dec!(10), dec!(10)))
            .collect();
        assert_eq!(adx(&flat, 14), None);
    }

    #[test]
    fn aroon_hand_checked() {
        // highs [1,5,3,2,2,1]: high at offset 1 -> up 20; lows [0,4,2,1,1,0]: latest tie at 5 -> down 100.
        let hs = [1, 5, 3, 2, 2, 1];
        let ls = [0, 4, 2, 1, 1, 0];
        let bars: Vec<Bar> = (0..6)
            .map(|i| {
                bar(
                    i as u32,
                    Decimal::from(hs[i]),
                    Decimal::from(ls[i]),
                    Decimal::from(ls[i]),
                )
            })
            .collect();
        let p = aroon(&bars, 5);
        assert_eq!(
            p,
            Some(AroonPoint {
                up: dec!(20),
                down: dec!(100),
                oscillator: dec!(-80)
            })
        );
        assert_eq!(aroon(&bars, 6), None);
        assert_eq!(aroon(&bars, 0), None);
    }

    #[test]
    fn aroon_matches_independent_reference() {
        let bars = synthetic_bars(30);
        let s = aroon_series(&bars, 5);
        assert_eq!(s.up[29], Some(dec!(100)));
        assert_eq!(s.down[29], Some(dec!(0)));
        assert_eq!(s.up[12], Some(dec!(80)));
        assert_eq!(s.oscillator[12], Some(dec!(80)));
        assert!(s.up[4].is_none());
    }

    #[test]
    fn linreg_hand_checked() {
        // y = 2x + 1 exactly: slope 2, R2 1.
        let v: Vec<Decimal> = (0..6).map(|x| Decimal::from(2 * x + 1)).collect();
        assert_eq!(linreg_slope(&v, 6), Some(dec!(2)));
        assert_eq!(linreg_r2(&v, 6), Some(dec!(1)));
        // independent Python: y = [3,5,4,8,9,12]
        let y: Vec<Decimal> = [3, 5, 4, 8, 9, 12]
            .iter()
            .map(|n| Decimal::from(*n))
            .collect();
        let tol = dec!(0.000000000000001);
        assert!(close_to(
            linreg_slope(&y, 6),
            dec!(1.742857142857142857),
            tol
        ));
        assert!(close_to(linreg_r2(&y, 6), dec!(0.903520841764467827), tol));
        // flat window: slope 0, R2 undefined
        let flat = vec![dec!(5); 6];
        assert_eq!(linreg_slope(&flat, 6), Some(dec!(0)));
        assert_eq!(linreg_r2(&flat, 6), None);
        assert_eq!(linreg_slope(&y, 1), None);
        assert_eq!(linreg_slope(&y, 0), None);
    }

    fn price_vec() -> impl Strategy<Value = Vec<Decimal>> {
        proptest::collection::vec((100i64..100_000).prop_map(|n| Decimal::new(n, 2)), 1..80)
    }

    fn bar_vec() -> impl Strategy<Value = Vec<Bar>> {
        proptest::collection::vec((1_000i64..100_000, 0i64..5_000, 0i64..=100), 1..80).prop_map(
            |rows| {
                rows.iter()
                    .enumerate()
                    .map(|(i, (low, range, frac))| {
                        let lo = Decimal::new(*low, 2);
                        let hi = Decimal::new(low + range, 2);
                        let cl = Decimal::new(low + range * frac / 100, 2);
                        bar(i as u32, hi, lo, cl)
                    })
                    .collect()
            },
        )
    }

    fn scale_bars(bars: &[Bar], k: Decimal) -> Vec<Bar> {
        bars.iter()
            .map(|b| bar(b.bar, b.high * k, b.low * k, b.close * k))
            .collect()
    }

    proptest! {
        #[test]
        fn prop_sma_within_window_range(v in price_vec(), p in 1usize..20) {
            let s = sma_series(&v, p);
            for (i, x) in s.iter().enumerate() {
                if let Some(x) = x {
                    let w = &v[i + 1 - p..=i];
                    let lo = w.iter().min().copied().unwrap_or_default();
                    let hi = w.iter().max().copied().unwrap_or_default();
                    prop_assert!(*x >= lo - dec!(0.0000000000001) && *x <= hi + dec!(0.0000000000001));
                }
            }
        }

        #[test]
        fn prop_ema_of_constant(c in 100i64..100_000, n in 1usize..60, p in 1usize..20) {
            let cv = Decimal::new(c, 2);
            let v = vec![cv; n];
            for x in ema_series(&v, p).into_iter().flatten() {
                prop_assert!((x - cv).abs() < dec!(0.000000000001));
            }
        }

        #[test]
        fn prop_adx_di_bounded(bars in bar_vec(), p in 1usize..10) {
            let s = adx_series(&bars, p);
            for x in s.adx.iter().chain(&s.plus_di).chain(&s.minus_di).flatten() {
                prop_assert!(*x >= Decimal::ZERO && *x <= dec!(100.0000000001));
            }
        }

        #[test]
        fn prop_aroon_bounded(bars in bar_vec(), p in 1usize..30) {
            let s = aroon_series(&bars, p);
            for x in s.up.iter().chain(&s.down).flatten() {
                prop_assert!(*x >= Decimal::ZERO && *x <= dec!(100));
            }
            for x in s.oscillator.iter().flatten() {
                prop_assert!(*x >= dec!(-100) && *x <= dec!(100));
            }
        }

        #[test]
        fn prop_scaling(v in price_vec(), k in 2i64..9) {
            let k = Decimal::from(k);
            let scaled: Vec<Decimal> = v.iter().map(|x| *x * k).collect();
            let tol = dec!(0.000000000001) * k;
            let (a, b) = (sma_series(&v, 5), sma_series(&scaled, 5));
            for (x, y) in a.iter().zip(&b) {
                prop_assert_eq!(x.is_some(), y.is_some());
                if let (Some(x), Some(y)) = (x, y) { prop_assert!((*x * k - *y).abs() <= tol); }
            }
            let (a, b) = (ema_series(&v, 5), ema_series(&scaled, 5));
            for (x, y) in a.iter().zip(&b) {
                if let (Some(x), Some(y)) = (x, y) { prop_assert!((*x * k - *y).abs() <= tol); }
            }
            let (a, b) = (macd_series(&v, 3, 6, 4), macd_series(&scaled, 3, 6, 4));
            for (x, y) in a.macd.iter().zip(&b.macd).chain(a.signal.iter().zip(&b.signal)) {
                if let (Some(x), Some(y)) = (x, y) { prop_assert!((*x * k - *y).abs() <= tol); }
            }
        }

        #[test]
        fn prop_scaling_adx_aroon_invariant(bars in bar_vec(), k in 2i64..9) {
            let scaled = scale_bars(&bars, Decimal::from(k));
            let (a, b) = (adx_series(&bars, 4), adx_series(&scaled, 4));
            for (x, y) in a.adx.iter().zip(&b.adx).chain(a.plus_di.iter().zip(&b.plus_di)) {
                if let (Some(x), Some(y)) = (x, y) { prop_assert!((*x - *y).abs() < dec!(0.000000001)); }
            }
            prop_assert_eq!(aroon_series(&bars, 6), aroon_series(&scaled, 6));
        }

        #[test]
        fn prop_linreg_r2_in_unit_interval(v in price_vec(), p in 2usize..15) {
            for x in linreg_r2_series(&v, p).into_iter().flatten() {
                prop_assert!(x >= Decimal::ZERO && x <= Decimal::ONE);
            }
        }
    }
}
