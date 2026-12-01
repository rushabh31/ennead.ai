//! Time-series statistics for mean reversion and pairs work: variance ratio, Hurst exponent,
//! Augmented Dickey-Fuller, Engle-Granger cointegration, Ornstein-Uhlenbeck half-life, a Kalman
//! dynamic hedge ratio, a local-level Kalman smoother and a GARCH(1,1) variance filter.
//!
//! Conventions: `Decimal` only, inputs oldest first, checked arithmetic (overflow gives `None`),
//! no panics on data, deterministic, no wall clock. Private mean/OLS/solver helpers live in this
//! file on purpose so the module has no dependency on `stats::descriptive`.
#![allow(clippy::needless_range_loop)]

use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, MathematicalOps};

type D = Decimal;

// ---------------------------------------------------------------------------------------------
// Critical values
// ---------------------------------------------------------------------------------------------

/// Significance level for the unit-root and cointegration critical values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdfLevel {
    /// 1% level.
    One,
    /// 5% level.
    Five,
    /// 10% level.
    Ten,
}

/// MacKinnon (1994/2010) asymptotic 1% critical value, ADF with constant, no trend.
pub const ADF_CRIT_1: Decimal = Decimal::from_parts(34336, 0, 0, true, 4);
/// MacKinnon (1994/2010) asymptotic 5% critical value, ADF with constant, no trend.
pub const ADF_CRIT_5: Decimal = Decimal::from_parts(28627, 0, 0, true, 4);
/// MacKinnon (1994/2010) asymptotic 10% critical value, ADF with constant, no trend.
pub const ADF_CRIT_10: Decimal = Decimal::from_parts(25674, 0, 0, true, 4);

/// MacKinnon (1991/2010) asymptotic 1% Engle-Granger critical value, 2 variables, constant in the
/// cointegrating regression. These differ from plain ADF values because the residuals are estimated.
pub const EG2_CRIT_1: Decimal = Decimal::from_parts(39001, 0, 0, true, 4);
/// MacKinnon asymptotic 5% Engle-Granger critical value, 2 variables, constant.
pub const EG2_CRIT_5: Decimal = Decimal::from_parts(33377, 0, 0, true, 4);
/// MacKinnon asymptotic 10% Engle-Granger critical value, 2 variables, constant.
pub const EG2_CRIT_10: Decimal = Decimal::from_parts(30462, 0, 0, true, 4);

/// Plain ADF (constant only) critical value for `level`. Source: MacKinnon (1994, 2010).
pub fn adf_critical_value(level: AdfLevel) -> Decimal {
    match level {
        AdfLevel::One => ADF_CRIT_1,
        AdfLevel::Five => ADF_CRIT_5,
        AdfLevel::Ten => ADF_CRIT_10,
    }
}

/// Engle-Granger (2 variables) critical value for `level`. Source: MacKinnon (1991, 2010).
pub fn eg_critical_value(level: AdfLevel) -> Decimal {
    match level {
        AdfLevel::One => EG2_CRIT_1,
        AdfLevel::Five => EG2_CRIT_5,
        AdfLevel::Ten => EG2_CRIT_10,
    }
}

/// True when the ADF t-statistic is below the constant-only critical value, i.e. the unit-root
/// null is rejected at `level`. Uses asymptotic values, so small samples over-reject somewhat.
pub fn adf_rejects_unit_root(stat: Decimal, level: AdfLevel) -> bool {
    stat < adf_critical_value(level)
}

/// True when an Engle-Granger residual ADF statistic rejects "no cointegration" at `level`.
pub fn engle_granger_rejects(stat: Decimal, level: AdfLevel) -> bool {
    stat < eg_critical_value(level)
}

// ---------------------------------------------------------------------------------------------
// Private numeric helpers
// ---------------------------------------------------------------------------------------------

fn mean(v: &[D]) -> Option<D> {
    if v.is_empty() {
        return None;
    }
    let mut s = D::ZERO;
    for x in v {
        s = s.checked_add(*x)?;
    }
    s.checked_div(D::from(v.len()))
}

/// Gauss-Jordan inverse with partial pivoting. `None` when singular (pivot negligible relative
/// to the largest matrix entry) or on overflow.
fn invert(m: &[Vec<D>]) -> Option<Vec<Vec<D>>> {
    let k = m.len();
    if k == 0 || m.iter().any(|r| r.len() != k) {
        return None;
    }
    let mut scale = D::ZERO;
    for r in m {
        for x in r {
            scale = scale.max(x.abs());
        }
    }
    let tol = scale.checked_mul(D::new(1, 18))?;
    if scale.is_zero() {
        return None;
    }
    let mut aug: Vec<Vec<D>> = Vec::with_capacity(k);
    for (i, r) in m.iter().enumerate() {
        let mut row = r.clone();
        for j in 0..k {
            row.push(if i == j { D::ONE } else { D::ZERO });
        }
        aug.push(row);
    }
    for col in 0..k {
        let mut best = col;
        for r in col + 1..k {
            if aug[r][col].abs() > aug[best][col].abs() {
                best = r;
            }
        }
        if aug[best][col].abs() <= tol {
            return None;
        }
        aug.swap(col, best);
        let piv = aug[col][col];
        for j in 0..2 * k {
            aug[col][j] = aug[col][j].checked_div(piv)?;
        }
        let prow = aug[col].clone();
        for i in 0..k {
            if i == col {
                continue;
            }
            let f = aug[i][col];
            if f.is_zero() {
                continue;
            }
            for j in 0..2 * k {
                aug[i][j] = aug[i][j].checked_sub(f.checked_mul(prow[j])?)?;
            }
        }
    }
    Some(aug.into_iter().map(|r| r[k..].to_vec()).collect())
}

