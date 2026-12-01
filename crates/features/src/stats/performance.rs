//! Performance and risk statistics: Sharpe, Sortino, drawdown, Calmar, Kelly, VaR / ES, trade stats.
//!
//! Same conventions as [`crate::ta`]: `Decimal` only, `None` instead of panics, deterministic.
//! Returns are per-period simple returns (oldest first) unless stated. Full precision internally;
//! round with [`crate::ta::round_out`] only when presenting.

use super::descriptive::{mean, stdev};
use crate::ta::Series;
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, MathematicalOps};

fn dn(n: usize) -> Decimal {
    Decimal::from(n as u64)
}

/// Sharpe ratio per period: (mean(r) - rf) / stdev(r), sample stdev (ddof 1).
/// Sharpe (1966, "Mutual Fund Performance"; 1994, "The Sharpe Ratio"). `rf` is the risk-free return
/// per period. `None` for fewer than 2 returns or zero volatility.
pub fn sharpe_ratio(returns: &[Decimal], rf: Decimal) -> Option<Decimal> {
    let sd = stdev(returns, 1)?;
    if sd.is_zero() {
        return None;
    }
    mean(returns)?.checked_sub(rf)?.checked_div(sd)
}

/// Annualise a per-period Sharpe ratio: SR * sqrt(periods_per_year) (Sharpe 1994, assumes i.i.d.
/// returns). `None` if `periods_per_year` is negative.
pub fn annualise_sharpe(sr: Decimal, periods_per_year: Decimal) -> Option<Decimal> {
    sr.checked_mul(periods_per_year.sqrt()?)
}

/// Sortino ratio: (mean(r) - target) / DD, with downside deviation
/// DD = sqrt(sum(min(r - target, 0)^2) / n) over all n observations (Sortino and Price 1994).
/// `None` for an empty sample or when there is no downside (DD = 0).
pub fn sortino_ratio(returns: &[Decimal], target: Decimal) -> Option<Decimal> {
    if returns.is_empty() {
        return None;
    }
    let mut acc = Decimal::ZERO;
    for r in returns {
        let d = r.checked_sub(target)?.min(Decimal::ZERO);
        acc = acc.checked_add(d.checked_mul(d)?)?;
    }
    let dd = acc.checked_div(dn(returns.len()))?.sqrt()?;
    if dd.is_zero() {
        return None;
    }
    mean(returns)?.checked_sub(target)?.checked_div(dd)
}

/// Worst peak-to-trough decline of an equity curve.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MaxDrawdown {
    /// (peak - trough) / peak, in [0, 1] for positive equity.
    pub ratio: Decimal,
    /// Index of the running peak preceding the trough (first index at which that peak was set).
    pub peak_index: usize,
    /// Index of the trough (first occurrence of the worst drawdown).
    pub trough_index: usize,
}

/// Drawdown at each point: (running_peak - equity_t) / running_peak, so 0 at a new high.
/// Same length as the input. An element is `None` when the running peak is not positive.
pub fn drawdown_series(equity: &[Decimal]) -> Series {
    let mut peak: Option<Decimal> = None;
    equity
        .iter()
        .map(|e| {
            let p = peak.map_or(*e, |p| p.max(*e));
            peak = Some(p);
            if p <= Decimal::ZERO {
                return None;
            }
            p.checked_sub(*e)?.checked_div(p)
        })
        .collect()
}

