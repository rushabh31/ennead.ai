//! Owner: task BE-LIVE. Live access: the five steps a human completes before a live account may
//! take new risk, and the pure decision whether a live order may go out.
//!
//! Nothing here reads the wall clock or the environment: `now` (wall clock, never run time) and the
//! operator flag are inputs. Failing closed is the rule: any missing fact refuses.
use crate::enums::Environment;
use chrono::{DateTime, Datelike, Duration, NaiveDate, TimeZone, Utc, Weekday};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// The phrase a human types to unlock live trading.
pub const UNLOCK_PHRASE: &str = "GO LIVE";

/// Where a run's prices come from. Every run today is a fixture session with synthetic symbols
/// and a simulated clock; only a real market-data run may open live risk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunSource {
    Fixture,
    Market,
}

/// Step 4: who decides each live entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveAuthority {
    /// "Review every proposal": a human approves each entry.
    Review,
    /// "Automatic execution": the mandate may authorise entries itself.
    Auto,
}

impl LiveAuthority {
    pub fn as_str(self) -> &'static str {
        match self {
            LiveAuthority::Review => "review",
            LiveAuthority::Auto => "auto",
        }
    }
}

impl std::str::FromStr for LiveAuthority {
    type Err = crate::error::DomainError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "review" => Ok(LiveAuthority::Review),
            "auto" => Ok(LiveAuthority::Auto),
            other => Err(crate::error::DomainError::Invalid(format!(
                "unknown live authority {other:?}"
            ))),
        }
    }
}

/// Step 4: how long the authority lasts. Stored as an absolute wall-clock timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExpiryChoice {
    /// Until 16:00 America/New_York of the current trading day.
    #[serde(rename = "session")]
    Session,
    #[serde(rename = "7d")]
    Days7,
    #[serde(rename = "30d")]
    Days30,
}

impl ExpiryChoice {
    pub fn as_str(self) -> &'static str {
        match self {
            ExpiryChoice::Session => "session",
            ExpiryChoice::Days7 => "7d",
            ExpiryChoice::Days30 => "30d",
        }
    }

    /// The absolute wall-clock expiry of an authority chosen at `now`.
    pub fn expires_at(self, now: DateTime<Utc>) -> DateTime<Utc> {
        self.expires_at_with_calendar(now, None)
    }

    /// [`Self::expires_at`] where "session" also honours the venue calendar's next close
    /// ([`session_close_with_calendar`]): a half day ends at its early close.
    pub fn expires_at_with_calendar(
        self,
        now: DateTime<Utc>,
        calendar_close: Option<DateTime<Utc>>,
    ) -> DateTime<Utc> {
        match self {
            ExpiryChoice::Session => session_close_with_calendar(now, calendar_close),
            ExpiryChoice::Days7 => now + Duration::days(7),
            ExpiryChoice::Days30 => now + Duration::days(30),
        }
    }
}

impl std::str::FromStr for ExpiryChoice {
    type Err = crate::error::DomainError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "session" => Ok(ExpiryChoice::Session),
            "7d" => Ok(ExpiryChoice::Days7),
            "30d" => Ok(ExpiryChoice::Days30),
            other => Err(crate::error::DomainError::Invalid(format!(
                "unknown expiry {other:?}"
            ))),
        }
    }
}

/// Whether US Eastern daylight time applies on local date `d` (at 16:00): from the second Sunday
/// of March to the first Sunday of November (rules since 2007).
fn eastern_dst(d: NaiveDate) -> bool {
    let nth_sunday = |month: u32, n: u32| -> NaiveDate {
        let first = NaiveDate::from_ymd_opt(d.year(), month, 1).expect("valid month");
        let to_sunday = (7 - first.weekday().num_days_from_sunday()) % 7;
        first + Duration::days(i64::from(to_sunday + 7 * (n - 1)))
    };
    d >= nth_sunday(3, 2) && d < nth_sunday(11, 1)
}

/// US Eastern's UTC offset on local date `d` (the [`eastern_dst`] rule). The shared helper: the
/// worker's calibration and the API's proposal dating both use it.
pub fn us_eastern_offset(d: NaiveDate) -> chrono::FixedOffset {
    chrono::FixedOffset::west_opt(if eastern_dst(d) { 4 } else { 5 } * 3600)
        .expect("a valid offset")
}

/// 16:00 America/New_York on local date `d`, in UTC.
fn eastern_close(d: NaiveDate) -> DateTime<Utc> {
    let offset = if eastern_dst(d) { 4 } else { 5 };
    let local = d.and_hms_opt(16, 0, 0).expect("valid time");
    Utc.from_utc_datetime(&local) + Duration::hours(offset)
}

