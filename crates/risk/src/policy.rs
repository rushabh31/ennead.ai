//! Mandate policy gates (SC-6), evaluated after `gates::evaluate_gates` passes. Pure: the caller
//! supplies the run-clock time, the market references and the mandate's current book.
use domain::enums::GateCode;
use domain::policy::{MandatePolicy, TradingWindow};
use rust_decimal::Decimal;

/// What the policy gates read about one proposed long entry.
#[derive(Debug, Clone, PartialEq)]
pub struct PolicyContext {
    pub policy: MandatePolicy,
    pub capital: Decimal,
    /// Evaluation time in Unix seconds: run-clock time for simulated runs.
    pub at_unix: i64,
    /// `None`: no quote supports the entry.
    pub quote_age_ms: Option<u64>,
    /// Order types the entry and its protective order need.
    pub order_types: Vec<String>,
    pub quantity: i64,
    pub limit_price: Decimal,
    /// Decision quote mid that slippage is measured against.
    pub reference_price: Option<Decimal>,
    /// Volume of the reference bar that participation is measured against.
    pub reference_volume: Option<i64>,
    pub daily_loss_latched: bool,
    pub drawdown_breached: bool,
    pub cooldown_active: bool,
    /// Open plus pending positions of the mandate before this entry.
    pub active_positions: u32,
    /// Whether the entry opens a position the mandate does not already have.
    pub adds_position: bool,
    /// Entry orders already created this session.
    pub orders_today: u32,
    /// Open plus pending notional of the mandate before this entry.
    pub gross_exposure: Decimal,
    /// Open plus pending notional of every mandate of the account before this entry (#10: the
    /// account's gross stays within the mandate's capital).
    pub account_exposure: Decimal,
    /// The part of `gross_exposure` in the proposed instrument's issuer.
    pub issuer_exposure: Decimal,
    /// The exit policy can keep the position past the session close.
    pub can_hold_overnight: bool,
    /// The account's automatic guards that switch policy gates on or off.
    pub guards: PolicyGuards,
    /// Market (wall-clock) runs only: whether the instrument's live market data blocks a new
    /// entry (stale, missing, clock skew or not allowed). `None` for fixture runs.
    pub market_data_blocks: Option<bool>,
}

/// Automatic guards of the account (`desk.account_guard`) read by the policy gates. Each is on
/// unless the account switched it off; on a live account stale data and authority expiry stay on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PolicyGuards {
    /// `DAILY_LOSS_LATCHED` blocks entries.
    pub daily_loss: bool,
    /// `QUOTE_STALE` blocks entries on a quote older than the mandate allows. An entry without a
    /// quote is refused either way.
    pub stale_data: bool,
    /// `AUTHORITY_EXPIRED` blocks entries after the mandate authority expires.
    pub authority_expiry: bool,
}

impl Default for PolicyGuards {
    fn default() -> Self {
        Self {
            daily_loss: true,
            stale_data: true,
            authority_expiry: true,
        }
    }
}

/// First failing policy gate with its exact message, in SC-6 order.
pub fn evaluate_policy(c: &PolicyContext) -> Option<(GateCode, String)> {
    let p = &c.policy;
    let g = c.guards;
    let authority_expired = g.authority_expiry
        && p.authority_expires_at
            .is_some_and(|expires| c.at_unix >= expires.timestamp());
    let order_type_refused = c
        .order_types
        .iter()
        .any(|t| !p.allowed_order_types.contains(t));
    let checks = [
        (authority_expired, GateCode::AuthorityExpired),
        (
            !in_trading_window(&p.trading_window, c.at_unix),
            GateCode::TradingWindow,
        ),
        (
            c.quote_age_ms
                .is_none_or(|age| g.stale_data && age > p.max_quote_age_ms)
                || (g.stale_data && c.market_data_blocks == Some(true)),
            GateCode::QuoteStale,
        ),
        (order_type_refused, GateCode::OrderTypeNotAllowed),
        (
            g.daily_loss && c.daily_loss_latched,
            GateCode::DailyLossLatched,
        ),
        (c.drawdown_breached, GateCode::DrawdownLimit),
        (c.cooldown_active, GateCode::LossCooldown),
        (
            c.adds_position && c.active_positions >= p.max_active_positions,
            GateCode::MaxActivePositions,
        ),
        (
            c.orders_today >= p.max_orders_per_day,
            GateCode::MaxOrdersPerDay,
        ),
        (over_exposure(c), GateCode::ExposureLimit),
        (
            c.can_hold_overnight && !p.overnight_exposure,
            GateCode::OvernightExposure,
        ),
        (over_slippage(c), GateCode::SlippageLimit),
        (over_participation(c), GateCode::ParticipationLimit),
    ];
    checks
        .into_iter()
        .find(|(failed, _)| *failed)
        .map(|(_, code)| (code, code.message(None, None)))
}

