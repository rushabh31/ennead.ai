//! Descriptive statistics, regression and return transforms.
//!
//! Conventions (see [`crate::ta`]): `&[Decimal]` input oldest first, `Decimal` only, `None` instead
//! of panics (too few points, zero variance, zero denominator, arithmetic overflow), deterministic,
//! full precision internally. Round with [`crate::ta::round_out`] only when presenting.
//!
//! `ddof` is the delta degrees of freedom: 0 = population (divide by n), 1 = sample (divide by n-1).

use crate::ta::Series;
use rust_decimal::{Decimal, MathematicalOps};

/// Checked sum of a slice.
fn csum(x: &[Decimal]) -> Option<Decimal> {
    x.iter().try_fold(Decimal::ZERO, |a, v| a.checked_add(*v))
}

/// `Decimal` from a count.
fn dn(n: usize) -> Decimal {
    Decimal::from(n as u64)
}

/// Sum of squared deviations from `m`.
fn ss_dev(x: &[Decimal], m: Decimal) -> Option<Decimal> {
    x.iter().try_fold(Decimal::ZERO, |a, v| {
        let d = v.checked_sub(m)?;
        a.checked_add(d.checked_mul(d)?)
    })
}

/// Sum of cross deviations.
fn s_cross(x: &[Decimal], mx: Decimal, y: &[Decimal], my: Decimal) -> Option<Decimal> {
    x.iter().zip(y).try_fold(Decimal::ZERO, |a, (xi, yi)| {
        let p = xi.checked_sub(mx)?.checked_mul(yi.checked_sub(my)?)?;
        a.checked_add(p)
    })
}

/// Arithmetic mean, sum(x) / n. `None` for an empty slice.
pub fn mean(x: &[Decimal]) -> Option<Decimal> {
    if x.is_empty() {
        return None;
    }
    csum(x)?.checked_div(dn(x.len()))
}

/// Variance, sum((x - mean)^2) / (n - ddof). `None` when n <= ddof.
pub fn variance(x: &[Decimal], ddof: usize) -> Option<Decimal> {
    if x.len() <= ddof {
        return None;
    }
    let m = mean(x)?;
    ss_dev(x, m)?.checked_div(dn(x.len() - ddof))
}

/// Standard deviation, sqrt(variance). `None` when n <= ddof.
pub fn stdev(x: &[Decimal], ddof: usize) -> Option<Decimal> {
    variance(x, ddof)?.sqrt()
}

/// Covariance, sum((x - mx)(y - my)) / (n - ddof). `None` if lengths differ or n <= ddof.
pub fn covariance(x: &[Decimal], y: &[Decimal], ddof: usize) -> Option<Decimal> {
    if x.len() != y.len() || x.len() <= ddof {
        return None;
    }
    let (mx, my) = (mean(x)?, mean(y)?);
    s_cross(x, mx, y, my)?.checked_div(dn(x.len() - ddof))
}

/// Pearson correlation, Sxy / sqrt(Sxx * Syy), clamped to [-1, 1] against rounding noise.
/// `None` if the lengths differ, n < 2, or either series has zero variance.
pub fn correlation(x: &[Decimal], y: &[Decimal]) -> Option<Decimal> {
    if x.len() != y.len() || x.len() < 2 {
        return None;
    }
    let (mx, my) = (mean(x)?, mean(y)?);
    let sxx = ss_dev(x, mx)?;
    let syy = ss_dev(y, my)?;
    if sxx.is_zero() || syy.is_zero() {
        return None;
    }
    let sxy = s_cross(x, mx, y, my)?;
    let denom = sxx.sqrt()?.checked_mul(syy.sqrt()?)?;
    let r = sxy.checked_div(denom)?;
    Some(r.max(Decimal::NEGATIVE_ONE).min(Decimal::ONE))
}

/// Result of a simple linear regression `y = alpha + beta * x + e`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OlsFit {
    /// Intercept, mean(y) - beta * mean(x).
    pub alpha: Decimal,
    /// Slope, Sxy / Sxx.
    pub beta: Decimal,
    /// 1 - SSE / SST. Equals 1 when y is constant (SST = 0, a perfect horizontal fit).
    pub r_squared: Decimal,
    /// Residual standard error sqrt(SSE / (n - 2)); 0 when n = 2 (no residual degrees of freedom).
    pub residual_stdev: Decimal,
    /// beta / (residual_stdev / sqrt(Sxx)); `None` when n < 3 or the fit is exact (zero error).
    pub beta_t_stat: Option<Decimal>,
}

