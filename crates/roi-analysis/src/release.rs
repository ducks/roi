//! Associating distribution events into logical releases.
//!
//! A single version of a project may be published to GitHub Releases,
//! crates.io and a container registry. That is one logical release
//! delivered through three channels, not three shipped projects. Both
//! numbers are preserved, because collapsing them loses real information
//! and inflating them is dishonest.
//!
//! Deduplication is deliberately conservative. Independent packages in a
//! monorepo have their own release lifecycles and must not be merged just
//! because they share a repository.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use roi_core::{Event, EventKind, EventPayload, SourcePlatform};

/// One logical release, with every channel it was delivered through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogicalRelease {
    /// The project this release belongs to.
    pub project: String,
    /// Normalized version string.
    pub version: String,
    /// Earliest publication across channels, which is when it shipped.
    pub first_published_at: DateTime<Utc>,
    /// Every channel that received it.
    pub channels: Vec<SourcePlatform>,
    /// The underlying events, for drill-down.
    pub event_ids: Vec<String>,
    /// True when every channel's publication was automated.
    pub fully_automated: bool,
    pub is_prerelease: bool,
}

impl LogicalRelease {
    /// How many distribution events this logical release accounts for.
    pub fn distribution_event_count(&self) -> usize {
        self.event_ids.len()
    }
}

/// Strip decoration so the same version matches across channels.
///
/// GitHub tags are conventionally prefixed with `v` while registries carry
/// a bare version, so `v1.2.0` and `1.2.0` are the same release. Build
/// metadata after `+` is also ignored, since it does not identify a
/// different release.
pub fn normalize_version(raw: &str) -> String {
    let s = raw.trim();
    let s = s
        .strip_prefix('v')
        .or_else(|| s.strip_prefix('V'))
        .unwrap_or(s);
    let s = s.split('+').next().unwrap_or(s);
    s.to_ascii_lowercase()
}

/// Derive the project key an event belongs to.
///
/// Uses the explicitly resolved project when identity resolution supplied
/// one. Otherwise it falls back to the package or repository name, which
/// keeps separate monorepo packages separate rather than merging them under
/// a shared repository.
fn project_key(event: &Event) -> Option<String> {
    if let Some(p) = &event.project {
        return Some(p.clone());
    }
    match &event.payload {
        EventPayload::Release { repository, .. } => Some(repository.clone()),
        EventPayload::PackageVersion { package, .. } => Some(package.clone()),
        _ => None,
    }
}

fn event_version(event: &Event) -> Option<String> {
    match &event.payload {
        EventPayload::Release { tag, .. } => Some(normalize_version(tag)),
        EventPayload::PackageVersion { version, .. } => Some(normalize_version(version)),
        _ => None,
    }
}

fn event_is_prerelease(event: &Event) -> bool {
    match &event.payload {
        EventPayload::Release { is_prerelease, .. } => *is_prerelease,
        EventPayload::PackageVersion { is_prerelease, .. } => *is_prerelease,
        _ => false,
    }
}

/// Group distribution events into logical releases.
///
/// Events that are not distribution events are ignored, so a caller can
/// pass a mixed event stream.
pub fn associate_releases(events: &[Event]) -> Vec<LogicalRelease> {
    let mut groups: BTreeMap<(String, String), Vec<&Event>> = BTreeMap::new();

    for e in events {
        if !e.kind.is_distribution() {
            continue;
        }
        let (Some(project), Some(version)) = (project_key(e), event_version(e)) else {
            continue;
        };
        groups.entry((project, version)).or_default().push(e);
    }

    let mut out: Vec<LogicalRelease> = groups
        .into_iter()
        .map(|((project, version), evs)| {
            let mut channels: Vec<SourcePlatform> = evs.iter().map(|e| e.platform).collect();
            channels.sort();
            channels.dedup();

            LogicalRelease {
                project,
                version,
                first_published_at: evs
                    .iter()
                    .map(|e| e.occurred_at)
                    .min()
                    .unwrap_or_else(Utc::now),
                channels,
                event_ids: evs.iter().map(|e| e.id.clone()).collect(),
                // Automated only if every channel was automated. A human
                // publishing to one channel makes the release human-driven.
                fully_automated: evs.iter().all(|e| e.is_automated()),
                is_prerelease: evs.iter().any(|e| event_is_prerelease(e)),
            }
        })
        .collect();

    out.sort_by_key(|r| (r.first_published_at, r.project.clone(), r.version.clone()));
    out
}

