//! Mandate policy gates (SC-6): one property per gate, plus order and message checks against
//! contracts/test-vectors/numeric.json#gates.
use domain::enums::GateCode;
use domain::policy::MandatePolicy;
use proptest::prelude::*;
use risk::policy::{evaluate_policy, in_trading_window, PolicyContext, PolicyGuards};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::Value;

/// 2026-11-20T15:10:00Z, 10:10 ET: the fixture decision.
const AT: i64 = 1_795_187_400;

fn vectors() -> Value {
    serde_json::from_str(include_str!("../../../contracts/test-vectors/numeric.json")).unwrap()
}

/// The seeded mandate buying the fixture proposal: every gate passes.
fn base() -> PolicyContext {
    PolicyContext {
        policy: MandatePolicy::default(),
        capital: dec!(2050),
        at_unix: AT,
        quote_age_ms: Some(400),
        order_types: vec!["limit".into(), "stop".into()],
        quantity: 40,
        limit_price: dec!(50.05),
        reference_price: Some(dec!(50.00)),
        reference_volume: Some(26_700),
        daily_loss_latched: false,
        drawdown_breached: false,
        cooldown_active: false,
        active_positions: 0,
        adds_position: true,
        orders_today: 0,
        gross_exposure: Decimal::ZERO,
        account_exposure: Decimal::ZERO,
        issuer_exposure: Decimal::ZERO,
        can_hold_overnight: false,
        guards: PolicyGuards::default(),
        market_data_blocks: None,
    }
}

fn code(c: &PolicyContext) -> Option<GateCode> {
    evaluate_policy(c).map(|(code, _)| code)
}

fn expect(c: &PolicyContext, gate: GateCode, tripped: bool) -> Result<(), TestCaseError> {
    let got = code(c);
    prop_assert_eq!(got, tripped.then_some(gate));
    Ok(())
}

#[test]
fn the_seeded_context_passes_every_gate() {
    assert_eq!(evaluate_policy(&base()), None);
}

