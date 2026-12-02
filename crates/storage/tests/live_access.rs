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
    session_close_after, ExpiryChoice, LiveAction, LiveAuthority, LiveLimits, LiveMode,
    LiveRefusal, OutgoingCommand, RunSource,
};
use futures::FutureExt;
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
        positions: Vec::new(),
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

/// R-G 3: a change to the live connection's market universe is a change of live terms: it
/// re-locks an unlocked account. A paper connection's change touches nothing.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_universe_change_relocks_only_the_live_connection(owner: PgPool) {
    let l = live(owner).await;
    let (tenant, user) = (l.t.ids.tenant, l.user());
    l.unlocked(LiveAuthority::Review).await;
    assert!(l.entry_enabled().await);
    let live_connection: uuid::Uuid = l
        .scalar("SELECT connection_id FROM desk.live_access WHERE connection_id IS NOT NULL")
        .await;
    let paper_connection: uuid::Uuid = l
        .scalar(
            "SELECT connection_id FROM desk.broker_connection WHERE environment = 'paper' LIMIT 1",
        )
        .await;
    let relock = |connection: uuid::Uuid| {
        let api = l.api.clone();
        async move {
            tx::with_retry(&api, tenant, move |t| {
                async move {
                    live_access::relock_for_connection(
                        t,
                        tenant,
                        user,
                        domain::ids::ConnectionId::from_uuid(connection),
                        "market universe",
                    )
                    .await
                }
                .boxed()
            })
            .await
            .unwrap()
        }
    };
    relock(paper_connection).await;
    assert!(
        l.get(true, now()).await.unlocked,
        "a paper connection touches nothing"
    );
    assert!(l.entry_enabled().await);
    relock(live_connection).await;
    let v = l.get(true, now()).await;
    assert!(!v.unlocked && !v.live_ready);
    assert!(!l.entry_enabled().await);
    // Locked already: a second change changes nothing and never unlocks.
    relock(live_connection).await;
    assert!(!l.get(true, now()).await.unlocked);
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

/// R-B 3: a revoke replayed under its key must still revoke when the account was unlocked again
/// in between; the stored "revoked" view is only a replay while the account is in fact locked.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_replayed_revoke_still_revokes_an_account_unlocked_since(owner: PgPool) {
    let l = live(owner).await;
    l.unlocked(LiveAuthority::Review).await;
    let idem = || {
        Some(live_access::Idem::new(
            "revoke-key-0001",
            &serde_json::json!({"reason": "too wild"}),
        ))
    };
    let revoke = || {
        live_access::revoke_idem(
            &l.api,
            l.t.ids.tenant,
            l.user(),
            "too wild",
            true,
            now(),
            idem(),
        )
    };
    let first = revoke().await.unwrap();
    assert!(!first.unlocked);
    // A replay while locked returns the stored view and writes nothing more.
    const EVENTS: &str = "SELECT count(*) FROM desk.live_access_event WHERE step = 'revoke'";
    let n: i64 = l.scalar(EVENTS).await;
    assert!(!revoke().await.unwrap().unlocked);
    assert_eq!(l.scalar::<i64>(EVENTS).await, n);
    // GO LIVE again, then the same revoke request arrives late: it must lock.
    assert!(l.unlock().await.unwrap().unlocked);
    assert!(l.entry_enabled().await);
    let again = revoke().await.unwrap();
    assert!(
        !again.unlocked,
        "the replayed revoke ran against the unlocked account"
    );
    assert!(!l.entry_enabled().await);
}

/// R-C 4: a model charge journaled before the first unlock must not block seeding opening cash.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_model_charge_before_go_live_does_not_block_opening_cash(owner: PgPool) {
    let l = live(owner).await;
    l.steps_1_to_4(LiveAuthority::Review).await;
    let (tenant, account) = (l.t.ids.tenant, l.t.ids.live_account);
    l.sql(&format!(
        "INSERT INTO desk.journal_transaction (tenant_id, journal_id, account_id, environment,
           source_key, kind, occurred_at)
         VALUES ('{tenant}', gen_random_uuid(), '{account}', 'live', 'usage:abstained-1',
           'model_charge', now())"
    ))
    .await;
    l.unlock().await.unwrap();
    let cash: rust_decimal::Decimal = l
        .scalar("SELECT available_usd FROM desk.account WHERE environment = 'live'")
        .await;
    assert_eq!(cash, dec!(5000.00));
}

// ---------------------------------------------------------------------------------------------
// User decision D3 (2026-12-01): an exits-only supervisor runs with the operator flag off. With
// DESK_LIVE_TRADING unset, a live account with exposure still routes stops, targets, time stops,
// cancels and flatten (LiveMode::ExitsOnly), bounded by the position; entries, unlock and GO LIVE
// stay refused. With no exposure (LiveMode::Off) everything is refused as before.

