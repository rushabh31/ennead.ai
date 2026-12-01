//! Task D storage areas on a `desk_api` pool (row-level security is real). The module names are
//! the acceptance test filters. HTTP behaviour is covered by `desk-api`'s `platform` tests.
use sqlx::PgPool;
use storage::testkit::{role_pool, second_tenant, seeded, SeededTenant};
use storage::{tx, StorageError};

async fn setup(owner: &PgPool) -> (PgPool, SeededTenant, SeededTenant) {
    let first = seeded(owner).await;
    let second = second_tenant(owner).await;
    (role_pool(owner, "desk_api").await, first, second)
}

mod identity {
    use super::*;
    use storage::identity::{exchange_setup_token, me, visible_account};

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn setup_token_is_consumed_once_for_its_own_tenant(owner: PgPool) {
        let (api, a, _) = setup(&owner).await;
        let token = storage::seed::issue_setup_token(&owner, a.ids.tenant, a.ids.user)
            .await
            .unwrap();
        let session = exchange_setup_token(&api, &token).await.unwrap().unwrap();
        assert_eq!(session.tenant, a.ids.tenant);
        assert!(exchange_setup_token(&api, &token).await.unwrap().is_none());
        let mut t = tx::scoped_read(&api, a.ids.tenant).await.unwrap();
        let dto = me(&mut t, a.ids.tenant, a.ids.user, vec![]).await.unwrap();
        assert_eq!(dto.accounts[0].account_id, a.ids.paper_account);
        assert!(!dto.accounts[1].enabled);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn another_tenants_account_is_not_visible(owner: PgPool) {
        let (api, a, b) = setup(&owner).await;
        let mut t = tx::scoped_read(&api, b.ids.tenant).await.unwrap();
        assert!(matches!(
            visible_account(&mut t, a.ids.paper_account).await,
            Err(StorageError::NotFound("account"))
        ));
    }
}

mod mandates {
    use super::*;
    use storage::mandates::{get, list};

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn reads_are_tenant_scoped(owner: PgPool) {
        let (api, a, b) = setup(&owner).await;
        let mut t = tx::scoped_read(&api, a.ids.tenant).await.unwrap();
        let items = list(&mut t, a.ids.paper_account).await.unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].capital, "2050.00");
        let mut t = tx::scoped_read(&api, b.ids.tenant).await.unwrap();
        assert!(get(&mut t, a.ids.mandate).await.is_err());
    }
}

mod workspace {
    use super::*;
    use storage::workspace::{activity_export, schema_state};

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn schema_state_is_readable_by_the_api_role(owner: PgPool) {
        let (api, a, _) = setup(&owner).await;
        let state = schema_state(&api).await.unwrap();
        let latest = storage::MIGRATOR.iter().map(|m| m.version).max().unwrap();
        assert_eq!((state.version, state.migrations_applied), (latest, true));
        let mut t = tx::scoped_read(&api, a.ids.tenant).await.unwrap();
        assert!(activity_export(&mut t).await.unwrap().is_empty());
    }
}

mod providers {
    use super::*;
    use storage::providers::{list, reasoning};

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn seeded_providers_belong_to_one_tenant(owner: PgPool) {
        let (api, a, _) = setup(&owner).await;
        let mut t = tx::scoped_read(&api, a.ids.tenant).await.unwrap();
        let rows = list(&mut t).await.unwrap();
        let ids: Vec<_> = rows.iter().map(|r| r.id).collect();
        assert_eq!(ids, a.ids.providers);
        assert_eq!(rows.iter().map(|r| r.assigned_roles).sum::<i64>(), 9);
    }

    #[test]
    fn reasoning_values_follow_the_provider_type() {
        assert!(reasoning("openai").accepts("high"));
        assert!(!reasoning("openai").accepts("512"));
        assert!(reasoning("google").accepts("32768"));
        assert!(!reasoning("google").accepts("32769"));
        assert!(reasoning("ollama").accepts("disabled"));
        assert!(!reasoning("custom").accepts("low"));
    }
}

mod profiles {
    use super::*;
    use domain::enums::Environment;
    use storage::profiles::list;

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn nine_roles_in_order_and_no_live_profiles(owner: PgPool) {
        let (api, a, _) = setup(&owner).await;
        let mut t = tx::scoped_read(&api, a.ids.tenant).await.unwrap();
        let paper = list(&mut t, Environment::Paper).await.unwrap();
        assert_eq!(
            paper.iter().map(|p| p.index).collect::<Vec<_>>(),
            (0..9).collect::<Vec<i16>>()
        );
        assert!(list(&mut t, Environment::Live).await.unwrap().is_empty());
    }
}

mod connections {
    use super::*;
    use storage::connections::list;

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn three_tiles_per_tenant(owner: PgPool) {
        let (api, a, _) = setup(&owner).await;
        let mut t = tx::scoped_read(&api, a.ids.tenant).await.unwrap();
        let ids: Vec<_> = list(&mut t)
            .await
            .unwrap()
            .into_iter()
            .map(|c| c.connection_id)
            .collect();
        assert_eq!(ids, a.ids.connections);
    }
}

mod runs_read {
    use super::*;
    use domain::enums::Environment;
    use domain::ids::RunId;
    use storage::runs_read::{get, list};

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_empty_account_and_an_unknown_run(owner: PgPool) {
        let (api, a, b) = setup(&owner).await;
        let mut t = tx::scoped_read(&api, a.ids.tenant).await.unwrap();
        let page = list(&mut t, a.ids.paper_account, None, 50).await.unwrap();
        assert!(page.items.is_empty() && page.next_cursor.is_none());
        assert!(matches!(
            get(&mut t, RunId::new_v4(), Environment::Paper).await,
            Err(StorageError::NotFound("run"))
        ));
        assert!(list(&mut t, b.ids.paper_account, None, 50).await.is_err());
    }
}
