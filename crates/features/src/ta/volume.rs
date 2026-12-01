//! Volume-based indicators: OBV, VWAP (session and rolling), VWAP deviation and bands,
//! Accumulation/Distribution, Chaikin Money Flow and Oscillator, VPT, Force Index, relative volume.
//!
//! Conventions are those of [`super`]: `Decimal` only, a `*_series` function returns one element per
//! bar, the plain function returns its last element, `None` for warmup / zero period / zero
//! denominator / arithmetic overflow, and no panics.
use super::{latest, typical_price, Series};
use rust_decimal::Decimal;

/// Default Chaikin Money Flow period (Chaikin; StockCharts ChartSchool).
pub const CMF_DEFAULT_PERIOD: usize = 20;
/// Default Force Index smoothing period (Elder).
pub const FORCE_INDEX_DEFAULT_PERIOD: usize = 13;
/// Default Chaikin Oscillator fast EMA period.
pub const CHAIKIN_FAST: usize = 3;
/// Default Chaikin Oscillator slow EMA period.
pub const CHAIKIN_SLOW: usize = 10;

// ---------------------------------------------------------------------------------------------
// Private helpers
// ---------------------------------------------------------------------------------------------

fn vol(b: &market::Bar) -> Decimal {
    Decimal::from(b.volume)
}

/// Money-flow multiplier ((C-L)-(H-C))/(H-L); 0 when H == L.
fn mfm(b: &market::Bar) -> Option<Decimal> {
    let range = b.high.checked_sub(b.low)?;
    if range.is_zero() {
        return Some(Decimal::ZERO);
    }
    let num = b
        .close
        .checked_sub(b.low)?
        .checked_sub(b.high.checked_sub(b.close)?)?;
    num.checked_div(range)
}

/// Money-flow volume = multiplier x volume.
fn money_flow_volume(b: &market::Bar) -> Option<Decimal> {
    mfm(b)?.checked_mul(vol(b))
}

/// Square root by Newton's method; `None` for negative input.
fn sqrt_dec(v: Decimal) -> Option<Decimal> {
    if v.is_sign_negative() && !v.is_zero() {
        return None;
    }
    if v.is_zero() {
        return Some(Decimal::ZERO);
    }
    let two = Decimal::TWO;
    let mut x = if v >= Decimal::ONE { v } else { Decimal::ONE };
    for _ in 0..200 {
        let next = x.checked_add(v.checked_div(x)?)?.checked_div(two)?;
        if next == x {
            break;
        }
        let converged = (next - x).abs() <= Decimal::new(1, 27);
        x = next;
        if converged {
            break;
        }
    }
    Some(x)
}

/// EMA over a possibly-undefined series. Seeded with the SMA of the first `n` consecutive defined
/// values; alpha = 2 / (n + 1). Once an input is undefined after the seed, the output is `None`.
fn ema_opt(values: &[Option<Decimal>], n: usize) -> Series {
    let mut out: Series = vec![None; values.len()];
    if n == 0 || values.len() < n {
        return out;
    }
    // First index at which n consecutive defined values end.
    let mut run = 0usize;
    let mut seed_end = None;
    for (i, v) in values.iter().enumerate() {
        if v.is_some() {
            run += 1;
            if run == n {
                seed_end = Some(i);
                break;
            }
        } else {
            run = 0;
        }
    }
    let Some(end) = seed_end else { return out };
    let mut sum = Decimal::ZERO;
    for v in &values[end + 1 - n..=end] {
        match v.and_then(|x| sum.checked_add(x)) {
            Some(s) => sum = s,
            None => return out,
        }
    }
    let Some(mut prev) = sum.checked_div(Decimal::from(n as u64)) else {
        return out;
    };
    out[end] = Some(prev);
    let Some(alpha) = Decimal::TWO.checked_div(Decimal::from(n as u64 + 1)) else {
        return out;
    };
    for (slot, value) in out.iter_mut().zip(values).skip(end + 1) {
        let next = value.and_then(|x| {
            let step = x.checked_sub(prev)?.checked_mul(alpha)?;
            prev.checked_add(step)
        });
        match next {
            Some(v) => {
                *slot = Some(v);
                prev = v;
            }
            None => break,
        }
    }
    out
}