/// "End of this session": 16:00 America/New_York of the current trading day, or of the next
/// weekday once today's close has passed. Exchange holidays are not known here.
pub fn session_close_after(now: DateTime<Utc>) -> DateTime<Utc> {
    // Starting a day early is harmless: earlier closes are skipped.
    let mut d = (now - Duration::hours(5)).date_naive();
    loop {
        let weekday = !matches!(d.weekday(), Weekday::Sat | Weekday::Sun);
        if weekday && eastern_close(d) > now {
            return eastern_close(d);
        }
        d += Duration::days(1);
    }
}

/// Exclusive upper bound of every live limit (USD).
pub const LIVE_LIMIT_MAX: Decimal = Decimal::from_parts(3_567_587_328, 232, 0, false, 0);

/// "End of this session" with the venue calendar: the earliest of the weekday rule
/// ([`session_close_after`]) and the calendar's next close after `now` (`calendar_close`, from
/// the ingested venue calendar, which knows holidays and half days). Never later than the
/// weekday rule, so a missing or stale calendar can only shorten nothing: it falls back to it.
pub fn session_close_with_calendar(
    now: DateTime<Utc>,
    calendar_close: Option<DateTime<Utc>>,
) -> DateTime<Utc> {
    let rule = session_close_after(now);
    match calendar_close {
        Some(close) if close > now => close.min(rule),
        _ => rule,
    }
}

/// Step 3: the live limits (USD, Decimal).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveLimits {
    /// Allocation.
    pub capital: Decimal,
    /// Planned loss per trade.
    pub planned_loss: Decimal,
    /// Gap stress limit.
    pub stress_limit: Decimal,
    /// Daily loss ceiling.
    pub daily_loss: Decimal,
}

impl LiveLimits {
    /// Positive amounts with loss <= stress <= allocation and loss <= daily, each below
    /// [`LIVE_LIMIT_MAX`] with at most two decimal places (stored as numeric(24,8): an
    /// out-of-range value is a 422 here, never a database error).
    pub fn validate(&self) -> Result<(), &'static str> {
        let all = [
            self.capital,
            self.planned_loss,
            self.stress_limit,
            self.daily_loss,
        ];
        if all.iter().any(|v| *v <= Decimal::ZERO) {
            return Err("Every live limit must be greater than zero.");
        }
        if all
            .iter()
            .any(|v| *v >= LIVE_LIMIT_MAX || v.normalize().scale() > 2)
        {
            return Err(
                "Every live limit must be below 1,000,000,000,000.00 USD with at most two decimal places.",
            );
        }
        if self.planned_loss > self.stress_limit || self.stress_limit > self.capital {
            return Err("Planned loss must not exceed the gap stress limit, nor the stress limit the allocation.");
        }
        if self.planned_loss > self.daily_loss {
            return Err("Planned loss per trade must not exceed the daily loss ceiling.");
        }
        Ok(())
    }
}

/// Step 1, as stored: the live account's chosen connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveConnection {
    /// `alpaca` | `robinhood_mcp` | `simulator`.
    pub broker: String,
    pub environment: Environment,
    pub withdrawn: bool,
    pub alias: Option<String>,
    pub credential_ref: Option<String>,
}

impl LiveConnection {
    fn configured(&self) -> bool {
        !self.withdrawn
            && self.alias.as_deref().is_some_and(|a| !a.trim().is_empty())
            && self
                .credential_ref
                .as_deref()
                .and_then(|r| r.strip_prefix("vault:"))
                .is_some_and(|r| !r.is_empty())
    }
}

/// Everything the gate needs to know, read in one place. `None` means not set (or unreadable).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LiveFacts {
    /// `DESK_LIVE_TRADING=enabled` on this process.
    pub operator_enabled: bool,
    /// The environment of the account the order is for.
    pub account_environment: Option<Environment>,
    /// `desk.account.entry_enabled` of the live account.
    pub account_entry_enabled: bool,
    pub connection: Option<LiveConnection>,
    /// At least one closed, reconciled paper trade in the same tenant.
    pub paper_proof: bool,
    pub limits: Option<LiveLimits>,
    pub authority: Option<LiveAuthority>,
    pub authority_expires_at: Option<DateTime<Utc>>,
    pub unlocked_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
    /// The live account holds exposure: an open live position (episode or lot), a working or
    /// unsent live order, a held reservation, or a live submission whose outcome is in flight or
    /// unknown. Read fresh with the other facts; not read (or unreadable) means `false`, which
    /// with the flag off is [`LiveMode::Off`] (fail closed).
    #[serde(default)]
    pub live_exposure: bool,
}

impl LiveFacts {
    /// The live mode these facts put the account in.
    pub fn mode(&self) -> LiveMode {
        LiveMode::resolve(self.operator_enabled, self.live_exposure)
    }
}

/// How much a live account may do, from the operator flag and its live exposure (user decision
/// D3, 2026-12-01: an exits-only supervisor runs with the operator flag off).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveMode {
    /// `DESK_LIVE_TRADING=enabled`. Entries additionally need conditions (b)-(d)
    /// ([`live_ready`]); exits route even after a revoke or an expiry, as before.
    Full,
    /// The flag is off and the live account has exposure: stops, targets, time stops, cancels
    /// and flatten of that exposure still route, bounded by the position
    /// ([`exits_only_allows`]). Entries, unlock and GO LIVE are refused.
    ExitsOnly,
    /// The flag is off and nothing is exposed: nothing goes to a live venue.
    Off,
}

