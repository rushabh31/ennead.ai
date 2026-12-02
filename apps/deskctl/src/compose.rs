//! Host access to the local Compose stack, and `backup` / `restore` on top of it.
use anyhow::{bail, Context};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const DUMP: &str = "desk.dump";
const EVIDENCE: &str = "evidence.tar";
const SIMSTATE: &str = "simstate.tar";
const MANIFEST: &str = "manifest.json";
const EVIDENCE_DIR: &str = "/var/lib/desk/evidence";
const SIMSTATE_DIR: &str = "/var/lib/desk/simstate";
/// The volumes of `account-worker` a backup carries: (archive name, mount path).
const VOLUMES: [(&str, &str); 2] = [(EVIDENCE, EVIDENCE_DIR), (SIMSTATE, SIMSTATE_DIR)];
/// 2 added the simulator state, which format 1 kept inside the evidence volume.
const FORMAT: u32 = 2;
const WRITERS: [&str; 3] = ["api", "account-worker", "research"];

pub struct Compose {
    pub deploy_dir: PathBuf,
}

impl Compose {
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new("docker");
        command
            .args(["compose", "-f"])
            .arg(self.deploy_dir.join("compose.yaml"))
            .args(args);
        command
    }

    fn check(mut command: Command, args: &[&str]) -> anyhow::Result<()> {
        let status = command.status().context("run docker compose")?;
        if !status.success() {
            bail!("docker compose {} failed ({status})", args.join(" "));
        }
        Ok(())
    }

    /// Progress goes to stderr so that the caller's stdout stays clean.
    pub fn run(&self, args: &[&str]) -> anyhow::Result<()> {
        let mut command = self.command(args);
        command.stdin(Stdio::null()).stdout(std::io::stderr());
        Self::check(command, args)
    }

    pub fn output(&self, args: &[&str]) -> anyhow::Result<String> {
        let out = self
            .command(args)
            .stdin(Stdio::null())
            .stderr(Stdio::inherit())
            .output()
            .context("run docker compose")?;
        if !out.status.success() {
            bail!("docker compose {} failed ({})", args.join(" "), out.status);
        }
        Ok(String::from_utf8(out.stdout)?.trim().to_owned())
    }

    fn save(&self, args: &[&str], to: &Path) -> anyhow::Result<()> {
        use std::os::unix::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(to)
            .with_context(|| format!("create {}", to.display()))?;
        let mut command = self.command(args);
        command.stdin(Stdio::null()).stdout(file);
        Self::check(command, args)
    }

    fn feed(&self, args: &[&str], from: &Path) -> anyhow::Result<()> {
        let file = File::open(from).with_context(|| format!("open {}", from.display()))?;
        let mut command = self.command(args);
        command.stdin(file).stdout(std::io::stderr());
        Self::check(command, args)
    }

    fn psql(&self, sql: &str) -> anyhow::Result<String> {
        self.output(&[
            "exec",
            "-T",
            "postgres",
            "psql",
            "-X",
            "-At",
            "-v",
            "ON_ERROR_STOP=1",
            "-U",
            "postgres",
            "-d",
            "desk",
            "-c",
            sql,
        ])
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct FileEntry {
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    pub created_at: String,
    pub schema_version: i64,
    pub files: BTreeMap<String, FileEntry>,
}

fn entry(path: &Path) -> anyhow::Result<FileEntry> {
    let mut file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut hash = Sha256::new();
    let bytes = std::io::copy(&mut file, &mut hash)?;
    Ok(FileEntry {
        sha256: hex::encode(hash.finalize()),
        bytes,
    })
}

/// Every file a backup holds besides the manifest.
fn archives() -> impl Iterator<Item = &'static str> {
    std::iter::once(DUMP).chain(VOLUMES.map(|(name, _)| name))
}

pub fn write_manifest(dir: &Path, schema_version: i64) -> anyhow::Result<()> {
    let mut files = BTreeMap::new();
    for name in archives() {
        files.insert(name.to_owned(), entry(&dir.join(name))?);
    }
    let manifest = Manifest {
        format: FORMAT,
        created_at: chrono::Utc::now().to_rfc3339(),
        schema_version,
        files,
    };
    std::fs::write(dir.join(MANIFEST), serde_json::to_vec_pretty(&manifest)?)?;
    Ok(())
}

