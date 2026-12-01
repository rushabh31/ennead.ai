//! Owner: task A.
#[derive(Debug, thiserror::Error)]
pub enum MarketError {
    #[error("fixture io: {0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Domain(#[from] domain::error::DomainError),
    #[error("invalid market data: {0}")]
    Invalid(String),
}
