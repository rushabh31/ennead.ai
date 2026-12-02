//! Global read-only data. Owner (migrator) connection only.
use crate::StorageError;
use domain::error::DomainError;
use domain::fixture::SessionFixture;
use domain::time::bar_time;
use serde_json::Value;
use sqlx::PgPool;
use std::path::{Path, PathBuf};

/// Rows newly inserted by this call.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReferenceReport {
    pub strategies: u64,
    pub evidence: u64,
    pub marks: u64,
}

fn invalid(msg: String) -> StorageError {
    StorageError::Domain(DomainError::Invalid(msg))
}

/// `<dir>/*/<file>`, sorted by path so loading is deterministic.
fn children(dir: &Path, file: &str) -> Result<Vec<PathBuf>, StorageError> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| invalid(format!("read {}: {e}", dir.display())))?
        .filter_map(|e| e.ok().map(|e| e.path().join(file)))
        .filter(|p| p.is_file())
        .collect();
    out.sort();
    if out.is_empty() {
        return Err(invalid(format!("no {file} under {}", dir.display())));
    }
    Ok(out)
}

fn read(path: &Path) -> Result<String, StorageError> {
    std::fs::read_to_string(path).map_err(|e| invalid(format!("read {}: {e}", path.display())))
}

/// Loads strategy manifests (digest verified) into `strategy_version` and each session's evidence
/// and bar closes into `evidence_item` and `mark`. Existing rows are left alone; evidence ids that
/// two sessions share keep the first (earnings-session) row.
pub async fn load(
    pool: &PgPool,
    fixtures_dir: &Path,
    strategies_dir: &Path,
) -> Result<ReferenceReport, StorageError> {
    let mut report = ReferenceReport::default();
    let mut tx = pool.begin().await?;
    report.strategies = insert_strategies(&mut tx, strategies_dir).await?;
    for path in children(fixtures_dir, "session.json")? {
        let fx = SessionFixture::from_json_str(&read(&path)?)?;
        for e in &fx.evidence {
            report.evidence += sqlx::query(
                "INSERT INTO desk.evidence_item (evidence_id, revision, session_id, document_id, publisher,
                   published_at, known_at, instrument_id, headline, fingerprint, syndicated_of, rights_tag, payload)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13) ON CONFLICT DO NOTHING",
            )
            .bind(&e.evidence_id)
            .bind(e.revision as i32)
            .bind(&fx.session_id)
            .bind(&e.document_id)
            .bind(&e.publisher)
            .bind(e.published_at)
            .bind(e.known_at)
            .bind(&e.instrument_id)
            .bind(&e.headline)
            .bind(&e.fingerprint)
            .bind(&e.syndicated_of)
            .bind(&e.rights_tag)
            .bind(if e.payload.is_null() { serde_json::json!({}) } else { e.payload.clone() })
            .execute(&mut *tx)
            .await?
            .rows_affected();
        }
        for bar in &fx.bars.rows {
            report.marks += sqlx::query(
                "INSERT INTO desk.mark (session_id, instrument_id, bar, at, price_usd)
                 VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING",
            )
            .bind(&fx.session_id)
            .bind(&fx.bars.instrument_id)
            .bind(bar.0 as i32)
            .bind(bar_time(fx.session_start, bar.0))
            .bind(bar.4)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        }
    }
    tx.commit().await?;
    Ok(report)
}

/// Real desk 3.2: the strategy part of [`load`] only (no fixture evidence or marks). Returns the
/// number of versions newly inserted.
pub async fn load_strategies(pool: &PgPool, strategies_dir: &Path) -> Result<u64, StorageError> {
    let mut tx = pool.begin().await?;
    let inserted = insert_strategies(&mut tx, strategies_dir).await?;
    tx.commit().await?;
    Ok(inserted)
}

async fn insert_strategies(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    strategies_dir: &Path,
) -> Result<u64, StorageError> {
    let mut inserted = 0;
    // Fixture versions (`strategies/*/`) and, when present, the market-only versions
    // (`strategies/market/*/`, BE-STRAT). Fixture runs never see market versions: every query
    // that selects or pins versions for a fixture run filters on `research::FIXTURE_VERSIONS`.
    let mut manifests = children(strategies_dir, "manifest.json")?;
    let market_dir = strategies_dir.join(strategy::MARKET_SUBDIR);
    if market_dir.is_dir() {
        manifests.extend(children(&market_dir, "manifest.json")?);
    }
    for path in manifests {
        let manifest: Value = serde_json::from_str(&read(&path)?)
            .map_err(|e| invalid(format!("{}: {e}", path.display())))?;
        let field = |k: &str| {
            manifest[k]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| invalid(format!("{}: missing {k}", path.display())))
        };
        let mut unsigned = manifest.clone();
        if let Some(o) = unsigned.as_object_mut() {
            o.remove("content_digest");
            o.remove("signature");
        }
        let digest = field("content_digest")?;
        if domain::digest::canonical_digest(&unsigned) != digest {
            return Err(invalid(format!(
                "{}: content_digest mismatch",
                path.display()
            )));
        }
        let version = manifest["version"]
            .as_i64()
            .ok_or_else(|| invalid("manifest version".into()))?;
        let uuid: uuid::Uuid = field("strategy_uuid")?
            .parse()
            .map_err(|e| invalid(format!("strategy_uuid: {e}")))?;
        inserted += sqlx::query(
            "INSERT INTO desk.strategy_version (strategy_version_id, strategy_uuid, name, version, semver,
               content_digest, manifest, status, horizon)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT DO NOTHING",
        )
        .bind(field("strategy_version_id")?)
        .bind(uuid)
        .bind(field("name")?)
        .bind(version as i32)
        .bind(field("semver")?)
        .bind(&digest)
        .bind(&manifest)
        .bind(field("status")?)
        .bind(field("horizon")?)
        .execute(&mut **tx)
        .await?
        .rows_affected();
    }
    Ok(inserted)
}
