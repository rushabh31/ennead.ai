//! Owner: task A.
use crate::MarketError;
use domain::enums::FixtureId;
use domain::fixture::SessionFixture;
use std::path::Path;

/// Reads `dir/session.json`.
pub fn load_session(dir: &Path) -> Result<SessionFixture, MarketError> {
    let text = std::fs::read_to_string(dir.join("session.json"))?;
    Ok(SessionFixture::from_json_str(&text)?)
}

/// Reads `fixtures_dir/<id>/session.json`.
pub fn load_by_id(fixtures_dir: &Path, id: FixtureId) -> Result<SessionFixture, MarketError> {
    load_session(&fixtures_dir.join(id.as_str()))
}