/// Cumulative volume-weighted sums for a slice: per-bar (sum tp*v, sum v, sum tp^2*v).
fn cumulative_pv(bars: &[market::Bar]) -> Vec<Option<(Decimal, Decimal, Decimal)>> {
    let mut out = Vec::with_capacity(bars.len());
    let mut acc: Option<(Decimal, Decimal, Decimal)> =
        Some((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO));
    for b in bars {
        acc = acc.and_then(|(pv, v, p2v)| {
            let tp = typical_price(b);
            let bv = vol(b);
            let tpv = tp.checked_mul(bv)?;
            Some((
                pv.checked_add(tpv)?,
                v.checked_add(bv)?,
                p2v.checked_add(tp.checked_mul(tpv)?)?,
            ))
        });
        out.push(acc);
    }
    out
}

// ---------------------------------------------------------------------------------------------
// OBV
// ---------------------------------------------------------------------------------------------

/// On-Balance Volume (Granville, *New Key to Stock Market Profits*, 1963).
///
/// `OBV[i] = OBV[i-1] + v[i]` if `close[i] > close[i-1]`, `- v[i]` if lower, unchanged if equal.
/// The first bar has no previous close, so `OBV[0] = 0` (the series is a running balance; only
/// differences are meaningful). Always defined for a non-empty input.
pub fn obv_series(bars: &[market::Bar]) -> Series {
    let mut out: Series = Vec::with_capacity(bars.len());
    let mut acc = Some(Decimal::ZERO);
    for (i, b) in bars.iter().enumerate() {
        if i > 0 {
            let prev = bars[i - 1].close;
            acc = acc.and_then(|a| {
                if b.close > prev {
                    a.checked_add(vol(b))
                } else if b.close < prev {
                    a.checked_sub(vol(b))
                } else {
                    Some(a)
                }
            });
        }
        out.push(acc);
    }
    out
}

/// Latest On-Balance Volume; see [`obv_series`].
pub fn obv(bars: &[market::Bar]) -> Option<Decimal> {
    latest(&obv_series(bars))
}

// ---------------------------------------------------------------------------------------------
// VWAP
// ---------------------------------------------------------------------------------------------

/// Session VWAP: `sum(typical_price * volume) / sum(volume)`, cumulative from the first bar of the
/// slice (the caller passes one session). Typical price = (H + L + C) / 3.
/// Source: standard intraday VWAP definition (StockCharts ChartSchool, "VWAP").
/// `None` while cumulative volume is zero.
pub fn vwap_series(bars: &[market::Bar]) -> Series {
    cumulative_pv(bars)
        .into_iter()
        .map(|c| c.and_then(|(pv, v, _)| pv.checked_div(v)))
        .collect()
}

/// Latest session VWAP; see [`vwap_series`].
pub fn vwap(bars: &[market::Bar]) -> Option<Decimal> {
    latest(&vwap_series(bars))
}

/// Rolling VWAP over the last `period` bars: `sum(tp * v) / sum(v)` in the window.
/// `None` during warmup, for `period == 0`, or when the window has zero volume.
pub fn rolling_vwap_series(bars: &[market::Bar], period: usize) -> Series {
    let mut out: Series = vec![None; bars.len()];
    if period == 0 {
        return out;
    }
    for (i, slot) in out.iter_mut().enumerate() {
        if i + 1 < period {
            continue;
        }
        let window = &bars[i + 1 - period..=i];
        *slot = cumulative_pv(window)
            .last()
            .copied()
            .flatten()
            .and_then(|(pv, v, _)| pv.checked_div(v));
    }
    out
}

/// Latest rolling VWAP; see [`rolling_vwap_series`].
pub fn rolling_vwap(bars: &[market::Bar], period: usize) -> Option<Decimal> {
    latest(&rolling_vwap_series(bars, period))
}

/// VWAP deviation in basis points: `(close - vwap) / vwap * 10000`, with the session VWAP of
/// [`vwap_series`]. `None` where VWAP is undefined or zero.
pub fn vwap_deviation_bp_series(bars: &[market::Bar]) -> Series {
    vwap_series(bars)
        .into_iter()
        .zip(bars)
        .map(|(w, b)| {
            let w = w?;
            b.close
                .checked_sub(w)?
                .checked_div(w)?
                .checked_mul(Decimal::from(10_000))
        })
        .collect()
}

/// Latest VWAP deviation in basis points; see [`vwap_deviation_bp_series`].
pub fn vwap_deviation_bp(bars: &[market::Bar]) -> Option<Decimal> {
    latest(&vwap_deviation_bp_series(bars))
}

