//! The in-container database commands: `migrate`, `register-setup-token` and `session-token`.
use anyhow::{bail, Context};
use desk_api::config::database_url_from_env;
use domain::digest::canonical_digest;
use domain::enums::{FixtureId, PaceMode, RunVariant};
use domain::fixture::SessionFixture;
use domain::time::SystemClock;
use sqlx::{Connection, PgConnection, PgPool};
use std::path::{Path, PathBuf};
use storage::discovery::WorkspaceKind;
use storage::research::{start_run, StartRunInput};
use storage::seed;

/// Serialises concurrent migrators.
const MIGRATOR_LOCK: i64 = 727_274;
const SEED_RUN_KEY: &str = "seed-R-1042";
const APP_ROLES: [(&str, &str); 3] = [
    ("desk_api", "db_api"),
    ("desk_worker", "db_worker"),
    ("desk_research", "db_research"),
];

#[derive(Default)]
pub struct MigrateOptions {
    pub bootstrap_roles: bool,
    /// Stop after the roles: a restore loads the schema from the dump.
    pub roles_only: bool,
    pub load_reference: bool,
    pub seed: bool,
    /// Real desk 3.2 (`--workspace demo|real`); None keeps today's flags.
    pub workspace: Option<storage::discovery::WorkspaceKind>,
    pub setup_token_file: Option<PathBuf>,
    pub database_url: Option<String>,
}

fn dir_from_env(name: &str, default: &str) -> PathBuf {
    std::env::var_os(name).map_or_else(|| default.into(), PathBuf::from)
}

fn owner_url(database_url: Option<String>) -> anyhow::Result<String> {
    match database_url {
        Some(url) => Ok(url),
        None => database_url_from_env("postgres", "/run/secrets/db_admin"),
    }
}

pub fn read_token(path: &Path) -> anyhow::Result<String> {
    let raw = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let raw = raw.trim();
    if raw.is_empty() {
        bail!("{} is empty", path.display());
    }
    Ok(raw.to_owned())
}

/// Creates the application roles and sets their passwords from the secret files.
async fn bootstrap_roles(conn: &mut PgConnection, secrets_dir: &Path) -> anyhow::Result<()> {
    for (role, secret) in APP_ROLES {
        let password = read_token(&secrets_dir.join(secret))?;
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = $1)")
                .bind(role)
                .fetch_one(&mut *conn)
                .await?;
        let verb = if exists { "ALTER" } else { "CREATE" };
        // Role DDL takes no bind parameters: the server quotes the literal.
        let ddl: String = sqlx::query_scalar(
            "SELECT format('%s ROLE %I WITH LOGIN NOSUPERUSER NOBYPASSRLS NOCREATEDB \
             NOCREATEROLE PASSWORD %L', $1::text, $2::text, $3::text)",
        )
        .bind(verb)
        .bind(role)
        .bind(&password)
        .fetch_one(&mut *conn)
        .await?;
        sqlx::raw_sql(&ddl)
            .execute(&mut *conn)
            .await
            // The statement carries the password: never put it in the error chain.
            .map_err(|_| anyhow::anyhow!("could not {} role {role}", verb.to_lowercase()))?;
    }
    sqlx::raw_sql("ALTER ROLE desk_research SET search_path = research")
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Seeds the workspace, the one-use setup token and run R-1042. Does nothing once the seed run
/// exists, so a second `compose up` changes nothing.
pub async fn seed_demo(
    pool: &PgPool,
    fixtures_dir: &Path,
    strategies_dir: &Path,
    setup_token: Option<&str>,
) -> anyhow::Result<bool> {
    let fixture = load_session(fixtures_dir)?;
    let seeded: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM desk.workflow_run
          WHERE tenant_id = $1 AND idempotency_key = $2)",
    )
    .bind(fixture.seed_workspace.tenant_id)
    .bind(SEED_RUN_KEY)
    .fetch_one(pool)
    .await?;
    if seeded {
        return Ok(false);
    }
    // Each step is idempotent, so an interrupted first run completes on the next one.
    let ids = seed::seed_workspace(pool, fixtures_dir).await?;
    if let Some(token) = setup_token {
        seed::store_setup_token(pool, ids.tenant, ids.user, token).await?;
    }
    let request = serde_json::json!({
        "fixture": FixtureId::EarningsSession,
        "variant": RunVariant::FullTeam,
        "pace_mode": PaceMode::Seed,
        "trigger": "manual",
        "seed": 42,
    });
    start_run(
        pool,
        ids.tenant,
        fixtures_dir,
        strategies_dir,
        StartRunInput {
            mandate_id: ids.mandate,
            fixture: FixtureId::EarningsSession,
            variant: RunVariant::FullTeam,
            pace_mode: PaceMode::Seed,
            trigger: "manual".into(),
            seed: 42,
            idempotency_key: SEED_RUN_KEY.into(),
            request_hash: canonical_digest(&request),
            evaluation: None,
        },
        &SystemClock,
    )
    .await
    .context("start the seeded run")?;
    Ok(true)
}

