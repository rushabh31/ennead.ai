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
    let running = compose.output(&["ps", "--services", "--status", "running"])?;
    if running.lines().any(|s| WRITERS.contains(&s.trim())) {
        bail!("the desk is running: restore needs a new stack (docker compose down -v)");
    }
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
    // Nothing leaves until an operator reconciles; every earlier writer is fenced.
    compose.psql(
        "BEGIN;
         UPDATE desk.account SET egress_enabled = false, writer_epoch = writer_epoch + 1;
         UPDATE desk.account_writer_lease SET lease_expires_at = clock_timestamp();
         COMMIT;",
    )?;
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
    println!("Next: deskctl reconcile --confirm");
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
