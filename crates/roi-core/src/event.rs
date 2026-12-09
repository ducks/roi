//! The normalized event model.
//!
//! Adapters translate whatever a platform returns into these events. An
//! event records something observed, with enough provenance to explain
//! where it came from. Adapters never compute scores.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::identity::Confidence;

/// A platform ROI can collect from. Not GitHub-specific by construction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourcePlatform {
    GitHub,
    GitLab,
    Codeberg,
    LocalGit,
    CratesIo,
    Npm,
    PyPI,
    RubyGems,
    GoProxy,
    MavenCentral,
    NuGet,
    DockerHub,
    Ghcr,
    Packagist,
    Hex,
    Nixpkgs,
    /// Self-reported AI usage and inference spending.
    SelfReported,
}

impl SourcePlatform {
    pub fn slug(&self) -> &'static str {
        match self {
            SourcePlatform::GitHub => "github",
            SourcePlatform::GitLab => "gitlab",
            SourcePlatform::Codeberg => "codeberg",
            SourcePlatform::LocalGit => "local-git",
            SourcePlatform::CratesIo => "crates.io",
            SourcePlatform::Npm => "npm",
            SourcePlatform::PyPI => "pypi",
            SourcePlatform::RubyGems => "rubygems",
            SourcePlatform::GoProxy => "go-proxy",
            SourcePlatform::MavenCentral => "maven-central",
            SourcePlatform::NuGet => "nuget",
            SourcePlatform::DockerHub => "docker-hub",
            SourcePlatform::Ghcr => "ghcr",
            SourcePlatform::Packagist => "packagist",
            SourcePlatform::Hex => "hex",
            SourcePlatform::Nixpkgs => "nixpkgs",
            SourcePlatform::SelfReported => "self-reported",
        }
    }

    /// Whether this platform distributes packages, as opposed to hosting
    /// source. Delivery metrics draw on the former.
    pub fn is_registry(&self) -> bool {
        matches!(
            self,
            SourcePlatform::CratesIo
                | SourcePlatform::Npm
                | SourcePlatform::PyPI
                | SourcePlatform::RubyGems
                | SourcePlatform::GoProxy
                | SourcePlatform::MavenCentral
                | SourcePlatform::NuGet
                | SourcePlatform::DockerHub
                | SourcePlatform::Ghcr
                | SourcePlatform::Packagist
                | SourcePlatform::Hex
                | SourcePlatform::Nixpkgs
        )
    }
}

/// What kind of thing happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    RepositoryCreated,
    RepositoryArchived,
    CommitAuthored,
    /// Commits attributed to the developer in one specific repository
    /// over a period.
    ///
    /// Deliberately distinct from [`EventKind::CommitAuthored`], which
    /// carries daily timing but no repository. The two describe the same
    /// commits from different angles, so summing both would double-count.
    /// This kind answers "which projects did they work on", and is what
    /// maintenance metrics are built from.
    RepositoryCommitsAttributed,
    PullRequestOpened,
    PullRequestMerged,
    PullRequestReviewed,
    IssueOpened,
    IssueClosed,
    IssueReopened,
    ReleasePublished,
    PackageFirstPublished,
    PackageVersionPublished,
    ContainerImagePublished,
    WorkflowCompleted,
    SecurityAdvisoryPublished,
    ProjectRevived,
}

impl EventKind {
    /// Whether this event is evidence of software being distributed, as
    /// opposed to source activity. The delivery dimension rests on this.
    pub fn is_distribution(&self) -> bool {
        matches!(
            self,
            EventKind::ReleasePublished
                | EventKind::PackageFirstPublished
                | EventKind::PackageVersionPublished
                | EventKind::ContainerImagePublished
        )
    }
}

/// Who performed the action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Actor {
    pub platform: SourcePlatform,
    pub login: String,
    /// Stable numeric or node id where the platform provides one. Logins
    /// get renamed; ids do not.
    pub platform_id: Option<String>,
    /// True when the actor is automation. This account's releases are
    /// published by `github-actions[bot]`, so the flag decides whether a
    /// release measures human effort or a configured pipeline.
    pub is_bot: bool,
}

impl Actor {
    /// Heuristic bot detection by login shape, used when a platform does
    /// not say. GitHub does say, via its `Bot` type, so this is a fallback.
    pub fn looks_like_bot(login: &str) -> bool {
        let l = login.to_ascii_lowercase();
        l.ends_with("[bot]")
            || l.ends_with("-bot")
            || l == "dependabot"
            || l == "renovate"
            || l == "github-actions"
    }
}

/// Where an observation came from, so any number can be traced back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Evidence {
    /// API endpoint or query that produced this.
    pub source_ref: String,
    /// Canonical web URL for a human to check.
    pub url: Option<String>,
    /// When ROI fetched it.
    pub collected_at: DateTime<Utc>,
}

/// Type-specific detail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EventPayload {
    Repository {
        name_with_owner: String,
        is_fork: bool,
    },
    Commit {
        repository: String,
        /// Count of commits this event aggregates. GitHub returns commit
        /// totals per repository and period rather than one event per
        /// commit, and fetching 8,545 individual commits to count them
        /// would be wasteful. An aggregate carries its own count.
        count: u32,
        /// Total commits in the repository over the period, by anyone.
        /// Kept beside `count` so owner activity is never conflated with
        /// repository activity.
        repository_total: Option<u32>,
    },
    PullRequest {
        repository: String,
        number: u64,
        /// True when the repository belongs to someone else.
        is_external: bool,
    },
    Issue {
        repository: String,
        number: u64,
    },
    Release {
        repository: String,
        tag: String,
        is_prerelease: bool,
    },
    PackageVersion {
        package: String,
        version: String,
        is_prerelease: bool,
        yanked: bool,
        /// The registry's own record of who published. crates.io provides
        /// this; npm does not.
        published_by: Option<String>,
    },
    /// A point-in-time reading of a cumulative counter, such as lifetime
    /// downloads. Stored as a dated snapshot because it describes the
    /// moment of collection, never a reporting period.
    CumulativeSnapshot {
        subject: String,
        metric: String,
        value: u64,
    },
}

