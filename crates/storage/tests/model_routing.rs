//! B4 model routing on a `desk_api` pool (row-level security is real). The module name carries
//! the `platform` area word.
use sqlx::PgPool;
use storage::testkit::{role_pool, second_tenant, seeded, SeededTenant};
use storage::{tx, StorageError};

async fn setup(owner: &PgPool) -> (PgPool, SeededTenant, SeededTenant) {
    let first = seeded(owner).await;
    let second = second_tenant(owner).await;
    (role_pool(owner, "desk_api").await, first, second)
}

mod platform_model_routing {
    use super::*;
    use domain::enums::{Environment, RoleKey};
    use domain::ids::TenantId;
    use storage::model_routing::{self as routing, RoutingSummaryDto};
    use storage::profiles;

    const PAPER: Environment = Environment::Paper;
    /// Seed provider order (sort_order): openai, anthropic, google, openrouter, ollama, groq.
    const GOOGLE: usize = 2;

    fn no_key(_: domain::ids::ProviderId) -> bool {
        false
    }

    async fn summary(api: &PgPool, tenant: TenantId) -> RoutingSummaryDto {
        let mut t = tx::scoped_snapshot(api, tenant).await.unwrap();
        routing::summary(&mut t, PAPER).await.unwrap()
    }

    async fn stage(api: &PgPool, tenant: TenantId, key: &str) -> routing::StagePresetDto {
        let mut t = tx::scoped(api, tenant).await.unwrap();
        let out = routing::stage_preset(&mut t, tenant, PAPER, key)
            .await
            .unwrap();
        t.commit().await.unwrap();
        out
    }