/// Maximum drawdown max_t (peak_t - e_t) / peak_t with peak and trough indices
/// (Magdon-Ismail and Atiya 2004). `None` for an empty curve or any non-positive equity value
/// (the ratio is only a fraction in [0, 1] for positive equity).
pub fn max_drawdown(equity: &[Decimal]) -> Option<MaxDrawdown> {
    if equity.is_empty() || equity.iter().any(|e| *e <= Decimal::ZERO) {
        return None;
    }
    let (mut peak, mut peak_i) = (equity[0], 0usize);
    let mut best = MaxDrawdown {
        ratio: Decimal::ZERO,
        peak_index: 0,
        trough_index: 0,
    };
    for (i, e) in equity.iter().enumerate() {
        if *e > peak {
            peak = *e;
            peak_i = i;
        }
        let dd = peak.checked_sub(*e)?.checked_div(peak)?;
        if dd > best.ratio {
            best = MaxDrawdown {
                ratio: dd,
                peak_index: peak_i,
                trough_index: i,
            };
        }
    }
    Some(best)
}

/// Calmar ratio: annualised return / max drawdown (Young 1991). `None` if the drawdown is not
/// positive.
pub fn calmar_ratio(annualised_return: Decimal, max_drawdown: Decimal) -> Option<Decimal> {
    if max_drawdown <= Decimal::ZERO {
        return None;
    }
    annualised_return.checked_div(max_drawdown)
}

/// Compound annualised return of an equity curve: (last / first)^(periods_per_year / (n - 1)) - 1.
/// `None` for fewer than 2 points or a non-positive first/last value.
pub fn annualised_return(equity: &[Decimal], periods_per_year: Decimal) -> Option<Decimal> {
    let (first, last) = (*equity.first()?, *equity.last()?);
    if equity.len() < 2 || first <= Decimal::ZERO || last <= Decimal::ZERO {
        return None;
    }
    let exp = periods_per_year.checked_div(dn(equity.len() - 1))?;
    last.checked_div(first)?
        .checked_powd(exp)?
        .checked_sub(Decimal::ONE)
}

/// Calmar ratio of an equity curve: [`annualised_return`] / [`max_drawdown`] ratio.
pub fn calmar_from_equity(equity: &[Decimal], periods_per_year: Decimal) -> Option<Decimal> {
    calmar_ratio(
        annualised_return(equity, periods_per_year)?,
        max_drawdown(equity)?.ratio,
    )
}

/// Kelly fraction for continuous returns: f* = (mean(r) - rf) / variance(r), sample variance
/// (Kelly 1956; Thorp 2006, "The Kelly Criterion in Blackjack, Sports Betting and the Stock
/// Market", eq. for a Gaussian return). The raw value is returned: it may be negative (negative
/// edge, meaning no position) or above 1 (leverage); the caller decides how to cap and floor it.
/// `None` for fewer than 2 returns or zero variance.
pub fn kelly_continuous(returns: &[Decimal], rf: Decimal) -> Option<Decimal> {
    let sd = stdev(returns, 1)?;
    let var = sd.checked_mul(sd)?;
    if var.is_zero() {
        return None;
    }
    mean(returns)?.checked_sub(rf)?.checked_div(var)
}

/// Kelly fraction for a binary bet that wins `b` per unit staked with probability `p` and loses the
/// unit otherwise: f* = p - (1 - p) / b (Kelly 1956; Thorp 2006). Raw value: negative when the bet
/// has negative edge (never clamped here). `None` unless 0 <= p <= 1 and b > 0.
pub fn kelly_binary(p: Decimal, b: Decimal) -> Option<Decimal> {
    if p < Decimal::ZERO || p > Decimal::ONE || b <= Decimal::ZERO {
        return None;
    }
    p.checked_sub(Decimal::ONE.checked_sub(p)?.checked_div(b)?)
}

/// Fractional Kelly: f * fraction (e.g. 0.5 for half Kelly; Thorp 2006 on reducing variance).
/// Raw product, sign preserved; no clamping.
pub fn fractional_kelly(f: Decimal, fraction: Decimal) -> Option<Decimal> {
    f.checked_mul(fraction)
}

/// Number of tail observations k = ceil(n * (1 - confidence)), at least 1, at most n.
fn tail_count(n: usize, confidence: Decimal) -> Option<usize> {
    if n == 0 || confidence <= Decimal::ZERO || confidence >= Decimal::ONE {
        return None;
    }
    let k = dn(n)
        .checked_mul(Decimal::ONE - confidence)?
        .ceil()
        .to_usize()?;
    Some(k.clamp(1, n))
}

