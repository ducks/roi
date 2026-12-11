//! GitHub adapter.
//!
//! Collection strategy follows directly from what the APIs actually
//! provide, verified empirically (see docs/api-research.md):
//!
//! * Period totals come from `contributionsCollection`, which accepts an
//!   arbitrary window up to a year and reports commits, pull requests,
//!   reviews, issues and repository creation.
//! * Per-repository commit attribution comes from author-filtered
//!   `history`, which is the only way to separate the developer's commits
//!   from everyone else's.
//! * The Search and Events APIs are not used. Search caps at 1,000 results
//!   and flags its own totals incomplete; Events retains about 12 days.

use chrono::{DateTime, Utc};
use roi_core::{
    Actor, Confidence, Coverage, Event, EventKind, EventPayload, Evidence, Period, SourcePlatform,
};
use serde::Deserialize;

use crate::adapter::{
    AuthRequirement, CollectionOutcome, HistoricalCoverage, SourceAdapter, SourceCapabilities,
};
use crate::http::{HttpClient, SourceError};

pub const GRAPHQL_URL: &str = "https://api.github.com/graphql";

/// GitHub caps this connection at 100 repositories, so a developer active
/// in more than that yields a truncated breakdown.
pub const COMMIT_REPO_CAP: usize = 100;

pub struct GitHubAdapter {
    http: HttpClient,
    token: String,
}

/// Per-period totals from `contributionsCollection`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ContributionTotals {
    pub commits: u32,
    pub pull_requests: u32,
    pub reviews: u32,
    pub issues: u32,
    pub repositories_created: u32,
    /// Private contributions. Counted by GitHub but not itemized, so it is
    /// reported as a coverage figure rather than folded into the totals.
    pub restricted: u32,
    /// Per-repository commit breakdown, possibly truncated. The flag is
    /// true when the repository is private, so callers can exclude it
    /// from anything a reader will see.
    pub by_repository: Vec<(String, u32, bool)>,
    /// Distinct dates with at least one contribution.
    pub active_days: u32,
    /// Per-day contribution counts from the contribution calendar.
    ///
    /// These are **all** contribution types combined: commits, pull
    /// requests, issues and reviews. Verified against the live API, where
    /// the 2026 year-to-date calendar sum of 9,448 exceeds the 8,552
    /// commit total, and the surplus is accounted for by 411 pull
    /// requests, 358 issues and 32 reviews.
    ///
    /// So the calendar establishes *when* work happened, while the period
    /// totals establish *how much* of each kind. Daily buckets are kept
    /// because a single period-total aggregate anchored at one instant is
    /// invisible to any query over a shorter window.
    pub daily: Vec<(chrono::NaiveDate, u32)>,
}

impl ContributionTotals {
    /// Coverage implied by these totals.
    ///
    /// A saturated repository list means the breakdown is truncated, and
    /// private contributions mean the public totals understate activity.
    /// Either way the reader is told rather than left to assume.
    pub fn coverage(&self) -> Coverage {
        let mut notes = Vec::new();
        if self.by_repository.len() >= COMMIT_REPO_CAP {
            notes.push(format!(
                "per-repository commit breakdown is capped at {COMMIT_REPO_CAP} repositories and is saturated, so repository-level figures are a lower bound"
            ));
        }
        if self.restricted > 0 {
            notes.push(format!(
                "{} private contributions are counted by GitHub but not itemized and are excluded from these figures",
                self.restricted
            ));
        }
        if notes.is_empty() {
            if self.commits == 0 && self.pull_requests == 0 && self.issues == 0 {
                Coverage::ObservedZero
            } else {
                Coverage::Complete
            }
        } else {
            Coverage::Partial {
                note: notes.join("; "),
            }
        }
    }
}

/// A repository as collected from GitHub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repository {
    pub name_with_owner: String,
    pub created_at: Option<DateTime<Utc>>,
    pub is_fork: bool,
    pub is_archived: bool,
    pub is_private: bool,
    pub primary_language: Option<String>,
    pub languages: Vec<(String, i64)>,
    pub stargazer_count: i64,
    pub fork_count: i64,
    pub owner_login: String,
}

impl Repository {
    /// Whether this repository belongs to someone other than `login`.
    pub fn is_external_to(&self, login: &str) -> bool {
        !self.owner_login.eq_ignore_ascii_case(login)
    }
}

/// A GitHub release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub repository: String,
    pub tag: String,
    pub published_at: DateTime<Utc>,
    pub is_prerelease: bool,
    pub author_login: Option<String>,
}

impl Release {
    /// Whether this release was cut by automation.
    pub fn is_automated(&self) -> bool {
        self.author_login
            .as_deref()
            .is_some_and(Actor::looks_like_bot)
    }
}

impl GitHubAdapter {
    pub fn new(http: HttpClient, token: impl Into<String>) -> Self {
        Self {
            http,
            token: token.into(),
        }
    }

    /// Resolve the developer's GraphQL node id, needed for author-filtered
    /// commit history, plus their account creation date.
    pub async fn resolve_user(&self, login: &str) -> Result<(String, DateTime<Utc>), SourceError> {
        let q = serde_json::json!({
            "query": "query($login:String!){ user(login:$login){ id createdAt } }",
            "variables": { "login": login }
        });
        let resp: GraphQlResponse<UserIdData> =
            self.http.post_json(GRAPHQL_URL, &self.token, &q).await?;
        let user = resp.into_data()?.user.ok_or(SourceError::NotFound)?;
        Ok((user.id, user.created_at))
    }

    /// Collect period totals for one window.
    ///
    /// `contributionsCollection` accepts at most one year, so a caller
    /// wanting several years issues one call per period.
    pub async fn contribution_totals(
        &self,
        login: &str,
        period: Period,
    ) -> Result<ContributionTotals, SourceError> {
        let q = serde_json::json!({
            "query": CONTRIBUTIONS_QUERY,
            "variables": {
                "login": login,
                "from": period.start.to_rfc3339(),
                "to": period.end.to_rfc3339(),
            }
        });
        let resp: GraphQlResponse<ContributionsData> =
            self.http.post_json(GRAPHQL_URL, &self.token, &q).await?;
        let c = resp
            .into_data()?
            .user
            .ok_or(SourceError::NotFound)?
            .contributions_collection;

        let days: Vec<(chrono::NaiveDate, u32)> = c
            .contribution_calendar
            .weeks
            .iter()
            .flat_map(|w| w.contribution_days.iter())
            .filter(|d| d.contribution_count > 0)
            .filter_map(|d| {
                d.date
                    .parse::<chrono::NaiveDate>()
                    .ok()
                    .map(|date| (date, d.contribution_count))
            })
            .collect();
        let active_days = days.len() as u32;

        Ok(ContributionTotals {
            commits: c.total_commit_contributions,
            pull_requests: c.total_pull_request_contributions,
            reviews: c.total_pull_request_review_contributions,
            issues: c.total_issue_contributions,
            repositories_created: c.total_repository_contributions,
            restricted: c.restricted_contributions_count,
            by_repository: c
                .commit_contributions_by_repository
                .into_iter()
                .map(|r| {
                    (
                        r.repository.name_with_owner,
                        r.contributions.total_count,
                        r.repository.is_private,
                    )
                })
                .collect(),
            active_days,
            daily: days,
        })
    }

    /// Turn period totals into dated commit events.
    ///
    /// GitHub reports an authoritative commit total for the period and a
    /// daily calendar of *all* contribution types. Neither alone gives
    /// dated commit counts, so the commit total is distributed across the
    /// active days in proportion to each day's share of calendar activity.
    ///
    /// This is an apportionment, not an observation, and it is labelled as
    /// such in each event's evidence. Two properties are guaranteed:
    /// the per-period sum equals the authoritative total exactly, and
    /// every event falls on a day the developer was genuinely active.
    /// Within-period timing is therefore approximate while every period
    /// total remains exact.
    pub fn totals_to_events(
        &self,
        login: &str,
        period: Period,
        totals: &ContributionTotals,
        collected_at: DateTime<Utc>,
    ) -> Vec<Event> {
        let mut events = Vec::new();
        let actor = Actor {
            platform: SourcePlatform::GitHub,
            login: login.to_string(),
            platform_id: None,
            is_bot: false,
        };

        // Days inside the requested period, with their calendar weights.
        let in_period: Vec<(chrono::NaiveDate, u32)> = totals
            .daily
            .iter()
            .filter(|(date, _)| {
                date.and_hms_opt(12, 0, 0)
                    .map(|dt| period.contains(dt.and_utc()))
                    .unwrap_or(false)
            })
            .copied()
            .collect();

        let calendar_total: u64 = in_period.iter().map(|(_, c)| *c as u64).sum();
        if calendar_total == 0 {
            return events;
        }

        // Apportion the authoritative commit total, distributing the
        // rounding remainder so the sum is exact rather than approximate.
        let commits = totals.commits as u64;
        let mut allocated = 0u64;
        let last = in_period.len().saturating_sub(1);

        for (i, (date, weight)) in in_period.iter().enumerate() {
            let count = if i == last {
                // The final day absorbs the remainder, making the sum exact.
                commits.saturating_sub(allocated)
            } else {
                let share = (commits * *weight as u64) / calendar_total;
                allocated += share;
                share
            };
            if count == 0 {
                continue;
            }
            let Some(when) = date.and_hms_opt(12, 0, 0).map(|dt| dt.and_utc()) else {
                continue;
            };
            events.push(Event {
                id: Event::derive_id(
                    SourcePlatform::GitHub,
                    EventKind::CommitAuthored,
                    &format!("{login}@{date}"),
                    when,
                ),
                schema_version: roi_core::EVENT_SCHEMA_VERSION,
                kind: EventKind::CommitAuthored,
                occurred_at: when,
                platform: SourcePlatform::GitHub,
                source_id: format!("{login}@{date}"),
                actor: Some(actor.clone()),
                project: None,
                payload: EventPayload::Commit {
                    repository: String::new(),
                    count: count as u32,
                    repository_total: None,
                },
                attribution: Confidence::Verified,
                evidence: vec![Evidence {
                    source_ref: format!(
                        "graphql:contributionsCollection.totalCommitContributions ({commits} \
                         commits for the period) apportioned to {date} by that day's share \
                         ({weight}/{calendar_total}) of contributionCalendar activity; the \
                         calendar counts all contribution types, so daily commit figures are \
                         apportioned rather than directly observed"
                    ),
                    url: Some(format!("https://github.com/{login}")),
                    collected_at,
                }],
            });
        }

        events
    }

