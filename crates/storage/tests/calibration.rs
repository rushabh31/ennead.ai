//! Market calibration C1: records, status, loader, approval, events and bar storage (design 6, 7.2,
//! 9.3 rows "draft on paper, not on live", "expired, revoked, suspended, superseded, stale
//! manifest", "append-only and roles", "approve preconditions"). Handlers run as `desk_api` /
//! `desk_worker`; the owner pool only seeds and inspects. Nothing here touches a real venue.
use calibration::{CalibrationBody, CostModel, MethodParams};
use chrono::{DateTime, NaiveDate, Utc};
use domain::enums::Environment;
use domain::error::{ApiError, ErrorCode};
use domain::ids::{ConnectionId, RunId, TenantId};
use market::MarketBar;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use storage::calibration::{
    self as cal, ApproveCalibrationInput, CalibrationStatus, ListFilter, PinnedCalibration,
};
use storage::testkit::{role_pool, second_tenant, seeded, SeededTenant};
use storage::{tx, StorageError};
use uuid::Uuid;

const VERSION: &str = "range-breakout@3";

fn now() -> DateTime<Utc> {
    "2026-12-01T15:00:00Z".parse().unwrap()
}

fn day(s: &str) -> NaiveDate {
    s.parse().unwrap()
}

fn err<T: std::fmt::Debug>(r: Result<T, StorageError>) -> ApiError {
    match r {
        Err(e) => ApiError::from(e),
        Ok(v) => panic!("expected a refusal, got {v:?}"),
    }
}

fn reason(e: &ApiError) -> String {
    e.current.as_ref().unwrap()["reason"]
        .as_str()
        .unwrap()
        .to_owned()
}

struct Desk {
    owner: PgPool,
    api: PgPool,
    worker: PgPool,
    t: SeededTenant,
    manifest_digest: String,
}

async fn desk(owner: PgPool) -> Desk {
    let t = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let worker = role_pool(&owner, "desk_worker").await;
    let manifest_digest: String = sqlx::query_scalar(
        "SELECT content_digest FROM desk.strategy_version WHERE strategy_version_id = $1",
    )
    .bind(VERSION)
    .fetch_one(&owner)
    .await
    .unwrap();
    Desk {
        owner,
        api,
        worker,
        t,
        manifest_digest,
    }
}

impl Desk {
    fn tenant(&self) -> TenantId {
        self.t.ids.tenant
    }

    fn connection(&self) -> ConnectionId {
        self.t.ids.connections[1]
    }

    /// A supported calibration of `symbol` for `VERSION` ending `data_to`, valid for 7 days.
    fn body(&self, symbol: &str, data_to: &str) -> CalibrationBody {
        let to = day(data_to);
        CalibrationBody {
            symbol: symbol.into(),
            strategy_version_id: VERSION.into(),
            manifest_digest: self.manifest_digest.clone(),
            method_version: calibration::types::METHOD_VERSION.into(),
            params: MethodParams::default(),
            cost_model: CostModel {
                half_spread_bp: dec!(3),
                slippage_bp: dec!(1),
                stop_slippage_bp: dec!(2),
                fee_per_execution: dec!(0),
                half_spread_source: "floor".into(),
                half_spread_samples: 0,
                half_spread_sessions: 0,
                half_spread_percentile: rust_decimal::Decimal::ZERO,
            },
            seed: 42,
            feed: "iex".into(),
            universe_size: 3,
            data_from: to - chrono::Duration::days(120),
            data_to: to,
            selection_from: to - chrono::Duration::days(120),
            selection_to: to - chrono::Duration::days(90),
            evaluation_from: to - chrono::Duration::days(89),
            evaluation_to: to,
            data_digest: "sha256:aa".into(),
            family_size: 1,
            signals: 120,
            unfilled: 4,
            selection_trades: 20,
            sample_size: 84,
            trade_sessions: 31,
            ev_net: Some(dec!(4.50)),
            lower_bound: Some(dec!(1.20)),
            es95: Some(dec!(18.00)),
            stdev: Some(dec!(9.00)),
            stress_ratio: Some(dec!(2.5)),
            model_support: true,
            support_reasons: vec![],
            capacity_ok: true,
            lambda: dec!(0.10),
            reserved_capital: dec!(2000.00),
            valid_until: format!("{}T21:00:00Z", to + chrono::Duration::days(7))
                .parse()
                .unwrap(),
        }
    }

