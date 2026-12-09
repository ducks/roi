//! The metric catalog.
//!
//! Each metric declares its own definition, caveats and provenance. The
//! report renders this text rather than restating it, so a number can
//! always answer "where did you come from" without a separate doc.

use serde::{Deserialize, Serialize};

use crate::comparison::Direction;
use crate::dimension::Dimension;

/// A metric's published definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetricDef {
    pub id: &'static str,
    pub title: &'static str,
    pub dimension: Dimension,
    pub direction: Direction,
    /// Precisely what is counted. Must be specific enough to reimplement.
    pub definition: &'static str,
    /// Which API produced it.
    pub provenance: &'static str,
    /// What the number cannot be read to mean.
    pub limitations: &'static str,
    /// Whether the metric is implemented. Declared-but-unimplemented
    /// metrics are visible as `Unsupported` rather than silently missing.
    pub implemented: bool,
}

/// All metrics known to ROI.
pub fn catalog() -> &'static [MetricDef] {
    METRICS
}

pub fn find(id: &str) -> Option<&'static MetricDef> {
    METRICS.iter().find(|m| m.id == id)
}

pub fn for_dimension(d: Dimension) -> impl Iterator<Item = &'static MetricDef> {
    METRICS.iter().filter(move |m| m.dimension == d)
}