impl LiveMode {
    pub fn resolve(operator_enabled: bool, live_exposure: bool) -> Self {
        match (operator_enabled, live_exposure) {
            (true, _) => LiveMode::Full,
            (false, true) => LiveMode::ExitsOnly,
            (false, false) => LiveMode::Off,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            LiveMode::Full => "full",
            LiveMode::ExitsOnly => "exits_only",
            LiveMode::Off => "off",
        }
    }
}

/// The command about to leave for the venue, as the venue will see it: never its intent label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutgoingCommand {
    /// A cancel of a working order (of any kind).
    pub cancel: bool,
    /// The order's side is sell.
    pub sell: bool,
    /// The quantity the venue is asked to work (a replace's new quantity).
    pub qty: i64,
}

/// [`LiveMode::ExitsOnly`]: whether `cmd` only reduces or protects the existing position. The
/// desk is long only. A cancel always passes. A buy never does. A sell (exit, flatten,
/// protective stop place, replace or shrink) passes only while its quantity is positive and
/// does not exceed `held` (shares the books hold of that instrument) net of
/// `other_working_sells` (leaves of the account's other working sells of it), so it can never
/// open or flip a position.
pub fn exits_only_allows(
    cmd: OutgoingCommand,
    held: i64,
    other_working_sells: i64,
) -> Result<(), LiveRefusal> {
    if cmd.cancel {
        return Ok(());
    }
    if !cmd.sell {
        return Err(LiveRefusal::ExitsOnlyEntry);
    }
    if cmd.qty <= 0 || cmd.qty > held.saturating_sub(other_working_sells.max(0)) {
        return Err(LiveRefusal::ExitExceedsPosition);
    }
    Ok(())
}

/// What is about to be sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveAction {
    /// New risk: an entry, a requote, an automatically authorised run. `automatic` is true when
    /// no human approved this entry (mandate authority).
    Entry {
        run_source: RunSource,
        automatic: bool,
    },
    /// Reducing or protecting existing risk: protective stops, exits, cancels, the user's flatten.
    Exit,
}

/// Why a live order may not go out. Every variant maps to `LIVE_DISABLED`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveRefusal {
    OperatorDisabled,
    NotLiveAccount,
    NoConnection,
    RobinhoodLive,
    ConnectionNotAlpacaLive,
    NoPaperProof,
    NoLimits,
    InvalidLimits,
    NoAuthority,
    NotUnlocked,
    Revoked,
    AuthorityExpired,
    AccountLocked,
    ReviewRequired,
    FixtureRun,
    /// Exits-only (flag off, D3): a buy or other new risk.
    ExitsOnlyEntry,
    /// Exits-only (flag off, D3): a sell larger than the position net of other working sells.
    ExitExceedsPosition,
}

impl LiveRefusal {
    pub fn message(self) -> &'static str {
        match self {
            LiveRefusal::OperatorDisabled => {
                "Live trading is turned off by the operator. Nothing can be sent to a live broker."
            }
            LiveRefusal::NotLiveAccount => "This is not a live account.",
            LiveRefusal::NoConnection => "Live trading is locked: choose a live broker connection.",
            LiveRefusal::RobinhoodLive => "Robinhood live is not supported.",
            LiveRefusal::ConnectionNotAlpacaLive => {
                "Live trading is locked: the live account must route to Alpaca live."
            }
            LiveRefusal::NoPaperProof => {
                "Live trading is locked: close and reconcile at least one paper trade first."
            }
            LiveRefusal::NoLimits => "Live trading is locked: save the live limits.",
            LiveRefusal::InvalidLimits => {
                "Live trading is locked: the live limits are inconsistent."
            }
            LiveRefusal::NoAuthority => "Live trading is locked: choose the live authority.",
            LiveRefusal::NotUnlocked => "Live trading is locked: type GO LIVE to unlock.",
            LiveRefusal::Revoked => "Live trading was revoked. Unlock again to trade live.",
            LiveRefusal::AuthorityExpired => {
                "Live authority has expired. Unlock again to trade live."
            }
            LiveRefusal::AccountLocked => "Live trading is locked on this account.",
            LiveRefusal::ReviewRequired => {
                "Live authority requires a human to approve every proposal."
            }
            LiveRefusal::FixtureRun => "Live entries need a real market-data run.",
            LiveRefusal::ExitsOnlyEntry => {
                "Live trading is turned off by the operator: only exits of existing live exposure route."
            }
            LiveRefusal::ExitExceedsPosition => {
                "Live trading is turned off by the operator: an exit may not sell more than the position holds."
            }
        }
    }
}

