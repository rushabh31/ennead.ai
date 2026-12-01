//! FIX-APPROVE: a person's approval of a strategy version for live entries (0018). Every handler
//! runs as `desk_api` (or `desk_worker` / `desk_research` where a refusal is proven), so
//! row-level security and the grants are real; the owner pool only seeds and inspects.
use chrono::{DateTime, Utc};
use domain::error::{ApiError, ErrorCode};
use domain::ids::{TenantId, UserId};
use sqlx::PgPool;
use storage::live_access::{self, STRATEGY_NOT_APPROVED};
use storage::strategy_approval::{self as sa, ApproveStrategyInput, StrategyApprovalView};
use storage::testkit::{role_pool, seeded, SeededTenant};
use storage::{tx, StorageError};
use uuid::Uuid;

const VERSION: &str = "range-breakout@3";

fn now() -> DateTime<Utc> {
    "2036-12-01T15:00:00Z".parse().unwrap()
}

fn api_error<T: std::fmt::Debug>(r: Result<T, StorageError>) -> ApiError {
    match r {
        Err(e) => ApiError::from(e),
        Ok(v) => panic!("expected a refusal, got {v:?}"),
    }
}

fn input(confirm: &str) -> ApproveStrategyInput {
    ApproveStrategyInput {
        confirm: confirm.into(),
        content_digest: String::new(),
        note: Some("reviewed the market manifest".into()),
    }
}

struct Desk {
    owner: PgPool,
    api: PgPool,
    t: SeededTenant,
}

async fn desk(owner: PgPool) -> Desk {
    let t = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    Desk { owner, api, t }
}

impl Desk {
    fn tenant(&self) -> TenantId {
        self.t.ids.tenant
    }

    /// The version's digest now (what a person reviews; V-8 requires it).
    async fn digest(&self) -> String {
        sqlx::query_scalar(
            "SELECT content_digest FROM desk.strategy_version WHERE strategy_version_id = $1",
        )
        .bind(VERSION)
        .fetch_one(&self.owner)
        .await
        .unwrap()
    }

    async fn approve(&self, key: &str) -> Result<StrategyApprovalView, StorageError> {
        sa::approve(
            &self.api,
            self.tenant(),
            self.t.ids.user,
            VERSION,
            ApproveStrategyInput {
                content_digest: self.digest().await,
                ..input(&sa::approve_phrase(VERSION))
            },
            Some(key.into()),
            now(),
        )
        .await
    }

    async fn withdraw(&self, key: &str) -> Result<StrategyApprovalView, StorageError> {
        sa::withdraw(
            &self.api,
            self.tenant(),
            self.t.ids.user,
            VERSION,
            "pulled after review",
            Some(key.into()),
            now(),
        )
        .await
    }

    /// `check_strategy` for `tenant`, as `desk_api`.
    async fn check(&self, tenant: TenantId) -> Result<(), StorageError> {
        let mut t = tx::scoped(&self.api, tenant).await.unwrap();
        let r = live_access::check_strategy(&mut t, VERSION).await;
        drop(t);
        r
    }

    async fn refused(&self, tenant: TenantId) {
        let e = api_error(self.check(tenant).await);
        assert_eq!(e.code, ErrorCode::LiveDisabled);
        assert_eq!(e.message, STRATEGY_NOT_APPROVED);
    }

    async fn rows(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM desk.strategy_approval")
            .fetch_one(&self.owner)
            .await
            .unwrap()
    }
}