/// The warning for a database whose tenant is not `wanted`; `None` when it matches or no tenant
/// exists yet. Owner connection (RLS does not apply).
async fn kind_mismatch(
    pool: &PgPool,
    fixtures_dir: &Path,
    wanted: WorkspaceKind,
) -> anyhow::Result<Option<&'static str>> {
    let tenant = load_session(fixtures_dir)?.seed_workspace.tenant_id;
    let have: Option<String> =
        sqlx::query_scalar("SELECT workspace_kind FROM desk.tenant WHERE tenant_id = $1")
            .bind(tenant)
            .fetch_optional(pool)
            .await?;
    Ok(match (have.as_deref(), wanted) {
        (Some("demo"), WorkspaceKind::Real) => Some(
            "This database holds the demo session. Back it up and start a fresh real database \
             (see the paper trading guide, Moving an existing install to a real workspace). \
             No data was changed.",
        ),
        (Some("real"), WorkspaceKind::Demo) => Some(
            "This database holds a real workspace. It stays real: no demo data was loaded. \
             Start a fresh database for the demo.",
        ),
        _ => None,
    })
}

/// Real desk 3.2: strategy versions are loaded by the caller; this writes the workspace and the
/// setup token. Returns false, writing nothing, when the tenant already exists.
pub async fn bootstrap_real(
    pool: &PgPool,
    fixtures_dir: &Path,
    strategies_dir: &Path,
    setup_token: Option<&str>,
) -> anyhow::Result<bool> {
    let tenant = load_session(fixtures_dir)?.seed_workspace.tenant_id;
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM desk.tenant WHERE tenant_id = $1)")
            .bind(tenant)
            .fetch_one(pool)
            .await?;
    if exists {
        return Ok(false);
    }
    let ids = seed::bootstrap_real(pool, fixtures_dir, strategies_dir).await?;
    if let Some(token) = setup_token {
        seed::store_setup_token(pool, ids.tenant, ids.user, token).await?;
    }
    Ok(true)
}

pub fn load_session(fixtures_dir: &Path) -> anyhow::Result<SessionFixture> {
    let path = fixtures_dir.join("earnings-session/session.json");
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    Ok(SessionFixture::from_json_str(&text)?)
}

pub async fn migrate(options: MigrateOptions) -> anyhow::Result<()> {
    if options.roles_only && !options.bootstrap_roles {
        bail!("--roles-only needs --bootstrap-roles");
    }
    let url = owner_url(options.database_url.clone())?;
    // Session-level lock on its own connection, released when it closes.
    let pool = storage::connect(&url, 3).await?;
    let mut lock = PgConnection::connect(&url).await?;
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(MIGRATOR_LOCK)
        .execute(&mut lock)
        .await?;
    let result = migrate_locked(&pool, &mut lock, options).await;
    lock.close().await?;
    result
}

async fn migrate_locked(
    pool: &PgPool,
    lock: &mut PgConnection,
    options: MigrateOptions,
) -> anyhow::Result<()> {
    if options.bootstrap_roles {
        bootstrap_roles(lock, &dir_from_env("DESK_SECRETS_DIR", "/run/secrets")).await?;
        println!("database roles ready");
        if options.roles_only {
            return Ok(());
        }
    }
    // Refuses a database that has migrations this binary does not know.
    storage::MIGRATOR
        .run(pool)
        .await
        .context("apply migrations")?;
    println!("migrations applied");
    let fixtures = dir_from_env("DESK_FIXTURES_DIR", "fixtures");
    let strategies = dir_from_env("DESK_STRATEGIES_DIR", "strategies");
    apply_dataset(pool, &fixtures, &strategies, &options).await
}

