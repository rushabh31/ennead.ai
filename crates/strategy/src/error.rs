//! Owner: task A.
#[derive(Debug, thiserror::Error)]
pub enum StrategyError {
    #[error("manifest io: {0}")]
    Io(#[from] std::io::Error),
    #[error("manifest json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("content digest mismatch for {0}")]
    Digest(String),
    #[error("no eligible candidate")]
    NoEligible,
    #[error(transparent)]
    Risk(#[from] risk::RiskError),
    #[error("invalid strategy input: {0}")]
    Invalid(String),
}
