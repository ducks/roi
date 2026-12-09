//! The common adapter interface.

use chrono::{DateTime, Utc};
use roi_core::{Coverage, Event, EventKind, Period, SourcePlatform};
use serde::{Deserialize, Serialize};

/// What an adapter needs in order to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthRequirement {
    /// Works without credentials.
    None,
    /// Works unauthenticated but with much lower rate limits.
    OptionalImprovesLimits,
    /// Cannot operate without a token.
    Required,
}

/// How far back a source's data reaches, which decides whether a baseline
/// period can be collected at all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HistoricalCoverage {
    /// Full history is retrievable.
    Complete,
    /// Only a trailing window is retained. The Events API retains about
    /// 90 days, which is why it cannot support year-over-year work.
    RollingWindow { days: u32 },
    /// Only the current aggregate is exposed, with no history. crates.io
    /// lifetime downloads are the example.
    CurrentStateOnly,
}

/// An adapter's self-description, surfaced in `roi sources list` and in the
/// report's source coverage section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceCapabilities {
    pub platform: SourcePlatform,
    pub auth: AuthRequirement,
    pub historical: HistoricalCoverage,
    pub event_kinds: Vec<EventKind>,
    /// Documented or observed request budget.
    pub rate_limit: String,
    pub pagination: String,
    /// Known reasons collection may be incomplete.
    pub completeness_notes: Vec<String>,
    /// Known reasons attribution may be wrong or impossible.
    pub attribution_notes: Vec<String>,
    /// How current the data is once collected.
    pub freshness: String,
}

/// The result of a collection attempt.
///
/// Carries coverage alongside events so a partial or failed attempt still
/// produces a usable result. A failure in one registry must not stop the
/// rest of a report, so this type has no error variant: the failure is
/// recorded in `coverage`.
#[derive(Debug, Clone)]
pub struct CollectionOutcome {
    pub platform: SourcePlatform,
    pub period: Period,
    pub events: Vec<Event>,
    pub coverage: Coverage,
    pub collected_at: DateTime<Utc>,
}

impl CollectionOutcome {
    pub fn new(platform: SourcePlatform, period: Period, events: Vec<Event>) -> Self {
        // An empty successful collection is an observed zero, not an
        // absence of data. This is the distinction the whole report rests
        // on, so it is applied at the point of construction.
        let coverage = if events.is_empty() {
            Coverage::ObservedZero
        } else {
            Coverage::Complete
        };
        Self {
            platform,
            period,
            events,
            coverage,
            collected_at: Utc::now(),
        }
    }

    /// A collection that failed. Events are empty and coverage says why,
    /// so no caller can read this as zero activity.
    pub fn failed(platform: SourcePlatform, period: Period, reason: impl Into<String>) -> Self {
        Self {
            platform,
            period,
            events: Vec::new(),
            coverage: Coverage::Unavailable {
                reason: reason.into(),
            },
            collected_at: Utc::now(),
        }
    }

    /// A collection that succeeded but is known to be truncated.
    pub fn partial(
        platform: SourcePlatform,
        period: Period,
        events: Vec<Event>,
        note: impl Into<String>,
    ) -> Self {
        Self {
            platform,
            period,
            events,
            coverage: Coverage::Partial { note: note.into() },
            collected_at: Utc::now(),
        }
    }

    pub fn with_coverage(mut self, coverage: Coverage) -> Self {
        self.coverage = coverage;
        self
    }
}

/// A source ROI can collect from.
pub trait SourceAdapter {
    /// What this adapter can and cannot do.
    fn capabilities(&self) -> SourceCapabilities;

    fn platform(&self) -> SourcePlatform {
        self.capabilities().platform
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_successful_collection_is_observed_zero() {
        let outcome =
            CollectionOutcome::new(SourcePlatform::Npm, Period::calendar_year(2026), vec![]);
        assert_eq!(outcome.coverage, Coverage::ObservedZero);
        assert!(outcome.coverage.is_comparable());
    }

    #[test]
    fn a_failed_collection_is_never_comparable_to_zero() {
        let outcome = CollectionOutcome::failed(
            SourcePlatform::PyPI,
            Period::calendar_year(2026),
            "503 Service Unavailable",
        );
        assert!(outcome.events.is_empty());
        assert!(!outcome.coverage.is_comparable());
        assert!(outcome.coverage.needs_caveat());
    }

    #[test]
    fn partial_collection_keeps_its_events_and_its_caveat() {
        let outcome = CollectionOutcome::partial(
            SourcePlatform::GitHub,
            Period::calendar_year(2026),
            vec![],
            "commitContributionsByRepository caps at 100 repositories",
        );
        assert!(outcome.coverage.is_comparable());
        assert!(outcome.coverage.needs_caveat());
        assert!(outcome.coverage.detail().unwrap().contains("100"));
    }
}