static METRICS: &[MetricDef] = &[
    // ---- Development activity -------------------------------------------
    MetricDef {
        id: "commits_authored",
        title: "Commits authored",
        dimension: Dimension::DevelopmentActivity,
        direction: Direction::HigherIsMore,
        definition:
            "Commits GitHub attributes to the account within the period, counted on the \
             default branch of non-fork repositories.",
        provenance:
            "GraphQL user.contributionsCollection.totalCommitContributions, one query per period.",
        limitations:
            "Excludes commits authored under an email address not linked to the account, \
             commits to non-default branches, and commits in forks. Private contributions \
             are reported separately as a coverage figure and are not included. The Search \
             API reports a higher number for the same window because it counts all branches \
             and forks, but it is capped at 1,000 results and flags its own totals as \
             incomplete, so it is not used.",
        implemented: true,
    },
    MetricDef {
        id: "commits_authored_in_owned_repos",
        title: "Commits authored in own repositories",
        dimension: Dimension::DevelopmentActivity,
        direction: Direction::HigherIsMore,
        definition:
            "Commits authored by the developer on the default branch of repositories they \
             own, counted per repository with an author filter.",
        provenance:
            "GraphQL repository.defaultBranchRef.target.history with since, until and \
             author set to the developer's node id.",
        limitations:
            "Deliberately separate from total repository commits. A repository receiving \
             500 commits does not mean its owner authored 500 of them.",
        implemented: true,
    },
    MetricDef {
        id: "repository_commits_total",
        title: "Commits in own repositories by anyone",
        dimension: Dimension::DevelopmentActivity,
        direction: Direction::Neutral,
        definition:
            "All commits on the default branch of the developer's repositories during the \
             period, regardless of author.",
        provenance: "GraphQL repository history without an author filter.",
        limitations:
            "Includes other contributors and bots. Shown beside the author-filtered count \
             so the difference is visible rather than assumed.",
        implemented: true,
    },
    MetricDef {
        id: "active_days",
        title: "Active development days",
        dimension: Dimension::DevelopmentActivity,
        direction: Direction::HigherIsMore,
        definition: "Distinct UTC dates within the period carrying at least one commit contribution.",
        provenance: "GraphQL contributionsCollection.contributionCalendar daily buckets.",
        limitations:
            "Measures consistency, not volume or hours. A day with one commit and a day \
             with eighty both count once. Day boundaries are UTC, so work spanning midnight \
             in a local timezone may land on either date.",
        implemented: true,
    },
    MetricDef {
        id: "commits_per_active_day",
        title: "Commits per active day",
        dimension: Dimension::DevelopmentActivity,
        direction: Direction::Neutral,
        definition: "Commits authored divided by active development days.",
        provenance: "Derived from commits_authored and active_days.",
        limitations:
            "A rise can mean larger sessions or smaller commits. It says nothing about how \
             much was accomplished per day.",
        implemented: true,
    },
    MetricDef {
        id: "pull_requests_opened",
        title: "Pull requests opened",
        dimension: Dimension::DevelopmentActivity,
        direction: Direction::HigherIsMore,
        definition: "Pull requests the developer opened during the period.",
        provenance: "GraphQL contributionsCollection.totalPullRequestContributions.",
        limitations:
            "A developer working directly on main in their own repositories will show few \
             pull requests while shipping heavily. Workflow choice drives this number.",
        implemented: true,
    },
    MetricDef {
        id: "pull_requests_reviewed",
        title: "Pull requests reviewed",
        dimension: Dimension::DevelopmentActivity,
        direction: Direction::HigherIsMore,
        definition: "Pull request reviews the developer submitted during the period.",
        provenance: "GraphQL contributionsCollection.totalPullRequestReviewContributions.",
        limitations: "Counts review events, not review depth.",
        implemented: true,
    },
    MetricDef {
        id: "issues_opened",
        title: "Issues opened",
        dimension: Dimension::DevelopmentActivity,
        direction: Direction::Neutral,
        definition: "Issues the developer opened during the period.",
        provenance: "GraphQL contributionsCollection.totalIssueContributions.",
        limitations:
            "Issue volume reflects how someone tracks work. Using issues as a personal \
             task list produces a high count unrelated to collaboration.",
        implemented: true,
    },
    MetricDef {
        id: "repositories_created",
        title: "Repositories created",
        dimension: Dimension::DevelopmentActivity,
        direction: Direction::Neutral,
        definition: "Repositories created by the developer during the period.",
        provenance:
            "GraphQL repository createdAt, filtered to the period; cross-checked against \
             contributionsCollection.totalRepositoryContributions.",
        limitations:
            "Creating a repository is not completing a project. Pair with the share of new \
             repositories that reached distribution.",
        implemented: true,
    },
    MetricDef {
        id: "external_contributions",
        title: "Repositories contributed to but not owned",
        dimension: Dimension::DevelopmentActivity,
        direction: Direction::HigherIsMore,
        definition:
            "Distinct repositories outside the developer's own account receiving at least \
             one commit or merged pull request from them.",
        provenance: "GraphQL commitContributionsByRepository, filtered to other owners.",
        limitations:
            "The per-repository breakdown caps at 100 repositories, so for a highly active \
             account this is a lower bound and is reported as partial coverage.",
        implemented: true,
    },
    // ---- Delivery and distribution --------------------------------------
    MetricDef {
        id: "unique_logical_releases",
        title: "Unique logical releases",
        dimension: Dimension::DeliveryDistribution,
        direction: Direction::HigherIsMore,
        definition:
            "Distinct software releases after grouping publications of the same version of \
             the same project across channels. One version published to GitHub Releases, \
             crates.io and a container registry counts once.",
        provenance:
            "Release and package-version events grouped by resolved project and normalized \
             version string.",
        limitations:
            "Grouping depends on version strings aligning across channels. Independent \
             packages in a monorepo keep separate release lifecycles and are not merged.",
        implemented: true,
    },
    MetricDef {
        id: "distribution_events",
        title: "Distribution events",
        dimension: Dimension::DeliveryDistribution,
        direction: Direction::Neutral,
        definition:
            "Total publication events across all channels, before grouping into logical \
             releases.",
        provenance: "Count of distribution-kind events in the period.",
        limitations:
            "Kept alongside unique logical releases so neither is mistaken for the other. \
             Publishing one version to three channels is three events and one release.",
        implemented: true,
    },
    MetricDef {
        id: "package_versions_published",
        title: "Package versions published",
        dimension: Dimension::DeliveryDistribution,
        direction: Direction::HigherIsMore,
        definition: "Versions published to a package registry during the period.",
        provenance:
            "crates.io per-crate version list with created_at and published_by; npm \
             packument time map; PyPI release file upload timestamps.",
        limitations:
            "crates.io records which account published each version. npm and PyPI expose \
             publication dates without a publisher, so attribution there rests on package \
             ownership instead.",
        implemented: true,
    },
    MetricDef {
        id: "packages_first_published",
        title: "Packages first published",
        dimension: Dimension::DeliveryDistribution,
        direction: Direction::HigherIsMore,
        definition:
            "Packages whose earliest known version was published during the period, meaning \
             the project entered distribution for the first time.",
        provenance: "Earliest version timestamp per package across registry adapters.",
        limitations:
            "Depends on the registry exposing full version history. A package yanked down \
             to nothing or republished under a new name will mislead this count.",
        implemented: true,
    },
    MetricDef {
        id: "github_releases",
        title: "GitHub releases published",
        dimension: Dimension::DeliveryDistribution,
        direction: Direction::Neutral,
        definition: "GitHub release objects published in the developer's repositories.",
        provenance: "GraphQL repository.releases with tagName, publishedAt, isPrerelease, author.",
        limitations:
            "In this project's reference account, most releases are authored by \
             github-actions[bot]. Automated releases measure a configured pipeline, not \
             per-release human effort. Bot-authored releases are flagged and can be excluded.",
        implemented: true,
    },
    MetricDef {
        id: "projects_reaching_first_release",
        title: "New projects reaching a first release",
        dimension: Dimension::DeliveryDistribution,
        direction: Direction::HigherIsMore,
        definition:
            "Repositories created during the period that also produced at least one release \
             or package publication.",
        provenance: "Repository creation events joined to distribution events by project.",
        limitations:
            "A project can be finished and useful without ever being packaged. This measures \
             distribution, not completion.",
        implemented: true,
    },
    MetricDef {
        id: "new_project_distribution_rate",
        title: "Share of new projects reaching distribution",
        dimension: Dimension::DeliveryDistribution,
        direction: Direction::Neutral,
        definition:
            "Projects reaching a first release divided by repositories created in the period.",
        provenance: "Derived from projects_reaching_first_release and repositories_created.",
        limitations:
            "A falling rate alongside rising creation may mean more experiments, not worse \
             execution.",
        implemented: true,
    },
    MetricDef {
        id: "distribution_channels_used",
        title: "Distribution channels used",
        dimension: Dimension::DeliveryDistribution,
        direction: Direction::Neutral,
        definition: "Distinct registries and release channels receiving a publication in the period.",
        provenance: "Distinct platforms across distribution events.",
        limitations:
            "Counts how many channels received something, not how much reach they provided. \
             Adding a channel can be a one-line pipeline change rather than new engineering.",
        implemented: true,
    },
    MetricDef {
        id: "median_days_to_first_release",
        title: "Median days from repository creation to first release",
        dimension: Dimension::EngineeringEfficiency,
        direction: Direction::Neutral,
        definition:
            "Median interval between repository creation and its first release, for projects \
             first released during the period.",
        provenance: "Repository createdAt joined to earliest distribution event.",
        limitations:
            "Only covers projects that did reach a release, so it ignores everything still \
             unreleased. A proxy for cadence, not a measure of effort.",
        implemented: true,
    },
    // ---- Engineering breadth --------------------------------------------
    MetricDef {
        id: "languages_used",
        title: "Programming languages used",
        dimension: Dimension::EngineeringBreadth,
        direction: Direction::Neutral,
        definition:
            "Languages above a byte-share threshold in repositories the developer committed \
             to during the period.",
        provenance: "GraphQL repository.languages byte counts, as of collection time.",
        limitations:
            "GitHub reports current language bytes, not historical usage. A repository \
             rewritten from Python to Rust reports both today regardless of which year the \
             Rust appeared. Treated as weak evidence and labelled as current-state data.",
        implemented: true,
    },
    MetricDef {
        id: "ecosystems_entered",
        title: "Package ecosystems entered",
        dimension: Dimension::EngineeringBreadth,
        direction: Direction::HigherIsMore,
        definition:
            "Registries receiving a first-ever publication from this developer during the \
             period.",
        provenance: "Earliest publication per registry across all collected history.",
        limitations:
            "Stronger evidence of breadth than language bytes, because publishing to a \
             registry is a deliberate act with a dated record.",
        implemented: true,
    },
    // ---- Maintenance and sustainability ---------------------------------
    MetricDef {
        id: "older_projects_maintained",
        title: "Pre-existing projects receiving meaningful updates",
        dimension: Dimension::MaintenanceSustainability,
        direction: Direction::HigherIsMore,
        definition:
            "Repositories created before the period that received at least three \
             non-bot commits from the developer during it.",
        provenance: "Author-filtered per-repository history, excluding bot actors.",
        limitations:
            "The three-commit threshold is a documented choice to stop a single dependency \
             bump counting as active maintenance. A completed project receiving no commits \
             is not necessarily abandoned.",
        implemented: true,
    },
    MetricDef {
        id: "new_to_maintained_ratio",
        title: "New projects per maintained project",
        dimension: Dimension::MaintenanceSustainability,
        direction: Direction::Neutral,
        definition:
            "Repositories created in the period divided by pre-existing repositories \
             receiving meaningful updates.",
        provenance: "Derived from repositories_created and older_projects_maintained.",
        limitations:
            "A rising ratio means creation is outpacing upkeep. Whether that is a problem \
             depends on intent, which this data cannot see.",
        implemented: true,
    },
    MetricDef {
        id: "projects_archived",
        title: "Projects archived",
        dimension: Dimension::MaintenanceSustainability,
        direction: Direction::Neutral,
        definition: "Repositories archived during the period.",
        provenance: "GraphQL repository isArchived with archive timestamp where available.",
        limitations:
            "Archiving is a deliberate, honest act of closing something out. It is neither \
             a success nor a failure signal.",
        implemented: true,
    },
    MetricDef {
        id: "median_issue_resolution_days",
        title: "Median issue resolution time",
        dimension: Dimension::MaintenanceSustainability,
        direction: Direction::HigherIsWorse,
        definition:
            "Median days between issue creation and closure, for issues closed in the period.",
        provenance: "GraphQL issue createdAt and closedAt in the developer's repositories.",
        limitations:
            "Covers only closed issues, so a backlog of old open issues is invisible here. \
             Self-filed issues closed immediately pull the median down.",
        implemented: true,
    },
    MetricDef {
        id: "backlog_growth",
        title: "Open issue backlog change",
        dimension: Dimension::MaintenanceSustainability,
        direction: Direction::HigherIsWorse,
        definition: "Issues opened minus issues closed during the period.",
        provenance: "Issue events in the developer's repositories.",
        limitations: "A growing backlog can indicate more users as readily as neglect.",
        implemented: true,
    },
    // ---- Quality and reliability ----------------------------------------
    MetricDef {
        id: "issues_reopened",
        title: "Issues reopened",
        dimension: Dimension::QualityReliability,
        direction: Direction::HigherIsWorse,
        definition: "Issues reopened after being closed during the period.",
        provenance: "GraphQL issue timeline ReopenedEvent.",
        limitations: "A contextual signal. Reopening can reflect good follow-through.",
        implemented: false,
    },
    MetricDef {
        id: "yanked_releases",
        title: "Yanked or withdrawn releases",
        dimension: Dimension::QualityReliability,
        direction: Direction::HigherIsWorse,
        definition: "Package versions published in the period that are currently yanked.",
        provenance: "crates.io version yanked flag; npm and PyPI deprecation metadata.",
        limitations:
            "Reflects yank status at collection time, not at publication. Yanking promptly \
             is responsible maintenance, so a rise is not simply bad.",
        implemented: true,
    },
    MetricDef {
        id: "ci_success_rate",
        title: "CI success rate",
        dimension: Dimension::QualityReliability,
        direction: Direction::Neutral,
        definition: "Share of workflow runs concluding successfully during the period.",
        provenance: "REST actions/runs per repository.",
        limitations:
            "Workflow run history is retained for a limited window, so older periods have \
             no data. Missing CI history must never be read as a passing CI run; it is \
             reported as unavailable.",
        implemented: false,
    },
    // ---- Adoption and external impact -----------------------------------
    MetricDef {
        id: "package_downloads_snapshot",
        title: "Package downloads (lifetime, at collection time)",
        dimension: Dimension::AdoptionImpact,
        direction: Direction::Neutral,
        definition:
            "Lifetime download totals for the developer's packages, recorded as a dated \
             snapshot.",
        provenance: "crates.io per-version downloads; npm downloads endpoint.",
        limitations:
            "crates.io exposes lifetime totals only, with no historical per-period series. \
             This figure describes the moment it was collected and cannot be attributed to \
             a reporting period. Comparing it across periods is unsupported until ROI has \
             accumulated its own snapshot history.",
        implemented: true,
    },
    MetricDef {
        id: "stars_gained",
        title: "Stars gained during the period",
        dimension: Dimension::AdoptionImpact,
        direction: Direction::Neutral,
        definition: "Stars added to the developer's repositories within the period.",
        provenance: "GraphQL stargazers with starredAt timestamps.",
        limitations:
            "Dated star events make this a genuine period metric, unlike current star \
             totals. Stars measure visibility, not use. A valuable internal tool may have none.",
        implemented: false,
    },
    MetricDef {
        id: "external_contributors",
        title: "External contributors received",
        dimension: Dimension::AdoptionImpact,
        direction: Direction::HigherIsMore,
        definition:
            "Distinct non-bot accounts other than the developer contributing to their \
             repositories during the period.",
        provenance: "Per-repository commit history grouped by author.",
        limitations: "Measures inbound collaboration, which depends on visibility.",
        implemented: false,
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn metric_ids_are_unique() {
        let ids: HashSet<_> = METRICS.iter().map(|m| m.id).collect();
        assert_eq!(ids.len(), METRICS.len(), "duplicate metric id in catalog");
    }

    #[test]
    fn every_metric_documents_definition_provenance_and_limits() {
        for m in METRICS {
            assert!(m.definition.len() > 30, "{} lacks a definition", m.id);
            assert!(m.provenance.len() > 10, "{} lacks provenance", m.id);
            assert!(m.limitations.len() > 30, "{} lacks limitations", m.id);
        }
    }

    #[test]
    fn find_locates_a_metric_by_id() {
        assert!(find("commits_authored").is_some());
        assert!(find("no_such_metric").is_none());
    }

    #[test]
    fn delivery_dimension_has_metrics() {
        let n = for_dimension(Dimension::DeliveryDistribution).count();
        assert!(n >= 5, "delivery is central to the MVP, found {n}");
    }

    #[test]
    fn unimplemented_metrics_are_declared_not_hidden() {
        // Declaring a metric as not-yet-implemented is how the report shows
        // it as unsupported instead of silently omitting it.
        assert!(METRICS.iter().any(|m| !m.implemented));
    }

    #[test]
    fn metrics_where_more_is_worse_are_marked() {
        let worse: Vec<_> = METRICS
            .iter()
            .filter(|m| m.direction == Direction::HigherIsWorse)
            .map(|m| m.id)
            .collect();
        assert!(worse.contains(&"backlog_growth"));
        assert!(worse.contains(&"yanked_releases"));
    }

    #[test]
    fn download_metric_declares_itself_non_historical() {
        let m = find("package_downloads_snapshot").unwrap();
        assert!(m.limitations.contains("lifetime"));
    }
}