struct Ols {
    coef: Vec<D>,
    se: Vec<D>,
    resid: Vec<D>,
}

/// Ordinary least squares `y = X b + e`. `rows[i]` is the regressor row of observation `i`.
/// Solves the normal equations by Gauss-Jordan elimination with partial pivoting.
fn ols(rows: &[Vec<D>], y: &[D]) -> Option<Ols> {
    let nobs = rows.len();
    if nobs == 0 || nobs != y.len() {
        return None;
    }
    let k = rows[0].len();
    if k == 0 || nobs <= k || rows.iter().any(|r| r.len() != k) {
        return None;
    }
    let mut xtx = vec![vec![D::ZERO; k]; k];
    let mut xty = vec![D::ZERO; k];
    for (row, yi) in rows.iter().zip(y) {
        for a in 0..k {
            xty[a] = xty[a].checked_add(row[a].checked_mul(*yi)?)?;
            for b in 0..k {
                xtx[a][b] = xtx[a][b].checked_add(row[a].checked_mul(row[b])?)?;
            }
        }
    }
    let inv = invert(&xtx)?;
    let mut coef = vec![D::ZERO; k];
    for a in 0..k {
        for b in 0..k {
            coef[a] = coef[a].checked_add(inv[a][b].checked_mul(xty[b])?)?;
        }
    }
    let mut resid = Vec::with_capacity(nobs);
    let mut ssr = D::ZERO;
    for (row, yi) in rows.iter().zip(y) {
        let mut fit = D::ZERO;
        for a in 0..k {
            fit = fit.checked_add(coef[a].checked_mul(row[a])?)?;
        }
        let e = yi.checked_sub(fit)?;
        ssr = ssr.checked_add(e.checked_mul(e)?)?;
        resid.push(e);
    }
    let sigma2 = ssr.checked_div(D::from(nobs - k))?;
    let mut se = Vec::with_capacity(k);
    for a in 0..k {
        se.push(sigma2.checked_mul(inv[a][a])?.sqrt()?);
    }
    Some(Ols { coef, se, resid })
}

fn ln_prices(prices: &[D]) -> Option<Vec<D>> {
    let mut out = Vec::with_capacity(prices.len());
    for p in prices {
        if *p <= D::ZERO {
            return None;
        }
        out.push(p.checked_ln()?);
    }
    Some(out)
}

// ---------------------------------------------------------------------------------------------
// Variance ratio
// ---------------------------------------------------------------------------------------------

/// Lo-MacKinlay variance ratio result.
#[derive(Debug, Clone, PartialEq)]
pub struct VarianceRatio {
    /// Aggregation horizon `q`.
    pub q: usize,
    /// `VR(q)`; 1 for a random walk, below 1 for mean reversion, above 1 for momentum.
    pub vr: Decimal,
    /// Homoskedastic z-statistic, asymptotically N(0,1) under the random-walk null.
    pub z: Decimal,
    /// Heteroskedasticity-robust z*-statistic.
    pub z_robust: Decimal,
    /// Number of one-period log returns used (`n`).
    pub nobs: usize,
}

/// Lo and MacKinlay (1988), "Stock Market Prices Do Not Follow Random Walks", RFS 1(1).
///
/// With log prices `p_0..p_n`, returns `r_t = p_t - p_{t-1}` and drift `mu = (p_n - p_0)/n`:
/// `s_a = sum (r_t - mu)^2 / (n-1)`, `s_c(q) = sum_{t=q..n} (p_t - p_{t-q} - q mu)^2 / m` with
/// `m = q (n-q+1)(1 - q/n)`, `VR(q) = s_c / s_a`.
/// `z = (VR-1)/sqrt(phi)`, `phi = 2(2q-1)(q-1)/(3qn)`.
/// `z* = (VR-1)/sqrt(theta)`, `theta = sum_{j=1..q-1} [2(q-j)/q]^2 delta_j`,
/// `delta_j = sum_{t=j+1..n} (r_t-mu)^2 (r_{t-j}-mu)^2 / [sum (r_t-mu)^2]^2`.
///
/// `prices` must all be > 0, `q >= 2` and `prices.len() > q + 1`; otherwise `None`.
pub fn variance_ratio(prices: &[Decimal], q: usize) -> Option<VarianceRatio> {
    if q < 2 || prices.len() < q + 2 {
        return None;
    }
    let p = ln_prices(prices)?;
    let n = p.len() - 1;
    let nd = D::from(n);
    let qd = D::from(q);
    let mu = p[n].checked_sub(p[0])?.checked_div(nd)?;
    let mut r = Vec::with_capacity(n);
    for t in 1..=n {
        r.push(p[t].checked_sub(p[t - 1])?.checked_sub(mu)?);
    }
    let mut d = Vec::with_capacity(n); // squared demeaned returns
    let mut ssum = D::ZERO;
    for x in &r {
        let sq = x.checked_mul(*x)?;
        ssum = ssum.checked_add(sq)?;
        d.push(sq);
    }
    let sigma_a = ssum.checked_div(D::from(n - 1))?;
    let qmu = qd.checked_mul(mu)?;
    let mut csum = D::ZERO;
    for t in q..=n {
        let x = p[t].checked_sub(p[t - q])?.checked_sub(qmu)?;
        csum = csum.checked_add(x.checked_mul(x)?)?;
    }
    let m = qd
        .checked_mul(D::from(n - q + 1))?
        .checked_mul(D::from(n - q))?
        .checked_div(nd)?;
    let sigma_c = csum.checked_div(m)?;
    let vr = sigma_c.checked_div(sigma_a)?;
    let vr_m1 = vr.checked_sub(D::ONE)?;

    let phi = D::from(2)
        .checked_mul(D::from(2 * q - 1))?
        .checked_mul(D::from(q - 1))?
        .checked_div(D::from(3).checked_mul(qd)?.checked_mul(nd)?)?;
    let z = vr_m1.checked_div(phi.sqrt()?)?;

    let denom = ssum.checked_mul(ssum)?;
    let mut theta = D::ZERO;
    for j in 1..q {
        let mut num = D::ZERO;
        for t in j..n {
            num = num.checked_add(d[t].checked_mul(d[t - j])?)?;
        }
        let delta = num.checked_div(denom)?;
        let w = D::from(2 * (q - j)).checked_div(qd)?;
        theta = theta.checked_add(w.checked_mul(w)?.checked_mul(delta)?)?;
    }
    let z_robust = vr_m1.checked_div(theta.sqrt()?)?;
    Some(VarianceRatio {
        q,
        vr,
        z,
        z_robust,
        nobs: n,
    })
}