    async fn insert(&self, body: &CalibrationBody) -> (Uuid, bool) {
        let mut t = tx::scoped(&self.worker, self.tenant()).await.unwrap();
        let r = cal::insert(&mut t, self.connection(), body).await.unwrap();
        t.commit().await.unwrap();
        r
    }

    async fn load(
        &self,
        env: Environment,
        symbol: &str,
        at: DateTime<Utc>,
    ) -> Option<cal::StoredCalibration> {
        let mut t = tx::scoped(&self.worker, self.tenant()).await.unwrap();
        let r = cal::load_for_run(
            &mut t,
            env,
            symbol,
            &[VERSION.to_owned()],
            dec!(50),
            dec!(200),
            at,
        )
        .await
        .unwrap();
        t.commit().await.unwrap();
        r
    }

    async fn view(&self, id: Uuid) -> cal::CalibrationView {
        cal::get(&self.api, self.tenant(), id, now()).await.unwrap()
    }

    fn approval(&self, view: &cal::CalibrationView) -> ApproveCalibrationInput {
        ApproveCalibrationInput {
            confirm: format!("{}{}", cal::APPROVE_PREFIX, view.row.label),
            digest: view.row.digest.clone(),
            note: Some("reviewed".into()),
        }
    }

    async fn approve(&self, id: Uuid, min: u32) -> Result<cal::CalibrationView, StorageError> {
        let v = self.view(id).await;
        cal::approve(
            &self.api,
            self.tenant(),
            self.t.ids.user,
            id,
            self.approval(&v),
            min,
            now(),
        )
        .await
    }

