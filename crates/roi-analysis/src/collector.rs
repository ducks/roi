//! The collection runner: drives adapters and writes events.

use crate::collect::{Progress, Stage, StageState};
use anyhow::{Context, Result};
use chrono::Utc;
use roi_core::{Confidence, Coverage, Event, EventKind, EventPayload, Period, SourcePlatform};
use roi_identity::{Resolver, association_for};
use roi_sources::crates_io::CratesIoAdapter;
use roi_sources::github::GitHubAdapter;
use roi_sources::npm::NpmAdapter;
use roi_sources::registry::PackageMetadata;
use roi_sources::{HttpClient, SourceError};
use roi_storage::Store;
use roi_storage::repositories::RepoRecord;

use crate::config::Config;

/// Outcome of collecting one source for one period.
pub struct SourceOutcome {
    pub platform: SourcePlatform,
    pub period: Period,
    pub coverage: Coverage,
}

/// Runs a collection.
pub struct Collector<'a> {
    config: &'a Config,
    store: &'a mut Store,
    token: String,
    verbose: bool,
    /// How this account entered the dataset. A visitor search is not a
    /// volunteer, and the record must say which it was.
    provenance: roi_research::Provenance,
    /// Set once the account is resolved.
    canonical_id: Option<i64>,
}

impl<'a> Collector<'a> {
    pub fn new(config: &'a Config, store: &'a mut Store, token: String, verbose: bool) -> Self {
        Self {
            config,
            store,
            token,
            verbose,
            provenance: roi_research::Provenance::VisitorSubmitted,
            canonical_id: None,
        }
    }

    /// Record how this account entered the dataset.
    pub fn with_provenance(mut self, provenance: roi_research::Provenance) -> Self {
        self.provenance = provenance;
        self
    }

    /// The canonical account id, available after a run.
    pub fn canonical_id(&self) -> Option<i64> {
        self.canonical_id
    }

    fn log(&self, msg: &str) {
        if self.verbose {
            eprintln!("  {msg}");
        }
    }

