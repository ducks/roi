//! Collection orchestration.
//!
//! Drives adapters, resolves identities, writes events and records
//! coverage. Shared by the CLI and the web app so a web report is
//! reproducible from the command line.
//!
//! Partial failure is the normal case, not an exception. Each source is
//! collected independently and a failure records `Unavailable` coverage
//! rather than aborting the run.

use chrono::Utc;
use roi_core::{Coverage, Period, SourcePlatform};
use serde::{Deserialize, Serialize};

/// The stages a collection run moves through, reported to the user as real
/// progress rather than a fabricated percentage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    DiscoveringRepositories,
    CollectingGitHubActivity,
    DiscoveringPackages,
    ResolvingPackageIdentities,
    CollectingReleaseHistory,
    CalculatingMetrics,
    GeneratingReport,
}

impl Stage {
    pub const ALL: [Stage; 7] = [
        Stage::DiscoveringRepositories,
        Stage::CollectingGitHubActivity,
        Stage::DiscoveringPackages,
        Stage::ResolvingPackageIdentities,
        Stage::CollectingReleaseHistory,
        Stage::CalculatingMetrics,
        Stage::GeneratingReport,
    ];

    pub fn title(&self) -> &'static str {
        match self {
            Stage::DiscoveringRepositories => "Discovering repositories",
            Stage::CollectingGitHubActivity => "Collecting GitHub activity",
            Stage::DiscoveringPackages => "Discovering published packages",
            Stage::ResolvingPackageIdentities => "Resolving package identities",
            Stage::CollectingReleaseHistory => "Collecting release history",
            Stage::CalculatingMetrics => "Calculating metrics",
            Stage::GeneratingReport => "Generating report",
        }
    }

    pub fn slug(&self) -> &'static str {
        match self {
            Stage::DiscoveringRepositories => "discovering-repositories",
            Stage::CollectingGitHubActivity => "collecting-github-activity",
            Stage::DiscoveringPackages => "discovering-packages",
            Stage::ResolvingPackageIdentities => "resolving-package-identities",
            Stage::CollectingReleaseHistory => "collecting-release-history",
            Stage::CalculatingMetrics => "calculating-metrics",
            Stage::GeneratingReport => "generating-report",
        }
    }
}

/// How one stage ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum StageState {
    Pending,
    Running,
    Done {
        detail: String,
    },
    /// The stage failed but the run continued.
    Failed {
        reason: String,
    },
    Skipped {
        reason: String,
    },
}

/// Progress across a collection run.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Progress {
    pub stages: Vec<(String, StageState)>,
}

impl Progress {
    pub fn new() -> Self {
        Self {
            stages: Stage::ALL
                .iter()
                .map(|s| (s.title().to_string(), StageState::Pending))
                .collect(),
        }
    }

    pub fn set(&mut self, stage: Stage, state: StageState) {
        if let Some(entry) = self.stages.iter_mut().find(|(t, _)| t == stage.title()) {
            entry.1 = state;
        }
    }

    pub fn state_of(&self, stage: Stage) -> Option<&StageState> {
        self.stages
            .iter()
            .find(|(t, _)| t == stage.title())
            .map(|(_, s)| s)
    }

    /// Stages that failed, so the report can disclose them.
    pub fn failures(&self) -> Vec<(&str, &str)> {
        self.stages
            .iter()
            .filter_map(|(title, state)| match state {
                StageState::Failed { reason } => Some((title.as_str(), reason.as_str())),
                _ => None,
            })
            .collect()
    }

    /// Whether every stage reached a terminal state.
    pub fn is_finished(&self) -> bool {
        self.stages
            .iter()
            .all(|(_, s)| !matches!(s, StageState::Pending | StageState::Running))
    }
}

/// What one source contributed to a run.
#[derive(Debug, Clone)]
pub struct SourceResult {
    pub platform: SourcePlatform,
    pub period: Period,
    pub events_written: usize,
    pub coverage: Coverage,
}

