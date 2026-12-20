use atoll_types::{ApiError, ErrorCode};

use crate::BlobError;

/// Result of a storage operation.
pub type Result<T> = std::result::Result<T, Error>;

/// Storage failures. Convert to [`ApiError`] before crossing a public boundary.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// Compare-and-set failed, including insert-if-absent conflicts.
    #[error("record version conflict (expected {expected}, found {actual})")]
    Conflict {
        /// Revision supplied by the caller, or zero for absence.
        expected: u64,
        /// Revision found in the transaction, or zero for absence.
        actual: u64,
    },
    /// A name is empty or reserved, or a schema version is zero.
    #[error("invalid table declaration")]
    InvalidTable,
    /// The installed schema is incompatible with the caller's declaration.
    #[error("table schema mismatch (expected {expected}, found {actual})")]
    SchemaMismatch {
        /// Schema declared by the application.
        expected: u32,
        /// Schema installed on disk.
        actual: u32,
    },
    /// An upgrade chain has a missing or ambiguous step.
    #[error("expected exactly one migration from schema {0}")]
    InvalidMigration(u32),
    /// Incrementing a revision or event sequence would wrap.
    #[error("storage sequence exhausted")]
    Exhausted,
    /// An application check rejected the transaction.
    #[error("transaction rejected")]
    Rejected(#[from] ApiError),
    /// A database operation failed.
    #[error("database operation failed")]
    Database(#[source] Box<dyn std::error::Error + Send + Sync>),
    /// A key, record or event could not be encoded or decoded.
    #[error("storage JSON conversion failed")]
    Json(#[from] serde_json::Error),
    /// Data directory setup failed.
    #[error("data directory unavailable")]
    Io(#[from] std::io::Error),
    /// An immutable object operation failed.
    #[error("blob operation failed")]
    Blob(#[from] BlobError),
    /// Tokio could not complete a blocking outbox read.
    #[error("outbox worker stopped")]
    Worker(#[from] tokio::task::JoinError),
}

impl From<Error> for ApiError {
    fn from(error: Error) -> Self {
        match error {
            Error::Rejected(error) => error,
            Error::Conflict { .. } => ApiError::new(ErrorCode::Conflict, "record version conflict"),
            Error::Blob(BlobError::TooLarge { .. } | BlobError::InvalidId) => ApiError::new(
                ErrorCode::InvalidInput,
                "invalid blob ID or oversized object",
            ),
            _ => ApiError::new(ErrorCode::Internal, "storage operation failed"),
        }
    }
}

macro_rules! database_errors {
    ($($kind:ty),+ $(,)?) => {$(
        impl From<$kind> for Error {
            fn from(error: $kind) -> Self {
                Self::Database(Box::new(error))
            }
        }
    )+};
}

database_errors!(
    redb::DatabaseError,
    redb::TransactionError,
    redb::TableError,
    redb::StorageError,
    redb::CommitError,
    redb::CursorError,
);