/// A normalized observation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    /// Stable, content-derived id. Re-collecting the same observation
    /// produces the same id, which is what makes collection idempotent.
    pub id: String,
    pub schema_version: u32,
    pub kind: EventKind,
    /// When the thing happened, not when it was collected.
    pub occurred_at: DateTime<Utc>,
    pub platform: SourcePlatform,
    /// The platform's own identifier for the underlying object.
    pub source_id: String,
    pub actor: Option<Actor>,
    /// Logical project, once release association has grouped artifacts.
    pub project: Option<String>,
    pub payload: EventPayload,
    /// Confidence that this event belongs to the developer being analysed.
    pub attribution: Confidence,
    pub evidence: Vec<Evidence>,
}

impl Event {
    /// Derive the stable id from the fields that identify the observation.
    ///
    /// Deliberately excludes collection time and confidence, so that
    /// re-collecting an observation, or re-resolving its attribution,
    /// updates the existing row instead of inserting a duplicate.
    pub fn derive_id(
        platform: SourcePlatform,
        kind: EventKind,
        source_id: &str,
        occurred_at: DateTime<Utc>,
    ) -> String {
        let kind_slug = serde_json::to_string(&kind)
            .unwrap_or_default()
            .trim_matches('"')
            .to_string();
        format!(
            "{}:{}:{}:{}",
            platform.slug(),
            kind_slug,
            source_id,
            occurred_at.timestamp()
        )
    }

    /// Whether this event was produced by automation.
    pub fn is_automated(&self) -> bool {
        self.actor.as_ref().is_some_and(|a| a.is_bot)
    }

    /// How many underlying occurrences this event represents. One, except
    /// for aggregated commit events.
    pub fn weight(&self) -> u32 {
        match &self.payload {
            EventPayload::Commit { count, .. } => *count,
            _ => 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn ts() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 6, 1, 12, 0, 0).unwrap()
    }

    #[test]
    fn derive_id_is_stable_across_recollection() {
        let a = Event::derive_id(
            SourcePlatform::GitHub,
            EventKind::ReleasePublished,
            "r/1",
            ts(),
        );
        let b = Event::derive_id(
            SourcePlatform::GitHub,
            EventKind::ReleasePublished,
            "r/1",
            ts(),
        );
        assert_eq!(a, b);
    }

    #[test]
    fn derive_id_distinguishes_platform_and_kind() {
        let gh = Event::derive_id(
            SourcePlatform::GitHub,
            EventKind::ReleasePublished,
            "x",
            ts(),
        );
        let cr = Event::derive_id(
            SourcePlatform::CratesIo,
            EventKind::ReleasePublished,
            "x",
            ts(),
        );
        let other_kind = Event::derive_id(
            SourcePlatform::GitHub,
            EventKind::PackageVersionPublished,
            "x",
            ts(),
        );
        assert_ne!(gh, cr);
        assert_ne!(gh, other_kind);
    }

    #[test]
    fn bot_logins_are_recognised() {
        assert!(Actor::looks_like_bot("github-actions[bot]"));
        assert!(Actor::looks_like_bot("dependabot[bot]"));
        assert!(Actor::looks_like_bot("renovate"));
        assert!(!Actor::looks_like_bot("ducks"));
        // A human whose name merely contains "bot" is not automation.
        assert!(!Actor::looks_like_bot("botanist"));
    }

    #[test]
    fn aggregated_commit_event_weighs_its_count() {
        let e = Event {
            id: "x".into(),
            schema_version: 1,
            kind: EventKind::CommitAuthored,
            occurred_at: ts(),
            platform: SourcePlatform::GitHub,
            source_id: "ducks/replaybook".into(),
            actor: None,
            project: None,
            payload: EventPayload::Commit {
                repository: "ducks/replaybook".into(),
                count: 683,
                repository_total: Some(683),
            },
            attribution: Confidence::Verified,
            evidence: vec![],
        };
        assert_eq!(e.weight(), 683);
    }

    #[test]
    fn repository_scoped_commits_are_a_distinct_kind_from_dated_commits() {
        // They describe the same commits from different angles. Keeping
        // them separate is what stops a total from double-counting.
        assert_ne!(
            EventKind::CommitAuthored,
            EventKind::RepositoryCommitsAttributed
        );
        assert!(!EventKind::RepositoryCommitsAttributed.is_distribution());
    }

    #[test]
    fn distribution_kinds_are_separated_from_source_activity() {
        assert!(EventKind::PackageVersionPublished.is_distribution());
        assert!(EventKind::ReleasePublished.is_distribution());
        assert!(!EventKind::CommitAuthored.is_distribution());
        assert!(!EventKind::RepositoryCreated.is_distribution());
    }

    #[test]
    fn registries_are_distinguished_from_forges() {
        assert!(SourcePlatform::CratesIo.is_registry());
        assert!(!SourcePlatform::GitHub.is_registry());
    }
}