/// An open live position of `held` shares of `symbol` (as the superuser).
async fn live_position(l: &Live, symbol: &str, held: i64) {
    sqlx::query(
        "INSERT INTO desk.position_episode (tenant_id, episode_id, account_id, environment,
           mandate_id, run_id, instrument_id, strategy_version_id, exit_policy, held_qty,
           desired_protective_qty, confirmed_protective_qty, state, opened_at)
         VALUES ($1, gen_random_uuid(), $2, 'live', $3, gen_random_uuid(), $4,
           'event-continuation@6', '{}', $5, $5, 0, 'open', now())",
    )
    .bind(l.t.ids.tenant.as_uuid())
    .bind(l.t.ids.live_account.as_uuid())
    .bind(l.t.ids.mandate.as_uuid())
    .bind(symbol)
    .bind(held)
    .execute(&l.owner)
    .await
    .unwrap();
}

/// A live intent of `kind` (`entry` buys, anything else sells) in `state` (as the superuser).
async fn live_intent(
    l: &Live,
    kind: &str,
    symbol: &str,
    qty: i64,
    state: &str,
) -> Result<domain::ids::IntentId, sqlx::Error> {
    let intent = uuid::Uuid::new_v4();
    let (side, order_type, limit, stop) = match kind {
        "entry" => ("buy", "limit", Some(dec!(189.40)), None),
        "protective" => ("sell", "stop", None, Some(dec!(180.00))),
        _ => ("sell", "market", None, None),
    };
    sqlx::query(
        "INSERT INTO desk.order_intent (tenant_id, account_id, environment, intent_id,
           client_order_id, kind, side, order_type, decision_digest, strategy_digest,
           instrument_id, quantity, limit_usd, stop_usd, fee_cap_usd, expires_at, state,
           leaves_qty, gateway)
         VALUES ($1, $2, 'live', $3, $4, $5, $6, $7, 'sha256:d', 'sha256:s', $8, $9, $10, $11,
           1, now() + interval '1 day', $12, $9, 'alpaca_live')",
    )
    .bind(l.t.ids.tenant.as_uuid())
    .bind(l.t.ids.live_account.as_uuid())
    .bind(intent)
    .bind(format!("desk-{}", intent.simple()))
    .bind(kind)
    .bind(side)
    .bind(order_type)
    .bind(symbol)
    .bind(qty)
    .bind(limit)
    .bind(stop)
    .bind(state)
    .execute(&l.owner)
    .await?;
    Ok(domain::ids::IntentId::from_uuid(intent))
}