/// Ordinary least squares of `y` on `x` (Gauss 1809; textbook simple regression).
/// `None` if the lengths differ, n < 2, or x has zero variance.
pub fn ols(y: &[Decimal], x: &[Decimal]) -> Option<OlsFit> {
    if x.len() != y.len() || x.len() < 2 {
        return None;
    }
    let n = x.len();
    let (mx, my) = (mean(x)?, mean(y)?);
    let sxx = ss_dev(x, mx)?;
    if sxx.is_zero() {
        return None;
    }
    let beta = s_cross(x, mx, y, my)?.checked_div(sxx)?;
    let alpha = my.checked_sub(beta.checked_mul(mx)?)?;
    let sst = ss_dev(y, my)?;
    let mut sse = Decimal::ZERO;
    for (xi, yi) in x.iter().zip(y) {
        let fitted = alpha.checked_add(beta.checked_mul(*xi)?)?;
        let e = yi.checked_sub(fitted)?;
        sse = sse.checked_add(e.checked_mul(e)?)?;
    }
    let r_squared = if sst.is_zero() {
        Decimal::ONE
    } else {
        Decimal::ONE.checked_sub(sse.checked_div(sst)?)?
    };
    let (residual_stdev, beta_t_stat) = if n >= 3 {
        let s = sse.checked_div(dn(n - 2))?.sqrt()?;
        let se = s.checked_div(sxx.sqrt()?)?;
        (
            s,
            if se.is_zero() {
                None
            } else {
                beta.checked_div(se)
            },
        )
    } else {
        (Decimal::ZERO, None)
    };
    Some(OlsFit {
        alpha,
        beta,
        r_squared,
        residual_stdev,
        beta_t_stat,
    })
}

/// Market beta, the OLS slope of asset returns on market returns: cov(a, m) / var(m).
/// `None` if the lengths differ, n < 2, or the market return has zero variance.
pub fn beta(asset_returns: &[Decimal], market_returns: &[Decimal]) -> Option<Decimal> {
    ols(asset_returns, market_returns).map(|f| f.beta)
}

/// Simple returns r_t = p_t / p_(t-1) - 1. Length n-1 (empty for n < 2); element i is the return
/// from price i to price i+1. An element is `None` when the previous price is zero.
pub fn simple_returns(prices: &[Decimal]) -> Vec<Option<Decimal>> {
    prices
        .windows(2)
        .map(|w| w[1].checked_div(w[0])?.checked_sub(Decimal::ONE))
        .collect()
}

/// Log returns r_t = ln(p_t / p_(t-1)). Length n-1 (empty for n < 2); element i is the return from
/// price i to price i+1. An element is `None` unless both prices are strictly positive.
pub fn log_returns(prices: &[Decimal]) -> Vec<Option<Decimal>> {
    prices
        .windows(2)
        .map(|w| {
            if w[0] <= Decimal::ZERO || w[1] <= Decimal::ZERO {
                return None;
            }
            w[1].checked_div(w[0])?.checked_ln()
        })
        .collect()
}

/// Drop the `None` entries of a return series, keeping order.
pub fn defined(values: &[Option<Decimal>]) -> Vec<Decimal> {
    values.iter().flatten().copied().collect()
}

/// Rolling mean over `period` points; same length as the input, `None` during warmup.
pub fn rolling_mean(x: &[Decimal], period: usize) -> Series {
    rolling(x, period, mean)
}

/// Rolling standard deviation over `period` points with `ddof`; same length as the input,
/// `None` during warmup.
pub fn rolling_stdev(x: &[Decimal], period: usize, ddof: usize) -> Series {
    rolling(x, period, |w| stdev(w, ddof))
}

