//! Momentum oscillators: RSI, Stochastic, Williams %R, ROC, CCI, MFI, Stochastic RSI, TSI.
//!
//! All arithmetic is `Decimal` with checked operations: an overflow or a zero denominator
//! yields `None`, never a panic. Output is unrounded; present with [`super::round_out`].

use super::{typical_price, Series};
use market::Bar;
use rust_decimal::Decimal;

const HUNDRED: Decimal = Decimal::ONE_HUNDRED;

// ---------------------------------------------------------------------------------------------
// Private helpers
// ---------------------------------------------------------------------------------------------

fn dec_len(n: usize) -> Option<Decimal> {
    u64::try_from(n).ok().map(Decimal::from)
}

/// Arithmetic mean of a slice, `None` when empty or on overflow.
fn mean(vals: &[Decimal]) -> Option<Decimal> {
    if vals.is_empty() {
        return None;
    }
    let mut sum = Decimal::ZERO;
    for v in vals {
        sum = sum.checked_add(*v)?;
    }
    sum.checked_div(dec_len(vals.len())?)
}

/// `100 * a / (a + b)`, `None` when `a + b == 0`.
fn pct_share(a: Decimal, b: Decimal) -> Option<Decimal> {
    let total = a.checked_add(b)?;
    if total.is_zero() {
        return None;
    }
    a.checked_mul(HUNDRED)?.checked_div(total)
}

/// Wilder smoothing step: `(prev * (p - 1) + x) / p`.
fn wilder_step(prev: Decimal, x: Decimal, p: Decimal) -> Option<Decimal> {
    prev.checked_mul(p.checked_sub(Decimal::ONE)?)?
        .checked_add(x)?
        .checked_div(p)
}

/// RSI value from smoothed average gain and loss. Both zero (a flat market) is undefined: `None`.
fn rsi_value(avg_gain: Decimal, avg_loss: Decimal) -> Option<Decimal> {
    // 100 - 100/(1+RS) == 100 * G / (G + L); G > 0, L == 0 gives exactly 100.
    pct_share(avg_gain, avg_loss)
}

/// Highest high and lowest low over `bars`.
fn high_low(bars: &[Bar]) -> Option<(Decimal, Decimal)> {
    let first = bars.first()?;
    let mut hh = first.high;
    let mut ll = first.low;
    for b in bars {
        hh = hh.max(b.high);
        ll = ll.min(b.low);
    }
    Some((hh, ll))
}

/// Simple moving average of an optional series; `None` unless the whole window is defined.
fn sma_opt(series: &[Option<Decimal>], n: usize) -> Series {
    let mut out = vec![None; series.len()];
    if n == 0 {
        return out;
    }
    for i in 0..series.len() {
        if i + 1 < n {
            continue;
        }
        let window = &series[i + 1 - n..=i];
        let vals: Option<Vec<Decimal>> = window.iter().copied().collect();
        out[i] = vals.and_then(|v| mean(&v));
    }
    out
}

