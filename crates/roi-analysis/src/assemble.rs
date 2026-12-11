//! Reading metrics out of storage into a report.
//!
//! Shared by the CLI and the web app so a web report is reproducible from
//! the command line. Every metric reads its coverage from the recorded
//! source coverage, so a failed collection surfaces as unavailable rather
//! than as zero.

use crate::release::associate_releases;
use crate::report::{Report, ReportBuilder};
use anyhow::Result;
use roi_core::{Coverage, EventKind, Period, PeriodPair, SourcePlatform};
use roi_metrics::MetricValue;
use roi_storage::Store;
use roi_storage::events::ActorFilter;

/// Record an analyzed account's per-metric eligibility in the research
/// dataset.
///
/// Called after a report is built, using the same metric values the
/// individual report shows, so the individual and aggregate views cannot
/// diverge. Coverage drives eligibility rather than the bare numbers,
/// because a zero from a failed fetch and a measured zero mean opposite
/// things.
pub fn record_research_eligibility(
    store: &Store,
    canonical_id: i64,
    report: &Report,
) -> Result<usize> {
    let mut recorded = 0;
    for section in &report.sections {
        for m in &section.metrics {
            let eligibility = roi_research::evaluate(
                m.baseline.value,
                m.baseline.coverage.is_comparable(),
                m.comparison.value,
                m.comparison.coverage.is_comparable(),
                m.coverage.detail().unwrap_or("not collected"),
            );
            roi_research::dataset::put_eligibility(
                store.connection(),
                canonical_id,
                &m.id,
                report.baseline,
                report.comparison,
                &eligibility,
            )?;
            recorded += 1;
        }
    }
    Ok(recorded)
}