/// Rolling z-score (x_t - mean) / stdev over the trailing window of `period` points that ends at
/// t and includes it. Population stdev (ddof 0). `None` during warmup or at zero stdev.
/// Invariant: unchanged by shifting and by positive scaling of the series.
pub fn rolling_zscore(x: &[Decimal], period: usize) -> Series {
    (0..x.len())
        .map(|i| {
            if period == 0 || i + 1 < period {
                return None;
            }
            let w = &x[i + 1 - period..=i];
            let sd = stdev(w, 0)?;
            if sd.is_zero() {
                return None;
            }
            x[i].checked_sub(mean(w)?)?.checked_div(sd)
        })
        .collect()
}

fn rolling(x: &[Decimal], period: usize, f: impl Fn(&[Decimal]) -> Option<Decimal>) -> Series {
    (0..x.len())
        .map(|i| {
            if period == 0 || i + 1 < period {
                None
            } else {
                f(&x[i + 1 - period..=i])
            }
        })
        .collect()
}

/// Sample autocorrelation at `lag` (Box and Jenkins):
/// r_k = sum_{t=k}^{n-1} (x_t - m)(x_(t-k) - m) / sum_t (x_t - m)^2.
/// `None` if lag >= n or the series is constant. Lag 0 gives 1.
pub fn autocorrelation(x: &[Decimal], lag: usize) -> Option<Decimal> {
    if lag >= x.len() {
        return None;
    }
    let m = mean(x)?;
    let den = ss_dev(x, m)?;
    if den.is_zero() {
        return None;
    }
    let mut num = Decimal::ZERO;
    for t in lag..x.len() {
        let p = x[t]
            .checked_sub(m)?
            .checked_mul(x[t - lag].checked_sub(m)?)?;
        num = num.checked_add(p)?;
    }
    num.checked_div(den)
}

/// Ljung-Box Q statistic (Ljung and Box 1978): Q = n (n + 2) sum_{k=1}^{h} r_k^2 / (n - k),
/// compared against chi-square with h degrees of freedom. `None` if h = 0, h >= n or the series is
/// constant.
pub fn ljung_box(x: &[Decimal], max_lag: usize) -> Option<Decimal> {
    let n = x.len();
    if max_lag == 0 || max_lag >= n {
        return None;
    }
    let mut acc = Decimal::ZERO;
    for k in 1..=max_lag {
        let r = autocorrelation(x, k)?;
        acc = acc.checked_add(r.checked_mul(r)?.checked_div(dn(n - k))?)?;
    }
    dn(n).checked_mul(dn(n + 2))?.checked_mul(acc)
}

/// Biased (population) skewness g1 = m3 / m2^(3/2), with m_j the j-th central moment (divide by n).
/// `None` if n < 3 or the series is constant.
pub fn skewness(x: &[Decimal]) -> Option<Decimal> {
    if x.len() < 3 {
        return None;
    }
    let (m2, m3, _) = central_moments(x)?;
    if m2.is_zero() {
        return None;
    }
    m3.checked_div(m2.checked_mul(m2.sqrt()?)?)
}

/// Biased (population) excess kurtosis g2 = m4 / m2^2 - 3 (normal data gives 0).
/// `None` if n < 4 or the series is constant.
pub fn excess_kurtosis(x: &[Decimal]) -> Option<Decimal> {
    if x.len() < 4 {
        return None;
    }
    let (m2, _, m4) = central_moments(x)?;
    if m2.is_zero() {
        return None;
    }
    m4.checked_div(m2.checked_mul(m2)?)?
        .checked_sub(Decimal::from(3))
}

fn central_moments(x: &[Decimal]) -> Option<(Decimal, Decimal, Decimal)> {
    let m = mean(x)?;
    let (mut s2, mut s3, mut s4) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    for v in x {
        let d = v.checked_sub(m)?;
        let d2 = d.checked_mul(d)?;
        s2 = s2.checked_add(d2)?;
        s3 = s3.checked_add(d2.checked_mul(d)?)?;
        s4 = s4.checked_add(d2.checked_mul(d2)?)?;
    }
    let n = dn(x.len());
    Some((s2.checked_div(n)?, s3.checked_div(n)?, s4.checked_div(n)?))
}

/// RiskMetrics decay factor for daily data (J.P. Morgan/Reuters, RiskMetrics Technical Document, 1996).
pub const RISKMETRICS_LAMBDA: Decimal = Decimal::from_parts(94, 0, 0, false, 2);

