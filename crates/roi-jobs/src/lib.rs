//! Durable collection queue and API budget tracking.
//!
//! Two problems this crate exists to solve on a single modest server:
//!
//! * A worker that dies mid-collection must not strand its job. Jobs are
//!   claimed with a time-bounded lease rather than a boolean flag, so an
//!   expired lease makes the job claimable again.
//! * Several workers must not independently exhaust one provider quota.
//!   Budgets are tracked centrally and reservations are atomic.

pub mod budget;
pub mod queue;

pub use budget::{BudgetDecision, BudgetTracker};
pub use queue::{Job, JobKind, JobState, Queue, StageUpdate};

#[derive(Debug, thiserror::Error)]
pub enum JobError {
    #[error("storage error: {0}")]
    Storage(#[from] roi_storage::StorageError),
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("account is excluded from analysis")]
    Excluded,
}

pub type Result<T> = std::result::Result<T, JobError>;