/// Trips the gates one after another, last first: the earliest in the contract order wins, with
/// the contract's message.
#[test]
fn gates_follow_the_vector_order_and_messages() {
    let v = vectors();
    let order: Vec<&str> = v["gates"]["order"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    let start = order
        .iter()
        .position(|c| *c == "AUTHORITY_EXPIRED")
        .unwrap();
    let trips: [fn(&mut PolicyContext); 13] = [
        |c| c.policy.authority_expires_at = instant(AT),
        |c| c.policy.trading_window.start_et = "11:00".into(),
        |c| c.quote_age_ms = Some(5001),
        |c| c.order_types.push("market_on_close".into()),
        |c| c.daily_loss_latched = true,
        |c| c.drawdown_breached = true,
        |c| c.cooldown_active = true,
        |c| c.active_positions = 1,
        |c| c.orders_today = 10,
        |c| c.gross_exposure = dec!(49),
        |c| c.can_hold_overnight = true,
        |c| c.reference_price = Some(dec!(49)),
        |c| c.reference_volume = Some(1),
    ];
    assert_eq!(order.len() - start, trips.len());
    let mut c = base();
    for (i, trip) in trips.iter().enumerate().rev() {
        trip(&mut c);
        let (got, message) = evaluate_policy(&c).unwrap();
        let want = order[start + i];
        assert_eq!(got.as_str(), want);
        assert_eq!(message, v["gates"]["messages"][want].as_str().unwrap());
    }
}

/// `authority_expires_at` is a chrono type this crate does not depend on: build it by serde.
/// Takes seconds on 2026-11-20 (UTC).
fn instant<T: serde::de::DeserializeOwned>(unix: i64) -> T {
    let s = unix - (AT - 15 * 3600 - 600);
    assert!((0..86_400).contains(&s));
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    serde_json::from_value(serde_json::json!(format!(
        "2026-11-20T{h:02}:{m:02}:{s:02}Z"
    )))
    .unwrap()
}

#[test]
fn trading_window_follows_new_york_daylight_saving() {
    let w = MandatePolicy::default().trading_window; // 09:35..15:45 ET
    let at = |unix| in_trading_window(&w, unix);
    // 2026-03-06 is EST (UTC-5), 2026-03-09 is EDT (UTC-4): 13:35Z is 08:35 then 09:35.
    assert!(!at(1_772_804_100));
    assert!(at(1_773_063_300));
    // 2026-10-30 EDT: 19:45Z is 15:45. 2026-11-02 EST: 19:46Z is 14:46 and 20:45Z is 15:45.
    assert!(at(1_793_389_500));
    assert!(!at(1_793_389_560));
    assert!(at(1_793_648_760));
    assert!(at(1_793_652_300));
    assert!(!at(1_793_652_360));
}

#[test]
fn an_unreadable_trading_window_fails_closed() {
    let mut c = base();
    c.policy.trading_window.end_et = "late".into();
    assert_eq!(code(&c), Some(GateCode::TradingWindow));
}

#[test]
fn missing_market_references_fail_closed() {
    let mut c = base();
    c.quote_age_ms = None;
    assert_eq!(code(&c), Some(GateCode::QuoteStale));
    let mut c = base();
    c.reference_price = None;
    assert_eq!(code(&c), Some(GateCode::SlippageLimit));
    let mut c = base();
    c.reference_volume = None;
    assert_eq!(code(&c), Some(GateCode::ParticipationLimit));
}

#[test]
fn guards_default_to_on() {
    assert_eq!(
        PolicyGuards::default(),
        PolicyGuards {
            daily_loss: true,
            stale_data: true,
            authority_expiry: true
        }
    );
}

#[test]
fn a_guard_switched_off_skips_only_its_own_check() {
    let mut c = base();
    c.policy.authority_expires_at = instant(AT);
    c.quote_age_ms = Some(5001);
    c.daily_loss_latched = true;
    assert_eq!(code(&c), Some(GateCode::AuthorityExpired));
    c.guards.authority_expiry = false;
    assert_eq!(code(&c), Some(GateCode::QuoteStale));
    c.guards.stale_data = false;
    assert_eq!(code(&c), Some(GateCode::DailyLossLatched));
    c.guards.daily_loss = false;
    assert_eq!(code(&c), None);
    // Drawdown and cooldown are mandate limits, not guards.
    c.drawdown_breached = true;
    assert_eq!(code(&c), Some(GateCode::DrawdownLimit));
}

#[test]
fn market_run_staleness_follows_the_stale_data_guard() {
    let mut c = base();
    c.market_data_blocks = Some(false);
    assert_eq!(code(&c), None);
    c.market_data_blocks = Some(true);
    assert_eq!(code(&c), Some(GateCode::QuoteStale));
    c.guards.stale_data = false;
    assert_eq!(code(&c), None);
}

#[test]
fn the_stale_data_guard_never_admits_an_entry_without_a_quote() {
    let mut c = base();
    c.guards.stale_data = false;
    c.quote_age_ms = None;
    assert_eq!(code(&c), Some(GateCode::QuoteStale));
}

proptest! {
    #[test]
    fn authority_expired_at_or_after_the_expiry(offset in -1_800i64..1_800) {
        let mut c = base();
        c.policy.authority_expires_at = instant(AT);
        c.at_unix = AT + offset;
        expect(&c, GateCode::AuthorityExpired, offset >= 0)?;
    }

    #[test]
    fn trading_window_is_inclusive_in_eastern_time(second in 0i64..86_400) {
        let mut c = base();
        // 2026-11-20T05:00:00Z is midnight EST.
        c.at_unix = AT - 10 * 3600 - 600 + second;
        let outside = !(9 * 3600 + 35 * 60..=15 * 3600 + 45 * 60).contains(&second);
        expect(&c, GateCode::TradingWindow, outside)?;
    }

    #[test]
    fn quote_stale_beyond_the_maximum_age(age in 0u64..20_000, max in 0u64..20_000) {
        let mut c = base();
        c.quote_age_ms = Some(age);
        c.policy.max_quote_age_ms = max;
        expect(&c, GateCode::QuoteStale, age > max)?;
    }

    #[test]
    fn order_type_not_allowed_when_any_needed_type_is_missing(mask in 0u8..8) {
        let all = ["limit", "stop", "market"];
        let allowed: Vec<String> = all.iter().enumerate()
            .filter(|(i, _)| mask & (1 << i) != 0)
            .map(|(_, t)| t.to_string())
            .collect();
        let mut c = base();
        let missing = !allowed.iter().any(|t| t == "limit") || !allowed.iter().any(|t| t == "stop");
        c.policy.allowed_order_types = allowed;
        expect(&c, GateCode::OrderTypeNotAllowed, missing)?;
    }

    #[test]
    fn loss_state_flags_block_entries(latched: bool, drawdown: bool, cooldown: bool) {
        let mut c = base();
        c.daily_loss_latched = latched;
        c.drawdown_breached = drawdown;
        c.cooldown_active = cooldown;
        let want = if latched { Some(GateCode::DailyLossLatched) }
            else if drawdown { Some(GateCode::DrawdownLimit) }
            else if cooldown { Some(GateCode::LossCooldown) }
            else { None };
        prop_assert_eq!(code(&c), want);
    }

    #[test]
    fn max_active_positions_counts_the_new_one(open in 0u32..20, max in 0u32..20, adds: bool) {
        let mut c = base();
        c.active_positions = open;
        c.adds_position = adds;
        c.policy.max_active_positions = max;
        expect(&c, GateCode::MaxActivePositions, adds && open + 1 > max)?;
    }

    #[test]
    fn max_orders_per_day_is_reached(sent in 0u32..40, max in 0u32..40) {
        let mut c = base();
        c.orders_today = sent;
        c.policy.max_orders_per_day = max;
        expect(&c, GateCode::MaxOrdersPerDay, sent >= max)?;
    }

    #[test]
    fn exposure_limit_on_gross(held in 0i64..500_000, max in 0i64..800_000) {
        let mut c = base();
        c.capital = dec!(1000000);
        c.gross_exposure = Decimal::new(held, 2);
        c.policy.max_gross_exposure = Decimal::new(max, 2);
        let after = Decimal::new(held, 2) + dec!(2002);
        expect(&c, GateCode::ExposureLimit, after > Decimal::new(max, 2))?;
    }

    #[test]
    fn exposure_limit_on_issuer_share(held in 0i64..500_000, pct in 0i64..=100) {
        let mut c = base();
        c.capital = dec!(10000);
        c.policy.max_gross_exposure = dec!(1000000);
        c.issuer_exposure = Decimal::new(held, 2);
        c.policy.max_issuer_concentration_pct = Decimal::from(pct);
        let after = Decimal::new(held, 2) + dec!(2002);
        expect(&c, GateCode::ExposureLimit, after > Decimal::from(pct * 100))?;
    }

    #[test]
    fn exposure_limit_on_leverage(capital in 0i64..10_000, held in 0i64..10_000) {
        let mut c = base();
        c.policy.max_gross_exposure = dec!(1000000);
        c.policy.max_issuer_concentration_pct = dec!(1000000);
        c.capital = Decimal::from(capital);
        c.gross_exposure = Decimal::from(held);
        let over = Decimal::from(held) + dec!(2002) > Decimal::from(capital);
        expect(&c, GateCode::ExposureLimit, over)?;
    }

    /// #10: open plus pending notional of every mandate of the account, plus this entry, stays
    /// within the mandate's capital, whatever the leverage cap allows.
    #[test]
    fn exposure_limit_on_account_gross(capital in 0i64..10_000, held in 0i64..10_000) {
        let mut c = base();
        c.policy.max_gross_exposure = dec!(1000000);
        c.policy.max_issuer_concentration_pct = dec!(1000000);
        c.policy.leverage_cap = dec!(100);
        c.capital = Decimal::from(capital);
        c.account_exposure = Decimal::from(held);
        let over = Decimal::from(held) + dec!(2002) > Decimal::from(capital);
        expect(&c, GateCode::ExposureLimit, over)?;
    }

    #[test]
    fn overnight_exposure_needs_permission(allowed: bool, holds: bool) {
        let mut c = base();
        c.policy.overnight_exposure = allowed;
        c.can_hold_overnight = holds;
        expect(&c, GateCode::OvernightExposure, holds && !allowed)?;
    }

    #[test]
    fn slippage_limit_in_basis_points(cents in 4_000i64..6_000, max in 0i64..200) {
        let mut c = base();
        c.capital = dec!(1000000);
        c.policy.max_gross_exposure = dec!(1000000);
        c.limit_price = Decimal::new(cents, 2);
        c.policy.max_slippage_bp = Decimal::from(max);
        // |cents - 5000| / 5000 * 10000 = 2 * |cents - 5000| bp
        expect(&c, GateCode::SlippageLimit, 2 * (cents - 5_000).abs() > max)?;
    }

    #[test]
    fn participation_limit_on_the_reference_volume(qty in 1i64..5_000, volume in 0i64..50_000) {
        let mut c = base();
        c.capital = dec!(1000000);
        c.policy.max_gross_exposure = dec!(1000000);
        c.quantity = qty;
        c.reference_volume = Some(volume);
        // 5 percent of the volume
        expect(&c, GateCode::ParticipationLimit, qty * 20 > volume)?;
    }
}