/// Everything after the migrations: the demo or real dataset, or a warning on a kind mismatch.
async fn apply_dataset(
    pool: &PgPool,
    fixtures: &Path,
    strategies: &Path,
    options: &MigrateOptions,
) -> anyhow::Result<()> {
    let (fixtures, strategies) = (fixtures.to_path_buf(), strategies.to_path_buf());
    let token = options
        .setup_token_file
        .as_deref()
        .map(read_token)
        .transpose()?;
    // `--load-reference` and `--seed` are the demo dataset: a real tenant refuses them as it
    // refuses `--workspace demo`.
    let wanted = options
        .workspace
        .or((options.seed || options.load_reference).then_some(WorkspaceKind::Demo));
    if let Some(wanted) = wanted {
        if let Some(warning) = kind_mismatch(pool, &fixtures, wanted).await? {
            // Real desk 3.2: the API and the worker wait on this command and the worker
            // supervises open positions, so a mismatch warns and exits 0.
            eprintln!("WARNING: {warning}");
            return Ok(());
        }
    }
    if options.workspace == Some(WorkspaceKind::Real) {
        let added = storage::reference::load_strategies(pool, &strategies).await?;
        println!("reference data: {added} strategies added");
        if bootstrap_real(pool, &fixtures, &strategies, token.as_deref()).await? {
            println!("real workspace created");
        } else {
            println!("real workspace already set up");
        }
        return Ok(());
    }
    if options.load_reference || options.workspace == Some(WorkspaceKind::Demo) {
        let r = storage::reference::load(pool, &fixtures, &strategies).await?;
        println!(
            "reference data: {} strategies, {} evidence items, {} marks added",
            r.strategies, r.evidence, r.marks
        );
    }
    if options.seed || options.workspace == Some(WorkspaceKind::Demo) {
        if seed_demo(pool, &fixtures, &strategies, token.as_deref()).await? {
            println!("workspace seeded, run R-1042 started");
        } else {
            println!("workspace already seeded");
        }
    }
    Ok(())
}

/// Stores the setup token of this installation for the seeded owner (used after a restore).
pub async fn register_setup_token(file: &Path, database_url: Option<String>) -> anyhow::Result<()> {
    let pool = storage::connect(&owner_url(database_url)?, 1).await?;
    let w = load_session(&dir_from_env("DESK_FIXTURES_DIR", "fixtures"))?.seed_workspace;
    seed::store_setup_token(
        &pool,
        domain::ids::TenantId::from_uuid(w.tenant_id),
        domain::ids::UserId::from_uuid(w.user_id),
        &read_token(file)?,
    )
    .await?;
    println!("setup token registered");
    Ok(())
}

/// Prints a one-hour owner bearer token. Runs inside the API container (role `desk_api`); the
/// host commands call it through `docker compose exec`, so whoever can run it already controls
/// the installation.
pub async fn session_token() -> anyhow::Result<()> {
    println!("{}", mint_session().await?);
    Ok(())
}