fn sorted(returns: &[Decimal]) -> Vec<Decimal> {
    let mut v = returns.to_vec();
    v.sort();
    v
}

/// Historical Value-at-Risk at `confidence` (e.g. 0.95) as a loss magnitude (positive = loss).
/// Quantile rule (deterministic, no interpolation): sort ascending, k = ceil(n * (1 - confidence)),
/// VaR = -sorted[k - 1], the k-th worst return. The value is raw: negative when even the k-th worst
/// return is a gain. `None` for an empty sample or confidence outside (0, 1).
pub fn historical_var(returns: &[Decimal], confidence: Decimal) -> Option<Decimal> {
    let k = tail_count(returns.len(), confidence)?;
    Some(-sorted(returns)[k - 1])
}

/// Historical Expected Shortfall (CVaR; Rockafellar and Uryasev 2000) at `confidence`, as a loss
/// magnitude: the mean loss of the k worst returns, same k as [`historical_var`]. Always >= VaR.
pub fn historical_es(returns: &[Decimal], confidence: Decimal) -> Option<Decimal> {
    let k = tail_count(returns.len(), confidence)?;
    let s = sorted(returns);
    let tail = s[..k]
        .iter()
        .try_fold(Decimal::ZERO, |a, v| a.checked_add(*v))?;
    Some(-tail.checked_div(dn(k))?)
}

/// Inverse standard normal CDF (probit) by Acklam's rational approximation (relative error
/// about 1.15e-9). `None` unless 0 < p < 1.
pub fn norm_inv(p: Decimal) -> Option<Decimal> {
    if p <= Decimal::ZERO || p >= Decimal::ONE {
        return None;
    }
    let a: [Decimal; 6] = [
        Decimal::new(-3969683028665376, 14),
        Decimal::new(2209460984245205, 13),
        Decimal::new(-2759285104469687, 13),
        Decimal::new(1383577518672690, 13),
        Decimal::new(-3066479806614716, 14),
        Decimal::new(2506628277459239, 15),
    ];
    let b: [Decimal; 5] = [
        Decimal::new(-5447609879822406, 14),
        Decimal::new(1615858368580409, 13),
        Decimal::new(-1556989798598866, 13),
        Decimal::new(6680131188771972, 14),
        Decimal::new(-1328068155288572, 14),
    ];
    let c: [Decimal; 6] = [
        Decimal::new(-7784894002430293, 18),
        Decimal::new(-3223964580411365, 16),
        Decimal::new(-2400758277161838, 15),
        Decimal::new(-2549732539343734, 15),
        Decimal::new(4374664141464968, 15),
        Decimal::new(2938163982698783, 15),
    ];
    let d: [Decimal; 4] = [
        Decimal::new(7784695709041462, 18),
        Decimal::new(3224671290700398, 16),
        Decimal::new(2445134137142996, 15),
        Decimal::new(3754408661907416, 15),
    ];
    let p_low = Decimal::new(2425, 5);
    let tail = |q_arg: Decimal| -> Option<Decimal> {
        let q = Decimal::from(-2).checked_mul(q_arg.checked_ln()?)?.sqrt()?;
        let mut num = c[0];
        for c in &c[1..] {
            num = num.checked_mul(q)?.checked_add(*c)?;
        }
        let mut den = d[0];
        for d in &d[1..] {
            den = den.checked_mul(q)?.checked_add(*d)?;
        }
        num.checked_div(den.checked_mul(q)?.checked_add(Decimal::ONE)?)
    };
    if p < p_low {
        tail(p)
    } else if p > Decimal::ONE - p_low {
        tail(Decimal::ONE - p).map(|x| -x)
    } else {
        let q = p - Decimal::new(5, 1);
        let r = q.checked_mul(q)?;
        let mut num = a[0];
        for a in &a[1..] {
            num = num.checked_mul(r)?.checked_add(*a)?;
        }
        let mut den = b[0];
        for b in &b[1..] {
            den = den.checked_mul(r)?.checked_add(*b)?;
        }
        num.checked_mul(q)?
            .checked_div(den.checked_mul(r)?.checked_add(Decimal::ONE)?)
    }
}