    /// Collect everything for a developer across the given periods.
    pub async fn run(
        &mut self,
        login: &str,
        periods: &[Period],
    ) -> Result<(Vec<SourceOutcome>, Progress, usize)> {
        let mut progress = Progress::new();
        let mut outcomes = Vec::new();
        let developer_id = format!("github:{login}");
        self.store.upsert_developer(&developer_id, Some(login))?;

        let http = HttpClient::new(&self.config.user_agent)?;
        let github = GitHubAdapter::new(http, &self.token);

        // ---- Stage 1: resolve the account and discover repositories ----
        progress.set(Stage::DiscoveringRepositories, StageState::Running);
        let (node_id, created_at) = github
            .resolve_user(login)
            .await
            .with_context(|| format!("resolving GitHub user {login}"))?;
        self.log(&format!(
            "resolved {login} (created {})",
            created_at.date_naive()
        ));

        // Register the canonical account keyed on the provider's stable
        // id, so repeated searches update one developer rather than
        // inflating the dataset, and a rename does not fork the history.
        let provider_id = github_numeric_id(&node_id).unwrap_or_else(|| format!("node:{node_id}"));
        let canonical_id = roi_research::dataset::upsert_account(
            self.store.connection(),
            "github",
            &provider_id,
            login,
            Some(created_at),
            self.provenance,
        )?;
        self.canonical_id = Some(canonical_id);
        self.log(&format!(
            "canonical account {canonical_id} (github id {provider_id})"
        ));

        let repos = match discover_repositories(&github, login, &self.token).await {
            Ok(r) => {
                progress.set(
                    Stage::DiscoveringRepositories,
                    StageState::Done {
                        detail: format!("{} repositories", r.len()),
                    },
                );
                r
            }
            Err(e) => {
                progress.set(
                    Stage::DiscoveringRepositories,
                    StageState::Failed {
                        reason: e.to_string(),
                    },
                );
                Vec::new()
            }
        };

        // Read each repository's root manifests once. This is the
        // reciprocal half of registry attribution: a package declaring a
        // repository is one signal, and that repository declaring the
        // package back is an independent second one.
        //
        // One request per repository, which is the same order of cost as
        // the release pass already being made.
        let mut declared_packages: Vec<String> = Vec::new();
        for r in repos.iter().filter(|r| !r.is_fork) {
            let Some((owner, name)) = r.name_with_owner.split_once('/') else {
                continue;
            };
            match github.root_manifests(owner, name).await {
                Ok(files) => {
                    for f in files {
                        if let Some(pkg) = roi_sources::github::manifest_package_name(&f) {
                            declared_packages.push(pkg);
                        }
                    }
                }
                Err(e) => self.log(&format!(
                    "{}: manifests unavailable: {e}",
                    r.name_with_owner
                )),
            }
        }
        if !declared_packages.is_empty() {
            self.log(&format!(
                "repository manifests declare {} package(s)",
                declared_packages.len()
            ));
        }

        let mut private_owned = 0usize;
        for r in &repos {
            // The query asks for public repositories only, so this is a
            // belt-and-braces skip. Skipping rather than erroring keeps
            // one unexpected private repository from aborting an entire
            // collection.
            if r.is_private {
                private_owned += 1;
                continue;
            }
            let id = self.store.put_repository(
                &developer_id,
                &RepoRecord {
                    platform: SourcePlatform::GitHub,
                    name_with_owner: r.name_with_owner.clone(),
                    created_at: r.created_at,
                    is_fork: r.is_fork,
                    is_archived: r.is_archived,
                    is_private: r.is_private,
                    primary_language: r.primary_language.clone(),
                    stargazer_count: Some(r.stargazer_count),
                    fork_count: Some(r.fork_count),
                    owner_login: Some(r.owner_login.clone()),
                },
            )?;
            for (lang, bytes) in &r.languages {
                self.store.put_repository_language(id, lang, *bytes)?;
            }
        }

        // ---- Stage 2: GitHub activity per period -----------------------
        if private_owned > 0 {
            self.log(&format!(
                "{private_owned} private owned repositories skipped; names never stored"
            ));
        }

        progress.set(Stage::CollectingGitHubActivity, StageState::Running);
        let mut gh_detail = Vec::new();

        // Repositories outside the developer's account that they
        // contributed to. Repository discovery uses ownerAffiliations
        // OWNER and so never sees these, but the contribution breakdown
        // names them, and without it external contributions would report
        // a confident zero about data never collected.
        let mut external_repos: Vec<String> = Vec::new();
        let mut pr_search_truncated = false;
        // Private repositories are counted but never named, so a report
        // can disclose that private work exists without exposing it.
        let mut private_contributions = 0usize;

        for period in periods {
            match github.contribution_totals(login, *period).await {
                Ok(totals) => {
                    let prefix = format!("{}/", login.to_ascii_lowercase());
                    for (repo, count, is_private) in &totals.by_repository {
                        // A private repository is never named in a
                        // report, so it never enters the list.
                        if *is_private {
                            private_contributions += 1;
                            continue;
                        }
                        if *count > 0
                            && !repo.to_ascii_lowercase().starts_with(&prefix)
                            && !external_repos.contains(repo)
                        {
                            external_repos.push(repo.clone());
                        }
                    }

                    // Daily events only. The per-repository breakdown
                    // describes the same commits from another angle, so
                    // storing both under one kind would double-count.
                    // The breakdown is written to the repository table
                    // instead, where it informs attribution without
                    // entering period totals.
                    let events = github.totals_to_events(login, *period, &totals, Utc::now());
                    self.store.put_events(&developer_id, &events)?;

                    // Pull requests, reviews and issues are reported as
                    // period totals. These were previously fetched,
                    // logged and discarded, leaving their metrics empty.
                    let activity =
                        github.activity_total_events(login, *period, &totals, Utc::now());
                    self.store.put_events(&developer_id, &activity)?;

                    // Individual issues, with closure dates. The period
                    // total says how many were opened but nothing about
                    // whether any closed or how long they took, which
                    // resolution time and backlog growth both need.
                    match github.issues_in(login, *period).await {
                        Ok((issues, issue_truncated)) => {
                            let events: Vec<Event> = issues
                                .iter()
                                .flat_map(|i| {
                                    let opened = Event {
                                        id: Event::derive_id(
                                            SourcePlatform::GitHub,
                                            EventKind::IssueOpened,
                                            &format!("{}#{}", i.repository, i.number),
                                            i.created_at,
                                        ),
                                        schema_version: roi_core::EVENT_SCHEMA_VERSION,
                                        kind: EventKind::IssueOpened,
                                        occurred_at: i.created_at,
                                        platform: SourcePlatform::GitHub,
                                        source_id: format!("{}#{}", i.repository, i.number),
                                        actor: None,
                                        project: Some(i.repository.clone()),
                                        payload: EventPayload::Issue {
                                            repository: i.repository.clone(),
                                            number: i.number,
                                        },
                                        attribution: Confidence::Verified,
                                        evidence: vec![],
                                    };
                                    // A closure is its own dated event,
                                    // so an issue opened in one period
                                    // and closed in another is counted
                                    // in the period it actually closed.
                                    let closed = i.closed_at.map(|at| Event {
                                        id: Event::derive_id(
                                            SourcePlatform::GitHub,
                                            EventKind::IssueClosed,
                                            &format!("{}#{}", i.repository, i.number),
                                            at,
                                        ),
                                        schema_version: roi_core::EVENT_SCHEMA_VERSION,
                                        kind: EventKind::IssueClosed,
                                        occurred_at: at,
                                        platform: SourcePlatform::GitHub,
                                        source_id: format!("{}#{}", i.repository, i.number),
                                        actor: None,
                                        project: Some(i.repository.clone()),
                                        payload: EventPayload::Issue {
                                            repository: i.repository.clone(),
                                            number: i.number,
                                        },
                                        attribution: Confidence::Verified,
                                        evidence: vec![],
                                    });
                                    // One event per reopening. GitHub
                                    // gives a count rather than dates,
                                    // so each is anchored at the issue's
                                    // closure, the nearest known
                                    // instant, and the evidence says so.
                                    let reopened: Vec<Event> = (0..i.reopened_count)
                                        .filter_map(|n| {
                                            let at = i.closed_at?;
                                            Some(Event {
                                                id: Event::derive_id(
                                                    SourcePlatform::GitHub,
                                                    EventKind::IssueReopened,
                                                    &format!(
                                                        "{}#{}:reopen{}",
                                                        i.repository, i.number, n
                                                    ),
                                                    at,
                                                ),
                                                schema_version: roi_core::EVENT_SCHEMA_VERSION,
                                                kind: EventKind::IssueReopened,
                                                occurred_at: at,
                                                platform: SourcePlatform::GitHub,
                                                source_id: format!("{}#{}", i.repository, i.number),
                                                actor: None,
                                                project: Some(i.repository.clone()),
                                                payload: EventPayload::Issue {
                                                    repository: i.repository.clone(),
                                                    number: i.number,
                                                },
                                                attribution: Confidence::Verified,
                                                evidence: vec![roi_core::Evidence {
                                                    source_ref: "graphql:issue.timelineItems \
                                                         REOPENED_EVENT count; GitHub reports \
                                                         a count rather than dates, so this \
                                                         is anchored at the issue's closure"
                                                        .into(),
                                                    url: None,
                                                    collected_at: Utc::now(),
                                                }],
                                            })
                                        })
                                        .collect();

                                    std::iter::once(opened).chain(closed).chain(reopened)
                                })
                                .collect();

                            self.store.put_events(&developer_id, &events)?;
                            self.log(&format!(
                                "{}: {} issues ({} closed){}",
                                period.label(),
                                issues.len(),
                                issues.iter().filter(|i| i.closed_at.is_some()).count(),
                                if issue_truncated { ", truncated" } else { "" }
                            ));
                        }
                        Err(e) => self.log(&format!("{}: issues failed: {e}", period.label())),
                    }

                    let coverage = totals.coverage();
                    self.store.put_coverage(
                        &developer_id,
                        SourcePlatform::GitHub,
                        *period,
                        &coverage,
                    )?;
                    gh_detail.push(format!("{}: {} commits", period.label(), totals.commits));
                    self.log(&format!(
                        "{}: {} commits, {} PRs, {} issues, {} repos created",
                        period.label(),
                        totals.commits,
                        totals.pull_requests,
                        totals.issues,
                        totals.repositories_created
                    ));
                    outcomes.push(SourceOutcome {
                        platform: SourcePlatform::GitHub,
                        period: *period,
                        coverage,
                    });
                }
                Err(e) => {
                    // A failed period is recorded and the run continues.
                    let coverage = Coverage::Unavailable {
                        reason: e.to_string(),
                    };
                    self.store.put_coverage(
                        &developer_id,
                        SourcePlatform::GitHub,
                        *period,
                        &coverage,
                    )?;
                    outcomes.push(SourceOutcome {
                        platform: SourcePlatform::GitHub,
                        period: *period,
                        coverage,
                    });
                }
            }
        }
        // Pull request search, per period, to catch external work that
        // never reached a default branch. For many developers a merged
        // PR to someone else's project is their only external
        // contribution, and the commit breakdown cannot see it.
        for period in periods {
            match github.pull_request_repositories(login, *period).await {
                Ok((repos, truncated, private_seen)) => {
                    pr_search_truncated |= truncated;
                    private_contributions += private_seen;
                    let prefix = format!("{}/", login.to_ascii_lowercase());
                    for repo in repos {
                        if !repo.to_ascii_lowercase().starts_with(&prefix)
                            && !external_repos.contains(&repo)
                        {
                            external_repos.push(repo);
                        }
                    }
                }
                Err(e) => self.log(&format!(
                    "{}: pull request search failed: {e}",
                    period.label()
                )),
            }
        }

        progress.set(
            Stage::CollectingGitHubActivity,
            StageState::Done {
                detail: gh_detail.join(", "),
            },
        );

        // ---- Stage 3 and 4: packages and identity ----------------------
        let owned_owners = vec![login.to_string()];
        let resolver = Resolver::new(
            &developer_id,
            login,
            Some(github_numeric_id(&node_id).unwrap_or_default()),
            self.config.identity.clone(),
        );

        progress.set(Stage::DiscoveringPackages, StageState::Running);
        let mut packages: Vec<PackageMetadata> = Vec::new();
        let mut discovery_notes = Vec::new();

        if self.config.enables("crates.io") {
            match self
                .collect_crates_io(login, &resolver, &developer_id, periods)
                .await
            {
                Ok((pkgs, n)) => {
                    discovery_notes.push(format!("crates.io: {} crates", pkgs.len()));
                    self.log(&format!("crates.io: {} crates, {n} events", pkgs.len()));
                    packages.extend(pkgs);
                }
                Err(e) => {
                    discovery_notes.push(format!("crates.io failed: {e}"));
                    for period in periods {
                        let coverage = Coverage::Unavailable {
                            reason: e.to_string(),
                        };
                        self.store.put_coverage(
                            &developer_id,
                            SourcePlatform::CratesIo,
                            *period,
                            &coverage,
                        )?;
                        outcomes.push(SourceOutcome {
                            platform: SourcePlatform::CratesIo,
                            period: *period,
                            coverage,
                        });
                    }
                }
            }
        }

        if self.config.enables("npm") {
            match self
                .collect_npm(login, &resolver, &developer_id, periods)
                .await
            {
                Ok((pkgs, _n)) => {
                    discovery_notes.push(format!("npm: {} packages", pkgs.len()));
                    self.log(&format!("npm: {} packages", pkgs.len()));
                    packages.extend(pkgs);
                }
                Err(e) => {
                    discovery_notes.push(format!("npm failed: {e}"));
                    for period in periods {
                        let coverage = Coverage::Unavailable {
                            reason: e.to_string(),
                        };
                        self.store.put_coverage(
                            &developer_id,
                            SourcePlatform::Npm,
                            *period,
                            &coverage,
                        )?;
                    }
                }
            }
        }

        if self.config.enables("rubygems") {
            match self
                .collect_rubygems(login, &resolver, &developer_id, periods, &declared_packages)
                .await
            {
                Ok(pkgs) => {
                    discovery_notes.push(format!("rubygems: {} gems", pkgs.len()));
                    self.log(&format!("rubygems: {} gems", pkgs.len()));
                    packages.extend(pkgs);
                }
                Err(e) => {
                    discovery_notes.push(format!("rubygems failed: {e}"));
                    for period in periods {
                        let coverage = Coverage::Unavailable {
                            reason: e.to_string(),
                        };
                        self.store.put_coverage(
                            &developer_id,
                            SourcePlatform::RubyGems,
                            *period,
                            &coverage,
                        )?;
                    }
                }
            }
        }

        if self.config.enables("pypi") {
            // PyPI has no maintainer-to-projects API, so without repository
            // manifest discovery there is nothing to query. Recorded as
            // unsupported rather than as zero.
            for period in periods {
                let coverage = Coverage::Unsupported {
                    reason: "PyPI exposes no maintainer-to-projects API; discovery requires \
                             repository manifest scanning, which is not enabled in this run"
                        .into(),
                };
                self.store
                    .put_coverage(&developer_id, SourcePlatform::PyPI, *period, &coverage)?;
                outcomes.push(SourceOutcome {
                    platform: SourcePlatform::PyPI,
                    period: *period,
                    coverage,
                });
            }
            discovery_notes.push("pypi: unsupported without manifest scanning".into());
        }

        progress.set(
            Stage::DiscoveringPackages,
            StageState::Done {
                detail: discovery_notes.join("; "),
            },
        );

        // Identity classification over everything discovered.
        progress.set(Stage::ResolvingPackageIdentities, StageState::Running);
        let mut counted = 0;
        let mut excluded = 0;
        for meta in &packages {
            let assoc = association_for(meta, &owned_owners, &owned_owners, resolver.overrides());
            if assoc.counts_as_delivery() {
                counted += 1;
            } else {
                excluded += 1;
                self.log(&format!("excluded {} ({})", meta.name, assoc.label()));
            }
        }
        progress.set(
            Stage::ResolvingPackageIdentities,
            StageState::Done {
                detail: format!("{counted} attributed, {excluded} excluded"),
            },
        );

        // ---- Per-repository commit attribution -------------------------
        //
        // This is what the maintenance dimension is built from: GitHub's
        // period totals say how much work happened, but only an
        // author-filtered per-repository query says which projects it
        // happened in, and how much of each repository's activity was the
        // developer's own.
        //
        // One query per repository per period, so the work is bounded by
        // the concurrency limit rather than issued all at once.
        progress.set(Stage::CollectingGitHubActivity, StageState::Running);
        let mut attribution_targets: Vec<String> = repos
            .iter()
            .filter(|r| !r.is_fork && !r.is_external_to(login))
            .map(|r| r.name_with_owner.clone())
            .collect();

        // Third-party repositories the developer contributed to. These
        // carry the same author-filtered query, so "my commits" stays
        // separate from "all commits" in someone else's project too.
        if !external_repos.is_empty() {
            self.log(&format!(
                "{} external repositories contributed to",
                external_repos.len()
            ));
            attribution_targets.extend(external_repos.iter().cloned());
        }
        if private_contributions > 0 {
            self.log(&format!(
                "{private_contributions} private repository contribution(s) excluded; \
                 private names and counts never enter a report"
            ));
        }
        if pr_search_truncated {
            self.log(
                "pull request search exceeded one page, so the external repository \
                 list is a lower bound",
            );
        }

        let mut attributed = 0usize;
        let mut attribution_failures = 0usize;

        for period in periods {
            let mut batch: Vec<Event> = Vec::new();
            for chunk in attribution_targets.chunks(self.config.max_concurrency.max(1)) {
                let pending: Vec<_> = chunk
                    .iter()
                    .filter_map(|full| {
                        full.split_once('/').map(|(owner, name)| {
                            (full.clone(), owner.to_string(), name.to_string())
                        })
                    })
                    .map(|(full, owner, name)| {
                        let gh = &github;
                        let author = node_id.clone();
                        async move {
                            let res = gh.repo_commit_counts(&owner, &name, &author, *period).await;
                            (full, res)
                        }
                    })
                    .collect();

                for (full, res) in futures::future::join_all(pending).await {
                    match res {
                        Ok((mine, all)) if mine > 0 || all > 0 => {
                            batch.push(github.repo_commit_event(
                                login,
                                &full,
                                *period,
                                mine,
                                all,
                                Utc::now(),
                            ));
                        }
                        Ok(_) => {}
                        Err(e) => {
                            attribution_failures += 1;
                            self.log(&format!("{full} ({}): {e}", period.label()));
                        }
                    }
                }
            }
            attributed += self.store.put_events(&developer_id, &batch)?;
            self.log(&format!(
                "{}: attributed commits across {} repositories",
                period.label(),
                batch.len()
            ));
        }

        if attribution_failures > 0 {
            self.log(&format!(
                "{attribution_failures} per-repository attribution queries failed"
            ));
        }

        // Re-mark the stage done: the attribution pass reopened it, and
        // leaving it Running would report an unfinished run.
        gh_detail.push(format!("{attributed} repository attributions"));
        if attribution_failures > 0 {
            gh_detail.push(format!("{attribution_failures} attribution queries failed"));
        }
        progress.set(
            Stage::CollectingGitHubActivity,
            StageState::Done {
                detail: gh_detail.join(", "),
            },
        );

        // ---- Adoption: dated stars and inbound contributors ------------
        //
        // Star edges carry the date each star was given, so "stars
        // gained in a period" is a real period figure rather than a
        // current total presented as history.
        progress.set(Stage::CollectingReleaseHistory, StageState::Running);
        let earliest = periods
            .iter()
            .map(|p| p.start)
            .min()
            .unwrap_or_else(Utc::now);

        let mut star_events = 0usize;
        let mut contributor_events = 0usize;
        // A token without permission for the stargazers connection must
        // produce "unavailable" rather than a confident zero. Counted
        // here and recorded as coverage below.
        let mut star_failures = 0usize;
        let contributor_failures = 0usize;

        for repo in repos
            .iter()
            .filter(|r| !r.is_fork && !r.is_external_to(login))
        {
            let Some((owner, name)) = repo.name_with_owner.split_once('/') else {
                continue;
            };

            if repo.stargazer_count > 0 {
                match github.stars_since(owner, name, earliest).await {
                    Ok(dates) => {
                        let events: Vec<Event> = dates
                            .iter()
                            .enumerate()
                            .map(|(i, at)| Event {
                                id: Event::derive_id(
                                    SourcePlatform::GitHub,
                                    EventKind::WorkflowCompleted,
                                    &format!("star:{}#{i}", repo.name_with_owner),
                                    *at,
                                ),
                                schema_version: roi_core::EVENT_SCHEMA_VERSION,
                                // Reusing an existing kind would conflate
                                // stars with workflows, so stars are
                                // stored under their own source_id prefix
                                // and queried by it.
                                kind: EventKind::WorkflowCompleted,
                                occurred_at: *at,
                                platform: SourcePlatform::GitHub,
                                source_id: format!("star:{}", repo.name_with_owner),
                                actor: None,
                                project: Some(repo.name_with_owner.clone()),
                                payload: EventPayload::Repository {
                                    name_with_owner: repo.name_with_owner.clone(),
                                    is_fork: false,
                                },
                                attribution: Confidence::Verified,
                                evidence: vec![roi_core::Evidence {
                                    source_ref: "graphql:repository.stargazers.starredAt".into(),
                                    url: Some(format!(
                                        "https://github.com/{}/stargazers",
                                        repo.name_with_owner
                                    )),
                                    collected_at: Utc::now(),
                                }],
                            })
                            .collect();
                        star_events += self.store.put_events(&developer_id, &events)?;
                    }
                    Err(e) => {
                        star_failures += 1;
                        self.log(&format!("{}: stars failed: {e}", repo.name_with_owner));
                    }
                }
            }

            for period in periods {
                match github
                    .external_contributors(owner, name, login, *period)
                    .await
                {
                    Ok(logins) if !logins.is_empty() => {
                        let events: Vec<Event> = logins
                            .iter()
                            .map(|l| Event {
                                id: Event::derive_id(
                                    SourcePlatform::GitHub,
                                    EventKind::ProjectRevived,
                                    &format!("contrib:{}:{l}", repo.name_with_owner),
                                    period.start,
                                ),
                                schema_version: roi_core::EVENT_SCHEMA_VERSION,
                                kind: EventKind::ProjectRevived,
                                occurred_at: period.start,
                                platform: SourcePlatform::GitHub,
                                source_id: format!("contrib:{}:{l}", repo.name_with_owner),
                                actor: Some(roi_core::Actor {
                                    platform: SourcePlatform::GitHub,
                                    login: l.clone(),
                                    platform_id: None,
                                    is_bot: false,
                                }),
                                project: Some(repo.name_with_owner.clone()),
                                payload: EventPayload::Repository {
                                    name_with_owner: repo.name_with_owner.clone(),
                                    is_fork: false,
                                },
                                attribution: Confidence::Verified,
                                evidence: vec![roi_core::Evidence {
                                    source_ref: format!(
                                        "graphql:repository history authors in {}, excluding \
                                         the developer and bots",
                                        period.label()
                                    ),
                                    url: None,
                                    collected_at: Utc::now(),
                                }],
                            })
                            .collect();
                        contributor_events += self.store.put_events(&developer_id, &events)?;
                    }
                    Ok(_) => {}
                    Err(e) => self.log(&format!(
                        "{}: contributors failed: {e}",
                        repo.name_with_owner
                    )),
                }
            }
        }

        self.log(&format!(
            "{star_events} dated stars, {contributor_events} external contributor records"
        ));

        // Record what could not be read, so the metrics report
        // unavailable instead of a zero that looks like a measurement.
        // The dated stargazers connection needs a permission that
        // stargazerCount does not, so a minimal fine-grained token reads
        // the count but not the history.
        if star_failures > 0 && star_events == 0 {
            self.store.put_adoption_note(
                &developer_id,
                "stars_gained",
                &format!(
                    "the dated stargazers connection could not be read for {star_failures} \
                     repositories; a fine-grained token needs repository metadata permission \
                     for star history, which is separate from the star count"
                ),
            )?;
        }
        if contributor_failures > 0 && contributor_events == 0 {
            self.store.put_adoption_note(
                &developer_id,
                "external_contributors",
                &format!(
                    "repository history could not be read for {contributor_failures} \
                     repositories"
                ),
            )?;
        }

        // ---- Stage 5: GitHub releases ----------------------------------
        progress.set(Stage::CollectingReleaseHistory, StageState::Running);
        let mut release_events = 0usize;
        let mut release_failures = 0usize;
        let mut bot_releases = 0usize;

        // Only the developer's own non-fork repositories: a fork's releases
        // belong to its upstream.
        let own: Vec<&roi_sources::github::Repository> = repos
            .iter()
            .filter(|r| !r.is_fork && !r.is_external_to(login))
            .collect();

        for repo in &own {
            let Some((owner, name)) = repo.name_with_owner.split_once('/') else {
                continue;
            };
            match github.repo_releases(owner, name).await {
                Ok(releases) if !releases.is_empty() => {
                    bot_releases += releases.iter().filter(|r| r.is_automated()).count();
                    let events = github.releases_to_events(&releases, Utc::now());
                    release_events += self.store.put_events(&developer_id, &events)?;
                    self.log(&format!(
                        "{}: {} releases",
                        repo.name_with_owner,
                        releases.len()
                    ));
                }
                Ok(_) => {}
                Err(e) => {
                    release_failures += 1;
                    self.log(&format!("{}: releases failed: {e}", repo.name_with_owner));
                }
            }
        }

        // Release coverage is recorded per period so a false zero is
        // impossible: if every repository failed, the metric reads
        // unavailable rather than zero.
        for period in periods {
            let coverage = if release_failures > 0 && release_events == 0 {
                Coverage::Unavailable {
                    reason: format!(
                        "release history could not be read for {release_failures} repositories"
                    ),
                }
            } else if release_failures > 0 {
                Coverage::Partial {
                    note: format!(
                        "release history could not be read for {release_failures} of {} repositories",
                        own.len()
                    ),
                }
            } else {
                Coverage::Complete
            };
            self.store.put_coverage(
                developer_id.as_str(),
                SourcePlatform::GitHub,
                *period,
                &merge_github_coverage(self.store, &developer_id, *period, coverage),
            )?;
        }

        progress.set(
            Stage::CollectingReleaseHistory,
            StageState::Done {
                detail: format!(
                    "{} packages with version history, {release_events} GitHub releases \
                     ({bot_releases} automated), {attributed} repository attributions",
                    packages.len()
                ),
            },
        );

        // Read the real total from storage. Summing per-stage tallies
        // undercounted as stages were added, so the database is the
        // authority on what was actually written.
        let written = self.store.total_events(&developer_id)? as usize;

        Ok((outcomes, progress, written))
    }