fn routes_to_alpaca_live(facts: &LiveFacts) -> Result<(), LiveRefusal> {
    if facts.account_environment != Some(Environment::Live) {
        return Err(LiveRefusal::NotLiveAccount);
    }
    let c = facts.connection.as_ref().ok_or(LiveRefusal::NoConnection)?;
    if c.broker == "robinhood_mcp" {
        return Err(LiveRefusal::RobinhoodLive);
    }
    if c.broker != "alpaca" || c.environment != Environment::Live || !c.configured() {
        return Err(LiveRefusal::ConnectionNotAlpacaLive);
    }
    Ok(())
}

/// Conditions (a)-(d): the operator flag, all five steps, an unexpired and unrevoked authority,
/// an Alpaca live connection. `now` is wall clock.
pub fn live_ready(facts: &LiveFacts, now: DateTime<Utc>) -> Result<(), LiveRefusal> {
    if !facts.operator_enabled {
        return Err(LiveRefusal::OperatorDisabled);
    }
    routes_to_alpaca_live(facts)?;
    if !facts.paper_proof {
        return Err(LiveRefusal::NoPaperProof);
    }
    let limits = facts.limits.ok_or(LiveRefusal::NoLimits)?;
    if limits.validate().is_err() {
        return Err(LiveRefusal::InvalidLimits);
    }
    let (Some(_), Some(expires_at)) = (facts.authority, facts.authority_expires_at) else {
        return Err(LiveRefusal::NoAuthority);
    };
    if facts.revoked_at.is_some() {
        return Err(LiveRefusal::Revoked);
    }
    if facts.unlocked_at.is_none() {
        return Err(LiveRefusal::NotUnlocked);
    }
    if now >= expires_at {
        return Err(LiveRefusal::AuthorityExpired);
    }
    if !facts.account_entry_enabled {
        return Err(LiveRefusal::AccountLocked);
    }
    Ok(())
}

/// Whether `action` may be sent on a live account. Entries need everything in [`live_ready`],
/// a human approval under "Review every proposal", and a market-data run. Exits on an existing
/// position only need a live account and a mode other than [`LiveMode::Off`]: the operator flag,
/// or (user decision D3, exits-only) live exposure with the flag off; in exits-only the caller
/// also bounds the command by the position ([`exits_only_allows`]). Revoking or expiring the authority,
/// re-choosing the step-1 connection or a failed paper-proof read never strands a position
/// without its protection. The venue is the intent's own: a live intent is always `alpaca_live`
/// (database check `order_intent_gateway_environment_check`), and the worker consults this gate
/// only for intents of its Alpaca live gateway, so the account's *current* connection plays no
/// part in an exit (finding R1-1).
pub fn live_gate(
    facts: &LiveFacts,
    action: LiveAction,
    now: DateTime<Utc>,
) -> Result<(), LiveRefusal> {
    match action {
        LiveAction::Exit => {
            if facts.mode() == LiveMode::Off {
                return Err(LiveRefusal::OperatorDisabled);
            }
            if facts.account_environment != Some(Environment::Live) {
                return Err(LiveRefusal::NotLiveAccount);
            }
            Ok(())
        }
        LiveAction::Entry {
            run_source,
            automatic,
        } => {
            live_ready(facts, now)?;
            if automatic && facts.authority != Some(LiveAuthority::Auto) {
                return Err(LiveRefusal::ReviewRequired);
            }
            if run_source != RunSource::Market {
                return Err(LiveRefusal::FixtureRun);
            }
            Ok(())
        }
    }
}

/// Live-readiness reconciliation break kinds (live-readiness plan W0, migration 0031; design
/// `docs/superpowers/specs/live/00-live-design.md`). Constants only: nothing here changes
/// [`live_ready`], [`live_gate`], [`LiveMode`] or [`exits_only_allows`]. Each break blocks new
/// live entries where its writer checks it; stops and exits still route.
pub mod break_kind {
    /// The live venue could not be read N times in a row (`desk.venue_health`). Critical.
    pub const VENUE_UNREADABLE: &str = "venue_unreadable";
    /// Live shares without a protective stop at the venue past the two-readings grace. Critical.
    pub const UNPROTECTED_POSITION: &str = "unprotected_position";
    /// The live venue account no longer matches its GO LIVE baseline (`desk.live_baseline`).
    /// Critical.
    pub const LIVE_BASELINE_DRIFT: &str = "live_baseline_drift";
    /// A live holding outside the desk's instruments. Warning.
    pub const FOREIGN_HOLDING: &str = "foreign_holding";
    /// The operator flag is off while the live account holds exposure (exits-only). Warning.
    pub const LIVE_EXPOSURE_FLAG_OFF: &str = "live_exposure_flag_off";

    pub const CRITICAL: &str = "critical";
    pub const WARNING: &str = "warning";

