//! Volatility indicators: ATR/NATR, Bollinger Bands, Keltner Channels, Donchian Channels,
//! close-to-close historical volatility, the range-based estimators (Parkinson, Garman-Klass,
//! Rogers-Satchell, Yang-Zhang) and the Bollinger-inside-Keltner squeeze flag.
//!
//! Conventions (see [`super`]): `Decimal` only, one output element per input bar, `None` during
//! warmup / on bad input, period `0` gives all `None`, checked arithmetic, no panics.
//! Everything here is private to this file: the SMA / EMA / stdev helpers do not depend on
//! `ta::trend` or `stats`.
//!
//! Volatility estimators are reported **per bar, not annualised**. Use [`annualize`] to scale.
//! `ln` and `sqrt` come from `rust_decimal`'s series approximations (about 1e-19 relative or
//! better), so estimators agree with exact maths only to that precision.

// Windowed loops index several parallel series by bar number; iterators would obscure that.
#![allow(clippy::needless_range_loop)]

use super::{latest, true_range, Series};
use market::Bar;
use rust_decimal::{Decimal, MathematicalOps};

/// ln 2 to 28 decimal places.
fn ln2() -> Decimal {
    Decimal::from_i128_with_scale(6_931_471_805_599_453_094_172_321_215, 28)
}

// ---------------------------------------------------------------------------------------------
// Private helpers
// ---------------------------------------------------------------------------------------------

fn sum(w: &[Decimal]) -> Option<Decimal> {
    w.iter()
        .try_fold(Decimal::ZERO, |acc, v| acc.checked_add(*v))
}

fn mean(w: &[Decimal]) -> Option<Decimal> {
    if w.is_empty() {
        return None;
    }
    sum(w)?.checked_div(Decimal::from(w.len()))
}

/// Sum of squared deviations from the mean.
fn sum_sq_dev(w: &[Decimal]) -> Option<Decimal> {
    let m = mean(w)?;
    w.iter().try_fold(Decimal::ZERO, |acc, v| {
        let d = v.checked_sub(m)?;
        acc.checked_add(d.checked_mul(d)?)
    })
}

/// Population variance (divide by n).
fn pop_var(w: &[Decimal]) -> Option<Decimal> {
    sum_sq_dev(w)?.checked_div(Decimal::from(w.len()))
}

/// Sample variance (divide by n - 1); needs at least two values.
fn sample_var(w: &[Decimal]) -> Option<Decimal> {
    if w.len() < 2 {
        return None;
    }
    sum_sq_dev(w)?.checked_div(Decimal::from(w.len() - 1))
}

/// Square root, `None` for negative input.
fn sqrt_nonneg(v: Decimal) -> Option<Decimal> {
    if v.is_sign_negative() && !v.is_zero() {
        return None;
    }
    v.sqrt()
}

/// ln(a / b), `None` unless both are strictly positive.
fn ln_ratio(a: Decimal, b: Decimal) -> Option<Decimal> {
    if a <= Decimal::ZERO || b <= Decimal::ZERO {
        return None;
    }
    a.checked_div(b)?.checked_ln()
}

/// EMA with alpha = 2 / (period + 1), seeded with the SMA of the first `period` values.
fn ema_series(values: &[Decimal], period: usize) -> Series {
    let mut out: Series = vec![None; values.len()];
    if period == 0 || values.len() < period {
        return out;
    }
    out[period - 1] = mean(&values[..period]);
    let alpha = Decimal::TWO.checked_div(Decimal::from(period + 1));
    for i in period..values.len() {
        out[i] = (|| {
            let prev = out[i - 1]?;
            let step = alpha?.checked_mul(values[i].checked_sub(prev)?)?;
            prev.checked_add(step)
        })();
    }
    out
}

/// Windowed mean of per-bar terms; a window with any `None` term is `None`.
fn windowed_mean(terms: &[Option<Decimal>], period: usize) -> Series {
    let mut out: Series = vec![None; terms.len()];
    if period == 0 || terms.len() < period {
        return out;
    }
    for i in (period - 1)..terms.len() {
        out[i] = window_values(terms, i + 1 - period, i).and_then(|w| mean(&w));
    }
    out
}

/// Values `terms[from..=to]`, `None` if any is missing.
fn window_values(terms: &[Option<Decimal>], from: usize, to: usize) -> Option<Vec<Decimal>> {
    terms.get(from..=to)?.iter().copied().collect()
}

fn vol_from_variance(var: Series) -> Series {
    var.into_iter().map(|v| v.and_then(sqrt_nonneg)).collect()
}

// ---------------------------------------------------------------------------------------------
// ATR / NATR
// ---------------------------------------------------------------------------------------------

/// Average True Range, Wilder smoothing (Wilder, *New Concepts in Technical Trading Systems*, 1978).
///
/// `TR_0 = high - low`, `TR_i = max(h-l, |h-prevC|, |l-prevC|)`. The first ATR (index
/// `period - 1`) is the simple mean of the first `period` TRs; afterwards
/// `ATR_i = (ATR_{i-1} * (period - 1) + TR_i) / period`.
pub fn atr_series(bars: &[Bar], period: usize) -> Series {
    let mut out: Series = vec![None; bars.len()];
    if period == 0 || bars.len() < period {
        return out;
    }
    let mut prev_close = None;
    let mut trs = Vec::with_capacity(bars.len());
    for b in bars {
        trs.push(true_range(prev_close, b));
        prev_close = Some(b.close);
    }
    out[period - 1] = mean(&trs[..period]);
    let p = Decimal::from(period);
    let pm1 = Decimal::from(period - 1);
    for i in period..bars.len() {
        out[i] = (|| {
            let prev = out[i - 1]?;
            prev.checked_mul(pm1)?.checked_add(trs[i])?.checked_div(p)
        })();
    }
    out
}