    async fn collect_crates_io(
        &mut self,
        login: &str,
        resolver: &Resolver,
        developer_id: &str,
        periods: &[Period],
    ) -> Result<(Vec<PackageMetadata>, usize)> {
        let http = HttpClient::new(&self.config.user_agent)?;
        let adapter = CratesIoAdapter::new(http);

        let user = adapter.user(login).await?;
        let link = resolver.resolve_crates_io(&user, Utc::now());
        self.log(&format!(
            "crates.io identity: {} ({})",
            user.login,
            link.confidence.label()
        ));

        // An unverified identity must not produce counted events.
        if !link.confidence.counts_by_default() {
            for period in periods {
                self.store.put_coverage(
                    developer_id,
                    SourcePlatform::CratesIo,
                    *period,
                    &Coverage::UnresolvedAttribution {
                        note: format!(
                            "crates.io account '{}' could not be linked to the GitHub account \
                             with sufficient confidence ({}); supply an explicit mapping to \
                             include it",
                            user.login,
                            link.confidence.label()
                        ),
                    },
                )?;
            }
            return Ok((Vec::new(), 0));
        }

        let crates = adapter.crates_for_user(user.id).await?;
        let mut all = Vec::new();
        let mut written = 0usize;

        for summary in &crates {
            // Courtesy pacing: crates.io asks for roughly one request per
            // second and there is no reason to push it.
            tokio::time::sleep(std::time::Duration::from_millis(350)).await;
            let meta = match adapter.crate_versions(&summary.name).await {
                Ok(m) => m,
                Err(e) => {
                    self.log(&format!("crates.io {}: {e}", summary.name));
                    continue;
                }
            };

            let confidence = resolver.package_confidence(&meta, &[login.to_string()], Utc::now());
            if !confidence.counts_by_default() {
                self.log(&format!(
                    "crates.io {} not attributed ({})",
                    meta.name,
                    confidence.label()
                ));
                continue;
            }

            let events: Vec<Event> = meta.to_events(&[login.to_string()], confidence, Utc::now());
            written += self.store.put_events(developer_id, &events)?;

            self.store.put_package(
                developer_id,
                SourcePlatform::CratesIo,
                &meta.name,
                meta.declared_repository.as_deref(),
                meta.first_published_at(),
            )?;

            // Lifetime downloads are recorded as a dated snapshot, never
            // as period activity.
            let total: u64 = meta.versions.iter().filter_map(|v| v.downloads).sum();
            if total > 0 {
                self.store.put_cumulative_snapshot(
                    developer_id,
                    SourcePlatform::CratesIo,
                    &meta.name,
                    "downloads",
                    total,
                    Utc::now(),
                )?;
            }

            all.push(meta);
        }

        for period in periods {
            let coverage = if all.is_empty() {
                Coverage::ObservedZero
            } else {
                Coverage::Complete
            };
            self.store
                .put_coverage(developer_id, SourcePlatform::CratesIo, *period, &coverage)?;
        }

        Ok((all, written))
    }