    /// Every live-readiness kind with the severity its writer gives the break, in the order of
    /// `contracts/test-vectors/live-access.json#readiness.break_kinds`.
    pub const ALL: [(&str, &str); 5] = [
        (VENUE_UNREADABLE, CRITICAL),
        (UNPROTECTED_POSITION, CRITICAL),
        (LIVE_BASELINE_DRIFT, CRITICAL),
        (FOREIGN_HOLDING, WARNING),
        (LIVE_EXPOSURE_FLAG_OFF, WARNING),
    ];
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    /// The constants are the golden kinds and severities of the test vector.
    #[test]
    fn break_kinds_match_the_readiness_vector() {
        let raw = include_str!("../../../contracts/test-vectors/live-access.json");
        let doc: serde_json::Value = serde_json::from_str(raw).expect("live-access.json parses");
        let kinds = doc["readiness"]["break_kinds"]
            .as_object()
            .expect("readiness.break_kinds");
        assert_eq!(kinds.len(), break_kind::ALL.len());
        for (kind, severity) in break_kind::ALL {
            assert_eq!(kinds[kind].as_str(), Some(severity), "{kind}");
        }
    }

    fn at(s: &str) -> DateTime<Utc> {
        s.parse().unwrap()
    }

    fn now() -> DateTime<Utc> {
        at("2026-12-01T15:00:00Z")
    }

    fn ready() -> LiveFacts {
        LiveFacts {
            operator_enabled: true,
            account_environment: Some(Environment::Live),
            account_entry_enabled: true,
            connection: Some(LiveConnection {
                broker: "alpaca".into(),
                environment: Environment::Live,
                withdrawn: false,
                alias: Some("Main".into()),
                credential_ref: Some("vault:alpaca-live".into()),
            }),
            paper_proof: true,
            limits: Some(LiveLimits {
                capital: dec!(2050),
                planned_loss: dec!(25),
                stress_limit: dec!(55),
                daily_loss: dec!(100),
            }),
            authority: Some(LiveAuthority::Review),
            authority_expires_at: Some(at("2026-12-01T21:00:00Z")),
            unlocked_at: Some(at("2026-12-01T14:00:00Z")),
            revoked_at: None,
            live_exposure: false,
        }
    }

    const HUMAN_MARKET: LiveAction = LiveAction::Entry {
        run_source: RunSource::Market,
        automatic: false,
    };

    #[test]
    fn all_conditions_met_allows_a_human_entry_from_a_market_run() {
        assert_eq!(live_ready(&ready(), now()), Ok(()));
        assert_eq!(live_gate(&ready(), HUMAN_MARKET, now()), Ok(()));
        assert_eq!(live_gate(&ready(), LiveAction::Exit, now()), Ok(()));
    }

    #[test]
    fn default_facts_refuse_everything() {
        let f = LiveFacts::default();
        assert_eq!(live_ready(&f, now()), Err(LiveRefusal::OperatorDisabled));
        assert_eq!(
            live_gate(&f, LiveAction::Exit, now()),
            Err(LiveRefusal::OperatorDisabled)
        );
        assert_eq!(
            live_gate(&f, HUMAN_MARKET, now()),
            Err(LiveRefusal::OperatorDisabled)
        );
    }

    #[test]
    fn each_single_missing_condition_refuses_an_entry() {
        type Case = (fn(&mut LiveFacts), LiveRefusal);
        let cases: [Case; 16] = [
            (
                |f| f.operator_enabled = false,
                LiveRefusal::OperatorDisabled,
            ),
            (
                |f| f.account_environment = None,
                LiveRefusal::NotLiveAccount,
            ),
            (
                |f| f.account_environment = Some(Environment::Paper),
                LiveRefusal::NotLiveAccount,
            ),
            (|f| f.connection = None, LiveRefusal::NoConnection),
            (
                |f| f.connection.as_mut().unwrap().broker = "robinhood_mcp".into(),
                LiveRefusal::RobinhoodLive,
            ),
            (
                |f| f.connection.as_mut().unwrap().environment = Environment::Paper,
                LiveRefusal::ConnectionNotAlpacaLive,
            ),
            (
                |f| f.connection.as_mut().unwrap().withdrawn = true,
                LiveRefusal::ConnectionNotAlpacaLive,
            ),
            (
                |f| f.connection.as_mut().unwrap().credential_ref = Some("vault:".into()),
                LiveRefusal::ConnectionNotAlpacaLive,
            ),
            (
                |f| f.connection.as_mut().unwrap().alias = None,
                LiveRefusal::ConnectionNotAlpacaLive,
            ),
            (|f| f.paper_proof = false, LiveRefusal::NoPaperProof),
            (|f| f.limits = None, LiveRefusal::NoLimits),
            (
                |f| f.limits.as_mut().unwrap().planned_loss = dec!(60),
                LiveRefusal::InvalidLimits,
            ),
            (|f| f.authority = None, LiveRefusal::NoAuthority),
            (|f| f.authority_expires_at = None, LiveRefusal::NoAuthority),
            (|f| f.unlocked_at = None, LiveRefusal::NotUnlocked),
            (
                |f| f.account_entry_enabled = false,
                LiveRefusal::AccountLocked,
            ),
        ];
        for (break_it, want) in cases {
            let mut f = ready();
            break_it(&mut f);
            assert_eq!(live_gate(&f, HUMAN_MARKET, now()), Err(want), "{want:?}");
            assert_eq!(live_ready(&f, now()), Err(want), "{want:?}");
        }
    }

