//! Decimal money rules (design doc 7.1). Never floats.
use crate::error::DomainError;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Currency {
    #[serde(rename = "USD")]
    Usd,
}

impl Currency {
    pub fn as_str(self) -> &'static str {
        "USD"
    }
}

impl std::str::FromStr for Currency {
    type Err = DomainError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "USD" => Ok(Currency::Usd),
            other => Err(DomainError::Currency(format!(
                "unsupported currency {other:?}"
            ))),
        }
    }
}

/// Wire format from defs.v1.json: `^-?(0|[1-9][0-9]{0,15})(\.[0-9]{1,8})?$`. The scale is preserved.
pub fn parse_decimal(s: &str) -> Result<Decimal, DomainError> {
    let bad = || DomainError::Decimal(format!("invalid decimal {s:?}"));
    let body = s.strip_prefix('-').unwrap_or(s);
    let (int, frac) = match body.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (body, None),
    };
    let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    let int_ok = digits(int) && int.len() <= 16 && (int == "0" || !int.starts_with('0'));
    let frac_ok = frac.is_none_or(|f| digits(f) && f.len() <= 8);
    if !int_ok || !frac_ok {
        return Err(bad());
    }
    Decimal::from_str_exact(s).map_err(|_| bad())
}

/// Half-even rounding to `dp` places, always printing exactly `dp` digits. Never prints "-0".
pub fn fmt_dp(d: Decimal, dp: u32) -> String {
    let mut r = d.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
    if r.is_zero() {
        r.set_sign_positive(true);
    }
    format!("{:.*}", dp as usize, r)
}

pub fn fmt2(d: Decimal) -> String {
    fmt_dp(d, 2)
}

fn group_thousands(unsigned: &str) -> String {
    let (int, rest) = unsigned.split_at(unsigned.find('.').unwrap_or(unsigned.len()));
    let mut out = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out + rest
}

/// Display rounding matches the browser's currency formatter (half away from zero).
fn dollars(d: Decimal, dp: u32) -> String {
    let r = d.round_dp_with_strategy(dp, RoundingStrategy::MidpointAwayFromZero);
    let sign = if r.is_sign_negative() && !r.is_zero() {
        "-"
    } else {
        ""
    };
    let body = group_thousands(&format!("{:.*}", dp as usize, r.abs()));
    format!("{sign}${body}")
}

/// "$50.00", "$2,001.20", "-$46.60".
pub fn usd(d: Decimal) -> String {
    dollars(d, 2)
}

/// "$2,003".
pub fn usd_whole(d: Decimal) -> String {
    dollars(d, 0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Money {
    pub amount: Decimal,
    pub currency: Currency,
}

impl Money {
    /// USD amount (the only enabled currency).
    pub fn new(amount: Decimal) -> Self {
        Self {
            amount,
            currency: Currency::Usd,
        }
    }
    fn combine(
        self,
        other: Money,
        f: impl Fn(Decimal, Decimal) -> Option<Decimal>,
    ) -> Result<Money, DomainError> {
        if self.currency != other.currency {
            return Err(DomainError::Currency("currency mismatch".into()));
        }
        let amount = f(self.amount, other.amount)
            .ok_or_else(|| DomainError::Decimal("decimal overflow".into()))?;
        Ok(Money {
            amount,
            currency: self.currency,
        })
    }
    pub fn checked_add(self, other: Money) -> Result<Money, DomainError> {
        self.combine(other, Decimal::checked_add)
    }
    pub fn checked_sub(self, other: Money) -> Result<Money, DomainError> {
        self.combine(other, Decimal::checked_sub)
    }
}

/// Strictly positive price with at most 8 decimal places.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "Decimal", into = "Decimal")]
pub struct Price(Decimal);

impl Price {
    pub fn new(d: Decimal) -> Result<Self, DomainError> {
        if d <= Decimal::ZERO || d.normalize().scale() > 8 {
            return Err(DomainError::Price(format!(
                "price must be positive with at most 8 dp: {d}"
            )));
        }
        Ok(Self(d))
    }
    pub fn get(&self) -> Decimal {
        self.0
    }
    pub fn is_on_tick(&self, tick: Decimal) -> bool {
        self.0.checked_rem(tick).is_some_and(|r| r.is_zero())
    }
}
impl TryFrom<Decimal> for Price {
    type Error = DomainError;
    fn try_from(d: Decimal) -> Result<Self, Self::Error> {
        Price::new(d)
    }
}
impl From<Price> for Decimal {
    fn from(p: Price) -> Self {
        p.0
    }
}

/// Strictly positive whole-share quantity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "i64", into = "i64")]
pub struct Quantity(i64);

impl Quantity {
    pub fn new(q: i64) -> Result<Self, DomainError> {
        if q <= 0 {
            return Err(DomainError::Quantity(format!(
                "quantity must be positive: {q}"
            )));
        }
        Ok(Self(q))
    }
    pub fn get(&self) -> i64 {
        self.0
    }
}
impl TryFrom<i64> for Quantity {
    type Error = DomainError;
    fn try_from(q: i64) -> Result<Self, Self::Error> {
        Quantity::new(q)
    }
}
impl From<Quantity> for i64 {
    fn from(q: Quantity) -> Self {
        q.0
    }
}

/// Serde for money fields the contracts render with exactly 2 dp.
/// Use as `#[serde(with = "domain::money::serde_money2")]`; for optional fields use
/// `#[serde(with = "domain::money::serde_money2::option")]`.
pub mod serde_money2 {
    use super::{fmt2, parse_decimal};
    use rust_decimal::Decimal;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(d: &Decimal, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&fmt2(*d))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(de: D) -> Result<Decimal, D::Error> {
        let s = String::deserialize(de)?;
        parse_decimal(&s).map_err(serde::de::Error::custom)
    }

    pub mod vec {
        use super::*;
        use serde::ser::SerializeSeq;
        pub fn serialize<S: Serializer>(v: &[Decimal], s: S) -> Result<S::Ok, S::Error> {
            let mut seq = s.serialize_seq(Some(v.len()))?;
            for d in v {
                seq.serialize_element(&fmt2(*d))?;
            }
            seq.end()
        }
        pub fn deserialize<'de, D: Deserializer<'de>>(de: D) -> Result<Vec<Decimal>, D::Error> {
            Vec::<String>::deserialize(de)?
                .iter()
                .map(|s| parse_decimal(s).map_err(serde::de::Error::custom))
                .collect()
        }
    }

    pub mod option {
        use super::*;
        pub fn serialize<S: Serializer>(d: &Option<Decimal>, s: S) -> Result<S::Ok, S::Error> {
            match d {
                Some(d) => super::serialize(d, s),
                None => s.serialize_none(),
            }
        }
        pub fn deserialize<'de, D: Deserializer<'de>>(de: D) -> Result<Option<Decimal>, D::Error> {
            Option::<String>::deserialize(de)?
                .map(|s| parse_decimal(&s).map_err(serde::de::Error::custom))
                .transpose()
        }
    }
}