/// Build a report from stored events.
pub fn build_report(
    store: &Store,
    developer_id: &str,
    display_name: &str,
    periods: PeriodPair,
    exclude_bots: bool,
    maintenance_threshold: u32,
    language_threshold: f64,
) -> Result<Report> {
    let filter = if exclude_bots {
        ActorFilter::ExcludeBots
    } else {
        ActorFilter::All
    };

    let mut builder = ReportBuilder::new(display_name, periods);

    // Coverage recorded at collection time decides whether a zero is real.
    let gh_cov =
        |p: Period| coverage_or_unavailable(store, developer_id, SourcePlatform::GitHub, p);
    // Registry coverage across the configured registries.
    //
    // Merging every registry's state outright would let one unsupported
    // source erase real data from another: PyPI being unqueryable does not
    // make collected crates.io publications unknown. So a metric stays
    // usable when at least one registry succeeded, and the registries that
    // did not contribute are named in the coverage note instead.
    let reg_cov = |p: Period| {
        const REGISTRIES: [SourcePlatform; 4] = [
            SourcePlatform::CratesIo,
            SourcePlatform::Npm,
            SourcePlatform::PyPI,
            SourcePlatform::RubyGems,
        ];
        let states: Vec<(SourcePlatform, Coverage)> = REGISTRIES
            .into_iter()
            .map(|plat| (plat, coverage_or_unavailable(store, developer_id, plat, p)))
            .collect();

        let contributing: Vec<&'static str> = states
            .iter()
            .filter(|(_, c)| c.is_comparable())
            .map(|(plat, _)| plat.slug())
            .collect();

        // Nothing succeeded, so the metric genuinely has no basis.
        if contributing.is_empty() {
            return Coverage::merge(states.into_iter().map(|(_, c)| c));
        }

        let missing: Vec<String> = states
            .iter()
            .filter(|(_, c)| !c.is_comparable())
            .map(|(plat, c)| format!("{} ({})", plat.slug(), c.label()))
            .collect();

        if missing.is_empty() {
            Coverage::merge(states.into_iter().map(|(_, c)| c))
        } else {
            Coverage::Partial {
                note: format!(
                    "covers {} only; not included: {}",
                    contributing.join(", "),
                    missing.join(", ")
                ),
            }
        }
    };

    // ---- Development activity ------------------------------------------
    builder = builder.metric(
        "commits_authored",
        counted(
            store,
            developer_id,
            EventKind::CommitAuthored,
            periods.baseline,
            filter,
            gh_cov(periods.baseline),
        )?,
        counted(
            store,
            developer_id,
            EventKind::CommitAuthored,
            periods.comparison,
            filter,
            gh_cov(periods.comparison),
        )?,
    );

    builder = builder.metric(
        "active_days",
        value_with(
            store.active_days(developer_id, periods.baseline, filter)? as f64,
            periods.baseline,
            gh_cov(periods.baseline),
        ),
        value_with(
            store.active_days(developer_id, periods.comparison, filter)? as f64,
            periods.comparison,
            gh_cov(periods.comparison),
        ),
    );

    // Period totals GitHub reports directly, stored as one aggregate
    // event each and summed by weight.
    for (id, kind) in [
        ("pull_requests_opened", EventKind::PullRequestOpened),
        ("pull_requests_reviewed", EventKind::PullRequestReviewed),
    ] {
        builder = builder.metric(
            id,
            counted(
                store,
                developer_id,
                kind,
                periods.baseline,
                filter,
                gh_cov(periods.baseline),
            )?,
            counted(
                store,
                developer_id,
                kind,
                periods.comparison,
                filter,
                gh_cov(periods.comparison),
            )?,
        );
    }

    // Issues are counted from individually collected records rather
    // than a period aggregate, so the count also supports resolution
    // time and backlog growth.
    builder = builder.metric(
        "issues_opened",
        counted(
            store,
            developer_id,
            EventKind::IssueOpened,
            periods.baseline,
            filter,
            gh_cov(periods.baseline),
        )?,
        counted(
            store,
            developer_id,
            EventKind::IssueOpened,
            periods.comparison,
            filter,
            gh_cov(periods.comparison),
        )?,
    );

    // Owner-authored commits in their own repositories. Deliberately
    // distinct from the total by anyone: a repository receiving many
    // commits does not mean its owner authored them.
    // Owner-authored commits in the developer's own repositories.
    // Must use the same ownership filter as the total below, or the
    // pair inverts: attribution is collected for third-party
    // repositories too.
    builder = builder.metric(
        "commits_authored_in_owned_repos",
        value_with(
            store.owned_repository_commits_in(developer_id, display_name, periods.baseline)? as f64,
            periods.baseline,
            gh_cov(periods.baseline),
        ),
        value_with(
            store.owned_repository_commits_in(developer_id, display_name, periods.comparison)?
                as f64,
            periods.comparison,
            gh_cov(periods.comparison),
        ),
    );

    // ROI does not collect an archive timestamp, so this is a current
    // count rather than a period figure, shown as a snapshot.
    let archived_total = store.repositories_archived_count(developer_id)?;
    builder = builder.metric(
        "projects_archived",
        MetricValue::unsupported(
            periods.baseline,
            "archive timestamps are not collected, so projects archived during a specific \
             period cannot be counted",
        ),
        MetricValue {
            value: Some(archived_total as f64),
            coverage: Coverage::Unsupported {
                reason: "a current count of archived repositories, not a period figure: ROI \
                         does not collect the date a repository was archived"
                    .into(),
            },
            period: periods.comparison,
        },
    );

    // ---- Delivery and distribution -------------------------------------
    let releases_b = logical_releases(store, developer_id, periods.baseline, filter)?;
    let releases_c = logical_releases(store, developer_id, periods.comparison, filter)?;

    builder = builder.metric(
        "unique_logical_releases",
        value_with(
            releases_b.0 as f64,
            periods.baseline,
            reg_cov(periods.baseline),
        ),
        value_with(
            releases_c.0 as f64,
            periods.comparison,
            reg_cov(periods.comparison),
        ),
    );
    builder = builder.metric(
        "distribution_events",
        value_with(
            releases_b.1 as f64,
            periods.baseline,
            reg_cov(periods.baseline),
        ),
        value_with(
            releases_c.1 as f64,
            periods.comparison,
            reg_cov(periods.comparison),
        ),
    );
    builder = builder.metric(
        "distribution_channels_used",
        value_with(
            releases_b.2 as f64,
            periods.baseline,
            reg_cov(periods.baseline),
        ),
        value_with(
            releases_c.2 as f64,
            periods.comparison,
            reg_cov(periods.comparison),
        ),
    );

    builder = builder.metric(
        "package_versions_published",
        counted(
            store,
            developer_id,
            EventKind::PackageVersionPublished,
            periods.baseline,
            filter,
            reg_cov(periods.baseline),
        )?,
        counted(
            store,
            developer_id,
            EventKind::PackageVersionPublished,
            periods.comparison,
            filter,
            reg_cov(periods.comparison),
        )?,
    );
    builder = builder.metric(
        "packages_first_published",
        counted(
            store,
            developer_id,
            EventKind::PackageFirstPublished,
            periods.baseline,
            filter,
            reg_cov(periods.baseline),
        )?,
        counted(
            store,
            developer_id,
            EventKind::PackageFirstPublished,
            periods.comparison,
            filter,
            reg_cov(periods.comparison),
        )?,
    );
    builder = builder.metric(
        "github_releases",
        counted(
            store,
            developer_id,
            EventKind::ReleasePublished,
            periods.baseline,
            filter,
            gh_cov(periods.baseline),
        )?,
        counted(
            store,
            developer_id,
            EventKind::ReleasePublished,
            periods.comparison,
            filter,
            gh_cov(periods.comparison),
        )?,
    );

    // ---- Repositories created (from repository metadata) ---------------
    let created_b = store
        .repositories_created_in(developer_id, periods.baseline)?
        .len();
    let created_c = store
        .repositories_created_in(developer_id, periods.comparison)?
        .len();
    builder = builder.metric(
        "repositories_created",
        value_with(created_b as f64, periods.baseline, gh_cov(periods.baseline)),
        value_with(
            created_c as f64,
            periods.comparison,
            gh_cov(periods.comparison),
        ),
    );

    // Share of new projects reaching distribution. Only meaningful when
    // repositories were actually created.
    builder = builder.metric(
        "new_project_distribution_rate",
        rate(
            releases_b.3 as f64,
            created_b as f64,
            periods.baseline,
            gh_cov(periods.baseline),
        ),
        rate(
            releases_c.3 as f64,
            created_c as f64,
            periods.comparison,
            gh_cov(periods.comparison),
        ),
    );
    builder = builder.metric(
        "projects_reaching_first_release",
        value_with(
            releases_b.3 as f64,
            periods.baseline,
            reg_cov(periods.baseline),
        ),
        value_with(
            releases_c.3 as f64,
            periods.comparison,
            reg_cov(periods.comparison),
        ),
    );

    // Commits per active day, a derived rate.
    builder = builder.metric(
        "commits_per_active_day",
        per_active_day(
            store,
            developer_id,
            periods.baseline,
            filter,
            gh_cov(periods.baseline),
        )?,
        per_active_day(
            store,
            developer_id,
            periods.comparison,
            filter,
            gh_cov(periods.comparison),
        )?,
    );

    // ---- Engineering breadth -------------------------------------------
    let ecosystems_b = store
        .ecosystems_entered_in(developer_id, periods.baseline)?
        .len();
    let ecosystems_c = store
        .ecosystems_entered_in(developer_id, periods.comparison)?
        .len();

    builder = builder.metric(
        "ecosystems_entered",
        value_with(
            ecosystems_b as f64,
            periods.baseline,
            reg_cov(periods.baseline),
        ),
        value_with(
            ecosystems_c as f64,
            periods.comparison,
            reg_cov(periods.comparison),
        ),
    );

    // Language counts are derived from byte shares as they are today,
    // not from what was written during the period. The number is the
    // best available signal and is reported, but its coverage says
    // plainly that it is current-state data, so a reader cannot mistake
    // it for historical evidence.
    let langs_b = store.languages_used_in(developer_id, periods.baseline, language_threshold)?;
    let langs_c = store.languages_used_in(developer_id, periods.comparison, language_threshold)?;

    let language_caveat = |n: usize| -> Coverage {
        if n == 0 {
            Coverage::ObservedZero
        } else {
            Coverage::Partial {
                note: format!(
                    "counts a language once it exceeds {:.0}% of a repository's bytes, in \
                     at least one repository worked on during this period. GitHub reports \
                     current bytes, not what was written during the period, so this is \
                     current-state evidence rather than historical",
                    language_threshold * 100.0
                ),
            }
        }
    };

    builder = builder.metric(
        "languages_used",
        value_with(
            langs_b.len() as f64,
            periods.baseline,
            language_caveat(langs_b.len()),
        ),
        value_with(
            langs_c.len() as f64,
            periods.comparison,
            language_caveat(langs_c.len()),
        ),
    );

    // ---- Maintenance and breadth, from per-repository attribution ------
    let maintained_b = store
        .repositories_maintained_in(developer_id, periods.baseline, maintenance_threshold)?
        .len();
    let maintained_c = store
        .repositories_maintained_in(developer_id, periods.comparison, maintenance_threshold)?
        .len();

    builder = builder.metric(
        "older_projects_maintained",
        value_with(
            maintained_b as f64,
            periods.baseline,
            gh_cov(periods.baseline),
        ),
        value_with(
            maintained_c as f64,
            periods.comparison,
            gh_cov(periods.comparison),
        ),
    );

    // Creation outpacing upkeep is the thing this ratio exposes. A zero
    // denominator makes it undefined, not zero.
    builder = builder.metric(
        "new_to_maintained_ratio",
        ratio_metric(
            created_b as f64,
            maintained_b as f64,
            periods.baseline,
            gh_cov(periods.baseline),
        ),
        ratio_metric(
            created_c as f64,
            maintained_c as f64,
            periods.comparison,
            gh_cov(periods.comparison),
        ),
    );

    let (own_b, external_b) =
        store.repositories_touched_in(developer_id, periods.baseline, display_name)?;
    let (own_c, external_c) =
        store.repositories_touched_in(developer_id, periods.comparison, display_name)?;
    let _ = (own_b, own_c);

    // A zero here cannot be asserted as an observed zero when the
    // per-repository breakdown is saturated: the cap truncates the list,
    // so an external repository may simply have fallen off it.
    let external_cov = |p: Period, n: usize| -> Coverage {
        let base = gh_cov(p);
        if n == 0 && matches!(base, Coverage::Partial { .. }) {
            Coverage::Partial {
                note: "no external contributions were found, but the per-repository breakdown \
                       is capped at 100 repositories and is saturated, so an external \
                       repository may have been truncated from the list"
                    .into(),
            }
        } else {
            base
        }
    };

    builder = builder.metric(
        "external_contributions",
        value_with(
            external_b as f64,
            periods.baseline,
            external_cov(periods.baseline, external_b),
        ),
        value_with(
            external_c as f64,
            periods.comparison,
            external_cov(periods.comparison, external_c),
        ),
    );

    // Private work is disclosed as a coverage limitation rather than
    // counted. The figures above describe public activity only, and a
    // developer whose work is mostly private would otherwise look
    // inactive without explanation.
    builder = builder.limitation(
        "Private repositories are excluded entirely. Their names, commit counts and \
         contributions never enter this report, so a developer who works mainly in private \
         will show less observable activity than they produced."
            .to_string(),
    );

    let archived = store.repositories_archived_count(developer_id)?;
    builder = builder.limitation(format!(
        "{archived} of the developer's repositories are archived in total. ROI does not yet \
         collect archive timestamps, so projects archived during a specific period cannot be \
         counted."
    ));

    // Commits in the developer's own repositories by anyone, reported
    // beside their own count so the gap is visible rather than assumed.
    builder = builder.metric(
        "repository_commits_total",
        value_with(
            store.repository_commits_total_in(developer_id, display_name, periods.baseline)? as f64,
            periods.baseline,
            gh_cov(periods.baseline),
        ),
        value_with(
            store.repository_commits_total_in(developer_id, display_name, periods.comparison)?
                as f64,
            periods.comparison,
            gh_cov(periods.comparison),
        ),
    );

    let resolution = |p: Period| -> Result<MetricValue> {
        Ok(match store.median_issue_resolution_days(developer_id, p)? {
            Some(d) => value_with(d, p, gh_cov(p)),
            None => MetricValue {
                value: None,
                coverage: Coverage::Unsupported {
                    reason: "no issue was closed in this period, so there is no interval to \
                             take a median of"
                        .into(),
                },
                period: p,
            },
        })
    };
    builder = builder.metric(
        "median_issue_resolution_days",
        resolution(periods.baseline)?,
        resolution(periods.comparison)?,
    );

    builder = builder.metric(
        "backlog_growth",
        value_with(
            store.backlog_change_in(developer_id, periods.baseline)? as f64,
            periods.baseline,
            gh_cov(periods.baseline),
        ),
        value_with(
            store.backlog_change_in(developer_id, periods.comparison)? as f64,
            periods.comparison,
            gh_cov(periods.comparison),
        ),
    );

    // ---- Quality and reliability ---------------------------------------
    //
    // Contextual signals, never a quality score. A yank is recorded
    // because it is observable, not because it is evidence of bad
    // software: yanking promptly is responsible maintenance.
    builder = builder.metric(
        "yanked_releases",
        value_with(
            store.yanked_versions_in(developer_id, periods.baseline)? as f64,
            periods.baseline,
            reg_cov(periods.baseline),
        ),
        value_with(
            store.yanked_versions_in(developer_id, periods.comparison)? as f64,
            periods.comparison,
            reg_cov(periods.comparison),
        ),
    );

    // ---- Engineering efficiency -----------------------------------------
    //
    // A proxy derived from timestamps, covering only projects that did
    // reach a release. Everything still unreleased is invisible, which
    // biases this toward projects that shipped quickly.
    let ttfr = |p: Period| -> Result<MetricValue> {
        Ok(match store.median_days_to_first_release(developer_id, p)? {
            Some(days) => value_with(days, p, reg_cov(p)),
            // No project reached a first release in this period, so
            // there is nothing to take a median of. Zero would claim
            // same-day releases, which is a different statement.
            None => MetricValue {
                value: None,
                coverage: Coverage::Unsupported {
                    reason: "no project reached its first release in this period, so there \
                             is no interval to take a median of"
                        .into(),
                },
                period: p,
            },
        })
    };
    builder = builder.metric(
        "median_days_to_first_release",
        ttfr(periods.baseline)?,
        ttfr(periods.comparison)?,
    );

    builder = builder.metric(
        "issues_reopened",
        value_with(
            store.issues_reopened_in(developer_id, periods.baseline)? as f64,
            periods.baseline,
            gh_cov(periods.baseline),
        ),
        value_with(
            store.issues_reopened_in(developer_id, periods.comparison)? as f64,
            periods.comparison,
            gh_cov(periods.comparison),
        ),
    );

    // A metric whose own collection failed reports unavailable rather
    // than a zero. The source may be perfectly readable while one
    // metric within it is not, as when a token reads a star count but
    // not the dated star history it needs.
    let with_note = |id: &str, n: i64, p: Period| -> Result<MetricValue> {
        Ok(match store.metric_note(developer_id, id)? {
            Some(note) => MetricValue {
                value: None,
                coverage: Coverage::Unavailable { reason: note },
                period: p,
            },
            None => value_with(n as f64, p, gh_cov(p)),
        })
    };

    builder = builder.metric(
        "stars_gained",
        with_note(
            "stars_gained",
            store.stars_gained_in(developer_id, periods.baseline)?,
            periods.baseline,
        )?,
        with_note(
            "stars_gained",
            store.stars_gained_in(developer_id, periods.comparison)?,
            periods.comparison,
        )?,
    );

    builder = builder.metric(
        "external_contributors",
        with_note(
            "external_contributors",
            store.external_contributors_in(developer_id, periods.baseline)?,
            periods.baseline,
        )?,
        with_note(
            "external_contributors",
            store.external_contributors_in(developer_id, periods.comparison)?,
            periods.comparison,
        )?,
    );

    // ---- Adoption: downloads are a snapshot, never a period metric -----
    let downloads = store.latest_cumulative(developer_id, SourcePlatform::CratesIo, "downloads")?;
    let download_note = match downloads {
        Some((total, at)) => format!(
            "crates.io lifetime downloads across all collected crates stood at {total} when \
             collected on {}. crates.io exposes no historical per-period series, so this \
             cannot be attributed to either reporting period.",
            at.date_naive()
        ),
        None => "no download data was collected".to_string(),
    };
    builder = builder
        .metric(
            "package_downloads_snapshot",
            MetricValue::unsupported(periods.baseline, download_note.clone()),
            // The total is real and worth showing; the comparison is
            // not. Carrying the value with Unsupported coverage renders
            // it as a standalone figure rather than as a change, which
            // is exactly what a lifetime total is.
            MetricValue {
                value: downloads.map(|(total, _)| total as f64),
                coverage: Coverage::Unsupported {
                    reason: download_note.clone(),
                },
                period: periods.comparison,
            },
        )
        .limitation(download_note);

    // ---- Source coverage summary ---------------------------------------
    for platform in [
        SourcePlatform::GitHub,
        SourcePlatform::CratesIo,
        SourcePlatform::Npm,
        SourcePlatform::PyPI,
        SourcePlatform::RubyGems,
    ] {
        builder = builder.source_coverage(
            platform,
            coverage_or_unavailable(store, developer_id, platform, periods.baseline),
            coverage_or_unavailable(store, developer_id, platform, periods.comparison),
        );
    }

    if exclude_bots {
        builder = builder.limitation(
            "Bot-authored activity is excluded from this report. Automated releases and \
             dependency updates are real engineering output of a configured pipeline, so the \
             unfiltered view is also legitimate."
                .to_string(),
        );
    }

    Ok(builder.build())
}