    #[test]
    fn revoked_refuses_even_when_unlocked() {
        let mut f = ready();
        f.revoked_at = Some(at("2026-12-01T14:30:00Z"));
        assert_eq!(
            live_gate(&f, HUMAN_MARKET, now()),
            Err(LiveRefusal::Revoked)
        );
    }

    #[test]
    fn expiry_is_wall_clock_and_inclusive() {
        let f = ready();
        let expiry = f.authority_expires_at.unwrap();
        let just_before = expiry - Duration::seconds(1);
        assert_eq!(live_gate(&f, HUMAN_MARKET, just_before), Ok(()));
        assert_eq!(
            live_gate(&f, HUMAN_MARKET, expiry),
            Err(LiveRefusal::AuthorityExpired)
        );
        assert_eq!(
            live_gate(&f, HUMAN_MARKET, expiry + Duration::days(1)),
            Err(LiveRefusal::AuthorityExpired)
        );
    }

    #[test]
    fn fixture_runs_never_open_live_risk() {
        let fixture = LiveAction::Entry {
            run_source: RunSource::Fixture,
            automatic: false,
        };
        assert_eq!(
            live_gate(&ready(), fixture, now()),
            Err(LiveRefusal::FixtureRun)
        );
        assert_eq!(
            LiveRefusal::FixtureRun.message(),
            "Live entries need a real market-data run."
        );
    }

    #[test]
    fn automatic_entries_need_automatic_authority() {
        let auto = LiveAction::Entry {
            run_source: RunSource::Market,
            automatic: true,
        };
        assert_eq!(
            live_gate(&ready(), auto, now()),
            Err(LiveRefusal::ReviewRequired)
        );
        let mut f = ready();
        f.authority = Some(LiveAuthority::Auto);
        assert_eq!(live_gate(&f, auto, now()), Ok(()));
        assert_eq!(live_gate(&f, HUMAN_MARKET, now()), Ok(()));
    }

    #[test]
    fn exits_survive_revoke_and_expiry_but_not_the_flag() {
        let mut f = ready();
        f.revoked_at = Some(at("2026-12-01T14:30:00Z"));
        f.unlocked_at = None;
        f.account_entry_enabled = false;
        f.authority = None;
        f.authority_expires_at = None;
        f.limits = None;
        f.paper_proof = false;
        assert_eq!(live_gate(&f, LiveAction::Exit, now()), Ok(()));
        // Flipped for user decision D3 (2026-12-01, exits-only supervisor): with the flag off an
        // exit still routes while the account has live exposure (ExitsOnly); with no exposure
        // (Off) it is refused as before.
        let mut off = f.clone();
        off.operator_enabled = false;
        assert_eq!(
            live_gate(&off, LiveAction::Exit, now()),
            Err(LiveRefusal::OperatorDisabled)
        );
        off.live_exposure = true;
        assert_eq!(live_gate(&off, LiveAction::Exit, now()), Ok(()));
        // R1-1: the exit goes to the venue holding the shares (the intent's own alpaca_live
        // gateway), so re-choosing step 1 (Robinhood, a paper connection, none) never strands it.
        let mut rh = f.clone();
        rh.connection.as_mut().unwrap().broker = "robinhood_mcp".into();
        assert_eq!(live_gate(&rh, LiveAction::Exit, now()), Ok(()));
        let mut none = f.clone();
        none.connection = None;
        assert_eq!(live_gate(&none, LiveAction::Exit, now()), Ok(()));
        // Entries still need the Alpaca live connection.
        let mut rh_ready = ready();
        rh_ready.connection.as_mut().unwrap().broker = "robinhood_mcp".into();
        assert_eq!(
            live_gate(&rh_ready, HUMAN_MARKET, now()),
            Err(LiveRefusal::RobinhoodLive)
        );
        let mut paper = f;
        paper.account_environment = Some(Environment::Paper);
        assert_eq!(
            live_gate(&paper, LiveAction::Exit, now()),
            Err(LiveRefusal::NotLiveAccount)
        );
    }