    async fn published_revs(api: &PgPool, tenant: TenantId) -> Vec<(i32, bool)> {
        let mut t = tx::scoped_read(api, tenant).await.unwrap();
        profiles::list(&mut t, PAPER)
            .await
            .unwrap()
            .iter()
            .map(|p| (p.published.rev, p.draft.is_some()))
            .collect()
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn catalog_lists_the_illustrative_demo_traits(owner: PgPool) {
        let (api, a, _) = setup(&owner).await;
        let mut t = tx::scoped_read(&api, a.ids.tenant).await.unwrap();
        let items = routing::catalog(&mut t).await.unwrap();
        assert_eq!(items.len(), 9);
        assert!(items.iter().all(|i| i.illustrative));
        let first = &items[0];
        assert_eq!(
            (
                first.provider_type.as_str(),
                first.model.as_str(),
                first.tier.as_str()
            ),
            ("OpenAI", "openai-reasoning-demo", "Deep")
        );
        assert_eq!((first.depth, first.speed), (5, 2));
        assert_eq!(first.cost_per_call.as_deref(), Some("0.14"));
        let local = items
            .iter()
            .find(|i| i.model == "local-research-demo")
            .unwrap();
        assert_eq!(
            (local.tier.as_str(), local.cost_per_call.as_deref()),
            ("Local", Some("0.00"))
        );
    }

    #[test]
    fn cost_level_follows_the_reference_pips() {
        use rust_decimal::Decimal;
        let level = |s: &str| routing::cost_level(s.parse::<Decimal>().unwrap());
        // max(1, round(cost / 0.03)), capped at 5; free is 1.
        assert_eq!(level("0"), 1);
        assert_eq!(level("0.01"), 1);
        assert_eq!(level("0.02"), 1);
        assert_eq!(level("0.03"), 1);
        assert_eq!(level("0.045"), 2);
        assert_eq!(level("0.06"), 2);
        assert_eq!(level("0.07"), 2);
        assert_eq!(level("0.13"), 4);
        assert_eq!(level("0.14"), 5);
        assert_eq!(level("1.00"), 5);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn catalog_carries_server_cost_levels(owner: PgPool) {
        let (api, a, _) = setup(&owner).await;
        let mut t = tx::scoped_read(&api, a.ids.tenant).await.unwrap();
        let items = routing::catalog(&mut t).await.unwrap();
        let levels: Vec<_> = items.iter().map(|i| i.cost_level).collect();
        assert_eq!(
            levels,
            [
                Some(5),
                Some(1),
                Some(4),
                Some(1),
                Some(2),
                Some(1),
                Some(2),
                Some(1),
                Some(1)
            ]
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn saving_the_published_values_leaves_no_draft(owner: PgPool) {
        let (api, a, _) = setup(&owner).await;
        let tenant = a.ids.tenant;
        let id = "paper.challenger";
        let mut t = tx::scoped(&api, tenant).await.unwrap();
        let p = profiles::get(&mut t, id).await.unwrap();
        let published: profiles::ProfileInput =
            serde_json::from_value(serde_json::Value::Object(p.published.input.clone())).unwrap();
        let changed = profiles::ProfileInput {
            prompt: "Challenge harder.".into(),
            ..published.clone()
        };
        let saved = profiles::save_draft(&mut t, tenant, id, &changed)
            .await
            .unwrap();
        assert!(saved.draft.is_some());
        // Back to the published values: the draft goes, as the reference's stageQuiet does.
        let back = profiles::save_draft(&mut t, tenant, id, &published)
            .await
            .unwrap();
        assert!(back.draft.is_none() && !back.draft_tested);
        // Per-profile discard is idempotent.
        profiles::save_draft(&mut t, tenant, id, &changed)
            .await
            .unwrap();
        let gone = profiles::discard_draft(&mut t, tenant, id).await.unwrap();
        assert!(gone.draft.is_none());
        let again = profiles::discard_draft(&mut t, tenant, id).await.unwrap();
        assert_eq!(again.published.rev, 1);
        assert!(matches!(
            profiles::discard_draft(&mut t, tenant, "paper.nobody").await,
            Err(StorageError::NotFound(_))
        ));
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn summary_of_the_seed_routing(owner: PgPool) {
        let (api, a, _) = setup(&owner).await;
        let s = summary(&api, a.ids.tenant).await;
        // 0.14 + 0.13 + 0 + 0.07 + 0.14 + 0.06 + 0.14 + 0 + 0.02
        assert_eq!(s.est_cost_per_run, "0.70");
        assert_eq!((s.providers_in_use, s.deep_agents, s.staged), (6, 5, 0));
        let mut t = tx::scoped_snapshot(&api, a.ids.tenant).await.unwrap();
        let live = routing::summary(&mut t, Environment::Live).await.unwrap();
        assert_eq!(live.est_cost_per_run, "0.00");
        assert_eq!(
            (live.providers_in_use, live.deep_agents, live.staged),
            (0, 0, 0)
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn presets_resolve_to_the_tenants_own_providers(owner: PgPool) {
        let (api, a, b) = setup(&owner).await;
        let mut t = tx::scoped_read(&api, a.ids.tenant).await.unwrap();
        let presets = routing::presets(&mut t).await.unwrap();
        let keys: Vec<_> = presets.iter().map(|p| p.key.as_str()).collect();
        assert_eq!(keys, ["balanced", "frugal", "deep"]);
        let balanced = &presets[0];
        assert_eq!(balanced.label, "Balanced");
        assert_eq!(balanced.assignments.len(), 9);
        assert_eq!(balanced.assignments[0].role, RoleKey::Coordinator);
        assert_eq!(
            balanced.assignments[0].provider_id,
            Some(a.ids.providers[0])
        );
        // A model no seeded provider lists resolves to nothing.
        let frugal = &presets[1];
        assert_eq!(frugal.assignments[0].model, "openai-fast-demo");
        assert_eq!(frugal.assignments[0].provider_id, None);
        drop(t);
        let mut t = tx::scoped_read(&api, b.ids.tenant).await.unwrap();
        let other = routing::presets(&mut t).await.unwrap();
        assert_eq!(
            other[0].assignments[0].provider_id,
            Some(b.ids.providers[0])
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn balanced_equals_the_seed_and_stages_nothing(owner: PgPool) {
        let (api, a, _) = setup(&owner).await;
        let out = stage(&api, a.ids.tenant, "balanced").await;
        assert!(out.staged.is_empty() && out.skipped.is_empty(), "{out:?}");
        assert_eq!(out.unchanged.len(), 9);
        assert_eq!(summary(&api, a.ids.tenant).await.staged, 0);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn deep_stages_drafts_and_skips_models_no_provider_lists(owner: PgPool) {
        let (api, a, _) = setup(&owner).await;
        let out = stage(&api, a.ids.tenant, "deep").await;
        let staged: Vec<_> = out.staged.iter().map(|s| s.role).collect();
        assert_eq!(
            staged,
            [
                RoleKey::TechnicalAnalyst,
                RoleKey::QuantResearcher,
                RoleKey::StrategySelector,
                RoleKey::Challenger,
                RoleKey::PositionMonitor
            ]
        );
        assert_eq!(out.staged[0].provider_id, a.ids.providers[GOOGLE]);
        assert_eq!(out.staged[0].model, "gemini-thinking-demo");
        assert_eq!(out.skipped.len(), 1);
        assert_eq!(out.skipped[0].role, RoleKey::OutcomeReviewer);
        assert_eq!(out.skipped[0].model, "claude-swift-demo");
        let s = summary(&api, a.ids.tenant).await;
        // .14 .13 .07 .14 .13 .13 .14 .07 plus the unchanged groq .02
        assert_eq!(s.est_cost_per_run, "0.97");
        assert_eq!((s.providers_in_use, s.deep_agents, s.staged), (4, 8, 5));
        // Staging the same preset again changes nothing; balanced brings every role back.
        let again = stage(&api, a.ids.tenant, "deep").await;
        assert_eq!(again.staged.len(), 5);
        let back = stage(&api, a.ids.tenant, "balanced").await;
        assert!(back.staged.is_empty());
        assert_eq!(summary(&api, a.ids.tenant).await.staged, 0);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_preset_skips_a_disabled_provider(owner: PgPool) {
        let (api, a, _) = setup(&owner).await;
        let tenant = a.ids.tenant;
        let mut t = tx::scoped(&api, tenant).await.unwrap();
        storage::providers::disable(&mut t, tenant, a.ids.providers[GOOGLE], "maintenance")
            .await
            .unwrap();
        t.commit().await.unwrap();
        let out = stage(&api, tenant, "deep").await;
        let skipped: Vec<_> = out.skipped.iter().map(|s| s.role).collect();
        assert_eq!(
            skipped,
            [
                RoleKey::TechnicalAnalyst,
                RoleKey::PositionMonitor,
                RoleKey::OutcomeReviewer
            ]
        );
        assert!(out
            .staged
            .iter()
            .all(|s| s.provider_id != a.ids.providers[GOOGLE]));
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn unknown_preset_and_live_book(owner: PgPool) {
        let (api, a, _) = setup(&owner).await;
        let tenant = a.ids.tenant;
        let mut t = tx::scoped(&api, tenant).await.unwrap();
        assert!(matches!(
            routing::stage_preset(&mut t, tenant, PAPER, "nope").await,
            Err(StorageError::NotFound(_))
        ));
        drop(t);
        let mut t = tx::scoped(&api, tenant).await.unwrap();
        let live = routing::stage_preset(&mut t, tenant, Environment::Live, "deep")
            .await
            .unwrap();
        assert!(live.staged.is_empty() && live.unchanged.is_empty());
        assert_eq!(live.skipped.len(), 9);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn discard_removes_only_this_tenants_drafts(owner: PgPool) {
        let (api, a, b) = setup(&owner).await;
        stage(&api, a.ids.tenant, "deep").await;
        // Another tenant's discard sees none of them.
        let mut t = tx::scoped(&api, b.ids.tenant).await.unwrap();
        let none = routing::discard(&mut t, b.ids.tenant, PAPER).await.unwrap();
        t.commit().await.unwrap();
        assert!(none.discarded.is_empty());
        assert_eq!(summary(&api, a.ids.tenant).await.staged, 5);
        let mut t = tx::scoped(&api, a.ids.tenant).await.unwrap();
        let out = routing::discard(&mut t, a.ids.tenant, PAPER).await.unwrap();
        t.commit().await.unwrap();
        assert_eq!(out.discarded.len(), 5);
        assert_eq!(summary(&api, a.ids.tenant).await.staged, 0);
        assert!(published_revs(&api, a.ids.tenant)
            .await
            .iter()
            .all(|r| *r == (1, false)));
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_api_role_cannot_delete_a_published_revision(owner: PgPool) {
        let (api, a, _) = setup(&owner).await;
        let mut t = tx::scoped(&api, a.ids.tenant).await.unwrap();
        let deleted = sqlx::query(
            "DELETE FROM desk.model_profile_version WHERE profile_id = 'paper.coordinator'",
        )
        .execute(&mut *t)
        .await
        .unwrap()
        .rows_affected();
        assert_eq!(deleted, 0);
        // Reference data is read-only for the app role.
        let write = sqlx::query("UPDATE desk.model_catalog SET depth = 1")
            .execute(&mut *t)
            .await;
        assert!(write.is_err());
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn publish_is_all_or_none(owner: PgPool) {
        let (api, a, _) = setup(&owner).await;
        let tenant = a.ids.tenant;
        stage(&api, tenant, "deep").await;
        // An unverified provider fails its fixture check for two of the five drafts.
        let set_verified = |v: bool| {
            sqlx::query("UPDATE desk.model_provider SET verified = $1 WHERE provider_id = $2")
                .bind(v)
                .bind(a.ids.providers[GOOGLE].as_uuid())
        };
        set_verified(false).execute(&owner).await.unwrap();
        let mut t = tx::scoped(&api, tenant).await.unwrap();
        let out = routing::publish(&mut t, tenant, PAPER, &no_key)
            .await
            .unwrap();
        t.commit().await.unwrap();
        assert!(out.published.is_empty(), "{out:?}");
        let failed: Vec<_> = out.failed.iter().map(|f| f.role).collect();
        assert_eq!(
            failed,
            [RoleKey::TechnicalAnalyst, RoleKey::PositionMonitor]
        );
        assert!(out.failed.iter().all(|f| !f.message.is_empty()));
        let revs = published_revs(&api, tenant).await;
        assert!(revs.iter().all(|(rev, _)| *rev == 1), "{revs:?}");
        assert_eq!(summary(&api, tenant).await.staged, 5);

        set_verified(true).execute(&owner).await.unwrap();
        let mut t = tx::scoped(&api, tenant).await.unwrap();
        let out = routing::publish(&mut t, tenant, PAPER, &no_key)
            .await
            .unwrap();
        t.commit().await.unwrap();
        assert!(out.failed.is_empty(), "{out:?}");
        assert_eq!(out.published.len(), 5);
        assert!(out.published.iter().all(|p| p.rev == 2));
        assert_eq!(out.published[0].role, RoleKey::TechnicalAnalyst);
        assert_eq!(out.published[0].model, "gemini-thinking-demo");
        assert_eq!(summary(&api, tenant).await.staged, 0);
        // Nothing staged: nothing to do.
        let mut t = tx::scoped(&api, tenant).await.unwrap();
        let empty = routing::publish(&mut t, tenant, PAPER, &no_key)
            .await
            .unwrap();
        assert!(empty.published.is_empty() && empty.failed.is_empty());
    }
}
