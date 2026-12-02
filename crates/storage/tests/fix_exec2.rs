//! Fix round 1, FIX-EXEC2 (storage side): shared-venue bindings (R1-2, R4-2), the live cutoff
//! (R2-8, R4-3), the shared-venue comparison (R2-7, R4-4) and unbookable fills (R2-5).
#[path = "b1/support.rs"]
mod support;

use brokers::{BrokerFeeCorrection, BrokerFill};
use chrono::{DateTime, Duration, Utc};
use domain::enums::{Environment, GatewayKind};
use domain::live::{ExpiryChoice, LiveAuthority, LiveLimits};
use execution::Side;
use sqlx::PgPool;
use storage::booking::{self, VenueBinding};
use storage::live_access::{self, BrokerInput, BrokerReading, LiveBroker};
use storage::reconcile::{compare_shared_venue, SharedVenueReading};
use storage::testkit::{role_pool, second_tenant, SeededTenant};
use support::*;

fn broker(credential: &str) -> BrokerInput {
    BrokerInput {
        broker: LiveBroker::Alpaca,
        alias: "Main".into(),
        credential_ref: credential.into(),
    }
}

/// The live account of `seed` with all five live-access steps done by a person (as `desk_api`).
async fn unlock_live(owner: &PgPool, seed: &SeededTenant, venue_ref: &str) -> DateTime<Utc> {
    let api = role_pool(owner, "desk_api").await;
    let (tenant, user) = (seed.ids.tenant, seed.ids.user);
    let now = Utc::now();
    live_access::save_broker(&api, tenant, user, broker("vault:alpaca-live"), true, now)
        .await
        .unwrap();
    sqlx::raw_sql(&format!(
        "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
           mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
           idempotency_key, request_hash, created_at)
         VALUES ('{tenant}', gen_random_uuid(), 'R-3001', '{}', 'paper', '{}', 1, 'full_team',
           'earnings-session', 'test', 'Closed', '[]', 'proof-run', 'h', now());
         INSERT INTO desk.receipt_revision (tenant_id, run_id, revision, trade_id, status, body,
           journal_watermark, usage_watermark)
         SELECT tenant_id, run_id, 1, gen_random_uuid(), 'final',
           '{{\"net_contribution\":\"1.00\",\"open_quantity\":0,\"reconciled_at\":\"2026-11-20T16:00:00Z\"}}',
           'j', 'u' FROM desk.workflow_run WHERE display_id = 'R-3001' AND tenant_id = '{tenant}';",
        seed.ids.paper_account, seed.ids.mandate
    ))
    .execute(owner)
    .await
    .unwrap();
    let limits = LiveLimits {
        capital: dec("2050"),
        planned_loss: dec("25"),
        stress_limit: dec("55"),
        daily_loss: dec("100"),
    };
    live_access::save_limits(&api, tenant, user, limits, true, now)
        .await
        .unwrap();
    live_access::save_authority(
        &api,
        tenant,
        user,
        LiveAuthority::Review,
        ExpiryChoice::Days7,
        true,
        now,
    )
    .await
    .unwrap();
    let reading = BrokerReading {
        broker_account_ref: venue_ref.into(),
        cash: dec("5000"),
        positions: Vec::new(),
    };
    live_access::unlock(&api, tenant, user, "GO LIVE", reading, true, now)
        .await
        .unwrap();
    now
}