/// Session VWAP with volume-weighted standard-deviation bands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VwapBands {
    /// Session VWAP.
    pub vwap: Decimal,
    /// Volume-weighted standard deviation of typical price around VWAP.
    pub std_dev: Decimal,
    /// `vwap + k * std_dev` for each requested multiplier `k`, in the order given.
    pub upper: Vec<Decimal>,
    /// `vwap - k * std_dev` for each requested multiplier `k`, in the order given.
    pub lower: Vec<Decimal>,
}

/// VWAP standard-deviation bands.
///
/// `variance = sum(v * tp^2) / sum(v) - vwap^2` (volume-weighted variance of typical price around
/// VWAP; tiny negative rounding residue is clamped to 0), `std_dev = sqrt(variance)`, and each band
/// is `vwap +/- k * std_dev` for every multiplier `k` in `multipliers` (commonly 1, 2, 3).
/// Cumulative from the first bar of the slice. `None` while cumulative volume is zero.
pub fn vwap_bands_series(bars: &[market::Bar], multipliers: &[Decimal]) -> Vec<Option<VwapBands>> {
    cumulative_pv(bars)
        .into_iter()
        .map(|c| {
            let (pv, v, p2v) = c?;
            let w = pv.checked_div(v)?;
            let var = p2v.checked_div(v)?.checked_sub(w.checked_mul(w)?)?;
            let var = if var.is_sign_negative() {
                Decimal::ZERO
            } else {
                var
            };
            let sd = sqrt_dec(var)?;
            let mut upper = Vec::with_capacity(multipliers.len());
            let mut lower = Vec::with_capacity(multipliers.len());
            for k in multipliers {
                let off = sd.checked_mul(*k)?;
                upper.push(w.checked_add(off)?);
                lower.push(w.checked_sub(off)?);
            }
            Some(VwapBands {
                vwap: w,
                std_dev: sd,
                upper,
                lower,
            })
        })
        .collect()
}

/// Latest VWAP bands; see [`vwap_bands_series`].
pub fn vwap_bands(bars: &[market::Bar], multipliers: &[Decimal]) -> Option<VwapBands> {
    vwap_bands_series(bars, multipliers).pop().flatten()
}

// ---------------------------------------------------------------------------------------------
// Accumulation/Distribution, Chaikin
// ---------------------------------------------------------------------------------------------

/// Accumulation/Distribution line (Chaikin; StockCharts ChartSchool, "Accumulation/Distribution
/// Line").
///
/// Money-flow multiplier `((C - L) - (H - C)) / (H - L)` (0 when `H == L`), money-flow volume
/// `multiplier * volume`, and `AD[i] = AD[i-1] + money-flow volume[i]` starting from 0.
pub fn accumulation_distribution_series(bars: &[market::Bar]) -> Series {
    let mut out: Series = Vec::with_capacity(bars.len());
    let mut acc = Some(Decimal::ZERO);
    for b in bars {
        acc = acc.and_then(|a| a.checked_add(money_flow_volume(b)?));
        out.push(acc);
    }
    out
}

/// Latest Accumulation/Distribution value; see [`accumulation_distribution_series`].
pub fn accumulation_distribution(bars: &[market::Bar]) -> Option<Decimal> {
    latest(&accumulation_distribution_series(bars))
}

/// Chaikin Money Flow (Chaikin; StockCharts ChartSchool, "Chaikin Money Flow"):
/// `sum(money-flow volume, period) / sum(volume, period)`. Conventional period is
/// [`CMF_DEFAULT_PERIOD`] (20). Lies in `[-1, 1]` for well-formed bars (`L <= C <= H`).
/// `None` during warmup, for `period == 0`, or when the window has zero volume.
pub fn cmf_series(bars: &[market::Bar], period: usize) -> Series {
    let mut out: Series = vec![None; bars.len()];
    if period == 0 {
        return out;
    }
    for (i, slot) in out.iter_mut().enumerate() {
        if i + 1 < period {
            continue;
        }
        let mut mf = Some(Decimal::ZERO);
        let mut v = Some(Decimal::ZERO);
        for b in &bars[i + 1 - period..=i] {
            mf = mf.and_then(|a| a.checked_add(money_flow_volume(b)?));
            v = v.and_then(|a| a.checked_add(vol(b)));
        }
        *slot = mf.zip(v).and_then(|(m, v)| m.checked_div(v));
    }
    out
}

/// Latest Chaikin Money Flow; see [`cmf_series`].
pub fn cmf(bars: &[market::Bar], period: usize) -> Option<Decimal> {
    latest(&cmf_series(bars, period))
}