mod trading_strategy_approval {
    use super::*;

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_unapproved_market_version_is_refused_and_listed_as_not_eligible(owner: PgPool) {
        let d = desk(owner).await;
        d.refused(d.tenant()).await;
        let list = sa::list(&d.api, d.tenant()).await.unwrap();
        let v = list
            .items
            .iter()
            .find(|v| v.strategy_version_id == VERSION)
            .expect("listed");
        assert_eq!(
            (v.status.as_str(), v.reviewer.as_deref()),
            ("draft", Some("unreviewed"))
        );
        assert!(!v.manifest_approved && !v.live_eligible && v.approval.is_none());
        assert!(v.run_sources.iter().any(|s| s == "market"), "{v:?}");
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_approved_version_is_admitted_and_a_withdrawn_one_refused(owner: PgPool) {
        let d = desk(owner).await;
        let view = d.approve("approve-strategy-0001").await.unwrap();
        assert!(view.live_eligible && !view.manifest_approved, "{view:?}");
        let a = view.approval.clone().expect("an approval");
        assert_eq!((a.action.as_str(), a.current), ("approve", true));
        assert_eq!(a.actor_user_id, d.t.ids.user.as_uuid());
        assert_eq!(a.manifest_digest, view.content_digest);
        d.check(d.tenant()).await.unwrap();
        // Replays return the stored view; the same key with another body is refused.
        assert_eq!(d.approve("approve-strategy-0001").await.unwrap(), view);
        let e = api_error(
            sa::approve(
                &d.api,
                d.tenant(),
                d.t.ids.user,
                VERSION,
                ApproveStrategyInput {
                    note: Some("another note".into()),
                    ..input(&sa::approve_phrase(VERSION))
                },
                Some("approve-strategy-0001".into()),
                now(),
            )
            .await,
        );
        assert_eq!(e.code, ErrorCode::IdempotencyConflict);
        // Approving again while approved records nothing new.
        d.approve("approve-strategy-0002").await.unwrap();
        assert_eq!(d.rows().await, 1);

        let view = d.withdraw("withdraw-strategy-0001").await.unwrap();
        assert!(!view.live_eligible);
        assert_eq!(view.approval.unwrap().action, "withdraw");
        d.refused(d.tenant()).await;
        // Withdrawing again records nothing new.
        d.withdraw("withdraw-strategy-0002").await.unwrap();
        assert_eq!(d.rows().await, 2);
        let activity: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM desk.activity WHERE kind = 'Live' AND message LIKE 'Strategy %'",
        )
        .fetch_one(&d.owner)
        .await
        .unwrap();
        assert_eq!(activity, 2);
        // Approved again after a withdrawal: admitted again.
        d.approve("approve-strategy-0003").await.unwrap();
        d.check(d.tenant()).await.unwrap();
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_changed_manifest_digest_voids_the_approval(owner: PgPool) {
        let d = desk(owner).await;
        let view = d.approve("approve-strategy-0004").await.unwrap();
        d.check(d.tenant()).await.unwrap();
        sqlx::query(
            "UPDATE desk.strategy_version SET content_digest = 'sha256:changed'
              WHERE strategy_version_id = $1",
        )
        .bind(VERSION)
        .execute(&d.owner)
        .await
        .unwrap();
        d.refused(d.tenant()).await;
        let list = sa::list(&d.api, d.tenant()).await.unwrap();
        let v = list
            .items
            .iter()
            .find(|v| v.strategy_version_id == VERSION)
            .unwrap();
        assert!(!v.live_eligible);
        assert!(!v.approval.as_ref().unwrap().current);
        // Approving with the old reviewed digest is refused: the person must review it again.
        let e = api_error(
            sa::approve(
                &d.api,
                d.tenant(),
                d.t.ids.user,
                VERSION,
                ApproveStrategyInput {
                    content_digest: view.content_digest.clone(),
                    ..input(&sa::approve_phrase(VERSION))
                },
                Some("approve-strategy-0005".into()),
                now(),
            )
            .await,
        );
        assert_eq!(
            (e.code, e.message.as_str()),
            (ErrorCode::Conflict, sa::DIGEST_CHANGED)
        );
        // A fresh approval at the new digest admits it again.
        let fresh = d.approve("approve-strategy-0006").await.unwrap();
        assert_eq!(fresh.approval.unwrap().manifest_digest, "sha256:changed");
        d.check(d.tenant()).await.unwrap();
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_quarantined_version_is_never_admitted_by_an_approval(owner: PgPool) {
        let d = desk(owner).await;
        d.approve("approve-strategy-0007").await.unwrap();
        sqlx::query(
            "UPDATE desk.strategy_version SET status = 'quarantined'
              WHERE strategy_version_id = $1",
        )
        .bind(VERSION)
        .execute(&d.owner)
        .await
        .unwrap();
        d.refused(d.tenant()).await;
        let e = api_error(d.approve("approve-strategy-0008").await);
        assert_eq!(e.code, ErrorCode::Conflict);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn another_tenants_approval_does_not_count(owner: PgPool) {
        let d = desk(owner).await;
        let (other, other_user) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::raw_sql(&format!(
            "INSERT INTO desk.tenant (tenant_id, name) VALUES ('{other}', 'Other workspace');
             INSERT INTO desk.app_user (tenant_id, user_id, display_name, initials)
             VALUES ('{other}', '{other_user}', 'Other owner', 'OO');"
        ))
        .execute(&d.owner)
        .await
        .unwrap();
        let other = TenantId::from_uuid(other);
        sa::approve(
            &d.api,
            other,
            UserId::from_uuid(other_user),
            VERSION,
            ApproveStrategyInput {
                content_digest: d.digest().await,
                ..input(&sa::approve_phrase(VERSION))
            },
            Some("approve-strategy-0009".into()),
            now(),
        )
        .await
        .unwrap();
        d.check(other).await.unwrap();
        d.refused(d.tenant()).await;
        let mine = sa::list(&d.api, d.tenant()).await.unwrap();
        assert!(mine.items.iter().all(|v| v.approval.is_none()));
        // A user of the other tenant cannot approve for this one.
        let e = api_error(
            sa::approve(
                &d.api,
                d.tenant(),
                UserId::from_uuid(other_user),
                VERSION,
                input(&sa::approve_phrase(VERSION)),
                Some("approve-strategy-0010".into()),
                now(),
            )
            .await,
        );
        assert_eq!(e.code, ErrorCode::Forbidden);
        d.refused(d.tenant()).await;
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn only_the_exact_phrase_approves(owner: PgPool) {
        let d = desk(owner).await;
        for phrase in [
            "approve range-breakout@3",
            "APPROVE range-breakout@3 ",
            " APPROVE range-breakout@3",
            "APPROVE range-breakout@4",
            "APPROVE",
            "GO LIVE",
        ] {
            let e = api_error(
                sa::approve(
                    &d.api,
                    d.tenant(),
                    d.t.ids.user,
                    VERSION,
                    input(phrase),
                    Some("approve-strategy-0011".into()),
                    now(),
                )
                .await,
            );
            assert_eq!(e.code, ErrorCode::Validation, "{phrase:?}");
        }
        let e = api_error(
            sa::approve(
                &d.api,
                d.tenant(),
                d.t.ids.user,
                "missing@1",
                input("APPROVE missing@1"),
                Some("approve-strategy-0012".into()),
                now(),
            )
            .await,
        );
        assert_eq!(e.code, ErrorCode::NotFound);
        assert_eq!(d.rows().await, 0);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_worker_and_research_roles_cannot_approve_and_nobody_rewrites_the_log(
        owner: PgPool,
    ) {
        let d = desk(owner).await;
        for role in ["desk_worker", "desk_research"] {
            let pool = role_pool(&d.owner, role).await;
            let r = sa::approve(
                &pool,
                d.tenant(),
                d.t.ids.user,
                VERSION,
                input(&sa::approve_phrase(VERSION)),
                Some("approve-strategy-0013".into()),
                now(),
            )
            .await;
            assert!(r.is_err(), "{role} approved: {r:?}");
            let mut t = tx::scoped(&pool, d.tenant()).await.unwrap();
            let insert = sqlx::query(
                "INSERT INTO desk.strategy_approval (tenant_id, strategy_version_id,
                   manifest_digest, action, actor_user_id)
                 VALUES ($1, $2, 'sha256:x', 'approve', $3)",
            )
            .bind(d.tenant().as_uuid())
            .bind(VERSION)
            .bind(d.t.ids.user.as_uuid())
            .execute(&mut *t)
            .await;
            assert!(insert.is_err(), "{role} inserted an approval");
        }
        assert_eq!(d.rows().await, 0);
        // An unknown actor (a service token has no person) is refused.
        let e = api_error(
            sa::approve(
                &d.api,
                d.tenant(),
                UserId::from_uuid(Uuid::new_v4()),
                VERSION,
                input(&sa::approve_phrase(VERSION)),
                Some("approve-strategy-0014".into()),
                now(),
            )
            .await,
        );
        assert_eq!(e.code, ErrorCode::Forbidden);
        // The research role cannot even read the log.
        let research = role_pool(&d.owner, "desk_research").await;
        let mut t = tx::scoped(&research, d.tenant()).await.unwrap();
        assert!(sqlx::query("SELECT 1 FROM desk.strategy_approval")
            .execute(&mut *t)
            .await
            .is_err());
        drop(t);
        // Append-only: desk_api cannot update or delete an event.
        d.approve("approve-strategy-0015").await.unwrap();
        for sql in [
            "UPDATE desk.strategy_approval SET action = 'withdraw'",
            "DELETE FROM desk.strategy_approval",
        ] {
            let mut t = tx::scoped(&d.api, d.tenant()).await.unwrap();
            assert!(sqlx::query(sql).execute(&mut *t).await.is_err(), "{sql}");
        }
        d.check(d.tenant()).await.unwrap();
    }
}