// ---------------------------------------------------------------------------------------------
// Hurst exponent
// ---------------------------------------------------------------------------------------------

/// Hurst exponent by rescaled-range analysis on a series of *increments* (returns).
///
/// Hurst (1951). For each chunk size `s` in {8, 16, 32, ...} up to `n/2`, split the series into
/// `floor(n/s)` non-overlapping chunks; per chunk `R/S = (max Z - min Z) / sd`, where `Z_k` is the
/// cumulative sum of mean-deviations and `sd` the population standard deviation. Average `R/S`
/// over chunks, then `H` is the OLS slope of `ln(R/S)` on `ln(s)`.
///
/// `H < 0.5` anti-persistent (mean reverting), `0.5` random, `> 0.5` trending.
/// Small samples are biased upward: for iid noise `E[R/S]` exceeds `s^0.5` (Anis and Lloyd, 1976,
/// Biometrika 63), so expect roughly 0.55-0.6 for white noise at a few hundred points. Compare
/// against that, not against exactly 0.5. Returns `None` with fewer than 3 chunk sizes
/// (needs `n >= 64`) or a degenerate (constant) series.
pub fn hurst_exponent(increments: &[Decimal]) -> Option<Decimal> {
    let n = increments.len();
    let mut xs = Vec::new(); // ln size
    let mut ys = Vec::new(); // ln avg R/S
    let mut size = 8usize;
    while size <= n / 2 {
        let chunks = n / size;
        let mut total = D::ZERO;
        let mut used = 0usize;
        for c in 0..chunks {
            let w = &increments[c * size..(c + 1) * size];
            let mu = mean(w)?;
            let mut z = D::ZERO;
            let (mut zmax, mut zmin) = (D::ZERO, D::ZERO);
            let mut ss = D::ZERO;
            for x in w {
                let dv = x.checked_sub(mu)?;
                z = z.checked_add(dv)?;
                zmax = zmax.max(z);
                zmin = zmin.min(z);
                ss = ss.checked_add(dv.checked_mul(dv)?)?;
            }
            let sd = ss.checked_div(D::from(size))?.sqrt()?;
            if sd.is_zero() {
                continue;
            }
            total = total.checked_add(zmax.checked_sub(zmin)?.checked_div(sd)?)?;
            used += 1;
        }
        if used > 0 {
            let avg = total.checked_div(D::from(used))?;
            if avg > D::ZERO {
                xs.push(D::from(size).checked_ln()?);
                ys.push(avg.checked_ln()?);
            }
        }
        size *= 2;
    }
    if xs.len() < 3 {
        return None;
    }
    let rows: Vec<Vec<D>> = xs.iter().map(|x| vec![D::ONE, *x]).collect();
    Some(ols(&rows, &ys)?.coef[1])
}

/// [`hurst_exponent`] applied to the one-period log returns of a price series (all prices > 0).
pub fn hurst_exponent_of_prices(prices: &[Decimal]) -> Option<Decimal> {
    let p = ln_prices(prices)?;
    let mut r = Vec::with_capacity(p.len().saturating_sub(1));
    for w in p.windows(2) {
        r.push(w[1].checked_sub(w[0])?);
    }
    hurst_exponent(&r)
}

// ---------------------------------------------------------------------------------------------
// Augmented Dickey-Fuller
// ---------------------------------------------------------------------------------------------

/// ADF regression output.
#[derive(Debug, Clone, PartialEq)]
pub struct AdfResult {
    /// t-statistic of `gamma` (`gamma / stderr`); compare with [`adf_critical_value`].
    pub stat: Decimal,
    /// Coefficient on `y_{t-1}`.
    pub gamma: Decimal,
    /// Standard error of `gamma`.
    pub stderr: Decimal,
    /// Number of lagged-difference terms `p`.
    pub lags: usize,
    /// Observations in the regression (`n - 1 - p`).
    pub nobs: usize,
}