/// EMA (alpha = 2/(n+1)) of an optional series with leading `None`s. Seeded with the SMA of the
/// first `n` defined values; a later `None` ends the run (everything after stays `None`).
fn ema_opt(series: &[Option<Decimal>], n: usize) -> Series {
    let len = series.len();
    let mut out = vec![None; len];
    if n == 0 {
        return out;
    }
    let Some(start) = series.iter().position(|v| v.is_some()) else {
        return out;
    };
    if start + n > len {
        return out;
    }
    let seed_vals: Option<Vec<Decimal>> = series[start..start + n].iter().copied().collect();
    let Some(seed) = seed_vals.and_then(|v| mean(&v)) else {
        return out;
    };
    let Some(nd) = dec_len(n) else {
        return out;
    };
    let Some(alpha) = Decimal::TWO.checked_div(nd + Decimal::ONE) else {
        return out;
    };
    let mut prev = seed;
    out[start + n - 1] = Some(seed);
    for i in start + n..len {
        let Some(x) = series[i] else { break };
        let next = x
            .checked_sub(prev)
            .and_then(|d| d.checked_mul(alpha))
            .and_then(|d| d.checked_add(prev));
        match next {
            Some(v) => {
                out[i] = Some(v);
                prev = v;
            }
            None => break,
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// RSI
// ---------------------------------------------------------------------------------------------

/// Relative Strength Index with Wilder smoothing (Wilder, *New Concepts in Technical Trading
/// Systems*, 1978).
///
/// `RSI = 100 * G / (G + L)` (equal to `100 - 100 / (1 + G/L)`), where `G` and `L` are the Wilder
/// averages of up-moves and down-moves: the first average is the simple mean of the first
/// `period` changes, then `avg = (prev * (period - 1) + x) / period`.
/// The first value appears at index `period`. If the average loss is 0 and the average gain is
/// positive the RSI is exactly 100; if both are 0 (flat prices) the RSI is undefined and is `None`.
/// `period == 0` gives all `None`.
pub fn rsi_series(values: &[Decimal], period: usize) -> Series {
    let n = values.len();
    let mut out = vec![None; n];
    if period == 0 || n <= period {
        return out;
    }
    let Some(pd) = dec_len(period) else {
        return out;
    };
    let mut sum_g = Decimal::ZERO;
    let mut sum_l = Decimal::ZERO;
    for i in 1..=period {
        let Some(d) = values[i].checked_sub(values[i - 1]) else {
            return out;
        };
        let added = if d.is_sign_positive() {
            sum_g.checked_add(d).map(|s| (s, sum_l))
        } else {
            sum_l.checked_sub(d).map(|s| (sum_g, s))
        };
        let Some((g, l)) = added else { return out };
        sum_g = g;
        sum_l = l;
    }
    let (Some(mut ag), Some(mut al)) = (sum_g.checked_div(pd), sum_l.checked_div(pd)) else {
        return out;
    };
    out[period] = rsi_value(ag, al);
    for i in period + 1..n {
        let Some(d) = values[i].checked_sub(values[i - 1]) else {
            break;
        };
        let (g, l) = if d.is_sign_positive() {
            (d, Decimal::ZERO)
        } else {
            (Decimal::ZERO, -d)
        };
        let (Some(ng), Some(nl)) = (wilder_step(ag, g, pd), wilder_step(al, l, pd)) else {
            break;
        };
        ag = ng;
        al = nl;
        out[i] = rsi_value(ag, al);
    }
    out
}

/// Latest RSI; see [`rsi_series`]. Conventional period is 14.
pub fn rsi(values: &[Decimal], period: usize) -> Option<Decimal> {
    super::latest(&rsi_series(values, period))
}

// ---------------------------------------------------------------------------------------------
// Stochastic oscillator
// ---------------------------------------------------------------------------------------------

/// Stochastic oscillator output: `k` is the raw %K, `d` its simple moving average.
#[derive(Debug, Clone, PartialEq)]
pub struct Stochastic {
    pub k: Series,
    pub d: Series,
}

/// Raw Stochastic %K (Lane): `100 * (close - LL) / (HH - LL)` over the last `period` bars, where
/// `HH`/`LL` are the highest high and lowest low of the window. `None` during warmup, when
/// `period == 0`, or when the window range is zero (flat).
pub fn stochastic_k_series(bars: &[Bar], period: usize) -> Series {
    let n = bars.len();
    let mut out = vec![None; n];
    if period == 0 {
        return out;
    }
    for i in 0..n {
        if i + 1 < period {
            continue;
        }
        let w = &bars[i + 1 - period..=i];
        out[i] = high_low(w).and_then(|(hh, ll)| {
            let range = hh.checked_sub(ll)?;
            if range.is_zero() {
                return None;
            }
            bars[i]
                .close
                .checked_sub(ll)?
                .checked_mul(HUNDRED)?
                .checked_div(range)
        });
    }
    out
}

/// Stochastic %K(`period`) and %D = SMA(%K, `smooth`). Conventional values are 14 and 3.
/// %D is `None` unless every %K in its window is defined; `smooth == 0` gives all-`None` %D.
pub fn stochastic_series(bars: &[Bar], period: usize, smooth: usize) -> Stochastic {
    let k = stochastic_k_series(bars, period);
    let d = sma_opt(&k, smooth);
    Stochastic { k, d }
}

/// Latest Stochastic %K; see [`stochastic_k_series`].
pub fn stochastic_k(bars: &[Bar], period: usize) -> Option<Decimal> {
    super::latest(&stochastic_k_series(bars, period))
}

/// Latest Stochastic %D; see [`stochastic_series`].
pub fn stochastic_d(bars: &[Bar], period: usize, smooth: usize) -> Option<Decimal> {
    super::latest(&stochastic_series(bars, period, smooth).d)
}

// ---------------------------------------------------------------------------------------------
// Williams %R
// ---------------------------------------------------------------------------------------------

/// Williams %R (Larry Williams, 1973): `-100 * (HH - close) / (HH - LL)` over `period` bars.
/// Range is [-100, 0]. `None` during warmup, `period == 0`, or a zero range.
pub fn williams_r_series(bars: &[Bar], period: usize) -> Series {
    let n = bars.len();
    let mut out = vec![None; n];
    if period == 0 {
        return out;
    }
    for i in 0..n {
        if i + 1 < period {
            continue;
        }
        let w = &bars[i + 1 - period..=i];
        out[i] = high_low(w).and_then(|(hh, ll)| {
            let range = hh.checked_sub(ll)?;
            if range.is_zero() {
                return None;
            }
            hh.checked_sub(bars[i].close)?
                .checked_mul(-HUNDRED)?
                .checked_div(range)
        });
    }
    out
}

/// Latest Williams %R; see [`williams_r_series`]. Conventional period is 14.
pub fn williams_r(bars: &[Bar], period: usize) -> Option<Decimal> {
    super::latest(&williams_r_series(bars, period))
}

// ---------------------------------------------------------------------------------------------
// ROC and momentum
// ---------------------------------------------------------------------------------------------

/// Rate of change as a ratio: `(x[i] - x[i-period]) / x[i-period]` (0.05 means +5%).
/// `None` during warmup, `period == 0`, or when the base value is 0.
pub fn roc_series(values: &[Decimal], period: usize) -> Series {
    let mut out = vec![None; values.len()];
    if period == 0 {
        return out;
    }
    for i in period..values.len() {
        let base = values[i - period];
        out[i] = values[i]
            .checked_sub(base)
            .and_then(|d| d.checked_div(base));
    }
    out
}

/// Latest rate of change ratio; see [`roc_series`].
pub fn roc(values: &[Decimal], period: usize) -> Option<Decimal> {
    super::latest(&roc_series(values, period))
}

/// Momentum (difference): `x[i] - x[i-period]`. `None` during warmup or `period == 0`.
pub fn momentum_series(values: &[Decimal], period: usize) -> Series {
    let mut out = vec![None; values.len()];
    if period == 0 {
        return out;
    }
    for i in period..values.len() {
        out[i] = values[i].checked_sub(values[i - period]);
    }
    out
}

/// Latest momentum difference; see [`momentum_series`].
pub fn momentum(values: &[Decimal], period: usize) -> Option<Decimal> {
    super::latest(&momentum_series(values, period))
}

// ---------------------------------------------------------------------------------------------
// CCI
// ---------------------------------------------------------------------------------------------

/// Commodity Channel Index (Lambert, *Commodities* magazine, 1980):
/// `CCI = (TP - SMA(TP, n)) / (0.015 * MAD)` with `TP = (H + L + C) / 3` and
/// `MAD` the mean absolute deviation of TP from its SMA over the window.
/// `None` during warmup, `period == 0`, or when `MAD == 0` (flat typical price).
pub fn cci_series(bars: &[Bar], period: usize) -> Series {
    let n = bars.len();
    let mut out = vec![None; n];
    if period == 0 {
        return out;
    }
    let tps: Vec<Decimal> = bars.iter().map(typical_price).collect();
    let lambert = Decimal::new(15, 3);
    for i in 0..n {
        if i + 1 < period {
            continue;
        }
        let w = &tps[i + 1 - period..=i];
        out[i] = (|| {
            let sma = mean(w)?;
            let mut dev = Vec::with_capacity(w.len());
            for v in w {
                dev.push(v.checked_sub(sma)?.abs());
            }
            let mad = mean(&dev)?;
            let denom = lambert.checked_mul(mad)?;
            if denom.is_zero() {
                return None;
            }
            tps[i].checked_sub(sma)?.checked_div(denom)
        })();
    }
    out
}

/// Latest CCI; see [`cci_series`]. Conventional period is 20.
pub fn cci(bars: &[Bar], period: usize) -> Option<Decimal> {
    super::latest(&cci_series(bars, period))
}

// ---------------------------------------------------------------------------------------------
// MFI
// ---------------------------------------------------------------------------------------------

/// Money Flow Index (Quong and Soudack, 1989): raw flow `= TP * volume`; a bar's flow is positive
/// when TP rose versus the previous bar, negative when it fell, and ignored when unchanged.
/// `MFI = 100 * P / (P + N)` (equal to `100 - 100 / (1 + P/N)`) over the last `period` flows.
/// First value at index `period`. `N == 0` with `P > 0` is exactly 100; `P == N == 0` is `None`.
pub fn mfi_series(bars: &[Bar], period: usize) -> Series {
    let n = bars.len();
    let mut out = vec![None; n];
    if period == 0 || n <= period {
        return out;
    }
    let tps: Vec<Decimal> = bars.iter().map(typical_price).collect();
    // flows[i] = (positive, negative) for bar i (i >= 1)
    let mut flows: Vec<Option<(Decimal, Decimal)>> = vec![None; n];
    for i in 1..n {
        let raw = tps[i].checked_mul(Decimal::from(bars[i].volume));
        flows[i] = raw.map(|r| {
            if tps[i] > tps[i - 1] {
                (r, Decimal::ZERO)
            } else if tps[i] < tps[i - 1] {
                (Decimal::ZERO, r)
            } else {
                (Decimal::ZERO, Decimal::ZERO)
            }
        });
    }
    for i in period..n {
        out[i] = (|| {
            let mut pos = Decimal::ZERO;
            let mut neg = Decimal::ZERO;
            for f in &flows[i + 1 - period..=i] {
                let (p, q) = (*f)?;
                pos = pos.checked_add(p)?;
                neg = neg.checked_add(q)?;
            }
            pct_share(pos, neg)
        })();
    }
    out
}

/// Latest MFI; see [`mfi_series`]. Conventional period is 14.
pub fn mfi(bars: &[Bar], period: usize) -> Option<Decimal> {
    super::latest(&mfi_series(bars, period))
}

// ---------------------------------------------------------------------------------------------
// Stochastic RSI
// ---------------------------------------------------------------------------------------------

/// Stochastic RSI (Chande and Kroll, 1994): the stochastic formula applied to RSI,
/// `100 * (RSI - min(RSI, s)) / (max(RSI, s) - min(RSI, s))` over `stoch_period` (`s`) RSI values.
/// Scaled to 0..100 (some vendors use 0..1). `None` during warmup, when any RSI in the window is
/// undefined, when either period is 0, or when the RSI range is zero.
pub fn stoch_rsi_series(values: &[Decimal], rsi_period: usize, stoch_period: usize) -> Series {
    let r = rsi_series(values, rsi_period);
    let n = r.len();
    let mut out = vec![None; n];
    if stoch_period == 0 {
        return out;
    }
    for i in 0..n {
        if i + 1 < stoch_period {
            continue;
        }
        let w: Option<Vec<Decimal>> = r[i + 1 - stoch_period..=i].iter().copied().collect();
        out[i] = w.and_then(|w| {
            let hi = w.iter().copied().max()?;
            let lo = w.iter().copied().min()?;
            let range = hi.checked_sub(lo)?;
            if range.is_zero() {
                return None;
            }
            r[i]?
                .checked_sub(lo)?
                .checked_mul(HUNDRED)?
                .checked_div(range)
        });
    }
    out
}

/// Latest Stochastic RSI; see [`stoch_rsi_series`]. Conventional periods are 14 and 14.
pub fn stoch_rsi(values: &[Decimal], rsi_period: usize, stoch_period: usize) -> Option<Decimal> {
    super::latest(&stoch_rsi_series(values, rsi_period, stoch_period))
}

// ---------------------------------------------------------------------------------------------
// TSI
// ---------------------------------------------------------------------------------------------

/// True Strength Index (Blau, *Momentum, Direction, and Divergence*, 1995):
/// `TSI = 100 * EMA(EMA(m, long), short) / EMA(EMA(|m|, long), short)` with `m[i] = x[i] - x[i-1]`.
/// Each EMA uses alpha = 2/(n+1) and is seeded with the SMA of its first `n` inputs. Conventional
/// periods are long 25, short 13. Range is [-100, 100]. `None` during warmup (first value at index
/// `long + short - 1`), when either period is 0, or when the denominator is 0 (flat prices).
pub fn tsi_series(values: &[Decimal], long: usize, short: usize) -> Series {
    let n = values.len();
    let mut out = vec![None; n];
    if long == 0 || short == 0 || n < 2 {
        return out;
    }
    let mut m: Series = vec![None; n];
    for i in 1..n {
        m[i] = values[i].checked_sub(values[i - 1]);
    }
    let abs_m: Series = m.iter().map(|v| v.map(|x| x.abs())).collect();
    let num = ema_opt(&ema_opt(&m, long), short);
    let den = ema_opt(&ema_opt(&abs_m, long), short);
    for i in 0..n {
        out[i] = (|| {
            let d = den[i]?;
            if d.is_zero() {
                return None;
            }
            num[i]?.checked_mul(HUNDRED)?.checked_div(d)
        })();
    }
    out
}

/// Latest TSI; see [`tsi_series`].
pub fn tsi(values: &[Decimal], long: usize, short: usize) -> Option<Decimal> {
    super::latest(&tsi_series(values, long, short))
}

// ---------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};
    use proptest::prelude::*;
    use rust_decimal_macros::dec;

    fn bar(i: u32, h: Decimal, l: Decimal, c: Decimal, vol: i64) -> Bar {
        Bar {
            bar: i,
            start: DateTime::<Utc>::UNIX_EPOCH,
            open: c,
            high: h,
            low: l,
            close: c,
            volume: vol,
        }
    }

    fn close_bars(closes: &[Decimal]) -> Vec<Bar> {
        closes
            .iter()
            .enumerate()
            .map(|(i, c)| bar(i as u32, *c, *c, *c, 100))
            .collect()
    }

    fn near(a: Option<Decimal>, b: Decimal, tol: Decimal) -> bool {
        a.is_some_and(|a| (a - b).abs() <= tol)
    }

    /// StockCharts ChartSchool, "Relative Strength Index (RSI)" worked spreadsheet.
    fn chartschool_closes() -> Vec<Decimal> {
        vec![
            dec!(44.3389),
            dec!(44.0902),
            dec!(44.1497),
            dec!(43.6124),
            dec!(44.3278),
            dec!(44.8264),
            dec!(45.0955),
            dec!(45.4245),
            dec!(45.8433),
            dec!(46.0826),
            dec!(45.8931),
            dec!(46.0328),
            dec!(45.6140),
            dec!(46.2820),
            dec!(46.2820),
            dec!(46.0028),
            dec!(46.0328),
            dec!(46.4116),
        ]
    }

    #[test]
    fn rsi_matches_stockcharts_chartschool() {
        let s = rsi_series(&chartschool_closes(), 14);
        assert!(s[..14].iter().all(|v| v.is_none()));
        // Published: 70.53, 66.32, 66.55, 69.41 (also reproduced with an independent
        // floating-point script: 70.5328, 66.3186, 66.5498, 69.4063).
        let tol = dec!(0.005);
        assert!(near(s[14], dec!(70.53), tol), "{:?}", s[14]);
        assert!(near(s[15], dec!(66.32), tol), "{:?}", s[15]);
        assert!(near(s[16], dec!(66.55), tol), "{:?}", s[16]);
        assert!(near(s[17], dec!(69.41), tol), "{:?}", s[17]);
    }

    #[test]
    fn rsi_edge_cases() {
        let flat = vec![dec!(5); 20];
        assert_eq!(rsi(&flat, 14), None); // 0/0 is undefined, documented as None
        let up: Vec<Decimal> = (1..=20).map(Decimal::from).collect();
        assert_eq!(rsi(&up, 14), Some(dec!(100)));
        let down: Vec<Decimal> = (1..=20).rev().map(Decimal::from).collect();
        assert_eq!(rsi(&down, 14), Some(dec!(0)));
        assert!(rsi_series(&up, 0).iter().all(|v| v.is_none()));
        assert!(rsi_series(&up[..14], 14).iter().all(|v| v.is_none()));
        assert_eq!(rsi_series(&up, 14).len(), 20);
        assert_eq!(rsi(&[], 14), None);
    }

    // The following reference values are self-consistent hand computations (the ChartSchool
    // price tables for these indicators could not be fetched offline).

    fn stoch_bars() -> Vec<Bar> {
        vec![
            bar(0, dec!(10), dec!(5), dec!(8), 1),
            bar(1, dec!(12), dec!(6), dec!(11), 1),
            bar(2, dec!(11), dec!(4), dec!(5), 1),
            bar(3, dec!(13), dec!(7), dec!(12), 1),
        ]
    }

    #[test]
    fn stochastic_hand_computed() {
        // i=2: HH=12 LL=4 C=5 -> 12.5 ; i=3: HH=13 LL=4 C=12 -> 800/9
        let s = stochastic_series(&stoch_bars(), 3, 2);
        assert_eq!(s.k[..2], [None, None]);
        assert_eq!(s.k[2], Some(dec!(12.5)));
        let k3 = dec!(800) / dec!(9);
        assert!(near(s.k[3], k3, dec!(0.0000000001)));
        assert_eq!(s.d[2], None);
        assert!(near(
            s.d[3],
            (dec!(12.5) + k3) / dec!(2),
            dec!(0.0000000001)
        ));
        assert_eq!(stochastic_k(&stoch_bars(), 3), s.k[3]);
        assert_eq!(stochastic_d(&stoch_bars(), 3, 2), s.d[3]);
        assert!(stochastic_series(&stoch_bars(), 0, 2)
            .k
            .iter()
            .all(|v| v.is_none()));
        assert!(stochastic_series(&stoch_bars(), 3, 0)
            .d
            .iter()
            .all(|v| v.is_none()));
    }

    #[test]
    fn stochastic_and_williams_flat_range_is_none() {
        let flat = close_bars(&[dec!(5); 6]);
        assert_eq!(stochastic_k(&flat, 3), None);
        assert_eq!(williams_r(&flat, 3), None);
    }

    #[test]
    fn williams_r_hand_computed() {
        // i=2: -100*(12-5)/8 = -87.5 ; i=3: -100*(13-12)/9
        let w = williams_r_series(&stoch_bars(), 3);
        assert_eq!(w[2], Some(dec!(-87.5)));
        assert!(near(w[3], dec!(-100) / dec!(9), dec!(0.0000000001)));
        // %R = %K - 100
        let k = stochastic_k_series(&stoch_bars(), 3);
        assert!(near(w[3], k[3].unwrap() - dec!(100), dec!(0.0000000001)));
    }

    #[test]
    fn roc_and_momentum() {
        let v = [dec!(10), dec!(12), dec!(9), dec!(0)];
        assert_eq!(
            roc_series(&v, 1),
            vec![None, Some(dec!(0.2)), Some(dec!(-0.25)), Some(dec!(-1))]
        );
        assert_eq!(roc(&v, 2), Some(dec!(-1) * dec!(0) + dec!(-12) / dec!(12)));
        assert_eq!(
            momentum_series(&v, 1),
            vec![None, Some(dec!(2)), Some(dec!(-3)), Some(dec!(-9))]
        );
        assert_eq!(momentum(&v, 3), Some(dec!(-10)));
        // zero base
        assert_eq!(roc(&[dec!(0), dec!(1)], 1), None);
        assert!(roc_series(&v, 0).iter().all(|x| x.is_none()));
        assert!(momentum_series(&v, 0).iter().all(|x| x.is_none()));
        assert_eq!(roc(&v, 4), None);
    }

    #[test]
    fn cci_hand_computed() {
        // TP = 10, 12, 14 ; SMA 12 ; MAD = 4/3 ; CCI = 2 / (0.015 * 4/3) = 100
        let b = close_bars(&[dec!(10), dec!(12), dec!(14)]);
        assert!(near(cci(&b, 3), dec!(100), dec!(0.000000001)));
        assert_eq!(cci_series(&b, 3)[..2], [None, None]);
        assert_eq!(cci(&close_bars(&[dec!(7); 5]), 3), None); // MAD = 0
        assert!(cci_series(&b, 0).iter().all(|v| v.is_none()));
    }

    #[test]
    fn mfi_hand_computed() {
        // TP = close (h=l=c). Flows: i1 up 11*200=2200 ; i2 down 10*300=3000 ; i3 up 12*400=4800
        let closes = [dec!(10), dec!(11), dec!(10), dec!(12)];
        let vols = [100, 200, 300, 400];
        let b: Vec<Bar> = closes
            .iter()
            .zip(vols)
            .enumerate()
            .map(|(i, (c, v))| bar(i as u32, *c, *c, *c, v))
            .collect();
        let s = mfi_series(&b, 2);
        assert_eq!(s[..2], [None, None]);
        assert!(near(
            s[2],
            dec!(2200) * dec!(100) / dec!(5200),
            dec!(0.000000001)
        ));
        assert!(near(
            s[3],
            dec!(4800) * dec!(100) / dec!(7800),
            dec!(0.000000001)
        ));
        // all-up flows -> 100
        let up = close_bars(&[dec!(1), dec!(2), dec!(3), dec!(4)]);
        assert_eq!(mfi(&up, 3), Some(dec!(100)));
        // no movement -> undefined
        assert_eq!(mfi(&close_bars(&[dec!(5); 5]), 3), None);
        assert!(mfi_series(&up, 0).iter().all(|v| v.is_none()));
    }

    #[test]
    fn stoch_rsi_consistent_with_rsi() {
        let c = chartschool_closes();
        let r = rsi_series(&c, 5);
        let s = stoch_rsi_series(&c, 5, 4);
        // First RSI at index 5, first full window at index 8.
        assert!(s[..8].iter().all(|v| v.is_none()));
        let w: Vec<Decimal> = r[5..=8].iter().map(|v| v.unwrap()).collect();
        let hi = *w.iter().max().unwrap();
        let lo = *w.iter().min().unwrap();
        let expect = (r[8].unwrap() - lo) * dec!(100) / (hi - lo);
        assert!(near(s[8], expect, dec!(0.000000001)));
        assert!(stoch_rsi_series(&c, 0, 4).iter().all(|v| v.is_none()));
        assert!(stoch_rsi_series(&c, 5, 0).iter().all(|v| v.is_none()));
    }

    #[test]
    fn tsi_extremes() {
        let up: Vec<Decimal> = (1..=40).map(Decimal::from).collect();
        let s = tsi_series(&up, 5, 3);
        // first value at index long + short - 1 = 7
        assert!(s[..7].iter().all(|v| v.is_none()));
        assert_eq!(s[7], Some(dec!(100)));
        assert_eq!(tsi(&up, 5, 3), Some(dec!(100)));
        let down: Vec<Decimal> = (1..=40).rev().map(Decimal::from).collect();
        assert_eq!(tsi(&down, 5, 3), Some(dec!(-100)));
        assert_eq!(tsi(&vec![dec!(3); 40], 5, 3), None);
        assert_eq!(tsi(&up, 0, 3), None);
        assert_eq!(tsi(&up, 5, 0), None);
        assert_eq!(tsi(&up[..5], 5, 3), None);
    }

    #[test]
    fn tsi_hand_computed_small() {
        // closes 10,12,11,13 -> m = 2,-1,2 ; long=2, short=1 (EMA1 of m, then EMA with n=1 = identity)
        // EMA(2) seed idx2 = (2 + -1)/2 = 0.5 ; idx3 = 0.5 + (2-0.5)*2/3 = 1.5
        // |m| = 2,1,2 ; seed = 1.5 ; idx3 = 1.5 + (2-1.5)*2/3 = 11/6
        let v = [dec!(10), dec!(12), dec!(11), dec!(13)];
        let s = tsi_series(&v, 2, 1);
        assert!(near(
            s[2],
            dec!(0.5) * dec!(100) / dec!(1.5),
            dec!(0.000000001)
        ));
        assert!(near(
            s[3],
            dec!(1.5) * dec!(100) / (dec!(11) / dec!(6)),
            dec!(0.000000001)
        ));
    }

    fn price_vec() -> impl Strategy<Value = Vec<Decimal>> {
        prop::collection::vec(1i64..100_000, 30..80)
            .prop_map(|v| v.into_iter().map(|x| Decimal::new(x, 2)).collect())
    }

    fn bars_from(prices: &[Decimal], spread: &[i64]) -> Vec<Bar> {
        prices
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let s = Decimal::new(spread[i % spread.len()], 2);
                bar(
                    i as u32,
                    *c + s,
                    *c - s / dec!(2),
                    *c,
                    100 + (i as i64 % 7) * 10,
                )
            })
            .collect()
    }

    fn all_in(s: &Series, lo: Decimal, hi: Decimal) -> bool {
        s.iter().flatten().all(|v| *v >= lo && *v <= hi)
    }

    fn series_near(a: &Series, b: &Series, tol: Decimal) -> bool {
        a.len() == b.len()
            && a.iter().zip(b).all(|(x, y)| match (x, y) {
                (Some(x), Some(y)) => (*x - *y).abs() <= tol,
                (None, None) => true,
                _ => false,
            })
    }

    proptest! {
        #[test]
        fn bounded_oscillators(prices in price_vec(), spread in prop::collection::vec(0i64..500, 1..5)) {
            let bars = bars_from(&prices, &spread);
            prop_assert!(all_in(&rsi_series(&prices, 14), dec!(0), dec!(100)));
            let st = stochastic_series(&bars, 14, 3);
            prop_assert!(all_in(&st.k, dec!(0), dec!(100)));
            prop_assert!(all_in(&st.d, dec!(0), dec!(100)));
            prop_assert!(all_in(&mfi_series(&bars, 14), dec!(0), dec!(100)));
            prop_assert!(all_in(&stoch_rsi_series(&prices, 14, 14), dec!(0), dec!(100)));
            prop_assert!(all_in(&williams_r_series(&bars, 14), dec!(-100), dec!(0)));
            prop_assert!(all_in(&tsi_series(&prices, 10, 5), dec!(-100), dec!(100)));
        }

        #[test]
        fn scale_invariance(prices in price_vec(), spread in prop::collection::vec(0i64..500, 1..5), k in 2i64..50) {
            let kd = Decimal::from(k);
            let scaled: Vec<Decimal> = prices.iter().map(|p| *p * kd).collect();
            let bars = bars_from(&prices, &spread);
            let sbars: Vec<Bar> = bars.iter().map(|b| Bar {
                open: b.open * kd, high: b.high * kd, low: b.low * kd, close: b.close * kd, ..b.clone()
            }).collect();
            let tol = dec!(0.0000000001);
            prop_assert!(series_near(&rsi_series(&prices, 14), &rsi_series(&scaled, 14), tol));
            prop_assert!(series_near(&stochastic_series(&bars, 14, 3).k, &stochastic_series(&sbars, 14, 3).k, tol));
            prop_assert!(series_near(&stochastic_series(&bars, 14, 3).d, &stochastic_series(&sbars, 14, 3).d, tol));
            prop_assert!(series_near(&williams_r_series(&bars, 14), &williams_r_series(&sbars, 14), tol));
            prop_assert!(series_near(&cci_series(&bars, 20), &cci_series(&sbars, 20), dec!(0.000000001)));
            prop_assert!(series_near(&roc_series(&prices, 10), &roc_series(&scaled, 10), tol));
        }

        #[test]
        fn strictly_rising_rsi_is_100(start in 1i64..1000, steps in prop::collection::vec(1i64..500, 15..40)) {
            let mut v = Vec::new();
            let mut x = Decimal::new(start, 2);
            v.push(x);
            for s in steps { x += Decimal::new(s, 2); v.push(x); }
            let r = rsi_series(&v, 14);
            prop_assert!(r[14..].iter().all(|r| *r == Some(dec!(100))));
        }
    }
}