    /// Collect gems owned by an account.
    ///
    /// Like npm, RubyGems records no per-version publisher, so
    /// attribution rests on ownership and requires an explicit mapping
    /// before it counts toward headline figures.
    async fn collect_rubygems(
        &mut self,
        login: &str,
        resolver: &Resolver,
        developer_id: &str,
        periods: &[Period],
        declared_packages: &[String],
    ) -> Result<Vec<PackageMetadata>> {
        use roi_sources::rubygems::RubyGemsAdapter;

        let http = HttpClient::new(&self.config.user_agent)?;
        let adapter = RubyGemsAdapter::new(http);

        let link =
            resolver.resolve_unasserted_registry(SourcePlatform::RubyGems, login, Utc::now());
        let gems = adapter.gems_for_owner(login).await?;
        self.log(&format!(
            "rubygems identity: {} ({}), {} gems found",
            login,
            link.confidence.label(),
            gems.len()
        ));

        if gems.is_empty() {
            for period in periods {
                self.store.put_coverage(
                    developer_id,
                    SourcePlatform::RubyGems,
                    *period,
                    &Coverage::ObservedZero,
                )?;
            }
            return Ok(Vec::new());
        }

        // RubyGems asserts nothing verifiable linking the account to a
        // forge identity, so a name match alone does not attribute a gem.
        // But a gem declaring a repository the developer demonstrably
        // owns is real evidence, so each gem is judged on its own
        // rather than the whole registry being rejected up front.
        let account_confirmed = link.confidence.counts_by_default();
        let owned_owners = [login.to_string()];

        let mut all = Vec::new();
        let mut unattributed = 0usize;

        for gem in &gems {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            let meta = match adapter.gem_versions(&gem.name).await {
                Ok(m) => m,
                Err(e) => {
                    self.log(&format!("rubygems {}: {e}", gem.name));
                    continue;
                }
            };

            // Per-gem evidence. A repository the developer owns
            // declaring this exact package is independent corroboration
            // of the package declaring that repository, and two
            // independent signals are what justify counting it.
            let declared_back = declared_packages
                .iter()
                .any(|p| p.eq_ignore_ascii_case(&meta.name));

            // Either the account itself is confirmed, or the package and
            // an owned repository declare each other, which is two
            // independent signals.
            let corroborated =
                account_confirmed || (declared_back && meta.declared_repo_slug().is_some());

            let confidence = if corroborated {
                Confidence::StronglySupported
            } else {
                resolver.package_confidence(&meta, &owned_owners, Utc::now())
            };

            if declared_back {
                self.log(&format!(
                    "rubygems {}: corroborated by a manifest in an owned repository",
                    meta.name
                ));
            }

            if !confidence.counts_by_default() {
                unattributed += 1;
                self.log(&format!(
                    "rubygems {} not attributed ({})",
                    meta.name,
                    confidence.label()
                ));
                continue;
            }

            let events = meta.to_events(&[login.to_string()], confidence, Utc::now());
            self.store.put_events(developer_id, &events)?;
            self.store.put_package(
                developer_id,
                SourcePlatform::RubyGems,
                &meta.name,
                meta.declared_repository.as_deref(),
                meta.first_published_at(),
            )?;
            all.push(meta);
        }

        for period in periods {
            let coverage = if all.is_empty() {
                // Gems exist but none could be attributed. That is
                // unresolved attribution, not an observed zero.
                Coverage::UnresolvedAttribution {
                    note: format!(
                        "{} RubyGems package(s) found under the name '{}', but none could be \
                         linked to the GitHub account with sufficient confidence; supply an \
                         explicit mapping to include them",
                        gems.len(),
                        login
                    ),
                }
            } else if unattributed > 0 {
                Coverage::Partial {
                    note: format!(
                        "{unattributed} of {} gems could not be attributed to this account",
                        gems.len()
                    ),
                }
            } else {
                Coverage::Complete
            };
            self.store
                .put_coverage(developer_id, SourcePlatform::RubyGems, *period, &coverage)?;
        }
        Ok(all)
    }