/// Schwert (1989) rule of thumb for the ADF lag count: `floor(12 (n/100)^(1/4))`.
/// Falls back to 0 if the power cannot be computed.
pub fn schwert_lags(n: usize) -> usize {
    let ratio = match D::from(n).checked_div(D::from(100)) {
        Some(r) if r > D::ZERO => r,
        _ => return 0,
    };
    let quarter = D::new(25, 2);
    ratio
        .checked_powd(quarter)
        .and_then(|v| v.checked_mul(D::from(12)))
        .and_then(|v| v.floor().to_usize())
        .unwrap_or(0)
}

fn adf_core(y: &[D], lags: usize, constant: bool) -> Option<AdfResult> {
    let n = y.len();
    if n < lags + 3 {
        return None;
    }
    let mut dy = Vec::with_capacity(n - 1);
    for w in y.windows(2) {
        dy.push(w[1].checked_sub(w[0])?);
    }
    let mut rows = Vec::new();
    let mut dep = Vec::new();
    for t in lags + 1..n {
        let mut row = Vec::with_capacity(lags + 2);
        if constant {
            row.push(D::ONE);
        }
        row.push(y[t - 1]);
        for i in 1..=lags {
            row.push(dy[t - 1 - i]);
        }
        rows.push(row);
        dep.push(dy[t - 1]);
    }
    let fit = ols(&rows, &dep)?;
    let gi = usize::from(constant);
    let gamma = fit.coef[gi];
    let stderr = fit.se[gi];
    let stat = gamma.checked_div(stderr)?;
    Some(AdfResult {
        stat,
        gamma,
        stderr,
        lags,
        nobs: rows.len(),
    })
}

/// Augmented Dickey-Fuller test with a constant (no trend). Dickey and Fuller (1979); Said and
/// Dickey (1984).
///
/// Regression: `dy_t = alpha + gamma y_{t-1} + sum_{i=1..p} phi_i dy_{t-i} + e_t`; the statistic is
/// `gamma / se(gamma)`. Reject the unit root when it is below [`ADF_CRIT_5`] etc. (see
/// [`adf_rejects_unit_root`]). `None` if the series is too short (needs more observations than
/// `p + 2` regressors) or the normal equations are singular (e.g. a constant series).
pub fn adf_test(y: &[Decimal], lags: usize) -> Option<AdfResult> {
    adf_core(y, lags, true)
}

/// ADF without a constant: `dy_t = gamma y_{t-1} + sum phi_i dy_{t-i} + e_t`. This is the second
/// step of Engle-Granger, because OLS residuals have mean zero by construction.
pub fn adf_test_no_constant(y: &[Decimal], lags: usize) -> Option<AdfResult> {
    adf_core(y, lags, false)
}

// ---------------------------------------------------------------------------------------------
// Engle-Granger cointegration
// ---------------------------------------------------------------------------------------------

/// Engle-Granger two-step result.
#[derive(Debug, Clone, PartialEq)]
pub struct Cointegration {
    /// Slope `beta` of `y = alpha + beta x`.
    pub hedge_ratio: Decimal,
    /// Intercept `alpha`.
    pub intercept: Decimal,
    /// ADF (no constant) on the residuals. Compare with [`eg_critical_value`], not plain ADF values.
    pub adf: AdfResult,
    /// `y - beta x - alpha`, same length as the inputs.
    pub spread: Vec<Decimal>,
}

/// Engle and Granger (1987), "Co-integration and Error Correction", Econometrica 55(2).
///
/// Step 1: OLS `y_t = alpha + beta x_t + u_t`. Step 2: ADF on `u_t` with `lags` lagged differences
/// and no constant (the residuals have zero mean). Because `u_t` is estimated, use the MacKinnon
/// Engle-Granger critical values ([`EG2_CRIT_5`] etc., via [`engle_granger_rejects`]), which are
/// more negative than plain ADF values. `None` if lengths differ, `x` is constant or inputs are short.
pub fn engle_granger(y: &[Decimal], x: &[Decimal], lags: usize) -> Option<Cointegration> {
    if y.len() != x.len() {
        return None;
    }
    let rows: Vec<Vec<D>> = x.iter().map(|v| vec![D::ONE, *v]).collect();
    let fit = ols(&rows, y)?;
    let adf = adf_test_no_constant(&fit.resid, lags)?;
    Some(Cointegration {
        intercept: fit.coef[0],
        hedge_ratio: fit.coef[1],
        adf,
        spread: fit.resid,
    })
}

// ---------------------------------------------------------------------------------------------
// Ornstein-Uhlenbeck half-life
// ---------------------------------------------------------------------------------------------

/// Mean-reversion speed `lambda` from regressing `ds_t = a + lambda s_{t-1} + e_t`.
pub fn ou_lambda(spread: &[Decimal]) -> Option<Decimal> {
    if spread.len() < 4 {
        return None;
    }
    let mut rows = Vec::with_capacity(spread.len() - 1);
    let mut dep = Vec::with_capacity(spread.len() - 1);
    for w in spread.windows(2) {
        rows.push(vec![D::ONE, w[0]]);
        dep.push(w[1].checked_sub(w[0])?);
    }
    Some(ols(&rows, &dep)?.coef[1])
}