/// Count distribution events, before any grouping.
pub fn count_distribution_events(events: &[Event]) -> usize {
    events.iter().filter(|e| e.kind.is_distribution()).count()
}

/// Packages whose first-ever publication appears in this event set.
pub fn first_publications(events: &[Event]) -> Vec<&Event> {
    events
        .iter()
        .filter(|e| e.kind == EventKind::PackageFirstPublished)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use roi_core::{Actor, Confidence};

    fn at(y: i32, m: u32, d: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, 12, 0, 0).unwrap()
    }

    fn release_event(
        platform: SourcePlatform,
        project: Option<&str>,
        repo_or_pkg: &str,
        version: &str,
        when: DateTime<Utc>,
        bot: bool,
    ) -> Event {
        let (kind, payload) = match platform {
            SourcePlatform::GitHub => (
                EventKind::ReleasePublished,
                EventPayload::Release {
                    repository: repo_or_pkg.to_string(),
                    tag: version.to_string(),
                    is_prerelease: false,
                },
            ),
            _ => (
                EventKind::PackageVersionPublished,
                EventPayload::PackageVersion {
                    package: repo_or_pkg.to_string(),
                    version: version.to_string(),
                    is_prerelease: false,
                    yanked: false,
                    published_by: Some(if bot {
                        "github-actions[bot]".into()
                    } else {
                        "ducks".into()
                    }),
                },
            ),
        };

        Event {
            id: Event::derive_id(platform, kind, &format!("{repo_or_pkg}@{version}"), when),
            schema_version: 1,
            kind,
            occurred_at: when,
            platform,
            source_id: format!("{repo_or_pkg}@{version}"),
            actor: Some(Actor {
                platform,
                login: if bot {
                    "github-actions[bot]".into()
                } else {
                    "ducks".into()
                },
                platform_id: None,
                is_bot: bot,
            }),
            project: project.map(|s| s.to_string()),
            payload,
            attribution: Confidence::Verified,
            evidence: vec![],
        }
    }

    #[test]
    fn one_version_across_three_channels_is_one_release() {
        let when = at(2026, 10, 24);
        let events = vec![
            release_event(
                SourcePlatform::GitHub,
                Some("replaybook"),
                "ducks/replaybook",
                "v1.2.0",
                when,
                true,
            ),
            release_event(
                SourcePlatform::CratesIo,
                Some("replaybook"),
                "replaybook",
                "1.2.0",
                when,
                true,
            ),
            release_event(
                SourcePlatform::Ghcr,
                Some("replaybook"),
                "replaybook",
                "1.2.0",
                when,
                true,
            ),
        ];

        let releases = associate_releases(&events);
        assert_eq!(releases.len(), 1, "one logical release, not three");
        assert_eq!(releases[0].channels.len(), 3);
        // Both measurements survive.
        assert_eq!(releases[0].distribution_event_count(), 3);
        assert_eq!(count_distribution_events(&events), 3);
    }

    #[test]
    fn a_v_prefixed_tag_matches_a_bare_registry_version() {
        assert_eq!(normalize_version("v1.2.0"), "1.2.0");
        assert_eq!(normalize_version("1.2.0"), "1.2.0");
        assert_eq!(normalize_version("V20261024.0.0"), "20261024.0.0");
        // Build metadata does not identify a different release.
        assert_eq!(normalize_version("1.0.0+spec-1.1.0"), "1.0.0");
    }

    #[test]
    fn monorepo_packages_keep_independent_release_lifecycles() {
        // Two packages in one repository releasing the same version number
        // must not be merged: they are separate deliverables.
        let when = at(2026, 5, 1);
        let events = vec![
            release_event(
                SourcePlatform::CratesIo,
                None,
                "lemma-compiler",
                "1.0.0",
                when,
                false,
            ),
            release_event(
                SourcePlatform::CratesIo,
                None,
                "lemma-runtime",
                "1.0.0",
                when,
                false,
            ),
        ];
        let releases = associate_releases(&events);
        assert_eq!(releases.len(), 2, "independent packages stay separate");
    }

    #[test]
    fn different_versions_of_one_project_are_different_releases() {
        let events = vec![
            release_event(
                SourcePlatform::CratesIo,
                Some("jobl"),
                "jobl",
                "1.0.0",
                at(2026, 1, 1),
                false,
            ),
            release_event(
                SourcePlatform::CratesIo,
                Some("jobl"),
                "jobl",
                "1.0.1",
                at(2026, 2, 1),
                false,
            ),
        ];
        assert_eq!(associate_releases(&events).len(), 2);
    }

    #[test]
    fn the_release_date_is_the_earliest_channel_publication() {
        let events = vec![
            release_event(
                SourcePlatform::CratesIo,
                Some("p"),
                "p",
                "1.0.0",
                at(2026, 3, 5),
                false,
            ),
            release_event(
                SourcePlatform::GitHub,
                Some("p"),
                "ducks/p",
                "v1.0.0",
                at(2026, 3, 1),
                false,
            ),
        ];
        let releases = associate_releases(&events);
        assert_eq!(releases.len(), 1);
        assert_eq!(releases[0].first_published_at, at(2026, 3, 1));
    }

    #[test]
    fn a_release_is_automated_only_when_every_channel_is() {
        let when = at(2026, 4, 1);
        let all_bot = vec![
            release_event(
                SourcePlatform::GitHub,
                Some("p"),
                "ducks/p",
                "v1.0.0",
                when,
                true,
            ),
            release_event(
                SourcePlatform::CratesIo,
                Some("p"),
                "p",
                "1.0.0",
                when,
                true,
            ),
        ];
        assert!(associate_releases(&all_bot)[0].fully_automated);

        let mixed = vec![
            release_event(
                SourcePlatform::GitHub,
                Some("p"),
                "ducks/p",
                "v1.0.0",
                when,
                true,
            ),
            release_event(
                SourcePlatform::CratesIo,
                Some("p"),
                "p",
                "1.0.0",
                when,
                false,
            ),
        ];
        assert!(!associate_releases(&mixed)[0].fully_automated);
    }

    #[test]
    fn non_distribution_events_are_ignored() {
        let mut events = vec![release_event(
            SourcePlatform::CratesIo,
            Some("p"),
            "p",
            "1.0.0",
            at(2026, 1, 1),
            false,
        )];
        events.push(Event {
            id: "commit".into(),
            schema_version: 1,
            kind: EventKind::CommitAuthored,
            occurred_at: at(2026, 1, 1),
            platform: SourcePlatform::GitHub,
            source_id: "ducks/p".into(),
            actor: None,
            project: None,
            payload: EventPayload::Commit {
                repository: "ducks/p".into(),
                count: 50,
                repository_total: None,
            },
            attribution: Confidence::Verified,
            evidence: vec![],
        });

        let releases = associate_releases(&events);
        assert_eq!(releases.len(), 1);
        assert_eq!(count_distribution_events(&events), 1);
    }

    #[test]
    fn an_empty_event_set_yields_no_releases_rather_than_panicking() {
        assert!(associate_releases(&[]).is_empty());
        assert_eq!(count_distribution_events(&[]), 0);
    }

    #[test]
    fn releases_without_a_resolved_project_fall_back_to_package_name() {
        // Unresolved identity must not collapse unrelated packages together.
        let events = vec![
            release_event(
                SourcePlatform::CratesIo,
                None,
                "alpha",
                "1.0.0",
                at(2026, 1, 1),
                false,
            ),
            release_event(
                SourcePlatform::CratesIo,
                None,
                "beta",
                "1.0.0",
                at(2026, 1, 1),
                false,
            ),
        ];
        assert_eq!(associate_releases(&events).len(), 2);
    }

    #[test]
    fn results_are_ordered_by_publication_date() {
        let events = vec![
            release_event(
                SourcePlatform::CratesIo,
                Some("b"),
                "b",
                "1.0.0",
                at(2026, 6, 1),
                false,
            ),
            release_event(
                SourcePlatform::CratesIo,
                Some("a"),
                "a",
                "1.0.0",
                at(2026, 2, 1),
                false,
            ),
        ];
        let releases = associate_releases(&events);
        assert_eq!(releases[0].project, "a");
        assert_eq!(releases[1].project, "b");
    }
}