/// Parametric (Gaussian, variance-covariance) VaR as a loss magnitude per period:
/// VaR = -mean + z * sigma, z = norm_inv(confidence) (RiskMetrics 1996). `None` for confidence
/// outside (0, 1) or negative sigma. Raw value; negative if the mean gain exceeds z * sigma.
pub fn gaussian_var(mean_return: Decimal, sigma: Decimal, confidence: Decimal) -> Option<Decimal> {
    if sigma < Decimal::ZERO {
        return None;
    }
    let z = norm_inv(confidence)?;
    z.checked_mul(sigma)?.checked_sub(mean_return)
}

/// Parametric (Gaussian) Expected Shortfall as a loss magnitude per period:
/// ES = -mean + sigma * phi(z) / (1 - confidence), phi the standard normal density. `None` for
/// confidence outside (0, 1) or negative sigma.
pub fn gaussian_es(mean_return: Decimal, sigma: Decimal, confidence: Decimal) -> Option<Decimal> {
    if sigma < Decimal::ZERO {
        return None;
    }
    let z = norm_inv(confidence)?;
    let pdf = z.checked_norm_pdf()?;
    sigma
        .checked_mul(pdf)?
        .checked_div(Decimal::ONE - confidence)?
        .checked_sub(mean_return)
}

/// Fraction of trades with a strictly positive P&L: wins / n. Break-evens count in n only.
/// `None` for an empty list.
pub fn win_rate(pnl: &[Decimal]) -> Option<Decimal> {
    if pnl.is_empty() {
        return None;
    }
    dn(pnl.iter().filter(|p| **p > Decimal::ZERO).count()).checked_div(dn(pnl.len()))
}

/// Profit factor: gross profit / gross loss magnitude (Pardo 1992). `None` when there are no losing
/// trades (undefined/infinite) or the list is empty.
pub fn profit_factor(pnl: &[Decimal]) -> Option<Decimal> {
    let (mut gain, mut loss) = (Decimal::ZERO, Decimal::ZERO);
    for p in pnl {
        if *p > Decimal::ZERO {
            gain = gain.checked_add(*p)?;
        } else {
            loss = loss.checked_add(-*p)?;
        }
    }
    if loss.is_zero() {
        return None;
    }
    gain.checked_div(loss)
}

/// Mean P&L of the winning (strictly positive) trades. `None` if there are none.
pub fn average_win(pnl: &[Decimal]) -> Option<Decimal> {
    let w: Vec<Decimal> = pnl.iter().copied().filter(|p| *p > Decimal::ZERO).collect();
    mean(&w)
}

/// Mean loss magnitude (a positive number) of the losing (strictly negative) trades.
/// `None` if there are none.
pub fn average_loss(pnl: &[Decimal]) -> Option<Decimal> {
    let l: Vec<Decimal> = pnl
        .iter()
        .copied()
        .filter(|p| *p < Decimal::ZERO)
        .map(|p| -p)
        .collect();
    mean(&l)
}