/// Ornstein-Uhlenbeck half-life in observation periods (Uhlenbeck and Ornstein, 1930; applied
/// as in Chan, "Algorithmic Trading", 2013, ch. 2).
///
/// Regress `ds_t = a + lambda s_{t-1} + e`; `half_life = -ln(2) / lambda` when `lambda < 0`,
/// otherwise `None` (no mean reversion). Uses the discrete-time slope `lambda = phi - 1`, so it
/// slightly exceeds `-ln 2 / ln(phi)` for the same AR(1).
pub fn ou_half_life(spread: &[Decimal]) -> Option<Decimal> {
    let lambda = ou_lambda(spread)?;
    if lambda >= D::ZERO {
        return None;
    }
    D::from(2)
        .checked_ln()?
        .checked_div(lambda)?
        .checked_mul(D::NEGATIVE_ONE)
}

// ---------------------------------------------------------------------------------------------
// Kalman filters
// ---------------------------------------------------------------------------------------------

/// One step of the dynamic hedge-ratio Kalman filter.
#[derive(Debug, Clone, PartialEq)]
pub struct KalmanStep {
    /// Filtered hedge ratio after seeing this observation.
    pub beta: Decimal,
    /// Filtered intercept.
    pub alpha: Decimal,
    /// One-step-ahead forecast error `y_t - (beta_{t-1} x_t + alpha_{t-1})`.
    pub forecast_error: Decimal,
    /// Forecast error variance `Q_t = H R H' + Ve`. Trade on `forecast_error / sqrt(Q_t)`.
    pub forecast_var: Decimal,
}

/// Kalman filter for a time-varying hedge ratio, after Chan, "Algorithmic Trading" (2013) ch. 3
/// (and Kalman, 1960).
///
/// State `[beta, alpha]` follows a random walk with covariance `Vw = delta/(1-delta) I`;
/// observation `y_t = beta x_t + alpha + v_t`, `Var(v) = ve`, `H = [x_t, 1]`. Per step:
/// `R = P + Vw`, `e = y - H s`, `Q = H R H' + ve`, `K = R H' / Q`, `s += K e`, `P = R - K H R`.
/// State and covariance start at zero as in Chan. `delta` must be in (0,1), `ve > 0`, lengths equal.
pub fn kalman_hedge_ratio(
    y: &[Decimal],
    x: &[Decimal],
    delta: Decimal,
    ve: Decimal,
) -> Option<Vec<KalmanStep>> {
    if y.len() != x.len() || delta <= D::ZERO || delta >= D::ONE || ve <= D::ZERO {
        return None;
    }
    let vw = delta.checked_div(D::ONE.checked_sub(delta)?)?;
    let (mut b, mut a) = (D::ZERO, D::ZERO);
    let (mut p00, mut p01, mut p11) = (D::ZERO, D::ZERO, D::ZERO);
    let mut out = Vec::with_capacity(y.len());
    for (yt, xt) in y.iter().zip(x) {
        let r00 = p00.checked_add(vw)?;
        let r01 = p01;
        let r11 = p11.checked_add(vw)?;
        let e = yt.checked_sub(b.checked_mul(*xt)?.checked_add(a)?)?;
        // R H' (H = [x, 1]) and H R
        let h0 = r00.checked_mul(*xt)?.checked_add(r01)?;
        let h1 = r01.checked_mul(*xt)?.checked_add(r11)?;
        let q = xt.checked_mul(h0)?.checked_add(h1)?.checked_add(ve)?;
        if q <= D::ZERO {
            return None;
        }
        let k0 = h0.checked_div(q)?;
        let k1 = h1.checked_div(q)?;
        b = b.checked_add(k0.checked_mul(e)?)?;
        a = a.checked_add(k1.checked_mul(e)?)?;
        p00 = r00.checked_sub(k0.checked_mul(h0)?)?;
        p01 = r01.checked_sub(k0.checked_mul(h1)?)?;
        p11 = r11.checked_sub(k1.checked_mul(h1)?)?;
        out.push(KalmanStep {
            beta: b,
            alpha: a,
            forecast_error: e,
            forecast_var: q,
        });
    }
    Some(out)
}