    // User decision D3 (2026-12-01): an exits-only supervisor runs with the operator flag off.
    #[test]
    fn mode_is_full_with_the_flag_exits_only_with_exposure_and_off_otherwise() {
        assert_eq!(LiveMode::resolve(true, false), LiveMode::Full);
        assert_eq!(LiveMode::resolve(true, true), LiveMode::Full);
        assert_eq!(LiveMode::resolve(false, true), LiveMode::ExitsOnly);
        assert_eq!(LiveMode::resolve(false, false), LiveMode::Off);
        // Fail closed: default facts (nothing read) are Off.
        assert_eq!(LiveFacts::default().mode(), LiveMode::Off);
        let mut f = ready();
        assert_eq!(f.mode(), LiveMode::Full);
        f.operator_enabled = false;
        assert_eq!(f.mode(), LiveMode::Off);
        f.live_exposure = true;
        assert_eq!(f.mode(), LiveMode::ExitsOnly);
        for (m, s) in [
            (LiveMode::Full, "full"),
            (LiveMode::ExitsOnly, "exits_only"),
            (LiveMode::Off, "off"),
        ] {
            assert_eq!(m.as_str(), s);
            assert_eq!(serde_json::to_value(m).unwrap(), s);
        }
        // Older serialised facts (no exposure field) read as no exposure.
        let mut v = serde_json::to_value(LiveFacts::default()).unwrap();
        v.as_object_mut().unwrap().remove("live_exposure");
        let back: LiveFacts = serde_json::from_value(v).unwrap();
        assert!(!back.live_exposure);
    }

    #[test]
    fn exits_only_routes_exits_for_exposure_and_never_entries() {
        let mut f = ready();
        f.operator_enabled = false;
        f.live_exposure = true;
        assert_eq!(live_gate(&f, LiveAction::Exit, now()), Ok(()));
        assert_eq!(
            live_gate(&f, HUMAN_MARKET, now()),
            Err(LiveRefusal::OperatorDisabled)
        );
        let auto = LiveAction::Entry {
            run_source: RunSource::Market,
            automatic: true,
        };
        f.authority = Some(LiveAuthority::Auto);
        assert_eq!(
            live_gate(&f, auto, now()),
            Err(LiveRefusal::OperatorDisabled)
        );
        assert_eq!(live_ready(&f, now()), Err(LiveRefusal::OperatorDisabled));
        // Exits-only still needs a live account.
        let mut paper = f.clone();
        paper.account_environment = Some(Environment::Paper);
        assert_eq!(
            live_gate(&paper, LiveAction::Exit, now()),
            Err(LiveRefusal::NotLiveAccount)
        );
        // Revoked or expired authority does not matter to an exit in exits-only either.
        f.revoked_at = Some(at("2026-12-01T14:30:00Z"));
        assert_eq!(live_gate(&f, LiveAction::Exit, now()), Ok(()));
    }

    #[test]
    fn exits_only_command_is_bounded_by_the_position() {
        let sell = |qty| OutgoingCommand {
            cancel: false,
            sell: true,
            qty,
        };
        // A sell up to the shares held, net of other working sells.
        assert_eq!(exits_only_allows(sell(100), 100, 0), Ok(()));
        assert_eq!(exits_only_allows(sell(60), 100, 40), Ok(()));
        // Never more: it would open or flip a position.
        assert_eq!(
            exits_only_allows(sell(61), 100, 40),
            Err(LiveRefusal::ExitExceedsPosition)
        );
        assert_eq!(
            exits_only_allows(sell(1), 0, 0),
            Err(LiveRefusal::ExitExceedsPosition)
        );
        assert_eq!(
            exits_only_allows(sell(1), 100, 150),
            Err(LiveRefusal::ExitExceedsPosition)
        );
        assert_eq!(
            exits_only_allows(sell(0), 100, 0),
            Err(LiveRefusal::ExitExceedsPosition)
        );
        // A protective stop shrink (smaller qty) is a sell within the position.
        assert_eq!(exits_only_allows(sell(30), 100, 0), Ok(()));
        // Buys never go out in exits-only, whatever their label.
        let buy = OutgoingCommand {
            cancel: false,
            sell: false,
            qty: 1,
        };
        assert_eq!(
            exits_only_allows(buy, 100, 0),
            Err(LiveRefusal::ExitsOnlyEntry)
        );
        // A cancel of anything (a working entry included) only reduces.
        let cancel = OutgoingCommand {
            cancel: true,
            sell: false,
            qty: 5,
        };
        assert_eq!(exits_only_allows(cancel, 0, 0), Ok(()));
    }

