//! Aggregate research across analyzed accounts.
//!
//! The dataset is a first-class product, not a by-product of individual
//! reports. Both use the same observations and the same metric
//! definitions, so there is one analytics system rather than two.
//!
//! Three statistical commitments shape this crate:
//!
//! * **Medians over means.** A developer going from one release to a
//!   hundred produces a 100x multiplier that would dominate any average.
//! * **Zero-baseline accounts are a separate population.** They have no
//!   multiplier at all, so they are counted and reported separately
//!   rather than dropped or assigned an arbitrary value.
//! * **Eligibility is per metric.** An account can have enough commit
//!   history to compare while having no package attribution at all.

pub mod aggregate;
pub mod dataset;
pub mod eligibility;
pub mod snapshot;

pub use aggregate::{Distribution, MetricAggregate, ThresholdShare, aggregate_metric};
pub use dataset::{PopulationCounts, Provenance, population_counts, upsert_account};
pub use eligibility::{Eligibility, IneligibilityReason, evaluate};
pub use snapshot::{ResearchSnapshot, SnapshotBuilder};

#[derive(Debug, thiserror::Error)]
pub enum ResearchError {
    #[error("storage error: {0}")]
    Storage(#[from] roi_storage::StorageError),
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, ResearchError>;

/// Minimum population before an aggregate statistic is published.
///
/// Below this, a "median" describes a handful of people rather than a
/// population, and a cohort breakdown could identify individuals.
pub const MIN_POPULATION: usize = 5;

/// Minimum cohort size before a cohort-filtered statistic is published.
///
/// Higher than `MIN_POPULATION` because a cohort combines a metric with
/// self-reported context, which is far more identifying.
pub const MIN_COHORT: usize = 10;