/// Expectancy per trade: win_rate * average_win - loss_rate * average_loss (Tharp 1998), where
/// loss_rate = losers / n. Equals the mean P&L. `None` for an empty list.
pub fn expectancy(pnl: &[Decimal]) -> Option<Decimal> {
    if pnl.is_empty() {
        return None;
    }
    let n = dn(pnl.len());
    let wins = pnl.iter().filter(|p| **p > Decimal::ZERO).count();
    let losses = pnl.iter().filter(|p| **p < Decimal::ZERO).count();
    let win_part = match average_win(pnl) {
        Some(aw) => aw.checked_mul(dn(wins))?.checked_div(n)?,
        None => Decimal::ZERO,
    };
    let loss_part = match average_loss(pnl) {
        Some(al) => al.checked_mul(dn(losses))?.checked_div(n)?,
        None => Decimal::ZERO,
    };
    win_part.checked_sub(loss_part)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use rust_decimal_macros::dec;

    const TOL: Decimal = dec!(0.000000001);

    fn close(a: Decimal, b: Decimal, tol: Decimal) -> bool {
        (a - b).abs() <= tol
    }

    #[test]
    fn sharpe_known() {
        // returns [0.01, 0.03]: mean 0.02, sample sd = sqrt(0.0002) = 0.0141421356; SR = 1.41421356
        let r = [dec!(0.01), dec!(0.03)];
        assert!(close(
            sharpe_ratio(&r, dec!(0)).unwrap(),
            dec!(1.414213562),
            dec!(0.000000001)
        ));
        // rf = 0.02 gives zero excess
        assert_eq!(sharpe_ratio(&r, dec!(0.02)), Some(dec!(0)));
        assert_eq!(sharpe_ratio(&[dec!(0.01)], dec!(0)), None);
        assert_eq!(sharpe_ratio(&[dec!(0.01), dec!(0.01)], dec!(0)), None);
        // annualise by sqrt(252) for daily data; sqrt(4) = 2 exact
        assert_eq!(annualise_sharpe(dec!(0.5), dec!(4)), Some(dec!(1)));
        assert_eq!(annualise_sharpe(dec!(0.5), dec!(-1)), None);
    }

    #[test]
    fn sortino_known() {
        // target 0; returns [0.02, -0.01, 0.03, -0.02]: mean 0.005, DD = sqrt((0.0001+0.0004)/4)
        // = sqrt(0.000125) = 0.0111803399; Sortino = 0.005 / 0.0111803399 = 0.4472135955
        let r = [dec!(0.02), dec!(-0.01), dec!(0.03), dec!(-0.02)];
        assert!(close(
            sortino_ratio(&r, dec!(0)).unwrap(),
            dec!(0.4472135955),
            dec!(0.0000000001)
        ));
        assert_eq!(sortino_ratio(&[dec!(0.01), dec!(0.02)], dec!(0)), None);
        assert_eq!(sortino_ratio(&[], dec!(0)), None);
    }

    #[test]
    fn drawdown_known() {
        let e = [dec!(100), dec!(120), dec!(90), dec!(130)];
        let m = max_drawdown(&e).unwrap();
        assert_eq!(m.ratio, dec!(0.25));
        assert_eq!((m.peak_index, m.trough_index), (1, 2));
        assert_eq!(
            drawdown_series(&e),
            vec![
                Some(dec!(0)),
                Some(dec!(0)),
                Some(dec!(0.25)),
                Some(dec!(0))
            ]
        );
        // monotone up: no drawdown
        let up = max_drawdown(&[dec!(1), dec!(2), dec!(3)]).unwrap();
        assert_eq!((up.ratio, up.peak_index, up.trough_index), (dec!(0), 0, 0));
        assert_eq!(max_drawdown(&[]), None);
        assert_eq!(max_drawdown(&[dec!(1), dec!(0)]), None);
        assert_eq!(
            drawdown_series(&[dec!(0), dec!(1)]),
            vec![None, Some(dec!(0))]
        );
    }

    #[test]
    fn calmar_known() {
        assert_eq!(calmar_ratio(dec!(0.2), dec!(0.1)), Some(dec!(2)));
        assert_eq!(calmar_ratio(dec!(0.2), dec!(0)), None);
        // 100 -> 121 over 2 periods, 1 period per year: (1.21)^(1/2) - 1 = 0.1
        let e = [dec!(100), dec!(90), dec!(121)];
        let ar = annualised_return(&e, dec!(1)).unwrap();
        assert!(close(ar, dec!(0.1), dec!(0.0000001)), "{ar}");
        // max dd = 0.1 => Calmar = 1
        assert!(close(
            calmar_from_equity(&e, dec!(1)).unwrap(),
            dec!(1),
            dec!(0.000001)
        ));
        assert_eq!(annualised_return(&[dec!(100)], dec!(1)), None);
    }

    #[test]
    fn kelly_known() {
        // Thorp 2006: p = 0.6, b = 1 => f = 0.2; p = 0.5, b = 2 => 0.25; negative edge raw.
        assert_eq!(kelly_binary(dec!(0.6), dec!(1)), Some(dec!(0.2)));
        assert_eq!(kelly_binary(dec!(0.5), dec!(2)), Some(dec!(0.25)));
        assert_eq!(kelly_binary(dec!(0.4), dec!(1)), Some(dec!(-0.2)));
        assert_eq!(kelly_binary(dec!(1.1), dec!(1)), None);
        assert_eq!(kelly_binary(dec!(0.5), dec!(0)), None);
        assert_eq!(fractional_kelly(dec!(0.2), dec!(0.5)), Some(dec!(0.1)));
        assert_eq!(fractional_kelly(dec!(-0.2), dec!(0.5)), Some(dec!(-0.1)));
        // continuous: mean 0.02, sample var 0.0002 => f = 100
        let r = [dec!(0.01), dec!(0.03)];
        assert!(close(
            kelly_continuous(&r, dec!(0)).unwrap(),
            dec!(100),
            dec!(0.000001)
        ));
        assert_eq!(kelly_continuous(&[dec!(0.01), dec!(0.01)], dec!(0)), None);
    }

    #[test]
    fn historical_var_es_rule() {
        // n = 20, 95%: k = ceil(20 * 0.05) = 1 => VaR = worst loss.
        let mut r: Vec<Decimal> = (1..=20).map(|i| Decimal::new(i - 11, 2)).collect(); // -0.10 .. 0.09
        assert_eq!(historical_var(&r, dec!(0.95)), Some(dec!(0.10)));
        assert_eq!(historical_es(&r, dec!(0.95)), Some(dec!(0.10)));
        // 90%: k = 2 => VaR = 2nd worst = 0.09; ES = mean(0.10, 0.09) = 0.095
        assert_eq!(historical_var(&r, dec!(0.90)), Some(dec!(0.09)));
        assert_eq!(historical_es(&r, dec!(0.90)), Some(dec!(0.095)));
        // order independent
        r.reverse();
        assert_eq!(historical_var(&r, dec!(0.90)), Some(dec!(0.09)));
        assert_eq!(historical_var(&[], dec!(0.95)), None);
        assert_eq!(historical_var(&r, dec!(1)), None);
        assert_eq!(historical_es(&r, dec!(0)), None);
    }

    #[test]
    fn norm_inv_known_values() {
        // Abramowitz and Stegun table 26.1 / standard normal quantiles.
        let t = dec!(0.0000001);
        assert!(close(norm_inv(dec!(0.5)).unwrap(), dec!(0), t));
        assert!(close(norm_inv(dec!(0.95)).unwrap(), dec!(1.6448536270), t));
        assert!(close(norm_inv(dec!(0.975)).unwrap(), dec!(1.9599639845), t));
        assert!(close(norm_inv(dec!(0.99)).unwrap(), dec!(2.3263478740), t));
        assert!(close(norm_inv(dec!(0.05)).unwrap(), dec!(-1.6448536270), t));
        assert!(close(
            norm_inv(dec!(0.001)).unwrap(),
            dec!(-3.0902323062),
            t
        ));
        assert!(close(norm_inv(dec!(0.999)).unwrap(), dec!(3.0902323062), t));
        assert_eq!(norm_inv(dec!(0)), None);
        assert_eq!(norm_inv(dec!(1)), None);
        // round trip against the library CDF
        let z = norm_inv(dec!(0.9)).unwrap();
        assert!(close(z.norm_cdf(), dec!(0.9), dec!(0.0001)));
    }

    #[test]
    fn gaussian_var_es_known() {
        // sigma 0.02, mean 0: VaR95 = 1.6448536 * 0.02 = 0.0328970725
        let v = gaussian_var(dec!(0), dec!(0.02), dec!(0.95)).unwrap();
        assert!(close(v, dec!(0.03289707254), dec!(0.0000001)));
        // ES95 = sigma * phi(1.6448536)/0.05 = 0.02 * 2.0627128 = 0.0412542560
        let es = gaussian_es(dec!(0), dec!(0.02), dec!(0.95)).unwrap();
        assert!(close(es, dec!(0.04125425), dec!(0.000001)), "{es}");
        assert!(es > v);
        assert_eq!(gaussian_var(dec!(0), dec!(-1), dec!(0.95)), None);
        // mean shifts VaR down one for one
        let v2 = gaussian_var(dec!(0.01), dec!(0.02), dec!(0.95)).unwrap();
        assert!(close(v - v2, dec!(0.01), TOL));
    }

    #[test]
    fn trade_stats_known() {
        let p = [dec!(100), dec!(-50), dec!(200), dec!(-50), dec!(0)];
        assert_eq!(win_rate(&p), Some(dec!(0.4)));
        assert_eq!(profit_factor(&p), Some(dec!(3)));
        assert_eq!(average_win(&p), Some(dec!(150)));
        assert_eq!(average_loss(&p), Some(dec!(50)));
        // 0.4 * 150 - 0.4 * 50 = 40 = mean pnl 200/5
        assert_eq!(expectancy(&p), Some(dec!(40)));
        assert_eq!(profit_factor(&[dec!(1), dec!(2)]), None);
        assert_eq!(average_win(&[dec!(-1)]), None);
        assert_eq!(average_loss(&[dec!(1)]), None);
        assert_eq!(win_rate(&[]), None);
        assert_eq!(expectancy(&[]), None);
        assert_eq!(expectancy(&[dec!(-3)]), Some(dec!(-3)));
    }

    fn dec_vec(min: usize, max: usize) -> impl Strategy<Value = Vec<Decimal>> {
        proptest::collection::vec(
            (-5_000i64..5_000).prop_map(|v| Decimal::new(v, 4)),
            min..max,
        )
    }

    proptest! {
        #[test]
        fn prop_max_drawdown_in_unit_interval(
            e in proptest::collection::vec((1i64..1_000_000).prop_map(|v| Decimal::new(v, 2)), 1..60)
        ) {
            let m = max_drawdown(&e).unwrap();
            prop_assert!(m.ratio >= Decimal::ZERO && m.ratio < Decimal::ONE);
            prop_assert!(m.peak_index <= m.trough_index);
            for d in drawdown_series(&e).into_iter().flatten() {
                prop_assert!(d >= Decimal::ZERO && d <= m.ratio);
            }
        }

        #[test]
        fn prop_es_at_least_var(r in dec_vec(1, 80), c in 1u32..100) {
            let conf = Decimal::new(c as i64, 2);
            let v = historical_var(&r, conf).unwrap();
            let es = historical_es(&r, conf).unwrap();
            prop_assert!(es >= v);
        }

        #[test]
        fn prop_norm_inv_monotone(a in 1u32..9999, b in 1u32..9999) {
            let (pa, pb) = (Decimal::new(a as i64, 4), Decimal::new(b as i64, 4));
            let (za, zb) = (norm_inv(pa).unwrap(), norm_inv(pb).unwrap());
            if pa < pb { prop_assert!(za < zb) } else if pa > pb { prop_assert!(za > zb) }
        }
    }
}