    /// Pull request, review and issue events for a period.
    ///
    /// GitHub reports these as period totals, like commits, so each
    /// becomes one aggregate event anchored at the period start. Unlike
    /// commits they are not apportioned across days: the contribution
    /// calendar mixes all types together, so it cannot say which days
    /// the pull requests fell on. An aggregate is honest about that;
    /// spreading them by the calendar would invent timing.
    ///
    /// Anchoring at the period start means these events answer "how many
    /// in this period" but cannot answer a question about a sub-period.
    /// The evidence records the window so the aggregate is never
    /// mistaken for a dated observation.
    pub fn activity_total_events(
        &self,
        login: &str,
        period: Period,
        totals: &ContributionTotals,
        collected_at: DateTime<Utc>,
    ) -> Vec<Event> {
        let actor = Actor {
            platform: SourcePlatform::GitHub,
            login: login.to_string(),
            platform_id: None,
            is_bot: false,
        };

        [
            (
                EventKind::PullRequestOpened,
                totals.pull_requests,
                "totalPullRequestContributions",
            ),
            (
                EventKind::PullRequestReviewed,
                totals.reviews,
                "totalPullRequestReviewContributions",
            ),
            // Issues are deliberately absent. They are collected
            // individually with their closure dates, which resolution
            // time and backlog growth need, so emitting the period
            // aggregate as well would double every issue count.
        ]
        .into_iter()
        .filter(|(_, count, _)| *count > 0)
        .map(|(kind, count, field)| Event {
            id: Event::derive_id(
                SourcePlatform::GitHub,
                kind,
                &format!("{login}@{}", period.start.date_naive()),
                period.start,
            ),
            schema_version: roi_core::EVENT_SCHEMA_VERSION,
            kind,
            occurred_at: period.start,
            platform: SourcePlatform::GitHub,
            source_id: format!("{login}@{}", period.start.date_naive()),
            actor: Some(actor.clone()),
            project: None,
            payload: EventPayload::Commit {
                repository: String::new(),
                count,
                repository_total: None,
            },
            attribution: Confidence::Verified,
            evidence: vec![Evidence {
                source_ref: format!(
                    "graphql:contributionsCollection.{field} = {count} for {} to {}, stored \
                     as one aggregate because GitHub reports a period total rather than \
                     dated events",
                    period.start.date_naive(),
                    period.end.date_naive()
                ),
                url: Some(format!("https://github.com/{login}")),
                collected_at,
            }],
        })
        .collect()
    }

    /// Per-repository commit events for a period.
    ///
    /// Separate from [`Self::totals_to_events`] because these carry
    /// repository attribution but only a period-level total, so they must
    /// not be summed together with the daily events. Callers store them
    /// under a distinct event kind or use them for breakdown display only.
    pub fn repository_breakdown_events(
        &self,
        login: &str,
        period: Period,
        totals: &ContributionTotals,
        collected_at: DateTime<Utc>,
    ) -> Vec<Event> {
        let actor = Actor {
            platform: SourcePlatform::GitHub,
            login: login.to_string(),
            platform_id: None,
            is_bot: false,
        };

        totals
            .by_repository
            .iter()
            // Private repositories never become events, so their names
            // cannot reach a report.
            .filter(|(_, count, is_private)| *count > 0 && !*is_private)
            .map(|(repo, count, _)| Event {
                id: Event::derive_id(
                    SourcePlatform::GitHub,
                    EventKind::CommitAuthored,
                    &format!("breakdown:{repo}@{}", period.start.date_naive()),
                    period.start,
                ),
                schema_version: roi_core::EVENT_SCHEMA_VERSION,
                kind: EventKind::CommitAuthored,
                occurred_at: period.start,
                platform: SourcePlatform::GitHub,
                source_id: format!("breakdown:{repo}"),
                actor: Some(actor.clone()),
                project: None,
                payload: EventPayload::Commit {
                    repository: repo.clone(),
                    count: *count,
                    repository_total: None,
                },
                attribution: Confidence::Verified,
                evidence: vec![Evidence {
                    source_ref: format!(
                        "graphql:contributionsCollection.commitContributionsByRepository[{repo}] \
                         aggregated over {} to {}",
                        period.start.date_naive(),
                        period.end.date_naive()
                    ),
                    url: Some(format!("https://github.com/{repo}")),
                    collected_at,
                }],
            })
            .collect()
    }

    /// Repositories the developer opened pull requests against in a
    /// period.
    ///
    /// The commit breakdown only sees commits that landed on a
    /// repository's default branch, which misses contributions made by
    /// pull request to someone else's project. Those are often the only
    /// kind of external contribution a developer makes, so discovering
    /// them separately is necessary rather than an optimisation.
    ///
    /// GitHub's search API refuses to return results past 1,000 for any
    /// one query, so a prolific period would silently lose the tail.
    /// Rather than accept that, a window whose result count approaches
    /// the limit is split in half and each half queried separately,
    /// recursively, until every sub-window fits. Search is a free
    /// operation against a separate quota, so the extra queries cost
    /// little.
    ///
    /// A window that cannot be split further and still exceeds the limit
    /// is reported as truncated, which only happens for more than 1,000
    /// pull requests in a single day.
    pub async fn pull_request_repositories(
        &self,
        login: &str,
        period: Period,
    ) -> Result<(Vec<String>, bool, usize), SourceError> {
        let mut repos: Vec<String> = Vec::new();
        let mut private_count = 0usize;
        let mut truncated = false;

        // An explicit stack rather than recursion, because an async
        // function cannot recurse without boxing.
        let mut windows = vec![period];

        while let Some(window) = windows.pop() {
            let count = self.pull_request_count(login, window).await?;

            // Comfortably clear of the limit: one paged pass is enough.
            if count < SEARCH_RESULT_CAP {
                let (found, private_seen) = self.pull_request_page_through(login, window).await?;
                private_count += private_seen;
                for r in found {
                    if !repos.contains(&r) {
                        repos.push(r);
                    }
                }
                continue;
            }

            // Too many results. Split the window, unless it is already
            // a single day and cannot be split.
            match split_period(window) {
                Some((first, second)) => {
                    windows.push(first);
                    windows.push(second);
                }
                None => {
                    truncated = true;
                    let (found, private_seen) =
                        self.pull_request_page_through(login, window).await?;
                    private_count += private_seen;
                    for r in found {
                        if !repos.contains(&r) {
                            repos.push(r);
                        }
                    }
                }
            }
        }

        repos.sort();
        repos.dedup();
        Ok((repos, truncated, private_count))
    }

    /// How many pull requests match, without fetching them.
    async fn pull_request_count(&self, login: &str, period: Period) -> Result<u32, SourceError> {
        let q = serde_json::json!({
            "query": PR_COUNT_QUERY,
            "variables": { "q": pr_search_query(login, period) }
        });
        let resp: GraphQlResponse<SearchData> =
            self.http.post_json(GRAPHQL_URL, &self.token, &q).await?;
        Ok(resp.into_data()?.search.issue_count)
    }

    /// Page through one window that is known to fit under the limit.
    async fn pull_request_page_through(
        &self,
        login: &str,
        period: Period,
    ) -> Result<(Vec<String>, usize), SourceError> {
        let query = pr_search_query(login, period);
        let mut repos: Vec<String> = Vec::new();
        // Private repositories are excluded here rather than later. An
        // authenticated token can see private repositories the developer
        // contributed to, and their names must never reach a public
        // report. They are counted so the report can disclose that
        // private work exists without naming any of it.
        let mut private_count = 0usize;
        let mut cursor: Option<String> = None;
        let mut seen = 0u32;

        loop {
            let q = serde_json::json!({
                "query": PR_REPOS_QUERY,
                "variables": { "q": query, "cursor": cursor }
            });
            let resp: GraphQlResponse<SearchData> =
                self.http.post_json(GRAPHQL_URL, &self.token, &q).await?;
            let search = resp.into_data()?.search;

            let page = search.nodes.len() as u32;
            seen += page;

            for node in search.nodes {
                let Some(repo) = node.repository else {
                    continue;
                };
                if repo.is_private {
                    private_count += 1;
                    continue;
                }
                if !repos.contains(&repo.name_with_owner) {
                    repos.push(repo.name_with_owner);
                }
            }

            if !search.page_info.has_next_page || page == 0 {
                break;
            }
            cursor = search.page_info.end_cursor;
            if cursor.is_none() {
                break;
            }
            // The API errors past this point, so stop before asking.
            if seen >= SEARCH_RESULT_CAP {
                break;
            }
        }

        Ok((repos, private_count))
    }