/// Chaikin Oscillator with explicit periods: `EMA(AD, fast) - EMA(AD, slow)` of the
/// Accumulation/Distribution line (EMAs seeded with an SMA). `None` until `slow` bars exist, and
/// for any zero period.
pub fn chaikin_oscillator_series_with(bars: &[market::Bar], fast: usize, slow: usize) -> Series {
    let ad = accumulation_distribution_series(bars);
    let f = ema_opt(&ad, fast);
    let s = ema_opt(&ad, slow);
    f.into_iter()
        .zip(s)
        .map(|(f, s)| f.zip(s).and_then(|(f, s)| f.checked_sub(s)))
        .collect()
}

/// Chaikin Oscillator (Chaikin; StockCharts ChartSchool): `EMA(AD, 3) - EMA(AD, 10)`.
pub fn chaikin_oscillator_series(bars: &[market::Bar]) -> Series {
    chaikin_oscillator_series_with(bars, CHAIKIN_FAST, CHAIKIN_SLOW)
}

/// Latest Chaikin Oscillator (3, 10); see [`chaikin_oscillator_series`].
pub fn chaikin_oscillator(bars: &[market::Bar]) -> Option<Decimal> {
    latest(&chaikin_oscillator_series(bars))
}

// ---------------------------------------------------------------------------------------------
// VPT, Force Index, relative volume
// ---------------------------------------------------------------------------------------------

/// Volume-Price Trend: `VPT[i] = VPT[i-1] + v[i] * (close[i] - close[i-1]) / close[i-1]`,
/// `VPT[0] = 0`. Becomes `None` from the first bar whose previous close is zero.
pub fn vpt_series(bars: &[market::Bar]) -> Series {
    let mut out: Series = Vec::with_capacity(bars.len());
    let mut acc = Some(Decimal::ZERO);
    for (i, b) in bars.iter().enumerate() {
        if i > 0 {
            let prev = bars[i - 1].close;
            acc = acc.and_then(|a| {
                let pct = b.close.checked_sub(prev)?.checked_div(prev)?;
                a.checked_add(pct.checked_mul(vol(b))?)
            });
        }
        out.push(acc);
    }
    out
}

/// Latest Volume-Price Trend; see [`vpt_series`].
pub fn vpt(bars: &[market::Bar]) -> Option<Decimal> {
    latest(&vpt_series(bars))
}

/// Force Index (Elder, *Trading for a Living*, 1993): raw force `(close[i] - close[i-1]) * v[i]`
/// smoothed with an EMA of `period` (seeded with an SMA of the first `period` raw values; period 1
/// returns the raw force). Conventional period is [`FORCE_INDEX_DEFAULT_PERIOD`] (13).
/// First value is at index `period` (raw force starts at bar 1). `None` for `period == 0`.
pub fn force_index_series(bars: &[market::Bar], period: usize) -> Series {
    let raw: Series = bars
        .iter()
        .enumerate()
        .map(|(i, b)| {
            if i == 0 {
                return None;
            }
            b.close.checked_sub(bars[i - 1].close)?.checked_mul(vol(b))
        })
        .collect();
    ema_opt(&raw, period)
}

/// Latest Force Index; see [`force_index_series`].
pub fn force_index(bars: &[market::Bar], period: usize) -> Option<Decimal> {
    latest(&force_index_series(bars, period))
}

/// Relative volume: `volume / SMA(volume, period)`, the SMA taken over the `period` bars ending at
/// (and including) the current bar. `None` during warmup, for `period == 0`, or when the average
/// volume is zero.
pub fn relative_volume_series(bars: &[market::Bar], period: usize) -> Series {
    let mut out: Series = vec![None; bars.len()];
    if period == 0 {
        return out;
    }
    for (i, slot) in out.iter_mut().enumerate() {
        if i + 1 < period {
            continue;
        }
        let mut sum = Some(Decimal::ZERO);
        for b in &bars[i + 1 - period..=i] {
            sum = sum.and_then(|s| s.checked_add(vol(b)));
        }
        *slot = sum
            .and_then(|s| s.checked_div(Decimal::from(period as u64)))
            .and_then(|avg| vol(&bars[i]).checked_div(avg));
    }
    out
}

/// Latest relative volume; see [`relative_volume_series`].
pub fn relative_volume(bars: &[market::Bar], period: usize) -> Option<Decimal> {
    latest(&relative_volume_series(bars, period))
}

