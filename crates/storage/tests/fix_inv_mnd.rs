//! Invariants review: a mandate save that moves the strategy version is visible and bound by the
//! digest; approving event-continuation@6 through the API (not by setting status) makes it live-able.
use chrono::Utc;
use domain::error::{ApiError, ErrorCode};
use sqlx::PgPool;
use storage::live_access::{self, STRATEGY_NOT_APPROVED};
use storage::mandates::{self, MandateInput};
use storage::strategy_approval::{self as sa, ApproveStrategyInput};
use storage::testkit::{role_pool, seeded};
use storage::tx;

fn seed_input() -> MandateInput {
    serde_json::from_value(serde_json::json!({
        "name": "Event-driven equities", "capital": "2050.00", "planned_loss": "25.00",
        "stress_limit": "55.00", "daily_loss": "100.00", "daily_model_budget": "3.00",
        "strategy": "Event continuation", "authority": "review"
    }))
    .unwrap()
}

mod platform_mandate_strategy_move {
    use super::*;

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_noop_save_of_an_at3_mandate_moves_it_visibly_and_activation_binds_it(owner: PgPool) {
        let t = seeded(&owner).await;
        let api = role_pool(&owner, "desk_api").await;
        let (tenant, user, id) = (t.ids.tenant, t.ids.user, t.ids.mandate);
        let mut tr = tx::scoped(&api, tenant).await.unwrap();
        let at3 = mandates::get(&mut tr, id).await.unwrap();
        drop(tr);
        assert_eq!(at3.strategy_version_ids, ["event-continuation@3"]);
        let activity = || async {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM desk.activity WHERE kind = 'Risk' AND message LIKE '%Mandate edited%'",
            )
            .fetch_one(&owner)
            .await
            .unwrap()
        };
        assert_eq!(activity().await, 0);

        let mut tr = tx::scoped(&api, tenant).await.unwrap();
        let moved = mandates::patch(&mut tr, tenant, user, id, Some(at3.revision), &seed_input())
            .await
            .unwrap();
        tr.commit().await.unwrap();
        assert_eq!(moved.strategy_version_ids, ["event-continuation@5"]);
        assert_ne!(moved.policy_digest, at3.policy_digest);
        assert_eq!(activity().await, 1, "the version move is recorded");

        // Activation confirms the new digest (and refuses the old one).
        let mut tr = tx::scoped(&api, tenant).await.unwrap();
        let old = mandates::activate(
            &mut tr,
            tenant,
            id,
            Some(moved.revision),
            &at3.policy_digest,
            None,
        )
        .await;
        match old {
            Err(storage::StorageError::Api(e)) => {
                assert_eq!(e.code, domain::error::ErrorCode::Conflict);
                assert_eq!(e.message, "The policy digest does not match this revision.");
            }
            other => panic!("expected a digest Conflict, got {other:?}"),
        }
        drop(tr);
        let mut tr = tx::scoped(&api, tenant).await.unwrap();
        let active = mandates::activate(
            &mut tr,
            tenant,
            id,
            Some(moved.revision),
            &moved.policy_digest,
            None,
        )
        .await
        .unwrap();
        tr.commit().await.unwrap();
        assert_eq!(active.policy_digest, moved.policy_digest);

        // An @5 mandate saved again with no edits is a true no-op: same digest, no activity row.
        let mut tr = tx::scoped(&api, tenant).await.unwrap();
        let again = mandates::patch(
            &mut tr,
            tenant,
            user,
            id,
            Some(active.revision),
            &seed_input(),
        )
        .await
        .unwrap();
        tr.commit().await.unwrap();
        assert_eq!(again.policy_digest, moved.policy_digest);
        assert_eq!(activity().await, 1);
    }
}

mod platform_at6_approval {
    use super::*;

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn at6_approved_through_the_api_is_live_allowed_and_at5_at3_never(owner: PgPool) {
        let t = seeded(&owner).await;
        let api = role_pool(&owner, "desk_api").await;
        let check = |v: &'static str| {
            let api = api.clone();
            async move {
                let mut tr = tx::scoped(&api, t.ids.tenant).await.unwrap();
                live_access::check_strategy(&mut tr, v).await
            }
        };
        let e: ApiError = check("event-continuation@6").await.unwrap_err().into();
        assert_eq!(e.message, STRATEGY_NOT_APPROVED);
        for v in [
            "event-continuation@6",
            "event-continuation@5",
            "event-continuation@3",
        ] {
            let digest: String = sqlx::query_scalar(
                "SELECT content_digest FROM desk.strategy_version WHERE strategy_version_id = $1",
            )
            .bind(v)
            .fetch_one(&owner)
            .await
            .unwrap();
            let r = sa::approve(
                &api,
                t.ids.tenant,
                t.ids.user,
                v,
                ApproveStrategyInput {
                    confirm: sa::approve_phrase(v),
                    content_digest: digest,
                    note: Some("reviewed".into()),
                },
                Some(format!("approve-{v}")),
                Utc::now(),
            )
            .await;
            if v.ends_with("@6") {
                r.unwrap();
            } else {
                // Approval may or may not be accepted for fixture-only versions; live never is.
                let _ = r;
            }
        }
        check("event-continuation@6").await.unwrap();
        for v in ["event-continuation@5", "event-continuation@3"] {
            let e: ApiError = check(v).await.unwrap_err().into();
            assert_eq!(e.code, ErrorCode::LiveDisabled, "{v}");
            assert_eq!(e.message, STRATEGY_NOT_APPROVED);
        }
    }
}