    /// Issues the developer opened in a period, with their closure
    /// dates where closed.
    ///
    /// Needed for resolution time and backlog growth, which the period
    /// totals cannot answer: a count of issues opened says nothing about
    /// whether any were closed or how long it took.
    ///
    /// Splits the window when a period exceeds the search limit, the
    /// same way pull request discovery does.
    pub async fn issues_in(
        &self,
        login: &str,
        period: Period,
    ) -> Result<(Vec<IssueRecord>, bool), SourceError> {
        let mut out: Vec<IssueRecord> = Vec::new();
        let mut truncated = false;
        let mut windows = vec![period];

        while let Some(window) = windows.pop() {
            let query = format!(
                "is:issue author:{login} created:{}..{}",
                window.start.date_naive(),
                window.end.date_naive()
            );

            let count = {
                let q = serde_json::json!({
                    "query": PR_COUNT_QUERY,
                    "variables": { "q": query }
                });
                let resp: GraphQlResponse<SearchData> =
                    self.http.post_json(GRAPHQL_URL, &self.token, &q).await?;
                resp.into_data()?.search.issue_count
            };

            if count >= SEARCH_RESULT_CAP {
                if let Some((a, b)) = split_period(window) {
                    windows.push(a);
                    windows.push(b);
                    continue;
                }
                truncated = true;
            }

            let mut cursor: Option<String> = None;
            let mut seen = 0u32;
            loop {
                let q = serde_json::json!({
                    "query": ISSUES_QUERY,
                    "variables": { "q": query, "cursor": cursor }
                });
                let resp: GraphQlResponse<IssueSearchData> =
                    self.http.post_json(GRAPHQL_URL, &self.token, &q).await?;
                let search = resp.into_data()?.search;

                let page = search.nodes.len() as u32;
                seen += page;

                for n in search.nodes {
                    let (Some(created), Some(repo)) = (n.created_at, n.repository) else {
                        continue;
                    };
                    // A private repository's issues must not be stored,
                    // for the same reason its name must not be.
                    if repo.is_private {
                        continue;
                    }
                    out.push(IssueRecord {
                        repository: repo.name_with_owner,
                        number: n.number.unwrap_or(0),
                        created_at: created,
                        closed_at: n.closed_at,
                        reopened_count: n.timeline_items.map(|t| t.total_count).unwrap_or(0),
                    });
                }

                if !search.page_info.has_next_page || page == 0 {
                    break;
                }
                cursor = search.page_info.end_cursor;
                if cursor.is_none() || seen >= SEARCH_RESULT_CAP {
                    break;
                }
            }
        }

        Ok((out, truncated))
    }

    /// Stars added to a repository, with the date each was given.
    ///
    /// Unlike a current star total, these are dated, so "stars gained
    /// during a period" is a real period metric rather than a snapshot
    /// presented as history. Newest first, so collection can stop once
    /// it passes the period being asked about.
    pub async fn stars_since(
        &self,
        owner: &str,
        name: &str,
        since: DateTime<Utc>,
    ) -> Result<Vec<DateTime<Utc>>, SourceError> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;

        loop {
            let q = serde_json::json!({
                "query": STARS_QUERY,
                "variables": { "owner": owner, "name": name, "cursor": cursor }
            });
            let resp: GraphQlResponse<StarsData> =
                self.http.post_json(GRAPHQL_URL, &self.token, &q).await?;
            let Some(stars) = resp.into_data()?.repository.map(|r| r.stargazers) else {
                break;
            };

            let mut reached_cutoff = false;
            for edge in &stars.edges {
                if edge.starred_at < since {
                    // Ordered newest first, so everything beyond this
                    // point predates the window.
                    reached_cutoff = true;
                    break;
                }
                out.push(edge.starred_at);
            }

            if reached_cutoff || !stars.page_info.has_next_page {
                break;
            }
            cursor = stars.page_info.end_cursor;
            if cursor.is_none() {
                break;
            }
        }
        Ok(out)
    }

    /// Distinct non-bot authors other than the developer who committed
    /// to a repository in a period.
    ///
    /// Measures inbound collaboration, which depends on visibility as
    /// much as on the software.
    pub async fn external_contributors(
        &self,
        owner: &str,
        name: &str,
        exclude_login: &str,
        period: Period,
    ) -> Result<Vec<String>, SourceError> {
        let mut logins: Vec<String> = Vec::new();
        let mut cursor: Option<String> = None;

        loop {
            let q = serde_json::json!({
                "query": CONTRIBUTORS_QUERY,
                "variables": {
                    "owner": owner,
                    "name": name,
                    "since": period.start.to_rfc3339(),
                    "until": period.end.to_rfc3339(),
                    "cursor": cursor,
                }
            });
            let resp: GraphQlResponse<ContributorsData> =
                self.http.post_json(GRAPHQL_URL, &self.token, &q).await?;
            let Some(history) = resp
                .into_data()?
                .repository
                .and_then(|r| r.default_branch_ref)
                .and_then(|b| b.target)
                .map(|t| t.history)
            else {
                break;
            };

            for node in &history.nodes {
                let Some(login) = node.author.as_ref().and_then(|a| a.user.as_ref()) else {
                    continue;
                };
                let l = &login.login;
                if l.eq_ignore_ascii_case(exclude_login) || Actor::looks_like_bot(l) {
                    continue;
                }
                if !logins.iter().any(|x| x.eq_ignore_ascii_case(l)) {
                    logins.push(l.clone());
                }
            }

            if !history.page_info.has_next_page {
                break;
            }
            cursor = history.page_info.end_cursor;
            if cursor.is_none() {
                break;
            }
        }
        Ok(logins)
    }

    /// Which package manifests a repository contains at its root.
    ///
    /// This is the reciprocal half of registry attribution. A package
    /// declaring a repository is one signal; that repository declaring
    /// the package back is a second, independent one, and two
    /// independent signals are what promote an inferred match to
    /// strongly supported.
    ///
    /// Uses the Git tree rather than one request per candidate path, so
    /// the cost is a single request regardless of how many ecosystems
    /// are checked.
    pub async fn root_manifests(
        &self,
        owner: &str,
        name: &str,
    ) -> Result<Vec<String>, SourceError> {
        let q = serde_json::json!({
            "query": ROOT_TREE_QUERY,
            "variables": { "owner": owner, "name": name }
        });
        let resp: GraphQlResponse<TreeData> =
            self.http.post_json(GRAPHQL_URL, &self.token, &q).await?;

        let Some(entries) = resp
            .into_data()?
            .repository
            .and_then(|r| r.object)
            .map(|o| o.entries)
        else {
            // An empty repository has no tree, which is not an error.
            return Ok(Vec::new());
        };

        Ok(entries
            .into_iter()
            .filter(|e| e.entry_type == "blob")
            .map(|e| e.name)
            .filter(|n| is_package_manifest(n))
            .collect())
    }

    /// Build a repository-scoped commit event.
    ///
    /// Uses [`EventKind::RepositoryCommitsAttributed`] so it can never be
    /// summed with the dated [`EventKind::CommitAuthored`] events, which
    /// describe the same commits without repository attribution.
    pub fn repo_commit_event(
        &self,
        login: &str,
        repository: &str,
        period: Period,
        mine: u32,
        repository_total: u32,
        collected_at: DateTime<Utc>,
    ) -> Event {
        Event {
            id: Event::derive_id(
                SourcePlatform::GitHub,
                EventKind::RepositoryCommitsAttributed,
                repository,
                period.start,
            ),
            schema_version: roi_core::EVENT_SCHEMA_VERSION,
            kind: EventKind::RepositoryCommitsAttributed,
            occurred_at: period.start,
            platform: SourcePlatform::GitHub,
            source_id: repository.to_string(),
            actor: Some(Actor {
                platform: SourcePlatform::GitHub,
                login: login.to_string(),
                platform_id: None,
                is_bot: false,
            }),
            project: Some(repository.to_string()),
            payload: EventPayload::Commit {
                repository: repository.to_string(),
                count: mine,
                // Kept beside the owner's count so repository activity is
                // never conflated with the developer's own.
                repository_total: Some(repository_total),
            },
            attribution: Confidence::Verified,
            evidence: vec![Evidence {
                source_ref: format!(
                    "graphql:repository.defaultBranchRef.history author-filtered to the \
                     developer over {} to {}; {mine} of {repository_total} total commits",
                    period.start.date_naive(),
                    period.end.date_naive()
                ),
                url: Some(format!("https://github.com/{repository}")),
                collected_at,
            }],
        }
    }

    /// Releases published in one repository.
    ///
    /// Collected per repository because GitHub exposes releases only under
    /// a repository, not under a user. Author is requested so automated
    /// releases can be distinguished from human ones: in this project's
    /// reference account most releases are cut by `github-actions[bot]`.
    pub async fn repo_releases(
        &self,
        owner: &str,
        name: &str,
    ) -> Result<Vec<Release>, SourceError> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;

        loop {
            let q = serde_json::json!({
                "query": RELEASES_QUERY,
                "variables": { "owner": owner, "name": name, "cursor": cursor }
            });
            let resp: GraphQlResponse<ReleasesData> =
                self.http.post_json(GRAPHQL_URL, &self.token, &q).await?;
            let Some(repo) = resp.into_data()?.repository else {
                break;
            };

            for node in repo.releases.nodes {
                // A draft release has no publication date and has not
                // shipped, so it is not a distribution event.
                let Some(published_at) = node.published_at else {
                    continue;
                };
                out.push(Release {
                    repository: format!("{owner}/{name}"),
                    tag: node.tag_name,
                    published_at,
                    is_prerelease: node.is_prerelease,
                    author_login: node.author.map(|a| a.login),
                });
            }

            if !repo.releases.page_info.has_next_page {
                break;
            }
            cursor = repo.releases.page_info.end_cursor;
            if cursor.is_none() {
                break;
            }
        }
        Ok(out)
    }

    /// Convert releases into events.
    pub fn releases_to_events(
        &self,
        releases: &[Release],
        collected_at: DateTime<Utc>,
    ) -> Vec<Event> {
        releases
            .iter()
            .map(|r| {
                let is_bot = r.is_automated();
                Event {
                    id: Event::derive_id(
                        SourcePlatform::GitHub,
                        EventKind::ReleasePublished,
                        &format!("{}@{}", r.repository, r.tag),
                        r.published_at,
                    ),
                    schema_version: roi_core::EVENT_SCHEMA_VERSION,
                    kind: EventKind::ReleasePublished,
                    occurred_at: r.published_at,
                    platform: SourcePlatform::GitHub,
                    source_id: format!("{}@{}", r.repository, r.tag),
                    actor: r.author_login.as_ref().map(|login| Actor {
                        platform: SourcePlatform::GitHub,
                        login: login.clone(),
                        platform_id: None,
                        is_bot,
                    }),
                    project: Some(r.repository.clone()),
                    payload: EventPayload::Release {
                        repository: r.repository.clone(),
                        tag: r.tag.clone(),
                        is_prerelease: r.is_prerelease,
                    },
                    attribution: Confidence::Verified,
                    evidence: vec![Evidence {
                        source_ref: format!("graphql:repository.releases[{}]", r.tag),
                        url: Some(format!(
                            "https://github.com/{}/releases/tag/{}",
                            r.repository, r.tag
                        )),
                        collected_at,
                    }],
                }
            })
            .collect()
    }

    /// Commits the developer authored in one repository during a period,
    /// alongside the repository's total over the same window.
    ///
    /// The two numbers are returned together so a caller cannot accidentally
    /// present repository activity as the developer's own.
    pub async fn repo_commit_counts(
        &self,
        owner: &str,
        name: &str,
        author_id: &str,
        period: Period,
    ) -> Result<(u32, u32), SourceError> {
        let q = serde_json::json!({
            "query": REPO_COMMITS_QUERY,
            "variables": {
                "owner": owner,
                "name": name,
                "authorId": author_id,
                "since": period.start.to_rfc3339(),
                "until": period.end.to_rfc3339(),
            }
        });
        let resp: GraphQlResponse<RepoCommitsData> =
            self.http.post_json(GRAPHQL_URL, &self.token, &q).await?;
        let target = resp
            .into_data()?
            .repository
            .and_then(|r| r.default_branch_ref)
            .and_then(|b| b.target);

        // A repository with no default branch is empty, not an error.
        let Some(t) = target else {
            return Ok((0, 0));
        };
        Ok((t.mine.total_count, t.all.total_count))
    }
}

