//! Task BE-LIVE: live access steps, GO LIVE, revoke, expiry and the live gate as storage reads
//! it. Every call runs as `desk_api` (or `desk_worker` where the worker would ask), so row-level
//! security and the role grants are real; the owner pool only seeds and inspects.
//!
//! Nothing here contacts Alpaca: the broker reading an unlock needs is passed in.
#[path = "b1/live_entry.rs"]
mod live_entry;

use chrono::{DateTime, Duration, Utc};
use domain::enums::{Environment, GatewayKind};
use domain::error::{ApiError, ErrorCode};
use domain::ids::UserId;
use domain::live::{
    session_close_after, ExpiryChoice, LiveAction, LiveAuthority, LiveLimits, LiveRefusal,
    RunSource,
};
use rust_decimal_macros::dec;
use sqlx::PgPool;
use storage::live_access::{
    self, BrokerInput, BrokerReading, LiveAccessView, LiveBroker, LiveStep,
};
use storage::testkit::{role_pool, second_tenant, seeded, SeededTenant};
use storage::{connections, tx, StorageError};

struct Live {
    owner: PgPool,
    api: PgPool,
    t: SeededTenant,
}

/// Wall-clock "now" of the requests, years ahead of the database clock: the unlock trigger reads
/// the database's own `now()`, the gate takes this one, and a fixed date must not expire.
fn now() -> DateTime<Utc> {
    "2036-12-01T15:00:00Z".parse().unwrap()
}

fn limits() -> LiveLimits {
    LiveLimits {
        capital: dec!(2050),
        planned_loss: dec!(25),
        stress_limit: dec!(55),
        daily_loss: dec!(100),
    }
}

fn alpaca() -> BrokerInput {
    BrokerInput {
        broker: LiveBroker::Alpaca,
        alias: "Main".into(),
        credential_ref: "vault:alpaca-live".into(),
    }
}

fn reading() -> BrokerReading {
    BrokerReading {
        broker_account_ref: "PA-LIVE-0001".into(),
        cash: dec!(5000.00),
    }
}

fn api_error<T: std::fmt::Debug>(result: Result<T, StorageError>) -> ApiError {
    match result {
        Err(e) => e.into(),
        Ok(v) => panic!("expected a refusal, got {v:?}"),
    }
}

fn step<'a>(v: &'a LiveAccessView, key: &str) -> &'a LiveStep {
    v.steps
        .iter()
        .find(|s| {
            matches!(
                (key, s),
                ("broker", LiveStep::Broker { .. })
                    | ("paper_proof", LiveStep::PaperProof { .. })
                    | ("limits", LiveStep::Limits { .. })
                    | ("authority", LiveStep::Authority { .. })
                    | ("unlock", LiveStep::Unlock { .. })
            )
        })
        .unwrap()
}

fn done(s: &LiveStep) -> bool {
    match s {
        LiveStep::Broker { done, .. }
        | LiveStep::PaperProof { done, .. }
        | LiveStep::Limits { done, .. }
        | LiveStep::Authority { done, .. }
        | LiveStep::Unlock { done, .. } => *done,
    }
}

async fn live(owner: PgPool) -> Live {
    let t = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    Live { owner, api, t }
}

impl Live {
    fn user(&self) -> UserId {
        self.t.ids.user
    }

    async fn sql(&self, sql: &str) {
        sqlx::raw_sql(sql).execute(&self.owner).await.unwrap();
    }

    async fn scalar<T>(&self, sql: &str) -> T
    where
        T: for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres> + Send + Unpin,
    {
        sqlx::query_scalar(sql)
            .fetch_one(&self.owner)
            .await
            .unwrap()
    }