/// Reads the manifest and checks every file against it, before anything is touched.
pub fn verify_backup(dir: &Path, supported_schema: i64) -> anyhow::Result<Manifest> {
    let path = dir.join(MANIFEST);
    let manifest: Manifest = serde_json::from_slice(
        &std::fs::read(&path).with_context(|| format!("read {}", path.display()))?,
    )?;
    if manifest.format != FORMAT {
        bail!("unsupported backup format {}", manifest.format);
    }
    if manifest.schema_version > supported_schema {
        bail!(
            "backup has schema {}, this release supports up to {supported_schema}",
            manifest.schema_version
        );
    }
    for name in archives() {
        let expected = manifest
            .files
            .get(name)
            .with_context(|| format!("manifest does not list {name}"))?;
        if entry(&dir.join(name))? != *expected {
            bail!("checksum mismatch: {name}");
        }
    }
    Ok(manifest)
}

fn dump_files(compose: &Compose, dir: &Path) -> anyhow::Result<()> {
    let schema: i64 = compose
        .psql("SELECT max(version) FROM public._sqlx_migrations WHERE success")?
        .parse()
        .context("read the schema version")?;
    // The whole database: the desk and research schemas and the migration history.
    compose.save(
        &[
            "exec", "-T", "postgres", "pg_dump", "-U", "postgres", "-d", "desk", "-Fc",
        ],
        &dir.join(DUMP),
    )?;
    for (name, mounted) in VOLUMES {
        compose.save(
            &[
                "run",
                "--rm",
                "--no-deps",
                "-T",
                "--entrypoint",
                "tar",
                "account-worker",
                "-C",
                mounted,
                "-cf",
                "-",
                ".",
            ],
            &dir.join(name),
        )?;
    }
    write_manifest(dir, schema)
}