/// Recorded coverage, or unavailable when a source was never attempted.
///
/// A source with no coverage row has not been collected, which must never
/// look like a successful zero.
fn coverage_or_unavailable(
    store: &Store,
    developer_id: &str,
    platform: SourcePlatform,
    period: Period,
) -> Coverage {
    match store.coverage_for(developer_id, platform, period) {
        Ok(Some(c)) => c,
        Ok(None) => Coverage::Unavailable {
            reason: format!(
                "{} was not collected for {}",
                platform.slug(),
                period.label()
            ),
        },
        Err(e) => Coverage::Unavailable {
            reason: e.to_string(),
        },
    }
}

/// A counted metric, carrying the source's coverage.
fn counted(
    store: &Store,
    developer_id: &str,
    kind: EventKind,
    period: Period,
    filter: ActorFilter,
    coverage: Coverage,
) -> Result<MetricValue> {
    let n = store.sum_weight(developer_id, kind, period, filter)? as f64;
    Ok(value_with(n, period, coverage))
}

/// Attach a value to its coverage.
///
/// When coverage is not comparable the number is discarded, because a
/// count derived from a failed collection is not a measurement.
fn value_with(n: f64, period: Period, coverage: Coverage) -> MetricValue {
    if !coverage.is_comparable() {
        return MetricValue {
            value: None,
            coverage,
            period,
        };
    }
    if n == 0.0 {
        // Zero with good coverage is a real observation.
        return MetricValue {
            value: Some(0.0),
            coverage: if matches!(coverage, Coverage::Complete) {
                Coverage::ObservedZero
            } else {
                coverage
            },
            period,
        };
    }
    MetricValue {
        value: Some(n),
        coverage,
        period,
    }
}