/// Latest ATR (see [`atr_series`]); the conventional period is 14.
pub fn atr(bars: &[Bar], period: usize) -> Option<Decimal> {
    latest(&atr_series(bars, period))
}

/// Normalised ATR as a ratio: `ATR_i / close_i` (multiply by 100 for percent). `None` when the
/// close is zero.
pub fn natr_series(bars: &[Bar], period: usize) -> Series {
    atr_series(bars, period)
        .into_iter()
        .zip(bars)
        .map(|(a, b)| a.and_then(|a| a.checked_div(b.close)))
        .collect()
}

/// Latest NATR (see [`natr_series`]).
pub fn natr(bars: &[Bar], period: usize) -> Option<Decimal> {
    latest(&natr_series(bars, period))
}

// ---------------------------------------------------------------------------------------------
// Bands: Bollinger, Keltner, Donchian
// ---------------------------------------------------------------------------------------------

/// Three aligned band series, one element per input bar.
#[derive(Debug, Clone, PartialEq)]
pub struct Bands {
    pub lower: Series,
    pub middle: Series,
    pub upper: Series,
}

impl Bands {
    fn empty(n: usize) -> Self {
        Bands {
            lower: vec![None; n],
            middle: vec![None; n],
            upper: vec![None; n],
        }
    }

    /// `(lower, middle, upper)` of the last bar, if all three are defined.
    pub fn latest(&self) -> Option<(Decimal, Decimal, Decimal)> {
        Some((
            latest(&self.lower)?,
            latest(&self.middle)?,
            latest(&self.upper)?,
        ))
    }

    /// %B = (price - lower) / (upper - lower). 0 at the lower band, 1 at the upper band;
    /// `None` when the bands have collapsed (zero width).
    pub fn percent_b_series(&self, prices: &[Decimal]) -> Series {
        (0..self.middle.len())
            .map(|i| {
                let (lo, up) = (*self.lower.get(i)?.as_ref()?, *self.upper.get(i)?.as_ref()?);
                let p = *prices.get(i)?;
                p.checked_sub(lo)?.checked_div(up.checked_sub(lo)?)
            })
            .collect()
    }

    /// Bandwidth = (upper - lower) / middle, a ratio (multiply by 100 for percent).
    /// `None` when the middle band is zero.
    pub fn bandwidth_series(&self) -> Series {
        (0..self.middle.len())
            .map(|i| {
                let (lo, mid, up) = (
                    *self.lower.get(i)?.as_ref()?,
                    *self.middle.get(i)?.as_ref()?,
                    *self.upper.get(i)?.as_ref()?,
                );
                up.checked_sub(lo)?.checked_div(mid)
            })
            .collect()
    }
}

/// Bollinger Bands (Bollinger, *Bollinger on Bollinger Bands*, 2001).
///
/// `middle = SMA(period)`, `upper/lower = middle +/- k * sigma`, where sigma is the
/// **population** standard deviation (divide by `period`, not `period - 1`), Bollinger's own
/// convention. Conventional parameters: `period = 20`, `k = 2`.
pub fn bollinger_series(prices: &[Decimal], period: usize, k: Decimal) -> Bands {
    let mut out = Bands::empty(prices.len());
    if period == 0 || prices.len() < period {
        return out;
    }
    for i in (period - 1)..prices.len() {
        let w = &prices[i + 1 - period..=i];
        let band = (|| {
            let m = mean(w)?;
            let off = k.checked_mul(sqrt_nonneg(pop_var(w)?)?)?;
            Some((m.checked_sub(off)?, m, m.checked_add(off)?))
        })();
        if let Some((lo, mid, up)) = band {
            out.lower[i] = Some(lo);
            out.middle[i] = Some(mid);
            out.upper[i] = Some(up);
        }
    }
    out
}

/// Latest Bollinger %B: `(price - lower) / (upper - lower)` (Bollinger, 2001).
pub fn percent_b(prices: &[Decimal], period: usize, k: Decimal) -> Option<Decimal> {
    latest(&bollinger_series(prices, period, k).percent_b_series(prices))
}

/// Latest Bollinger bandwidth: `(upper - lower) / middle` (Bollinger, 2001).
pub fn bandwidth(prices: &[Decimal], period: usize, k: Decimal) -> Option<Decimal> {
    latest(&bollinger_series(prices, period, k).bandwidth_series())
}

