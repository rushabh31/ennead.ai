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
    use storage::mandates::MandateDto;

    fn input_for(strategy: &str) -> MandateInput {
        let mut i = seed_input();
        i.strategy = strategy.to_string();
        i
    }

    async fn activity(owner: &PgPool) -> i64 {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM desk.activity WHERE kind = 'Risk' AND message LIKE '%Mandate edited%'",
        )
        .fetch_one(owner)
        .await
        .unwrap()
    }

    async fn save(
        api: &PgPool,
        t: &storage::testkit::SeededTenant,
        from: &MandateDto,
        i: &MandateInput,
    ) -> MandateDto {
        let mut tr = tx::scoped(api, t.ids.tenant).await.unwrap();
        let out = mandates::patch(
            &mut tr,
            t.ids.tenant,
            t.ids.user,
            t.ids.mandate,
            Some(from.revision),
            i,
        )
        .await
        .unwrap();
        tr.commit().await.unwrap();
        out
    }

    async fn current(api: &PgPool, t: &storage::testkit::SeededTenant) -> MandateDto {
        let mut tr = tx::scoped(api, t.ids.tenant).await.unwrap();
        mandates::get(&mut tr, t.ids.mandate).await.unwrap()
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_noop_save_of_an_at3_mandate_keeps_it_at3_and_activation_works(owner: PgPool) {
        let t = seeded(&owner).await;
        let api = role_pool(&owner, "desk_api").await;
        let at3 = current(&api, &t).await;
        assert_eq!(at3.strategy_version_ids, ["event-continuation@3"]);
        assert_eq!(activity(&owner).await, 0);

        let kept = save(&api, &t, &at3, &seed_input()).await;
        assert_eq!(kept.strategy_version_ids, ["event-continuation@3"]);
        assert_eq!(kept.policy_digest, at3.policy_digest);
        assert_eq!(
            activity(&owner).await,
            0,
            "no change, no Mandate edited row"
        );
        // The market sibling stays @4 and fixtures follow the pin.
        assert_eq!(
            domain::policy::market_strategies_for(&kept.strategy_version_ids),
            ["event-continuation@3", "event-continuation@4"]
        );
        let ids: Vec<&str> = mandates::runnable_fixtures(&kept.strategy_version_ids)
            .iter()
            .map(|f| f.as_str())
            .collect();
        assert_eq!(ids, ["earnings-session", "wide-spread-session"]);

        let mut tr = tx::scoped(&api, t.ids.tenant).await.unwrap();
        let active = mandates::activate(
            &mut tr,
            t.ids.tenant,
            t.ids.mandate,
            Some(kept.revision),
            &kept.policy_digest,
            None,
        )
        .await
        .unwrap();
        tr.commit().await.unwrap();
        assert_eq!(active.strategy_version_ids, ["event-continuation@3"]);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn changing_the_strategy_and_back_pins_at5_and_records_each_change(owner: PgPool) {
        let t = seeded(&owner).await;
        let api = role_pool(&owner, "desk_api").await;
        let at3 = current(&api, &t).await;

        let other = save(&api, &t, &at3, &input_for("Range breakout")).await;
        assert_eq!(other.strategy_version_ids, ["range-breakout@2"]);
        assert_ne!(other.policy_digest, at3.policy_digest);
        assert_eq!(activity(&owner).await, 1);

        let back = save(&api, &t, &other, &seed_input()).await;
        assert_eq!(back.strategy_version_ids, ["event-continuation@5"]);
        assert_ne!(back.policy_digest, at3.policy_digest);
        assert_eq!(activity(&owner).await, 2);

        // An @5 mandate saved with no change stays @5 and records nothing.
        let again = save(&api, &t, &back, &seed_input()).await;
        assert_eq!(again.strategy_version_ids, ["event-continuation@5"]);
        assert_eq!(again.policy_digest, back.policy_digest);
        assert_eq!(activity(&owner).await, 2);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_new_mandate_pins_at5(owner: PgPool) {
        let t = seeded(&owner).await;
        let api = role_pool(&owner, "desk_api").await;
        let mut tr = tx::scoped(&api, t.ids.tenant).await.unwrap();
        let account: uuid::Uuid =
            sqlx::query_scalar("SELECT account_id FROM desk.mandate WHERE mandate_id = $1")
                .bind(t.ids.mandate.as_uuid())
                .fetch_one(&mut *tr)
                .await
                .unwrap();
        let m = mandates::create(
            &mut tr,
            t.ids.tenant,
            t.ids.user,
            domain::ids::AccountId::from_uuid(account),
            &seed_input(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(m.strategy_version_ids, ["event-continuation@5"]);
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