/// Gross notional, issuer share of capital, leverage and the account's gross against capital
/// after the entry. Overflow refuses.
fn over_exposure(c: &PolicyContext) -> bool {
    let p = &c.policy;
    let within = || -> Option<bool> {
        let notional = c.limit_price.checked_mul(Decimal::from(c.quantity))?;
        let gross = c.gross_exposure.checked_add(notional)?;
        let issuer = c.issuer_exposure.checked_add(notional)?;
        let account = c.account_exposure.checked_add(notional)?;
        Some(
            gross <= p.max_gross_exposure
                && issuer.checked_mul(Decimal::ONE_HUNDRED)?
                    <= p.max_issuer_concentration_pct.checked_mul(c.capital)?
                && gross <= p.leverage_cap.checked_mul(c.capital)?
                && account <= c.capital,
        )
    };
    !within().unwrap_or(false)
}

/// |limit - reference| / reference in basis points, compared without dividing.
fn over_slippage(c: &PolicyContext) -> bool {
    let within = || -> Option<bool> {
        let reference = c.reference_price.filter(|r| *r > Decimal::ZERO)?;
        let gap = c.limit_price.checked_sub(reference)?.abs();
        Some(
            gap.checked_mul(Decimal::from(10_000))?
                <= c.policy.max_slippage_bp.checked_mul(reference)?,
        )
    };
    !within().unwrap_or(false)
}

fn over_participation(c: &PolicyContext) -> bool {
    let within = || -> Option<bool> {
        let volume = Decimal::from(c.reference_volume?);
        Some(
            Decimal::from(c.quantity).checked_mul(Decimal::ONE_HUNDRED)?
                <= c.policy.max_participation_pct.checked_mul(volume)?,
        )
    };
    !within().unwrap_or(false)
}

/// Whether the instant falls inside the window (both ends included) in America/New_York. A window
/// that cannot be read contains nothing.
pub fn in_trading_window(window: &TradingWindow, at_unix: i64) -> bool {
    let (Some(start), Some(end)) = (
        seconds_of_day(&window.start_et),
        seconds_of_day(&window.end_et),
    ) else {
        return false;
    };
    let local = (at_unix + new_york_offset(at_unix)).rem_euclid(DAY);
    (start..=end).contains(&local)
}

const DAY: i64 = 86_400;
const HOUR: i64 = 3_600;

/// "HH:MM" as seconds after midnight.
fn seconds_of_day(text: &str) -> Option<i64> {
    let (h, m) = text.split_once(':')?;
    let (h, m): (i64, i64) = (h.parse().ok()?, m.parse().ok()?);
    ((0..24).contains(&h) && (0..60).contains(&m)).then_some(h * HOUR + m * 60)
}

/// UTC offset of America/New_York under the rules in force since 2007: daylight time from 02:00 on
/// the second Sunday of March to 02:00 on the first Sunday of November.
fn new_york_offset(at_unix: i64) -> i64 {
    let year = year_of(at_unix.div_euclid(DAY));
    let begins = first_sunday(days_before(year, 3) + 7) * DAY + 7 * HOUR;
    let ends = first_sunday(days_before(year, 11)) * DAY + 6 * HOUR;
    if (begins..ends).contains(&at_unix) {
        -4 * HOUR
    } else {
        -5 * HOUR
    }
}

/// The first Sunday on or after the given day (days since 1970-01-01, a Thursday).
fn first_sunday(day: i64) -> i64 {
    day + (7 - (day + 4).rem_euclid(7)) % 7
}

/// Days from 1970-01-01 to the first day of `month` (3..=12) of `year`.
fn days_before(year: i64, month: i64) -> i64 {
    // Counting from 1 March keeps the leap day at the end of the counted year.
    let into_year = (153 * (month - 3) + 2) / 5;
    year * 365 + year.div_euclid(4) - year.div_euclid(100) + year.div_euclid(400) + into_year
        - 719_468
}

/// Calendar year of a day counted from 1970-01-01.
fn year_of(day: i64) -> i64 {
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    // January and February belong to the next calendar year of the March-based count.
    yoe + era * 400 + i64::from(doy >= 306)
}