    async fn suspend(&self, id: Uuid) -> bool {
        let mut t = tx::scoped(&self.worker, self.tenant()).await.unwrap();
        let r = cal::suspend(&mut t, id, "loss_streak", serde_json::json!({"trades": 3}))
            .await
            .unwrap();
        t.commit().await.unwrap();
        r
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_draft_scores_paper_and_not_live(owner: PgPool) {
    let d = desk(owner).await;
    let (id, created) = d.insert(&d.body("AAPL", "2026-11-30")).await;
    assert!(created);

    let paper = d
        .load(Environment::Paper, "AAPL", now())
        .await
        .expect("paper");
    assert_eq!(paper.entries.len(), 1);
    let (c, pinned) = &paper.entries[0];
    assert!(c.model_support && c.capacity_ok);
    // stress_ratio 2.5 * planned_loss 50 = 125 <= 200
    assert!(c.stress_ok);
    assert_eq!(c.lower_bound, Some(dec!(1.20)));
    assert_eq!(pinned.calibration_id, id);
    assert_eq!(pinned.status, CalibrationStatus::Draft);
    assert_eq!(pinned.ev_net.as_deref(), Some("4.50"));
    assert_eq!(pinned.stress_ratio.as_deref(), Some("2.5000"));
    assert!(
        paper.label.starts_with("calibration cal-"),
        "{}",
        paper.label
    );
    assert!(paper.label.contains("84 trades"), "{}", paper.label);
    assert!(
        paper.label.contains("OOS 2026-09-02..2026-11-30"),
        "{}",
        paper.label
    );

    assert!(
        d.load(Environment::Live, "AAPL", now()).await.is_none(),
        "a draft never scores a live run"
    );
    assert!(d.load(Environment::Paper, "MSFT", now()).await.is_none());

    // stress_ok is resolved against the mandate: 2.5 * 100 = 250 > 200.
    let mut t = tx::scoped(&d.worker, d.tenant()).await.unwrap();
    let tight = cal::load_for_run(
        &mut t,
        Environment::Paper,
        "AAPL",
        &[VERSION.into()],
        dec!(100),
        dec!(200),
        now(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!tight.entries[0].0.stress_ok);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn identical_digest_is_stored_once(owner: PgPool) {
    let d = desk(owner).await;
    let body = d.body("AAPL", "2026-11-30");
    let (a, first) = d.insert(&body).await;
    let (b, second) = d.insert(&body).await;
    assert!(first && !second);
    assert_eq!(a, b);
    let v = d.view(a).await;
    assert_eq!(v.row.digest, body.digest());
    assert_eq!(v.row.label, body.label());
    assert_eq!(v.row.ev_net, Some(dec!(4.50)));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn expired_revoked_suspended_superseded_stale_and_unsupported_yield_nothing(owner: PgPool) {
    let d = desk(owner).await;

    // expired: read against the passed `now`.
    let (id, _) = d.insert(&d.body("AAPL", "2026-11-30")).await;
    assert!(d.load(Environment::Paper, "AAPL", now()).await.is_some());
    let late: DateTime<Utc> = "2026-12-07T21:00:00Z".parse().unwrap();
    assert!(d.load(Environment::Paper, "AAPL", late).await.is_none());
    let v = cal::get(&d.api, d.tenant(), id, late).await.unwrap();
    assert_eq!(v.status, CalibrationStatus::Expired);

    // revoked
    let (rev, _) = d.insert(&d.body("MSFT", "2026-11-30")).await;
    cal::revoke(&d.api, d.tenant(), d.t.ids.user, rev, None, now())
        .await
        .unwrap();
    assert!(d.load(Environment::Paper, "MSFT", now()).await.is_none());
    assert_eq!(d.view(rev).await.status, CalibrationStatus::Revoked);

    // suspended
    let (sus, _) = d.insert(&d.body("NVDA", "2026-11-30")).await;
    assert!(d.suspend(sus).await);
    assert!(!d.suspend(sus).await, "a second suspension records nothing");
    assert!(d.load(Environment::Paper, "NVDA", now()).await.is_none());
    let v = d.view(sus).await;
    assert_eq!(v.status, CalibrationStatus::Suspended);
    assert_eq!(
        v.latest_event.unwrap().reason_code.as_deref(),
        Some("loss_streak")
    );

    // superseded: a newer calibration of the lineage without support
    let (old, _) = d.insert(&d.body("TSLA", "2026-11-27")).await;
    let mut newer = d.body("TSLA", "2026-11-30");
    newer.model_support = false;
    newer.support_reasons = vec!["too_few_trades".into()];
    newer.ev_net = None;
    newer.lower_bound = None;
    newer.es95 = None;
    newer.stdev = None;
    newer.stress_ratio = None;
    let (new, _) = d.insert(&newer).await;
    assert_eq!(d.view(old).await.status, CalibrationStatus::Superseded);
    assert_eq!(d.view(new).await.status, CalibrationStatus::Unsupported);
    assert!(d.load(Environment::Paper, "TSLA", now()).await.is_none());

    // a newer calibration with lower_bound <= 0 supersedes too
    let (old2, _) = d.insert(&d.body("AMD", "2026-11-27")).await;
    let mut neg = d.body("AMD", "2026-11-30");
    neg.lower_bound = Some(dec!(-0.10));
    d.insert(&neg).await;
    assert_eq!(d.view(old2).await.status, CalibrationStatus::Superseded);

    // stale manifest
    let mut stale = d.body("META", "2026-11-30");
    stale.manifest_digest = format!("sha256:{}", "0".repeat(64));
    let (st, _) = d.insert(&stale).await;
    assert_eq!(d.view(st).await.status, CalibrationStatus::StaleManifest);
    assert!(d.load(Environment::Paper, "META", now()).await.is_none());

    // another method version
    let mut other = d.body("QQQ", "2026-11-30");
    other.method_version = "calib@0".into();
    let (om, _) = d.insert(&other).await;
    assert_eq!(d.view(om).await.status, CalibrationStatus::Unsupported);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_newer_suspended_calibration_does_not_revive_an_older_one(owner: PgPool) {
    let d = desk(owner).await;
    d.insert(&d.body("AAPL", "2026-11-27")).await; // older, still a draft... superseded? no: newer has support
    let (new, _) = d.insert(&d.body("AAPL", "2026-11-30")).await;
    assert_eq!(
        d.load(Environment::Paper, "AAPL", now())
            .await
            .unwrap()
            .entries[0]
            .1
            .calibration_id,
        new
    );
    d.suspend(new).await;
    assert!(
        d.load(Environment::Paper, "AAPL", now()).await.is_none(),
        "a suspended lineage needs a new calibration"
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn approval_preconditions_and_the_approved_path(owner: PgPool) {
    let d = desk(owner).await;
    let (id, _) = d.insert(&d.body("AAPL", "2026-11-30")).await;
    let v = d.view(id).await;
    let (api, tenant, user) = (&d.api, d.tenant(), d.t.ids.user);

    // wrong phrase and missing digest: 422
    let mut bad = d.approval(&v);
    bad.confirm = "APPROVE CALIBRATION cal-00000000".into();
    let e = err(cal::approve(api, tenant, user, id, bad, 0, now()).await);
    assert_eq!(e.code, ErrorCode::Validation);
    let mut nodigest = d.approval(&v);
    nodigest.digest = String::new();
    let e = err(cal::approve(api, tenant, user, id, nodigest, 0, now()).await);
    assert_eq!(e.code, ErrorCode::Validation);

    // digest mismatch: 409
    let mut other = d.approval(&v);
    other.digest = "sha256:deadbeef".into();
    let e = err(cal::approve(api, tenant, user, id, other, 0, now()).await);
    assert_eq!(
        (e.code, reason(&e).as_str()),
        (ErrorCode::Conflict, "digest_mismatch")
    );

    // no paper record: 409
    let e = err(d.approve(id, 1).await);
    assert_eq!(
        (e.code, reason(&e).as_str()),
        (ErrorCode::Conflict, "paper_record")
    );

    // a suspension of the lineage within 45 days blocks approval of its next calibration
    let (sus, _) = d.insert(&d.body("AAPL", "2026-11-27")).await;
    let _ = sus; // superseded? no: the newer one has support; suspend it.
    assert!(d.suspend(sus).await);
    let e = err(d.approve(id, 0).await);
    assert_eq!(
        (e.code, reason(&e).as_str()),
        (ErrorCode::Conflict, "paper_record")
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn approval_succeeds_scores_live_and_revokes(owner: PgPool) {
    let d = desk(owner).await;
    let (id, _) = d.insert(&d.body("AAPL", "2026-11-30")).await;
    let approved = d.approve(id, 0).await.unwrap();
    assert_eq!(approved.status, CalibrationStatus::Approved);
    let ev = approved.latest_event.unwrap();
    assert_eq!(ev.action, "approve_live");
    assert_eq!(ev.actor_user_id, Some(d.t.ids.user.as_uuid()));
    assert!(ev.actor_name.is_some());
    assert_eq!(ev.note.as_deref(), Some("reviewed"));

    let live = d
        .load(Environment::Live, "AAPL", now())
        .await
        .expect("approved scores live");
    assert_eq!(live.entries[0].1.status, CalibrationStatus::Approved);

    // an approved calibration cannot be approved again (not a draft)
    let e = err(d.approve(id, 0).await);
    assert_eq!(reason(&e), "not_draft");

    // the approval is an Activity entry
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM desk.activity WHERE kind = 'Live' AND message LIKE 'Calibration cal-% approved for live entries'",
    )
    .fetch_one(&d.owner)
    .await
    .unwrap();
    assert_eq!(n, 1);

    // revoke: one request, idempotent
    let r = cal::revoke(
        &d.api,
        d.tenant(),
        d.t.ids.user,
        id,
        Some("pulled".into()),
        now(),
    )
    .await
    .unwrap();
    assert_eq!(r.status, CalibrationStatus::Revoked);
    let again = cal::revoke(&d.api, d.tenant(), d.t.ids.user, id, None, now())
        .await
        .unwrap();
    assert_eq!(again.latest_event.unwrap().seq, r.latest_event.unwrap().seq);
    assert!(d.load(Environment::Live, "AAPL", now()).await.is_none());
    assert!(d.load(Environment::Paper, "AAPL", now()).await.is_none());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn writes_are_idempotent_and_need_a_person(owner: PgPool) {
    let d = desk(owner).await;
    let (id, _) = d.insert(&d.body("AAPL", "2026-11-30")).await;
    let v = d.view(id).await;
    let input = d.approval(&v);
    let key = "idem-key-approve-1".to_owned();
    let a = cal::approve_idem(
        &d.api,
        d.tenant(),
        d.t.ids.user,
        id,
        input.clone(),
        0,
        Some(key.clone()),
        now(),
    )
    .await
    .unwrap();
    let b = cal::approve_idem(
        &d.api,
        d.tenant(),
        d.t.ids.user,
        id,
        input.clone(),
        0,
        Some(key.clone()),
        now(),
    )
    .await
    .unwrap();
    assert_eq!(a, b, "a replay returns the stored response");
    let mut changed = input;
    changed.note = Some("other".into());
    let e = err(cal::approve_idem(
        &d.api,
        d.tenant(),
        d.t.ids.user,
        id,
        changed,
        0,
        Some(key),
        now(),
    )
    .await);
    assert_eq!(e.code, ErrorCode::IdempotencyConflict);

    // not a person of the tenant: 403 (a service token has no user)
    let stranger = domain::ids::UserId::from_uuid(Uuid::new_v4());
    let e = err(cal::revoke(&d.api, d.tenant(), stranger, id, None, now()).await);
    assert_eq!(e.code, ErrorCode::Forbidden);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn events_are_append_only_and_role_scoped(owner: PgPool) {
    let d = desk(owner).await;
    let (id, _) = d.insert(&d.body("AAPL", "2026-11-30")).await;
    let sql = "INSERT INTO desk.calibration_event (tenant_id, calibration_id, action, actor_user_id, reason_code)
               VALUES ($1, $2, $3, $4, $5)";
    async fn attempt(
        pool: &PgPool,
        tenant: TenantId,
        sql: &str,
        id: Uuid,
        action: &str,
        actor: Option<Uuid>,
        reason: Option<&str>,
    ) -> bool {
        let mut t = tx::scoped(pool, tenant).await.unwrap();
        let r = sqlx::query(sql)
            .bind(tenant.as_uuid())
            .bind(id)
            .bind(action)
            .bind(actor)
            .bind(reason)
            .execute(&mut *t)
            .await;
        r.is_ok()
    }
    let user = Some(d.t.ids.user.as_uuid());
    // the worker may not approve or revoke; the API may not suspend
    assert!(!attempt(&d.worker, d.tenant(), sql, id, "approve_live", user, None).await);
    assert!(!attempt(&d.worker, d.tenant(), sql, id, "revoke", user, None).await);
    assert!(
        !attempt(
            &d.api,
            d.tenant(),
            sql,
            id,
            "suspend",
            None,
            Some("loss_streak")
        )
        .await
    );
    // each may do its own
    assert!(
        attempt(
            &d.worker,
            d.tenant(),
            sql,
            id,
            "suspend",
            None,
            Some("drawdown")
        )
        .await
    );
    assert!(attempt(&d.api, d.tenant(), sql, id, "approve_live", user, None).await);

    // nobody updates or deletes
    for pool in [&d.api, &d.worker] {
        for stmt in [
            "UPDATE desk.calibration_event SET note = 'x'",
            "DELETE FROM desk.calibration_event",
            "UPDATE desk.calibration SET symbol = symbol",
            "DELETE FROM desk.calibration",
            "UPDATE desk.calibration_bar SET volume = volume",
            "DELETE FROM desk.calibration_use",
        ] {
            let mut t = tx::scoped(pool, d.tenant()).await.unwrap();
            assert!(sqlx::query(stmt).execute(&mut *t).await.is_err(), "{stmt}");
        }
    }
    // the research role has no access at all
    let research = role_pool(&d.owner, "desk_research").await;
    let mut t = tx::scoped(&research, d.tenant()).await.unwrap();
    assert!(sqlx::query("SELECT 1 FROM desk.calibration")
        .fetch_all(&mut *t)
        .await
        .is_err());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn another_tenant_sees_nothing(owner: PgPool) {
    let d = desk(owner).await;
    let (id, _) = d.insert(&d.body("AAPL", "2026-11-30")).await;
    let b = second_tenant(&d.owner).await;
    let listed = cal::list(&d.api, b.ids.tenant, ListFilter::default(), now())
        .await
        .unwrap();
    assert!(listed.is_empty());
    let e = err(cal::get(&d.api, b.ids.tenant, id, now()).await);
    assert_eq!(e.code, ErrorCode::NotFound);
    // B's person cannot revoke A's calibration
    let e = err(cal::revoke(&d.api, b.ids.tenant, b.ids.user, id, None, now()).await);
    assert_eq!(e.code, ErrorCode::NotFound);
    assert_eq!(
        cal::list(&d.api, d.tenant(), ListFilter::default(), now())
            .await
            .unwrap()
            .len(),
        1
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn list_filters_and_orders_newest_first(owner: PgPool) {
    let d = desk(owner).await;
    d.insert(&d.body("AAPL", "2026-11-30")).await;
    d.insert(&d.body("MSFT", "2026-11-30")).await;
    let (sus, _) = d.insert(&d.body("NVDA", "2026-11-30")).await;
    d.suspend(sus).await;
    let all = cal::list(&d.api, d.tenant(), ListFilter::default(), now())
        .await
        .unwrap();
    assert_eq!(all.len(), 3);
    assert!(all
        .windows(2)
        .all(|w| w[0].row.created_at >= w[1].row.created_at));
    let by_symbol = ListFilter {
        symbol: Some("MSFT".into()),
        ..Default::default()
    };
    assert_eq!(
        cal::list(&d.api, d.tenant(), by_symbol, now())
            .await
            .unwrap()
            .len(),
        1
    );
    let by_status = ListFilter {
        status: Some(CalibrationStatus::Suspended),
        ..Default::default()
    };
    let s = cal::list(&d.api, d.tenant(), by_status, now())
        .await
        .unwrap();
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].row.symbol, "NVDA");
    let by_version = ListFilter {
        strategy_version_id: Some("nope@1".into()),
        ..Default::default()
    };
    assert!(cal::list(&d.api, d.tenant(), by_version, now())
        .await
        .unwrap()
        .is_empty());
    assert_eq!(all[0].paper_trades, 0);
}

fn pinned_of(stored: &cal::StoredCalibration) -> PinnedCalibration {
    stored.pinned().remove(0)
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_pin_is_rechecked_for_the_environment(owner: PgPool) {
    let d = desk(owner).await;
    let (id, _) = d.insert(&d.body("AAPL", "2026-11-30")).await;
    let stored = d.load(Environment::Paper, "AAPL", now()).await.unwrap();
    let pinned = pinned_of(&stored);
    let run = RunId::from_uuid(Uuid::new_v4());
    let unpinned = RunId::from_uuid(Uuid::new_v4());

    let check = |run: RunId, env: Environment, at: DateTime<Utc>| {
        let pool = d.worker.clone();
        let tenant = d.tenant();
        async move {
            let mut t = tx::scoped(&pool, tenant).await.unwrap();
            cal::check_pinned(&mut t, run, env, at).await
        }
    };
    {
        let mut t = tx::scoped(&d.worker, d.tenant()).await.unwrap();
        cal::record_use(&mut t, run, &pinned, "AAPL", Environment::Paper, now())
            .await
            .unwrap();
        // a second write for the same run changes nothing
        cal::record_use(&mut t, run, &pinned, "AAPL", Environment::Paper, now())
            .await
            .unwrap();
        t.commit().await.unwrap();
    }
    let uses: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.calibration_use")
        .fetch_one(&d.owner)
        .await
        .unwrap();
    assert_eq!(uses, 1);

    // a run that pinned nothing and has no stored-source snapshot is untouched (CS3; the stored-scored
    // live refusal is tested in calibrated_market_run.rs)
    check(unpinned, Environment::Paper, now()).await.unwrap();
    check(unpinned, Environment::Live, now()).await.unwrap();
    // paper: a draft is usable; live: it is not
    check(run, Environment::Paper, now()).await.unwrap();
    let e = err(check(run, Environment::Live, now()).await);
    assert_eq!(e.code, ErrorCode::LiveDisabled);
    // expiry is read against `now`
    let late: DateTime<Utc> = "2026-12-08T00:00:00Z".parse().unwrap();
    let e = err(check(run, Environment::Paper, late).await);
    assert_eq!(e.code, ErrorCode::PolicyRejected);

    d.approve(id, 0).await.unwrap();
    check(run, Environment::Live, now()).await.unwrap();
    cal::revoke(&d.api, d.tenant(), d.t.ids.user, id, None, now())
        .await
        .unwrap();
    assert_eq!(
        err(check(run, Environment::Paper, now()).await).code,
        ErrorCode::PolicyRejected
    );
    assert_eq!(
        err(check(run, Environment::Live, now()).await).code,
        ErrorCode::LiveDisabled
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn family_counts_other_lineages_that_passed_selection(owner: PgPool) {
    let d = desk(owner).await;
    d.insert(&d.body("AAPL", "2026-11-30")).await;
    d.insert(&d.body("MSFT", "2026-11-30")).await;
    let mut failed = d.body("NVDA", "2026-11-30");
    failed.model_support = false;
    failed.support_reasons = vec!["selection_failed".into(), "too_few_trades".into()];
    failed.ev_net = None;
    failed.lower_bound = None;
    failed.es95 = None;
    failed.stdev = None;
    failed.stress_ratio = None;
    d.insert(&failed).await;
    // A different --to whose evaluation sessions still overlap this one's: it counts (R4-B R2).
    d.insert(&d.body("TSLA", "2026-11-27")).await;
    // An evaluation window that ends before this one starts: it does not.
    let mut amd = d.body("AMD", "2026-06-30");
    amd.valid_until = "2027-01-01T21:00:00Z".parse().unwrap();
    d.insert(&amd).await;

    let mut t = tx::scoped(&d.worker, d.tenant()).await.unwrap();
    let window = |to: &str| {
        let to = day(to);
        (to - chrono::Duration::days(89), to)
    };
    let (from30, to30) = window("2026-11-30");
    assert_eq!(
        cal::family_for(&mut t, from30, to30, &[], now())
            .await
            .unwrap(),
        3,
        "AAPL, MSFT and the overlapping TSLA; not the failed NVDA, not the earlier AMD"
    );
    let excl = [("AAPL".to_owned(), VERSION.to_owned())];
    assert_eq!(
        cal::family_for(&mut t, from30, to30, &excl, now())
            .await
            .unwrap(),
        2
    );
    // A window that touches only the earlier lineage.
    let (from_jun, to_jun) = window("2026-06-30");
    assert_eq!(
        cal::family_for(&mut t, from_jun, to_jun, &[], now())
            .await
            .unwrap(),
        1
    );
    // One day of overlap counts (11-30 touches AAPL and MSFT, whose windows end that day, but
    // not TSLA, whose ends on 11-27); a window wholly after every stored one does not.
    assert_eq!(
        cal::family_for(&mut t, day("2026-11-30"), day("2026-12-30"), &[], now())
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        cal::family_for(&mut t, day("2026-11-27"), day("2026-12-30"), &[], now())
            .await
            .unwrap(),
        3
    );
    assert_eq!(
        cal::family_for(&mut t, day("2027-01-01"), day("2027-03-01"), &[], now())
            .await
            .unwrap(),
        0
    );
}

fn bar(symbol: &str, minute: i64, close: Decimal) -> MarketBar {
    let start: DateTime<Utc> = "2026-11-20T14:30:00Z".parse().unwrap();
    MarketBar {
        symbol: symbol.into(),
        start: start + chrono::Duration::minutes(minute),
        open: close,
        high: close + dec!(0.10),
        low: close - dec!(0.10),
        close,
        volume: dec!(1000),
        trade_count: Some(12),
        vwap: Some(close),
        received_at: start + chrono::Duration::hours(8),
        feed: "iex".into(),
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn bars_are_stored_once_and_read_back_by_window(owner: PgPool) {
    let d = desk(owner).await;
    let bars: Vec<MarketBar> = (0..5)
        .map(|i| bar("AAPL", i, dec!(190) + Decimal::from(i)))
        .collect();
    let mut t = tx::scoped(&d.worker, d.tenant()).await.unwrap();
    assert_eq!(
        cal::record_bars(&mut t, d.connection(), &bars)
            .await
            .unwrap(),
        5
    );
    assert_eq!(
        cal::record_bars(&mut t, d.connection(), &bars)
            .await
            .unwrap(),
        0,
        "idempotent"
    );
    let from: DateTime<Utc> = "2026-11-20T14:31:00Z".parse().unwrap();
    let to: DateTime<Utc> = "2026-11-20T14:34:00Z".parse().unwrap();
    let got = cal::bars_between(&mut t, d.connection(), "AAPL", "iex", from, to)
        .await
        .unwrap();
    assert_eq!(got.len(), 3, "[from, to)");
    assert_eq!(got[0], bars[1]);
    assert_eq!(got[2], bars[3]);
    assert!(
        cal::bars_between(&mut t, d.connection(), "AAPL", "sip", from, to)
            .await
            .unwrap()
            .is_empty()
    );
    t.commit().await.unwrap();
    // the market rows live freshness reads are untouched
    let obs: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.market_observation")
        .fetch_one(&d.owner)
        .await
        .unwrap();
    assert_eq!(obs, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_median_half_spread_comes_from_stored_executable_quotes(owner: PgPool) {
    let d = desk(owner).await;
    let base: DateTime<Utc> = "2026-11-20T14:30:00Z".parse().unwrap();
    let conn = d.connection().as_uuid();
    let tenant = d.tenant().as_uuid();
    // spreads of 1, 2, 3, 4 and 5 cents on a 100.00 mid: half-spread 0.5 .. 2.5 bp (approx.)
    for (i, cents) in [1, 2, 3, 4, 5].into_iter().enumerate() {
        let half = Decimal::new(cents, 2) / dec!(2);
        sqlx::query(
            "INSERT INTO desk.market_observation (tenant_id, connection_id, symbol, kind, venue_ts,
                received_at, feed, bid, ask, bid_size, ask_size, executable)
             VALUES ($1,$2,'AAPL','quote',$3,$3,'iex',$4,$5,100,100,true)",
        )
        .bind(tenant)
        .bind(conn)
        .bind(base + chrono::Duration::seconds(i as i64))
        .bind(dec!(100) - half)
        .bind(dec!(100) + half)
        .execute(&d.owner)
        .await
        .unwrap();
    }
    let mut t = tx::scoped(&d.worker, d.tenant()).await.unwrap();
    let (median, n) = cal::median_half_spread_bp(
        &mut t,
        d.connection(),
        "AAPL",
        base,
        base + chrono::Duration::hours(1),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(n, 5);
    assert_eq!(
        median.round_dp(4),
        dec!(1.5000),
        "the 3 cent quote: 1.5 cents half-spread = 1.5 bp"
    );
    assert!(cal::median_half_spread_bp(
        &mut t,
        d.connection(),
        "MSFT",
        base,
        base + chrono::Duration::hours(1)
    )
    .await
    .unwrap()
    .is_none());
}

// ---- Round 4 package CS ----

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn cs1_approval_refuses_when_the_family_grew(owner: PgPool) {
    let d = desk(owner).await;
    let (aapl, _) = d.insert(&d.body("AAPL", "2026-11-30")).await;
    // a second lineage passed selection for the same data after AAPL was stored with family 1
    let (msft, _) = d.insert(&d.body("MSFT", "2026-11-30")).await;
    let e = err(d.approve(aapl, 0).await);
    assert_eq!(
        (e.code, reason(&e).as_str()),
        (ErrorCode::Conflict, "family_grown")
    );
    // a calibration corrected for the whole family is approvable
    let mut both = d.body("NVDA", "2026-11-30");
    both.family_size = 3;
    let (nvda, _) = d.insert(&both).await;
    d.approve(nvda, 0).await.unwrap();
    let _ = msft;
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn cs1_expired_lineages_and_failed_selection_do_not_count(owner: PgPool) {
    let d = desk(owner).await;
    let (aapl, _) = d.insert(&d.body("AAPL", "2026-11-30")).await;
    let mut expired = d.body("MSFT", "2026-11-30");
    expired.valid_until = "2026-11-30T21:00:00Z".parse().unwrap();
    d.insert(&expired).await;
    let mut failed = d.body("NVDA", "2026-11-30");
    failed.model_support = false;
    failed.support_reasons = vec!["selection_failed".into()];
    d.insert(&failed).await;
    assert_eq!(
        d.approve(aapl, 0).await.unwrap().status,
        CalibrationStatus::Approved
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn cs3_a_newer_suspended_calibration_of_the_lineage_refuses_the_pin(owner: PgPool) {
    let d = desk(owner).await;
    let (old, _) = d.insert(&d.body("AAPL", "2026-11-27")).await;
    let stored = d.load(Environment::Paper, "AAPL", now()).await.unwrap();
    let pinned = pinned_of(&stored);
    assert_eq!(pinned.calibration_id, old);
    let run = RunId::from_uuid(Uuid::new_v4());
    {
        let mut t = tx::scoped(&d.worker, d.tenant()).await.unwrap();
        cal::record_use(&mut t, run, &pinned, "AAPL", Environment::Paper, now())
            .await
            .unwrap();
        t.commit().await.unwrap();
    }
    let check = || async {
        let mut t = tx::scoped(&d.worker, d.tenant()).await.unwrap();
        cal::check_pinned(&mut t, run, Environment::Paper, now()).await
    };
    check().await.unwrap();
    let (new, _) = d.insert(&d.body("AAPL", "2026-11-30")).await;
    check().await.unwrap(); // a newer usable one does not refuse the older pin
    assert!(d.suspend(new).await);
    assert_eq!(err(check().await).code, ErrorCode::PolicyRejected);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn cs4_a_failing_row_of_the_same_data_supersedes_whatever_its_age(owner: PgPool) {
    let d = desk(owner).await;
    let (good, _) = d.insert(&d.body("AAPL", "2026-11-30")).await;
    let mut other_seed = d.body("AAPL", "2026-11-30");
    other_seed.seed = 7;
    other_seed.model_support = false;
    other_seed.support_reasons = vec!["too_few_trades".into()];
    other_seed.ev_net = None;
    other_seed.lower_bound = None;
    other_seed.es95 = None;
    other_seed.stdev = None;
    other_seed.stress_ratio = None;
    d.insert(&other_seed).await;
    assert_eq!(d.view(good).await.status, CalibrationStatus::Superseded);
    assert!(d.load(Environment::Paper, "AAPL", now()).await.is_none());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn cs4_a_suspended_lineage_needs_a_later_data_to(owner: PgPool) {
    let d = desk(owner).await;
    let (first, _) = d.insert(&d.body("AAPL", "2026-11-30")).await;
    assert!(d.suspend(first).await);
    // the same data re-run with another seed never revives the lineage
    let mut reseeded = d.body("AAPL", "2026-11-30");
    reseeded.seed = 99;
    d.insert(&reseeded).await;
    assert!(d.load(Environment::Paper, "AAPL", now()).await.is_none());
    // a later data_to does
    let (later, _) = d.insert(&d.body("AAPL", "2026-12-01")).await;
    let got = d.load(Environment::Paper, "AAPL", now()).await.unwrap();
    assert_eq!(got.entries[0].1.calibration_id, later);
}