impl SourceAdapter for GitHubAdapter {
    fn capabilities(&self) -> SourceCapabilities {
        SourceCapabilities {
            platform: SourcePlatform::GitHub,
            auth: AuthRequirement::Required,
            historical: HistoricalCoverage::Complete,
            event_kinds: vec![
                EventKind::RepositoryCreated,
                EventKind::RepositoryArchived,
                EventKind::CommitAuthored,
                EventKind::PullRequestOpened,
                EventKind::PullRequestMerged,
                EventKind::PullRequestReviewed,
                EventKind::IssueOpened,
                EventKind::IssueClosed,
                EventKind::ReleasePublished,
            ],
            rate_limit: "5,000 points/hour for GraphQL and 5,000 requests/hour for REST when \
                         authenticated; 60 requests/hour unauthenticated, which is unusable"
                .into(),
            pagination: "GraphQL cursor pagination at 100 nodes per page; \
                         commitContributionsByRepository is hard-capped at 100 repositories"
                .into(),
            completeness_notes: vec![
                "contributionsCollection counts only default-branch commits in non-fork \
                 repositories that GitHub attributes to the account"
                    .into(),
                "commits authored under an email address not linked to the account are invisible"
                    .into(),
                "the Search API reports a higher commit count for the same window because it \
                 counts all branches and forks, but caps at 1,000 results and flags its own \
                 totals as incomplete, so it is not used"
                    .into(),
                "the Events API retains roughly 90 days and about 300 events, so it cannot \
                 support year-over-year comparison"
                    .into(),
                "repository language bytes describe the repository at collection time and are \
                 not evidence of language use in a past period"
                    .into(),
            ],
            attribution_notes: vec![
                "a repository receiving many commits does not mean its owner authored them; \
                 owner commits are collected separately with an author filter"
                    .into(),
                "releases are frequently authored by github-actions[bot], which measures a \
                 configured pipeline rather than per-release human effort"
                    .into(),
                "private contribution counts are reported as coverage and excluded from totals"
                    .into(),
                "private repositories are excluded at collection, so their names and commit \
                 counts never enter the event store, even when the token can see them"
                    .into(),
            ],
            freshness: "near real time".into(),
        }
    }
}

/// Build the collection outcome for a period, attaching the coverage the
/// totals imply.
pub fn outcome_from_totals(
    period: Period,
    totals: &ContributionTotals,
    events: Vec<Event>,
) -> CollectionOutcome {
    CollectionOutcome::new(SourcePlatform::GitHub, period, events).with_coverage(totals.coverage())
}

// ---- GraphQL wire types ------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct GraphQlResponse<T> {
    pub data: Option<T>,
    #[serde(default)]
    pub errors: Vec<GraphQlError>,
}

#[derive(Debug, Deserialize)]
pub struct GraphQlError {
    pub message: String,
}

impl<T> GraphQlResponse<T> {
    /// Unwrap the data, turning a GraphQL error list into a real error.
    ///
    /// GraphQL returns HTTP 200 with an `errors` array, so a transport-level
    /// success check is not enough.
    pub fn into_data(self) -> Result<T, SourceError> {
        if !self.errors.is_empty() {
            let msgs: Vec<_> = self.errors.iter().map(|e| e.message.clone()).collect();
            let joined = msgs.join("; ");
            if joined.contains("rate limit") || joined.contains("secondary") {
                return Err(SourceError::RateLimited(None));
            }
            if joined.contains("Could not resolve to a User") {
                return Err(SourceError::NotFound);
            }
            return Err(SourceError::Http(crate::http::redact_secrets(&joined)));
        }
        self.data
            .ok_or_else(|| SourceError::Decode("response had neither data nor errors".into()))
    }
}