    /// One closed, reconciled paper trade with a final receipt.
    async fn paper_proof(&self) {
        let (tenant, account, mandate) = (
            self.t.ids.tenant,
            self.t.ids.paper_account,
            self.t.ids.mandate,
        );
        self.sql(&format!(
            "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
               mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
               idempotency_key, request_hash, created_at)
             VALUES ('{tenant}', '00000000-0000-4000-8000-0000000000a1', 'R-3001', '{account}',
               'paper', '{mandate}', 1, 'full_team', 'earnings-session', 'test', 'Closed', '[]',
               'proof-run', 'h', now());
             INSERT INTO desk.receipt_revision (tenant_id, run_id, revision, trade_id, status, body,
               journal_watermark, usage_watermark)
             VALUES ('{tenant}', '00000000-0000-4000-8000-0000000000a1', 1, gen_random_uuid(),
               'final', '{{\"net_contribution\":\"26.40\",\"open_quantity\":0,
                          \"reconciled_at\":\"2026-11-20T16:00:00Z\"}}', 'j', 'u');"
        ))
        .await;
    }

    async fn get(&self, flag: bool, at: DateTime<Utc>) -> LiveAccessView {
        live_access::get_live_access(&self.api, self.t.ids.tenant, flag, at)
            .await
            .unwrap()
    }

    async fn steps_1_to_4(&self, authority: LiveAuthority) {
        let (tenant, user) = (self.t.ids.tenant, self.user());
        live_access::save_broker(&self.api, tenant, user, alpaca(), true, now())
            .await
            .unwrap();
        self.paper_proof().await;
        live_access::save_limits(&self.api, tenant, user, limits(), true, now())
            .await
            .unwrap();
        live_access::save_authority(
            &self.api,
            tenant,
            user,
            authority,
            ExpiryChoice::Session,
            true,
            now(),
        )
        .await
        .unwrap();
    }

    async fn unlock(&self) -> Result<LiveAccessView, StorageError> {
        live_access::unlock(
            &self.api,
            self.t.ids.tenant,
            self.user(),
            "GO LIVE",
            reading(),
            true,
            now(),
        )
        .await
    }

    async fn unlocked(&self, authority: LiveAuthority) -> LiveAccessView {
        self.steps_1_to_4(authority).await;
        self.unlock().await.unwrap()
    }

    async fn entry(
        &self,
        flag: bool,
        at: DateTime<Utc>,
        source: RunSource,
        automatic: bool,
    ) -> Result<(), StorageError> {
        let mut t = tx::scoped(&self.api, self.t.ids.tenant).await.unwrap();
        let out =
            live_access::check_entry(&mut t, self.t.ids.live_account, flag, at, source, automatic)
                .await;
        t.rollback().await.unwrap();
        out
    }

    async fn entry_enabled(&self) -> bool {
        self.scalar("SELECT entry_enabled FROM desk.account WHERE environment = 'live'")
            .await
    }
}