/// EWMA volatility with the RiskMetrics lambda of 0.94. See [`ewma_volatility_with`].
pub fn ewma_volatility(returns: &[Decimal]) -> Series {
    ewma_volatility_with(returns, RISKMETRICS_LAMBDA)
}

/// EWMA volatility (RiskMetrics 1996): s2_t = lambda * s2_(t-1) + (1 - lambda) * r_t^2, seeded with
/// s2_0 = r_0^2. Element t is sqrt(s2_t), the per-period volatility estimate after observing r_t.
/// Same length as the input. All `None` unless 0 < lambda < 1; an element is `None` after overflow.
pub fn ewma_volatility_with(returns: &[Decimal], lambda: Decimal) -> Series {
    let mut out: Series = Vec::with_capacity(returns.len());
    if lambda <= Decimal::ZERO || lambda >= Decimal::ONE {
        out.resize(returns.len(), None);
        return out;
    }
    let one_minus = Decimal::ONE - lambda;
    let mut s2: Option<Decimal> = None;
    for (i, r) in returns.iter().enumerate() {
        let r2 = r.checked_mul(*r);
        s2 = if i == 0 {
            r2
        } else {
            (|| {
                lambda
                    .checked_mul(s2?)?
                    .checked_add(one_minus.checked_mul(r2?)?)
            })()
        };
        out.push(s2.and_then(|v| v.sqrt()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use rust_decimal_macros::dec;

    fn close(a: Decimal, b: Decimal, tol: Decimal) -> bool {
        (a - b).abs() <= tol
    }

    const TOL: Decimal = dec!(0.000000001);

    #[test]
    fn mean_and_variance_known_values() {
        // Wikipedia "Standard deviation" worked example: sigma = 2.
        let x = [
            dec!(2),
            dec!(4),
            dec!(4),
            dec!(4),
            dec!(5),
            dec!(5),
            dec!(7),
            dec!(9),
        ];
        assert_eq!(mean(&x), Some(dec!(5)));
        assert_eq!(variance(&x, 0), Some(dec!(4)));
        assert_eq!(stdev(&x, 0), Some(dec!(2)));
        // sample variance = 32 / 7
        assert!(close(variance(&x, 1).unwrap(), dec!(32) / dec!(7), TOL));
    }

    #[test]
    fn too_few_points_is_none() {
        assert_eq!(mean(&[]), None);
        assert_eq!(variance(&[dec!(1)], 1), None);
        assert_eq!(variance(&[dec!(1)], 0), Some(dec!(0)));
        assert_eq!(stdev(&[], 0), None);
    }

    #[test]
    fn covariance_and_correlation() {
        let x = [dec!(1), dec!(2), dec!(3), dec!(4)];
        let y = [dec!(2), dec!(4), dec!(6), dec!(8)];
        assert_eq!(covariance(&x, &y, 0), Some(dec!(2.5)));
        assert_eq!(
            covariance(&x, &y, 1).map(|c| c.round_dp(9)),
            Some(dec!(3.333333333))
        );
        assert_eq!(correlation(&x, &y), Some(dec!(1)));
        let yneg = [dec!(8), dec!(6), dec!(4), dec!(2)];
        assert_eq!(correlation(&x, &yneg), Some(dec!(-1)));
        assert_eq!(correlation(&x, &y[..3]), None);
        assert_eq!(correlation(&x, &[dec!(5); 4]), None);
        assert_eq!(covariance(&x, &y[..3], 0), None);
    }

    #[test]
    fn ols_perfect_fit() {
        let x = [dec!(1), dec!(2), dec!(3), dec!(4), dec!(5)];
        let y = [dec!(3), dec!(5), dec!(7), dec!(9), dec!(11)]; // 1 + 2x
        let f = ols(&y, &x).unwrap();
        assert_eq!(f.beta, dec!(2));
        assert_eq!(f.alpha, dec!(1));
        assert_eq!(f.r_squared, dec!(1));
        assert_eq!(f.residual_stdev, dec!(0));
        assert_eq!(f.beta_t_stat, None);
        assert_eq!(beta(&y, &x), Some(dec!(2)));
    }

    #[test]
    fn ols_noisy_known_values() {
        // y = [1,3,2,5,4], x = 1..5 : beta = 0.8, alpha = 0.6, SSE = 3.6, SST = 10, R2 = 0.64.
        let x = [dec!(1), dec!(2), dec!(3), dec!(4), dec!(5)];
        let y = [dec!(1), dec!(3), dec!(2), dec!(5), dec!(4)];
        let f = ols(&y, &x).unwrap();
        assert!(close(f.beta, dec!(0.8), TOL));
        assert!(close(f.alpha, dec!(0.6), TOL));
        assert!(close(f.r_squared, dec!(0.64), TOL));
        // s = sqrt(3.6 / 3) = 1.0954451150; se = s / sqrt(10); t = 0.8 / se = 2.3094010768
        assert!(close(f.residual_stdev, dec!(1.095445115), dec!(0.0000001)));
        assert!(close(
            f.beta_t_stat.unwrap(),
            dec!(2.309401077),
            dec!(0.000001)
        ));
    }

    #[test]
    fn ols_degenerate() {
        assert!(ols(&[dec!(1), dec!(2)], &[dec!(3), dec!(3)]).is_none());
        assert!(ols(&[dec!(1)], &[dec!(3)]).is_none());
        let f = ols(&[dec!(1), dec!(3)], &[dec!(0), dec!(1)]).unwrap();
        assert_eq!(
            (f.beta, f.alpha, f.residual_stdev),
            (dec!(2), dec!(1), dec!(0))
        );
        let flat = ols(&[dec!(4), dec!(4), dec!(4)], &[dec!(1), dec!(2), dec!(3)]).unwrap();
        assert_eq!((flat.beta, flat.r_squared), (dec!(0), dec!(1)));
    }

    #[test]
    fn returns_transforms() {
        let p = [dec!(100), dec!(110), dec!(99)];
        let s = simple_returns(&p);
        assert_eq!(s, vec![Some(dec!(0.1)), Some(dec!(-0.1))]);
        let l = log_returns(&p);
        // ln(1.1) = 0.0953101798043
        assert!(close(l[0].unwrap(), dec!(0.0953101798), dec!(0.000000001)));
        assert!(close(l[1].unwrap(), dec!(-0.1053605157), dec!(0.000000001)));
        assert!(simple_returns(&[dec!(1)]).is_empty());
        assert_eq!(simple_returns(&[dec!(0), dec!(1)]), vec![None]);
        assert_eq!(log_returns(&[dec!(0), dec!(1)]), vec![None]);
        assert_eq!(log_returns(&[dec!(1), dec!(-1)]), vec![None]);
        assert_eq!(
            defined(&[Some(dec!(1)), None, Some(dec!(2))]),
            vec![dec!(1), dec!(2)]
        );
    }

    #[test]
    fn rolling_warmup_and_values() {
        let x = [dec!(1), dec!(2), dec!(3), dec!(4)];
        assert_eq!(
            rolling_mean(&x, 2),
            vec![None, Some(dec!(1.5)), Some(dec!(2.5)), Some(dec!(3.5))]
        );
        assert_eq!(rolling_mean(&x, 0), vec![None; 4]);
        assert_eq!(rolling_mean(&x, 5), vec![None; 4]);
        let sd = rolling_stdev(&x, 2, 0);
        assert_eq!(
            sd,
            vec![None, Some(dec!(0.5)), Some(dec!(0.5)), Some(dec!(0.5))]
        );
        let z = rolling_zscore(&x, 2);
        assert_eq!(z, vec![None, Some(dec!(1)), Some(dec!(1)), Some(dec!(1))]);
        assert_eq!(rolling_zscore(&[dec!(3); 4], 2), vec![None; 4]);
    }

    #[test]
    fn autocorrelation_known() {
        // x = [1,2,3,4,5]: m = 3, SST = 10, lag1 num = (-1)(-2)... compute: t=1..4
        // (2-3)(1-3)=2, (3-3)(2-3)=0, (4-3)(3-3)=0, (5-3)(4-3)=2 => 4/10.
        let x = [dec!(1), dec!(2), dec!(3), dec!(4), dec!(5)];
        assert_eq!(autocorrelation(&x, 0), Some(dec!(1)));
        assert_eq!(autocorrelation(&x, 1), Some(dec!(0.4)));
        assert_eq!(autocorrelation(&x, 5), None);
        assert_eq!(autocorrelation(&[dec!(2); 4], 1), None);
        // Alternating series has strongly negative lag-1 autocorrelation.
        let alt = [dec!(1), dec!(-1), dec!(1), dec!(-1), dec!(1), dec!(-1)];
        assert!(autocorrelation(&alt, 1).unwrap() < dec!(-0.8));
    }

    #[test]
    fn ljung_box_known() {
        // n = 5, r1 = 0.4: Q(1) = 5 * 7 * 0.16 / 4 = 1.4
        let x = [dec!(1), dec!(2), dec!(3), dec!(4), dec!(5)];
        assert!(close(ljung_box(&x, 1).unwrap(), dec!(1.4), TOL));
        assert_eq!(ljung_box(&x, 0), None);
        assert_eq!(ljung_box(&x, 5), None);
        assert!(ljung_box(&x, 2).unwrap() > dec!(1.4));
    }

    #[test]
    fn skew_and_kurtosis() {
        let sym = [dec!(1), dec!(2), dec!(3), dec!(4), dec!(5)];
        assert_eq!(skewness(&sym), Some(dec!(0)));
        // m2 = 2, m4 = (16+1+0+1+16)/5 = 6.8 => 6.8/4 - 3 = -1.3
        assert!(close(excess_kurtosis(&sym).unwrap(), dec!(-1.3), TOL));
        // right skew
        let r = [dec!(1), dec!(1), dec!(1), dec!(10)];
        assert!(skewness(&r).unwrap() > dec!(0));
        assert_eq!(skewness(&[dec!(1), dec!(2)]), None);
        assert_eq!(excess_kurtosis(&[dec!(2); 5]), None);
    }

    #[test]
    fn ewma_riskmetrics() {
        let r = [dec!(0.01), dec!(-0.02), dec!(0.03)];
        let v = ewma_volatility(&r);
        assert_eq!(v[0], Some(dec!(0.01)));
        // s2_1 = 0.94 * 0.0001 + 0.06 * 0.0004 = 0.000118
        assert!(close(v[1].unwrap(), dec!(0.000118).sqrt().unwrap(), TOL));
        // s2_2 = 0.94 * 0.000118 + 0.06 * 0.0009 = 0.00016492
        assert!(close(v[2].unwrap(), dec!(0.00016492).sqrt().unwrap(), TOL));
        assert_eq!(ewma_volatility_with(&r, dec!(1)), vec![None; 3]);
        assert_eq!(ewma_volatility(&[]), Vec::<Option<Decimal>>::new());
    }

    fn dec_vec(min: usize, max: usize) -> impl Strategy<Value = Vec<Decimal>> {
        proptest::collection::vec(
            (-100_000i64..100_000).prop_map(|v| Decimal::new(v, 2)),
            min..max,
        )
    }

    proptest! {
        #[test]
        fn prop_variance_non_negative(x in dec_vec(2, 40)) {
            prop_assert!(variance(&x, 0).unwrap() >= Decimal::ZERO);
            prop_assert!(variance(&x, 1).unwrap() >= Decimal::ZERO);
        }

        #[test]
        fn prop_correlation_in_unit_interval(x in dec_vec(3, 30), y in dec_vec(3, 30)) {
            let n = x.len().min(y.len());
            if let Some(r) = correlation(&x[..n], &y[..n]) {
                prop_assert!((Decimal::NEGATIVE_ONE..=Decimal::ONE).contains(&r));
            }
        }

        #[test]
        fn prop_zscore_shift_scale_invariant(
            x in dec_vec(4, 30), shift in -1000i64..1000, scale in 1i64..50, period in 2usize..6
        ) {
            let (sh, sc) = (Decimal::from(shift), Decimal::from(scale));
            let y: Vec<Decimal> = x.iter().map(|v| *v * sc + sh).collect();
            let (zx, zy) = (rolling_zscore(&x, period), rolling_zscore(&y, period));
            for (a, b) in zx.iter().zip(&zy) {
                match (a, b) {
                    (Some(a), Some(b)) => prop_assert!((*a - *b).abs() < dec!(0.0000001)),
                    (None, None) => {}
                    _ => prop_assert!(false, "definedness differs"),
                }
            }
        }
    }
}