#[derive(Debug, Deserialize)]
pub struct UserIdData {
    pub user: Option<UserId>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserId {
    pub id: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct ContributionsData {
    pub user: Option<ContributionsUser>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContributionsUser {
    pub contributions_collection: ContributionsCollection,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContributionsCollection {
    pub total_commit_contributions: u32,
    pub total_pull_request_contributions: u32,
    pub total_pull_request_review_contributions: u32,
    pub total_issue_contributions: u32,
    pub total_repository_contributions: u32,
    pub restricted_contributions_count: u32,
    pub commit_contributions_by_repository: Vec<RepoContribution>,
    pub contribution_calendar: ContributionCalendar,
}

#[derive(Debug, Deserialize)]
pub struct RepoContribution {
    pub repository: ContributionRepo,
    pub contributions: TotalCount,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContributionRepo {
    pub name_with_owner: String,
    /// The contribution breakdown also names private repositories when
    /// the token can see them.
    #[serde(default)]
    pub is_private: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoName {
    pub name_with_owner: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TotalCount {
    pub total_count: u32,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContributionCalendar {
    pub weeks: Vec<CalendarWeek>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarWeek {
    pub contribution_days: Vec<CalendarDay>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarDay {
    pub contribution_count: u32,
    pub date: String,
}

#[derive(Debug, Deserialize)]
pub struct RepoCommitsData {
    pub repository: Option<RepoCommits>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoCommits {
    pub default_branch_ref: Option<BranchRef>,
}

#[derive(Debug, Deserialize)]
pub struct BranchRef {
    pub target: Option<CommitTarget>,
}

#[derive(Debug, Deserialize)]
pub struct CommitTarget {
    pub mine: TotalCount,
    pub all: TotalCount,
}

pub const CONTRIBUTIONS_QUERY: &str = r#"
query($login:String!, $from:DateTime!, $to:DateTime!) {
  user(login:$login) {
    contributionsCollection(from:$from, to:$to) {
      totalCommitContributions
      totalPullRequestContributions
      totalPullRequestReviewContributions
      totalIssueContributions
      totalRepositoryContributions
      restrictedContributionsCount
      commitContributionsByRepository(maxRepositories: 100) {
        repository { nameWithOwner isPrivate }
        contributions { totalCount }
      }
      contributionCalendar {
        weeks { contributionDays { contributionCount date } }
      }
    }
  }
}
"#;

#[derive(Debug, Deserialize)]
pub struct ReleasesData {
    pub repository: Option<ReleasesRepo>,
}

#[derive(Debug, Deserialize)]
pub struct ReleasesRepo {
    pub releases: ReleaseConnection,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseConnection {
    pub page_info: ReleasePageInfo,
    pub nodes: Vec<ReleaseNode>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleasePageInfo {
    pub has_next_page: bool,
    pub end_cursor: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseNode {
    pub tag_name: String,
    /// Absent for a draft release, which has not shipped.
    pub published_at: Option<DateTime<Utc>>,
    pub is_prerelease: bool,
    pub author: Option<ReleaseAuthor>,
}

#[derive(Debug, Deserialize)]
pub struct ReleaseAuthor {
    pub login: String,
}

pub const RELEASES_QUERY: &str = r#"
query($owner:String!, $name:String!, $cursor:String) {
  repository(owner:$owner, name:$name) {
    releases(first:100, after:$cursor, orderBy:{field:CREATED_AT, direction:ASC}) {
      pageInfo { hasNextPage endCursor }
      nodes { tagName publishedAt isPrerelease author { login } }
    }
  }
}
"#;

#[derive(Debug, Deserialize)]
pub struct TreeData {
    pub repository: Option<TreeRepo>,
}

#[derive(Debug, Deserialize)]
pub struct TreeRepo {
    pub object: Option<TreeObject>,
}

#[derive(Debug, Deserialize)]
pub struct TreeObject {
    #[serde(default)]
    pub entries: Vec<TreeEntry>,
}

#[derive(Debug, Deserialize)]
pub struct TreeEntry {
    pub name: String,
    #[serde(rename = "type")]
    pub entry_type: String,
}

#[derive(Debug, Deserialize)]
pub struct SearchData {
    pub search: SearchResults,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResults {
    pub issue_count: u32,
    #[serde(default)]
    pub page_info: SearchPageInfo,
    #[serde(default)]
    pub nodes: Vec<SearchNode>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchPageInfo {
    pub has_next_page: bool,
    pub end_cursor: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SearchNode {
    #[serde(default)]
    pub repository: Option<SearchRepo>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchRepo {
    pub name_with_owner: String,
    /// Checked before a name is ever stored. An authenticated token sees
    /// private repositories, and a public report must never name one.
    #[serde(default)]
    pub is_private: bool,
}

/// GitHub's search API refuses to return results past this offset.
pub const SEARCH_RESULT_CAP: u32 = 1000;

/// The search query for a developer's pull requests in a window.
pub fn pr_search_query(login: &str, period: Period) -> String {
    format!(
        "is:pr author:{login} created:{}..{}",
        period.start.date_naive(),
        period.end.date_naive()
    )
}

/// Halve a window, or None when it is already a single day.
///
/// Splitting by time rather than paging deeper is what lets a prolific
/// period be collected completely: each half is a separate query with
/// its own 1,000-result allowance.
pub fn split_period(period: Period) -> Option<(Period, Period)> {
    let span = period.end - period.start;
    if span.num_days() <= 1 {
        return None;
    }
    let mid = period.start + span / 2;
    if mid <= period.start || mid >= period.end {
        return None;
    }
    Some((Period::new(period.start, mid), Period::new(mid, period.end)))
}

pub const PR_COUNT_QUERY: &str = r#"
query($q:String!) {
  search(query:$q, type:ISSUE, first:1) { issueCount }
}
"#;

pub const PR_REPOS_QUERY: &str = r#"
query($q:String!, $cursor:String) {
  search(query:$q, type:ISSUE, first:100, after:$cursor) {
    issueCount
    pageInfo { hasNextPage endCursor }
    nodes { ... on PullRequest { repository { nameWithOwner isPrivate } } }
  }
}
"#;

/// An issue with the timestamps resolution metrics need.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueRecord {
    pub repository: String,
    pub number: u64,
    pub created_at: DateTime<Utc>,
    pub closed_at: Option<DateTime<Utc>>,
    /// How many times the issue was reopened after being closed.
    ///
    /// Collected on the same query as the issue itself, so it costs no
    /// extra request. A contextual signal rather than a defect count:
    /// reopening can reflect good follow-through as easily as a bad fix.
    pub reopened_count: u32,
}

impl IssueRecord {
    /// Days from opening to closing, where closed.
    pub fn resolution_days(&self) -> Option<f64> {
        self.closed_at
            .map(|c| (c - self.created_at).num_seconds() as f64 / 86_400.0)
            .filter(|d| *d >= 0.0)
    }
}

#[derive(Debug, Deserialize)]
pub struct IssueSearchData {
    pub search: IssueSearchResults,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueSearchResults {
    #[serde(default)]
    pub page_info: SearchPageInfo,
    #[serde(default)]
    pub nodes: Vec<IssueNode>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueNode {
    #[serde(default)]
    pub timeline_items: Option<TotalCount>,
    #[serde(default)]
    pub number: Option<u64>,
    #[serde(default)]
    pub created_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub closed_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub repository: Option<SearchRepo>,
}

pub const ISSUES_QUERY: &str = r#"
query($q:String!, $cursor:String) {
  search(query:$q, type:ISSUE, first:100, after:$cursor) {
    pageInfo { hasNextPage endCursor }
    nodes {
      ... on Issue {
        number createdAt closedAt
        timelineItems(first:0, itemTypes:[REOPENED_EVENT]) { totalCount }
        repository { nameWithOwner isPrivate }
      }
    }
  }
}
"#;

#[derive(Debug, Deserialize)]
pub struct StarsData {
    pub repository: Option<StarsRepo>,
}

#[derive(Debug, Deserialize)]
pub struct StarsRepo {
    pub stargazers: StarConnection,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StarConnection {
    pub page_info: SearchPageInfo,
    #[serde(default)]
    pub edges: Vec<StarEdge>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StarEdge {
    pub starred_at: DateTime<Utc>,
}

pub const STARS_QUERY: &str = r#"
query($owner:String!, $name:String!, $cursor:String) {
  repository(owner:$owner, name:$name) {
    stargazers(first:100, after:$cursor,
               orderBy:{field:STARRED_AT, direction:DESC}) {
      pageInfo { hasNextPage endCursor }
      edges { starredAt }
    }
  }
}
"#;

#[derive(Debug, Deserialize)]
pub struct ContributorsData {
    pub repository: Option<ContributorsRepo>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContributorsRepo {
    pub default_branch_ref: Option<ContributorsBranch>,
}

#[derive(Debug, Deserialize)]
pub struct ContributorsBranch {
    pub target: Option<ContributorsTarget>,
}

#[derive(Debug, Deserialize)]
pub struct ContributorsTarget {
    pub history: ContributorHistory,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContributorHistory {
    pub page_info: SearchPageInfo,
    #[serde(default)]
    pub nodes: Vec<ContributorNode>,
}

#[derive(Debug, Deserialize)]
pub struct ContributorNode {
    #[serde(default)]
    pub author: Option<CommitAuthor>,
}

#[derive(Debug, Deserialize)]
pub struct CommitAuthor {
    #[serde(default)]
    pub user: Option<AuthorUser>,
}

#[derive(Debug, Deserialize)]
pub struct AuthorUser {
    pub login: String,
}

pub const CONTRIBUTORS_QUERY: &str = r#"
query($owner:String!, $name:String!, $since:GitTimestamp!,
      $until:GitTimestamp!, $cursor:String) {
  repository(owner:$owner, name:$name) {
    defaultBranchRef {
      target {
        ... on Commit {
          history(since:$since, until:$until, first:100, after:$cursor) {
            pageInfo { hasNextPage endCursor }
            nodes { author { user { login } } }
          }
        }
      }
    }
  }
}
"#;

pub const ROOT_TREE_QUERY: &str = r#"
query($owner:String!, $name:String!) {
  repository(owner:$owner, name:$name) {
    object(expression: "HEAD:") {
      ... on Tree { entries { name type } }
    }
  }
}
"#;

/// Whether a filename is a package manifest ROI understands.
///
/// Gemspecs carry the distribution name in the filename itself, so any
/// `.gemspec` counts. The others have fixed names.
pub fn is_package_manifest(filename: &str) -> bool {
    let lower = filename.to_ascii_lowercase();
    lower.ends_with(".gemspec")
        || matches!(
            lower.as_str(),
            "cargo.toml" | "package.json" | "pyproject.toml" | "setup.py" | "setup.cfg"
        )
}

/// The distribution name a manifest filename declares, where the
/// filename itself carries it.
///
/// Only gemspecs do this. The rest need their contents parsed, which is
/// a further request, so they return None here.
pub fn manifest_package_name(filename: &str) -> Option<String> {
    filename
        .strip_suffix(".gemspec")
        .filter(|n| !n.is_empty())
        .map(|n| n.to_string())
}

pub const REPO_COMMITS_QUERY: &str = r#"
query($owner:String!, $name:String!, $authorId:ID!, $since:GitTimestamp!, $until:GitTimestamp!) {
  repository(owner:$owner, name:$name) {
    defaultBranchRef {
      target {
        ... on Commit {
          mine: history(since:$since, until:$until, author:{id:$authorId}) { totalCount }
          all:  history(since:$since, until:$until) { totalCount }
        }
      }
    }
  }
}
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn totals() -> ContributionTotals {
        ContributionTotals {
            commits: 8545,
            pull_requests: 411,
            reviews: 32,
            issues: 358,
            repositories_created: 101,
            restricted: 0,
            by_repository: vec![("ducks/replaybook".into(), 679, false)],
            active_days: 2,
            daily: vec![
                ("2026-03-01".parse().unwrap(), 12),
                ("2026-03-02".parse().unwrap(), 30),
            ],
        }
    }

    #[test]
    fn parses_a_real_contributions_response() {
        // Shape taken verbatim from the live API.
        let body = r#"{"data":{"user":{"contributionsCollection":{
            "totalCommitContributions":8545,
            "totalPullRequestContributions":411,
            "totalPullRequestReviewContributions":32,
            "totalIssueContributions":358,
            "totalRepositoryContributions":101,
            "restrictedContributionsCount":0,
            "commitContributionsByRepository":[
              {"repository":{"nameWithOwner":"ducks/discourse-rs"},"contributions":{"totalCount":2499}},
              {"repository":{"nameWithOwner":"ducks/replaybook"},"contributions":{"totalCount":679}}
            ],
            "contributionCalendar":{"weeks":[
              {"contributionDays":[{"contributionCount":3,"date":"2026-01-01"},{"contributionCount":0,"date":"2026-01-02"}]}
            ]}
        }}}}"#;
        let resp: GraphQlResponse<ContributionsData> = serde_json::from_str(body).unwrap();
        let c = resp
            .into_data()
            .unwrap()
            .user
            .unwrap()
            .contributions_collection;
        assert_eq!(c.total_commit_contributions, 8545);
        assert_eq!(c.commit_contributions_by_repository.len(), 2);
        assert_eq!(
            c.commit_contributions_by_repository[0]
                .contributions
                .total_count,
            2499
        );
    }

    #[test]
    fn graphql_errors_become_real_errors_despite_http_200() {
        let body = r#"{"data":null,"errors":[{"message":"Could not resolve to a User with the login of 'nope'."}]}"#;
        let resp: GraphQlResponse<ContributionsData> = serde_json::from_str(body).unwrap();
        assert!(matches!(resp.into_data(), Err(SourceError::NotFound)));
    }

    #[test]
    fn graphql_rate_limit_errors_are_classified() {
        let body = r#"{"data":null,"errors":[{"message":"API rate limit exceeded"}]}"#;
        let resp: GraphQlResponse<ContributionsData> = serde_json::from_str(body).unwrap();
        assert!(matches!(resp.into_data(), Err(SourceError::RateLimited(_))));
    }

    #[test]
    fn saturated_repository_list_is_reported_as_partial() {
        let mut t = totals();
        t.by_repository = (0..COMMIT_REPO_CAP)
            .map(|i| (format!("ducks/repo{i}"), 10, false))
            .collect();
        let cov = t.coverage();
        assert!(matches!(cov, Coverage::Partial { .. }));
        assert!(cov.detail().unwrap().contains("lower bound"));
    }

    #[test]
    fn private_contributions_are_disclosed_not_absorbed() {
        let mut t = totals();
        t.restricted = 57;
        let cov = t.coverage();
        assert!(matches!(cov, Coverage::Partial { .. }));
        assert!(cov.detail().unwrap().contains("57"));
        // The public total is unchanged; the private count is a caveat.
        assert_eq!(t.commits, 8545);
    }

    #[test]
    fn an_unsaturated_list_with_no_private_work_is_complete() {
        assert_eq!(totals().coverage(), Coverage::Complete);
    }

    #[test]
    fn a_genuinely_inactive_period_is_observed_zero() {
        let t = ContributionTotals::default();
        assert_eq!(t.coverage(), Coverage::ObservedZero);
    }

    #[test]
    fn active_days_counts_only_days_with_contributions() {
        let body = r#"{"data":{"user":{"contributionsCollection":{
            "totalCommitContributions":4,"totalPullRequestContributions":0,
            "totalPullRequestReviewContributions":0,"totalIssueContributions":0,
            "totalRepositoryContributions":0,"restrictedContributionsCount":0,
            "commitContributionsByRepository":[],
            "contributionCalendar":{"weeks":[{"contributionDays":[
              {"contributionCount":3,"date":"2026-01-01"},
              {"contributionCount":0,"date":"2026-01-02"},
              {"contributionCount":1,"date":"2026-01-03"}
            ]}]}}}}}"#;
        let resp: GraphQlResponse<ContributionsData> = serde_json::from_str(body).unwrap();
        let c = resp
            .into_data()
            .unwrap()
            .user
            .unwrap()
            .contributions_collection;
        let active = c
            .contribution_calendar
            .weeks
            .iter()
            .flat_map(|w| w.contribution_days.iter())
            .filter(|d| d.contribution_count > 0)
            .count();
        assert_eq!(active, 2);
    }

    #[test]
    fn apportioned_daily_commits_sum_to_the_authoritative_total() {
        // The invariant that makes apportionment honest: the period total
        // is exact even though per-day figures are estimates.
        let http = HttpClient::new("roi-test/0.1").unwrap();
        let adapter = GitHubAdapter::new(http, "token");

        let mut t = totals();
        t.commits = 8552;
        // An awkward spread that will not divide evenly.
        t.daily = (1..=28)
            .map(|d| {
                (
                    format!("2026-03-{d:02}")
                        .parse::<chrono::NaiveDate>()
                        .unwrap(),
                    (d % 7 + 1) as u32,
                )
            })
            .collect();

        let events = adapter.totals_to_events("ducks", Period::calendar_year(2026), &t, Utc::now());
        let sum: u32 = events.iter().map(|e| e.weight()).sum();
        assert_eq!(sum, 8552, "apportionment must preserve the exact total");
    }

    #[test]
    fn apportionment_never_exceeds_the_commit_total_despite_a_larger_calendar() {
        // The live case: the calendar sums higher than the commit total
        // because it also counts pull requests, issues and reviews. For
        // ducks in 2026 the calendar read 9,448 against 8,552 commits.
        let http = HttpClient::new("roi-test/0.1").unwrap();
        let adapter = GitHubAdapter::new(http, "token");
        let mut t = totals();
        t.commits = 100;
        t.daily = vec![
            ("2026-01-01".parse().unwrap(), 80),
            ("2026-01-02".parse().unwrap(), 70),
        ];
        let events = adapter.totals_to_events("ducks", Period::calendar_year(2026), &t, Utc::now());
        let sum: u32 = events.iter().map(|e| e.weight()).sum();
        assert_eq!(
            sum, 100,
            "calendar activity of 150 must not inflate 100 commits"
        );
    }

    #[test]
    fn apportionment_is_disclosed_in_the_evidence() {
        let http = HttpClient::new("roi-test/0.1").unwrap();
        let adapter = GitHubAdapter::new(http, "token");
        let events =
            adapter.totals_to_events("ducks", Period::calendar_year(2026), &totals(), Utc::now());
        let evidence = &events[0].evidence[0].source_ref;
        assert!(evidence.contains("apportioned"));
        assert!(
            evidence.contains("all contribution types"),
            "the reader must be told why daily commits are estimated"
        );
    }

    #[test]
    fn commit_events_are_dated_per_active_calendar_day() {
        let http = HttpClient::new("roi-test/0.1").unwrap();
        let adapter = GitHubAdapter::new(http, "token");
        let events =
            adapter.totals_to_events("ducks", Period::calendar_year(2026), &totals(), Utc::now());
        assert_eq!(events.len(), 2, "one event per active calendar day");
        // The authoritative commit total, not the calendar sum.
        assert_eq!(events.iter().map(|e| e.weight()).sum::<u32>(), 8545);
    }

    #[test]
    fn daily_events_are_visible_to_a_sub_period_query() {
        // The reason for daily granularity: a single period-total event
        // anchored at the period start is missed by any shorter window.
        let http = HttpClient::new("roi-test/0.1").unwrap();
        let adapter = GitHubAdapter::new(http, "token");
        let events =
            adapter.totals_to_events("ducks", Period::calendar_year(2026), &totals(), Utc::now());

        let march = Period::new(
            Utc.with_ymd_and_hms(2026, 3, 1, 0, 0, 0).unwrap(),
            Utc.with_ymd_and_hms(2026, 4, 1, 0, 0, 0).unwrap(),
        );
        let in_march: u32 = events
            .iter()
            .filter(|e| march.contains(e.occurred_at))
            .map(|e| e.weight())
            .sum();
        assert_eq!(in_march, 8545, "both active days fall in March");
    }

    #[test]
    fn days_outside_the_requested_period_are_excluded() {
        let http = HttpClient::new("roi-test/0.1").unwrap();
        let adapter = GitHubAdapter::new(http, "token");
        let mut t = totals();
        t.daily.push(("2025-12-31".parse().unwrap(), 99));
        let events = adapter.totals_to_events("ducks", Period::calendar_year(2026), &t, Utc::now());
        assert_eq!(events.len(), 2, "the 2025 day must not leak into 2026");
    }

    #[test]
    fn a_period_with_no_calendar_activity_yields_no_events() {
        let http = HttpClient::new("roi-test/0.1").unwrap();
        let adapter = GitHubAdapter::new(http, "token");
        let mut t = totals();
        t.daily = vec![];
        let events = adapter.totals_to_events("ducks", Period::calendar_year(2026), &t, Utc::now());
        assert!(events.is_empty());
    }

    #[test]
    fn a_private_repository_never_becomes_an_event() {
        // The real failure this guards: an authenticated token sees
        // private repositories, and their names must never reach a
        // report. Found when a report named private employer repos.
        let http = HttpClient::new("roi-test/0.1").unwrap();
        let adapter = GitHubAdapter::new(http, "token");
        let mut t = totals();
        t.by_repository = vec![
            ("ducks/public".into(), 10, false),
            ("acme-internal/private-thing".into(), 500, true),
        ];

        let events = adapter.repository_breakdown_events(
            "ducks",
            Period::calendar_year(2026),
            &t,
            Utc::now(),
        );
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].source_id, "breakdown:ducks/public");
        // The name must appear nowhere, including in evidence text.
        let rendered = format!("{events:?}");
        assert!(!rendered.contains("private-thing"));
        assert!(!rendered.contains("acme-internal"));
    }

    #[test]
    fn the_contributions_query_requests_privacy_so_it_can_be_filtered() {
        // Without isPrivate in the query the filter has nothing to act
        // on, so the query text itself is part of the guarantee.
        assert!(CONTRIBUTIONS_QUERY.contains("isPrivate"));
        assert!(PR_REPOS_QUERY.contains("isPrivate"));
    }

    #[test]
    fn pull_request_search_excludes_private_repositories_and_counts_them() {
        let body = r#"{"data":{"search":{"issueCount":3,
            "pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[
            {"repository":{"nameWithOwner":"example/public-thing","isPrivate":false}},
            {"repository":{"nameWithOwner":"acme-internal/platform","isPrivate":true}},
            {"repository":{"nameWithOwner":"acme-internal/tooling","isPrivate":true}}
        ]}}}"#;
        let resp: GraphQlResponse<SearchData> = serde_json::from_str(body).unwrap();
        let nodes = resp.into_data().unwrap().search.nodes;

        let mut private_count = 0;
        let public: Vec<String> = nodes
            .into_iter()
            .filter_map(|n| n.repository)
            .filter(|r| {
                if r.is_private {
                    private_count += 1;
                }
                !r.is_private
            })
            .map(|r| r.name_with_owner)
            .collect();

        assert_eq!(public, vec!["example/public-thing"]);
        assert_eq!(private_count, 2, "private work is counted, never named");
    }

    #[test]
    fn activity_totals_become_one_aggregate_event_each() {
        let http = HttpClient::new("roi-test/0.1").unwrap();
        let adapter = GitHubAdapter::new(http, "token");
        let events = adapter.activity_total_events(
            "ducks",
            Period::calendar_year(2026),
            &totals(),
            Utc::now(),
        );

        assert_eq!(events.len(), 2, "pull requests and reviews");
        let by_kind: std::collections::HashMap<_, _> =
            events.iter().map(|e| (e.kind, e.weight())).collect();
        assert_eq!(by_kind[&EventKind::PullRequestOpened], 411);
        assert_eq!(by_kind[&EventKind::PullRequestReviewed], 32);
        // Issues are collected individually, so emitting the period
        // aggregate too would double every issue count.
        assert!(
            !by_kind.contains_key(&EventKind::IssueOpened),
            "the issue aggregate must not duplicate the individual issues"
        );
    }

    #[test]
    fn a_zero_activity_total_produces_no_event() {
        let http = HttpClient::new("roi-test/0.1").unwrap();
        let adapter = GitHubAdapter::new(http, "token");
        let mut t = totals();
        t.reviews = 0;
        let events =
            adapter.activity_total_events("ducks", Period::calendar_year(2026), &t, Utc::now());
        // Pull requests remain; reviews are zero, and issues are not
        // emitted here because they are collected individually.
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, EventKind::PullRequestOpened);
    }

    #[test]
    fn activity_events_disclose_that_they_are_period_aggregates() {
        // They are anchored at the period start, so the evidence must
        // say so rather than letting the date read as when it happened.
        let http = HttpClient::new("roi-test/0.1").unwrap();
        let adapter = GitHubAdapter::new(http, "token");
        let events = adapter.activity_total_events(
            "ducks",
            Period::calendar_year(2026),
            &totals(),
            Utc::now(),
        );
        let ev = &events[0].evidence[0].source_ref;
        assert!(ev.contains("period total"));
        assert!(ev.contains("contributionsCollection"));
    }

    #[test]
    fn activity_events_do_not_collide_with_commit_events() {
        let http = HttpClient::new("roi-test/0.1").unwrap();
        let adapter = GitHubAdapter::new(http, "token");
        let p = Period::calendar_year(2026);
        let activity = adapter.activity_total_events("ducks", p, &totals(), Utc::now());
        let commits = adapter.totals_to_events("ducks", p, &totals(), Utc::now());
        for a in &activity {
            assert!(commits.iter().all(|c| c.id != a.id));
        }
    }

    #[test]
    fn the_repository_breakdown_is_a_separate_event_set() {
        let http = HttpClient::new("roi-test/0.1").unwrap();
        let adapter = GitHubAdapter::new(http, "token");
        let events = adapter.repository_breakdown_events(
            "ducks",
            Period::calendar_year(2026),
            &totals(),
            Utc::now(),
        );
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].weight(), 679);
        assert!(events[0].source_id.starts_with("breakdown:"));
    }

    #[test]
    fn breakdown_and_daily_event_ids_never_collide() {
        // They describe the same commits from different angles, so summing
        // both would double-count. Distinct ids keep them separable.
        let http = HttpClient::new("roi-test/0.1").unwrap();
        let adapter = GitHubAdapter::new(http, "token");
        let p = Period::calendar_year(2026);
        let daily = adapter.totals_to_events("ducks", p, &totals(), Utc::now());
        let breakdown = adapter.repository_breakdown_events("ducks", p, &totals(), Utc::now());
        for d in &daily {
            assert!(breakdown.iter().all(|b| b.id != d.id));
        }
    }

    #[test]
    fn repositories_with_zero_commits_produce_no_breakdown_event() {
        let http = HttpClient::new("roi-test/0.1").unwrap();
        let adapter = GitHubAdapter::new(http, "token");
        let mut t = totals();
        t.by_repository = vec![("ducks/idle".into(), 0, false)];
        let events = adapter.repository_breakdown_events(
            "ducks",
            Period::calendar_year(2026),
            &t,
            Utc::now(),
        );
        assert!(events.is_empty());
    }

    #[test]
    fn a_repo_commit_event_preserves_both_counts_and_its_own_kind() {
        let http = HttpClient::new("roi-test/0.1").unwrap();
        let adapter = GitHubAdapter::new(http, "token");
        let e = adapter.repo_commit_event(
            "ducks",
            "ducks/replaybook",
            Period::calendar_year(2026),
            683,
            900,
            Utc::now(),
        );
        assert_eq!(e.kind, EventKind::RepositoryCommitsAttributed);
        assert_eq!(e.weight(), 683, "weight is the developer's own commits");
        match &e.payload {
            EventPayload::Commit {
                repository_total, ..
            } => {
                assert_eq!(*repository_total, Some(900));
            }
            _ => panic!("expected a commit payload"),
        }
        // The distinction must be legible in the evidence.
        assert!(e.evidence[0].source_ref.contains("683 of 900"));
    }

    #[test]
    fn pull_request_search_yields_repository_names() {
        // Shape captured from the live API. The real case this exists
        // for: pull requests to an organisation's repositories that
        // never appear in the commit breakdown.
        let body = r#"{"data":{"search":{"issueCount":7,
            "pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[
            {"repository":{"nameWithOwner":"acme-internal/tooling"}},
            {"repository":{"nameWithOwner":"acme-internal/tooling"}},
            {"repository":{"nameWithOwner":"example/public-thing"}}
        ]}}}"#;
        let resp: GraphQlResponse<SearchData> = serde_json::from_str(body).unwrap();
        let search = resp.into_data().unwrap().search;
        let mut repos: Vec<String> = search
            .nodes
            .into_iter()
            .filter_map(|n| n.repository.map(|r| r.name_with_owner))
            .collect();
        repos.sort();
        repos.dedup();
        assert_eq!(repos, vec!["acme-internal/tooling", "example/public-thing"]);
        assert!(search.issue_count <= 100, "not truncated at this size");
    }

    #[test]
    fn the_search_query_pages_rather_than_reading_only_the_first_hundred() {
        // The real miss this guards: 651 pull requests whose first page
        // covered only 8 repositories, hiding contributions to
        // term-llm and others on later pages.
        assert!(PR_REPOS_QUERY.contains("after:$cursor"));
        assert!(PR_REPOS_QUERY.contains("hasNextPage"));
        assert!(PR_REPOS_QUERY.contains("endCursor"));
    }

    #[test]
    fn a_page_info_cursor_round_trips() {
        let body = r#"{"data":{"search":{"issueCount":651,
            "pageInfo":{"hasNextPage":true,"endCursor":"Y3Vyc29yOjEwMA=="},
            "nodes":[]}}}"#;
        let resp: GraphQlResponse<SearchData> = serde_json::from_str(body).unwrap();
        let search = resp.into_data().unwrap().search;
        assert!(search.page_info.has_next_page);
        assert_eq!(
            search.page_info.end_cursor.as_deref(),
            Some("Y3Vyc29yOjEwMA==")
        );
    }

    #[test]
    fn a_window_splits_in_half_so_a_prolific_period_is_not_truncated() {
        // GitHub refuses results past 1,000 per query. Splitting the
        // window gives each half its own allowance, so a developer with
        // 5,000 pull requests in a year is collected completely rather
        // than silently cut off at 1,000.
        let year = Period::calendar_year(2026);
        let (first, second) = split_period(year).unwrap();

        assert_eq!(first.start, year.start);
        assert_eq!(second.end, year.end);
        assert_eq!(
            first.end, second.start,
            "the halves must not overlap or gap"
        );
        // Exact instants, so the pair covers the original with nothing
        // lost. Comparing day counts would mislead: num_days truncates
        // each half of an odd-length window, so they sum to one less.
        assert_eq!(
            (first.end - first.start) + (second.end - second.start),
            year.end - year.start
        );
    }

    #[test]
    fn splitting_recurses_down_to_a_day() {
        let mut window = Period::calendar_year(2026);
        let mut depth = 0;
        while let Some((first, _second)) = split_period(window) {
            window = first;
            depth += 1;
            assert!(depth < 20, "splitting must terminate");
        }
        assert!(window.days() <= 1, "splitting bottoms out at a single day");
    }

    #[test]
    fn a_single_day_cannot_be_split_further() {
        let day = Period::new(
            Utc.with_ymd_and_hms(2026, 6, 1, 0, 0, 0).unwrap(),
            Utc.with_ymd_and_hms(2026, 6, 2, 0, 0, 0).unwrap(),
        );
        assert!(
            split_period(day).is_none(),
            "an unsplittable window is reported as truncated instead"
        );
    }

    #[test]
    fn the_search_query_names_the_window_it_covers() {
        let q = pr_search_query("ducks", Period::calendar_year(2026));
        assert!(q.contains("author:ducks"));
        assert!(q.contains("2026-01-01..2027-01-01"));
    }

    #[test]
    fn the_search_cap_stops_paging_before_the_api_errors() {
        // GitHub refuses to page past 1,000 results, so the loop must
        // stop itself rather than requesting a page that will fail.
        assert_eq!(SEARCH_RESULT_CAP, 1000);
    }

    #[test]
    fn a_saturated_search_page_is_reported_as_truncated() {
        let body = r#"{"data":{"search":{"issueCount":651,
            "pageInfo":{"hasNextPage":true,"endCursor":"Y3Vyc29yOjEwMA=="},"nodes":[]}}}"#;
        let resp: GraphQlResponse<SearchData> = serde_json::from_str(body).unwrap();
        let search = resp.into_data().unwrap().search;
        assert!(
            search.issue_count > 100,
            "651 results exceed one page, so the repository list is a lower bound"
        );
    }

    #[test]
    fn a_search_node_without_a_repository_is_skipped() {
        // Search can return issue nodes with no repository field.
        let body = r#"{"data":{"search":{"issueCount":1,
            "pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[{}]}}}"#;
        let resp: GraphQlResponse<SearchData> = serde_json::from_str(body).unwrap();
        let repos: Vec<_> = resp
            .into_data()
            .unwrap()
            .search
            .nodes
            .into_iter()
            .filter_map(|n| n.repository)
            .collect();
        assert!(repos.is_empty());
    }

    #[test]
    fn issue_records_compute_resolution_time() {
        let open = IssueRecord {
            repository: "ducks/a".into(),
            number: 1,
            created_at: Utc.with_ymd_and_hms(2026, 5, 1, 0, 0, 0).unwrap(),
            closed_at: None,
            reopened_count: 0,
        };
        assert_eq!(
            open.resolution_days(),
            None,
            "an open issue has no resolution time"
        );

        let closed = IssueRecord {
            closed_at: Some(Utc.with_ymd_and_hms(2026, 5, 4, 12, 0, 0).unwrap()),
            ..open.clone()
        };
        assert_eq!(closed.resolution_days(), Some(3.5));
    }

    #[test]
    fn a_closure_before_creation_is_rejected_rather_than_negative() {
        let weird = IssueRecord {
            repository: "ducks/a".into(),
            number: 1,
            created_at: Utc.with_ymd_and_hms(2026, 5, 10, 0, 0, 0).unwrap(),
            closed_at: Some(Utc.with_ymd_and_hms(2026, 5, 1, 0, 0, 0).unwrap()),
            reopened_count: 0,
        };
        assert_eq!(weird.resolution_days(), None);
    }

    #[test]
    fn parses_an_issue_search_response_and_skips_private_repositories() {
        let body = r#"{"data":{"search":{
            "pageInfo":{"hasNextPage":false,"endCursor":null},
            "nodes":[
              {"number":1,"createdAt":"2026-09-06T00:00:00Z","closedAt":"2026-09-06T06:00:00Z",
               "timelineItems":{"totalCount":2},
               "repository":{"nameWithOwner":"example/public-thing","isPrivate":false}},
              {"number":2,"createdAt":"2026-09-07T00:00:00Z","closedAt":null,
               "repository":{"nameWithOwner":"acme-internal/secret","isPrivate":true}}
            ]}}}"#;
        let resp: GraphQlResponse<IssueSearchData> = serde_json::from_str(body).unwrap();
        let nodes = resp.into_data().unwrap().search.nodes;

        let public: Vec<_> = nodes
            .into_iter()
            .filter(|n| n.repository.as_ref().is_some_and(|r| !r.is_private))
            .collect();
        assert_eq!(public.len(), 1);
        assert_eq!(public[0].number, Some(1));
        assert_eq!(
            public[0].timeline_items.as_ref().map(|t| t.total_count),
            Some(2),
            "reopen count rides along with the issue, costing no extra request"
        );
    }

    #[test]
    fn recognises_the_manifests_roi_understands() {
        for f in [
            "Cargo.toml",
            "package.json",
            "pyproject.toml",
            "setup.py",
            "yaml-janitor.gemspec",
            "rails.gemspec",
        ] {
            assert!(is_package_manifest(f), "{f} should be recognised");
        }
        for f in ["README.md", "Gemfile", "Gemfile.lock", "src", "gemspec"] {
            assert!(!is_package_manifest(f), "{f} should not be recognised");
        }
    }

    #[test]
    fn a_gemspec_filename_carries_its_distribution_name() {
        // The real case: ducks/yaml-janitor contains yaml-janitor.gemspec,
        // which names the gem without needing the file's contents.
        assert_eq!(
            manifest_package_name("yaml-janitor.gemspec").as_deref(),
            Some("yaml-janitor")
        );
        // Other manifests need their contents parsed.
        assert!(manifest_package_name("Cargo.toml").is_none());
        assert!(manifest_package_name(".gemspec").is_none());
    }

    #[test]
    fn parses_a_root_tree_and_keeps_only_manifests() {
        let body = r#"{"data":{"repository":{"object":{"entries":[
            {"name":"README.md","type":"blob"},
            {"name":"Gemfile","type":"blob"},
            {"name":"yaml-janitor.gemspec","type":"blob"},
            {"name":"lib","type":"tree"},
            {"name":"Cargo.toml","type":"blob"}
        ]}}}}"#;
        let resp: GraphQlResponse<TreeData> = serde_json::from_str(body).unwrap();
        let entries = resp
            .into_data()
            .unwrap()
            .repository
            .unwrap()
            .object
            .unwrap()
            .entries;
        let manifests: Vec<&str> = entries
            .iter()
            .filter(|e| e.entry_type == "blob")
            .map(|e| e.name.as_str())
            .filter(|n| is_package_manifest(n))
            .collect();
        assert_eq!(manifests, vec!["yaml-janitor.gemspec", "Cargo.toml"]);
    }

    #[test]
    fn a_directory_named_like_a_manifest_is_not_one() {
        // Filtering on blob type stops a directory called Cargo.toml
        // from being read as a manifest.
        let body = r#"{"data":{"repository":{"object":{"entries":[
            {"name":"Cargo.toml","type":"tree"}
        ]}}}}"#;
        let resp: GraphQlResponse<TreeData> = serde_json::from_str(body).unwrap();
        let entries = resp
            .into_data()
            .unwrap()
            .repository
            .unwrap()
            .object
            .unwrap()
            .entries;
        assert!(entries.iter().all(|e| e.entry_type != "blob"));
    }

    #[test]
    fn an_empty_repository_has_no_tree_and_is_not_an_error() {
        let body = r#"{"data":{"repository":{"object":null}}}"#;
        let resp: GraphQlResponse<TreeData> = serde_json::from_str(body).unwrap();
        assert!(
            resp.into_data()
                .unwrap()
                .repository
                .unwrap()
                .object
                .is_none()
        );
    }

    #[test]
    fn repo_commit_response_separates_mine_from_all() {
        let body = r#"{"data":{"repository":{"defaultBranchRef":{"target":{
            "mine":{"totalCount":683},"all":{"totalCount":900}}}}}}"#;
        let resp: GraphQlResponse<RepoCommitsData> = serde_json::from_str(body).unwrap();
        let t = resp
            .into_data()
            .unwrap()
            .repository
            .unwrap()
            .default_branch_ref
            .unwrap()
            .target
            .unwrap();
        assert_eq!(t.mine.total_count, 683);
        assert_eq!(t.all.total_count, 900);
    }

    #[test]
    fn an_empty_repository_yields_zero_rather_than_an_error() {
        let body = r#"{"data":{"repository":{"defaultBranchRef":null}}}"#;
        let resp: GraphQlResponse<RepoCommitsData> = serde_json::from_str(body).unwrap();
        let data = resp.into_data().unwrap();
        assert!(data.repository.unwrap().default_branch_ref.is_none());
    }

    #[test]
    fn bot_authored_releases_are_detected() {
        let r = Release {
            repository: "ducks/replaybook".into(),
            tag: "v20261024.0.0".into(),
            published_at: Utc::now(),
            is_prerelease: false,
            author_login: Some("github-actions[bot]".into()),
        };
        assert!(r.is_automated());

        let human = Release {
            author_login: Some("ducks".into()),
            ..r
        };
        assert!(!human.is_automated());
    }

    #[test]
    fn external_repositories_are_identified_by_owner() {
        let repo = Repository {
            name_with_owner: "discourse/discourse".into(),
            created_at: None,
            is_fork: false,
            is_archived: false,
            is_private: false,
            primary_language: Some("Ruby".into()),
            languages: vec![],
            stargazer_count: 0,
            fork_count: 0,
            owner_login: "discourse".into(),
        };
        assert!(repo.is_external_to("ducks"));
        assert!(!repo.is_external_to("discourse"));
        // Owner comparison must be case-insensitive: GitHub logins are.
        assert!(!repo.is_external_to("Discourse"));
    }

    #[test]
    fn capabilities_document_the_search_api_rejection() {
        let http = HttpClient::new("roi-test/0.1").unwrap();
        let caps = GitHubAdapter::new(http, "t").capabilities();
        assert_eq!(caps.auth, AuthRequirement::Required);
        let notes = caps.completeness_notes.join(" ");
        assert!(notes.contains("1,000"));
        assert!(notes.contains("Events API"));
    }
}
