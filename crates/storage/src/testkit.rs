//! Test helpers (always compiled, small). They panic on failure.
use crate::seed::{self, SeedIds, OWNER_SCOPES};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::path::PathBuf;

fn repo_dir(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(name)
}

#[derive(Debug, Clone)]
pub struct SeededTenant {
    pub ids: SeedIds,
    /// Raw bearer token of an owner session.
    pub token: String,
}

async fn with_session(owner: &PgPool, ids: SeedIds) -> SeededTenant {
    let token = seed::issue_session(owner, ids.tenant, ids.user, &OWNER_SCOPES, 12)
        .await
        .expect("issue session");
    SeededTenant { ids, token }
}

/// Reference data, the seed workspace and an owner session. `pool` is the owner pool.
pub async fn seeded(pool: &PgPool) -> SeededTenant {
    let fixtures = repo_dir("fixtures");
    crate::reference::load(pool, &fixtures, &repo_dir("strategies"))
        .await
        .expect("load reference data");
    let ids = seed::seed_workspace(pool, &fixtures)
        .await
        .expect("seed workspace");
    with_session(pool, ids).await
}

/// Pool on the same database as `owner`, logged in as `role` ('desk_api' | 'desk_worker' |
/// 'desk_research', password 'dev') so that row-level security applies.
pub async fn role_pool(owner: &PgPool, role: &str) -> PgPool {
    let options = (*owner.connect_options())
        .clone()
        .username(role)
        .password("dev");
    PgPoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await
        .unwrap_or_else(|e| {
            panic!("connect as {role} (run scripts/dev-db.sh once to create roles): {e}")
        })
}

/// A second, fully seeded tenant with random ids (call `seeded` first for reference data).
pub async fn second_tenant(owner: &PgPool) -> SeededTenant {
    let ids = seed::seed_random_workspace(owner, &repo_dir("fixtures"))
        .await
        .expect("seed second tenant");
    with_session(owner, ids).await
}