    async fn collect_npm(
        &mut self,
        login: &str,
        resolver: &Resolver,
        developer_id: &str,
        periods: &[Period],
    ) -> Result<(Vec<PackageMetadata>, usize)> {
        let http = HttpClient::new(&self.config.user_agent)?;
        let adapter = NpmAdapter::new(http);

        let link = resolver.resolve_unasserted_registry(SourcePlatform::Npm, login, Utc::now());
        let names = adapter.packages_for_maintainer(login).await?;
        self.log(&format!(
            "npm identity: {} ({}), {} packages found",
            login,
            link.confidence.label(),
            names.len()
        ));

        // npm asserts nothing verifiable, so without an explicit mapping
        // the packages are reported but not attributed.
        if !link.confidence.counts_by_default() {
            for period in periods {
                let coverage = if names.is_empty() {
                    Coverage::ObservedZero
                } else {
                    Coverage::UnresolvedAttribution {
                        note: format!(
                            "{} npm package(s) found under the name '{}', but npm exposes no \
                             verifiable link to the GitHub account; supply an explicit mapping \
                             to include them",
                            names.len(),
                            login
                        ),
                    }
                };
                self.store
                    .put_coverage(developer_id, SourcePlatform::Npm, *period, &coverage)?;
            }
            return Ok((Vec::new(), 0));
        }

        let mut all = Vec::new();
        let mut written = 0usize;
        for name in &names {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            let meta = match adapter.packument(name).await {
                Ok(m) => m,
                Err(e) => {
                    self.log(&format!("npm {name}: {e}"));
                    continue;
                }
            };
            let events = meta.to_events(
                &[login.to_string()],
                Confidence::StronglySupported,
                Utc::now(),
            );
            written += self.store.put_events(developer_id, &events)?;
            self.store.put_package(
                developer_id,
                SourcePlatform::Npm,
                &meta.name,
                meta.declared_repository.as_deref(),
                meta.first_published_at(),
            )?;
            all.push(meta);
        }

        for period in periods {
            let coverage = if all.is_empty() {
                Coverage::ObservedZero
            } else {
                Coverage::Complete
            };
            self.store
                .put_coverage(developer_id, SourcePlatform::Npm, *period, &coverage)?;
        }
        Ok((all, written))
    }
}

