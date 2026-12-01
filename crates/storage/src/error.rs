use domain::error::{ApiError, DomainError, ErrorCode, RetryClass};

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("database error: {0}")]
    Sqlx(sqlx::Error),
    /// SQLSTATE 40001 / 40P01
    #[error("retryable transaction failure: {0}")]
    Retryable(String),
    #[error("{0} not found")]
    NotFound(&'static str),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("fenced: stale writer epoch")]
    Fenced,
    #[error(transparent)]
    Api(#[from] ApiError),
    #[error(transparent)]
    Domain(#[from] DomainError),
}

impl From<sqlx::Error> for StorageError {
    fn from(e: sqlx::Error) -> Self {
        let retryable = e
            .as_database_error()
            .and_then(|d| d.code())
            .is_some_and(|c| c == "40001" || c == "40P01");
        if retryable {
            StorageError::Retryable(e.to_string())
        } else {
            StorageError::Sqlx(e)
        }
    }
}

impl From<StorageError> for ApiError {
    fn from(e: StorageError) -> Self {
        match e {
            StorageError::NotFound(what) => {
                ApiError::new(ErrorCode::NotFound, format!("{what} not found"))
            }
            StorageError::Conflict(msg) => ApiError::new(ErrorCode::Conflict, msg),
            StorageError::Fenced => ApiError::new(ErrorCode::Fenced, "stale writer epoch"),
            StorageError::Api(e) => e,
            other => {
                // Database details stay in the log, never in a response.
                tracing::error!(error = %other, "internal storage error");
                let retry_class = match other {
                    StorageError::Retryable(_) => RetryClass::Safe,
                    _ => RetryClass::None,
                };
                ApiError {
                    retry_class,
                    ..ApiError::new(ErrorCode::Internal, "Internal error.")
                }
            }
        }
    }
}
