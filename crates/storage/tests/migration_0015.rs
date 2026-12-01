//! BE-MARKET: migration 0015's data step gives existing workspace owners `live:unlock`, and
//! nobody else.
use sqlx::migrate::Migrator;
use sqlx::PgPool;
use std::borrow::Cow;

#[sqlx::test(migrations = false)]
async fn existing_owners_get_live_unlock_and_others_do_not(pool: PgPool) {
    let before = Migrator {
        migrations: Cow::Owned(
            storage::MIGRATOR
                .migrations
                .iter()
                .filter(|m| m.version < 15)
                .cloned()
                .collect(),
        ),
        ..Migrator::DEFAULT
    };
    before.run(&pool).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO desk.tenant (tenant_id, name) VALUES
           ('00000000-0000-4000-8000-00000000f001', 'Old workspace');
         INSERT INTO desk.app_user (tenant_id, user_id, display_name, initials)
         VALUES ('00000000-0000-4000-8000-00000000f001', '00000000-0000-4000-8000-00000000f002',
                 'Owner', 'OW'),
                ('00000000-0000-4000-8000-00000000f001', '00000000-0000-4000-8000-00000000f003',
                 'Viewer', 'VI');
         INSERT INTO desk.membership (tenant_id, user_id, role, scopes) VALUES
           ('00000000-0000-4000-8000-00000000f001', '00000000-0000-4000-8000-00000000f002',
            'owner', ARRAY['research:read','trade:approve']),
           ('00000000-0000-4000-8000-00000000f001', '00000000-0000-4000-8000-00000000f003',
            'viewer', ARRAY['research:read']);",
    )
    .execute(&pool)
    .await
    .unwrap();
    storage::MIGRATOR.run(&pool).await.unwrap();
    let scopes: Vec<(String, Vec<String>)> =
        sqlx::query_as("SELECT role, scopes FROM desk.membership ORDER BY role")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        scopes,
        [
            (
                "owner".to_string(),
                vec![
                    "research:read".into(),
                    "trade:approve".into(),
                    "live:unlock".into()
                ]
            ),
            ("viewer".to_string(), vec!["research:read".to_string()]),
        ]
    );
}