impl SourceResult {
    /// Record this result's coverage so the report can distinguish an
    /// observed zero from a failed fetch.
    pub fn persist_coverage(
        &self,
        store: &roi_storage::Store,
        developer_id: &str,
    ) -> roi_storage::Result<()> {
        store.put_coverage(developer_id, self.platform, self.period, &self.coverage)
    }
}

/// Summary of a completed run.
#[derive(Debug, Clone)]
pub struct CollectionSummary {
    pub developer_id: String,
    pub periods: Vec<Period>,
    pub sources: Vec<SourceResult>,
    pub progress: Progress,
    pub started_at: chrono::DateTime<Utc>,
    pub finished_at: chrono::DateTime<Utc>,
}

impl CollectionSummary {
    pub fn total_events(&self) -> usize {
        self.sources.iter().map(|s| s.events_written).sum()
    }

    /// Sources that failed, for disclosure in the report.
    pub fn failed_sources(&self) -> Vec<&SourceResult> {
        self.sources
            .iter()
            .filter(|s| !s.coverage.is_comparable())
            .collect()
    }

    /// Whether anything at all was collected.
    pub fn is_empty(&self) -> bool {
        self.total_events() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_starts_pending_for_every_stage() {
        let p = Progress::new();
        assert_eq!(p.stages.len(), Stage::ALL.len());
        assert!(p.stages.iter().all(|(_, s)| *s == StageState::Pending));
        assert!(!p.is_finished());
    }

    #[test]
    fn stage_slugs_and_titles_are_unique() {
        use std::collections::HashSet;
        let slugs: HashSet<_> = Stage::ALL.iter().map(|s| s.slug()).collect();
        let titles: HashSet<_> = Stage::ALL.iter().map(|s| s.title()).collect();
        assert_eq!(slugs.len(), Stage::ALL.len());
        assert_eq!(titles.len(), Stage::ALL.len());
    }

    #[test]
    fn a_failed_stage_is_recorded_without_stopping_the_run() {
        let mut p = Progress::new();
        p.set(
            Stage::DiscoveringPackages,
            StageState::Failed {
                reason: "pypi returned 503".into(),
            },
        );
        p.set(
            Stage::CalculatingMetrics,
            StageState::Done {
                detail: "7 dimensions".into(),
            },
        );

        let failures = p.failures();
        assert_eq!(failures.len(), 1);
        assert!(failures[0].1.contains("503"));
        // The later stage still completed.
        assert!(matches!(
            p.state_of(Stage::CalculatingMetrics),
            Some(StageState::Done { .. })
        ));
    }

    #[test]
    fn progress_is_finished_only_when_no_stage_is_pending_or_running() {
        let mut p = Progress::new();
        for s in Stage::ALL {
            p.set(
                s,
                StageState::Done {
                    detail: String::new(),
                },
            );
        }
        assert!(p.is_finished());

        p.set(Stage::GeneratingReport, StageState::Running);
        assert!(!p.is_finished());
    }

    #[test]
    fn a_summary_separates_failed_sources_from_successful_ones() {
        let period = Period::calendar_year(2026);
        let summary = CollectionSummary {
            developer_id: "github:ducks".into(),
            periods: vec![period],
            sources: vec![
                SourceResult {
                    platform: SourcePlatform::GitHub,
                    period,
                    events_written: 100,
                    coverage: Coverage::Complete,
                },
                SourceResult {
                    platform: SourcePlatform::Npm,
                    period,
                    events_written: 0,
                    coverage: Coverage::ObservedZero,
                },
                SourceResult {
                    platform: SourcePlatform::PyPI,
                    period,
                    events_written: 0,
                    coverage: Coverage::Unavailable {
                        reason: "503".into(),
                    },
                },
            ],
            progress: Progress::new(),
            started_at: Utc::now(),
            finished_at: Utc::now(),
        };

        assert_eq!(summary.total_events(), 100);
        // An observed zero is not a failure; an unavailable source is.
        let failed = summary.failed_sources();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].platform, SourcePlatform::PyPI);
        assert!(!summary.is_empty());
    }
}