fn rate(numerator: f64, denominator: f64, period: Period, coverage: Coverage) -> MetricValue {
    if denominator == 0.0 {
        // No new projects means the share is undefined, not zero.
        return MetricValue {
            value: None,
            coverage: Coverage::Unsupported {
                reason: "no repositories were created in this period, so the share reaching \
                         distribution is undefined"
                    .into(),
            },
            period,
        };
    }
    value_with((numerator / denominator) * 100.0, period, coverage)
}

/// A ratio of two counts, undefined when the denominator is zero.
fn ratio_metric(
    numerator: f64,
    denominator: f64,
    period: Period,
    coverage: Coverage,
) -> MetricValue {
    if denominator == 0.0 {
        return MetricValue {
            value: None,
            coverage: Coverage::Unsupported {
                reason: "no pre-existing projects received meaningful updates in this period, \
                         so the ratio is undefined"
                    .into(),
            },
            period,
        };
    }
    value_with(numerator / denominator, period, coverage)
}

fn per_active_day(
    store: &Store,
    developer_id: &str,
    period: Period,
    filter: ActorFilter,
    coverage: Coverage,
) -> Result<MetricValue> {
    let commits = store.sum_weight(developer_id, EventKind::CommitAuthored, period, filter)? as f64;
    let days = store.active_days(developer_id, period, filter)? as f64;
    if days == 0.0 {
        return Ok(MetricValue {
            value: None,
            coverage: Coverage::Unsupported {
                reason: "no active development days in this period, so commits per active day \
                         is undefined"
                    .into(),
            },
            period,
        });
    }
    Ok(value_with(commits / days, period, coverage))
}

