//! Snapshot persistence ports (ADR-0006). Values belong to the application, not the wire.
mod model;
mod validate;
use crate::RunContext;
pub use model::*;
pub use validate::timestamp;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageError {
    AlreadyExists,
    InvalidStatus,
    NotFound,
    SnapshotNotFound,
    SnapshotNotComplete,
    NodeNotFound,
    Cancelled,
    Busy,
    Full,
    Corrupt(String),
    Migration(String),
    Invalid(String),
    Unavailable(String),
}
impl std::fmt::Display for StorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "snapshot storage: {self:?}")
    }
}
impl std::error::Error for StorageError {}

/// Every operation may fail explicitly, including list (never turn I/O failure into an empty list).
pub trait SnapshotStore: Send + Sync {
    fn save(&self, snapshot: &Snapshot, run: &RunContext<'_>) -> Result<(), StorageError>;
    fn get(&self, id: &str, run: &RunContext<'_>) -> Result<Snapshot, StorageError>;
    fn list(
        &self,
        repository: Option<&str>,
        limit: Option<usize>,
        run: &RunContext<'_>,
    ) -> Result<Vec<SnapshotInfo>, StorageError>;
    fn latest(&self, repository: &str, run: &RunContext<'_>) -> Result<SnapshotInfo, StorageError>;
    fn delete(&self, id: &str, run: &RunContext<'_>) -> Result<(), StorageError>;
}
pub trait GraphReader: Send + Sync {
    fn query(
        &self,
        id: &str,
        query: &GraphQuery,
        run: &RunContext<'_>,
    ) -> Result<GraphQueryResult, StorageError>;
}
pub fn check_cancel(run: &RunContext<'_>) -> Result<(), StorageError> {
    run.check().map_err(|_| StorageError::Cancelled)
}
