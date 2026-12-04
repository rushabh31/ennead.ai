//! Report-only outcome statistics (Rust design §17, "Measuring most trades"). Package C1 owns this file.
//!
//! The unit is one flat-to-flat position net of all partial exits and fees. A win is a net above zero;
//! breakevens stay in the denominator. Nothing here gates anything (decision D9 (a)): the approval
//! rule stays firm review #6. Every value is `Decimal`; a ratio with an empty denominator is `None`.
use rust_decimal::{Decimal, MathematicalOps};

#[derive(Debug, Clone, PartialEq)]
pub struct WinRate {
    pub wins: u32,
    pub closed: u32,
    /// Sum of the closed positions' nets.
    pub net: Decimal,
    /// `wins / closed`, unrounded.
    pub rate: Option<Decimal>,
    /// One-sided Wilson score lower bound at the caller's `z`, unrounded.
    pub lower_bound: Option<Decimal>,
    /// `lower_bound > 0.5`: the spec's illustrative majority-win criterion, reported only.
    pub above_half: Option<bool>,
}

/// Wilson score lower bound `(p + z²/2n - z·sqrt(p(1-p)/n + z²/4n²)) / (1 + z²/n)`.
/// `None` for `n == 0`, `wins > n` or on overflow.
pub fn wilson_lower_bound(wins: u32, n: u32, z: Decimal) -> Option<Decimal> {
    if n == 0 || wins > n {
        return None;
    }
    let nd = Decimal::from(n);
    let p = Decimal::from(wins).checked_div(nd)?;
    let z2 = z.checked_mul(z)?;
    let centre = p.checked_add(z2.checked_div(nd * Decimal::TWO)?)?;
    let var = p
        .checked_mul(Decimal::ONE - p)?
        .checked_div(nd)?
        .checked_add(z2.checked_div(nd.checked_mul(nd)?.checked_mul(Decimal::from(4))?)?)?;
    let margin = z.checked_mul(var.sqrt()?)?;
    centre
        .checked_sub(margin)?
        .checked_div(Decimal::ONE.checked_add(z2.checked_div(nd)?)?)
}

/// Win statistics over closed positions' nets. `z` is the one-sided critical value (use `stats::bonferroni_z(0.05, 1)`, never a literal: the 6 dp value 1.644854 rounds the golden bound wrong).
pub fn win_rate(nets: &[Decimal], z: Decimal) -> WinRate {
    let closed = nets.len() as u32;
    let wins = nets.iter().filter(|v| **v > Decimal::ZERO).count() as u32;
    let net = nets.iter().copied().sum();
    let rate = (closed > 0).then(|| Decimal::from(wins) / Decimal::from(closed));
    let lower_bound = wilson_lower_bound(wins, closed, z);
    WinRate {
        wins,
        closed,
        net,
        rate,
        lower_bound,
        above_half: lower_bound.map(|lb| lb > Decimal::new(5, 1)),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Coverage {
    pub eligible: u32,
    pub filled: u32,
    pub abstained: u32,
    pub fill_rate: Option<Decimal>,
    pub abstention_rate: Option<Decimal>,
    pub net_per_opportunity: Option<Decimal>,
}

/// Per-eligible-opportunity numbers so low coverage is visible. `None` when
/// `filled + abstained > eligible`; each ratio is `None` when `eligible == 0`.
pub fn coverage(eligible: u32, filled: u32, abstained: u32, net: Decimal) -> Option<Coverage> {
    if filled.checked_add(abstained)? > eligible {
        return None;
    }
    let per = |x: Decimal| (eligible > 0).then(|| x / Decimal::from(eligible));
    Some(Coverage {
        eligible,
        filled,
        abstained,
        fill_rate: per(Decimal::from(filled)),
        abstention_rate: per(Decimal::from(abstained)),
        net_per_opportunity: per(net),
    })
}