/// Logical releases, distribution events, distinct channels, and projects
/// reaching a first release within a period.
fn logical_releases(
    store: &Store,
    developer_id: &str,
    period: Period,
    filter: ActorFilter,
) -> Result<(usize, usize, usize, usize)> {
    let mut events = Vec::new();
    for kind in [
        EventKind::ReleasePublished,
        EventKind::PackageVersionPublished,
        EventKind::PackageFirstPublished,
    ] {
        events.extend(store.events_in_period(developer_id, kind, period, filter)?);
    }

    let releases = associate_releases(&events);
    let distribution_events = events.iter().filter(|e| e.kind.is_distribution()).count();

    let mut channels: Vec<SourcePlatform> = events.iter().map(|e| e.platform).collect();
    channels.sort();
    channels.dedup();

    let first_releases = events
        .iter()
        .filter(|e| e.kind == EventKind::PackageFirstPublished)
        .count();

    Ok((
        releases.len(),
        distribution_events,
        channels.len(),
        first_releases,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, TimeZone, Utc};
    use roi_core::{Actor, Confidence, Event, EventPayload};

    fn at(y: i32, m: u32, d: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, 12, 0, 0).unwrap()
    }

    fn store_with_coverage() -> Store {
        let store = Store::open_in_memory().unwrap();
        store
            .upsert_developer("github:ducks", Some("ducks"))
            .unwrap();
        for p in [Period::calendar_year(2025), Period::calendar_year(2026)] {
            for plat in [
                SourcePlatform::GitHub,
                SourcePlatform::CratesIo,
                SourcePlatform::Npm,
            ] {
                store
                    .put_coverage("github:ducks", plat, p, &Coverage::Complete)
                    .unwrap();
            }
        }
        store
    }

    fn commit(repo: &str, when: DateTime<Utc>, count: u32) -> Event {
        Event {
            id: Event::derive_id(
                SourcePlatform::GitHub,
                EventKind::CommitAuthored,
                repo,
                when,
            ),
            schema_version: 1,
            kind: EventKind::CommitAuthored,
            occurred_at: when,
            platform: SourcePlatform::GitHub,
            source_id: repo.into(),
            actor: Some(Actor {
                platform: SourcePlatform::GitHub,
                login: "ducks".into(),
                platform_id: None,
                is_bot: false,
            }),
            project: None,
            payload: EventPayload::Commit {
                repository: repo.into(),
                count,
                repository_total: None,
            },
            attribution: Confidence::Verified,
            evidence: vec![],
        }
    }

    #[test]
    fn builds_a_report_from_stored_events() {
        let mut store = store_with_coverage();
        store
            .put_events(
                "github:ducks",
                &[
                    commit("ducks/a", at(2025, 6, 1), 1448),
                    commit("ducks/b", at(2026, 6, 1), 8545),
                ],
            )
            .unwrap();

        let report = build_report(
            &store,
            "github:ducks",
            "ducks",
            PeriodPair::calendar_years(2025, 2026),
            false,
            3,
            0.05,
        )
        .unwrap();

        let m = report.metric("commits_authored").unwrap();
        assert_eq!(m.baseline.value, Some(1448.0));
        assert_eq!(m.comparison.value, Some(8545.0));
        assert_eq!(m.change, "5.9x");
    }

    #[test]
    fn an_uncollected_source_yields_unavailable_not_zero() {
        // No coverage rows at all.
        let store = Store::open_in_memory().unwrap();
        store.upsert_developer("github:ducks", None).unwrap();

        let report = build_report(
            &store,
            "github:ducks",
            "ducks",
            PeriodPair::calendar_years(2025, 2026),
            false,
            3,
            0.05,
        )
        .unwrap();

        let m = report.metric("commits_authored").unwrap();
        assert!(m.baseline.value.is_none());
        assert!(matches!(m.baseline.coverage, Coverage::Unavailable { .. }));
        assert!(!m.is_comparable());
        assert_eq!(m.change, "n/a");
    }

    #[test]
    fn a_collected_source_with_no_activity_yields_observed_zero() {
        let store = store_with_coverage();
        let report = build_report(
            &store,
            "github:ducks",
            "ducks",
            PeriodPair::calendar_years(2025, 2026),
            false,
            3,
            0.05,
        )
        .unwrap();

        let m = report.metric("commits_authored").unwrap();
        assert_eq!(m.baseline.value, Some(0.0));
        assert_eq!(m.baseline.coverage, Coverage::ObservedZero);
        assert!(m.is_comparable());
    }

    #[test]
    fn downloads_are_always_unsupported_as_a_period_metric() {
        let store = store_with_coverage();
        store
            .put_cumulative_snapshot(
                "github:ducks",
                SourcePlatform::CratesIo,
                "jobl",
                "downloads",
                557,
                at(2026, 12, 9),
            )
            .unwrap();

        let report = build_report(
            &store,
            "github:ducks",
            "ducks",
            PeriodPair::calendar_years(2025, 2026),
            false,
            3,
            0.05,
        )
        .unwrap();

        let m = report.metric("package_downloads_snapshot").unwrap();
        assert!(matches!(m.coverage, Coverage::Unsupported { .. }));
        assert!(m.coverage.detail().unwrap().contains("557"));
        assert!(m.coverage.detail().unwrap().contains("no historical"));
    }

    #[test]
    fn a_zero_denominator_rate_is_undefined_not_zero() {
        let store = store_with_coverage();
        let report = build_report(
            &store,
            "github:ducks",
            "ducks",
            PeriodPair::calendar_years(2025, 2026),
            false,
            3,
            0.05,
        )
        .unwrap();

        // No repositories created, so the distribution share is undefined.
        let m = report.metric("new_project_distribution_rate").unwrap();
        assert!(m.baseline.value.is_none());
        assert!(matches!(m.baseline.coverage, Coverage::Unsupported { .. }));
        assert!(m.baseline.coverage.detail().unwrap().contains("undefined"));
    }

    #[test]
    fn excluding_bots_is_disclosed_as_a_limitation() {
        let store = store_with_coverage();
        let report = build_report(
            &store,
            "github:ducks",
            "ducks",
            PeriodPair::calendar_years(2025, 2026),
            true,
            3,
            0.05,
        )
        .unwrap();
        assert!(
            report
                .limitations
                .iter()
                .any(|l| l.contains("Bot-authored activity is excluded"))
        );
    }

    #[test]
    fn bot_filtering_changes_commit_totals() {
        let mut store = store_with_coverage();
        let mut bot_commit = commit("ducks/ci", at(2026, 6, 1), 500);
        bot_commit.id = "bot-commit".into();
        bot_commit.actor = Some(Actor {
            platform: SourcePlatform::GitHub,
            login: "github-actions[bot]".into(),
            platform_id: None,
            is_bot: true,
        });
        store
            .put_events(
                "github:ducks",
                &[commit("ducks/a", at(2026, 6, 2), 100), bot_commit],
            )
            .unwrap();

        let pair = PeriodPair::calendar_years(2025, 2026);
        let all = build_report(&store, "github:ducks", "ducks", pair, false, 3, 0.05).unwrap();
        let no_bots = build_report(&store, "github:ducks", "ducks", pair, true, 3, 0.05).unwrap();

        assert_eq!(
            all.metric("commits_authored").unwrap().comparison.value,
            Some(600.0)
        );
        assert_eq!(
            no_bots.metric("commits_authored").unwrap().comparison.value,
            Some(100.0)
        );
    }
}