/// Relative volume against the *previous* bars: `volume / mean(volume of the `period` bars before
/// the current one)`. The current bar is excluded from its own baseline, so a spike is not damped
/// by itself (with the inclusive [`relative_volume_series`] the ratio is capped at `period`).
/// `None` until `period` earlier bars exist (index < `period`), for `period == 0`, or when the
/// baseline mean is zero.
pub fn relative_volume_prior_series(bars: &[market::Bar], period: usize) -> Series {
    let mut out: Series = vec![None; bars.len()];
    if period == 0 {
        return out;
    }
    for (i, slot) in out.iter_mut().enumerate() {
        if i < period {
            continue;
        }
        let Some(w) = bars.get(i - period..i) else {
            continue;
        };
        let mut sum = Some(Decimal::ZERO);
        for b in w {
            sum = sum.and_then(|s| s.checked_add(vol(b)));
        }
        let cur = bars.get(i).map(vol);
        *slot = sum
            .and_then(|s| s.checked_div(Decimal::from(period as u64)))
            .and_then(|avg| cur?.checked_div(avg));
    }
    out
}

/// Latest prior-baseline relative volume; see [`relative_volume_prior_series`].
pub fn relative_volume_prior(bars: &[market::Bar], period: usize) -> Option<Decimal> {
    latest(&relative_volume_prior_series(bars, period))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::DateTime;
    use proptest::prelude::*;
    use rust_decimal_macros::dec;

    // NOTE on references: this slice was built offline, so the StockCharts ChartSchool tables could
    // not be re-checked. Every expected value below is a hand computation from the published
    // formulas (worked in the comments), not a copied StockCharts figure.

    #[test]
    fn relative_volume_prior_excludes_current_bar() {
        let b: Vec<market::Bar> = [10i64, 10, 10, 40]
            .iter()
            .enumerate()
            .map(|(i, v)| bar(i as u32, dec!(1), dec!(1), dec!(1), *v))
            .collect();
        let s = relative_volume_prior_series(&b, 3);
        assert_eq!(s[..3], [None, None, None]);
        assert_eq!(s[3], Some(dec!(4))); // 40 / mean(10,10,10); inclusive version gives 2.5
        assert_eq!(relative_volume(&b, 3), Some(dec!(40) / dec!(20)));
        assert_eq!(relative_volume_prior(&b, 4), None);
        assert_eq!(relative_volume_prior(&b, 0), None);
        let zero: Vec<market::Bar> = (0..4)
            .map(|i| bar(i, dec!(1), dec!(1), dec!(1), 0))
            .collect();
        assert_eq!(relative_volume_prior(&zero, 3), None);
        assert_eq!(relative_volume_prior(&b, usize::MAX), None);
    }

    fn bar(i: u32, h: Decimal, l: Decimal, c: Decimal, v: i64) -> market::Bar {
        market::Bar {
            bar: i,
            start: DateTime::from_timestamp(0, 0).unwrap_or_default(),
            open: c,
            high: h,
            low: l,
            close: c,
            volume: v,
        }
    }

    fn closes_vols(cv: &[(Decimal, i64)]) -> Vec<market::Bar> {
        cv.iter()
            .enumerate()
            .map(|(i, (c, v))| bar(i as u32, *c, *c, *c, *v))
            .collect()
    }

    #[test]
    fn obv_hand_computed() {
        // closes 10, 11, 11, 10.5, 12 ; vols 100, 200, 300, 400, 500
        // 0, +200, +0, -400, +500
        let b = closes_vols(&[
            (dec!(10), 100),
            (dec!(11), 200),
            (dec!(11), 300),
            (dec!(10.5), 400),
            (dec!(12), 500),
        ]);
        let s = obv_series(&b);
        assert_eq!(
            s,
            vec![
                Some(dec!(0)),
                Some(dec!(200)),
                Some(dec!(200)),
                Some(dec!(-200)),
                Some(dec!(300))
            ]
        );
        assert_eq!(obv(&b), Some(dec!(300)));
        assert_eq!(obv(&[]), None);
    }

    #[test]
    fn vwap_hand_computed() {
        // bar0 H12 L8 C10 tp=10 v100 ; bar1 H15 L9 C12 tp=12 v300
        // vwap0 = 10 ; vwap1 = (1000+3600)/400 = 11.5
        let b = vec![
            bar(0, dec!(12), dec!(8), dec!(10), 100),
            bar(1, dec!(15), dec!(9), dec!(12), 300),
        ];
        assert_eq!(vwap_series(&b), vec![Some(dec!(10)), Some(dec!(11.5))]);
        assert_eq!(vwap(&b), Some(dec!(11.5)));
        // rolling(1) = tp; rolling(2) = session at the end
        assert_eq!(
            rolling_vwap_series(&b, 1),
            vec![Some(dec!(10)), Some(dec!(12))]
        );
        assert_eq!(rolling_vwap_series(&b, 2), vec![None, Some(dec!(11.5))]);
        assert_eq!(rolling_vwap_series(&b, 0), vec![None, None]);
        // deviation bp on bar1: (12 - 11.5)/11.5*10000
        let dev = vwap_deviation_bp(&b).unwrap();
        assert_eq!(dev, dec!(0.5) / dec!(11.5) * dec!(10000));
        assert_eq!(vwap_deviation_bp_series(&b)[0], Some(dec!(0)));
    }

    #[test]
    fn vwap_zero_volume_is_none() {
        let b = vec![
            bar(0, dec!(12), dec!(8), dec!(10), 0),
            bar(1, dec!(12), dec!(8), dec!(10), 0),
        ];
        assert_eq!(vwap_series(&b), vec![None, None]);
        assert_eq!(cmf(&b, 2), None);
        assert_eq!(vwap_deviation_bp(&b), None);
        assert_eq!(vwap_bands(&b, &[dec!(1)]), None);
        // leading zero volume then volume: defined from the first volume bar
        let c = vec![
            bar(0, dec!(12), dec!(8), dec!(10), 0),
            bar(1, dec!(12), dec!(8), dec!(10), 5),
        ];
        assert_eq!(vwap_series(&c), vec![None, Some(dec!(10))]);
    }

    #[test]
    fn vwap_bands_hand_computed() {
        // Flat bars so tp = close: prices 8 (v1) and 12 (v1): vwap 10, variance 4, sd 2.
        let b = closes_vols(&[(dec!(8), 1), (dec!(12), 1)]);
        let bands = vwap_bands(&b, &[dec!(1), dec!(2)]).unwrap();
        assert_eq!(bands.vwap, dec!(10));
        assert_eq!(bands.std_dev, dec!(2));
        assert_eq!(bands.upper, vec![dec!(12), dec!(14)]);
        assert_eq!(bands.lower, vec![dec!(8), dec!(6)]);
        // first bar: sd 0
        let first = vwap_bands_series(&b, &[dec!(1)])[0].clone().unwrap();
        assert_eq!(first.std_dev, dec!(0));
    }

    #[test]
    fn sqrt_known_values() {
        assert_eq!(sqrt_dec(dec!(0)), Some(dec!(0)));
        assert_eq!(sqrt_dec(dec!(144)), Some(dec!(12)));
        let r = sqrt_dec(dec!(2)).unwrap();
        assert!((r * r - dec!(2)).abs() < dec!(0.000000000000000001));
        let small = sqrt_dec(dec!(0.0004)).unwrap();
        assert!((small - dec!(0.02)).abs() < dec!(0.000000000000000001));
        assert_eq!(sqrt_dec(dec!(-1)), None);
    }

    #[test]
    fn accumulation_distribution_hand_computed() {
        // bar0 H10 L8 C9.5 : mfm = ((1.5)-(0.5))/2 = 0.5 ; v100 -> +50
        // bar1 H10 L10 C10 (H==L) : mfm 0 -> +0
        // bar2 H11 L9 C9 : mfm = (0-2)/2 = -1 ; v40 -> -40
        // bar3 H11 L9 C11 : mfm = 1 ; v10 -> +10
        let b = vec![
            bar(0, dec!(10), dec!(8), dec!(9.5), 100),
            bar(1, dec!(10), dec!(10), dec!(10), 999),
            bar(2, dec!(11), dec!(9), dec!(9), 40),
            bar(3, dec!(11), dec!(9), dec!(11), 10),
        ];
        assert_eq!(
            accumulation_distribution_series(&b),
            vec![
                Some(dec!(50)),
                Some(dec!(50)),
                Some(dec!(10)),
                Some(dec!(20))
            ]
        );
        assert_eq!(accumulation_distribution(&b), Some(dec!(20)));
        // CMF(4) = 20 / (100+999+40+10)
        assert_eq!(cmf(&b, 4), Some(dec!(20) / dec!(1149)));
        // CMF(2) on last two bars = (-40+10)/(50)
        assert_eq!(cmf(&b, 2), Some(dec!(-0.6)));
        assert_eq!(cmf_series(&b, 4)[2], None);
        assert_eq!(cmf(&b, 0), None);
    }

    #[test]
    fn chaikin_oscillator_hand_computed() {
        // Each bar closes at the high (mfm 1) with volume v: AD = running sum of volumes.
        // vols 1..=10 -> AD 1,3,6,10,15,21,28,36,45,55.
        let b: Vec<_> = (1..=10)
            .map(|v| bar(v as u32, dec!(11), dec!(9), dec!(11), v))
            .collect();
        // fast EMA(3): seed at idx2 = (1+3+6)/3 ; slow EMA(10) seed at idx9 = mean(AD)=22
        let ad = [1, 3, 6, 10, 15, 21, 28, 36, 45, 55].map(Decimal::from);
        let mut f = (ad[0] + ad[1] + ad[2]) / dec!(3);
        for x in &ad[3..] {
            f += (*x - f) * dec!(0.5);
        }
        let expected = f - dec!(22);
        let s = chaikin_oscillator_series(&b);
        assert!(s[..9].iter().all(Option::is_none));
        assert_eq!(s[9], Some(expected));
        assert_eq!(chaikin_oscillator(&b), Some(expected));
        assert_eq!(chaikin_oscillator_series_with(&b, 0, 10), vec![None; 10]);
    }

    #[test]
    fn vpt_hand_computed() {
        // closes 10, 11, 9.9 ; vols 5, 100, 200
        // bar1: +100 * (1/10) = 10 ; bar2: +200 * (-1.1/11) = -20 -> -10
        let b = closes_vols(&[(dec!(10), 5), (dec!(11), 100), (dec!(9.9), 200)]);
        assert_eq!(
            vpt_series(&b),
            vec![Some(dec!(0)), Some(dec!(10)), Some(dec!(-10))]
        );
        // zero previous close poisons the rest
        let z = closes_vols(&[(dec!(0), 5), (dec!(1), 5), (dec!(2), 5)]);
        assert_eq!(vpt_series(&z), vec![Some(dec!(0)), None, None]);
    }

    #[test]
    fn force_index_hand_computed() {
        // closes 10, 12, 11, 13, 14 ; vols 1, 10, 20, 30, 40
        // raw: -, 20, -20, 60, 40
        let b = closes_vols(&[
            (dec!(10), 1),
            (dec!(12), 10),
            (dec!(11), 20),
            (dec!(13), 30),
            (dec!(14), 40),
        ]);
        assert_eq!(
            force_index_series(&b, 1),
            vec![
                None,
                Some(dec!(20)),
                Some(dec!(-20)),
                Some(dec!(60)),
                Some(dec!(40))
            ]
        );
        // period 2: seed idx2 = (20-20)/2 = 0 ; alpha 2/3 ; idx3 = 0 + 60*2/3 = 40 ; idx4 = 40 + 0 = 40
        let s = force_index_series(&b, 2);
        assert_eq!(&s[..2], &[None, None]);
        assert_eq!(s[2], Some(dec!(0)));
        assert!((s[3].unwrap() - dec!(40)).abs() < dec!(0.0000000001));
        assert!((s[4].unwrap() - dec!(40)).abs() < dec!(0.0000000001));
        assert_eq!(force_index(&b, 0), None);
    }

    #[test]
    fn relative_volume_hand_computed() {
        // vols 10, 20, 30, 40 ; period 2 : -, 20/15, 30/25, 40/35
        let b = closes_vols(&[(dec!(1), 10), (dec!(1), 20), (dec!(1), 30), (dec!(1), 40)]);
        let s = relative_volume_series(&b, 2);
        assert_eq!(s[0], None);
        assert_eq!(s[1], Some(dec!(20) / dec!(15)));
        assert_eq!(s[2], Some(dec!(1.2)));
        assert_eq!(relative_volume(&b, 4), Some(dec!(40) / dec!(25)));
        assert_eq!(relative_volume(&b, 0), None);
        assert_eq!(relative_volume(&b, 5), None);
        let zero = closes_vols(&[(dec!(1), 0), (dec!(1), 0)]);
        assert_eq!(relative_volume(&zero, 2), None);
    }

    #[test]
    fn empty_and_short_inputs() {
        assert!(obv_series(&[]).is_empty());
        assert!(vwap_series(&[]).is_empty());
        assert_eq!(chaikin_oscillator(&closes_vols(&[(dec!(1), 1)])), None);
        assert_eq!(force_index(&[], 13), None);
        assert_eq!(vpt(&[]), None);
    }

    // ---- property tests ----------------------------------------------------------------------

    fn tol() -> Decimal {
        Decimal::new(1, 18)
    }

    /// Well-formed bars (L <= C <= H), prices in cents.
    fn bars_strategy() -> impl Strategy<Value = Vec<market::Bar>> {
        prop::collection::vec(
            (1000u32..100_000, 0u32..500, 0u32..=500, 0i64..10_000),
            1..40,
        )
        .prop_map(|rows| {
            rows.into_iter()
                .enumerate()
                .map(|(i, (lo, range, off, v))| {
                    let l = Decimal::new(i64::from(lo), 2);
                    let h = Decimal::new(i64::from(lo + range), 2);
                    let c = Decimal::new(i64::from(lo + off % (range + 1)), 2);
                    bar(i as u32, h, l, c, v)
                })
                .collect()
        })
    }

    fn scale_prices(bars: &[market::Bar], k: Decimal) -> Vec<market::Bar> {
        bars.iter()
            .map(|b| market::Bar {
                open: b.open * k,
                high: b.high * k,
                low: b.low * k,
                close: b.close * k,
                ..b.clone()
            })
            .collect()
    }

    fn scale_volumes(bars: &[market::Bar], m: i64) -> Vec<market::Bar> {
        bars.iter()
            .map(|b| market::Bar {
                volume: b.volume * m,
                ..b.clone()
            })
            .collect()
    }

    proptest! {
        #[test]
        fn vwap_within_window_low_high(bars in bars_strategy(), period in 1usize..10) {
            let session = vwap_series(&bars);
            for (i, w) in session.iter().enumerate() {
                if let Some(w) = w {
                    let win = &bars[..=i];
                    let lo = win.iter().map(|b| b.low).min().unwrap();
                    let hi = win.iter().map(|b| b.high).max().unwrap();
                    prop_assert!(*w >= lo - tol() && *w <= hi + tol());
                }
            }
            for (i, w) in rolling_vwap_series(&bars, period).iter().enumerate() {
                if let Some(w) = w {
                    let win = &bars[i + 1 - period..=i];
                    let lo = win.iter().map(|b| b.low).min().unwrap();
                    let hi = win.iter().map(|b| b.high).max().unwrap();
                    prop_assert!(*w >= lo - tol() && *w <= hi + tol());
                }
            }
        }

        #[test]
        fn cmf_within_unit_interval(bars in bars_strategy(), period in 1usize..25) {
            for v in cmf_series(&bars, period).into_iter().flatten() {
                prop_assert!(v >= dec!(-1) - tol() && v <= dec!(1) + tol());
            }
        }

        #[test]
        fn price_scaling_invariants(bars in bars_strategy(), k in 1u32..20) {
            let kd = Decimal::from(k);
            let scaled = scale_prices(&bars, kd);
            prop_assert_eq!(obv_series(&bars), obv_series(&scaled));
            let (a, b) = (vwap_series(&bars), vwap_series(&scaled));
            for (x, y) in a.iter().zip(&b) {
                match (x, y) {
                    (Some(x), Some(y)) => prop_assert!((*x * kd - *y).abs() < tol()),
                    (None, None) => {}
                    _ => prop_assert!(false, "definedness differs"),
                }
            }
        }

        #[test]
        fn volume_scaling_invariants(bars in bars_strategy(), m in 1i64..50, period in 1usize..25) {
            let scaled = scale_volumes(&bars, m);
            let pairs = [
                (vwap_series(&bars), vwap_series(&scaled)),
                (cmf_series(&bars, period), cmf_series(&scaled, period)),
            ];
            for (a, b) in pairs {
                for (x, y) in a.iter().zip(&b) {
                    match (x, y) {
                        (Some(x), Some(y)) => prop_assert!((*x - *y).abs() < tol()),
                        (None, None) => {}
                        _ => prop_assert!(false, "definedness differs"),
                    }
                }
            }
        }

        #[test]
        fn series_lengths_match(bars in bars_strategy(), period in 0usize..30) {
            let n = bars.len();
            prop_assert_eq!(obv_series(&bars).len(), n);
            prop_assert_eq!(vwap_series(&bars).len(), n);
            prop_assert_eq!(rolling_vwap_series(&bars, period).len(), n);
            prop_assert_eq!(cmf_series(&bars, period).len(), n);
            prop_assert_eq!(force_index_series(&bars, period).len(), n);
            prop_assert_eq!(relative_volume_series(&bars, period).len(), n);
            prop_assert_eq!(chaikin_oscillator_series(&bars).len(), n);
            prop_assert_eq!(vpt_series(&bars).len(), n);
            prop_assert_eq!(vwap_bands_series(&bars, &[dec!(1)]).len(), n);
        }
    }
}