/// Keltner Channels (Keltner, 1960; ATR version by Linda Bradford Raschke, 1990s).
///
/// `middle = EMA(close, ema_period)` (seeded with an SMA), `upper/lower = middle +/- mult *
/// ATR(atr_period)` with Wilder ATR. Defined once both the EMA and the ATR are. Conventional
/// parameters: `ema_period = 20`, `atr_period = 10`, `mult = 2`.
pub fn keltner_series(bars: &[Bar], ema_period: usize, atr_period: usize, mult: Decimal) -> Bands {
    let mut out = Bands::empty(bars.len());
    let closes: Vec<Decimal> = bars.iter().map(|b| b.close).collect();
    let mid = ema_series(&closes, ema_period);
    let atrs = atr_series(bars, atr_period);
    for i in 0..bars.len() {
        let band = (|| {
            let (m, a) = (mid[i]?, atrs[i]?);
            let off = mult.checked_mul(a)?;
            Some((m.checked_sub(off)?, m, m.checked_add(off)?))
        })();
        if let Some((lo, m, up)) = band {
            out.lower[i] = Some(lo);
            out.middle[i] = Some(m);
            out.upper[i] = Some(up);
        }
    }
    out
}

/// Donchian Channels (Richard Donchian, 1950s): `upper` = highest high and `lower` = lowest low
/// over the last `period` bars including the current one; `middle` = their average.
/// Conventional period: 20.
pub fn donchian_series(bars: &[Bar], period: usize) -> Bands {
    let mut out = Bands::empty(bars.len());
    if period == 0 || bars.len() < period {
        return out;
    }
    for i in (period - 1)..bars.len() {
        let w = &bars[i + 1 - period..=i];
        let hi = w.iter().map(|b| b.high).max();
        let lo = w.iter().map(|b| b.low).min();
        if let (Some(hi), Some(lo)) = (hi, lo) {
            out.upper[i] = Some(hi);
            out.lower[i] = Some(lo);
            out.middle[i] = hi.checked_add(lo).and_then(|s| s.checked_div(Decimal::TWO));
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Close-to-close historical volatility
// ---------------------------------------------------------------------------------------------

/// Log returns `ln(p_i / p_{i-1})`; element 0 and any element touching a price <= 0 is `None`.
pub fn log_returns_series(prices: &[Decimal]) -> Series {
    let mut out: Series = vec![None; prices.len()];
    for i in 1..prices.len() {
        out[i] = ln_ratio(prices[i], prices[i - 1]);
    }
    out
}

/// Close-to-close historical volatility: the **sample** standard deviation (divide by `n - 1`)
/// of the last `period` log returns, per bar, not annualised. Needs `period >= 2` and
/// `period + 1` prices; any price <= 0 in the window gives `None`. Conventional period: 20.
/// See [`annualize`].
pub fn close_to_close_vol_series(prices: &[Decimal], period: usize) -> Series {
    let mut out: Series = vec![None; prices.len()];
    if period < 2 || prices.len() <= period {
        return out;
    }
    let rets = log_returns_series(prices);
    for i in period..prices.len() {
        out[i] = window_values(&rets, i + 1 - period, i)
            .and_then(|w| sample_var(&w))
            .and_then(sqrt_nonneg);
    }
    out
}

/// Latest close-to-close volatility (see [`close_to_close_vol_series`]).
pub fn close_to_close_vol(prices: &[Decimal], period: usize) -> Option<Decimal> {
    latest(&close_to_close_vol_series(prices, period))
}

/// Annualise a per-bar volatility: `vol * sqrt(periods_per_year)` (square-root-of-time rule,
/// e.g. 252 for daily bars, 252 * 390 for one-minute US equity bars). `None` for 0 periods.
pub fn annualize(vol: Decimal, periods_per_year: u32) -> Option<Decimal> {
    if periods_per_year == 0 {
        return None;
    }
    vol.checked_mul(Decimal::from(periods_per_year).sqrt()?)
}

// ---------------------------------------------------------------------------------------------
// Range-based estimators. Each `*_variance_series` returns the per-bar variance (window mean,
// not annualised); each `*_series` returns its square root, the per-bar volatility. `None`
// where any price in the window is <= 0 or the window is incomplete.
// ---------------------------------------------------------------------------------------------

fn parkinson_term(b: &Bar) -> Option<Decimal> {
    let hl = ln_ratio(b.high, b.low)?;
    hl.checked_mul(hl)
}

fn garman_klass_term(b: &Bar) -> Option<Decimal> {
    let hl = ln_ratio(b.high, b.low)?;
    let co = ln_ratio(b.close, b.open)?;
    let two_ln2_m1 = ln2().checked_mul(Decimal::TWO)?.checked_sub(Decimal::ONE)?;
    hl.checked_mul(hl)?
        .checked_div(Decimal::TWO)?
        .checked_sub(two_ln2_m1.checked_mul(co.checked_mul(co)?)?)
}

fn rogers_satchell_term(b: &Bar) -> Option<Decimal> {
    let hc = ln_ratio(b.high, b.close)?;
    let ho = ln_ratio(b.high, b.open)?;
    let lc = ln_ratio(b.low, b.close)?;
    let lo = ln_ratio(b.low, b.open)?;
    hc.checked_mul(ho)?.checked_add(lc.checked_mul(lo)?)
}

/// Parkinson (1980) per-bar variance: `1 / (4 n ln 2) * sum ln(H/L)^2` over the last `n = period`
/// bars. Parkinson, "The Extreme Value Method for Estimating the Variance of the Rate of Return",
/// *Journal of Business* 53(1).
pub fn parkinson_variance_series(bars: &[Bar], period: usize) -> Series {
    let terms: Vec<_> = bars.iter().map(parkinson_term).collect();
    let denom = ln2().checked_mul(Decimal::from(4));
    windowed_mean(&terms, period)
        .into_iter()
        .map(|m| m?.checked_div(denom?))
        .collect()
}

/// Parkinson (1980) per-bar volatility, the square root of [`parkinson_variance_series`].
pub fn parkinson_series(bars: &[Bar], period: usize) -> Series {
    vol_from_variance(parkinson_variance_series(bars, period))
}

/// Latest Parkinson volatility.
pub fn parkinson(bars: &[Bar], period: usize) -> Option<Decimal> {
    latest(&parkinson_series(bars, period))
}

/// Garman-Klass (1980) per-bar variance: `1/n * sum [ 0.5 ln(H/L)^2 - (2 ln 2 - 1) ln(C/O)^2 ]`.
/// Garman and Klass, "On the Estimation of Security Price Volatilities from Historical Data",
/// *Journal of Business* 53(1). Can be negative only for inconsistent bars (open or close
/// outside high/low); [`garman_klass_series`] then gives `None`.
pub fn garman_klass_variance_series(bars: &[Bar], period: usize) -> Series {
    let terms: Vec<_> = bars.iter().map(garman_klass_term).collect();
    windowed_mean(&terms, period)
}

/// Garman-Klass (1980) per-bar volatility, the square root of [`garman_klass_variance_series`].
pub fn garman_klass_series(bars: &[Bar], period: usize) -> Series {
    vol_from_variance(garman_klass_variance_series(bars, period))
}

/// Latest Garman-Klass volatility.
pub fn garman_klass(bars: &[Bar], period: usize) -> Option<Decimal> {
    latest(&garman_klass_series(bars, period))
}

/// Rogers-Satchell (1991) per-bar variance: `1/n * sum [ ln(H/C) ln(H/O) + ln(L/C) ln(L/O) ]`,
/// unbiased under non-zero drift. Rogers and Satchell, "Estimating Variance From High, Low and
/// Closing Prices", *Annals of Applied Probability* 1(4).
pub fn rogers_satchell_variance_series(bars: &[Bar], period: usize) -> Series {
    let terms: Vec<_> = bars.iter().map(rogers_satchell_term).collect();
    windowed_mean(&terms, period)
}

/// Rogers-Satchell (1991) per-bar volatility, the square root of
/// [`rogers_satchell_variance_series`].
pub fn rogers_satchell_series(bars: &[Bar], period: usize) -> Series {
    vol_from_variance(rogers_satchell_variance_series(bars, period))
}

/// Latest Rogers-Satchell volatility.
pub fn rogers_satchell(bars: &[Bar], period: usize) -> Option<Decimal> {
    latest(&rogers_satchell_series(bars, period))
}

/// Yang-Zhang (2000) per-bar variance over `n = period` bars (needs `period >= 2` and the
/// previous close, so the first value is at index `period`):
/// `sigma_o^2 + k sigma_c^2 + (1 - k) sigma_RS^2`, where `sigma_o^2` is the sample variance of
/// the overnight returns `ln(O_i / C_{i-1})`, `sigma_c^2` the sample variance of the open-to-close
/// returns `ln(C_i / O_i)`, `sigma_RS^2` the Rogers-Satchell variance, and
/// `k = 0.34 / (1.34 + (n + 1) / (n - 1))`. Yang and Zhang, "Drift-Independent Volatility
/// Estimation Based on High, Low, Open, and Close Prices", *Journal of Business* 73(3).
pub fn yang_zhang_variance_series(bars: &[Bar], period: usize) -> Series {
    let n = bars.len();
    let mut out: Series = vec![None; n];
    if period < 2 || n <= period {
        return out;
    }
    let mut overnight: Series = vec![None; n];
    for i in 1..n {
        overnight[i] = ln_ratio(bars[i].open, bars[i - 1].close);
    }
    let open_close: Series = bars.iter().map(|b| ln_ratio(b.close, b.open)).collect();
    let rs: Series = bars.iter().map(rogers_satchell_term).collect();
    let nn = Decimal::from(period);
    let k = (|| {
        let ratio = (nn.checked_add(Decimal::ONE)?).checked_div(nn.checked_sub(Decimal::ONE)?)?;
        Decimal::new(34, 2).checked_div(Decimal::new(134, 2).checked_add(ratio)?)
    })();
    for i in period..n {
        let from = i + 1 - period;
        out[i] = (|| {
            let k = k?;
            let s_o = sample_var(&window_values(&overnight, from, i)?)?;
            let s_c = sample_var(&window_values(&open_close, from, i)?)?;
            let s_rs = mean(&window_values(&rs, from, i)?)?;
            s_o.checked_add(k.checked_mul(s_c)?)?
                .checked_add(Decimal::ONE.checked_sub(k)?.checked_mul(s_rs)?)
        })();
    }
    out
}

/// Yang-Zhang (2000) per-bar volatility, the square root of [`yang_zhang_variance_series`].
pub fn yang_zhang_series(bars: &[Bar], period: usize) -> Series {
    vol_from_variance(yang_zhang_variance_series(bars, period))
}

/// Latest Yang-Zhang volatility.
pub fn yang_zhang(bars: &[Bar], period: usize) -> Option<Decimal> {
    latest(&yang_zhang_series(bars, period))
}

// ---------------------------------------------------------------------------------------------
// Squeeze
// ---------------------------------------------------------------------------------------------

/// TTM-style squeeze (Carter, *Mastering the Trade*, 2005): `Some(true)` when the Bollinger
/// Bands lie strictly inside the Keltner Channels (`bb.upper < kc.upper && bb.lower > kc.lower`),
/// i.e. volatility is compressed; `Some(false)` when they do not; `None` while either is in
/// warmup. Conventional parameters: Bollinger (20, 2) and Keltner (20, 10, 2) (Carter uses a
/// Keltner multiple of 1.5).
pub fn squeeze_series(
    bars: &[Bar],
    bb_period: usize,
    bb_k: Decimal,
    kc_ema_period: usize,
    kc_atr_period: usize,
    kc_mult: Decimal,
) -> Vec<Option<bool>> {
    let closes: Vec<Decimal> = bars.iter().map(|b| b.close).collect();
    let bb = bollinger_series(&closes, bb_period, bb_k);
    let kc = keltner_series(bars, kc_ema_period, kc_atr_period, kc_mult);
    (0..bars.len())
        .map(|i| {
            let (bl, bu) = (bb.lower[i]?, bb.upper[i]?);
            let (kl, ku) = (kc.lower[i]?, kc.upper[i]?);
            Some(bu < ku && bl > kl)
        })
        .collect()
}

/// Latest squeeze flag (see [`squeeze_series`]).
pub fn squeeze(
    bars: &[Bar],
    bb_period: usize,
    bb_k: Decimal,
    kc_ema_period: usize,
    kc_atr_period: usize,
    kc_mult: Decimal,
) -> Option<bool> {
    squeeze_series(bars, bb_period, bb_k, kc_ema_period, kc_atr_period, kc_mult)
        .last()
        .copied()
        .flatten()
}

// ---------------------------------------------------------------------------------------------
// Tests. Reference values: hand-computed small cases (derivations in the comments) and the
// classic textbook sample [2,4,4,4,5,5,7,9] (mean 5, population stdev exactly 2). No external
// spreadsheet values (StockCharts ChartSchool) were available offline, so none are quoted.
// ---------------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};
    use proptest::prelude::*;
    use rust_decimal_macros::dec;

    fn bar(o: Decimal, h: Decimal, l: Decimal, c: Decimal) -> Bar {
        Bar {
            bar: 0,
            start: DateTime::<Utc>::default(),
            open: o,
            high: h,
            low: l,
            close: c,
            volume: 1,
        }
    }

    fn hlc(h: Decimal, l: Decimal, c: Decimal) -> Bar {
        bar(c, h, l, c)
    }

    fn near(actual: Option<Decimal>, expected: Decimal, tol: Decimal) {
        let a = actual.expect("value is defined");
        assert!((a - expected).abs() <= tol, "{a} != {expected} (tol {tol})");
    }

    const TOL: Decimal = dec!(0.000000000001);

    // ---- ATR ----------------------------------------------------------------------------

    // Hand-computed: (h,l,c) = (10,8,9),(11,9,10),(12,9,11),(13,10,12).
    // TR = 2, 2, 3, 3. ATR(3) at index 2 = 7/3; index 3 = (7/3*2 + 3)/3 = 23/9.
    fn atr_bars() -> Vec<Bar> {
        vec![
            hlc(dec!(10), dec!(8), dec!(9)),
            hlc(dec!(11), dec!(9), dec!(10)),
            hlc(dec!(12), dec!(9), dec!(11)),
            hlc(dec!(13), dec!(10), dec!(12)),
        ]
    }

    #[test]
    fn atr_wilder_hand_computed() {
        let s = atr_series(&atr_bars(), 3);
        assert_eq!(s[0], None);
        assert_eq!(s[1], None);
        near(s[2], dec!(7) / dec!(3), TOL);
        near(s[3], dec!(23) / dec!(9), TOL);
        near(atr(&atr_bars(), 3), dec!(23) / dec!(9), TOL);
    }

    #[test]
    fn natr_is_atr_over_close() {
        near(natr(&atr_bars(), 3), dec!(23) / dec!(9) / dec!(12), TOL);
        let zero_close = vec![hlc(dec!(1), dec!(0), dec!(0)); 3];
        assert_eq!(natr(&zero_close, 2), None);
    }

    #[test]
    fn period_zero_and_short_input_are_none() {
        let bars = atr_bars();
        let px = [dec!(1), dec!(2), dec!(3)];
        assert!(atr_series(&bars, 0).iter().all(Option::is_none));
        assert!(atr_series(&bars, 9).iter().all(Option::is_none));
        assert!(natr_series(&bars, 0).iter().all(Option::is_none));
        let b = bollinger_series(&px, 0, dec!(2));
        assert!(b
            .lower
            .iter()
            .chain(&b.middle)
            .chain(&b.upper)
            .all(Option::is_none));
        let k = keltner_series(&bars, 0, 3, dec!(2));
        assert!(k.middle.iter().all(Option::is_none));
        let k = keltner_series(&bars, 3, 0, dec!(2));
        assert!(k.upper.iter().all(Option::is_none));
        let d = donchian_series(&bars, 0);
        assert!(d.upper.iter().all(Option::is_none));
        assert!(close_to_close_vol_series(&px, 0)
            .iter()
            .all(Option::is_none));
        assert!(parkinson_series(&bars, 0).iter().all(Option::is_none));
        assert!(garman_klass_series(&bars, 0).iter().all(Option::is_none));
        assert!(rogers_satchell_series(&bars, 0).iter().all(Option::is_none));
        assert!(yang_zhang_series(&bars, 0).iter().all(Option::is_none));
        assert!(squeeze_series(&bars, 0, dec!(2), 0, 0, dec!(2))
            .iter()
            .all(Option::is_none));
        assert_eq!(atr(&[], 14), None);
    }

    // ---- Bollinger ----------------------------------------------------------------------

    // Textbook sample: mean 5, population stdev 2 => bands 1 / 5 / 9 at k = 2. A *sample* stdev
    // would give 2.138..., so this pins the population convention.
    #[test]
    fn bollinger_population_stdev() {
        let px = [
            dec!(2),
            dec!(4),
            dec!(4),
            dec!(4),
            dec!(5),
            dec!(5),
            dec!(7),
            dec!(9),
        ];
        let b = bollinger_series(&px, 8, dec!(2));
        assert_eq!(b.latest(), Some((dec!(1), dec!(5), dec!(9))));
        assert_eq!(b.lower[6], None);
        // %B of the last close (9) is 1; bandwidth = (9 - 1) / 5 = 1.6.
        assert_eq!(percent_b(&px, 8, dec!(2)), Some(dec!(1)));
        assert_eq!(bandwidth(&px, 8, dec!(2)), Some(dec!(1.6)));
    }

    #[test]
    fn bollinger_flat_series_has_no_percent_b() {
        let px = [dec!(5); 6];
        assert_eq!(
            bollinger_series(&px, 3, dec!(2)).latest(),
            Some((dec!(5), dec!(5), dec!(5)))
        );
        assert_eq!(percent_b(&px, 3, dec!(2)), None);
        assert_eq!(bandwidth(&px, 3, dec!(2)), Some(dec!(0)));
    }

    // ---- Keltner / Donchian -------------------------------------------------------------

    // Flat bars h=11 l=9 c=10: TR = 2 everywhere, ATR = 2, EMA = 10 => 6 / 10 / 14 at mult 2.
    #[test]
    fn keltner_flat_bars() {
        let bars = vec![hlc(dec!(11), dec!(9), dec!(10)); 6];
        let k = keltner_series(&bars, 3, 2, dec!(2));
        assert_eq!(k.lower[1], None);
        assert_eq!(k.latest(), Some((dec!(6), dec!(10), dec!(14))));
    }

    // EMA(3) of closes 9, 10, 11, 12: seed 10 at index 2, alpha 1/2 -> 11 at index 3.
    #[test]
    fn keltner_ema_middle() {
        let k = keltner_series(&atr_bars(), 3, 3, dec!(1));
        assert_eq!(k.middle[2], Some(dec!(10)));
        assert_eq!(k.middle[3], Some(dec!(11)));
        near(k.upper[3], dec!(11) + dec!(23) / dec!(9), TOL);
    }

    #[test]
    fn donchian_window_extremes() {
        let bars = atr_bars();
        let d = donchian_series(&bars, 2);
        assert_eq!(d.upper[0], None);
        assert_eq!(d.latest(), Some((dec!(9), dec!(11), dec!(13))));
    }

    // ---- Close-to-close -----------------------------------------------------------------

    // Two returns ln(1.1) and ln(0.9): sample stdev = |r1 - r2| / sqrt(2).
    #[test]
    fn close_to_close_sample_stdev() {
        let px = [dec!(100), dec!(110), dec!(99)];
        let r1 = dec!(1.1).ln();
        let r2 = dec!(0.9).ln();
        let expected = (r1 - r2).abs() / dec!(2).sqrt().unwrap();
        let s = close_to_close_vol_series(&px, 2);
        assert_eq!(s[1], None);
        near(s[2], expected, TOL);
        near(close_to_close_vol(&px, 2), expected, TOL);
    }

    #[test]
    fn close_to_close_constant_growth_is_zero_and_bad_price_is_none() {
        let px = [dec!(100), dec!(110), dec!(121), dec!(133.1)];
        near(close_to_close_vol(&px, 3), dec!(0), TOL);
        let bad = [dec!(100), dec!(0), dec!(121), dec!(130)];
        assert_eq!(close_to_close_vol(&bad, 2), None);
        assert_eq!(close_to_close_vol(&[dec!(1), dec!(2)], 1), None);
    }

    #[test]
    fn annualize_scales_by_sqrt_time() {
        assert_eq!(annualize(dec!(0.01), 4), Some(dec!(0.02)));
        assert_eq!(annualize(dec!(0.01), 0), None);
    }

    // ---- Range estimators ---------------------------------------------------------------

    // Single bar H=2, L=1: Parkinson variance = ln(2)^2 / (4 ln 2) = ln(2) / 4.
    #[test]
    fn parkinson_single_bar() {
        let b = [bar(dec!(1.5), dec!(2), dec!(1), dec!(1.5))];
        near(
            parkinson_variance_series(&b, 1)[0],
            dec!(0.6931471805599453094172321215) / dec!(4),
            TOL,
        );
        near(
            parkinson(&b, 1),
            (dec!(0.6931471805599453094172321215) / dec!(4))
                .sqrt()
                .unwrap(),
            TOL,
        );
    }

    // O = C: Garman-Klass variance = 0.5 ln(H/L)^2 = 0.5 ln(2)^2.
    #[test]
    fn garman_klass_open_equals_close() {
        let b = [bar(dec!(1.5), dec!(2), dec!(1), dec!(1.5))];
        let ln2 = dec!(0.6931471805599453094172321215);
        near(
            garman_klass_variance_series(&b, 1)[0],
            ln2 * ln2 / dec!(2),
            TOL,
        );
    }

    // O = 1, C = 2 = H: ln(H/C) = 0 and ln(L/O) = 0, so both RS products vanish.
    // O = C = 1.5, H = 2, L = 1: ln(2/1.5)^2 + ln(1/1.5)^2.
    #[test]
    fn rogers_satchell_hand_cases() {
        let b = [bar(dec!(1), dec!(2), dec!(1), dec!(2))];
        near(rogers_satchell_variance_series(&b, 1)[0], dec!(0), TOL);
        let b = [bar(dec!(1.5), dec!(2), dec!(1), dec!(1.5))];
        let expected = (dec!(2) / dec!(1.5)).ln().powi(2) + (dec!(1) / dec!(1.5)).ln().powi(2);
        near(rogers_satchell_variance_series(&b, 1)[0], expected, TOL);
    }

    // Bars with O_i = C_{i-1} = C_i make sigma_o = sigma_c = 0, so YZ variance = (1 - k) * RS
    // with n = 2: k = 0.34 / (1.34 + 3).
    #[test]
    fn yang_zhang_reduces_to_scaled_rs() {
        let b0 = bar(dec!(10), dec!(11), dec!(9), dec!(10));
        let b1 = bar(dec!(10), dec!(12), dec!(8), dec!(10));
        let b2 = bar(dec!(10), dec!(13), dec!(9), dec!(10));
        let bars = [b0, b1.clone(), b2.clone()];
        let rs = |b: &Bar| rogers_satchell_term(b).unwrap();
        let k = dec!(0.34) / (dec!(1.34) + dec!(3));
        let expected = (dec!(1) - k) * (rs(&b1) + rs(&b2)) / dec!(2);
        let s = yang_zhang_variance_series(&bars, 2);
        assert_eq!(s[1], None);
        near(s[2], expected, TOL);
        near(yang_zhang(&bars, 2), expected.sqrt().unwrap(), TOL);
    }

    #[test]
    fn range_estimators_none_on_non_positive_price() {
        let bars = vec![bar(dec!(1), dec!(2), dec!(0), dec!(1)); 3];
        assert_eq!(parkinson(&bars, 2), None);
        assert_eq!(garman_klass(&bars, 2), None);
        assert_eq!(rogers_satchell(&bars, 2), None);
        assert_eq!(yang_zhang(&bars, 2), None);
    }

    #[test]
    fn mismatched_band_lengths_return_none_not_panic() {
        let d = dec!(1);
        let bands = Bands {
            lower: vec![Some(d)],
            middle: vec![Some(d), Some(d), Some(d)],
            upper: vec![],
        };
        assert!(bands
            .percent_b_series(&[d, d, d])
            .iter()
            .all(Option::is_none));
        assert!(bands.bandwidth_series().iter().all(Option::is_none));
    }

    // ---- Squeeze ------------------------------------------------------------------------

    // Flat closes: Bollinger collapses to the close, Keltner has width 2 * mult * ATR > 0.
    #[test]
    fn squeeze_flat_inside_keltner() {
        let bars = vec![hlc(dec!(11), dec!(9), dec!(10)); 8];
        let s = squeeze_series(&bars, 3, dec!(2), 3, 2, dec!(1.5));
        assert_eq!(s[1], None);
        assert_eq!(s[7], Some(true));
        assert_eq!(squeeze(&bars, 3, dec!(2), 3, 2, dec!(1.5)), Some(true));
    }

    #[test]
    fn squeeze_false_when_bollinger_wider() {
        // Big close swings with tiny high-low ranges: Bollinger much wider than Keltner.
        let closes = [dec!(10), dec!(20), dec!(10), dec!(20), dec!(10), dec!(20)];
        let bars: Vec<Bar> = closes
            .iter()
            .map(|c| hlc(*c + dec!(0.1), *c - dec!(0.1), *c))
            .collect();
        assert_eq!(squeeze(&bars, 3, dec!(2), 3, 3, dec!(1)), Some(false));
    }

    // ---- Properties ---------------------------------------------------------------------

    /// Valid OHLC bars on a 0.01 grid: low <= open, close <= high, all > 0.
    fn arb_bars() -> impl Strategy<Value = Vec<Bar>> {
        proptest::collection::vec(
            (100i64..100_000, 0i64..5_000, 0i64..=100, 0i64..=100),
            1..40,
        )
        .prop_map(|rows| {
            rows.into_iter()
                .map(|(l, spread, of, cf)| {
                    let low = Decimal::new(l, 2);
                    let range = Decimal::new(spread, 2);
                    let high = low + range;
                    let open = low + range * Decimal::new(of, 2);
                    let close = low + range * Decimal::new(cf, 2);
                    bar(open, high, low, close)
                })
                .collect()
        })
    }

    fn scaled(bars: &[Bar], k: Decimal) -> Vec<Bar> {
        bars.iter()
            .map(|b| bar(b.open * k, b.high * k, b.low * k, b.close * k))
            .collect()
    }

    fn series_close(a: &Series, b: &Series, tol: Decimal) -> bool {
        a.len() == b.len()
            && a.iter().zip(b).all(|(x, y)| match (x, y) {
                (Some(x), Some(y)) => (*x - *y).abs() <= tol,
                (None, None) => true,
                _ => false,
            })
    }

    fn ordered(b: &Bands) -> bool {
        (0..b.lower.len()).all(|i| match (b.lower[i], b.middle[i], b.upper[i]) {
            (Some(l), Some(m), Some(u)) => l <= m && m <= u,
            (None, None, None) => true,
            _ => false,
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn prop_bands_ordered(bars in arb_bars(), period in 1usize..10) {
            let closes: Vec<Decimal> = bars.iter().map(|b| b.close).collect();
            prop_assert!(ordered(&bollinger_series(&closes, period, dec!(2))));
            prop_assert!(ordered(&keltner_series(&bars, period, period, dec!(2))));
            prop_assert!(ordered(&donchian_series(&bars, period)));
        }

        #[test]
        fn prop_atr_nonnegative(bars in arb_bars(), period in 1usize..10) {
            prop_assert!(atr_series(&bars, period).iter().flatten().all(|v| *v >= Decimal::ZERO));
            prop_assert!(natr_series(&bars, period).iter().flatten().all(|v| *v >= Decimal::ZERO));
        }

        #[test]
        fn prop_vol_estimators_nonnegative(bars in arb_bars(), period in 1usize..10) {
            let closes: Vec<Decimal> = bars.iter().map(|b| b.close).collect();
            for s in [
                close_to_close_vol_series(&closes, period),
                parkinson_series(&bars, period),
                garman_klass_series(&bars, period),
                rogers_satchell_series(&bars, period),
                yang_zhang_series(&bars, period),
            ] {
                prop_assert!(s.iter().flatten().all(|v| *v >= Decimal::ZERO));
            }
        }

        #[test]
        fn prop_constant_series_has_zero_vol(
            p in 100i64..100_000, n in 3usize..30, period in 2usize..8
        ) {
            let px = Decimal::new(p, 2);
            let bars = vec![bar(px, px, px, px); n];
            let closes = vec![px; n];
            let zero = Some(Decimal::ZERO);
            for s in [
                close_to_close_vol_series(&closes, period),
                parkinson_series(&bars, period),
                garman_klass_series(&bars, period),
                rogers_satchell_series(&bars, period),
                yang_zhang_series(&bars, period),
                atr_series(&bars, period),
            ] {
                prop_assert!(s.iter().flatten().all(|v| Some(*v) == zero));
            }
        }

        #[test]
        fn prop_price_scaling(bars in arb_bars(), period in 2usize..8, kk in 1i64..200) {
            let k = Decimal::new(kk, 1);
            let sb = scaled(&bars, k);
            let closes: Vec<Decimal> = bars.iter().map(|b| b.close).collect();
            let sc: Vec<Decimal> = sb.iter().map(|b| b.close).collect();

            // Scale-equivariant: ATR and band widths scale by k.
            let mul = |s: Series| -> Series { s.into_iter().map(|v| v.map(|v| v * k)).collect() };
            let tol = dec!(0.000000001);
            prop_assert!(series_close(&mul(atr_series(&bars, period)), &atr_series(&sb, period), tol));
            let width = |b: &Bands| -> Series {
                (0..b.lower.len()).map(|i| Some(b.upper[i]? - b.lower[i]?)).collect()
            };
            prop_assert!(series_close(
                &mul(width(&bollinger_series(&closes, period, dec!(2)))),
                &width(&bollinger_series(&sc, period, dec!(2))),
                tol,
            ));
            prop_assert!(series_close(
                &mul(width(&keltner_series(&bars, period, period, dec!(2)))),
                &width(&keltner_series(&sb, period, period, dec!(2))),
                tol,
            ));
            prop_assert!(series_close(
                &mul(width(&donchian_series(&bars, period))),
                &width(&donchian_series(&sb, period)),
                tol,
            ));

            // Scale-invariant: log-based estimators. Absolute tolerance 1e-12 on ln/sqrt output.
            let inv = dec!(0.000000000001);
            prop_assert!(series_close(
                &close_to_close_vol_series(&closes, period),
                &close_to_close_vol_series(&sc, period),
                inv,
            ));
            prop_assert!(series_close(&parkinson_series(&bars, period), &parkinson_series(&sb, period), inv));
            prop_assert!(series_close(&garman_klass_series(&bars, period), &garman_klass_series(&sb, period), inv));
            prop_assert!(series_close(
                &rogers_satchell_series(&bars, period),
                &rogers_satchell_series(&sb, period),
                inv,
            ));
            prop_assert!(series_close(&yang_zhang_series(&bars, period), &yang_zhang_series(&sb, period), inv));
        }
    }
}