fn refusal(e: ApiError) -> String {
    assert_eq!((e.code, e.http_status()), (ErrorCode::LiveDisabled, 403));
    e.message
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_fresh_workspace_has_nothing_done_and_is_not_ready(owner: PgPool) {
    let l = live(owner).await;
    let v = l.get(false, now()).await;
    assert_eq!(v.account_id, l.t.ids.live_account);
    assert!(!v.operator_enabled && !v.unlocked && !v.live_ready);
    assert_eq!(v.steps.len(), 5);
    assert!(v.steps.iter().all(|s| !done(s)));
    assert_eq!(
        v.blocked_reason.as_deref(),
        Some(LiveRefusal::OperatorDisabled.message())
    );
    let json = serde_json::to_value(&v).unwrap();
    let keys: Vec<&str> = json["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["key"].as_str().unwrap())
        .collect();
    assert_eq!(
        keys,
        ["broker", "paper_proof", "limits", "authority", "unlock"]
    );
    assert_eq!(json["steps"][1]["net"], "0.00");
    // With the flag on, the first missing step is the reason.
    let v = l.get(true, now()).await;
    assert!(v.operator_enabled);
    assert_eq!(
        v.blocked_reason.as_deref(),
        Some(LiveRefusal::NoConnection.message())
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_steps_are_saved_and_reported(owner: PgPool) {
    let l = live(owner).await;
    l.steps_1_to_4(LiveAuthority::Review).await;
    let v = l.get(true, now()).await;
    for key in ["broker", "paper_proof", "limits", "authority"] {
        assert!(done(step(&v, key)), "{key}");
    }
    assert!(!done(step(&v, "unlock")));
    let json = serde_json::to_value(&v).unwrap();
    assert_eq!(
        json["steps"][0]["summary"],
        "Alpaca · Main · vault:alpaca-live"
    );
    assert_eq!(json["steps"][1]["closed_trades"], 1);
    assert_eq!(json["steps"][1]["net"], "26.40");
    assert_eq!(json["steps"][2]["capital"], "2050.00");
    assert_eq!(json["steps"][2]["daily_loss"], "100.00");
    assert_eq!(json["steps"][3]["authority"], "review");
    assert_eq!(json["steps"][3]["expiry_choice"], "session");
    // "End of this session" is 16:00 New York, stored as an absolute time.
    let LiveStep::Authority { expires_at, .. } = step(&v, "authority") else {
        unreachable!()
    };
    assert_eq!(*expires_at, Some(session_close_after(now())));
    assert_eq!(
        v.blocked_reason.as_deref(),
        Some(LiveRefusal::NotUnlocked.message())
    );
    // Four saves, each a revision.
    assert_eq!(v.revision, 4);
    let events: i64 = l
        .scalar("SELECT count(*) FROM desk.live_access_event")
        .await;
    assert_eq!(
        events, 3,
        "broker, limits, authority (the proof is derived)"
    );
    // The live connection is a draft on the live account with the live endpoint.
    let row: (String, String, String) = sqlx::query_as(
        "SELECT environment::text, endpoint, support_status FROM desk.broker_connection
          WHERE broker = 'alpaca' AND environment = 'live'",
    )
    .fetch_one(&l.owner)
    .await
    .unwrap();
    assert_eq!(
        row,
        (
            "live".into(),
            "https://api.alpaca.markets".into(),
            "draft".into()
        )
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn invalid_inputs_are_refused(owner: PgPool) {
    let l = live(owner).await;
    let (tenant, user) = (l.t.ids.tenant, l.user());
    for bad in [
        BrokerInput {
            alias: " ".into(),
            ..alpaca()
        },
        BrokerInput {
            credential_ref: "alpaca-live".into(),
            ..alpaca()
        },
        BrokerInput {
            credential_ref: "vault:".into(),
            ..alpaca()
        },
    ] {
        let e = api_error(live_access::save_broker(&l.api, tenant, user, bad, true, now()).await);
        assert_eq!(e.code, ErrorCode::Validation);
    }
    // A live credential may not be a paper connection's.
    l.sql("UPDATE desk.broker_connection SET credential_ref = 'vault:alpaca-live' WHERE broker = 'alpaca'")
        .await;
    let e = api_error(live_access::save_broker(&l.api, tenant, user, alpaca(), true, now()).await);
    assert_eq!(e.code, ErrorCode::Validation);
    assert!(e.message.contains("paper"), "{}", e.message);

    for bad in [
        LiveLimits {
            planned_loss: dec!(60),
            ..limits()
        },
        LiveLimits {
            stress_limit: dec!(3000),
            ..limits()
        },
        LiveLimits {
            daily_loss: dec!(10),
            ..limits()
        },
        LiveLimits {
            capital: dec!(0),
            ..limits()
        },
    ] {
        let e = api_error(live_access::save_limits(&l.api, tenant, user, bad, true, now()).await);
        assert_eq!(e.code, ErrorCode::Validation, "{bad:?}");
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn only_a_person_of_the_tenant_may_change_live_access(owner: PgPool) {
    let l = live(owner).await;
    let tenant = l.t.ids.tenant;
    let stranger = UserId::new_v4();
    let e =
        api_error(live_access::save_broker(&l.api, tenant, stranger, alpaca(), true, now()).await);
    assert_eq!(e.code, ErrorCode::Forbidden);
    let e = api_error(
        live_access::unlock(&l.api, tenant, stranger, "GO LIVE", reading(), true, now()).await,
    );
    assert_eq!(e.code, ErrorCode::Forbidden);
    let e = api_error(live_access::revoke(&l.api, tenant, stranger, "stop", true, now()).await);
    assert_eq!(e.code, ErrorCode::Forbidden);
    // A user of another tenant is a stranger here.
    let other = second_tenant(&l.owner).await;
    let e = api_error(
        live_access::save_limits(&l.api, tenant, other.ids.user, limits(), true, now()).await,
    );
    assert_eq!(e.code, ErrorCode::Forbidden);

    // The worker and research roles cannot write live access at all.
    l.steps_1_to_4(LiveAuthority::Review).await;
    for role in ["desk_worker", "desk_research"] {
        let pool = role_pool(&l.owner, role).await;
        let e = live_access::unlock(&pool, tenant, l.user(), "GO LIVE", reading(), true, now())
            .await
            .expect_err(role);
        assert!(matches!(e, StorageError::Sqlx(_)), "{role}: {e:?}");
        let mut t = tx::scoped(&pool, tenant).await.unwrap();
        let denied = sqlx::query("UPDATE desk.live_access SET unlocked_at = now()")
            .execute(&mut *t)
            .await;
        assert!(denied.is_err(), "{role} must not write live access");
    }
    assert!(!l.entry_enabled().await);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn tenants_do_not_see_each_others_live_access(owner: PgPool) {
    let l = live(owner).await;
    l.steps_1_to_4(LiveAuthority::Review).await;
    let other = second_tenant(&l.owner).await;
    let mut t = tx::scoped_read(&l.api, other.ids.tenant).await.unwrap();
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.live_access")
        .fetch_one(&mut *t)
        .await
        .unwrap();
    let events: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.live_access_event")
        .fetch_one(&mut *t)
        .await
        .unwrap();
    assert_eq!((rows, events), (0, 0));
    drop(t);
    let v = live_access::get_live_access(&l.api, other.ids.tenant, true, now())
        .await
        .unwrap();
    assert!(v.steps.iter().all(|s| !done(s)), "proof is per tenant too");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn unlock_needs_the_phrase_the_flag_and_every_step(owner: PgPool) {
    let l = live(owner).await;
    let (tenant, user) = (l.t.ids.tenant, l.user());
    let unlock = |phrase: &'static str, flag: bool| {
        let api = l.api.clone();
        async move { live_access::unlock(&api, tenant, user, phrase, reading(), flag, now()).await }
    };
    // Nothing saved yet.
    let e = api_error(unlock("GO LIVE", true).await);
    assert_eq!(e.code, ErrorCode::Conflict);
    l.steps_1_to_4(LiveAuthority::Review).await;
    for phrase in ["go live", "GO LIVE ", "GOLIVE", ""] {
        let e = api_error(unlock(phrase, true).await);
        assert_eq!(e.code, ErrorCode::Validation, "{phrase:?}");
    }
    let e = api_error(unlock("GO LIVE", false).await);
    assert_eq!(refusal(e), LiveRefusal::OperatorDisabled.message());
    assert!(!l.entry_enabled().await);

    // Each missing step blocks the unlock with its reason.
    l.sql("UPDATE desk.receipt_revision SET status = 'provisional'")
        .await;
    let e = api_error(unlock("GO LIVE", true).await);
    assert_eq!(
        (e.code, e.message.as_str()),
        (ErrorCode::Conflict, LiveRefusal::NoPaperProof.message())
    );
    l.sql("UPDATE desk.receipt_revision SET status = 'final'")
        .await;

    let v = unlock("GO LIVE", true).await.unwrap();
    assert!(v.unlocked && v.live_ready, "{v:?}");
    assert_eq!(v.blocked_reason, None);
    assert!(l.entry_enabled().await);
    let reason: Option<String> = l
        .scalar("SELECT live_disabled_reason FROM desk.account WHERE environment = 'live'")
        .await;
    assert_eq!(reason, None);
    // Opening cash comes from the broker reading, and the venue account becomes the reference.
    let cash: rust_decimal::Decimal = l
        .scalar("SELECT opening_cash_usd FROM desk.account WHERE environment = 'live'")
        .await;
    assert_eq!(cash, dec!(5000));
    let reference: String = l
        .scalar("SELECT external_account_ref FROM desk.broker_connection WHERE broker = 'alpaca' AND environment = 'live'")
        .await;
    assert_eq!(reference, "PA-LIVE-0001");
    // Unlocking again changes nothing.
    let again = unlock("GO LIVE", true).await.unwrap();
    assert_eq!(again.revision, v.revision);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn an_expired_authority_cannot_be_unlocked(owner: PgPool) {
    let l = live(owner).await;
    l.steps_1_to_4(LiveAuthority::Review).await;
    let later = session_close_after(now());
    let e = api_error(
        live_access::unlock(
            &l.api,
            l.t.ids.tenant,
            l.user(),
            "GO LIVE",
            reading(),
            true,
            later,
        )
        .await,
    );
    assert_eq!(e.code, ErrorCode::Conflict);
    assert!(!l.entry_enabled().await);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn robinhood_live_is_saved_but_never_unlocks(owner: PgPool) {
    let l = live(owner).await;
    let (tenant, user) = (l.t.ids.tenant, l.user());
    l.steps_1_to_4(LiveAuthority::Review).await;
    let rh = BrokerInput {
        broker: LiveBroker::RobinhoodMcp,
        alias: "RH".into(),
        credential_ref: "vault:rh".into(),
    };
    let v = live_access::save_broker(&l.api, tenant, user, rh, true, now())
        .await
        .unwrap();
    assert!(done(step(&v, "broker")));
    assert!(!v.live_ready);
    assert_eq!(
        v.blocked_reason.as_deref(),
        Some("Robinhood live is not supported.")
    );
    let e = api_error(l.unlock().await);
    assert_eq!(refusal(e), "Robinhood live is not supported.");
    assert!(!l.entry_enabled().await);
    // The seeded Robinhood connection was reused, not duplicated.
    let n: i64 = l
        .scalar("SELECT count(*) FROM desk.broker_connection WHERE broker = 'robinhood_mcp'")
        .await;
    assert_eq!(n, 1);
    let mut t = tx::scoped_read(&l.api, tenant).await.unwrap();
    let gw =
        connections::gateway_for_account(&mut t, l.t.ids.live_account, Environment::Live).await;
    let Err(StorageError::Api(e)) = gw else {
        panic!("Robinhood live must not route: {gw:?}");
    };
    assert_eq!(e.code, ErrorCode::LiveDisabled);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn any_change_after_unlock_relocks(owner: PgPool) {
    let l = live(owner).await;
    let (tenant, user) = (l.t.ids.tenant, l.user());
    type Change =
        fn(PgPool, domain::ids::TenantId, UserId) -> futures::future::BoxFuture<'static, ()>;
    let changes: [(&str, Change); 3] = [
        ("broker", |api, t, u| {
            Box::pin(async move {
                let input = BrokerInput {
                    alias: "Renamed".into(),
                    ..alpaca()
                };
                live_access::save_broker(&api, t, u, input, true, now())
                    .await
                    .unwrap();
            })
        }),
        ("limits", |api, t, u| {
            Box::pin(async move {
                let wider = LiveLimits {
                    capital: dec!(3000),
                    ..limits()
                };
                live_access::save_limits(&api, t, u, wider, true, now())
                    .await
                    .unwrap();
            })
        }),
        ("authority", |api, t, u| {
            Box::pin(async move {
                live_access::save_authority(
                    &api,
                    t,
                    u,
                    LiveAuthority::Auto,
                    ExpiryChoice::Days7,
                    true,
                    now(),
                )
                .await
                .unwrap();
            })
        }),
    ];
    l.steps_1_to_4(LiveAuthority::Review).await;
    for (name, change) in changes {
        l.unlock().await.unwrap();
        assert!(l.entry_enabled().await, "{name}");
        change(l.api.clone(), tenant, user).await;
        let v = l.get(true, now()).await;
        assert!(!v.unlocked && !v.live_ready, "{name}");
        assert!(!l.entry_enabled().await, "{name}");
        let relocks: i64 = l
            .scalar("SELECT count(*) FROM desk.live_access_event WHERE step = 'relock'")
            .await;
        assert!(relocks >= 1, "{name}");
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn revoke_locks_at_once_and_sells_nothing(owner: PgPool) {
    let l = live(owner).await;
    l.unlocked(LiveAuthority::Review).await;
    let (intents, outbox): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM desk.order_intent), (SELECT count(*) FROM desk.outbox)",
    )
    .fetch_one(&l.owner)
    .await
    .unwrap();
    let e =
        api_error(live_access::revoke(&l.api, l.t.ids.tenant, l.user(), " ", true, now()).await);
    assert_eq!(e.code, ErrorCode::Validation);
    let v = live_access::revoke(
        &l.api,
        l.t.ids.tenant,
        l.user(),
        "Market too wild",
        true,
        now(),
    )
    .await
    .unwrap();
    assert!(!v.unlocked && !v.live_ready);
    assert_eq!(v.revoked_at, Some(now()));
    assert_eq!(
        v.blocked_reason.as_deref(),
        Some(LiveRefusal::Revoked.message())
    );
    assert!(!l.entry_enabled().await);
    let after: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM desk.order_intent), (SELECT count(*) FROM desk.outbox)",
    )
    .fetch_one(&l.owner)
    .await
    .unwrap();
    assert_eq!(after, (intents, outbox), "revoke sends nothing");
    // Entries are refused; exits still go out while the flag is on.
    let e = api_error(l.entry(true, now(), RunSource::Market, false).await);
    assert_eq!(refusal(e), LiveRefusal::Revoked.message());
    let mut t = tx::scoped_read(&l.api, l.t.ids.tenant).await.unwrap();
    live_access::check_exit(&mut t, l.t.ids.live_account, true, now())
        .await
        .unwrap();
    let e = api_error(live_access::check_exit(&mut t, l.t.ids.live_account, false, now()).await);
    assert_eq!(refusal(e), LiveRefusal::OperatorDisabled.message());
    drop(t);
    // A new GO LIVE lifts the revoke.
    let v = l.unlock().await.unwrap();
    assert!(v.unlocked && v.live_ready && v.revoked_at.is_none());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn expiry_downgrades_to_locked(owner: PgPool) {
    let l = live(owner).await;
    l.unlocked(LiveAuthority::Review).await;
    let expiry = session_close_after(now());
    // Before expiry the gate passes; at expiry it refuses even before anything is written.
    l.entry(
        true,
        expiry - Duration::seconds(1),
        RunSource::Market,
        false,
    )
    .await
    .unwrap();
    let e = api_error(l.entry(true, expiry, RunSource::Market, false).await);
    assert_eq!(refusal(e), LiveRefusal::AuthorityExpired.message());
    // The next read downgrades the account.
    let v = l.get(true, expiry).await;
    assert!(!v.unlocked && !v.live_ready);
    assert!(!done(step(&v, "authority")) && !done(step(&v, "unlock")));
    assert!(!l.entry_enabled().await);
    let expired: i64 = l
        .scalar("SELECT count(*) FROM desk.live_access_event WHERE step = 'expire'")
        .await;
    assert_eq!(expired, 1);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_entry_gate_needs_every_condition(owner: PgPool) {
    let l = live(owner).await;
    // Flag off: always refused with the release message.
    let e = api_error(l.entry(false, now(), RunSource::Market, false).await);
    assert_eq!(
        refusal(e),
        "Live trading is turned off by the operator. Nothing can be sent to a live broker."
    );
    let e = api_error(l.entry(true, now(), RunSource::Market, false).await);
    assert_eq!(refusal(e), LiveRefusal::NoConnection.message());
    l.unlocked(LiveAuthority::Review).await;
    // All conditions met: a human entry from a market-data run passes.
    l.entry(true, now(), RunSource::Market, false)
        .await
        .unwrap();
    // Fixture-derived runs never open live risk.
    let e = api_error(l.entry(true, now(), RunSource::Fixture, false).await);
    assert_eq!(refusal(e), "Live entries need a real market-data run.");
    // "Review every proposal" refuses automatic entries.
    let e = api_error(l.entry(true, now(), RunSource::Market, true).await);
    assert_eq!(refusal(e), LiveRefusal::ReviewRequired.message());
    // The connection withdrawn: refused.
    l.sql("UPDATE desk.broker_connection SET support_status = 'withdrawn' WHERE environment = 'live' AND broker = 'alpaca'")
        .await;
    let e = api_error(l.entry(true, now(), RunSource::Market, false).await);
    assert_eq!(refusal(e), LiveRefusal::ConnectionNotAlpacaLive.message());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn automatic_authority_allows_automatic_entries(owner: PgPool) {
    let l = live(owner).await;
    l.unlocked(LiveAuthority::Auto).await;
    l.entry(true, now(), RunSource::Market, true).await.unwrap();
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_worker_send_check_reads_fresh_state(owner: PgPool) {
    let l = live(owner).await;
    let worker = role_pool(&l.owner, "desk_worker").await;
    let (tenant, account) = (l.t.ids.tenant, l.t.ids.live_account);
    let entry = LiveAction::Entry {
        run_source: RunSource::Market,
        automatic: false,
    };
    let send = |intent: domain::ids::IntentId, flag: bool, action: LiveAction| {
        let worker = worker.clone();
        async move {
            live_access::check_send_intent(&worker, tenant, account, intent, flag, now(), action)
                .await
        }
    };
    assert!(send(live_entry::any_intent(), true, entry).await.is_err());
    l.unlocked(LiveAuthority::Review).await;
    // An entry whose decision names a strategy version approved for live.
    let intent = live_entry::approved_live_entry(
        &l.owner,
        tenant,
        l.user(),
        l.t.ids.paper_account,
        l.t.ids.mandate,
        account,
        now(),
    )
    .await;
    let send = |flag: bool, action: LiveAction| send(intent, flag, action);
    send(true, entry).await.unwrap();
    send(true, LiveAction::Exit).await.unwrap();
    assert!(send(false, entry).await.is_err());
    assert!(send(false, LiveAction::Exit).await.is_err());
    live_access::revoke(&l.api, tenant, l.user(), "pull it", true, now())
        .await
        .unwrap();
    // The very next check sees the revoke.
    let e = api_error(send(true, entry).await);
    assert_eq!(refusal(e), LiveRefusal::Revoked.message());
    send(true, LiveAction::Exit).await.unwrap();
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_live_account_routes_to_alpaca_live_only_when_chosen(owner: PgPool) {
    let l = live(owner).await;
    let (tenant, account) = (l.t.ids.tenant, l.t.ids.live_account);
    let route = || {
        let api = l.api.clone();
        async move {
            let mut t = tx::scoped_read(&api, tenant).await.unwrap();
            connections::gateway_for_account(&mut t, account, Environment::Live).await
        }
    };
    assert!(
        matches!(route().await, Err(StorageError::Api(e)) if e.code == ErrorCode::LiveDisabled)
    );
    live_access::save_broker(&l.api, tenant, l.user(), alpaca(), true, now())
        .await
        .unwrap();
    assert_eq!(route().await.unwrap(), GatewayKind::AlpacaLive);
    // The paper account is untouched by any of this.
    let mut t = tx::scoped_read(&l.api, tenant).await.unwrap();
    let paper = connections::gateway_for_account(&mut t, l.t.ids.paper_account, Environment::Paper)
        .await
        .unwrap();
    assert_eq!(paper, GatewayKind::Simulator);
    drop(t);
    // A paper account never passes a live gate, whatever its connections.
    l.unlocked(LiveAuthority::Review).await;
    let mut t = tx::scoped_read(&l.api, tenant).await.unwrap();
    let e = api_error(
        live_access::check_entry(
            &mut t,
            l.t.ids.paper_account,
            true,
            now(),
            RunSource::Market,
            false,
        )
        .await,
    );
    assert_eq!(refusal(e), LiveRefusal::NotLiveAccount.message());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_database_refuses_live_entry_without_an_unlock(owner: PgPool) {
    let l = live(owner).await;
    let api = &l.api;
    let tenant = l.t.ids.tenant;
    let attempt = |sql: &'static str| async move {
        let mut t = tx::scoped(api, tenant).await.unwrap();
        sqlx::query(sql).execute(&mut *t).await.map(|_| ())
    };
    // The row-local CHECK: entry on with the reason still set, or without an unlock time.
    assert!(
        attempt("UPDATE desk.account SET entry_enabled = true WHERE environment = 'live'")
            .await
            .is_err()
    );
    // The trigger: a well-formed row, but no unlocked live access behind it.
    assert!(attempt(
        "UPDATE desk.account SET entry_enabled = true, live_disabled_reason = NULL,
                live_unlocked_at = now() WHERE environment = 'live'"
    )
    .await
    .is_err());
    l.steps_1_to_4(LiveAuthority::Review).await;
    // Steps saved but not unlocked: still refused.
    assert!(attempt(
        "UPDATE desk.account SET entry_enabled = true, live_disabled_reason = NULL,
                live_unlocked_at = now() WHERE environment = 'live'"
    )
    .await
    .is_err());
    // Alpaca live intents belong to live accounts, and live accounts route only to Alpaca live.
    let def: String = l
        .scalar(
            "SELECT pg_get_constraintdef(oid) FROM pg_constraint
              WHERE conname = 'order_intent_gateway_environment_check'",
        )
        .await;
    assert_eq!(
        def,
        "CHECK (((gateway = 'alpaca_live'::text) = (environment = 'live'::desk.environment)))"
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn widening_a_live_mandate_needs_a_ready_account(owner: PgPool) {
    let l = live(owner).await;
    let account = l.t.ids.live_account;
    let ready = |flag: bool, at: DateTime<Utc>| {
        let api = l.api.clone();
        let tenant = l.t.ids.tenant;
        async move {
            let mut t = tx::scoped_read(&api, tenant).await.unwrap();
            live_access::check_ready(&mut t, account, flag, at).await
        }
    };
    assert!(ready(true, now()).await.is_err());
    l.unlocked(LiveAuthority::Review).await;
    ready(true, now()).await.unwrap();
    let e = api_error(ready(false, now()).await);
    assert_eq!(refusal(e), LiveRefusal::OperatorDisabled.message());
    let e = api_error(ready(true, session_close_after(now())).await);
    assert_eq!(refusal(e), LiveRefusal::AuthorityExpired.message());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn partial_limits_are_refused_by_the_database(owner: PgPool) {
    let l = live(owner).await;
    live_access::save_broker(&l.api, l.t.ids.tenant, l.user(), alpaca(), true, now())
        .await
        .unwrap();
    let mut t = tx::scoped(&l.api, l.t.ids.tenant).await.unwrap();
    let partial =
        sqlx::query("UPDATE desk.live_access SET capital_usd = 100, limits_saved_at = now()")
            .execute(&mut *t)
            .await;
    assert!(partial.is_err(), "one limit without the others");
}