/// Local-level (random walk plus noise) Kalman filter and Rauch-Tung-Striebel smoother.
/// Durbin and Koopman, "Time Series Analysis by State Space Methods" (2012), ch. 2.
///
/// `mu_t = mu_{t-1} + w` with `Var(w) = q_var`; `y_t = mu_t + v` with `Var(v) = r_var`.
/// Initial state is `y_0` with variance `r_var + q_var`. Forward: `P- = P + q`, `K = P-/(P- + r)`,
/// `a = a- + K (y - a-)`, `P = (1-K) P-`. Backward: `C = P_t / P-_{t+1}`,
/// `s_t = a_t + C (s_{t+1} - a-_{t+1})`. Returns the smoothed level, same length as `y`.
/// Both variances must be > 0.
pub fn kalman_smooth_local_level(
    y: &[Decimal],
    q_var: Decimal,
    r_var: Decimal,
) -> Option<Vec<Decimal>> {
    if y.is_empty() || q_var <= D::ZERO || r_var <= D::ZERO {
        return None;
    }
    let n = y.len();
    let mut a_f = Vec::with_capacity(n); // filtered
    let mut p_f = Vec::with_capacity(n);
    let mut a_p = Vec::with_capacity(n); // predicted
    let mut p_p = Vec::with_capacity(n);
    let mut a = y[0];
    let mut p = r_var.checked_add(q_var)?;
    for (t, yt) in y.iter().enumerate() {
        let (ap, pp) = if t == 0 {
            (a, p)
        } else {
            (a, p.checked_add(q_var)?)
        };
        let k = pp.checked_div(pp.checked_add(r_var)?)?;
        a = ap.checked_add(k.checked_mul(yt.checked_sub(ap)?)?)?;
        p = D::ONE.checked_sub(k)?.checked_mul(pp)?;
        a_p.push(ap);
        p_p.push(pp);
        a_f.push(a);
        p_f.push(p);
    }
    let mut s = a_f.clone();
    for t in (0..n - 1).rev() {
        let c = p_f[t].checked_div(p_p[t + 1])?;
        s[t] = a_f[t].checked_add(c.checked_mul(s[t + 1].checked_sub(a_p[t + 1])?)?)?;
    }
    Some(s)
}

// ---------------------------------------------------------------------------------------------
// GARCH(1,1) filter
// ---------------------------------------------------------------------------------------------