pub fn backup(compose: &Compose, dir: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    for name in archives().chain([MANIFEST]) {
        if dir.join(name).exists() {
            bail!("{} already holds a backup", dir.display());
        }
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .with_context(|| format!("create {}", dir.display()))?;
    // Writers stand still so that the database and the simulator state agree.
    let mut pause = vec!["pause"];
    pause.extend(WRITERS);
    compose.run(&pause)?;
    let result = dump_files(compose, dir);
    let mut unpause = vec!["unpause"];
    unpause.extend(WRITERS);
    let resumed = compose.run(&unpause);
    result?;
    resumed?;
    println!("backup written to {}", dir.display());
    println!("deploy/secrets is not part of the backup: keep it separately and protected.");
    Ok(())
}

/// Run in one transaction right after the dump is loaded. Nothing leaves until an operator
/// reconciles, and a backup never brings back an unlocked live account (R-B 1 / R-H 6):
///  * every account: egress off, every earlier writer fenced (epoch bump, leases expired);
///  * every live account: entries off with a disabled reason, the unlock cleared and the live
///    authority revoked ("restored from backup"), with an audit event. A person unlocks again
///    with GO LIVE after the books are compared with the broker.
///
/// `egress_enabled` stays false for the live account too: see `reconcile` for how exits resume.
const POST_RESTORE_FIXUP: &str = "BEGIN;
    UPDATE desk.account SET egress_enabled = false, writer_epoch = writer_epoch + 1;
    UPDATE desk.account_writer_lease SET lease_expires_at = clock_timestamp();
    UPDATE desk.account
       SET entry_enabled = false, live_unlocked_at = NULL,
           live_disabled_reason = 'Restored from backup: live access was revoked. Compare the books with the broker, then unlock again.'
     WHERE environment = 'live';
    INSERT INTO desk.live_access_event (tenant_id, account_id, step, actor_user_id, revision, detail)
         SELECT tenant_id, account_id, 'revoke', unlocked_by, revision + 1,
                '{\"reason\": \"restored from backup\"}'::jsonb
           FROM desk.live_access WHERE unlocked_at IS NOT NULL;
    UPDATE desk.live_access
       SET revoked_at = clock_timestamp(), revoked_by = unlocked_by,
           revoke_reason = 'restored from backup',
           unlocked_at = NULL, unlocked_by = NULL,
           revision = revision + 1, updated_at = now()
     WHERE unlocked_at IS NOT NULL;
    COMMIT;";

/// Restore needs an empty project: any container of it, in any overlay, is a reason to stop.
fn refuse_while_running(container_ids: &str) -> anyhow::Result<()> {
    let running = container_ids
        .lines()
        .filter(|l| !l.trim().is_empty())
        .count();
    if running > 0 {
        bail!(
            "the desk is running ({running} container{} of this compose project, overlays \
             included): restore needs a new stack (docker compose down -v)",
            if running == 1 { "" } else { "s" }
        );
    }
    Ok(())
}

pub fn restore(compose: &Compose, dir: &Path) -> anyhow::Result<()> {
    let supported = storage::MIGRATOR
        .iter()
        .map(|m| m.version)
        .max()
        .unwrap_or_default();
    verify_backup(dir, supported)?;
    println!("checksums verified");
    let env = compose.deploy_dir.join(".env");
    if !env.is_file() {
        bail!("{} is missing: run deskctl init first", env.display());
    }
    // Every container of the project (all services and overlays, not just the writers).
    refuse_while_running(&compose.output(&["ps", "-q"])?)?;
    compose.run(&["up", "-d", "--wait", "postgres"])?;
    let fresh = compose.psql(
        "SELECT to_regclass('desk.account') IS NULL AND to_regclass('public._sqlx_migrations') IS NULL",
    )?;
    if fresh != "t" {
        bail!("the database volume is not empty: restore needs a new one (docker compose down -v)");
    }
    compose.run(&[
        "run",
        "--rm",
        "--no-deps",
        "-T",
        "migrate",
        "migrate",
        "--bootstrap-roles",
        "--roles-only",
    ])?;
    compose.feed(
        &[
            "exec",
            "-T",
            "postgres",
            "pg_restore",
            "-U",
            "postgres",
            "-d",
            "desk",
            "--exit-on-error",
            "--single-transaction",
        ],
        &dir.join(DUMP),
    )?;
    // Nothing leaves until an operator reconciles; every earlier writer is fenced; live access
    // is revoked.
    compose.psql(POST_RESTORE_FIXUP)?;
    for (name, mounted) in VOLUMES {
        compose.feed(
            &[
                "run",
                "--rm",
                "--no-deps",
                "-T",
                "--entrypoint",
                "tar",
                "account-worker",
                "-C",
                mounted,
                "-xf",
                "-",
            ],
            &dir.join(name),
        )?;
    }
    compose.run(&[
        "run",
        "--rm",
        "--no-deps",
        "-T",
        "migrate",
        "register-setup-token",
        "/run/secrets/setup_token",
    ])?;
    compose.run(&["up", "-d", "--wait"])?;
    println!("restored. Broker egress is disabled on every account.");
    println!("Live access was revoked (restored from backup): unlock again with GO LIVE after the books are compared with the broker.");
    println!("Next: deskctl reconcile --confirm (paper). A live account's exits stay without egress until you enable them; reconcile prints how.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backup_dir() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(DUMP), b"dump").unwrap();
        for (name, _) in VOLUMES {
            std::fs::write(dir.path().join(name), b"tar").unwrap();
        }
        write_manifest(dir.path(), 6).unwrap();
        dir
    }

    #[test]
    fn restore_refuses_while_any_container_runs() {
        assert!(refuse_while_running("").is_ok());
        assert!(refuse_while_running("\n  \n").is_ok());
        let error = refuse_while_running("abc123\n").unwrap_err().to_string();
        assert!(error.contains("running"), "{error}");
        assert!(refuse_while_running("abc\ndef\n").is_err());
    }

    /// R-B 1: the fix-up revokes an unlocked live account and keeps egress off, against the real
    /// schema (its CHECKs and triggers).
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn restore_fixup_revokes_a_live_unlock_and_keeps_egress_off(pool: sqlx::PgPool) {
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
        let strategies = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../strategies");
        storage::reference::load(&pool, &fixtures, &strategies)
            .await
            .unwrap();
        crate::migrate::seed_demo(&pool, &fixtures, &strategies, None)
            .await
            .unwrap();
        let (tenant, live, user): (uuid::Uuid, uuid::Uuid, uuid::Uuid) = sqlx::query_as(
            "SELECT a.tenant_id, a.account_id, m.user_id
               FROM desk.account a JOIN desk.membership m USING (tenant_id)
              WHERE a.environment = 'live' LIMIT 1",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        let connection = uuid::Uuid::new_v4();
        sqlx::query(
            "INSERT INTO desk.broker_connection (tenant_id, connection_id, account_id, environment,
               broker, display_name, external_account_ref, alias, credential_ref, support_status)
             VALUES ($1,$2,$3,'live','alpaca','Alpaca','pending:test','Main','vault:test','draft')",
        )
        .bind(tenant)
        .bind(connection)
        .bind(live)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO desk.live_access (tenant_id, account_id, connection_id, broker_saved_at,
               capital_usd, planned_loss_usd, stress_limit_usd, daily_loss_usd, limits_saved_at,
               authority, expiry_choice, authority_expires_at, unlocked_at, unlocked_by,
               opening_cash_usd)
             VALUES ($1,$2,$3,now(),1000,10,20,10,now(),'review','7d',now() + interval '7 days',
                     now(),$4,1000)",
        )
        .bind(tenant)
        .bind(live)
        .bind(connection)
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE desk.account SET entry_enabled = true, live_disabled_reason = NULL,
                    live_unlocked_at = now(), egress_enabled = true WHERE account_id = $1",
        )
        .bind(live)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::raw_sql(POST_RESTORE_FIXUP)
            .execute(&pool)
            .await
            .unwrap();
        let (entry, egress, reason, unlocked): (
            bool,
            bool,
            Option<String>,
            Option<chrono::DateTime<chrono::Utc>>,
        ) = sqlx::query_as(
            "SELECT entry_enabled, egress_enabled, live_disabled_reason, live_unlocked_at
                   FROM desk.account WHERE account_id = $1",
        )
        .bind(live)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(!entry && !egress && reason.is_some() && unlocked.is_none());
        #[allow(clippy::type_complexity)]
        let (unlocked_at, unlocked_by, revoked_at, revoke_reason, events): (
            Option<chrono::DateTime<chrono::Utc>>,
            Option<uuid::Uuid>,
            Option<chrono::DateTime<chrono::Utc>>,
            Option<String>,
            i64,
        ) = sqlx::query_as(
            "SELECT unlocked_at, unlocked_by, revoked_at, revoke_reason,
                    (SELECT count(*) FROM desk.live_access_event WHERE step = 'revoke')
               FROM desk.live_access WHERE account_id = $1",
        )
        .bind(live)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(unlocked_at.is_none() && unlocked_by.is_none());
        assert!(revoked_at.is_some());
        assert_eq!(revoke_reason.as_deref(), Some("restored from backup"));
        assert_eq!(events, 1);
        let paper_egress: bool = sqlx::query_scalar(
            "SELECT egress_enabled FROM desk.account WHERE environment = 'paper' LIMIT 1",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(!paper_egress);
    }

    #[test]
    fn backup_carries_the_simulator_state() {
        let dirs: Vec<&str> = VOLUMES.iter().map(|(_, dir)| *dir).collect();
        assert!(dirs.contains(&"/var/lib/desk/simstate"), "{dirs:?}");
        assert!(dirs.contains(&"/var/lib/desk/evidence"), "{dirs:?}");
    }

    #[test]
    fn a_backup_without_simulator_state_is_refused() {
        let dir = backup_dir();
        let path = dir.path().join(MANIFEST);
        let mut manifest: Manifest =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        manifest.format = 1;
        std::fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        let error = verify_backup(dir.path(), 6).unwrap_err().to_string();
        assert!(error.contains("unsupported backup format 1"), "{error}");
    }

    #[test]
    fn intact_backup_verifies() {
        let dir = backup_dir();
        let manifest = verify_backup(dir.path(), 6).unwrap();
        assert_eq!(manifest.schema_version, 6);
        assert_eq!(manifest.files[DUMP].bytes, 4);
    }

    #[test]
    fn tampered_missing_or_newer_backups_are_refused() {
        let dir = backup_dir();
        assert!(verify_backup(dir.path(), 5).is_err());
        std::fs::write(dir.path().join(DUMP), b"dumq").unwrap();
        let error = verify_backup(dir.path(), 6).unwrap_err().to_string();
        assert!(error.contains("checksum mismatch"), "{error}");
        std::fs::remove_file(dir.path().join(DUMP)).unwrap();
        assert!(verify_backup(dir.path(), 6).is_err());
    }
}