fn sell(qty: i64) -> OutgoingCommand {
    OutgoingCommand {
        cancel: false,
        sell: true,
        qty,
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn exits_only_mode_follows_the_flag_and_live_exposure(owner: PgPool) {
    let l = live(owner).await;
    let worker = role_pool(&l.owner, "desk_worker").await;
    let (tenant, account) = (l.t.ids.tenant, l.t.ids.live_account);
    let mode = |flag: bool| {
        let worker = worker.clone();
        async move {
            live_access::live_mode(&worker, tenant, account, flag)
                .await
                .unwrap()
        }
    };
    assert_eq!(mode(false).await, LiveMode::Off);
    assert_eq!(mode(true).await, LiveMode::Full);
    // A live submission whose outcome is in flight is exposure, though its order reads filled.
    let filled = live_intent(&l, "exit", "AAPL", 1, "filled").await.unwrap();
    assert_eq!(mode(false).await, LiveMode::Off);
    let attempt = format!(
        "INSERT INTO desk.dispatch_attempt (tenant_id, account_id, environment, intent_id,
           event_type, attempt_no, worker_id, writer_epoch, client_order_id, outcome)
         VALUES ('{}', '{}', 'live', '{}', 'order.requested', 1, 'w', 1, 'c', 'in_flight')",
        tenant.as_uuid(),
        account.as_uuid(),
        filled.as_uuid()
    );
    l.sql(&attempt).await;
    assert_eq!(mode(false).await, LiveMode::ExitsOnly);
    // Unknown while the order is not final: still exposure. Resolved to a final state: not.
    l.sql("UPDATE desk.dispatch_attempt SET outcome = 'unknown'")
        .await;
    l.sql("UPDATE desk.order_intent SET state = 'submission_unknown'")
        .await;
    assert_eq!(mode(false).await, LiveMode::ExitsOnly);
    l.sql("UPDATE desk.order_intent SET state = 'filled'").await;
    assert_eq!(mode(false).await, LiveMode::Off);
    // A working live order is exposure.
    let working = live_intent(&l, "protective", "AAPL", 3, "acknowledged")
        .await
        .unwrap();
    assert_eq!(mode(false).await, LiveMode::ExitsOnly);
    l.sql(&format!(
        "UPDATE desk.order_intent SET state = 'canceled' WHERE intent_id = '{}'",
        working.as_uuid()
    ))
    .await;
    assert_eq!(mode(false).await, LiveMode::Off);
    // An open live position is exposure.
    live_position(&l, "AAPL", 10).await;
    assert_eq!(mode(false).await, LiveMode::ExitsOnly);
    assert_eq!(mode(true).await, LiveMode::Full);
    // The paper account never has live exposure.
    assert_eq!(
        live_access::live_mode(&worker, tenant, l.t.ids.paper_account, false)
            .await
            .unwrap(),
        LiveMode::Off
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn exits_only_lets_exits_through_with_exposure_only(owner: PgPool) {
    let l = live(owner).await;
    let account = l.t.ids.live_account;
    let exit = |flag: bool| {
        let api = l.api.clone();
        let tenant = l.t.ids.tenant;
        async move {
            let mut t = tx::scoped_read(&api, tenant).await.unwrap();
            live_access::check_exit(&mut t, account, flag, now()).await
        }
    };
    // Off: no exposure, flag off, refused as before.
    let e = api_error(exit(false).await);
    assert_eq!(refusal(e), LiveRefusal::OperatorDisabled.message());
    live_position(&l, "AAPL", 10).await;
    // ExitsOnly: a locked account (never unlocked), flag off, still routes the exit.
    exit(false).await.unwrap();
    exit(true).await.unwrap();
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn exits_only_bounds_each_send_by_the_position(owner: PgPool) {
    let l = live(owner).await;
    let worker = role_pool(&l.owner, "desk_worker").await;
    let (tenant, account) = (l.t.ids.tenant, l.t.ids.live_account);
    let send = |intent, flag: bool, action: LiveAction, cmd: Option<OutgoingCommand>| {
        let worker = worker.clone();
        async move {
            live_access::check_send_command(
                &worker,
                tenant,
                account,
                intent,
                flag,
                now(),
                action,
                cmd,
            )
            .await
        }
    };
    live_position(&l, "AAPL", 10).await;
    let exit = live_intent(&l, "exit", "AAPL", 6, "submitting")
        .await
        .unwrap();
    // Up to the shares held: routes with the flag off.
    send(exit, false, LiveAction::Exit, Some(sell(6)))
        .await
        .unwrap();
    // Without the command the position cannot be checked: refused (fail closed).
    let e = api_error(send(exit, false, LiveAction::Exit, None).await);
    assert_eq!(refusal(e), LiveRefusal::ExitsOnlyEntry.message());
    let e = api_error(
        live_access::check_send_intent(
            &worker,
            tenant,
            account,
            exit,
            false,
            now(),
            LiveAction::Exit,
        )
        .await,
    );
    assert_eq!(refusal(e), LiveRefusal::ExitsOnlyEntry.message());
    // More than held: it would open a short. Refused whatever its label.
    let e = api_error(send(exit, false, LiveAction::Exit, Some(sell(11))).await);
    assert_eq!(refusal(e), LiveRefusal::ExitExceedsPosition.message());
    // A working stop of all 10 shares: the exit would oversell until the stop shrinks.
    let stop = live_intent(&l, "protective", "AAPL", 10, "acknowledged")
        .await
        .unwrap();
    let e = api_error(send(exit, false, LiveAction::Exit, Some(sell(6))).await);
    assert_eq!(refusal(e), LiveRefusal::ExitExceedsPosition.message());
    // The stop's shrink to the uncovered 4 shares routes (net of the 6 the exit works).
    send(stop, false, LiveAction::Exit, Some(sell(4)))
        .await
        .unwrap();
    let e = api_error(send(stop, false, LiveAction::Exit, Some(sell(5))).await);
    assert_eq!(refusal(e), LiveRefusal::ExitExceedsPosition.message());
    // Another instrument holds nothing.
    let other = live_intent(&l, "exit", "MSFT", 1, "submitting")
        .await
        .unwrap();
    let e = api_error(send(other, false, LiveAction::Exit, Some(sell(1))).await);
    assert_eq!(refusal(e), LiveRefusal::ExitExceedsPosition.message());
    // A buy never goes out in exits-only, even under an exit's label.
    let buy = OutgoingCommand {
        cancel: false,
        sell: false,
        qty: 1,
    };
    let e = api_error(send(exit, false, LiveAction::Exit, Some(buy)).await);
    assert_eq!(refusal(e), LiveRefusal::ExitsOnlyEntry.message());
    // A cancel always routes.
    let cancel = OutgoingCommand {
        cancel: true,
        sell: false,
        qty: 1,
    };
    send(other, false, LiveAction::Exit, Some(cancel))
        .await
        .unwrap();
    // An entry is refused in exits-only before any of this.
    let entry = LiveAction::Entry {
        run_source: RunSource::Market,
        automatic: false,
    };
    let e = api_error(send(exit, false, entry, Some(sell(1))).await);
    assert_eq!(refusal(e), LiveRefusal::OperatorDisabled.message());
    // Full (flag on): the command plays no part, as before.
    send(exit, true, LiveAction::Exit, Some(sell(6)))
        .await
        .unwrap();
    send(exit, true, LiveAction::Exit, None).await.unwrap();
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn exits_only_never_unlocks_admits_or_widens(owner: PgPool) {
    let l = live(owner).await;
    let account = l.t.ids.live_account;
    l.unlocked(LiveAuthority::Auto).await;
    live_position(&l, "AAPL", 10).await;
    // Flag off with exposure: entries, widening and GO LIVE are refused.
    let e = api_error(l.entry(false, now(), RunSource::Market, false).await);
    assert_eq!(refusal(e), LiveRefusal::OperatorDisabled.message());
    let e = api_error(l.entry(false, now(), RunSource::Market, true).await);
    assert_eq!(refusal(e), LiveRefusal::OperatorDisabled.message());
    let mut t = tx::scoped_read(&l.api, l.t.ids.tenant).await.unwrap();
    let e = api_error(live_access::check_ready(&mut t, account, false, now()).await);
    assert_eq!(refusal(e), LiveRefusal::OperatorDisabled.message());
    drop(t);
    let e = api_error(
        live_access::unlock(
            &l.api,
            l.t.ids.tenant,
            l.user(),
            "GO LIVE",
            reading(),
            false,
            now(),
        )
        .await,
    );
    assert_eq!(refusal(e), LiveRefusal::OperatorDisabled.message());
    let v = l.get(false, now()).await;
    assert!(!v.live_ready && !v.operator_enabled);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_database_keys_live_entries_on_the_unlock_never_the_flag(owner: PgPool) {
    // Enforcement point (a): the database cannot see DESK_LIVE_TRADING (0009). A live entry
    // intent needs an unlocked live access (0017); exit, protective and flatten intents are
    // never held back, so exits-only needs no schema change.
    let l = live(owner).await;
    assert!(!l.entry_enabled().await);
    live_intent(&l, "exit", "AAPL", 1, "ready").await.unwrap();
    live_intent(&l, "protective", "AAPL", 1, "ready")
        .await
        .unwrap();
    live_intent(&l, "flatten", "AAPL", 1, "ready")
        .await
        .unwrap();
    let e = live_intent(&l, "entry", "AAPL", 1, "ready")
        .await
        .unwrap_err();
    assert!(
        e.to_string().contains("requires an unlocked live access"),
        "{e}"
    );
    // And entry_enabled cannot be turned on without an unlock.
    let on = sqlx::raw_sql(
        "UPDATE desk.account SET entry_enabled = true, live_disabled_reason = NULL
          WHERE environment = 'live'",
    )
    .execute(&l.owner)
    .await;
    assert!(on.is_err(), "entry_enabled without an unlock");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn exits_only_withdraws_working_live_entries(owner: PgPool) {
    let l = live(owner).await;
    let worker = role_pool(&l.owner, "desk_worker").await;
    let (tenant, account) = (l.t.ids.tenant, l.t.ids.live_account);
    l.unlocked(LiveAuthority::Review).await;
    let entry = live_entry::approved_live_entry(
        &l.owner,
        tenant,
        l.user(),
        l.t.ids.paper_account,
        l.t.ids.mandate,
        account,
        now(),
    )
    .await;
    let exit = live_intent(&l, "exit", "AAPL", 1, "ready").await.unwrap();
    assert_eq!(
        live_access::withdraw_entries_exits_only(&worker, tenant, account)
            .await
            .unwrap(),
        1
    );
    let state = |id: domain::ids::IntentId| {
        let owner = l.owner.clone();
        async move {
            sqlx::query_scalar::<_, String>(
                "SELECT state FROM desk.order_intent WHERE intent_id = $1",
            )
            .bind(id.as_uuid())
            .fetch_one(&owner)
            .await
            .unwrap()
        }
    };
    assert_eq!(state(entry).await, "cancel_pending");
    assert_eq!(state(exit).await, "ready", "exits are never touched");
    let cancels: i64 = l
        .scalar("SELECT count(*) FROM desk.outbox WHERE event_type = 'cancel.requested'")
        .await;
    assert_eq!(cancels, 1);
}