fn external(at: DateTime<Utc>) -> BrokerFill {
    BrokerFill {
        execution_id: format!("X-{}", at.timestamp_millis()),
        client_order_id: None,
        side: Side::Buy,
        qty: 1,
        price: dec("10.00"),
        fee: dec("0"),
        venue_time: at,
        raw_digest: "sha256:x".into(),
        symbol: Some("AAPL".into()),
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_pending_live_draft_in_another_tenant_never_binds_the_live_venue(owner: PgPool) {
    let a = world(owner).await;
    let worker = a.pool.clone();
    // Locked, with no live connection anywhere: nothing is bound.
    assert!(booking::alpaca_live_binding(&worker).await.is_err());
    unlock_live(&a.owner, &a.seed, "LIVE-A").await;
    let live = a.seed.ids.live_account;
    assert_eq!(
        booking::alpaca_live_binding(&worker).await.unwrap(),
        (a.tenant(), live)
    );
    // Tenant B saves step 1 only: a draft connection whose reference is still `pending:`.
    let b = second_tenant(&a.owner).await;
    let api = role_pool(&a.owner, "desk_api").await;
    live_access::save_broker(
        &api,
        b.ids.tenant,
        b.ids.user,
        broker("vault:b-live"),
        true,
        Utc::now(),
    )
    .await
    .unwrap();
    assert_eq!(
        booking::alpaca_live_binding(&worker).await.unwrap(),
        (a.tenant(), live),
        "a draft is not a broker account"
    );
    let binding = booking::venue_binding(&worker, a.tenant(), live, GatewayKind::AlpacaLive)
        .await
        .unwrap();
    assert_eq!(binding, VenueBinding::Bound);
    // Revoked, tenant A's account stays bound: its exits must still be served.
    live_access::revoke(&api, a.tenant(), a.seed.ids.user, "stop", true, Utc::now())
        .await
        .unwrap();
    assert_eq!(
        booking::alpaca_live_binding(&worker).await.unwrap(),
        (a.tenant(), live)
    );
}

/// Routes the tenant's paper account to Alpaca (its simulator connection withdrawn), with its
/// Alpaca paper setup draft saved, as the API's routing switch requires (V-6: only a configured
/// placeholder is ever adopted).
async fn route_to_alpaca(owner: &PgPool, tenant: domain::ids::TenantId) {
    sqlx::query(
        "UPDATE desk.broker_connection SET support_status = 'withdrawn'
          WHERE tenant_id = $1 AND broker = 'simulator'",
    )
    .bind(tenant.as_uuid())
    .execute(owner)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE desk.broker_connection SET config = config || '{\"draft\": {}}'::jsonb
          WHERE tenant_id = $1 AND broker = 'alpaca' AND environment = 'paper'",
    )
    .bind(tenant.as_uuid())
    .execute(owner)
    .await
    .unwrap();
}

fn binding_of(
    pool: &PgPool,
    tenant: domain::ids::TenantId,
    account: domain::ids::AccountId,
) -> impl std::future::Future<Output = VenueBinding> {
    let pool = pool.clone();
    async move {
        booking::venue_binding(&pool, tenant, account, GatewayKind::AlpacaPaper)
            .await
            .unwrap()
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn seeded_placeholder_connections_never_bind_or_collide(owner: PgPool) {
    let a = world(owner).await;
    let b = second_tenant(&a.owner).await;
    let (pool, b_paper) = (a.pool.clone(), b.ids.paper_account);
    // Two seeded tenants, each with a `local:` Alpaca paper placeholder: no binding, no collision.
    let none = booking::alpaca_paper_binding(&pool).await;
    assert!(
        matches!(&none, Err(storage::StorageError::Conflict(m)) if m.contains("found 0")),
        "{none:?}"
    );
    assert_eq!(
        binding_of(&pool, a.tenant(), a.account()).await,
        VenueBinding::NotBound
    );
    assert_eq!(
        binding_of(&pool, b.ids.tenant, b_paper).await,
        VenueBinding::NotBound
    );
    // Not routed anywhere: the worker's broker account is named on nothing.
    assert_eq!(
        booking::adopt_paper_account(&pool, "PA-1").await.unwrap(),
        None
    );
    // Tenant a routes to Alpaca: still no binding until the worker names its broker account.
    route_to_alpaca(&a.owner, a.tenant()).await;
    assert_eq!(
        binding_of(&pool, a.tenant(), a.account()).await,
        VenueBinding::NotBound
    );
    for not_an_account in ["", "local:x", "pending:y"] {
        assert_eq!(
            booking::adopt_paper_account(&pool, not_an_account)
                .await
                .unwrap(),
            None
        );
    }
    assert_eq!(
        booking::adopt_paper_account(&pool, "PA-1").await.unwrap(),
        Some((a.tenant(), a.account()))
    );
    assert_eq!(
        binding_of(&pool, a.tenant(), a.account()).await,
        VenueBinding::Bound
    );
    assert_eq!(
        booking::alpaca_paper_binding(&pool).await.unwrap(),
        (a.tenant(), a.account())
    );
    // Named once only; tenant b routing to Alpaca later takes nothing from tenant a.
    assert_eq!(
        booking::adopt_paper_account(&pool, "PA-1").await.unwrap(),
        None
    );
    route_to_alpaca(&a.owner, b.ids.tenant).await;
    assert_eq!(
        binding_of(&pool, a.tenant(), a.account()).await,
        VenueBinding::Bound
    );
    assert_eq!(
        binding_of(&pool, b.ids.tenant, b_paper).await,
        VenueBinding::NotBound
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn two_paper_bindings_are_ambiguous_for_their_accounts_only(owner: PgPool) {
    let a = world(owner).await;
    let b = second_tenant(&a.owner).await;
    let pool = a.pool.clone();
    // Both tenants route their paper account to the one broker account the paper keys reach.
    route_to_alpaca(&a.owner, a.tenant()).await;
    route_to_alpaca(&a.owner, b.ids.tenant).await;
    assert_eq!(
        binding_of(&pool, a.tenant(), a.account()).await,
        VenueBinding::Ambiguous { candidates: 2 }
    );
    assert_eq!(
        binding_of(&pool, a.tenant(), a.seed.ids.live_account).await,
        VenueBinding::NotBound
    );
    // Nobody can tell whose it is: it is not named on either.
    assert_eq!(
        booking::adopt_paper_account(&pool, "PA-1").await.unwrap(),
        None
    );
    sqlx::query(
        "UPDATE desk.broker_connection SET support_status = 'withdrawn'
          WHERE tenant_id = $1 AND broker = 'alpaca'",
    )
    .bind(b.ids.tenant.as_uuid())
    .execute(&a.owner)
    .await
    .unwrap();
    assert_eq!(
        booking::adopt_paper_account(&pool, "PA-1").await.unwrap(),
        Some((a.tenant(), a.account()))
    );
    assert_eq!(
        binding_of(&pool, a.tenant(), a.account()).await,
        VenueBinding::Bound
    );
    assert_eq!(
        binding_of(&pool, b.ids.tenant, b.ids.paper_account).await,
        VenueBinding::NotBound
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_ambiguous_binding_books_own_orders_but_no_external_activity(owner: PgPool) {
    let a = world(owner).await;
    let b = second_tenant(&a.owner).await;
    route_to_alpaca(&a.owner, a.tenant()).await;
    route_to_alpaca(&a.owner, b.ids.tenant).await;
    sqlx::query("UPDATE desk.account SET created_at = '2026-11-01T00:00:00Z'")
        .execute(&a.owner)
        .await
        .unwrap();
    let run = a.run(2001, 11, "approved").await;
    let entry = a.entry(&run).await;
    let mut own = external(at(12));
    own.client_order_id = Some(entry.client.clone());
    let belongs = |fill: BrokerFill| {
        let (pool, tenant, account) = (a.pool.clone(), a.tenant(), a.account());
        async move {
            booking::belongs_to_account_on(&pool, tenant, account, &fill, GatewayKind::AlpacaPaper)
                .await
                .unwrap()
        }
    };
    assert!(belongs(own).await, "its own order's fill is still booked");
    assert!(
        !belongs(external(at(12))).await,
        "nobody knows whose this is"
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn live_venue_activity_counts_from_the_first_go_live(owner: PgPool) {
    let a = world(owner).await;
    let live = a.seed.ids.live_account;
    // The live account was created long before anyone unlocked it.
    sqlx::query("UPDATE desk.account SET created_at = '2026-11-01T00:00:00Z'")
        .execute(&a.owner)
        .await
        .unwrap();
    let belongs = |fill: BrokerFill| {
        let (pool, tenant) = (a.pool.clone(), a.tenant());
        async move {
            booking::belongs_to_account_on(&pool, tenant, live, &fill, GatewayKind::AlpacaLive)
                .await
                .unwrap()
        }
    };
    let unlocked = unlock_live(&a.owner, &a.seed, "LIVE-A").await;
    // Between the account's creation and GO LIVE: part of the opening cash read at unlock.
    assert!(!belongs(external(unlocked - Duration::hours(1))).await);
    assert!(belongs(external(unlocked + Duration::minutes(1))).await);
    // Revoke and relock clear the unlock; the first one still dates the opening cash.
    let api = role_pool(&a.owner, "desk_api").await;
    live_access::revoke(&api, a.tenant(), a.seed.ids.user, "stop", true, Utc::now())
        .await
        .unwrap();
    assert!(!belongs(external(unlocked - Duration::hours(1))).await);
    assert!(belongs(external(unlocked + Duration::minutes(1))).await);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_never_unlocked_live_account_books_no_venue_fee(owner: PgPool) {
    let a = world(owner).await;
    let live = a.seed.ids.live_account;
    // Created before the fee's date: the account's creation is not when its books open.
    sqlx::query("UPDATE desk.account SET created_at = '2026-11-01T00:00:00Z'")
        .execute(&a.owner)
        .await
        .unwrap();
    let epoch = match storage::lease::try_acquire(
        &a.pool,
        a.tenant(),
        live,
        Environment::Live,
        "w",
        GatewayKind::AlpacaLive,
    )
    .await
    .unwrap()
    {
        storage::lease::Acquire::Acquired(epoch) => epoch,
        busy => panic!("{busy:?}"),
    };
    let fee = BrokerFeeCorrection {
        execution_id: String::new(),
        fee: dec("0.02"),
        correction_id: Some("20261125120000000::fee-1".into()),
        ..BrokerFeeCorrection::default()
    };
    let noted = booking::note_unattributed_fee_fenced(
        &a.pool,
        a.tenant(),
        live,
        Environment::Live,
        &fee,
        epoch,
    )
    .await
    .unwrap();
    assert!(!noted);
    let journals = a
        .count("SELECT count(*) FROM desk.journal_transaction WHERE source_key LIKE 'venue_fee:%'")
        .await;
    assert_eq!(journals, 0);
    assert!(
        a.open_breaks().await.is_empty(),
        "{:?}",
        a.open_breaks().await
    );
}

fn reading(cash: &str, positions: &[(&str, i64)], orders: &[&str]) -> SharedVenueReading {
    SharedVenueReading {
        cash: dec(cash),
        positions: positions.iter().map(|(s, q)| ((*s).into(), *q)).collect(),
        open_orders: orders.iter().map(|o| (*o).into()).collect(),
    }
}

async fn compare(w: &World, r: SharedVenueReading) -> bool {
    compare_shared_venue(&w.pool, w.tenant(), w.account(), &r)
        .await
        .unwrap()
}

async fn breaks_of(w: &World, kind: &str) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT details->>'ref', severity FROM desk.reconciliation_break
          WHERE status = 'open' AND kind = $1 ORDER BY 1",
    )
    .bind(kind)
    .fetch_all(&w.owner)
    .await
    .unwrap()
}

async fn operator_resolves(w: &World, kind: &str) {
    sqlx::query(
        "UPDATE desk.reconciliation_break
            SET status = 'resolved', resolved_at = clock_timestamp(), resolved_by = $1,
                disposition = 'written_off: checked by hand'
          WHERE status = 'open' AND kind = $2",
    )
    .bind(w.seed.ids.user.as_uuid())
    .bind(kind)
    .execute(&w.owner)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn shared_venue_cash_is_compared_as_a_change_from_a_confirmed_baseline(owner: PgPool) {
    let w = world(owner).await;
    // Alpaca's paper cash is not the desk's seeded cash: the first reading is the baseline.
    assert!(compare(&w, reading("25884.60", &[], &[])).await);
    assert!(
        compare(&w, reading("25884.60", &[], &[])).await,
        "confirmed"
    );
    // Ten dollars left the broker account that the books never saw: seen once, then a break.
    assert!(!compare(&w, reading("25874.60", &[], &[])).await);
    assert!(breaks_of(&w, "cash_mismatch").await.is_empty(), "seen once");
    assert!(!compare(&w, reading("25874.60", &[], &[])).await);
    assert_eq!(
        breaks_of(&w, "cash_mismatch").await,
        vec![("venue:shared:cash".into(), "critical".into())]
    );
    // A cent of fees is within the tolerance; the venue returning to the books resolves it.
    assert!(compare(&w, reading("25884.59", &[], &[])).await);
    assert!(breaks_of(&w, "cash_mismatch").await.is_empty());
    // An operator accepts a difference: the comparison starts again from there.
    assert!(!compare(&w, reading("25800.00", &[], &[])).await);
    assert!(!compare(&w, reading("25800.00", &[], &[])).await);
    assert_eq!(breaks_of(&w, "cash_mismatch").await.len(), 1);
    operator_resolves(&w, "cash_mismatch").await;
    assert!(compare(&w, reading("25800.00", &[], &[])).await);
    assert!(compare(&w, reading("25800.00", &[], &[])).await);
    assert!(breaks_of(&w, "cash_mismatch").await.is_empty());
    let report = storage::reconcile::sweep(&w.pool, w.tenant(), w.account())
        .await
        .unwrap();
    assert!(report.balanced, "{report:?}");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn shared_venue_positions_and_leftover_orders_open_breaks(owner: PgPool) {
    let w = world(owner).await;
    let run = w.run(2001, 11, "approved").await;
    let entry = w.entry(&run).await;
    let mut fill = external(at(12));
    fill.client_order_id = Some(entry.client.clone());
    fill.qty = 16;
    fill.price = dec("50.00");
    let booked = booking::book_execution(&w.pool, w.tenant(), w.account(), World::ENV, &fill, None)
        .await
        .unwrap();
    assert_eq!(booked, booking::BookOutcome::Booked);
    let cash = "1000.00";
    // The venue also holds 100 shares the desk never bought: not the desk's.
    assert!(compare(&w, reading(cash, &[("KITE", 116), ("MSFT", 3)], &[])).await);
    assert!(compare(&w, reading(cash, &[("KITE", 116), ("MSFT", 3)], &[])).await);
    // The venue sold 6 shares behind the desk's back.
    assert!(!compare(&w, reading(cash, &[("KITE", 110)], &[])).await);
    assert!(!compare(&w, reading(cash, &[("KITE", 110)], &[])).await);
    assert_eq!(
        breaks_of(&w, "position_mismatch").await,
        vec![("venue:shared:SYN:KITE".into(), "critical".into())]
    );
    assert!(compare(&w, reading(cash, &[("SYN:KITE", 116)], &[])).await);
    assert!(breaks_of(&w, "position_mismatch").await.is_empty());
    // An order open at the venue that is no live desk order; the desk's own working entry is fine.
    let open = [entry.client.as_str(), "manual-stop"];
    assert!(!compare(&w, reading(cash, &[("KITE", 116)], &open)).await);
    assert!(!compare(&w, reading(cash, &[("KITE", 116)], &open)).await);
    assert_eq!(
        breaks_of(&w, "external_activity").await,
        vec![("venue:order:manual-stop".into(), "critical".into())]
    );
    assert!(compare(&w, reading(cash, &[("KITE", 116)], &open[..1])).await);
    assert!(breaks_of(&w, "external_activity").await.is_empty());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_unbookable_fill_holds_a_break_until_it_is_booked(owner: PgPool) {
    let w = world(owner).await;
    let run = w.run(2001, 11, "approved").await;
    let entry = w.entry(&run).await;
    let mut fill = external(at(12));
    fill.client_order_id = Some(entry.client.clone());
    fill.qty = 16;
    booking::note_unbooked_fill(&w.pool, w.tenant(), w.account(), &fill, "exit policy")
        .await
        .unwrap();
    assert_eq!(
        breaks_of(&w, "position_mismatch").await,
        vec![(format!("unbooked:{}", fill.execution_id), "critical".into())]
    );
    booking::book_execution(&w.pool, w.tenant(), w.account(), World::ENV, &fill, None)
        .await
        .unwrap();
    assert!(breaks_of(&w, "position_mismatch").await.is_empty());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn exposure_ignores_breaks(owner: PgPool) {
    let w = world(owner).await;
    let exposure = || storage::connections::open_exposure(&w.pool, w.tenant(), w.account());
    assert!(exposure().await.unwrap().is_empty());
    booking::open_binding_break(
        &w.pool,
        w.tenant(),
        w.account(),
        GatewayKind::AlpacaPaper,
        "test",
    )
    .await
    .unwrap();
    assert!(
        exposure().await.unwrap().is_empty(),
        "a break is not exposure"
    );
    let run = w.run(2001, 11, "approved").await;
    w.entry(&run).await;
    assert_eq!(
        exposure().await.unwrap(),
        vec!["1 working or unsent order", "1 open reservation"]
    );
}

async fn alpaca_entry(w: &World) -> (Run, Entry) {
    let run = w.run(2001, 11, "approved").await;
    let entry = w.entry(&run).await;
    sqlx::query("UPDATE desk.order_intent SET gateway = 'alpaca_paper' WHERE intent_id = $1")
        .bind(entry.id.as_uuid())
        .execute(&w.owner)
        .await
        .unwrap();
    (run, entry)
}

fn own_fill(entry: &Entry, id: &str, qty: i64) -> BrokerFill {
    let mut fill = external(at(12));
    fill.execution_id = id.into();
    fill.client_order_id = Some(entry.client.clone());
    fill.qty = qty;
    fill.price = dec("50.00");
    fill
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_fill_booked_under_its_old_venue_id_is_not_booked_again(owner: PgPool) {
    let w = world(owner).await;
    let (_run, entry) = alpaca_entry(&w).await;
    let book = |fill: BrokerFill| {
        let w = &w;
        async move {
            booking::book_execution(&w.pool, w.tenant(), w.account(), World::ENV, &fill, None)
                .await
                .unwrap()
        }
    };
    // Acknowledged as venue order ...09 (V-5: the legacy guard needs the venue order).
    sqlx::query("UPDATE desk.order_intent SET broker_order_id = $2 WHERE intent_id = $1")
        .bind(entry.id.as_uuid())
        .bind("61e0c1d4-aaaa-4bbb-8ccc-000000000009")
        .execute(&w.owner)
        .await
        .unwrap();
    // Booked before the upgrade under the activity id.
    let first = own_fill(&entry, "1b2c3d4e-0000-4000-8000-000000000001", 10);
    assert_eq!(book(first).await, booking::BookOutcome::Booked);
    // The REST re-read now keys it by venue order and cumulative quantity.
    let again = own_fill(&entry, "61e0c1d4-aaaa-4bbb-8ccc-000000000009:10", 10);
    assert_eq!(book(again.clone()).await, booking::BookOutcome::Duplicate);
    assert_eq!(book(again).await, booking::BookOutcome::Duplicate);
    // The order's next execution is new.
    let next = own_fill(&entry, "61e0c1d4-aaaa-4bbb-8ccc-000000000009:16", 6);
    assert_eq!(book(next).await, booking::BookOutcome::Booked);
    let filled = w
        .count(&format!(
            "SELECT filled_qty::bigint FROM desk.order_intent WHERE intent_id = '{}'",
            entry.id
        ))
        .await;
    assert_eq!(filled, 16);
    assert!(
        w.open_breaks().await.is_empty(),
        "{:?}",
        w.open_breaks().await
    );
}

async fn paper_epoch(w: &World) -> i64 {
    match storage::lease::try_acquire(
        &w.pool,
        w.tenant(),
        w.account(),
        World::ENV,
        "w",
        GatewayKind::AlpacaPaper,
    )
    .await
    .unwrap()
    {
        storage::lease::Acquire::Acquired(epoch) => epoch,
        busy => panic!("{busy:?}"),
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_venue_fee_canceled_after_booking_is_reversed_once(owner: PgPool) {
    let w = world(owner).await;
    sqlx::query("UPDATE desk.account SET created_at = '2026-11-01T00:00:00Z'")
        .execute(&w.owner)
        .await
        .unwrap();
    let epoch = paper_epoch(&w).await;
    let before = w.cash().await;
    // An account-level fee, dated after the account opened.
    let fee = BrokerFeeCorrection {
        execution_id: String::new(),
        fee: dec("0.37"),
        correction_id: Some("20261125000000000::fee-a".into()),
        ..BrokerFeeCorrection::default()
    };
    assert!(booking::note_unattributed_fee_fenced(
        &w.pool,
        w.tenant(),
        w.account(),
        World::ENV,
        &fee,
        epoch
    )
    .await
    .unwrap());
    assert_eq!(w.cash().await.0, before.0 - dec("0.37"));
    // A fee charged to a run's execution.
    let (run, entry) = alpaca_entry(&w).await;
    let fill = own_fill(&entry, "61e0c1d4-aaaa-4bbb-8ccc-000000000009:16", 16);
    booking::book_execution(&w.pool, w.tenant(), w.account(), World::ENV, &fill, None)
        .await
        .unwrap();
    let charged = BrokerFeeCorrection {
        execution_id: fill.execution_id.clone(),
        fee: dec("0.05"),
        correction_id: Some("20261125000000000::fee-b".into()),
        ..BrokerFeeCorrection::default()
    };
    assert!(
        booking::book_fee_correction_fenced(&w.pool, w.tenant(), run.id, &charged, epoch)
            .await
            .unwrap()
    );
    let charged_cash = w.cash().await;
    let charged_allocation = w.allocation().await;
    // The venue cancels both.
    for (activity, refund) in [
        ("20261125000000000::fee-a", "0.37"),
        ("20261125000000000::fee-b", "0.05"),
    ] {
        let cash = w.cash().await.0;
        assert!(
            booking::reverse_venue_fee_fenced(&w.pool, w.tenant(), w.account(), activity, epoch)
                .await
                .unwrap(),
            "{activity}"
        );
        assert_eq!(w.cash().await.0, cash + dec(refund), "{activity}");
        assert!(
            !booking::reverse_venue_fee_fenced(&w.pool, w.tenant(), w.account(), activity, epoch)
                .await
                .unwrap(),
            "once only"
        );
    }
    assert_eq!(w.cash().await.0, charged_cash.0 + dec("0.42"));
    assert_eq!(w.allocation().await.0, charged_allocation.0 + dec("0.05"));
    let reversals = w
        .count("SELECT count(*) FROM desk.journal_transaction WHERE kind = 'reversal'")
        .await;
    assert_eq!(reversals, 2);
    let report = storage::reconcile::sweep(&w.pool, w.tenant(), w.account())
        .await
        .unwrap();
    assert!(report.balanced, "{report:?}");
}