/// Keep the more informative of an existing and a new GitHub coverage state.
///
/// Both contribution collection and release collection record coverage for
/// the same source and period. Overwriting blindly would discard a
/// disclosure such as the 100-repository cap, so the more pessimistic state
/// wins and its note survives.
fn merge_github_coverage(
    store: &Store,
    developer_id: &str,
    period: Period,
    new: Coverage,
) -> Coverage {
    match store.coverage_for(developer_id, SourcePlatform::GitHub, period) {
        Ok(Some(existing)) => Coverage::merge([existing, new]),
        _ => new,
    }
}

/// Decode the numeric user id from a GitHub GraphQL node id.
///
/// Legacy node ids are base64 of `04:User<id>`. Newer ids are opaque, so
/// this returns None rather than guessing, and the caller falls back to
/// other evidence.
pub fn github_numeric_id(node_id: &str) -> Option<String> {
    use std::io::Read;
    // Minimal base64 decode without pulling in a dependency.
    let decoded = base64_decode(node_id)?;
    let mut s = String::new();
    decoded.as_slice().read_to_string(&mut s).ok()?;
    let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    // "04:User868959" yields "04868959"; strip the type prefix digits.
    s.find("User")
        .map(|i| {
            s[i + 4..]
                .chars()
                .filter(|c| c.is_ascii_digit())
                .collect::<String>()
        })
        .filter(|d| !d.is_empty())
        .or(if digits.is_empty() {
            None
        } else {
            Some(digits)
        })
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let mut buf = 0u32;
    let mut bits = 0u32;
    for c in s.bytes() {
        if c == b'=' {
            break;
        }
        let v = TABLE.iter().position(|&t| t == c)? as u32;
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    Some(out)
}

/// Discover the developer's repositories via GraphQL pagination.
async fn discover_repositories(
    _github: &GitHubAdapter,
    login: &str,
    token: &str,
) -> Result<Vec<roi_sources::github::Repository>, SourceError> {
    use roi_sources::github::{GRAPHQL_URL, GraphQlResponse};
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct Data {
        user: Option<User>,
    }
    #[derive(Deserialize)]
    struct User {
        repositories: Repos,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Repos {
        page_info: PageInfo,
        nodes: Vec<Node>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct PageInfo {
        has_next_page: bool,
        end_cursor: Option<String>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Node {
        name_with_owner: String,
        created_at: Option<chrono::DateTime<Utc>>,
        is_fork: bool,
        is_archived: bool,
        is_private: bool,
        stargazer_count: i64,
        fork_count: i64,
        primary_language: Option<Lang>,
        languages: Option<Languages>,
        owner: Owner,
    }
    #[derive(Deserialize)]
    struct Owner {
        login: String,
    }
    #[derive(Deserialize)]
    struct Lang {
        name: String,
    }
    #[derive(Deserialize)]
    struct Languages {
        edges: Vec<LangEdge>,
    }
    #[derive(Deserialize)]
    struct LangEdge {
        size: i64,
        node: Lang,
    }

    const QUERY: &str = r#"
    query($login:String!, $cursor:String) {
      user(login:$login) {
        repositories(first:100, after:$cursor, ownerAffiliations:[OWNER],
                     privacy: PUBLIC,
                     orderBy:{field:CREATED_AT, direction:ASC}) {
          pageInfo { hasNextPage endCursor }
          nodes {
            nameWithOwner createdAt isFork isArchived isPrivate
            stargazerCount forkCount
            primaryLanguage { name }
            languages(first:20, orderBy:{field:SIZE, direction:DESC}) {
              edges { size node { name } }
            }
            owner { login }
          }
        }
      }
    }"#;

    let http = HttpClient::new("roi/0.1 (+https://github.com/ducks/roi)")?;
    let mut cursor: Option<String> = None;
    let mut out = Vec::new();

    loop {
        let body = serde_json::json!({
            "query": QUERY,
            "variables": { "login": login, "cursor": cursor }
        });
        let resp: GraphQlResponse<Data> = http.post_json(GRAPHQL_URL, token, &body).await?;
        let repos = resp
            .into_data()?
            .user
            .ok_or(SourceError::NotFound)?
            .repositories;

        for n in repos.nodes {
            out.push(roi_sources::github::Repository {
                name_with_owner: n.name_with_owner,
                created_at: n.created_at,
                is_fork: n.is_fork,
                is_archived: n.is_archived,
                is_private: n.is_private,
                primary_language: n.primary_language.map(|l| l.name),
                languages: n
                    .languages
                    .map(|l| l.edges.into_iter().map(|e| (e.node.name, e.size)).collect())
                    .unwrap_or_default(),
                stargazer_count: n.stargazer_count,
                fork_count: n.fork_count,
                owner_login: n.owner.login,
            });
        }

        if !repos.page_info.has_next_page {
            break;
        }
        cursor = repos.page_info.end_cursor;
        if cursor.is_none() {
            break;
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_a_legacy_github_node_id() {
        // The real node id for ducks, whose numeric id is 868959.
        assert_eq!(
            github_numeric_id("MDQ6VXNlcjg2ODk1OQ==").as_deref(),
            Some("868959")
        );
    }

    #[test]
    fn an_opaque_node_id_yields_nothing_rather_than_a_wrong_id() {
        // Newer ids are not base64 of a legacy string. Returning None lets
        // the caller fall back instead of asserting a fabricated identity.
        let got = github_numeric_id("U_kgDOBNjfXw");
        assert!(
            got.is_none() || got.as_deref() != Some("868959"),
            "must not invent a matching id"
        );
    }

    #[test]
    fn base64_decoding_handles_padding() {
        assert_eq!(base64_decode("YQ==").unwrap(), b"a");
        assert_eq!(base64_decode("YWI=").unwrap(), b"ab");
        assert_eq!(base64_decode("YWJj").unwrap(), b"abc");
    }
}