/// GARCH(1,1) conditional-variance *filter* (no fitting). Bollerslev (1986), "Generalized
/// Autoregressive Conditional Heteroskedasticity", J. Econometrics 31.
///
/// `sigma2_0 = omega / (1 - alpha - beta)` (unconditional variance),
/// `sigma2_{t+1} = omega + alpha r_t^2 + beta sigma2_t`. Output has the same length as `returns`;
/// element `t` is the variance forecast for `r_t` made with returns up to `t-1`.
/// `None` if `omega <= 0`, `alpha < 0`, `beta < 0`, `alpha + beta >= 1` or on overflow.
pub fn garch11_filter(
    omega: Decimal,
    alpha: Decimal,
    beta: Decimal,
    returns: &[Decimal],
) -> Option<Vec<Decimal>> {
    if omega <= D::ZERO || alpha < D::ZERO || beta < D::ZERO {
        return None;
    }
    let persistence = alpha.checked_add(beta)?;
    if persistence >= D::ONE {
        return None;
    }
    let mut s2 = omega.checked_div(D::ONE.checked_sub(persistence)?)?;
    let mut out = Vec::with_capacity(returns.len());
    for r in returns {
        out.push(s2);
        s2 = omega
            .checked_add(alpha.checked_mul(r.checked_mul(*r)?)?)?
            .checked_add(beta.checked_mul(s2)?)?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use rust_decimal_macros::dec;

    /// Fixed integer LCG (Knuth MMIX constants); no `rand`.
    struct Lcg(u64);
    impl Lcg {
        fn next_u(&mut self) -> i64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((self.0 >> 33) % 2001) as i64 - 1000
        }
        /// Sum of three uniforms in (-1,1): bell-shaped, variance 1, range (-3,3).
        fn noise(&mut self) -> D {
            let s = self.next_u() + self.next_u() + self.next_u();
            D::new(s, 3)
        }
    }

    fn ar1(phi: D, n: usize, seed: u64) -> Vec<D> {
        let mut g = Lcg(seed);
        let mut x = D::ZERO;
        let mut out = Vec::with_capacity(n);
        for i in 0..n + 50 {
            x = phi * x + g.noise();
            if i >= 50 {
                out.push(x);
            }
        }
        out
    }

    fn random_walk(n: usize, seed: u64) -> Vec<D> {
        let mut g = Lcg(seed);
        let mut x = D::ZERO;
        (0..n)
            .map(|_| {
                x += g.noise();
                x
            })
            .collect()
    }

    /// Prices `exp(4.6 + level * 0.01)` from a level series.
    fn to_prices(levels: &[D]) -> Vec<D> {
        levels
            .iter()
            .map(|l| (dec!(4.6) + *l * dec!(0.01)).exp())
            .collect()
    }

    #[test]
    fn invert_known_matrix_and_singular() {
        let m = vec![vec![dec!(4), dec!(7)], vec![dec!(2), dec!(6)]];
        let inv = invert(&m).unwrap();
        assert_eq!(inv[0][0], dec!(0.6));
        assert_eq!(inv[0][1], dec!(-0.7));
        assert_eq!(inv[1][0], dec!(-0.2));
        assert_eq!(inv[1][1], dec!(0.4));
        let sing = vec![vec![dec!(1), dec!(2)], vec![dec!(2), dec!(4)]];
        assert!(invert(&sing).is_none());
        assert!(invert(&[]).is_none());
    }

    #[test]
    fn ols_recovers_exact_line() {
        let rows: Vec<Vec<D>> = (0..10).map(|i| vec![D::ONE, D::from(i)]).collect();
        let y: Vec<D> = (0..10).map(|i| dec!(3) + dec!(2) * D::from(i)).collect();
        let f = ols(&rows, &y).unwrap();
        assert!((f.coef[0] - dec!(3)).abs() < dec!(0.000000001));
        assert!((f.coef[1] - dec!(2)).abs() < dec!(0.000000001));
    }

    #[test]
    fn adf_rejects_for_mean_reverting_ar1() {
        let y = ar1(dec!(0.5), 300, 7);
        let r = adf_test(&y, 1).unwrap();
        assert!(r.stat < ADF_CRIT_5, "stat {}", r.stat);
        assert!(adf_rejects_unit_root(r.stat, AdfLevel::Five));
        assert!(r.gamma < D::ZERO);
        assert_eq!(r.lags, 1);
        assert_eq!(r.nobs, 298);
    }

    #[test]
    fn adf_does_not_reject_random_walk() {
        for seed in [11u64, 12, 13] {
            let y = random_walk(300, seed);
            let r = adf_test(&y, 1).unwrap();
            assert!(r.stat > ADF_CRIT_5, "seed {seed} stat {}", r.stat);
        }
    }

    #[test]
    fn adf_degenerate_inputs_are_none() {
        assert!(adf_test(&[dec!(1); 50], 1).is_none()); // constant: singular
        assert!(adf_test(&[dec!(1), dec!(2)], 1).is_none());
        assert!(adf_test(&[], 0).is_none());
    }

    #[test]
    fn critical_values_ordered() {
        assert!(ADF_CRIT_1 < ADF_CRIT_5 && ADF_CRIT_5 < ADF_CRIT_10);
        assert_eq!(ADF_CRIT_5, dec!(-2.8627));
        assert_eq!(EG2_CRIT_5, dec!(-3.3377));
        assert!(EG2_CRIT_5 < ADF_CRIT_5);
        assert!(engle_granger_rejects(dec!(-4), AdfLevel::One));
        assert!(!engle_granger_rejects(dec!(-3), AdfLevel::Five));
    }

    #[test]
    fn schwert_rule() {
        assert_eq!(schwert_lags(100), 12);
        assert_eq!(schwert_lags(0), 0);
        assert!(schwert_lags(500) >= 17);
    }

    #[test]
    fn ou_half_life_matches_ar1() {
        let phi = dec!(0.8);
        let s = ar1(phi, 1500, 21);
        let hl = ou_half_life(&s).unwrap();
        let expected = -(D::from(2).ln()) / phi.ln(); // about 3.1
        let diff = (hl - expected).abs();
        assert!(diff < expected * dec!(0.3), "hl {hl} expected {expected}");
    }

    #[test]
    fn ou_half_life_none_for_trend() {
        let up: Vec<D> = (0..50).map(D::from).collect();
        assert!(ou_half_life(&up).is_none());
        assert!(ou_half_life(&[dec!(1)]).is_none());
    }

    #[test]
    fn variance_ratio_random_walk_near_one() {
        let lv = random_walk(500, 31);
        let prices: Vec<D> = lv
            .iter()
            .map(|l| (dec!(4.6) + *l * dec!(0.01)).exp())
            .collect();
        let r = variance_ratio(&prices, 5).unwrap();
        assert!(r.z.abs() < dec!(2.5), "z {}", r.z);
        assert!(r.z_robust.abs() < dec!(2.5), "z* {}", r.z_robust);
        assert!((r.vr - D::ONE).abs() < dec!(0.4), "vr {}", r.vr);
        assert_eq!(r.nobs, 499);
    }

    #[test]
    fn variance_ratio_mean_reverting_below_one() {
        let prices = to_prices(&ar1(dec!(0.5), 500, 41));
        let r = variance_ratio(&prices, 5).unwrap();
        assert!(r.vr < dec!(0.8), "vr {}", r.vr);
        assert!(r.z < dec!(-2), "z {}", r.z);
    }

    #[test]
    fn variance_ratio_guards() {
        let p = vec![dec!(10); 20];
        assert!(variance_ratio(&p, 1).is_none());
        assert!(variance_ratio(&p, 30).is_none());
        assert!(variance_ratio(&p, 2).is_none()); // zero variance
        let mut bad = to_prices(&random_walk(30, 1));
        bad[3] = dec!(0);
        assert!(variance_ratio(&bad, 2).is_none());
    }

    #[test]
    fn hurst_mean_reverting_below_half() {
        let prices = to_prices(&ar1(dec!(0.5), 512, 51));
        let h = hurst_exponent_of_prices(&prices).unwrap();
        assert!(h < dec!(0.5), "h {h}");
    }

    #[test]
    fn hurst_random_walk_near_half() {
        let mut g = Lcg(61);
        let incr: Vec<D> = (0..1024).map(|_| g.noise() * dec!(0.01)).collect();
        let h = hurst_exponent(&incr).unwrap();
        assert!((h - dec!(0.5)).abs() < dec!(0.15), "h {h}");
    }

    #[test]
    fn hurst_needs_three_sizes() {
        let g: Vec<D> = (0..40).map(D::from).collect();
        assert!(hurst_exponent(&g).is_none());
        assert!(hurst_exponent(&[]).is_none());
        assert!(hurst_exponent(&[dec!(1); 128]).is_none());
    }

    #[test]
    fn engle_granger_detects_cointegration() {
        let x = random_walk(300, 71);
        let mut g = Lcg(72);
        let y: Vec<D> = x
            .iter()
            .map(|v| dec!(2) * *v + dec!(5) + g.noise())
            .collect();
        let c = engle_granger(&y, &x, 1).unwrap();
        assert!(
            (c.hedge_ratio - dec!(2)).abs() < dec!(0.1),
            "beta {}",
            c.hedge_ratio
        );
        assert_eq!(c.spread.len(), y.len());
        assert!(
            engle_granger_rejects(c.adf.stat, AdfLevel::Five),
            "stat {}",
            c.adf.stat
        );
    }

    #[test]
    fn engle_granger_not_cointegrated_for_independent_walks() {
        let x = random_walk(300, 81);
        let y = random_walk(300, 82);
        let c = engle_granger(&y, &x, 1).unwrap();
        assert!(
            !engle_granger_rejects(c.adf.stat, AdfLevel::One),
            "stat {}",
            c.adf.stat
        );
        assert!(engle_granger(&y[..10], &x, 1).is_none());
    }

    #[test]
    fn kalman_beta_converges_to_true_beta() {
        let mut g = Lcg(91);
        let x: Vec<D> = (0..300).map(|_| dec!(10) + g.noise()).collect();
        let y: Vec<D> = x
            .iter()
            .map(|v| dec!(2) * *v + dec!(1) + g.noise() * dec!(0.1))
            .collect();
        let steps = kalman_hedge_ratio(&y, &x, dec!(0.001), dec!(0.01)).unwrap();
        assert_eq!(steps.len(), 300);
        let last = steps.last().unwrap();
        assert!(
            (last.beta - dec!(2)).abs() < dec!(0.1),
            "beta {}",
            last.beta
        );
        assert!(last.forecast_var > D::ZERO);
        assert!(last.forecast_error.abs() < dec!(1));
    }

    #[test]
    fn kalman_hedge_rejects_bad_params() {
        let v = [dec!(1), dec!(2)];
        assert!(kalman_hedge_ratio(&v, &v, dec!(0), dec!(1)).is_none());
        assert!(kalman_hedge_ratio(&v, &v, dec!(1), dec!(1)).is_none());
        assert!(kalman_hedge_ratio(&v, &v, dec!(0.1), dec!(0)).is_none());
        assert!(kalman_hedge_ratio(&v, &v[..1], dec!(0.1), dec!(1)).is_none());
    }

    #[test]
    fn local_level_smoother_reduces_noise() {
        let mut g = Lcg(101);
        let y: Vec<D> = (0..200).map(|_| dec!(50) + g.noise()).collect();
        let s = kalman_smooth_local_level(&y, dec!(0.01), dec!(1)).unwrap();
        assert_eq!(s.len(), 200);
        let dev = |v: &[D]| v.iter().map(|x| (*x - dec!(50)).abs()).sum::<D>() / D::from(v.len());
        assert!(
            dev(&s) < dev(&y) / dec!(2),
            "smoothed {} raw {}",
            dev(&s),
            dev(&y)
        );
        assert!(kalman_smooth_local_level(&[], dec!(1), dec!(1)).is_none());
        assert!(kalman_smooth_local_level(&y, dec!(0), dec!(1)).is_none());
    }

    #[test]
    fn garch_known_values() {
        let v = garch11_filter(
            dec!(0.00001),
            dec!(0.1),
            dec!(0.8),
            &[dec!(0.01), dec!(-0.02)],
        )
        .unwrap();
        assert_eq!(v[0], dec!(0.0001)); // 1e-5 / 0.1
                                        // 1e-5 + 0.1 * 1e-4 + 0.8 * 1e-4 = 1e-5 + 1e-5 + 8e-5
        assert_eq!(v[1], dec!(0.0001));
        // 1e-5 + 0.1 * 4e-4 + 0.8 * 1e-4 = 1.3e-4
        assert_eq!(v.len(), 2);
        let v3 = garch11_filter(
            dec!(0.00001),
            dec!(0.1),
            dec!(0.8),
            &[dec!(0.01), dec!(-0.02), D::ZERO],
        )
        .unwrap();
        assert_eq!(v3[2], dec!(0.00013));
    }

    #[test]
    fn garch_rejects_bad_params() {
        let r = [dec!(0.01)];
        assert!(garch11_filter(dec!(0.00001), dec!(0.5), dec!(0.5), &r).is_none());
        assert!(garch11_filter(dec!(0.00001), dec!(0.6), dec!(0.5), &r).is_none());
        assert!(garch11_filter(dec!(0.00001), dec!(-0.1), dec!(0.5), &r).is_none());
        assert!(garch11_filter(dec!(0.00001), dec!(0.1), dec!(-0.5), &r).is_none());
        assert!(garch11_filter(dec!(-0.00001), dec!(0.1), dec!(0.5), &r).is_none());
        assert!(garch11_filter(D::ZERO, dec!(0.1), dec!(0.5), &r).is_none());
    }

    proptest! {
        #[test]
        fn garch_variance_stays_positive(
            omega_e6 in 1i64..1000,
            alpha_m in 0i64..400,
            beta_m in 0i64..590,
            rets in proptest::collection::vec(-5000i64..5000, 0..60),
        ) {
            let omega = D::new(omega_e6, 6);
            let alpha = D::new(alpha_m, 3);
            let beta = D::new(beta_m, 3);
            let returns: Vec<D> = rets.iter().map(|r| D::new(*r, 4)).collect();
            let v = garch11_filter(omega, alpha, beta, &returns).unwrap();
            prop_assert_eq!(v.len(), returns.len());
            prop_assert!(v.iter().all(|s| *s > D::ZERO));
        }
    }
}