    #[test]
    fn limits_follow_the_cross_field_rule() {
        let ok = ready().limits.unwrap();
        assert_eq!(ok.validate(), Ok(()));
        let equal = LiveLimits {
            capital: dec!(50),
            planned_loss: dec!(50),
            stress_limit: dec!(50),
            daily_loss: dec!(50),
        };
        assert_eq!(equal.validate(), Ok(()));
        for bad in [
            LiveLimits {
                planned_loss: dec!(0),
                ..ok
            },
            LiveLimits {
                capital: dec!(-1),
                ..ok
            },
            LiveLimits {
                planned_loss: dec!(56),
                ..ok
            },
            LiveLimits {
                stress_limit: dec!(2051),
                ..ok
            },
            LiveLimits {
                daily_loss: dec!(24.99),
                ..ok
            },
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn session_expiry_is_four_pm_new_york() {
        // December: EST, 16:00 = 21:00 UTC.
        assert_eq!(
            session_close_after(at("2026-12-01T15:00:00Z")),
            at("2026-12-01T21:00:00Z")
        );
        // July: EDT, 16:00 = 20:00 UTC.
        assert_eq!(
            session_close_after(at("2026-07-15T13:30:00Z")),
            at("2026-07-15T20:00:00Z")
        );
        // After the close: the next weekday's.
        assert_eq!(
            session_close_after(at("2026-12-01T21:00:00Z")),
            at("2026-12-02T21:00:00Z")
        );
        // Friday evening, Saturday: Monday's.
        assert_eq!(
            session_close_after(at("2026-12-04T22:00:00Z")),
            at("2026-12-07T21:00:00Z")
        );
        assert_eq!(
            session_close_after(at("2026-12-05T12:00:00Z")),
            at("2026-12-07T21:00:00Z")
        );
        // Late evening New York time, already the next UTC day.
        assert_eq!(
            session_close_after(at("2026-12-02T04:30:00Z")),
            at("2026-12-02T21:00:00Z")
        );
        // DST boundaries 2026: 8 March and 1 November.
        assert_eq!(
            session_close_after(at("2026-03-06T15:00:00Z")),
            at("2026-03-06T21:00:00Z")
        );
        assert_eq!(
            session_close_after(at("2026-03-09T15:00:00Z")),
            at("2026-03-09T20:00:00Z")
        );
        assert_eq!(
            session_close_after(at("2026-10-30T15:00:00Z")),
            at("2026-10-30T20:00:00Z")
        );
        assert_eq!(
            session_close_after(at("2026-11-02T15:00:00Z")),
            at("2026-11-02T21:00:00Z")
        );
    }

    #[test]
    fn session_expiry_honours_the_venue_calendar_but_is_never_later_than_the_rule() {
        let n = now();
        // Half day (e.g. the day after Thanksgiving): the calendar closes at 13:00 New York.
        let half_day = at("2026-12-01T18:00:00Z");
        assert_eq!(session_close_with_calendar(n, Some(half_day)), half_day);
        assert_eq!(
            ExpiryChoice::Session.expires_at_with_calendar(n, Some(half_day)),
            half_day
        );
        // No calendar, or one already past: the weekday rule.
        assert_eq!(
            session_close_with_calendar(n, None),
            at("2026-12-01T21:00:00Z")
        );
        assert_eq!(
            session_close_with_calendar(n, Some(at("2026-12-01T14:00:00Z"))),
            at("2026-12-01T21:00:00Z")
        );
        // A calendar close later than the rule (a holiday today) never extends the authority.
        assert_eq!(
            session_close_with_calendar(n, Some(at("2026-12-02T21:00:00Z"))),
            at("2026-12-01T21:00:00Z")
        );
        assert_eq!(
            ExpiryChoice::Days7.expires_at_with_calendar(n, Some(half_day)),
            n + Duration::days(7)
        );
    }

    #[test]
    fn limits_out_of_range_are_refused_not_stored() {
        let ok = ready().limits.unwrap();
        for bad in [
            LiveLimits {
                capital: LIVE_LIMIT_MAX,
                ..ok
            },
            LiveLimits {
                capital: dec!(99999999999999999999),
                daily_loss: dec!(99999999999999999999),
                stress_limit: dec!(99999999999999999999),
                ..ok
            },
            LiveLimits {
                planned_loss: dec!(25.001),
                ..ok
            },
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
        assert_eq!(LIVE_LIMIT_MAX, dec!(1000000000000));
        assert_eq!(
            LiveLimits {
                capital: dec!(999999999999.99),
                ..ok
            }
            .validate(),
            Ok(())
        );
        assert_eq!(
            LiveLimits {
                planned_loss: dec!(25.000),
                ..ok
            }
            .validate(),
            Ok(())
        );
    }

    #[test]
    fn expiry_choices_are_absolute() {
        let n = now();
        assert_eq!(
            ExpiryChoice::Session.expires_at(n),
            at("2026-12-01T21:00:00Z")
        );
        assert_eq!(ExpiryChoice::Days7.expires_at(n), n + Duration::days(7));
        assert_eq!(ExpiryChoice::Days30.expires_at(n), n + Duration::days(30));
        for c in [
            ExpiryChoice::Session,
            ExpiryChoice::Days7,
            ExpiryChoice::Days30,
        ] {
            assert_eq!(c.as_str().parse::<ExpiryChoice>().unwrap(), c);
            assert_eq!(serde_json::to_value(c).unwrap(), c.as_str());
        }
        assert!("1d".parse::<ExpiryChoice>().is_err());
        assert_eq!(
            "auto".parse::<LiveAuthority>().unwrap(),
            LiveAuthority::Auto
        );
        assert!("Auto".parse::<LiveAuthority>().is_err());
    }
}