/// A one-hour owner session of the seed workspace, minted with the API role's secret.
pub async fn mint_session() -> anyhow::Result<String> {
    let url = database_url_from_env("desk_api", "/run/secrets/db_api")?;
    let pool = storage::connect(&url, 1).await?;
    let w = load_session(&dir_from_env("DESK_FIXTURES_DIR", "fixtures"))?.seed_workspace;
    let token = seed::issue_session(
        &pool,
        domain::ids::TenantId::from_uuid(w.tenant_id),
        domain::ids::UserId::from_uuid(w.user_id),
        &seed::OWNER_SCOPES,
        1,
    )
    .await?;
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn repo() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    async fn counts(pool: &PgPool) -> (i64, i64, i64, i64) {
        sqlx::query_as(
            "SELECT (SELECT count(*) FROM desk.tenant), (SELECT count(*) FROM desk.workflow_run),
                    (SELECT count(*) FROM desk.setup_token), (SELECT count(*) FROM desk.research_job)",
        )
        .fetch_one(pool)
        .await
        .unwrap()
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn seeding_twice_changes_nothing(pool: PgPool) {
        let (fixtures, strategies) = (repo().join("fixtures"), repo().join("strategies"));
        storage::reference::load(&pool, &fixtures, &strategies)
            .await
            .unwrap();
        let token = "a".repeat(64);
        assert!(seed_demo(&pool, &fixtures, &strategies, Some(&token))
            .await
            .unwrap());
        assert_eq!(counts(&pool).await, (1, 1, 1, 1));
        assert!(
            !seed_demo(&pool, &fixtures, &strategies, Some(&"b".repeat(64)))
                .await
                .unwrap()
        );
        assert_eq!(counts(&pool).await, (1, 1, 1, 1));
        let (id, display): (uuid::Uuid, String) =
            sqlx::query_as("SELECT run_id, display_id FROM desk.workflow_run")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(display, "R-1042");
        assert_eq!(
            id,
            uuid::Uuid::from_str("00000000-0000-4000-8000-000000001042").unwrap()
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn real_bootstrap_once_with_token_and_kind_mismatch_warns(pool: PgPool) {
        let (fixtures, strategies) = (repo().join("fixtures"), repo().join("strategies"));
        assert_eq!(
            kind_mismatch(&pool, &fixtures, WorkspaceKind::Real)
                .await
                .unwrap(),
            None
        );
        storage::reference::load_strategies(&pool, &strategies)
            .await
            .unwrap();
        assert!(
            bootstrap_real(&pool, &fixtures, &strategies, Some(&"a".repeat(64)))
                .await
                .unwrap()
        );
        assert_eq!(counts(&pool).await, (1, 0, 1, 0));
        assert!(
            !bootstrap_real(&pool, &fixtures, &strategies, Some(&"b".repeat(64)))
                .await
                .unwrap()
        );
        assert_eq!(counts(&pool).await, (1, 0, 1, 0));
        // `--workspace demo` (or `--seed`) on a real tenant: a warning, never an error.
        let warning = kind_mismatch(&pool, &fixtures, WorkspaceKind::Demo)
            .await
            .unwrap()
            .unwrap();
        assert!(warning.contains("real workspace"));
        assert_eq!(
            kind_mismatch(&pool, &fixtures, WorkspaceKind::Real)
                .await
                .unwrap(),
            None
        );
    }

    async fn all_counts(pool: &PgPool) -> Vec<i64> {
        let mut out = Vec::new();
        for t in [
            "tenant",
            "workflow_run",
            "setup_token",
            "strategy_version",
            "evidence_item",
            "mark",
            "mandate_version",
            "mandate_discovery",
        ] {
            out.push(
                sqlx::query_scalar(&format!("SELECT count(*) FROM desk.{t}"))
                    .fetch_one(pool)
                    .await
                    .unwrap(),
            );
        }
        out
    }

    fn options(
        workspace: Option<WorkspaceKind>,
        seed: bool,
        load_reference: bool,
    ) -> MigrateOptions {
        MigrateOptions {
            workspace,
            seed,
            load_reference,
            ..Default::default()
        }
    }

    /// A kind mismatch, both ways and through the legacy flags: Ok (exit 0) and no row changed.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn kind_mismatch_changes_no_row_and_succeeds(pool: PgPool) {
        let (fixtures, strategies) = (repo().join("fixtures"), repo().join("strategies"));
        let run = |o: MigrateOptions| {
            let (pool, fixtures, strategies) = (pool.clone(), fixtures.clone(), strategies.clone());
            async move { apply_dataset(&pool, &fixtures, &strategies, &o).await }
        };
        run(options(Some(WorkspaceKind::Real), false, false))
            .await
            .unwrap();
        let real = all_counts(&pool).await;
        assert_eq!((real[0], real[1], real[4], real[5]), (1, 0, 0, 0));
        assert_eq!(real[7], 1);
        run(options(Some(WorkspaceKind::Demo), false, false))
            .await
            .unwrap();
        run(options(None, true, true)).await.unwrap();
        run(options(None, false, true)).await.unwrap();
        run(options(Some(WorkspaceKind::Real), false, false))
            .await
            .unwrap();
        assert_eq!(all_counts(&pool).await, real);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn real_on_a_demo_database_changes_no_row_and_succeeds(pool: PgPool) {
        let (fixtures, strategies) = (repo().join("fixtures"), repo().join("strategies"));
        apply_dataset(
            &pool,
            &fixtures,
            &strategies,
            &options(Some(WorkspaceKind::Demo), false, false),
        )
        .await
        .unwrap();
        let demo = all_counts(&pool).await;
        assert_eq!((demo[0], demo[1]), (1, 1));
        assert!(demo[4] > 0 && demo[5] > 0);
        apply_dataset(
            &pool,
            &fixtures,
            &strategies,
            &options(Some(WorkspaceKind::Real), false, false),
        )
        .await
        .unwrap();
        assert_eq!(all_counts(&pool).await, demo);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn real_on_a_demo_database_warns_without_naming_make_real(pool: PgPool) {
        let (fixtures, strategies) = (repo().join("fixtures"), repo().join("strategies"));
        storage::reference::load(&pool, &fixtures, &strategies)
            .await
            .unwrap();
        seed_demo(&pool, &fixtures, &strategies, None)
            .await
            .unwrap();
        let warning = kind_mismatch(&pool, &fixtures, WorkspaceKind::Real)
            .await
            .unwrap()
            .unwrap();
        assert!(warning.starts_with("This database holds the demo session."));
        assert!(!warning.contains("make-real"));
        assert_eq!(
            kind_mismatch(&pool, &fixtures, WorkspaceKind::Demo)
                .await
                .unwrap(),
            None
        );
    }
}
